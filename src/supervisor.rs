//! Keeps the camera in line with the configuration. Shared by the daemon and
//! the GUI (which runs it on a worker thread when no daemon is running).
//!
//! * applies the profile when the camera is plugged in, and again shortly
//!   after another app opens the camera (apps sometimes reset controls);
//! * switches to a per-app profile while a listed app has the camera open;
//! * reloads the config file when it changes and writes only what changed.

use std::collections::VecDeque;
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

use crate::camera::{self, Camera, DeviceOptions, Write};
use crate::config::{Config, Settings};
use crate::consumers::{self, Consumer, Watcher};
use crate::paths;
use crate::uvc;

/// Wait after hotplug before the first apply; the firmware needs a moment.
const HOTPLUG_DELAY: Duration = Duration::from_secs(3);
/// Re-apply this long after another app opens the camera.
const REOPEN_DELAY: Duration = Duration::from_millis(1500);
/// Rescan /proc at least this often, in case inotify missed something.
const HOLDER_RESCAN: Duration = Duration::from_secs(10);
/// Coalesce rapid edits (slider drags) into one file write.
const SAVE_DELAY: Duration = Duration::from_millis(500);
const LOG_LINES: usize = 200;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Effective {
    /// The profile that is applied to the camera.
    pub profile: String,
    /// The app that selected it, when it is a per-app profile.
    pub app: Option<String>,
}

/// The first profile (in list order) naming an app that has the camera open;
/// otherwise the active profile.
pub fn choose(cfg: &Config, holders: &[Consumer]) -> Effective {
    for p in &cfg.profiles {
        for h in holders {
            if p.apps.iter().any(|a| h.matches(a)) {
                return Effective {
                    profile: p.name.clone(),
                    app: Some(h.display_name()),
                };
            }
        }
    }
    Effective {
        profile: cfg.active_profile().name.clone(),
        app: None,
    }
}

pub struct Supervisor {
    cfg_path: PathBuf,
    pub cfg: Config,
    cfg_stamp: Option<SystemTime>,
    /// Bumped whenever `cfg` changes, so the GUI knows to refresh.
    pub cfg_version: u64,
    save_due: Option<Instant>,
    /// Apply on hotplug, app changes and config reloads. The GUI turns this
    /// off while a daemon is doing that job.
    pub automatic: bool,
    /// Also print log lines to stderr.
    pub echo: bool,
    pub cam: Option<Camera>,
    nodes: Vec<String>,
    open_retries: u32,
    first_scan: bool,
    pending_apply: Option<Instant>,
    watcher: Option<Watcher>,
    pub holders: Vec<Consumer>,
    last_holder_scan: Option<Instant>,
    pub effective: Effective,
    /// Failures of the most recent apply.
    pub errors: Vec<String>,
    pub log: VecDeque<String>,
}

fn mtime(path: &PathBuf) -> Option<SystemTime> {
    fs::metadata(path).and_then(|m| m.modified()).ok()
}

impl Supervisor {
    pub fn new(cfg_path: PathBuf, automatic: bool, echo: bool) -> Supervisor {
        let (cfg, err) = Config::load(&cfg_path);
        let effective = choose(&cfg, &[]);
        let mut s = Supervisor {
            cfg_stamp: mtime(&cfg_path),
            cfg_path,
            cfg,
            cfg_version: 1,
            save_due: None,
            automatic,
            echo,
            cam: None,
            nodes: Vec::new(),
            open_retries: 0,
            first_scan: true,
            pending_apply: None,
            watcher: None,
            holders: Vec::new(),
            last_holder_scan: None,
            effective,
            errors: Vec::new(),
            log: VecDeque::new(),
        };
        if let Some(e) = err {
            s.note(e);
        }
        s
    }

    pub fn note(&mut self, msg: impl Into<String>) {
        let line = format!("{} {}", paths::clock(), msg.into());
        if self.echo {
            eprintln!("{line}");
        }
        if self.log.len() == LOG_LINES {
            self.log.pop_front();
        }
        self.log.push_back(line);
    }

    pub fn device_options(&self) -> DeviceOptions {
        DeviceOptions {
            anti_flicker: self.cfg.anti_flicker,
            microphone: self.cfg.microphone,
        }
    }

    fn settings_of(&self, profile: &str) -> Settings {
        self.cfg
            .profile(profile)
            .unwrap_or_else(|| self.cfg.active_profile())
            .settings
            .clone()
    }

    fn plan_for(&self, eff: &Effective) -> Vec<Write> {
        match &self.cam {
            Some(cam) => cam.plan(&self.settings_of(&eff.profile), self.device_options()),
            None => Vec::new(),
        }
    }

    pub fn tick(&mut self) {
        let now = Instant::now();
        if self.save_due.is_some_and(|t| now >= t) {
            self.flush();
        }
        self.scan_devices();
        self.check_config_file();
        self.scan_holders();
        self.refresh_effective();
        if self.pending_apply.is_some_and(|t| now >= t) {
            self.pending_apply = None;
            self.apply_full();
        }
    }

    /// Write a pending config change to disk now.
    pub fn flush(&mut self) {
        if self.save_due.take().is_none() {
            return;
        }
        match self.cfg.save(&self.cfg_path) {
            Ok(()) => self.cfg_stamp = mtime(&self.cfg_path),
            Err(e) => {
                let msg = format!("could not save {}: {e}", self.cfg_path.display());
                self.note(msg);
            }
        }
    }

    fn scan_devices(&mut self) {
        let nodes = uvc::list_nodes();
        if nodes == self.nodes && self.open_retries == 0 {
            return;
        }
        self.nodes = nodes;
        let cams = uvc::find_cameras();
        if let Some(cam) = &self.cam {
            if cams
                .iter()
                .any(|c| c.usb_dir == cam.info.usb_dir && c.devnode == cam.info.devnode)
            {
                return;
            }
            let msg = format!("{} disconnected", cam.info.model.name);
            self.cam = None;
            self.watcher = None;
            self.holders.clear();
            self.pending_apply = None;
            self.note(msg);
        }
        let first = std::mem::replace(&mut self.first_scan, false);
        let Some(info) = cams.into_iter().next() else {
            self.open_retries = 0;
            return;
        };
        match Camera::open(info) {
            Ok(cam) => {
                let fw = if cam.firmware.is_empty() {
                    String::new()
                } else {
                    format!(", firmware {}", cam.firmware)
                };
                let msg = format!("{} connected at {}{fw}", cam.info.model.name, cam.info.devnode);
                self.watcher = Watcher::new(&cam.info.nodes).ok();
                self.cam = Some(cam);
                self.open_retries = 0;
                self.last_holder_scan = None;
                self.note(msg);
                if self.automatic {
                    // Right away at startup; after a hotplug, give the firmware time.
                    let delay = if first { Duration::ZERO } else { HOTPLUG_DELAY };
                    self.pending_apply = Some(Instant::now() + delay);
                }
            }
            // Just after hotplug the device node may not be accessible yet
            // (logind adds the user's ACL a moment later): retry a few ticks.
            Err(e) if self.open_retries < 10 => {
                self.open_retries += 1;
                if self.open_retries == 10 {
                    self.note(format!("cannot open the camera: {e}"));
                }
            }
            Err(_) => {}
        }
    }

    fn check_config_file(&mut self) {
        if self.save_due.is_some() {
            return; // our own unsaved edit wins
        }
        let stamp = mtime(&self.cfg_path);
        if stamp == self.cfg_stamp {
            return;
        }
        self.cfg_stamp = stamp;
        let (new, err) = Config::load(&self.cfg_path);
        if let Some(e) = err {
            self.note(e);
        }
        if new == self.cfg {
            return;
        }
        let (before_eff, before_plan) = (self.effective.clone(), self.plan_for(&self.effective.clone()));
        self.cfg = new;
        self.cfg_version += 1;
        self.note("configuration reloaded");
        if self.automatic {
            self.apply_change(before_eff, before_plan);
        } else {
            self.effective = choose(&self.cfg, &self.holders);
        }
    }

    fn scan_holders(&mut self) {
        let Some(cam) = &self.cam else { return };
        let events = self.watcher.as_ref().is_some_and(|w| w.drain());
        let due = self.last_holder_scan.is_none_or(|t| t.elapsed() >= HOLDER_RESCAN);
        if !events && !due {
            return;
        }
        self.last_holder_scan = Some(Instant::now());
        let found = consumers::holders(&cam.info.nodes, std::process::id() as i32);
        let opened = found.iter().any(|c| !self.holders.iter().any(|h| h.pid == c.pid));
        if found != self.holders {
            let names: Vec<String> = found.iter().map(|c| c.display_name()).collect();
            self.holders = found;
            if names.is_empty() {
                self.note("camera no longer in use by other apps");
            } else {
                self.note(format!("camera opened by {}", names.join(", ")));
            }
        }
        if opened && self.automatic {
            self.pending_apply = Some(Instant::now() + REOPEN_DELAY);
        }
    }

    fn refresh_effective(&mut self) {
        let eff = choose(&self.cfg, &self.holders);
        if eff == self.effective {
            return;
        }
        let switched = eff.profile != self.effective.profile;
        let msg = match &eff.app {
            Some(app) => format!(
                "using profile \u{201c}{}\u{201d} while {app} has the camera",
                eff.profile
            ),
            None => format!("using profile \u{201c}{}\u{201d}", eff.profile),
        };
        self.effective = eff;
        self.note(msg);
        if switched && self.automatic {
            self.apply_full();
        }
    }

    /// After the config changed: switch profiles with a full apply, or
    /// write only the settings that changed within the same profile.
    fn apply_change(&mut self, before_eff: Effective, before_plan: Vec<Write>) {
        let eff = choose(&self.cfg, &self.holders);
        if eff.profile != before_eff.profile {
            self.effective = eff;
            self.apply_full();
            return;
        }
        self.effective = eff;
        let plan = self.plan_for(&self.effective.clone());
        let changes = camera::diff(&before_plan, &plan);
        if let Some(cam) = &self.cam
            && !changes.is_empty()
        {
            let errors = cam.apply(&changes);
            self.report(errors);
        }
    }

    /// Write every setting of the effective profile.
    pub fn apply_full(&mut self) {
        let Some(cam) = &self.cam else { return };
        let plan = self.plan_for(&self.effective.clone());
        let errors = cam.apply(&plan);
        let msg = format!(
            "applied profile \u{201c}{}\u{201d} to {}",
            self.effective.profile, cam.info.devnode
        );
        self.note(msg);
        self.report(errors);
    }

    fn report(&mut self, errors: Vec<String>) {
        for e in &errors {
            self.note(e.clone());
        }
        self.errors = errors;
    }

    /// A config edited elsewhere in this process (the GUI). The camera is
    /// updated right away; the file is written shortly after.
    pub fn replace_config(&mut self, mut new: Config) {
        new.normalize();
        if new == self.cfg {
            return;
        }
        let (before_eff, before_plan) = (self.effective.clone(), self.plan_for(&self.effective.clone()));
        self.cfg = new;
        self.cfg_version += 1;
        self.save_due = Some(Instant::now() + SAVE_DELAY);
        self.apply_change(before_eff, before_plan);
    }
}

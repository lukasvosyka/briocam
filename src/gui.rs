//! The window: live preview on the left, camera controls on the right.
//!
//! All camera I/O happens on a worker thread that owns a [`Supervisor`];
//! the UI edits a local copy of the config and sends it over. The preview
//! runs on its own thread (see [`crate::capture`]).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use eframe::egui::{self, Align, Color32, Layout, RichText, Stroke, TextureHandle, TextureOptions, Vec2};

use crate::capture::{self, Frame, Preview, State};
use crate::config::{Config, PRESETS, Profile, Settings};
use crate::consumers::Consumer;
use crate::model::{self, Resolution};
use crate::service;
use crate::supervisor::{Effective, Supervisor};
use crate::v4l2::cid;
use crate::{VERSION, paths};

// ------------------------------------------------------------- worker

enum Cmd {
    Config(u64, Config),
    Reapply,
    Shutdown,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct CamView {
    model: String,
    devnode: String,
    name: String,
    serial: String,
    firmware: String,
    usb: String,
    ranges: HashMap<u32, (i32, i32, i32)>,
    has_fov: bool,
    has_mic: bool,
    resolutions: Vec<Resolution>,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Snapshot {
    ready: bool,
    cfg: Config,
    cfg_version: u64,
    /// Sequence number of the last config this snapshot includes.
    acked: u64,
    camera: Option<CamView>,
    effective: Effective,
    holders: Vec<Consumer>,
    errors: Vec<String>,
    log: Vec<String>,
    daemon_pid: Option<i32>,
}

fn snapshot(sup: &Supervisor, acked: u64, daemon_pid: Option<i32>) -> Snapshot {
    Snapshot {
        ready: true,
        cfg: sup.cfg.clone(),
        cfg_version: sup.cfg_version,
        acked,
        camera: sup.cam.as_ref().map(|c| CamView {
            model: c.info.model.name.to_string(),
            devnode: c.info.devnode.clone(),
            name: c.info.name.clone(),
            serial: c.info.serial.clone(),
            firmware: c.firmware.clone(),
            usb: format!(
                "{}:{}, port {}",
                c.info.vendor,
                c.info.product,
                c.info
                    .usb_dir
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default()
            ),
            ranges: c.ctrls.keys().filter_map(|&id| c.range(id).map(|r| (id, r))).collect(),
            has_fov: c.xu_fov.is_some(),
            has_mic: c.xu_mic.is_some(),
            resolutions: c.resolutions(),
        }),
        effective: sup.effective.clone(),
        holders: sup.holders.clone(),
        errors: sup.errors.clone(),
        log: sup.log.iter().cloned().collect(),
        daemon_pid,
    }
}

fn worker(rx: Receiver<Cmd>, shared: Arc<Mutex<Snapshot>>, ctx: egui::Context) {
    let mut daemon_pid = service::daemon_pid();
    let echo = std::env::var_os("BRIOCAM_DEBUG").is_some();
    let mut sup = Supervisor::new(paths::config_file(), daemon_pid.is_none(), echo);
    let mut acked = 0;
    let mut last_tick: Option<Instant> = None;
    loop {
        let mut cmds = Vec::new();
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(c) => cmds.push(c),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        cmds.extend(rx.try_iter());
        let mut shutdown = false;
        let mut latest = None;
        for c in cmds {
            match c {
                Cmd::Config(seq, cfg) => latest = Some((seq, cfg)),
                Cmd::Reapply => sup.apply_full(),
                Cmd::Shutdown => shutdown = true,
            }
        }
        if let Some((seq, cfg)) = latest {
            sup.replace_config(cfg);
            acked = seq;
        }
        if shutdown {
            break;
        }
        if last_tick.is_none_or(|t| t.elapsed() >= Duration::from_millis(500)) {
            daemon_pid = service::daemon_pid();
            // A running daemon does the automatic applying; we only write
            // the user's own edits.
            sup.automatic = daemon_pid.is_none();
            sup.tick();
            last_tick = Some(Instant::now());
        }
        let snap = snapshot(&sup, acked, daemon_pid);
        let mut cur = shared.lock().unwrap();
        if *cur != snap {
            *cur = snap;
            drop(cur);
            ctx.request_repaint();
        }
    }
    sup.flush();
}

// ----------------------------------------------------------------- app

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Crop,
    Exposure,
    Image,
    Focus,
    Device,
}

#[derive(Clone, Copy, PartialEq)]
enum DialogKind {
    New,
    Duplicate,
    Rename,
    Delete,
}

struct Dialog {
    kind: DialogKind,
    text: String,
}

struct BrioApp {
    tx: Sender<Cmd>,
    shared: Arc<Mutex<Snapshot>>,
    worker: Option<thread::JoinHandle<()>>,
    snap: Snapshot,
    cfg: Config,
    seen_version: u64,
    sent_seq: u64,
    tab: Tab,
    preview: Option<Preview>,
    preview_wanted: bool,
    was_focused: bool,
    tex: Option<TextureHandle>,
    last_frame: Option<Arc<Frame>>,
    dialog: Option<Dialog>,
    new_app: String,
    toast: Option<(String, Instant)>,
    snapshot_rx: Option<Receiver<Result<PathBuf, String>>>,
    autostart: bool,
}

const ACCENT: Color32 = Color32::from_rgb(0x3d, 0x8b, 0xfd);
const WARN: Color32 = Color32::from_rgb(0xe0, 0x9b, 0x2d);
const ERROR: Color32 = Color32::from_rgb(0xe5, 0x53, 0x4b);

impl BrioApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        cc.egui_ctx.all_styles_mut(|s| {
            s.spacing.slider_width = 210.0;
            s.spacing.item_spacing = Vec2::new(8.0, 7.0);
        });
        let shared = Arc::new(Mutex::new(Snapshot::default()));
        let (tx, rx) = mpsc::channel();
        let worker = {
            let (shared, ctx) = (shared.clone(), cc.egui_ctx.clone());
            thread::Builder::new()
                .name("camera".into())
                .spawn(move || worker(rx, shared, ctx))
                .ok()
        };
        BrioApp {
            tx,
            shared,
            worker,
            snap: Snapshot::default(),
            cfg: Config::default(),
            seen_version: 0,
            sent_seq: 0,
            tab: Tab::Crop,
            preview: None,
            preview_wanted: Config::load(&paths::config_file()).0.preview.autostart,
            was_focused: true,
            tex: None,
            last_frame: None,
            dialog: None,
            new_app: String::new(),
            toast: None,
            snapshot_rx: None,
            autostart: service::autostart_enabled(),
        }
    }

    fn notify(&mut self, msg: impl Into<String>) {
        self.toast = Some((msg.into(), Instant::now()));
    }

    /// Name of the profile the controls edit: the one on the camera now.
    fn edited(&self) -> String {
        let eff = &self.snap.effective.profile;
        if self.cfg.profile(eff).is_some() {
            eff.clone()
        } else {
            self.cfg.active_profile().name.clone()
        }
    }

    fn sync(&mut self) {
        self.snap = self.shared.lock().unwrap().clone();
        // Take the worker's config once it has seen all our edits, so a
        // reply never undoes a newer local change (e.g. mid slider drag).
        if self.snap.ready && self.snap.acked == self.sent_seq && self.snap.cfg_version != self.seen_version {
            self.cfg = self.snap.cfg.clone();
            self.seen_version = self.snap.cfg_version;
        }
        if let Some(rx) = &self.snapshot_rx
            && let Ok(res) = rx.try_recv()
        {
            self.snapshot_rx = None;
            match res {
                Ok(p) => self.notify(format!("Saved {}", p.display())),
                Err(e) => self.notify(e),
            }
        }
        if self
            .toast
            .as_ref()
            .is_some_and(|(_, t)| t.elapsed() > Duration::from_secs(6))
        {
            self.toast = None;
        }
    }

    fn range(&self, id: u32, fallback: (i32, i32, i32)) -> (i32, i32, i32) {
        self.snap
            .camera
            .as_ref()
            .and_then(|c| c.ranges.get(&id).copied())
            .unwrap_or(fallback)
    }

    // ------------------------------------------------------ preview

    fn manage_preview(&mut self, ctx: &egui::Context) {
        let focused = ctx.input(|i| i.focused);
        let regained = focused && !self.was_focused;
        self.was_focused = focused;
        let failed = self
            .preview
            .as_ref()
            .is_some_and(|p| matches!(p.state(), State::Failed(_)));
        if regained && failed {
            self.preview = None; // try again: the other app may be done
        }
        let cam = self.snap.camera.as_ref();
        let res = cam.and_then(|c| {
            c.resolutions
                .iter()
                .find(|r| r.id == self.cfg.preview.resolution)
                .or_else(|| c.resolutions.iter().find(|r| r.id == model::DEFAULT_RESOLUTION))
                .or(c.resolutions.first())
                .cloned()
        });
        let paused = self.cfg.preview.pause_when_unfocused && !focused;
        let want = match (cam, &res) {
            (Some(c), Some(r)) if self.preview_wanted && !paused => Some((c.devnode.clone(), r.clone())),
            _ => None,
        };
        match (&want, &self.preview) {
            (Some((dev, r)), Some(p)) if &p.devnode == dev && &p.resolution == r => {}
            (Some((dev, r)), _) => {
                self.preview = None;
                self.preview = Some(Preview::start(dev, r, ctx));
            }
            (None, Some(_)) => {
                self.preview = None;
                self.tex = None;
            }
            (None, None) => {}
        }
        if let Some(p) = &self.preview {
            let frame = p.shared.lock().unwrap().frame.take();
            if let Some(f) = frame {
                let img = egui::ColorImage::from_rgb([f.width, f.height], &f.rgb);
                match &mut self.tex {
                    Some(t) => t.set(img, TextureOptions::LINEAR),
                    None => self.tex = Some(ctx.load_texture("preview", img, TextureOptions::LINEAR)),
                }
                self.last_frame = Some(Arc::new(f));
            }
        }
    }

    fn preview_panel(&mut self, ui: &mut egui::Ui) {
        let bar_h = 34.0;
        let area = ui.available_size() - Vec2::new(0.0, bar_h + 8.0);
        let (rect, _) = ui.allocate_exact_size(area.max(Vec2::splat(10.0)), egui::Sense::hover());
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 8.0, Color32::from_gray(18));

        let message = |text: &str, color: Color32| {
            painter.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                text,
                egui::FontId::proportional(16.0),
                color,
            );
        };
        let state = self.preview.as_ref().map(|p| p.state());
        if self.snap.camera.is_none() {
            message(
                if self.snap.ready {
                    "No Logitech BRIO found.\nPlug it in; it is picked up automatically."
                } else {
                    "Looking for the camera…"
                },
                Color32::GRAY,
            );
        } else if let Some(State::Failed(msg)) = &state {
            message(msg, WARN);
        } else if let (Some(tex), Some(State::Running)) = (&self.tex, &state) {
            let size = tex.size_vec2();
            let scale = (rect.width() / size.x).min(rect.height() / size.y);
            let img = egui::Rect::from_center_size(rect.center(), size * scale);
            let uv = if self.cfg.preview.mirror {
                egui::Rect::from_min_max(egui::pos2(1.0, 0.0), egui::pos2(0.0, 1.0))
            } else {
                egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0))
            };
            painter.image(tex.id(), img, uv, Color32::WHITE);
            if self.cfg.preview.grid {
                let stroke = Stroke::new(1.0_f32, Color32::from_white_alpha(90));
                for i in 1..3 {
                    let f = i as f32 / 3.0;
                    let x = img.left() + img.width() * f;
                    let y = img.top() + img.height() * f;
                    painter.line_segment([egui::pos2(x, img.top()), egui::pos2(x, img.bottom())], stroke);
                    painter.line_segment([egui::pos2(img.left(), y), egui::pos2(img.right(), y)], stroke);
                }
            }
        } else if self.preview.is_some() {
            message("Starting preview…", Color32::GRAY);
        } else if self.preview_wanted {
            message("Preview paused while the window is in the background", Color32::GRAY);
        } else {
            message("Preview is off", Color32::GRAY);
        }

        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let has_cam = self.snap.camera.is_some();
            ui.add_enabled_ui(has_cam, |ui| {
                let label = if self.preview_wanted {
                    "Stop preview"
                } else {
                    "Start preview"
                };
                if ui.button(label).clicked() {
                    self.preview_wanted = !self.preview_wanted;
                    if self.preview_wanted {
                        self.preview = None;
                    }
                }
                if matches!(state, Some(State::Failed(_))) && ui.button("Retry").clicked() {
                    self.preview = None;
                }
                let resolutions = self
                    .snap
                    .camera
                    .as_ref()
                    .map(|c| c.resolutions.clone())
                    .unwrap_or_default();
                let current = resolutions
                    .iter()
                    .find(|r| r.id == self.cfg.preview.resolution)
                    .map_or("Resolution", |r| r.label);
                egui::ComboBox::from_id_salt("resolution")
                    .selected_text(current)
                    .show_ui(ui, |ui| {
                        for r in &resolutions {
                            ui.selectable_value(&mut self.cfg.preview.resolution, r.id.to_string(), r.label);
                        }
                    });
                ui.toggle_value(&mut self.cfg.preview.mirror, "Mirror");
                ui.toggle_value(&mut self.cfg.preview.grid, "Grid");
                let can_snap = self.last_frame.is_some() && matches!(state, Some(State::Running));
                if ui.add_enabled(can_snap, egui::Button::new("Save snapshot")).clicked()
                    && let Some(f) = self.last_frame.clone()
                {
                    let mirror = self.cfg.preview.mirror;
                    let (tx, rx) = mpsc::channel();
                    thread::spawn(move || {
                        let _ = tx.send(capture::save_png(&f, mirror, capture::snapshot_path()));
                    });
                    self.snapshot_rx = Some(rx);
                }
            });
            if let (Some(p), Some(State::Running)) = (&self.preview, &state) {
                let fps = p.shared.lock().unwrap().fps;
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.weak(format!("{}×{} · {fps:.0} fps", p.resolution.width, p.resolution.height));
                });
            }
        });
    }

    // ------------------------------------------------------ header

    fn header(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.heading(RichText::new("BrioCam").strong());
            match &self.snap.camera {
                Some(c) => {
                    status_dot(ui, Color32::from_rgb(0x4c, 0xb8, 0x6b));
                    ui.label(&c.model);
                    ui.weak(&c.devnode);
                }
                None => {
                    status_dot(ui, Color32::from_gray(110));
                    ui.label(RichText::new("not connected").color(Color32::GRAY));
                }
            }
            ui.separator();
            ui.label("Profile");
            let mut active = self.cfg.active.clone();
            egui::ComboBox::from_id_salt("profile")
                .selected_text(&active)
                .width(170.0)
                .show_ui(ui, |ui| {
                    for p in &self.cfg.profiles {
                        ui.selectable_value(&mut active, p.name.clone(), &p.name);
                    }
                });
            self.cfg.active = active;
            ui.menu_button("Profiles…", |ui| {
                if ui.button("New profile…").clicked() {
                    self.dialog = Some(Dialog {
                        kind: DialogKind::New,
                        text: self.cfg.unique_name("New profile"),
                    });
                    ui.close();
                }
                if ui.button("Duplicate…").clicked() {
                    let name = self.cfg.unique_name(&format!("{} copy", self.cfg.active));
                    self.dialog = Some(Dialog {
                        kind: DialogKind::Duplicate,
                        text: name,
                    });
                    ui.close();
                }
                if ui.button("Rename…").clicked() {
                    self.dialog = Some(Dialog {
                        kind: DialogKind::Rename,
                        text: self.cfg.active.clone(),
                    });
                    ui.close();
                }
                if ui
                    .add_enabled(self.cfg.profiles.len() > 1, egui::Button::new("Delete…"))
                    .clicked()
                {
                    self.dialog = Some(Dialog {
                        kind: DialogKind::Delete,
                        text: String::new(),
                    });
                    ui.close();
                }
            });
            ui.menu_button("Presets…", |ui| {
                ui.weak(format!("Apply to \u{201c}{}\u{201d}", self.edited()));
                for preset in PRESETS {
                    if ui.button(preset.name).clicked() {
                        let name = self.edited();
                        if let Some(p) = self.cfg.profile_mut(&name) {
                            (preset.apply)(&mut p.settings);
                        }
                        ui.close();
                    }
                }
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .button("Re-apply")
                    .on_hover_text("Write every setting of the profile to the camera again")
                    .clicked()
                {
                    let _ = self.tx.send(Cmd::Reapply);
                }
            });
        });
        if let Some(app) = &self.snap.effective.app {
            ui.label(
                RichText::new(format!(
                    "\u{201c}{}\u{201d} is in use because {app} has the camera open. The controls below edit that profile.",
                    self.snap.effective.profile
                ))
                .color(WARN),
            );
        }
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
        let Some(dialog) = &mut self.dialog else { return };
        let mut close = false;
        let mut confirm = false;
        let kind = dialog.kind;
        let resp = egui::Modal::new(egui::Id::new("profile-dialog")).show(ctx, |ui| {
            ui.set_width(320.0);
            let (title, button) = match kind {
                DialogKind::New => ("New profile", "Create"),
                DialogKind::Duplicate => ("Duplicate profile", "Duplicate"),
                DialogKind::Rename => ("Rename profile", "Rename"),
                DialogKind::Delete => ("Delete profile", "Delete"),
            };
            ui.heading(title);
            if kind == DialogKind::Delete {
                ui.label(format!(
                    "Delete \u{201c}{}\u{201d}? This cannot be undone.",
                    self.cfg.active
                ));
            } else {
                let r = ui.text_edit_singleline(&mut dialog.text);
                r.request_focus();
                if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    confirm = true;
                }
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button(button).clicked() {
                    confirm = true;
                }
                if ui.button("Cancel").clicked() {
                    close = true;
                }
            });
        });
        if resp.should_close() {
            close = true;
        }
        if confirm {
            let text = dialog.text.trim().to_string();
            let active = self.cfg.active.clone();
            match kind {
                DialogKind::New | DialogKind::Duplicate if !text.is_empty() => {
                    let name = self.cfg.unique_name(&text);
                    let settings = if kind == DialogKind::Duplicate {
                        self.cfg.active_profile().settings.clone()
                    } else {
                        Settings::default()
                    };
                    self.cfg.profiles.push(Profile {
                        name: name.clone(),
                        settings,
                        apps: Vec::new(),
                    });
                    self.cfg.active = name;
                }
                DialogKind::Rename if !text.is_empty() && text != active => {
                    let name = self.cfg.unique_name(&text);
                    if let Some(p) = self.cfg.profile_mut(&active) {
                        p.name = name.clone();
                    }
                    self.cfg.active = name;
                }
                DialogKind::Delete if self.cfg.profiles.len() > 1 => {
                    self.cfg.profiles.retain(|p| p.name != active);
                    self.cfg.active = self.cfg.profiles[0].name.clone();
                }
                _ => {}
            }
            close = true;
        }
        if close {
            self.dialog = None;
        }
    }

    // ------------------------------------------------------ controls

    fn controls(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            for (tab, label) in [
                (Tab::Crop, "Crop"),
                (Tab::Exposure, "Exposure"),
                (Tab::Image, "Image"),
                (Tab::Focus, "Focus"),
                (Tab::Device, "Device"),
            ] {
                ui.selectable_value(&mut self.tab, tab, label);
            }
        });
        ui.separator();
        let name = self.edited();
        if self.tab != Tab::Device {
            ui.weak(format!("Profile \u{201c}{name}\u{201d}"));
            ui.add_space(4.0);
        }
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            let Some(mut s) = self.cfg.profile(&name).map(|p| p.settings.clone()) else {
                return;
            };
            match self.tab {
                Tab::Crop => self.crop_tab(ui, &mut s),
                Tab::Exposure => self.exposure_tab(ui, &mut s),
                Tab::Image => self.image_tab(ui, &mut s),
                Tab::Focus => self.focus_tab(ui, &mut s),
                Tab::Device => self.device_tab(ui, &name),
            }
            if let Some(p) = self.cfg.profile_mut(&name) {
                p.settings = s;
            }
        });
    }

    fn crop_tab(&mut self, ui: &mut egui::Ui, s: &mut Settings) {
        let has_fov = self.snap.camera.as_ref().is_none_or(|c| c.has_fov);
        section(ui, "Field of view");
        ui.add_enabled_ui(has_fov, |ui| {
            ui.horizontal(|ui| {
                for fov in model::FOVS {
                    ui.selectable_value(&mut s.fov, fov, format!("{fov}°"));
                }
            });
        });
        hint(
            ui,
            "Diagonal angle the camera sees. 65° crops in on you; 90° fits a whole room.",
        );

        section(ui, "Zoom");
        let (zmin, zmax, _) = self.range(cid::ZOOM_ABSOLUTE, (100, 500, 1));
        ui.add(
            egui::Slider::new(&mut s.zoom, zmin..=zmax)
                .custom_formatter(|v, _| format!("{:.2}×", v / 100.0))
                .custom_parser(|t| {
                    t.trim()
                        .trim_end_matches(['×', 'x'])
                        .parse::<f64>()
                        .ok()
                        .map(|v| v * 100.0)
                }),
        );
        let zoomed = s.zoom > zmin;
        let (pmin, pmax, pstep) = self.range(cid::PAN_ABSOLUTE, (-36000, 36000, 3600));
        let (tmin, tmax, tstep) = self.range(cid::TILT_ABSOLUTE, (-36000, 36000, 3600));
        ui.add_enabled_ui(zoomed, |ui| {
            egui::Grid::new("pan-tilt").num_columns(2).show(ui, |ui| {
                ui.label("Pan");
                ui.add(
                    egui::Slider::new(&mut s.pan, pmin..=pmax)
                        .step_by(pstep as f64)
                        .custom_formatter(|v, _| format!("{:+.0}°", v / 3600.0)),
                );
                ui.end_row();
                ui.label("Tilt");
                ui.add(
                    egui::Slider::new(&mut s.tilt, tmin..=tmax)
                        .step_by(tstep as f64)
                        .custom_formatter(|v, _| format!("{:+.0}°", v / 3600.0)),
                );
                ui.end_row();
            });
            if ui.button("Center").clicked() {
                s.pan = 0;
                s.tilt = 0;
            }
        });
        if !zoomed {
            hint(ui, "Pan and tilt move the picture once you zoom in.");
        }
    }

    fn exposure_tab(&mut self, ui: &mut egui::Ui, s: &mut Settings) {
        section(ui, "HDR");
        ui.checkbox(&mut s.hdr, "High dynamic range");
        hint(ui, "Keeps faces visible against a bright window behind you.");

        section(ui, "Exposure");
        ui.checkbox(&mut s.auto_exposure, "Automatic exposure");
        ui.add_enabled_ui(!s.auto_exposure, |ui| {
            egui::Grid::new("exposure").num_columns(2).show(ui, |ui| {
                ui.label("Shutter");
                egui::ComboBox::from_id_salt("shutter")
                    .selected_text(format!("1/{} s", s.shutter))
                    .show_ui(ui, |ui| {
                        for sh in model::SHUTTERS {
                            ui.selectable_value(&mut s.shutter, sh, format!("1/{sh} s"));
                        }
                    });
                ui.end_row();
                ui.label("ISO");
                ui.add(egui::Slider::new(&mut s.iso, model::ISO_MIN..=model::ISO_MAX).step_by(100.0));
                ui.end_row();
            });
        });
        ui.checkbox(&mut s.low_light, "Low-light compensation (RightLight)");
        hint(
            ui,
            "Lets the frame rate drop in dim light for a brighter picture. Turn off for smooth video when streaming.",
        );

        section(ui, "Anti-flicker (all profiles)");
        let mut af = self.cfg.anti_flicker;
        egui::ComboBox::from_id_salt("antiflicker")
            .selected_text(anti_flicker_label(af))
            .show_ui(ui, |ui| {
                for v in [None, Some(50), Some(60), Some(0)] {
                    ui.selectable_value(&mut af, v, anti_flicker_label(v));
                }
            });
        self.cfg.anti_flicker = af;
        hint(
            ui,
            "Match your mains frequency to stop lights from flickering on camera.",
        );
    }

    fn image_tab(&mut self, ui: &mut egui::Ui, s: &mut Settings) {
        section(ui, "Picture");
        egui::Grid::new("image").num_columns(2).show(ui, |ui| {
            for (label, id, v) in [
                ("Brightness", cid::BRIGHTNESS, &mut s.brightness),
                ("Contrast", cid::CONTRAST, &mut s.contrast),
                ("Saturation", cid::SATURATION, &mut s.saturation),
                ("Sharpness", cid::SHARPNESS, &mut s.sharpness),
            ] {
                let (min, max, step) = self.range(id, (0, 255, 1));
                ui.label(label);
                ui.add(egui::Slider::new(v, min..=max).step_by(step as f64));
                ui.end_row();
            }
        });
        if ui.button("Reset picture").clicked() {
            let d = Settings::default();
            (s.brightness, s.contrast, s.saturation, s.sharpness) =
                (d.brightness, d.contrast, d.saturation, d.sharpness);
        }

        section(ui, "White balance");
        ui.checkbox(&mut s.auto_white_balance, "Automatic white balance");
        let (min, max, step) = self.range(cid::WHITE_BALANCE_TEMPERATURE, (2000, 7500, 10));
        ui.add_enabled(
            !s.auto_white_balance,
            egui::Slider::new(&mut s.white_balance, min..=max)
                .step_by(step as f64)
                .suffix(" K")
                .text("Temperature"),
        );
        hint(ui, "Lower is warmer (more orange), higher is cooler (more blue).");
    }

    fn focus_tab(&mut self, ui: &mut egui::Ui, s: &mut Settings) {
        section(ui, "Focus");
        ui.checkbox(&mut s.autofocus, "Autofocus");
        let (min, max, step) = self.range(cid::FOCUS_ABSOLUTE, (0, 255, 5));
        ui.add_enabled(
            !s.autofocus,
            egui::Slider::new(&mut s.focus, min..=max)
                .step_by(step as f64)
                .text("Distance"),
        );
        hint(
            ui,
            "Manual focus stops the camera hunting when you move or hold things up.",
        );
    }

    fn device_tab(&mut self, ui: &mut egui::Ui, profile: &str) {
        section(ui, "Camera");
        match self.snap.camera.clone() {
            Some(c) => {
                egui::Grid::new("info").num_columns(2).show(ui, |ui| {
                    for (k, v) in [
                        ("Model", c.model.as_str()),
                        ("Name", c.name.as_str()),
                        ("Device", c.devnode.as_str()),
                        ("Serial", c.serial.as_str()),
                        ("Firmware", c.firmware.as_str()),
                        ("USB", c.usb.as_str()),
                    ] {
                        if !v.is_empty() {
                            ui.weak(k);
                            ui.label(v);
                            ui.end_row();
                        }
                    }
                });
                ui.add_enabled_ui(c.has_mic, |ui| {
                    ui.horizontal(|ui| {
                        ui.label("Microphone (all profiles)");
                        let mut mic = self.cfg.microphone;
                        let label = |m: Option<bool>| match m {
                            None => "Leave as is",
                            Some(true) => "On",
                            Some(false) => "Off",
                        };
                        egui::ComboBox::from_id_salt("mic")
                            .selected_text(label(mic))
                            .show_ui(ui, |ui| {
                                for v in [None, Some(true), Some(false)] {
                                    ui.selectable_value(&mut mic, v, label(v));
                                }
                            });
                        self.cfg.microphone = mic;
                    });
                });
            }
            None => {
                ui.label("Not connected.");
            }
        }

        section(ui, &format!("Apps that switch to \u{201c}{profile}\u{201d}"));
        hint(
            ui,
            "While one of these apps has the camera open, this profile is used instead of the selected one.",
        );
        let mut remove = None;
        if let Some(p) = self.cfg.profile(profile) {
            for (i, app) in p.apps.iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.monospace(app);
                    if ui.small_button("Remove").clicked() {
                        remove = Some(i);
                    }
                });
            }
        }
        let mut add: Option<String> = None;
        ui.horizontal(|ui| {
            let r = ui.add(
                egui::TextEdit::singleline(&mut self.new_app)
                    .hint_text("zoom, firefox, us.zoom.Zoom …")
                    .desired_width(190.0),
            );
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if (ui.button("Add").clicked() || enter) && !self.new_app.trim().is_empty() {
                add = Some(self.new_app.trim().to_string());
                self.new_app.clear();
            }
        });
        if !self.snap.holders.is_empty() {
            ui.weak("Using the camera now:");
            for h in self.snap.holders.clone() {
                ui.horizontal(|ui| {
                    ui.label(format!("{} (pid {})", h.display_name(), h.pid));
                    if let Some(name) = h.suggestions().first()
                        && ui.small_button(format!("Add \u{201c}{name}\u{201d}")).clicked()
                    {
                        add = Some(name.clone());
                    }
                });
            }
        }
        if let Some(p) = self.cfg.profile_mut(profile) {
            if let Some(i) = remove {
                p.apps.remove(i);
            }
            if let Some(a) = add
                && !p.apps.iter().any(|x| x.eq_ignore_ascii_case(&a))
            {
                p.apps.push(a);
            }
        }

        section(ui, "Background daemon");
        hint(
            ui,
            "Applies your profile when the camera is plugged in or an app opens it, and switches per-app \
             profiles. While this window is open and no daemon runs, the window does it.",
        );
        ui.horizontal(|ui| match self.snap.daemon_pid {
            Some(pid) => {
                ui.label(RichText::new(format!("Running (pid {pid})")).color(Color32::from_rgb(0x4c, 0xb8, 0x6b)));
                if ui.button("Stop").clicked()
                    && let Err(e) = service::stop_daemon()
                {
                    self.notify(format!("Could not stop the daemon: {e}"));
                }
            }
            None => {
                ui.label("Not running");
                if ui.button("Start").clicked() {
                    match service::spawn_daemon() {
                        Ok(()) => self.notify("Daemon started"),
                        Err(e) => self.notify(format!("Could not start the daemon: {e}")),
                    }
                }
            }
        });
        let mut autostart = self.autostart;
        if ui.checkbox(&mut autostart, "Start the daemon when I log in").changed() {
            match service::set_autostart(autostart) {
                Ok(()) => self.autostart = autostart,
                Err(e) => self.notify(format!("Could not change autostart: {e}")),
            }
        }
        if self.autostart && std::env::var_os("APPIMAGE").is_some() {
            hint(
                ui,
                "Autostart points at this AppImage file. If you move it, turn this off and on again.",
            );
        }

        section(ui, "Preview");
        ui.checkbox(
            &mut self.cfg.preview.autostart,
            "Start the preview when the window opens",
        );
        ui.checkbox(
            &mut self.cfg.preview.pause_when_unfocused,
            "Pause the preview while this window is in the background",
        );
        hint(ui, "Only one app can show the camera's video at a time.");

        ui.add_space(8.0);
        egui::CollapsingHeader::new("Activity log").show(ui, |ui| {
            egui::ScrollArea::vertical()
                .max_height(180.0)
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    for line in &self.snap.log {
                        ui.monospace(RichText::new(line).size(11.0));
                    }
                });
        });
        ui.weak(format!(
            "BrioCam {VERSION} · config: {}",
            paths::config_file().display()
        ));
    }

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if let Some((msg, _)) = &self.toast {
                ui.label(RichText::new(msg).color(ACCENT));
            } else if let Some(e) = self.snap.errors.first() {
                let more = if self.snap.errors.len() > 1 {
                    format!(" (+{} more)", self.snap.errors.len() - 1)
                } else {
                    String::new()
                };
                ui.label(RichText::new(format!("{e}{more}")).color(ERROR));
            } else if let Some(line) = self.snap.log.last() {
                ui.weak(line);
            }
        });
    }
}

fn section(ui: &mut egui::Ui, title: &str) {
    ui.add_space(10.0);
    ui.label(RichText::new(title).strong());
}

fn hint(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).size(12.0).weak());
}

fn status_dot(ui: &mut egui::Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(10.0), egui::Sense::hover());
    ui.painter().circle_filled(rect.center(), 4.5, color);
}

fn anti_flicker_label(v: Option<u32>) -> &'static str {
    match v {
        None => "Leave as is",
        Some(50) => "50 Hz (Europe, Asia, Africa)",
        Some(60) => "60 Hz (Americas)",
        _ => "Off",
    }
}

impl eframe::App for BrioApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.sync();
        let before = self.cfg.clone();
        self.manage_preview(ctx);

        egui::TopBottomPanel::top("header").show(ctx, |ui| {
            ui.add_space(4.0);
            self.header(ui);
            ui.add_space(2.0);
        });
        egui::TopBottomPanel::bottom("status").show(ctx, |ui| self.status_bar(ui));
        egui::SidePanel::right("controls")
            .resizable(true)
            .default_width(400.0)
            .min_width(340.0)
            .show(ctx, |ui| {
                ui.add_space(4.0);
                self.controls(ui);
            });
        egui::CentralPanel::default().show(ctx, |ui| self.preview_panel(ui));
        self.dialogs(ctx);

        if self.cfg != before {
            self.sent_seq += 1;
            let _ = self.tx.send(Cmd::Config(self.sent_seq, self.cfg.clone()));
        }
        if self.toast.is_some() {
            ctx.request_repaint_after(Duration::from_secs(1));
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.preview = None;
        let _ = self.tx.send(Cmd::Shutdown);
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
    }
}

pub fn run() -> i32 {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("BrioCam")
            .with_app_id(service::APP_ID)
            .with_inner_size([1180.0, 720.0])
            .with_min_inner_size([760.0, 480.0]),
        ..Default::default()
    };
    match eframe::run_native("BrioCam", options, Box::new(|cc| Ok(Box::new(BrioApp::new(cc))))) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("briocam: cannot open a window: {e}");
            eprintln!("Use `briocam --help` for the command-line tools.");
            1
        }
    }
}

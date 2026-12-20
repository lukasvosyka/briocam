//! `briocam get | set | profile | probe | daemon`.

use std::thread;
use std::time::Duration;

use serde_json::{Value, json};

use crate::camera::Camera;
use crate::config::{Config, Settings};
use crate::supervisor::{self, Supervisor};
use crate::v4l2::{self, Device};
use crate::{capture, consumers, model, paths, service, uvc};

pub const USAGE: &str = "\
BrioCam: Logitech BRIO controls for Linux

Usage:
  briocam                      open the window
  briocam daemon [--quiet]     apply profiles in the background (hotplug, per-app)
  briocam get                  show what the camera is set to now
  briocam set KEY=VALUE…       change the active profile (or --profile NAME) and apply it
  briocam profile list         list profiles
  briocam profile use NAME     make NAME the active profile and apply it
  briocam probe                dump every control and extension unit as JSON (read-only)
  briocam snapshot [FILE] [--resolution 1080p30] [--mirror]
                               save one frame as PNG (default: your Pictures folder)
  briocam --version

Keys for `set`:
  fov=90|78|65          zoom=100…500 (or 1.5x)      pan=DEG  tilt=DEG
  hdr=on|off            exposure=auto|1/250|250      iso=100…1600
  lowlight=on|off       brightness= contrast= saturation= sharpness=0…255
  wb=auto|KELVIN        focus=auto|0…255
  antiflicker=50|60|off|keep   mic=on|off|keep       (these two apply to all profiles)
";

fn first_camera() -> Result<Camera, String> {
    let info = uvc::find_cameras().into_iter().next().ok_or("no Logitech BRIO found")?;
    let devnode = info.devnode.clone();
    Camera::open(info).map_err(|e| format!("cannot open {devnode}: {e}"))
}

fn parse_bool(v: &str) -> Result<bool, String> {
    match v.to_ascii_lowercase().as_str() {
        "on" | "true" | "yes" | "1" => Ok(true),
        "off" | "false" | "no" | "0" => Ok(false),
        _ => Err(format!("expected on or off, got {v:?}")),
    }
}

fn parse_int(v: &str) -> Result<i32, String> {
    v.trim().parse().map_err(|_| format!("expected a number, got {v:?}"))
}

/// Apply one `key=value` to a profile's settings or the device options.
pub fn assign(cfg: &mut Config, profile: &str, arg: &str) -> Result<(), String> {
    let (key, value) = arg
        .split_once('=')
        .ok_or_else(|| format!("expected KEY=VALUE, got {arg:?}"))?;
    let (key, value) = (key.trim().to_ascii_lowercase(), value.trim());
    match key.as_str() {
        "antiflicker" => {
            cfg.anti_flicker = match value {
                "keep" => None,
                "off" | "0" => Some(0),
                "50" => Some(50),
                "60" => Some(60),
                _ => return Err("antiflicker takes 50, 60, off or keep".into()),
            };
            return Ok(());
        }
        "mic" | "microphone" => {
            cfg.microphone = if value == "keep" {
                None
            } else {
                Some(parse_bool(value)?)
            };
            return Ok(());
        }
        _ => {}
    }
    let s: &mut Settings = &mut cfg
        .profile_mut(profile)
        .ok_or_else(|| format!("no profile named {profile:?}"))?
        .settings;
    match key.as_str() {
        "fov" => {
            let fov = parse_int(value.trim_end_matches('°'))? as u32;
            model::fov_to_raw(fov).ok_or("fov takes 90, 78 or 65")?;
            s.fov = fov;
        }
        "zoom" => {
            s.zoom = match value.strip_suffix(['x', '×']) {
                Some(f) => (f.parse::<f64>().map_err(|_| format!("bad zoom {value:?}"))? * 100.0).round() as i32,
                None => parse_int(value)?,
            }
        }
        "pan" => s.pan = parse_int(value.trim_end_matches('°'))? * 3600,
        "tilt" => s.tilt = parse_int(value.trim_end_matches('°'))? * 3600,
        "hdr" => s.hdr = parse_bool(value)?,
        "exposure" | "shutter" => {
            if value == "auto" {
                s.auto_exposure = true;
            } else {
                s.auto_exposure = false;
                s.shutter = parse_int(value.trim_start_matches("1/"))?.max(1) as u32;
            }
        }
        "iso" => {
            s.iso = parse_int(value)?.clamp(model::ISO_MIN as i32, model::ISO_MAX as i32) as u32;
            s.auto_exposure = false;
        }
        "lowlight" | "rightlight" => s.low_light = parse_bool(value)?,
        "brightness" => s.brightness = parse_int(value)?,
        "contrast" => s.contrast = parse_int(value)?,
        "saturation" => s.saturation = parse_int(value)?,
        "sharpness" => s.sharpness = parse_int(value)?,
        "wb" | "whitebalance" => {
            if value == "auto" {
                s.auto_white_balance = true;
            } else {
                s.auto_white_balance = false;
                s.white_balance = parse_int(value.trim_end_matches(['K', 'k']))?;
            }
        }
        "focus" => {
            if value == "auto" {
                s.autofocus = true;
            } else {
                s.autofocus = false;
                s.focus = parse_int(value)?;
            }
        }
        _ => return Err(format!("unknown key {key:?} (see briocam --help)")),
    }
    Ok(())
}

/// Write a changed config and, if the camera is present and no daemon will
/// pick the change up, apply the profile that is in effect.
fn save_and_apply(cfg: &Config) -> Result<(), String> {
    let path = paths::config_file();
    cfg.save(&path)
        .map_err(|e| format!("cannot save {}: {e}", path.display()))?;
    if service::daemon_pid().is_some() {
        println!("saved; the running daemon applies it");
        return Ok(());
    }
    let cam = match first_camera() {
        Ok(c) => c,
        Err(e) => {
            println!("saved ({e}; it is applied when the camera is plugged in and the daemon runs)");
            return Ok(());
        }
    };
    let holders = consumers::holders(&cam.info.nodes, std::process::id() as i32);
    let eff = supervisor::choose(cfg, &holders);
    let settings = &cfg.profile(&eff.profile).unwrap_or(cfg.active_profile()).settings;
    let errors = cam.apply(&cam.plan(
        settings,
        crate::camera::DeviceOptions {
            anti_flicker: cfg.anti_flicker,
            microphone: cfg.microphone,
        },
    ));
    println!(
        "applied profile \u{201c}{}\u{201d} to {}",
        eff.profile, cam.info.devnode
    );
    for e in &errors {
        eprintln!("warning: {e}");
    }
    Ok(())
}

fn get() -> Result<(), String> {
    let cam = first_camera()?;
    let (settings, opts) = cam.read_settings();
    println!(
        "{} at {} (serial {}, firmware {})",
        cam.info.model.name, cam.info.devnode, cam.info.serial, cam.firmware
    );
    let out = json!({
        "settings": settings,
        "antiFlicker": opts.anti_flicker,
        "microphone": opts.microphone,
    });
    println!("{}", serde_json::to_string_pretty(&out).unwrap());
    Ok(())
}

fn set(args: &[String]) -> Result<(), String> {
    let (mut cfg, err) = Config::load(&paths::config_file());
    if let Some(e) = err {
        eprintln!("warning: {e}");
    }
    let mut profile = cfg.active.clone();
    let mut assignments = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == "--profile" || a == "-p" {
            profile = it.next().ok_or("--profile needs a name")?.clone();
            if cfg.profile(&profile).is_none() {
                return Err(format!("no profile named {profile:?}"));
            }
        } else {
            assignments.push(a);
        }
    }
    if assignments.is_empty() {
        return Err("nothing to set (see briocam --help)".into());
    }
    for a in assignments {
        assign(&mut cfg, &profile, a)?;
    }
    cfg.normalize();
    save_and_apply(&cfg)
}

fn profile(args: &[String]) -> Result<(), String> {
    let (mut cfg, err) = Config::load(&paths::config_file());
    if let Some(e) = err {
        eprintln!("warning: {e}");
    }
    match args.first().map(String::as_str) {
        None | Some("list") => {
            for p in &cfg.profiles {
                let mark = if p.name == cfg.active { "*" } else { " " };
                let apps = if p.apps.is_empty() {
                    String::new()
                } else {
                    format!("  (apps: {})", p.apps.join(", "))
                };
                println!("{mark} {}{apps}", p.name);
            }
            Ok(())
        }
        Some("use") | Some("apply") => {
            let name = args.get(1).ok_or("which profile?")?;
            let found = cfg
                .profiles
                .iter()
                .find(|p| p.name.eq_ignore_ascii_case(name))
                .ok_or_else(|| format!("no profile named {name:?}"))?;
            cfg.active = found.name.clone();
            save_and_apply(&cfg)
        }
        Some(other) => Err(format!("unknown profile command {other:?}")),
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Read-only dump of everything the camera exposes.
fn probe() -> Result<(), String> {
    let info = uvc::find_cameras().into_iter().next().ok_or("no Logitech BRIO found")?;
    let dev = Device::open(&info.devnode, false).map_err(|e| format!("cannot open {}: {e}", info.devnode))?;
    let controls: Vec<Value> = dev
        .controls()
        .into_iter()
        .map(|c| {
            let value = dev.get_ctrl(c.id).ok();
            let mut v = serde_json::to_value(&c).unwrap();
            v["value"] = json!(value);
            v["id"] = json!(format!("0x{:08x}", c.id));
            v
        })
        .collect();
    let units: Vec<Value> = info
        .extension_units()
        .into_iter()
        .map(|u| {
            let selectors: Vec<Value> = u
                .selectors()
                .into_iter()
                .map(|sel| {
                    let mut info_b = [0u8; 1];
                    let info_ok = dev.xu_query(u.id, sel, v4l2::UVC_GET_INFO, &mut info_b).is_ok();
                    let len = dev.xu_len(u.id, sel).ok();
                    let mut entry = json!({ "selector": sel, "len": len });
                    if info_ok {
                        entry["info"] = json!(info_b[0]);
                    }
                    if let Some(len) = len.filter(|&l| l > 0 && l <= 1024)
                        && info_ok
                        && info_b[0] & 0x01 != 0
                    {
                        for (name, q) in [
                            ("cur", v4l2::UVC_GET_CUR),
                            ("min", v4l2::UVC_GET_MIN),
                            ("max", v4l2::UVC_GET_MAX),
                            ("res", v4l2::UVC_GET_RES),
                            ("def", v4l2::UVC_GET_DEF),
                        ] {
                            let mut b = vec![0u8; len];
                            if dev.xu_query(u.id, sel, q, &mut b).is_ok() {
                                entry[name] = json!(hex(&b));
                            }
                        }
                    }
                    entry
                })
                .collect();
            json!({ "unit": u.id, "guid": u.guid, "selectors": selectors })
        })
        .collect();
    let out = json!({
        "model": info.model.name,
        "devnode": info.devnode,
        "nodes": info.nodes,
        "usb": { "vendor": info.vendor, "product": info.product, "serial": info.serial, "path": info.usb_dir },
        "controls": controls,
        "extensionUnits": units,
        "formats": dev.formats(),
    });
    println!("{}", serde_json::to_string_pretty(&out).unwrap());
    Ok(())
}

fn snapshot(args: &[String]) -> Result<(), String> {
    let (mut res_id, mut mirror, mut file) = ("1080p30".to_string(), false, None);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--resolution" | "-r" => res_id = it.next().ok_or("--resolution needs a value")?.clone(),
            "--mirror" => mirror = true,
            _ if a.starts_with('-') => return Err(format!("unknown option {a:?}")),
            _ => file = Some(std::path::PathBuf::from(a)),
        }
    }
    let cam = first_camera()?;
    let available = cam.resolutions();
    let res = available.iter().find(|r| r.id == res_id).ok_or_else(|| {
        let ids: Vec<&str> = available.iter().map(|r| r.id).collect();
        format!("unknown resolution {res_id:?}; this camera offers {}", ids.join(", "))
    })?;
    // ~2/3 s of frames first, so auto exposure and white balance settle.
    let (frame, fps) = capture::grab(&cam.info.devnode, res, res.fps * 2 / 3)?;
    let path = capture::save_png(&frame, mirror, file.unwrap_or_else(capture::snapshot_path))?;
    println!(
        "saved {}×{} frame to {} (camera ran at {fps:.0} fps)",
        frame.width,
        frame.height,
        path.display()
    );
    Ok(())
}

pub fn daemon(args: &[String]) -> i32 {
    let quiet = args.iter().any(|a| a == "-q" || a == "--quiet");
    let _lock = match service::acquire_lock() {
        Ok(l) => l,
        Err(pid) => {
            let pid = pid.map(|p| format!(" (pid {p})")).unwrap_or_default();
            eprintln!("briocam: the daemon is already running{pid}");
            return 1;
        }
    };
    let mut sup = Supervisor::new(paths::config_file(), true, !quiet);
    sup.note(format!(
        "briocam {} daemon started, pid {}",
        crate::VERSION,
        std::process::id()
    ));
    loop {
        sup.tick();
        thread::sleep(Duration::from_millis(500));
    }
}

pub fn run(cmd: &str, args: &[String]) -> i32 {
    let result = match cmd {
        "get" => get(),
        "set" => set(args),
        "profile" | "profiles" => profile(args),
        "probe" => probe(),
        "snapshot" => snapshot(args),
        _ => Err(format!("unknown command {cmd:?}\n\n{USAGE}")),
    };
    match result {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("briocam: {e}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn assignments() {
        let mut c = Config::default();
        for a in [
            "fov=78",
            "hdr=off",
            "zoom=1.5x",
            "pan=2",
            "exposure=1/250",
            "wb=5000K",
            "focus=40",
            "mic=off",
            "antiflicker=50",
        ] {
            assign(&mut c, "Default", a).unwrap();
        }
        let s = &c.profiles[0].settings;
        assert_eq!((s.fov, s.hdr, s.zoom, s.pan), (78, false, 150, 7200));
        assert_eq!((s.auto_exposure, s.shutter), (false, 250));
        assert_eq!(
            (s.auto_white_balance, s.white_balance, s.autofocus, s.focus),
            (false, 5000, false, 40)
        );
        assert_eq!((c.microphone, c.anti_flicker), (Some(false), Some(50)));
        assert!(assign(&mut c, "Default", "fov=80").is_err());
        assert!(assign(&mut c, "Default", "bogus=1").is_err());
        assert!(assign(&mut c, "Nope", "hdr=on").is_err());
    }
}

//! Profiles and preferences, stored as JSON in ~/.config/briocam/config.json.

use std::fs;
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::model;

/// Every camera setting a profile holds.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Field of view in degrees: 90, 78 or 65.
    pub fov: u32,
    /// 100 = no zoom, 500 = 5×.
    pub zoom: i32,
    /// Pan and tilt in arc seconds (3600 = 1°); only take effect when zoomed in.
    pub pan: i32,
    pub tilt: i32,

    pub hdr: bool,
    pub auto_exposure: bool,
    /// Manual shutter speed as the denominator of 1/x s.
    pub shutter: u32,
    pub iso: u32,
    /// RightLight: let the frame rate drop in dim light for a brighter image.
    pub low_light: bool,

    pub brightness: i32,
    pub contrast: i32,
    pub saturation: i32,
    pub sharpness: i32,
    pub auto_white_balance: bool,
    /// Kelvin.
    pub white_balance: i32,

    pub autofocus: bool,
    pub focus: i32,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            fov: 90,
            zoom: 100,
            pan: 0,
            tilt: 0,
            hdr: true,
            auto_exposure: true,
            shutter: 60,
            iso: 100,
            low_light: true,
            brightness: 128,
            contrast: 128,
            saturation: 128,
            sharpness: 128,
            auto_white_balance: true,
            white_balance: 4000,
            autofocus: true,
            focus: 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Profile {
    pub name: String,
    pub settings: Settings,
    /// Process names, executables or Flatpak ids. While one of them has the
    /// camera open, this profile is used instead of the active one.
    pub apps: Vec<String>,
}

impl Default for Profile {
    fn default() -> Self {
        Profile {
            name: DEFAULT_PROFILE.into(),
            settings: Settings::default(),
            apps: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PreviewPrefs {
    pub resolution: String,
    pub mirror: bool,
    pub grid: bool,
    /// Start the preview as soon as the window opens.
    pub autostart: bool,
    /// Stop the preview while the window is in the background, so other
    /// apps can use the camera (only one process can stream at a time).
    pub pause_when_unfocused: bool,
}

impl Default for PreviewPrefs {
    fn default() -> Self {
        PreviewPrefs {
            resolution: model::DEFAULT_RESOLUTION.into(),
            mirror: true,
            grid: false,
            autostart: true,
            pause_when_unfocused: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Name of the profile used when no per-app profile matches.
    pub active: String,
    pub profiles: Vec<Profile>,
    /// Anti-flicker mains frequency: 0 (off), 50 or 60; `null` leaves the
    /// camera's own setting alone.
    pub anti_flicker: Option<u32>,
    /// Built-in microphone on/off; `null` leaves it alone.
    pub microphone: Option<bool>,
    pub preview: PreviewPrefs,
}

pub const DEFAULT_PROFILE: &str = "Default";

impl Default for Config {
    fn default() -> Self {
        Config {
            active: DEFAULT_PROFILE.into(),
            profiles: vec![Profile::default()],
            anti_flicker: None,
            microphone: None,
            preview: PreviewPrefs::default(),
        }
    }
}

impl Config {
    /// Load the config; a missing file gives the defaults, a corrupt one is
    /// moved aside (and reported) so it is never silently overwritten.
    pub fn load(path: &Path) -> (Config, Option<String>) {
        let text = match fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return (Config::default(), None),
            Err(e) => return (Config::default(), Some(format!("cannot read {}: {e}", path.display()))),
        };
        match serde_json::from_str::<Config>(&text) {
            Ok(mut c) => {
                c.normalize();
                (c, None)
            }
            Err(e) => {
                let backup = path.with_extension(format!("json.corrupt-{}", crate::paths::timestamp()));
                let _ = fs::rename(path, &backup);
                (
                    Config::default(),
                    Some(format!(
                        "{} was unreadable ({e}); moved to {}",
                        path.display(),
                        backup.display()
                    )),
                )
            }
        }
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        fs::write(
            &tmp,
            serde_json::to_string_pretty(self).map_err(io::Error::other)? + "\n",
        )?;
        fs::rename(tmp, path)
    }

    /// At least one profile, unique non-empty names, and a valid `active`.
    pub fn normalize(&mut self) {
        let mut seen: Vec<String> = Vec::new();
        for p in &mut self.profiles {
            let base = if p.name.trim().is_empty() {
                "Profile".to_string()
            } else {
                p.name.trim().to_string()
            };
            let mut name = base.clone();
            let mut n = 2;
            while seen.iter().any(|s| s.eq_ignore_ascii_case(&name)) {
                name = format!("{base} {n}");
                n += 1;
            }
            p.name = name.clone();
            p.apps.retain(|a| !a.trim().is_empty());
            seen.push(name);
        }
        if self.profiles.is_empty() {
            self.profiles.push(Profile::default());
        }
        if self.profile(&self.active).is_none() {
            self.active = self.profiles[0].name.clone();
        }
        if !matches!(self.anti_flicker, None | Some(0 | 50 | 60)) {
            self.anti_flicker = None;
        }
    }

    pub fn profile(&self, name: &str) -> Option<&Profile> {
        self.profiles.iter().find(|p| p.name == name)
    }

    pub fn profile_mut(&mut self, name: &str) -> Option<&mut Profile> {
        self.profiles.iter_mut().find(|p| p.name == name)
    }

    pub fn active_profile(&self) -> &Profile {
        self.profile(&self.active).unwrap_or(&self.profiles[0])
    }

    /// A profile name not used yet, based on `base`.
    pub fn unique_name(&self, base: &str) -> String {
        let base = base.trim();
        let base = if base.is_empty() { "Profile" } else { base };
        if self.profile(base).is_none() {
            return base.to_string();
        }
        (2..)
            .map(|n| format!("{base} {n}"))
            .find(|n| self.profile(n).is_none())
            .unwrap()
    }
}

/// One-click starting points; each changes only the settings it is about.
pub struct Preset {
    pub name: &'static str,
    pub apply: fn(&mut Settings),
}

pub const PRESETS: &[Preset] = &[
    Preset {
        name: "Reset everything",
        apply: |s| *s = Settings::default(),
    },
    Preset {
        name: "Wide (90°)",
        apply: |s| s.fov = 90,
    },
    Preset {
        name: "Medium (78°)",
        apply: |s| s.fov = 78,
    },
    Preset {
        name: "Narrow (65°)",
        apply: |s| s.fov = 65,
    },
    Preset {
        name: "Zoom 1.5×",
        apply: |s| {
            s.zoom = 150;
            s.pan = 0;
            s.tilt = 0;
        },
    },
    Preset {
        name: "Zoom 2×",
        apply: |s| {
            s.zoom = 200;
            s.pan = 0;
            s.tilt = 0;
        },
    },
    Preset {
        name: "Streaming (steady frame rate)",
        apply: |s| {
            s.auto_exposure = true;
            s.low_light = false;
        },
    },
    Preset {
        name: "Dim room (brighter, lower fps)",
        apply: |s| {
            s.auto_exposure = true;
            s.low_light = true;
            s.hdr = true;
        },
    },
    Preset {
        name: "Black & white",
        apply: |s| s.saturation = 0,
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_json_fills_defaults() {
        let c: Config = serde_json::from_str(r#"{"profiles":[{"name":"Call","settings":{"fov":78}}]}"#).unwrap();
        let mut c = c;
        c.normalize();
        assert_eq!(c.active, "Call");
        assert_eq!(c.profiles[0].settings.fov, 78);
        assert_eq!(c.profiles[0].settings.zoom, 100);
    }

    #[test]
    fn normalize_dedupes_names() {
        let mut c = Config::default();
        c.profiles.push(Profile {
            name: "default".into(),
            ..Profile::default()
        });
        c.profiles.push(Profile {
            name: "  ".into(),
            ..Profile::default()
        });
        c.normalize();
        let names: Vec<_> = c.profiles.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["Default", "default 2", "Profile"]);
        assert_eq!(c.unique_name("Default"), "Default 2");
    }

    #[test]
    fn save_and_load_round_trip() {
        let dir = std::env::temp_dir().join(format!("briocam-test-{}", std::process::id()));
        let path = dir.join("config.json");
        let mut c = Config {
            microphone: Some(false),
            ..Config::default()
        };
        c.profiles[0].settings.hdr = false;
        c.save(&path).unwrap();
        let (loaded, err) = Config::load(&path);
        assert!(err.is_none());
        assert_eq!(loaded, c);
        fs::write(&path, "{ nope").unwrap();
        let (fallback, err) = Config::load(&path);
        assert_eq!(fallback, Config::default());
        assert!(err.unwrap().contains("moved to"));
        let _ = fs::remove_dir_all(dir);
    }
}

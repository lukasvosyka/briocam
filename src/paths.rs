//! XDG locations.

use std::env;
use std::fs;
use std::path::PathBuf;

pub fn home() -> PathBuf {
    env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"))
}

fn xdg(var: &str, fallback: &str) -> PathBuf {
    match env::var_os(var) {
        Some(v) if !v.is_empty() => PathBuf::from(v),
        _ => home().join(fallback),
    }
}

pub fn config_dir() -> PathBuf {
    xdg("XDG_CONFIG_HOME", ".config").join("briocam")
}

pub fn config_file() -> PathBuf {
    config_dir().join("config.json")
}

pub fn autostart_dir() -> PathBuf {
    xdg("XDG_CONFIG_HOME", ".config").join("autostart")
}

/// Per-session directory for the daemon lock and log.
pub fn runtime_dir() -> PathBuf {
    let base = match env::var_os("XDG_RUNTIME_DIR") {
        Some(v) if !v.is_empty() => PathBuf::from(v),
        // SAFETY: getuid() has no preconditions.
        _ => PathBuf::from(format!("/tmp/briocam-{}", unsafe { libc::getuid() })),
    };
    let dir = base.join("briocam");
    let _ = fs::create_dir_all(&dir);
    dir
}

/// XDG_PICTURES_DIR from user-dirs.dirs, else ~/Pictures.
pub fn pictures_dir() -> PathBuf {
    let file = xdg("XDG_CONFIG_HOME", ".config").join("user-dirs.dirs");
    if let Ok(text) = fs::read_to_string(file) {
        for line in text.lines() {
            if let Some(v) = line.trim().strip_prefix("XDG_PICTURES_DIR=") {
                let v = v.trim().trim_matches('"');
                let v = v.replace("$HOME", &home().to_string_lossy());
                if !v.is_empty() {
                    return PathBuf::from(v);
                }
            }
        }
    }
    home().join("Pictures")
}

/// Local time as `YYYYMMDD-HHMMSS`, for file names.
pub fn timestamp() -> String {
    // SAFETY: time() and localtime_r() with valid pointers.
    unsafe {
        let t = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        format!(
            "{:04}{:02}{:02}-{:02}{:02}{:02}",
            tm.tm_year + 1900,
            tm.tm_mon + 1,
            tm.tm_mday,
            tm.tm_hour,
            tm.tm_min,
            tm.tm_sec
        )
    }
}

/// Local time as `HH:MM:SS`, for log lines.
pub fn clock() -> String {
    let ts = timestamp();
    format!("{}:{}:{}", &ts[9..11], &ts[11..13], &ts[13..15])
}

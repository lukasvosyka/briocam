//! The background daemon's lifecycle: single-instance lock, starting and
//! stopping it, and the XDG autostart entry that launches it at login.

use std::env;
use std::ffi::CString;
use std::fs;
use std::io::{self, Read, Seek, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::paths;

pub const APP_ID: &str = "io.github.lukasvosyka.BrioCam";

fn lock_path() -> PathBuf {
    paths::runtime_dir().join("daemon.lock")
}

pub fn log_path() -> PathBuf {
    paths::runtime_dir().join("daemon.log")
}

fn open_lock() -> io::Result<fs::File> {
    let path = lock_path();
    let c =
        CString::new(path.to_string_lossy().as_bytes()).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    // SAFETY: valid path; fd ownership moves into File.
    let fd = unsafe { libc::open(c.as_ptr(), libc::O_RDWR | libc::O_CREAT | libc::O_CLOEXEC, 0o600) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: fd was just opened and is owned by nobody else.
    Ok(fs::File::from(unsafe { OwnedFd::from_raw_fd(fd) }))
}

fn try_flock(f: &fs::File) -> bool {
    // SAFETY: valid fd.
    unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) == 0 }
}

/// Held by the running daemon for its whole lifetime.
pub struct DaemonLock {
    _file: fs::File,
}

/// Take the daemon lock, or report the pid of the daemon that holds it.
pub fn acquire_lock() -> Result<DaemonLock, Option<i32>> {
    let mut f = open_lock().map_err(|_| None)?;
    if !try_flock(&f) {
        let mut s = String::new();
        let _ = f.read_to_string(&mut s);
        return Err(s.trim().parse().ok());
    }
    let _ = f.set_len(0);
    let _ = f.rewind();
    let _ = write!(f, "{}", std::process::id());
    let _ = f.flush();
    Ok(DaemonLock { _file: f })
}

/// Pid of the running daemon, if there is one.
pub fn daemon_pid() -> Option<i32> {
    let mut f = open_lock().ok()?;
    if try_flock(&f) {
        // Nobody holds it; dropping `f` releases our probe lock.
        return None;
    }
    let mut s = String::new();
    let _ = f.read_to_string(&mut s);
    Some(s.trim().parse().unwrap_or(0))
}

pub fn stop_daemon() -> io::Result<()> {
    match daemon_pid() {
        Some(pid) if pid > 0 => {
            // SAFETY: plain syscall.
            if unsafe { libc::kill(pid, libc::SIGTERM) } == 0 {
                Ok(())
            } else {
                Err(io::Error::last_os_error())
            }
        }
        Some(_) => Err(io::Error::other("the daemon's pid is unknown")),
        None => Ok(()),
    }
}

fn is_nixos() -> bool {
    Path::new("/etc/NIXOS").exists()
}

fn in_path(name: &str) -> bool {
    env::var_os("PATH").is_some_and(|p| env::split_paths(&p).any(|d| d.join(name).is_file()))
}

/// The command that starts this program again from outside: the AppImage
/// file itself (never the temporary mount we run from), through
/// `appimage-run` on NixOS, or the installed binary.
pub fn launcher() -> Vec<String> {
    if let Some(image) = env::var_os("APPIMAGE").filter(|v| !v.is_empty()) {
        let image = image.to_string_lossy().into_owned();
        if is_nixos() && in_path("appimage-run") {
            return vec!["appimage-run".into(), image];
        }
        return vec![image];
    }
    let exe = env::current_exe()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| "briocam".into());
    // A /nix/store path changes on every update; prefer the profile's PATH.
    if exe.starts_with("/nix/store/") && in_path("briocam") {
        return vec!["briocam".into()];
    }
    vec![exe]
}

pub fn spawn_daemon() -> io::Result<()> {
    let cmd = launcher();
    let log = fs::File::create(log_path())?;
    Command::new(&cmd[0])
        .args(&cmd[1..])
        .arg("daemon")
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .process_group(0)
        .spawn()?;
    Ok(())
}

// ---------------------------------------------------------- autostart

fn autostart_file() -> PathBuf {
    paths::autostart_dir().join(format!("{APP_ID}.Daemon.desktop"))
}

pub fn autostart_enabled() -> bool {
    autostart_file().exists()
}

/// Quote one argument for a desktop entry's Exec key.
fn exec_quote(arg: &str) -> String {
    if arg.chars().all(|c| c.is_ascii_alphanumeric() || "/._-+".contains(c)) {
        return arg.to_string();
    }
    let mut s = String::from("\"");
    for c in arg.chars() {
        if matches!(c, '"' | '`' | '$' | '\\') {
            s.push('\\');
        } else if c == '%' {
            s.push('%'); // field codes: a literal % is written %%
        }
        s.push(c);
    }
    s.push('"');
    s
}

pub fn set_autostart(enable: bool) -> io::Result<()> {
    let file = autostart_file();
    if !enable {
        return match fs::remove_file(&file) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    }
    let exec: Vec<String> = launcher()
        .iter()
        .map(|a| exec_quote(a))
        .chain(["daemon".to_string()])
        .collect();
    let entry = format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=BrioCam daemon\n\
         Comment=Applies your Logitech BRIO profile when the camera is plugged in or an app opens it\n\
         Exec={}\n\
         Icon={APP_ID}\n\
         Terminal=false\n\
         NoDisplay=true\n\
         X-GNOME-Autostart-enabled=true\n",
        exec.join(" ")
    );
    fs::create_dir_all(paths::autostart_dir())?;
    fs::write(file, entry)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exec_quoting() {
        assert_eq!(exec_quote("/opt/briocam.AppImage"), "/opt/briocam.AppImage");
        assert_eq!(
            exec_quote("/home/me/My Apps/b.AppImage"),
            "\"/home/me/My Apps/b.AppImage\""
        );
        assert_eq!(exec_quote("a$b"), "\"a\\$b\"");
    }
}

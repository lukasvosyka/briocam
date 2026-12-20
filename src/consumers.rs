//! Which processes have the camera open: inotify on /dev/video* says *when*
//! to look, a /proc/*/fd scan says *who*.

use std::ffi::CString;
use std::fs;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Consumer {
    pub pid: i32,
    pub comm: String,
    pub exe: String,
    /// Flatpak app id or systemd app-scope name, when there is one.
    pub app_id: String,
    /// Names of up to three parent processes (browser helpers and the like).
    pub ancestors: Vec<String>,
}

impl Consumer {
    pub fn display_name(&self) -> String {
        [&self.app_id, &self.comm]
            .into_iter()
            .find(|s| !s.is_empty())
            .cloned()
            .unwrap_or_else(|| self.pid.to_string())
    }

    /// Short names worth putting in a profile's app list, best first.
    pub fn suggestions(&self) -> Vec<String> {
        let exe_base = Path::new(&self.exe)
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mut out: Vec<String> = Vec::new();
        for s in [self.app_id.clone(), self.comm.clone(), exe_base]
            .into_iter()
            .chain(self.ancestors.iter().cloned())
        {
            if !s.is_empty() && !out.iter().any(|o| o.eq_ignore_ascii_case(&s)) {
                out.push(s);
            }
        }
        out
    }

    /// Does an entry of a profile's app list name this process?
    pub fn matches(&self, pattern: &str) -> bool {
        let p = pattern.trim();
        !p.is_empty() && (self.exe == p || self.suggestions().iter().any(|s| s.eq_ignore_ascii_case(p)))
    }
}

fn read(path: &str) -> String {
    fs::read(path)
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default()
}

/// Flatpak id or desktop app id from the process's systemd scope, e.g.
/// `app-flatpak-us.zoom.Zoom-1234.scope` or `app-gnome-firefox-5678.scope`.
fn app_id(pid: i32) -> String {
    const LAUNCHERS: &[&str] = &[
        "flatpak", "gnome", "kde", "cinnamon", "xfce", "mate", "sway", "hyprland", "dbus",
    ];
    for line in read(&format!("/proc/{pid}/cgroup")).lines() {
        for seg in line.rsplit('/') {
            let Some(rest) = seg.strip_prefix("app-") else { continue };
            let Some(rest) = rest.strip_suffix(".scope").or_else(|| rest.strip_suffix(".service")) else {
                continue;
            };
            let rest = rest.split('@').next().unwrap_or(rest);
            // drop the random/numeric suffix
            let rest = match rest.rsplit_once('-') {
                Some((head, tail)) if tail.chars().all(|c| c.is_ascii_hexdigit()) => head,
                _ => rest,
            };
            let rest = match rest.split_once('-') {
                Some((launcher, id)) if LAUNCHERS.contains(&launcher) && !id.is_empty() => id,
                _ => rest,
            };
            if !rest.is_empty() {
                return rest.to_string();
            }
        }
    }
    String::new()
}

fn describe(pid: i32) -> Consumer {
    let comm = read(&format!("/proc/{pid}/comm")).trim().to_string();
    let exe = fs::read_link(format!("/proc/{pid}/exe"))
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut ancestors = Vec::new();
    let mut cur = pid;
    for _ in 0..3 {
        let stat = read(&format!("/proc/{cur}/stat"));
        let Some(ppid) = stat
            .rsplit_once(')')
            .and_then(|(_, r)| r.split_whitespace().nth(1))
            .and_then(|p| p.parse::<i32>().ok())
        else {
            break;
        };
        if ppid <= 1 {
            break;
        }
        let c = read(&format!("/proc/{ppid}/comm")).trim().to_string();
        if matches!(c.as_str(), "systemd" | "bash" | "zsh" | "fish" | "sh" | "dash" | "sudo") {
            break;
        }
        ancestors.push(c);
        cur = ppid;
    }
    Consumer {
        pid,
        comm,
        exe,
        app_id: app_id(pid),
        ancestors,
    }
}

/// Processes (that we may inspect) holding any of `nodes` open, except
/// `exclude` and other briocam processes.
pub fn holders(nodes: &[String], exclude: i32) -> Vec<Consumer> {
    let mut found = Vec::new();
    let own_exe = std::env::current_exe()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    let Ok(proc_dir) = fs::read_dir("/proc") else {
        return found;
    };
    for entry in proc_dir.flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|s| s.parse::<i32>().ok()) else {
            continue;
        };
        if pid == exclude {
            continue;
        }
        let Ok(fds) = fs::read_dir(format!("/proc/{pid}/fd")) else {
            continue;
        };
        let holds = fds
            .flatten()
            .any(|fd| fs::read_link(fd.path()).is_ok_and(|target| nodes.iter().any(|n| Path::new(n) == target)));
        if holds {
            let c = describe(pid);
            // Other instances of us (GUI, daemon) don't count as apps.
            let exe_name = Path::new(&c.exe).file_name().is_some_and(|n| n == "briocam");
            let other_briocam =
                pid != std::process::id() as i32 && (c.comm == "briocam" || exe_name || c.exe == own_exe);
            if !other_briocam {
                found.push(c);
            }
        }
    }
    found.sort_by_key(|c| c.pid);
    found
}

/// inotify watch for open/close on the camera's device nodes.
pub struct Watcher {
    fd: OwnedFd,
}

impl Watcher {
    pub fn new(nodes: &[String]) -> io::Result<Watcher> {
        // SAFETY: plain syscall; the fd is owned below.
        let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: fd is a fresh, valid descriptor.
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };
        for n in nodes {
            let c = CString::new(n.as_str()).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
            let mask = libc::IN_OPEN | libc::IN_CLOSE_WRITE | libc::IN_CLOSE_NOWRITE;
            // SAFETY: valid fd and NUL-terminated path.
            if unsafe { libc::inotify_add_watch(fd.as_raw_fd(), c.as_ptr(), mask) } < 0 {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(Watcher { fd })
    }

    /// True if anything opened or closed a node since the last call.
    pub fn drain(&self) -> bool {
        let mut buf = [0u8; 4096];
        let mut any = false;
        loop {
            // SAFETY: reading into a local buffer of the given length.
            let n = unsafe { libc::read(self.fd.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) };
            if n <= 0 {
                return any;
            }
            any = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matching_is_case_insensitive_on_short_names() {
        let c = Consumer {
            pid: 1,
            comm: "zoom".into(),
            exe: "/opt/zoom/zoom".into(),
            app_id: "us.zoom.Zoom".into(),
            ancestors: vec![],
        };
        assert!(c.matches("Zoom"));
        assert!(c.matches("us.zoom.zoom"));
        assert!(c.matches("/opt/zoom/zoom"));
        assert!(!c.matches("zoo"));
        assert!(!c.matches(""));
        assert_eq!(c.suggestions(), ["us.zoom.Zoom", "zoom"]);
    }

    #[test]
    fn finds_holders_of_an_open_file() {
        let path = std::env::temp_dir().join(format!("briocam-holder-{}", std::process::id()));
        fs::write(&path, b"x").unwrap();
        let _f = fs::File::open(&path).unwrap();
        let me = std::process::id() as i32;
        let held = holders(&[path.to_string_lossy().into_owned()], -1);
        let _ = fs::remove_file(&path);
        assert!(held.iter().any(|c| c.pid == me));
    }
}

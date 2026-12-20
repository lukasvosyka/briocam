//! BrioCam: Logitech BRIO controls for Linux.

mod camera;
mod capture;
mod cli;
mod config;
mod consumers;
mod gui;
mod model;
mod paths;
mod service;
mod supervisor;
mod uvc;
mod v4l2;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

fn main() {
    // Launched through an AppImage the process would be called "AppRun";
    // name it so `pgrep briocam`, system monitors and our own app detection
    // see the real name.
    // SAFETY: PR_SET_NAME reads a NUL-terminated string of at most 16 bytes.
    unsafe { libc::prctl(libc::PR_SET_NAME, c"briocam".as_ptr()) };
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match args.first().map(String::as_str) {
        None | Some("gui") => gui::run(),
        Some("daemon") => cli::daemon(&args[1..]),
        Some("-h" | "--help" | "help") => {
            print!("{}", cli::USAGE);
            0
        }
        Some("-V" | "--version" | "version") => {
            println!("briocam {VERSION}");
            0
        }
        Some(cmd) => cli::run(cmd, &args[1..]),
    };
    std::process::exit(code);
}

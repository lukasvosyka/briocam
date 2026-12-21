# BrioCam

Controls for the **Logitech BRIO** webcam (`046d:085e`) on Linux: the settings Logitech's own
software offers on Windows and macOS, in a small native app.

![BrioCam](docs/screenshot.png)

- **Field of view** 90° / 78° / 65°, **zoom** up to 5×, **pan and tilt**
- **HDR**, automatic or manual **exposure** (shutter, ISO), **low-light compensation** (RightLight)
- Brightness, contrast, saturation, sharpness, **white balance**, **focus**
- **Anti-flicker** (50/60 Hz) and the built-in **microphone** on/off
- **Profiles** with one-click presets, and **per-app profiles**: switch to "Video call" while Zoom
  has the camera open, back when it closes
- A **daemon** that re-applies your profile when the camera is plugged in or an app opens it
- **Live preview** up to 4K with mirror and grid, and **snapshots**
- A **command line** for scripts: `briocam set fov=78 hdr=off zoom=1.5x`

BrioCam is a single binary with no runtime dependencies beyond OpenGL and your desktop's X11 or
Wayland libraries. It talks to the standard `uvcvideo` kernel driver, so it needs **no kernel
module and no root**.

## Install

### AppImage (Ubuntu, Linux Mint, Fedora, Debian, …)

Download `BrioCam-<version>-x86_64.AppImage` from the
[releases](https://github.com/lukasvosyka/briocam/releases), then:

```sh
chmod +x BrioCam-*.AppImage
./BrioCam-*.AppImage
```

The AppImage needs `libfuse2`. Most desktops have it; on a fresh Ubuntu 24.04 or newer, run
`sudo apt install libfuse2t64` first. It works with **AppImageLauncher**, which offers to add
BrioCam to your applications menu on first start.

If you can't install `libfuse2`, use `BrioCam-<version>-x86_64-static.AppImage` instead. It needs
no FUSE library, but does not start on systems with AppImageLauncher 2.x installed.

### NixOS 26.11

Add the flake and enable the module. This installs BrioCam and runs the daemon as a systemd
user service in every graphical session:

```nix
# flake.nix
{
  inputs.briocam.url = "github:lukasvosyka/briocam";

  outputs = { nixpkgs, briocam, ... }: {
    nixosConfigurations.myhost = nixpkgs.lib.nixosSystem {
      modules = [
        briocam.nixosModules.default
        { programs.briocam.enable = true; }   # daemon.enable defaults to true
      ];
    };
  };
}
```

To try it without installing: `nix run github:lukasvosyka/briocam`.

The flake pins `nixos-26.11`. The package needs nixpkgs 26.11 or newer, so only set
`inputs.briocam.inputs.nixpkgs.follows = "nixpkgs";` if your own nixpkgs is 26.11 or later.

The AppImage also runs on NixOS through `appimage-run`, or directly with
`programs.appimage = { enable = true; binfmt = true; };`.

### From source

Needs Rust 1.91 or newer.

```sh
cargo build --release
./target/release/briocam
```

## Using it

Open **BrioCam** from your menu, or run `briocam`. Every change is written to the camera
immediately and saved in the active profile (`~/.config/briocam/config.json`).

**Profiles.** Choose the profile in the header; *Profiles…* creates, duplicates, renames and
deletes them, and *Presets…* applies a starting point (narrow field of view, 2× zoom, steady
frame rate for streaming, …) to the profile you are editing.

**Per-app profiles.** On the *Device* tab, add apps to a profile (process names like `zoom`, or
Flatpak IDs like `us.zoom.Zoom`). While one of them has the camera open, that profile is used.
Apps currently using the camera are listed there with an *Add* button.

**The daemon** keeps the camera in line when the window is closed. It applies your profile 3
seconds after the camera is plugged in, again shortly after any app opens it (some apps reset
controls), and switches per-app profiles. Start it from the *Device* tab and tick *Start the
daemon when I log in*. That writes an entry to `~/.config/autostart/`, which points at the
AppImage file, so turn it off and on again if you move the AppImage. On NixOS the module does
this with a systemd user service instead.

**The preview** can only run while no other app is streaming, since Linux lets only one
process read a camera's video at a time. By default it pauses while the BrioCam window is in the
background. Controls keep working either way.

### Command line

```
briocam                      open the window
briocam daemon [--quiet]     apply profiles in the background (hotplug, per-app)
briocam get                  show what the camera is set to now
briocam set KEY=VALUE…       change the active profile (or --profile NAME) and apply it
briocam profile list         list profiles
briocam profile use NAME     make NAME the active profile and apply it
briocam probe                dump every control and extension unit as JSON (read-only)
briocam snapshot [FILE] [--resolution 1080p30] [--mirror]
```

Keys for `set`: `fov=90|78|65`, `zoom=100…500` or `1.5x`, `pan=` / `tilt=` in degrees,
`hdr=on|off`, `exposure=auto|1/250`, `iso=100…1600`, `lowlight=on|off`,
`brightness=` / `contrast=` / `saturation=` / `sharpness=` (0–255), `wb=auto|5000K`,
`focus=auto|0…255`, and for all profiles `antiflicker=50|60|off|keep` and `mic=on|off|keep`.

## Good to know

- **Low-light compensation halves the frame rate in a dim room** (30 → 15 fps). That's the
  camera trading speed for brightness. Turn it off (Exposure tab, or the *Streaming* preset) for
  smooth video.
- The BRIO ignores zoom in its 720p 90 fps mode, so the preview never uses that mode. Other apps
  pick their own resolution.
- Pan and tilt only move the picture once you zoom in.
- uvcvideo reports cached values for standard controls, so `briocam get` shows what was last
  written. That's normally also what the camera is doing.

## How it works

| File | What it does |
|---|---|
| `src/v4l2.rs` | Raw V4L2 and UVC extension-unit ioctls, with struct layouts checked in tests |
| `src/uvc.rs` | Finds the camera in sysfs, and its extension units in the USB descriptors |
| `src/model.rs` | BRIO specifics: extension-unit GUIDs, field-of-view encoding, ISO and shutter conversions |
| `src/camera.rs` | Turns a profile into ordered writes: each automatic control is written before the manual value it gates |
| `src/supervisor.rs` | Hotplug, config reloads and per-app switching; shared by the daemon and the GUI |
| `src/consumers.rs` | Which apps have the camera open: inotify on `/dev/video*` and a `/proc/*/fd` scan |
| `src/capture.rs` | Preview: V4L2 memory-mapped MJPEG streaming, decoded in pure Rust (no GStreamer) |
| `src/gui.rs` | The [egui](https://github.com/emilk/egui) window |

While the window is open and no daemon is running, the window does the daemon's job, so
profiles behave the same either way.

## Building the AppImage

```sh
packaging/appimage/build-in-docker.sh                  # → dist/BrioCam-<version>-x86_64.AppImage
RUNTIME=static packaging/appimage/build-in-docker.sh   # → …-x86_64-static.AppImage
```

The build runs in a Debian 12 container (glibc 2.36), so the result runs on any distribution
from about 2022 onwards. The AppImage runtimes are pinned by SHA-256.

## Credits and license

The BRIO's extension-unit layout, the field-of-view encoding and the order in which controls must
be written were worked out by [brio-linux](https://github.com/xnixy/brio-linux) from Logitech G
HUB's capability data. BrioCam is a separate implementation in Rust that builds on those
findings, and is licensed the same way: **GPL-3.0-or-later** (see [LICENSE](LICENSE)).

Logitech and BRIO are trademarks of Logitech. This project is not affiliated with or endorsed
by Logitech.

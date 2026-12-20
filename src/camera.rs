//! An open BRIO: turns [`Settings`] into ordered control writes and reads
//! the current values back.

use std::collections::BTreeMap;
use std::io;
use std::thread;
use std::time::Duration;

use crate::config::Settings;
use crate::model::{self, Resolution};
use crate::uvc::CameraInfo;
use crate::v4l2::{CtrlInfo, Device, FormatDesc, PIX_MJPEG, cid};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Target {
    Ctrl(u32),
    Fov,
    Mic,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Write {
    pub target: Target,
    pub value: i32,
}

pub struct Camera {
    pub info: CameraInfo,
    dev: Device,
    pub ctrls: BTreeMap<u32, CtrlInfo>,
    pub xu_fov: Option<u8>,
    pub xu_mic: Option<u8>,
    pub firmware: String,
    pub formats: Vec<FormatDesc>,
}

/// Device-wide options that live outside profiles.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DeviceOptions {
    pub anti_flicker: Option<u32>,
    pub microphone: Option<bool>,
}

pub fn ctrl_label(id: u32) -> &'static str {
    match id {
        cid::BRIGHTNESS => "brightness",
        cid::CONTRAST => "contrast",
        cid::SATURATION => "saturation",
        cid::SHARPNESS => "sharpness",
        cid::WHITE_BALANCE_AUTO => "auto white balance",
        cid::WHITE_BALANCE_TEMPERATURE => "white balance",
        cid::GAIN => "ISO",
        cid::POWER_LINE_FREQUENCY => "anti-flicker",
        cid::BACKLIGHT_COMPENSATION => "HDR",
        cid::EXPOSURE_AUTO => "auto exposure",
        cid::EXPOSURE_ABSOLUTE => "shutter",
        cid::EXPOSURE_AUTO_PRIORITY => "low-light compensation",
        cid::PAN_ABSOLUTE => "pan",
        cid::TILT_ABSOLUTE => "tilt",
        cid::ZOOM_ABSOLUTE => "zoom",
        cid::FOCUS_AUTO => "autofocus",
        cid::FOCUS_ABSOLUTE => "focus",
        _ => "control",
    }
}

pub fn target_label(t: Target) -> &'static str {
    match t {
        Target::Ctrl(id) => ctrl_label(id),
        Target::Fov => "field of view",
        Target::Mic => "microphone",
    }
}

/// The writes in `new` that differ from `old`, in `new`'s order.
pub fn diff(old: &[Write], new: &[Write]) -> Vec<Write> {
    new.iter()
        .filter(|w| !old.iter().any(|o| o.target == w.target && o.value == w.value))
        .copied()
        .collect()
}

impl Camera {
    pub fn open(info: CameraInfo) -> io::Result<Camera> {
        let dev = Device::open(&info.devnode, false)?;
        let ctrls = dev.controls().into_iter().map(|c| (c.id, c)).collect();
        let units = info.extension_units();
        let unit = |guid: &str, sel: u8| {
            units
                .iter()
                .find(|u| u.guid == guid && u.has_selector(sel))
                .map(|u| u.id)
        };
        let xu_fov = unit(model::XU_VIDEOPIPE, model::SEL_FOV);
        let xu_mic = unit(model::XU_PERIPHERAL, model::SEL_MIC);
        let firmware = unit(model::XU_DEVICEINFO, model::SEL_FIRMWARE)
            .and_then(|u| dev.xu_get(u, model::SEL_FIRMWARE, 4).ok())
            .map(|raw| model::format_firmware(&raw))
            .unwrap_or_default();
        let formats = dev.formats();
        Ok(Camera {
            info,
            dev,
            ctrls,
            xu_fov,
            xu_mic,
            firmware,
            formats,
        })
    }

    /// Ordered writes for a profile: crop, image, exposure, focus, then the
    /// device options. Each automatic control comes before the manual value
    /// it gates, because uvcvideo refuses the value while auto is on.
    pub fn plan(&self, s: &Settings, opts: DeviceOptions) -> Vec<Write> {
        let mut w = Vec::new();
        let ctrl = |w: &mut Vec<Write>, id: u32, v: i32| {
            if let Some(c) = self.ctrls.get(&id) {
                w.push(Write {
                    target: Target::Ctrl(id),
                    value: c.clamp(v),
                });
            }
        };
        ctrl(&mut w, cid::PAN_ABSOLUTE, s.pan);
        ctrl(&mut w, cid::TILT_ABSOLUTE, s.tilt);
        ctrl(&mut w, cid::ZOOM_ABSOLUTE, s.zoom);
        if let (Some(_), Some(raw)) = (self.xu_fov, model::fov_to_raw(s.fov)) {
            w.push(Write {
                target: Target::Fov,
                value: raw as i32,
            });
        }

        ctrl(&mut w, cid::BRIGHTNESS, s.brightness);
        ctrl(&mut w, cid::CONTRAST, s.contrast);
        ctrl(&mut w, cid::SATURATION, s.saturation);
        ctrl(&mut w, cid::SHARPNESS, s.sharpness);
        ctrl(&mut w, cid::WHITE_BALANCE_AUTO, s.auto_white_balance as i32);
        if !s.auto_white_balance {
            ctrl(&mut w, cid::WHITE_BALANCE_TEMPERATURE, s.white_balance);
        }

        // auto_exposure is a menu: 1 = manual, 3 = aperture priority (auto).
        ctrl(&mut w, cid::EXPOSURE_AUTO, if s.auto_exposure { 3 } else { 1 });
        if !s.auto_exposure {
            ctrl(&mut w, cid::EXPOSURE_ABSOLUTE, model::shutter_to_raw(s.shutter));
        }
        ctrl(&mut w, cid::EXPOSURE_AUTO_PRIORITY, s.low_light as i32);
        ctrl(&mut w, cid::GAIN, model::iso_to_gain(s.iso));
        ctrl(&mut w, cid::BACKLIGHT_COMPENSATION, s.hdr as i32);

        ctrl(&mut w, cid::FOCUS_AUTO, s.autofocus as i32);
        if !s.autofocus {
            ctrl(&mut w, cid::FOCUS_ABSOLUTE, s.focus);
        }

        if let Some(hz) = opts.anti_flicker {
            ctrl(&mut w, cid::POWER_LINE_FREQUENCY, model::anti_flicker_to_raw(hz));
        }
        if let (Some(_), Some(on)) = (self.xu_mic, opts.microphone) {
            w.push(Write {
                target: Target::Mic,
                value: on as i32,
            });
        }
        w
    }

    fn write_once(&self, w: &Write) -> io::Result<()> {
        match w.target {
            Target::Ctrl(id) => self.dev.set_ctrl(id, w.value),
            Target::Fov => self.dev.xu_set(
                self.xu_fov.ok_or(io::ErrorKind::Unsupported)?,
                model::SEL_FOV,
                &[w.value as u8],
            ),
            Target::Mic => self.dev.xu_set(
                self.xu_mic.ok_or(io::ErrorKind::Unsupported)?,
                model::SEL_MIC,
                &[w.value as u8],
            ),
        }
    }

    /// One write, retried once if the camera is momentarily busy.
    pub fn write(&self, w: &Write) -> io::Result<()> {
        match self.write_once(w) {
            Err(e) if matches!(e.raw_os_error(), Some(libc::EBUSY | libc::EIO | libc::EPROTO)) => {
                thread::sleep(Duration::from_millis(50));
                self.write_once(w)
            }
            r => r,
        }
    }

    /// Apply writes in order. A failing control never blocks the rest; the
    /// failures come back as messages.
    pub fn apply(&self, writes: &[Write]) -> Vec<String> {
        writes
            .iter()
            .filter_map(|w| {
                self.write(w)
                    .err()
                    .map(|e| format!("could not set {} to {}: {e}", target_label(w.target), w.value))
            })
            .collect()
    }

    pub fn read(&self, t: Target) -> io::Result<i32> {
        match t {
            Target::Ctrl(id) => self.dev.get_ctrl(id),
            Target::Fov => Ok(self
                .dev
                .xu_get(self.xu_fov.ok_or(io::ErrorKind::Unsupported)?, model::SEL_FOV, 1)?[0]
                as i32),
            Target::Mic => Ok(self
                .dev
                .xu_get(self.xu_mic.ok_or(io::ErrorKind::Unsupported)?, model::SEL_MIC, 1)?[0]
                as i32),
        }
    }

    /// What the camera is set to right now, in profile terms.
    pub fn read_settings(&self) -> (Settings, DeviceOptions) {
        let d = Settings::default();
        let get = |id: u32| self.read(Target::Ctrl(id)).ok();
        let s = Settings {
            fov: self
                .read(Target::Fov)
                .map(|r| model::fov_from_raw(r as u8))
                .unwrap_or(d.fov),
            zoom: get(cid::ZOOM_ABSOLUTE).unwrap_or(d.zoom),
            pan: get(cid::PAN_ABSOLUTE).unwrap_or(d.pan),
            tilt: get(cid::TILT_ABSOLUTE).unwrap_or(d.tilt),
            hdr: get(cid::BACKLIGHT_COMPENSATION).map_or(d.hdr, |v| v != 0),
            auto_exposure: get(cid::EXPOSURE_AUTO).map_or(d.auto_exposure, |v| v != 1),
            shutter: get(cid::EXPOSURE_ABSOLUTE).map_or(d.shutter, model::shutter_from_raw),
            iso: get(cid::GAIN).map_or(d.iso, model::gain_to_iso),
            low_light: get(cid::EXPOSURE_AUTO_PRIORITY).map_or(d.low_light, |v| v != 0),
            brightness: get(cid::BRIGHTNESS).unwrap_or(d.brightness),
            contrast: get(cid::CONTRAST).unwrap_or(d.contrast),
            saturation: get(cid::SATURATION).unwrap_or(d.saturation),
            sharpness: get(cid::SHARPNESS).unwrap_or(d.sharpness),
            auto_white_balance: get(cid::WHITE_BALANCE_AUTO).map_or(d.auto_white_balance, |v| v != 0),
            white_balance: get(cid::WHITE_BALANCE_TEMPERATURE).unwrap_or(d.white_balance),
            autofocus: get(cid::FOCUS_AUTO).map_or(d.autofocus, |v| v != 0),
            focus: get(cid::FOCUS_ABSOLUTE).unwrap_or(d.focus),
        };
        let opts = DeviceOptions {
            anti_flicker: get(cid::POWER_LINE_FREQUENCY).map(model::anti_flicker_from_raw),
            microphone: self.read(Target::Mic).ok().map(|v| v != 0),
        };
        (s, opts)
    }

    /// Range of a control as (min, max, step), if the camera has it.
    pub fn range(&self, id: u32) -> Option<(i32, i32, i32)> {
        self.ctrls.get(&id).map(|c| (c.min, c.max, c.step.max(1)))
    }

    /// Preview modes this camera can stream as MJPEG.
    pub fn resolutions(&self) -> Vec<Resolution> {
        let Some(mjpg) = self.formats.iter().find(|f| f.fourcc == PIX_MJPEG) else {
            return Vec::new();
        };
        model::RESOLUTIONS
            .iter()
            .filter(|r| {
                mjpg.sizes.iter().any(|s| {
                    s.width == r.width && s.height == r.height && s.fps.iter().any(|f| (f - r.fps as f64).abs() < 0.5)
                })
            })
            .cloned()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_keeps_order_and_gating() {
        let auto = [
            Write {
                target: Target::Ctrl(cid::EXPOSURE_AUTO),
                value: 3,
            },
            Write {
                target: Target::Ctrl(cid::GAIN),
                value: 0,
            },
        ];
        let manual = [
            Write {
                target: Target::Ctrl(cid::EXPOSURE_AUTO),
                value: 1,
            },
            Write {
                target: Target::Ctrl(cid::EXPOSURE_ABSOLUTE),
                value: 167,
            },
            Write {
                target: Target::Ctrl(cid::GAIN),
                value: 0,
            },
        ];
        // Switching to manual writes the mode first, then the value.
        assert_eq!(diff(&auto, &manual), manual[..2].to_vec());
        assert_eq!(diff(&manual, &auto), auto[..1].to_vec());
        assert!(diff(&manual, &manual).is_empty());
    }
}

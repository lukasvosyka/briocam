//! What briocam knows about the Logitech BRIO: extension units, value
//! conversions and the preview modes worth offering.
//!
//! The extension-unit GUIDs, selectors and FOV encoding were documented by the
//! brio-linux project (https://github.com/xnixy/brio-linux) from Logitech G
//! HUB's capability data and confirmed on hardware.

#[derive(Debug)]
pub struct Model {
    pub name: &'static str,
    pub vendor: &'static str,
    pub products: &'static [&'static str],
}

pub const MODELS: &[Model] = &[Model {
    name: "Logitech BRIO",
    vendor: "046d",
    products: &["085e"],
}];

pub fn lookup(vendor: &str, product: &str) -> Option<&'static Model> {
    MODELS
        .iter()
        .find(|m| m.vendor.eq_ignore_ascii_case(vendor) && m.products.iter().any(|p| p.eq_ignore_ascii_case(product)))
}

// ------------------------------------------------------- extension units

pub const XU_VIDEOPIPE: &str = "49E40215-F434-47FE-B158-0E885023E51B";
pub const XU_PERIPHERAL: &str = "FFE52D21-8030-4E2C-82D9-F587D00540BD";
pub const XU_DEVICEINFO: &str = "69678EE4-410F-40DB-A850-7420D7D8240E";
pub const SEL_FOV: u8 = 0x05;
pub const SEL_MIC: u8 = 0x10;
pub const SEL_FIRMWARE: u8 = 0x01;

/// Diagonal field of view in degrees, widest first.
pub const FOVS: [u32; 3] = [90, 78, 65];

pub fn fov_to_raw(fov: u32) -> Option<u8> {
    FOVS.iter().position(|&f| f == fov).map(|i| i as u8)
}

pub fn fov_from_raw(raw: u8) -> u32 {
    FOVS.get(raw as usize).copied().unwrap_or(90)
}

/// DeviceInfo selector 1 is 4 bytes, e.g. `00 02 40 00`, shown as 2.0.64.
pub fn format_firmware(raw: &[u8]) -> String {
    match raw {
        [minor, major, lo, hi, ..] => format!("{major}.{minor}.{}", *lo as u32 | (*hi as u32) << 8),
        [minor, major, lo] => format!("{major}.{minor}.{lo}"),
        _ => raw.iter().map(|b| format!("{b:02x}")).collect(),
    }
}

// ------------------------------------------------------ exposure / gain

/// Shutter speeds offered in manual exposure, as the denominator of 1/x s.
pub const SHUTTERS: [u32; 12] = [2000, 1000, 500, 250, 125, 100, 60, 50, 30, 25, 15, 10];

/// `exposure_time_absolute` is in units of 100 µs (V4L2 spec).
pub fn shutter_to_raw(denominator: u32) -> i32 {
    (10_000.0 / denominator.max(1) as f64).round() as i32
}

pub fn shutter_from_raw(raw: i32) -> u32 {
    let exact = 10_000.0 / raw.max(1) as f64;
    *SHUTTERS
        .iter()
        .min_by(|a, b| (**a as f64 - exact).abs().total_cmp(&(**b as f64 - exact).abs()))
        .unwrap()
}

pub const ISO_MIN: u32 = 100;
pub const ISO_MAX: u32 = 1600;

/// G HUB shows gain as ISO 100–1600: 16 raw gain steps per 100 ISO.
pub fn iso_to_gain(iso: u32) -> i32 {
    ((iso.clamp(ISO_MIN, ISO_MAX) - 100) / 100 * 16) as i32
}

pub fn gain_to_iso(gain: i32) -> u32 {
    let steps = (gain.max(0) as f64 / 16.0).round() as u32;
    (steps * 100 + 100).clamp(ISO_MIN, ISO_MAX)
}

/// Mains frequency in Hz (0 = anti-flicker off) → `power_line_frequency`.
pub fn anti_flicker_to_raw(hz: u32) -> i32 {
    match hz {
        50 => 1,
        60 => 2,
        _ => 0,
    }
}

pub fn anti_flicker_from_raw(raw: i32) -> u32 {
    match raw {
        1 => 50,
        2 => 60,
        _ => 0,
    }
}

// ------------------------------------------------------------- preview

#[derive(Clone, Debug, PartialEq)]
pub struct Resolution {
    pub id: &'static str,
    pub label: &'static str,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
}

/// Preview modes, filtered at runtime against what the camera enumerates.
/// The frame rate is always set explicitly: in its 720p 90 fps mode the BRIO
/// ignores zoom entirely, so that mode is not offered.
pub const RESOLUTIONS: &[Resolution] = &[
    Resolution {
        id: "2160p30",
        label: "4K · 30 fps",
        width: 3840,
        height: 2160,
        fps: 30,
    },
    Resolution {
        id: "1440p30",
        label: "1440p · 30 fps",
        width: 2560,
        height: 1440,
        fps: 30,
    },
    Resolution {
        id: "1080p60",
        label: "1080p · 60 fps",
        width: 1920,
        height: 1080,
        fps: 60,
    },
    Resolution {
        id: "1080p30",
        label: "1080p · 30 fps",
        width: 1920,
        height: 1080,
        fps: 30,
    },
    Resolution {
        id: "720p60",
        label: "720p · 60 fps",
        width: 1280,
        height: 720,
        fps: 60,
    },
    Resolution {
        id: "720p30",
        label: "720p · 30 fps",
        width: 1280,
        height: 720,
        fps: 30,
    },
    Resolution {
        id: "480p30",
        label: "480p · 30 fps",
        width: 640,
        height: 480,
        fps: 30,
    },
];

pub const DEFAULT_RESOLUTION: &str = "720p30";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conversions_round_trip() {
        assert_eq!(shutter_to_raw(2000), 5);
        assert_eq!(shutter_to_raw(60), 167);
        assert_eq!(shutter_to_raw(30), 333);
        for s in SHUTTERS {
            assert_eq!(shutter_from_raw(shutter_to_raw(s)), s);
        }
        assert_eq!(iso_to_gain(100), 0);
        assert_eq!(iso_to_gain(1600), 240);
        for iso in (100..=1600).step_by(100) {
            assert_eq!(gain_to_iso(iso_to_gain(iso)), iso);
        }
        assert_eq!(fov_to_raw(78), Some(1));
        assert_eq!(fov_from_raw(2), 65);
        assert_eq!(fov_to_raw(80), None);
        assert_eq!(format_firmware(&[0x00, 0x02, 0x40, 0x00]), "2.0.64");
        assert_eq!(anti_flicker_from_raw(anti_flicker_to_raw(50)), 50);
        assert!(lookup("046D", "085E").is_some());
    }
}

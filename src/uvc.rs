//! Camera discovery through sysfs, and the UVC extension units found in the
//! camera's USB descriptors.

use std::fs;
use std::path::{Path, PathBuf};

use crate::model::{self, Model};
use crate::v4l2::{Device, PIX_MJPEG};

#[derive(Clone, Debug, PartialEq)]
pub struct ExtensionUnit {
    pub id: u8,
    pub guid: String,
    pub bitmap: Vec<u8>,
}

impl ExtensionUnit {
    /// Selectors advertised in bmControls (bit n → selector n + 1).
    pub fn selectors(&self) -> Vec<u8> {
        let mut out = Vec::new();
        for (i, byte) in self.bitmap.iter().enumerate() {
            for bit in 0..8 {
                if byte & (1 << bit) != 0 {
                    out.push((i * 8 + bit + 1) as u8);
                }
            }
        }
        out
    }

    pub fn has_selector(&self, selector: u8) -> bool {
        self.selectors().contains(&selector)
    }
}

fn guid_le(b: &[u8]) -> String {
    format!(
        "{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{}",
        u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
        u16::from_le_bytes([b[4], b[5]]),
        u16::from_le_bytes([b[6], b[7]]),
        b[8],
        b[9],
        b[10..16].iter().map(|x| format!("{x:02X}")).collect::<String>()
    )
}

/// VC_EXTENSION_UNIT descriptors inside VideoControl interfaces.
pub fn parse_extension_units(raw: &[u8]) -> Vec<ExtensionUnit> {
    let mut units = Vec::new();
    let mut in_video_control = false;
    let mut i = 0;
    while i + 2 <= raw.len() {
        let len = raw[i] as usize;
        let kind = raw[i + 1];
        if len < 2 || i + len > raw.len() {
            break;
        }
        let d = &raw[i..i + len];
        if kind == 0x04 && len >= 9 {
            // INTERFACE: class CC_VIDEO (0x0e), subclass SC_VIDEOCONTROL (0x01)
            in_video_control = d[5] == 0x0e && d[6] == 0x01;
        } else if kind == 0x24 && in_video_control && len >= 24 && d[2] == 0x06 {
            // CS_INTERFACE / VC_EXTENSION_UNIT
            let pins = d[21] as usize;
            let off = 22 + pins;
            let n = if off < len { d[off] as usize } else { 0 };
            let bitmap = d.get(off + 1..(off + 1 + n).min(len)).unwrap_or(&[]).to_vec();
            units.push(ExtensionUnit {
                id: d[3],
                guid: guid_le(&d[4..20]),
                bitmap,
            });
        }
        i += len;
    }
    units
}

#[derive(Clone, Debug)]
pub struct CameraInfo {
    /// The capture node used for controls and preview (the first one that
    /// offers MJPEG; the BRIO's other capture node is its IR sensor).
    pub devnode: String,
    /// Every /dev/video* node of the camera.
    pub nodes: Vec<String>,
    pub vendor: String,
    pub product: String,
    pub serial: String,
    pub name: String,
    pub usb_dir: PathBuf,
    pub model: &'static Model,
}

impl CameraInfo {
    pub fn extension_units(&self) -> Vec<ExtensionUnit> {
        fs::read(self.usb_dir.join("descriptors"))
            .map(|b| parse_extension_units(&b))
            .unwrap_or_default()
    }
}

fn attr(dir: &Path, name: &str) -> String {
    fs::read_to_string(dir.join(name))
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

fn usb_device_dir(node: &str) -> Option<PathBuf> {
    let mut d = fs::canonicalize(format!("/sys/class/video4linux/{node}/device")).ok()?;
    for _ in 0..4 {
        if d.join("idVendor").exists() {
            return Some(d);
        }
        d = d.parent()?.to_path_buf();
    }
    None
}

/// The video4linux node names (`video0`, …) in numeric order. Cheap: used to
/// notice hotplug without opening any device.
pub fn list_nodes() -> Vec<String> {
    let mut nodes: Vec<(u32, String)> = fs::read_dir("/sys/class/video4linux")
        .map(|rd| {
            rd.flatten()
                .filter_map(|e| {
                    let name = e.file_name().to_string_lossy().into_owned();
                    name.strip_prefix("video")
                        .and_then(|n| n.parse().ok())
                        .map(|n| (n, name))
                })
                .collect()
        })
        .unwrap_or_default();
    nodes.sort();
    nodes.into_iter().map(|(_, n)| n).collect()
}

/// Every supported camera that is plugged in. Opens capture nodes to find
/// the primary one, so call it only when [`list_nodes`] changes.
pub fn find_cameras() -> Vec<CameraInfo> {
    let mut groups: Vec<(PathBuf, &'static Model, Vec<String>)> = Vec::new();
    for node in list_nodes() {
        let Some(dir) = usb_device_dir(&node) else { continue };
        let Some(model) = model::lookup(&attr(&dir, "idVendor"), &attr(&dir, "idProduct")) else {
            continue;
        };
        let devnode = format!("/dev/{node}");
        match groups.iter_mut().find(|g| g.0 == dir) {
            Some(g) => g.2.push(devnode),
            None => groups.push((dir, model, vec![devnode])),
        }
    }
    let mut cams = Vec::new();
    for (dir, model, nodes) in groups {
        let primary = nodes.iter().find(|n| {
            Device::open(n, false).is_ok_and(|d| d.is_capture() && d.formats().iter().any(|f| f.fourcc == PIX_MJPEG))
        });
        let Some(primary) = primary.cloned() else { continue };
        let sysname = primary.trim_start_matches("/dev/").to_string();
        cams.push(CameraInfo {
            name: attr(Path::new(&format!("/sys/class/video4linux/{sysname}")), "name"),
            devnode: primary,
            nodes,
            vendor: attr(&dir, "idVendor"),
            product: attr(&dir, "idProduct"),
            serial: attr(&dir, "serial"),
            usb_dir: dir,
            model,
        });
    }
    cams
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &[u8] = include_bytes!("../tests/fixtures/brio-descriptors.bin");

    #[test]
    fn finds_brio_extension_units() {
        let units = parse_extension_units(FIXTURE);
        let unit = |guid: &str| units.iter().find(|u| u.guid == guid).expect(guid);
        assert_eq!(unit(model::XU_VIDEOPIPE).id, 10);
        assert_eq!(unit(model::XU_PERIPHERAL).id, 11);
        assert_eq!(unit(model::XU_DEVICEINFO).id, 8);
        assert!(unit(model::XU_VIDEOPIPE).has_selector(model::SEL_FOV));
        assert!(unit(model::XU_PERIPHERAL).has_selector(model::SEL_MIC));
        assert!(unit(model::XU_DEVICEINFO).has_selector(model::SEL_FIRMWARE));
    }

    #[test]
    fn ignores_units_outside_video_control() {
        // An audio-control interface followed by something shaped like an XU.
        let mut raw = vec![9, 0x04, 0, 0, 0, 0x01, 0x01, 0, 0];
        raw.extend([24, 0x24, 0x06, 99]);
        raw.extend([0u8; 16]);
        raw.extend([0, 1, 0, 0]);
        assert!(parse_extension_units(&raw).is_empty());
    }
}

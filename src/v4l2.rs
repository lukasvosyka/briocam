//! Raw V4L2 and UVC ioctls.
//!
//! Only the calls briocam needs, with the struct layouts of 64-bit Linux
//! (x86_64, aarch64). The unit tests pin every struct size and request number
//! to the values the kernel headers produce.

use std::ffi::CString;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};

const IOC_WRITE: u32 = 1;
const IOC_READ: u32 = 2;

const fn ioc(dir: u32, ty: u8, nr: u8, size: usize) -> u64 {
    ((dir << 30) | ((size as u32) << 16) | ((ty as u32) << 8) | nr as u32) as u64
}
const fn ior<T>(ty: u8, nr: u8) -> u64 {
    ioc(IOC_READ, ty, nr, size_of::<T>())
}
const fn iow<T>(ty: u8, nr: u8) -> u64 {
    ioc(IOC_WRITE, ty, nr, size_of::<T>())
}
const fn iowr<T>(ty: u8, nr: u8) -> u64 {
    ioc(IOC_READ | IOC_WRITE, ty, nr, size_of::<T>())
}

pub const VIDIOC_QUERYCAP: u64 = ior::<Capability>(b'V', 0);
pub const VIDIOC_ENUM_FMT: u64 = iowr::<FmtDesc>(b'V', 2);
pub const VIDIOC_S_FMT: u64 = iowr::<Format>(b'V', 5);
pub const VIDIOC_REQBUFS: u64 = iowr::<RequestBuffers>(b'V', 8);
pub const VIDIOC_QUERYBUF: u64 = iowr::<Buffer>(b'V', 9);
pub const VIDIOC_QBUF: u64 = iowr::<Buffer>(b'V', 15);
pub const VIDIOC_DQBUF: u64 = iowr::<Buffer>(b'V', 17);
pub const VIDIOC_STREAMON: u64 = iow::<i32>(b'V', 18);
pub const VIDIOC_STREAMOFF: u64 = iow::<i32>(b'V', 19);
pub const VIDIOC_S_PARM: u64 = iowr::<StreamParm>(b'V', 22);
pub const VIDIOC_G_CTRL: u64 = iowr::<Control>(b'V', 27);
pub const VIDIOC_S_CTRL: u64 = iowr::<Control>(b'V', 28);
pub const VIDIOC_QUERYCTRL: u64 = iowr::<QueryCtrl>(b'V', 36);
pub const VIDIOC_QUERYMENU: u64 = iowr::<QueryMenu>(b'V', 37);
pub const VIDIOC_ENUM_FRAMESIZES: u64 = iowr::<FrmSizeEnum>(b'V', 74);
pub const VIDIOC_ENUM_FRAMEINTERVALS: u64 = iowr::<FrmIvalEnum>(b'V', 75);
pub const UVCIOC_CTRL_QUERY: u64 = iowr::<XuQuery>(b'u', 0x21);

pub const BUF_TYPE_VIDEO_CAPTURE: u32 = 1;
pub const MEMORY_MMAP: u32 = 1;
const CAP_VIDEO_CAPTURE: u32 = 0x0000_0001;
const CAP_DEVICE_CAPS: u32 = 0x8000_0000;
const FRMSIZE_TYPE_DISCRETE: u32 = 1;
const FRMIVAL_TYPE_DISCRETE: u32 = 1;
const CTRL_FLAG_DISABLED: u32 = 0x0001;
const CTRL_FLAG_NEXT_CTRL: u32 = 0x8000_0000;
pub const CTRL_TYPE_MENU: u32 = 3;
const CTRL_TYPE_CTRL_CLASS: u32 = 6;
pub const CTRL_TYPE_INTEGER_MENU: u32 = 9;

pub const UVC_SET_CUR: u8 = 0x01;
pub const UVC_GET_CUR: u8 = 0x81;
pub const UVC_GET_MIN: u8 = 0x82;
pub const UVC_GET_MAX: u8 = 0x83;
pub const UVC_GET_RES: u8 = 0x84;
pub const UVC_GET_LEN: u8 = 0x85;
pub const UVC_GET_INFO: u8 = 0x86;
pub const UVC_GET_DEF: u8 = 0x87;

pub const fn fourcc(code: &[u8; 4]) -> u32 {
    u32::from_le_bytes(*code)
}
pub const PIX_MJPEG: u32 = fourcc(b"MJPG");

pub fn fourcc_str(code: u32) -> String {
    code.to_le_bytes()
        .iter()
        .map(|&b| b as char)
        .collect::<String>()
        .trim_end()
        .to_string()
}

/// V4L2 control ids (linux/v4l2-controls.h).
pub mod cid {
    pub const BRIGHTNESS: u32 = 0x0098_0900;
    pub const CONTRAST: u32 = 0x0098_0901;
    pub const SATURATION: u32 = 0x0098_0902;
    pub const WHITE_BALANCE_AUTO: u32 = 0x0098_090c;
    pub const GAIN: u32 = 0x0098_0913;
    pub const POWER_LINE_FREQUENCY: u32 = 0x0098_0918;
    pub const WHITE_BALANCE_TEMPERATURE: u32 = 0x0098_091a;
    pub const SHARPNESS: u32 = 0x0098_091b;
    pub const BACKLIGHT_COMPENSATION: u32 = 0x0098_091c;
    pub const EXPOSURE_AUTO: u32 = 0x009a_0901;
    pub const EXPOSURE_ABSOLUTE: u32 = 0x009a_0902;
    pub const EXPOSURE_AUTO_PRIORITY: u32 = 0x009a_0903;
    pub const PAN_ABSOLUTE: u32 = 0x009a_0908;
    pub const TILT_ABSOLUTE: u32 = 0x009a_0909;
    pub const FOCUS_ABSOLUTE: u32 = 0x009a_090a;
    pub const FOCUS_AUTO: u32 = 0x009a_090c;
    pub const ZOOM_ABSOLUTE: u32 = 0x009a_090d;
}

// ---------------------------------------------------------------- structs

#[repr(C)]
pub struct Capability {
    pub driver: [u8; 16],
    pub card: [u8; 32],
    pub bus_info: [u8; 32],
    pub version: u32,
    pub capabilities: u32,
    pub device_caps: u32,
    reserved: [u32; 3],
}

#[repr(C)]
pub struct QueryCtrl {
    pub id: u32,
    pub kind: u32,
    pub name: [u8; 32],
    pub minimum: i32,
    pub maximum: i32,
    pub step: i32,
    pub default_value: i32,
    pub flags: u32,
    reserved: [u32; 2],
}

/// `struct v4l2_querymenu` is packed; `name` doubles as the `__s64 value`
/// of integer menus.
#[repr(C, packed)]
pub struct QueryMenu {
    pub id: u32,
    pub index: u32,
    pub name: [u8; 32],
    reserved: u32,
}

#[repr(C)]
pub struct Control {
    pub id: u32,
    pub value: i32,
}

#[repr(C)]
pub struct FmtDesc {
    pub index: u32,
    pub kind: u32,
    pub flags: u32,
    pub description: [u8; 32],
    pub pixelformat: u32,
    pub mbus_code: u32,
    reserved: [u32; 3],
}

#[repr(C)]
pub struct FrmSizeEnum {
    pub index: u32,
    pub pixel_format: u32,
    pub kind: u32,
    /// discrete: [width, height]; stepwise: six values.
    pub data: [u32; 6],
    reserved: [u32; 2],
}

#[repr(C)]
pub struct FrmIvalEnum {
    pub index: u32,
    pub pixel_format: u32,
    pub width: u32,
    pub height: u32,
    pub kind: u32,
    /// discrete: [numerator, denominator]; stepwise: three fractions.
    pub data: [u32; 6],
    reserved: [u32; 2],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PixFormat {
    pub width: u32,
    pub height: u32,
    pub pixelformat: u32,
    pub field: u32,
    pub bytesperline: u32,
    pub sizeimage: u32,
    pub colorspace: u32,
    pub priv_: u32,
    pub flags: u32,
    pub ycbcr_enc: u32,
    pub quantization: u32,
    pub xfer_func: u32,
}

/// The kernel union holds `struct v4l2_window`, which contains pointers, so it
/// is 8-byte aligned: `type` is followed by 4 bytes of padding.
#[repr(C)]
pub union FormatUnion {
    pub pix: PixFormat,
    raw: [u64; 25],
}

#[repr(C)]
pub struct Format {
    pub kind: u32,
    pub fmt: FormatUnion,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Fract {
    pub numerator: u32,
    pub denominator: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CaptureParm {
    pub capability: u32,
    pub capturemode: u32,
    pub timeperframe: Fract,
    pub extendedmode: u32,
    pub readbuffers: u32,
    reserved: [u32; 4],
}

#[repr(C)]
pub union ParmUnion {
    pub capture: CaptureParm,
    raw: [u8; 200],
}

#[repr(C)]
pub struct StreamParm {
    pub kind: u32,
    pub parm: ParmUnion,
}

#[repr(C)]
pub struct RequestBuffers {
    pub count: u32,
    pub kind: u32,
    pub memory: u32,
    pub capabilities: u32,
    pub flags: u8,
    reserved: [u8; 3],
}

#[repr(C)]
struct Timecode {
    kind: u32,
    flags: u32,
    frames: u8,
    seconds: u8,
    minutes: u8,
    hours: u8,
    userbits: [u8; 4],
}

#[repr(C)]
pub union BufferM {
    pub offset: u32,
    pub userptr: libc::c_ulong,
    pub fd: i32,
}

#[repr(C)]
pub struct Buffer {
    pub index: u32,
    pub kind: u32,
    pub bytesused: u32,
    pub flags: u32,
    pub field: u32,
    pub timestamp: libc::timeval,
    timecode: Timecode,
    pub sequence: u32,
    pub memory: u32,
    pub m: BufferM,
    pub length: u32,
    reserved2: u32,
    request_fd: i32,
}

/// `struct uvc_xu_control_query` (linux/uvcvideo.h).
#[repr(C)]
pub struct XuQuery {
    pub unit: u8,
    pub selector: u8,
    pub query: u8,
    pub size: u16,
    pub data: *mut u8,
}

/// All-zero value of one of the plain-data ioctl structs above.
pub fn zeroed<T>() -> T {
    // SAFETY: only used with the repr(C) structs in this module, for which
    // all-zero bytes (including a null pointer) are a valid value.
    unsafe { std::mem::zeroed() }
}

pub fn cstr(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

// ----------------------------------------------------------------- types

#[derive(Clone, Debug, serde::Serialize)]
pub struct CtrlInfo {
    pub id: u32,
    pub name: String,
    pub kind: u32,
    pub min: i32,
    pub max: i32,
    pub step: i32,
    pub default: i32,
    pub flags: u32,
    pub menu: Vec<(i64, String)>,
}

impl CtrlInfo {
    /// Clamp to the control's range and snap to its step.
    pub fn clamp(&self, value: i32) -> i32 {
        let v = value.clamp(self.min, self.max);
        if self.step > 1 {
            let n = ((v - self.min) as f64 / self.step as f64).round() as i32;
            (self.min + n * self.step).min(self.max)
        } else {
            v
        }
    }
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct FrameSize {
    pub width: u32,
    pub height: u32,
    pub fps: Vec<f64>,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct FormatDesc {
    #[serde(serialize_with = "ser_fourcc")]
    pub fourcc: u32,
    pub description: String,
    pub sizes: Vec<FrameSize>,
}

fn ser_fourcc<S: serde::Serializer>(v: &u32, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(&fourcc_str(*v))
}

// ---------------------------------------------------------------- device

pub struct Device {
    fd: OwnedFd,
}

impl Device {
    pub fn open(path: &str, nonblocking: bool) -> io::Result<Device> {
        let c = CString::new(path).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
        let mut flags = libc::O_RDWR | libc::O_CLOEXEC;
        if nonblocking {
            flags |= libc::O_NONBLOCK;
        }
        // SAFETY: `c` is a valid NUL-terminated path.
        let fd = unsafe { libc::open(c.as_ptr(), flags) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `fd` was just returned by open() and is owned by nobody else.
        Ok(Device {
            fd: unsafe { OwnedFd::from_raw_fd(fd) },
        })
    }

    pub fn raw_fd(&self) -> RawFd {
        self.fd.as_raw_fd()
    }

    pub fn ioctl<T>(&self, request: u64, arg: &mut T) -> io::Result<()> {
        loop {
            // SAFETY: every request constant above is paired with the struct
            // type it was computed from, so the kernel reads/writes exactly
            // size_of::<T>() bytes of `arg`.
            let r = unsafe { libc::ioctl(self.raw_fd(), request as libc::Ioctl, arg as *mut T) };
            if r != -1 {
                return Ok(());
            }
            let e = io::Error::last_os_error();
            if e.kind() != io::ErrorKind::Interrupted {
                return Err(e);
            }
        }
    }

    pub fn querycap(&self) -> io::Result<Capability> {
        let mut c: Capability = zeroed();
        self.ioctl(VIDIOC_QUERYCAP, &mut c)?;
        Ok(c)
    }

    pub fn is_capture(&self) -> bool {
        self.querycap().is_ok_and(|c| {
            let caps = if c.capabilities & CAP_DEVICE_CAPS != 0 {
                c.device_caps
            } else {
                c.capabilities
            };
            caps & CAP_VIDEO_CAPTURE != 0
        })
    }

    fn query_raw(&self, id: u32) -> io::Result<QueryCtrl> {
        let mut q: QueryCtrl = zeroed();
        q.id = id;
        self.ioctl(VIDIOC_QUERYCTRL, &mut q)?;
        Ok(q)
    }

    fn to_info(&self, q: &QueryCtrl) -> CtrlInfo {
        let mut menu = Vec::new();
        if (q.kind == CTRL_TYPE_MENU || q.kind == CTRL_TYPE_INTEGER_MENU) && q.minimum >= 0 && q.maximum < 64 {
            for index in q.minimum..=q.maximum {
                let mut m: QueryMenu = zeroed();
                m.id = q.id;
                m.index = index as u32;
                if self.ioctl(VIDIOC_QUERYMENU, &mut m).is_ok() {
                    let name = m.name;
                    let label = if q.kind == CTRL_TYPE_INTEGER_MENU {
                        let mut v = [0u8; 8];
                        v.copy_from_slice(&name[..8]);
                        i64::from_le_bytes(v).to_string()
                    } else {
                        cstr(&name)
                    };
                    menu.push((index as i64, label));
                }
            }
        }
        CtrlInfo {
            id: q.id,
            name: cstr(&q.name),
            kind: q.kind,
            min: q.minimum,
            max: q.maximum,
            step: q.step,
            default: q.default_value,
            flags: q.flags,
            menu,
        }
    }

    /// Every enabled control the driver exposes, in driver order.
    pub fn controls(&self) -> Vec<CtrlInfo> {
        let mut out = Vec::new();
        let mut id = 0u32;
        while let Ok(q) = self.query_raw(id | CTRL_FLAG_NEXT_CTRL) {
            if q.flags & CTRL_FLAG_DISABLED == 0 && q.kind != CTRL_TYPE_CTRL_CLASS {
                out.push(self.to_info(&q));
            }
            if q.id <= id {
                break;
            }
            id = q.id;
        }
        out
    }

    pub fn get_ctrl(&self, id: u32) -> io::Result<i32> {
        let mut c = Control { id, value: 0 };
        self.ioctl(VIDIOC_G_CTRL, &mut c)?;
        Ok(c.value)
    }

    pub fn set_ctrl(&self, id: u32, value: i32) -> io::Result<()> {
        let mut c = Control { id, value };
        self.ioctl(VIDIOC_S_CTRL, &mut c)
    }

    // ------------------------------------------------- extension units

    pub fn xu_query(&self, unit: u8, selector: u8, query: u8, data: &mut [u8]) -> io::Result<()> {
        let mut q = XuQuery {
            unit,
            selector,
            query,
            size: data.len() as u16,
            data: data.as_mut_ptr(),
        };
        self.ioctl(UVCIOC_CTRL_QUERY, &mut q)
    }

    pub fn xu_len(&self, unit: u8, selector: u8) -> io::Result<usize> {
        let mut b = [0u8; 2];
        self.xu_query(unit, selector, UVC_GET_LEN, &mut b)?;
        Ok(u16::from_le_bytes(b) as usize)
    }

    pub fn xu_get(&self, unit: u8, selector: u8, len: usize) -> io::Result<Vec<u8>> {
        let mut b = vec![0u8; len];
        self.xu_query(unit, selector, UVC_GET_CUR, &mut b)?;
        Ok(b)
    }

    pub fn xu_set(&self, unit: u8, selector: u8, data: &[u8]) -> io::Result<()> {
        let mut b = data.to_vec();
        self.xu_query(unit, selector, UVC_SET_CUR, &mut b)
    }

    // ---------------------------------------------------------- formats

    pub fn formats(&self) -> Vec<FormatDesc> {
        let mut out = Vec::new();
        for index in 0u32.. {
            let mut f: FmtDesc = zeroed();
            f.index = index;
            f.kind = BUF_TYPE_VIDEO_CAPTURE;
            if self.ioctl(VIDIOC_ENUM_FMT, &mut f).is_err() {
                break;
            }
            let mut sizes = Vec::new();
            for si in 0u32.. {
                let mut s: FrmSizeEnum = zeroed();
                s.index = si;
                s.pixel_format = f.pixelformat;
                if self.ioctl(VIDIOC_ENUM_FRAMESIZES, &mut s).is_err() || s.kind != FRMSIZE_TYPE_DISCRETE {
                    break;
                }
                let (width, height) = (s.data[0], s.data[1]);
                let mut fps = Vec::new();
                for ii in 0u32.. {
                    let mut iv: FrmIvalEnum = zeroed();
                    iv.index = ii;
                    iv.pixel_format = f.pixelformat;
                    iv.width = width;
                    iv.height = height;
                    if self.ioctl(VIDIOC_ENUM_FRAMEINTERVALS, &mut iv).is_err() || iv.kind != FRMIVAL_TYPE_DISCRETE {
                        break;
                    }
                    let (num, den) = (iv.data[0], iv.data[1]);
                    if num > 0 {
                        fps.push(den as f64 / num as f64);
                    }
                }
                sizes.push(FrameSize { width, height, fps });
            }
            out.push(FormatDesc {
                fourcc: f.pixelformat,
                description: cstr(&f.description),
                sizes,
            });
        }
        out
    }

    /// Set the capture format; returns what the driver actually chose.
    pub fn set_format(&self, pixelformat: u32, width: u32, height: u32) -> io::Result<PixFormat> {
        let mut pix: PixFormat = zeroed();
        pix.width = width;
        pix.height = height;
        pix.pixelformat = pixelformat;
        let mut f: Format = zeroed();
        f.kind = BUF_TYPE_VIDEO_CAPTURE;
        f.fmt = FormatUnion { pix };
        self.ioctl(VIDIOC_S_FMT, &mut f)?;
        // SAFETY: for a capture buffer type the driver fills in `pix`.
        Ok(unsafe { f.fmt.pix })
    }

    pub fn set_fps(&self, fps: u32) -> io::Result<()> {
        let mut capture: CaptureParm = zeroed();
        capture.timeperframe = Fract {
            numerator: 1,
            denominator: fps,
        };
        let mut p: StreamParm = zeroed();
        p.kind = BUF_TYPE_VIDEO_CAPTURE;
        p.parm = ParmUnion { capture };
        self.ioctl(VIDIOC_S_PARM, &mut p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn struct_sizes_match_kernel() {
        assert_eq!(size_of::<Capability>(), 104);
        assert_eq!(size_of::<QueryCtrl>(), 68);
        assert_eq!(size_of::<QueryMenu>(), 44);
        assert_eq!(size_of::<Control>(), 8);
        assert_eq!(size_of::<FmtDesc>(), 64);
        assert_eq!(size_of::<FrmSizeEnum>(), 44);
        assert_eq!(size_of::<FrmIvalEnum>(), 52);
        assert_eq!(size_of::<Format>(), 208);
        assert_eq!(size_of::<StreamParm>(), 204);
        assert_eq!(size_of::<RequestBuffers>(), 20);
        assert_eq!(size_of::<Buffer>(), 88);
        assert_eq!(size_of::<XuQuery>(), 16);
    }

    #[test]
    fn request_numbers_match_kernel() {
        assert_eq!(VIDIOC_QUERYCAP, 0x8068_5600);
        assert_eq!(VIDIOC_ENUM_FMT, 0xc040_5602);
        assert_eq!(VIDIOC_S_FMT, 0xc0d0_5605);
        assert_eq!(VIDIOC_REQBUFS, 0xc014_5608);
        assert_eq!(VIDIOC_QUERYBUF, 0xc058_5609);
        assert_eq!(VIDIOC_QBUF, 0xc058_560f);
        assert_eq!(VIDIOC_DQBUF, 0xc058_5611);
        assert_eq!(VIDIOC_STREAMON, 0x4004_5612);
        assert_eq!(VIDIOC_STREAMOFF, 0x4004_5613);
        assert_eq!(VIDIOC_S_PARM, 0xc0cc_5616);
        assert_eq!(VIDIOC_G_CTRL, 0xc008_561b);
        assert_eq!(VIDIOC_S_CTRL, 0xc008_561c);
        assert_eq!(VIDIOC_QUERYCTRL, 0xc044_5624);
        assert_eq!(VIDIOC_QUERYMENU, 0xc02c_5625);
        assert_eq!(VIDIOC_ENUM_FRAMESIZES, 0xc02c_564a);
        assert_eq!(VIDIOC_ENUM_FRAMEINTERVALS, 0xc034_564b);
        assert_eq!(UVCIOC_CTRL_QUERY, 0xc010_7521);
    }

    #[test]
    fn clamp_snaps_to_step() {
        let c = CtrlInfo {
            id: 0,
            name: String::new(),
            kind: 1,
            min: -36000,
            max: 36000,
            step: 3600,
            default: 0,
            flags: 0,
            menu: vec![],
        };
        assert_eq!(c.clamp(5000), 3600);
        assert_eq!(c.clamp(5500), 7200);
        assert_eq!(c.clamp(99999), 36000);
        assert_eq!(fourcc_str(PIX_MJPEG), "MJPG");
    }
}

//! Live preview: MJPEG frames over V4L2 memory-mapped streaming, decoded
//! on a background thread. No GStreamer involved.

use std::fs;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use eframe::egui;
use zune_core::bytestream::ZCursor;
use zune_jpeg::JpegDecoder;

use crate::model::Resolution;
use crate::paths;
use crate::v4l2::{
    BUF_TYPE_VIDEO_CAPTURE, Buffer, Device, MEMORY_MMAP, PIX_MJPEG, RequestBuffers, VIDIOC_DQBUF, VIDIOC_QBUF,
    VIDIOC_QUERYBUF, VIDIOC_REQBUFS, VIDIOC_STREAMOFF, VIDIOC_STREAMON, fourcc_str, zeroed,
};

pub struct Frame {
    pub width: usize,
    pub height: usize,
    pub rgb: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Starting,
    Running,
    Failed(String),
}

pub struct Shared {
    pub frame: Option<Frame>,
    pub state: State,
    pub fps: f32,
}

pub struct Preview {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    pub shared: Arc<Mutex<Shared>>,
    pub devnode: String,
    pub resolution: Resolution,
}

impl Preview {
    pub fn start(devnode: &str, resolution: &Resolution, ctx: &egui::Context) -> Preview {
        let stop = Arc::new(AtomicBool::new(false));
        let shared = Arc::new(Mutex::new(Shared {
            frame: None,
            state: State::Starting,
            fps: 0.0,
        }));
        let thread = {
            let (stop, shared, ctx) = (stop.clone(), shared.clone(), ctx.clone());
            let (devnode, res) = (devnode.to_string(), resolution.clone());
            thread::Builder::new()
                .name("preview".into())
                .spawn(move || {
                    let (mut frames, mut since) = (0u32, Instant::now());
                    let result = stream(&devnode, &res, &stop, |frame| {
                        frames += 1;
                        let mut s = shared.lock().unwrap();
                        s.frame = Some(frame);
                        s.state = State::Running;
                        if since.elapsed() >= Duration::from_secs(1) {
                            s.fps = frames as f32 / since.elapsed().as_secs_f32();
                            (frames, since) = (0, Instant::now());
                        }
                        drop(s);
                        ctx.request_repaint();
                        true
                    });
                    if let Err(msg) = result {
                        shared.lock().unwrap().state = State::Failed(msg);
                        ctx.request_repaint();
                    }
                })
                .ok()
        };
        Preview {
            stop,
            thread,
            shared,
            devnode: devnode.to_string(),
            resolution: resolution.clone(),
        }
    }

    pub fn state(&self) -> State {
        self.shared.lock().unwrap().state.clone()
    }
}

impl Drop for Preview {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn explain(e: io::Error) -> String {
    match e.raw_os_error() {
        Some(libc::EBUSY) => "The camera is in use by another app. Only one app can show its video at a time.".into(),
        Some(libc::ENODEV) | Some(libc::ENOENT) => "The camera was disconnected.".into(),
        Some(libc::EACCES) | Some(libc::EPERM) => "No permission to open the camera.".into(),
        _ => e.to_string(),
    }
}

/// Memory-mapped capture buffers; unmapped and released on drop.
struct Stream<'a> {
    dev: &'a Device,
    bufs: Vec<(*mut libc::c_void, usize)>,
    streaming: bool,
}

impl<'a> Stream<'a> {
    fn new(dev: &'a Device, count: u32) -> io::Result<Stream<'a>> {
        let mut req: RequestBuffers = zeroed();
        req.count = count;
        req.kind = BUF_TYPE_VIDEO_CAPTURE;
        req.memory = MEMORY_MMAP;
        dev.ioctl(VIDIOC_REQBUFS, &mut req)?;
        let mut s = Stream {
            dev,
            bufs: Vec::new(),
            streaming: false,
        };
        for index in 0..req.count {
            let mut b = Self::buffer(index);
            dev.ioctl(VIDIOC_QUERYBUF, &mut b)?;
            // SAFETY: mapping the driver buffer at the offset it reported.
            let ptr = unsafe {
                libc::mmap(
                    std::ptr::null_mut(),
                    b.length as usize,
                    libc::PROT_READ | libc::PROT_WRITE,
                    libc::MAP_SHARED,
                    dev.raw_fd(),
                    b.m.offset as libc::off_t,
                )
            };
            if ptr == libc::MAP_FAILED {
                return Err(io::Error::last_os_error());
            }
            s.bufs.push((ptr, b.length as usize));
        }
        for index in 0..s.bufs.len() {
            s.queue(index)?;
        }
        Ok(s)
    }

    fn buffer(index: u32) -> Buffer {
        let mut b: Buffer = zeroed();
        b.index = index;
        b.kind = BUF_TYPE_VIDEO_CAPTURE;
        b.memory = MEMORY_MMAP;
        b
    }

    fn queue(&self, index: usize) -> io::Result<()> {
        self.dev.ioctl(VIDIOC_QBUF, &mut Self::buffer(index as u32))
    }

    fn start(&mut self) -> io::Result<()> {
        let mut kind = BUF_TYPE_VIDEO_CAPTURE as i32;
        self.dev.ioctl(VIDIOC_STREAMON, &mut kind)?;
        self.streaming = true;
        Ok(())
    }

    /// The next filled buffer as (index, bytes used).
    fn dequeue(&self) -> io::Result<(usize, usize)> {
        let mut b = Self::buffer(0);
        self.dev.ioctl(VIDIOC_DQBUF, &mut b)?;
        Ok((b.index as usize, b.bytesused as usize))
    }

    fn data(&self, index: usize, len: usize) -> &[u8] {
        let (ptr, cap) = self.bufs[index];
        // SAFETY: the buffer is mapped for `cap` bytes and dequeued (owned by
        // us) until it is queued again.
        unsafe { std::slice::from_raw_parts(ptr as *const u8, len.min(cap)) }
    }
}

impl Drop for Stream<'_> {
    fn drop(&mut self) {
        if self.streaming {
            let mut kind = BUF_TYPE_VIDEO_CAPTURE as i32;
            let _ = self.dev.ioctl(VIDIOC_STREAMOFF, &mut kind);
        }
        for &(ptr, len) in &self.bufs {
            // SAFETY: unmapping exactly what was mapped in new().
            unsafe { libc::munmap(ptr, len) };
        }
        let mut req: RequestBuffers = zeroed();
        req.kind = BUF_TYPE_VIDEO_CAPTURE;
        req.memory = MEMORY_MMAP;
        let _ = self.dev.ioctl(VIDIOC_REQBUFS, &mut req);
    }
}

pub fn decode(jpeg: &[u8]) -> Option<Frame> {
    let mut d = JpegDecoder::new(ZCursor::new(jpeg));
    let rgb = d.decode().ok()?;
    let (width, height) = d.dimensions()?;
    (rgb.len() == width * height * 3).then_some(Frame { width, height, rgb })
}

/// Stream MJPEG frames from `devnode` until `stop` is set or `on_frame`
/// returns false. Each frame is decoded to RGB before it is handed over.
pub fn stream(
    devnode: &str,
    res: &Resolution,
    stop: &AtomicBool,
    mut on_frame: impl FnMut(Frame) -> bool,
) -> Result<(), String> {
    let dev = Device::open(devnode, true).map_err(explain)?;
    let pix = dev.set_format(PIX_MJPEG, res.width, res.height).map_err(explain)?;
    if pix.pixelformat != PIX_MJPEG {
        return Err(format!(
            "the camera offered {} instead of MJPEG",
            fourcc_str(pix.pixelformat)
        ));
    }
    let _ = dev.set_fps(res.fps);
    let mut stream = Stream::new(&dev, 4).map_err(explain)?;
    stream.start().map_err(explain)?;

    let mut last_frame = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        let mut pfd = libc::pollfd {
            fd: dev.raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one valid pollfd.
        let r = unsafe { libc::poll(&mut pfd, 1, 200) };
        if r < 0 {
            let e = io::Error::last_os_error();
            if e.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(explain(e));
        }
        if r == 0 {
            if last_frame.elapsed() > Duration::from_secs(5) {
                return Err("The camera stopped sending video.".into());
            }
            continue;
        }
        let (index, len) = match stream.dequeue() {
            Ok(x) => x,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => continue,
            Err(e) => return Err(explain(e)),
        };
        let frame = decode(stream.data(index, len));
        stream.queue(index).map_err(explain)?;
        last_frame = Instant::now();
        // A corrupt frame now and then is normal; skip it.
        if let Some(frame) = frame
            && !on_frame(frame)
        {
            break;
        }
    }
    Ok(())
}

/// Capture one frame, after `warmup` frames that let auto exposure settle.
/// Returns the frame and the measured frame rate.
pub fn grab(devnode: &str, res: &Resolution, warmup: u32) -> Result<(Frame, f32), String> {
    let stop = AtomicBool::new(false);
    let (mut n, mut first, mut last) = (0u32, None, None);
    stream(devnode, res, &stop, |frame| {
        n += 1;
        first.get_or_insert_with(Instant::now);
        last = Some(frame);
        n <= warmup
    })?;
    let fps = first.map_or(0.0, |t: Instant| {
        n.saturating_sub(1) as f32 / t.elapsed().as_secs_f32().max(0.001)
    });
    last.map(|f| (f, fps)).ok_or_else(|| "no frame received".to_string())
}

/// Default snapshot file: briocam-<time>.png in the pictures folder.
pub fn snapshot_path() -> PathBuf {
    paths::pictures_dir().join(format!("briocam-{}.png", paths::timestamp()))
}

/// Save a frame as PNG, mirrored if asked (to match the preview).
pub fn save_png(frame: &Frame, mirror: bool, path: PathBuf) -> Result<PathBuf, String> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    }
    let mut rgb = frame.rgb.clone();
    if mirror {
        for row in rgb.chunks_exact_mut(frame.width * 3) {
            row.as_chunks_mut::<3>().0.reverse();
        }
    }
    let file = fs::File::create(&path).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    let mut enc = png::Encoder::new(io::BufWriter::new(file), frame.width as u32, frame.height as u32);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()
        .and_then(|mut w| w.write_image_data(&rgb))
        .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    Ok(path)
}

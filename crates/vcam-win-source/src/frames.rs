use opencamera_vcam::shm;
use windows::Win32::System::SystemInformation::GetTickCount64;

/// Frames older than this many milliseconds are no longer considered live.
const STALE_MS: u64 = 5000;
/// Only show the plain idle picture after the app has really stopped sending for this long.
const IDLE_AFTER_MS: u64 = 15000;
/// How often the shared frame buffer is reopened by name, since the camera service
/// may replace it when a camera app attaches or detaches.
const MAPPING_REFRESH_MS: u64 = 500;
/// Size of the plain idle picture, kept tiny since it scales up to any size unchanged.
const IDLE_SIZE: (usize, usize) = (64, 36);

pub struct FrameReader {
    name: &'static str,
    mapping: Option<shm::Mapping>,
    last_attempt: u64,
    frame: Vec<u8>,
    scratch: Vec<u8>,
    last_good: u64,
    have_frame: bool,
    /// Width and height of the picture held in `frame`.
    size: (usize, usize),
}

impl FrameReader {
    pub fn new(name: &'static str) -> Self {
        let mut r = Self {
            name,
            mapping: shm::Mapping::open_or_create(name),
            last_attempt: unsafe { GetTickCount64() },
            frame: vec![0; shm::FRAME_SIZE],
            scratch: vec![0; shm::FRAME_SIZE],
            last_good: 0,
            have_frame: false,
            size: IDLE_SIZE,
        };
        r.fill_idle();
        r
    }

    /// Loads the newest whole frame. A failed or torn read keeps the previous
    /// picture, so a single bad sample cannot flash a dark frame in a camera app.
    fn refresh(&mut self) {
        let now = unsafe { GetTickCount64() };
        if now - self.last_attempt >= MAPPING_REFRESH_MS {
            self.last_attempt = now;
            self.mapping = shm::Mapping::open_or_create(self.name);
        }
        let read = self.mapping.as_ref().and_then(|m| unsafe { shm::read_frame(m.ptr(), m.size(), &mut self.scratch) });
        match read {
            Some((t, w, h)) if now.saturating_sub(t) < STALE_MS => {
                let len = (w as usize) * (h as usize) * 3 / 2;
                self.frame[..len].copy_from_slice(&self.scratch[..len]);
                self.size = (w as usize, h as usize);
                self.last_good = now;
                self.have_frame = true;
            }
            _ if !self.have_frame || now.saturating_sub(self.last_good) > IDLE_AFTER_MS => {
                self.fill_idle();
                self.last_good = now;
            }
            _ => {}
        }
    }

    fn fill_idle(&mut self) {
        let (w, h) = IDLE_SIZE;
        self.size = IDLE_SIZE;
        self.frame[..w * h].fill(24);
        self.frame[w * h..w * h * 3 / 2].fill(128);
        self.have_frame = true;
    }

    /// Writes the current frame at the requested size in NV12 format.
    pub fn fill_nv12(&mut self, dst: *mut u8, pitch: usize, w: usize, h: usize) {
        self.refresh();
        unsafe { scale_nv12(&self.frame, self.size, dst, pitch, w, h) };
    }

    /// Writes the current frame at the requested size in YUY2 format.
    pub fn fill_yuy2(&mut self, dst: *mut u8, stride: usize, w: usize, h: usize) {
        self.refresh();
        unsafe { scale_yuy2(&self.frame, self.size, dst, stride, w, h) };
    }
}

/// Resizes an NV12 frame of size `(sw, sh)` by copying the nearest pixel.
unsafe fn scale_nv12(src: &[u8], (sw, sh): (usize, usize), dst: *mut u8, pitch: usize, w: usize, h: usize) {
    let xs: Vec<usize> = (0..w).map(|x| x * sw / w).collect();
    for y in 0..h {
        let s = &src[(y * sh / h) * sw..];
        let d = std::slice::from_raw_parts_mut(dst.add(y * pitch), w);
        if w == sw {
            d.copy_from_slice(&s[..w]);
        } else {
            for (x, px) in d.iter_mut().enumerate() {
                *px = s[xs[x]];
            }
        }
    }
    let (suv, duv) = (&src[sw * sh..], dst.add(pitch * h));
    for y in 0..h / 2 {
        let s = &suv[(y * (sh / 2) / (h / 2)) * sw..];
        let d = std::slice::from_raw_parts_mut(duv.add(y * pitch), w);
        if w == sw {
            d.copy_from_slice(&s[..w]);
        } else {
            for x in 0..w / 2 {
                let sx = (x * (sw / 2) / (w / 2)) * 2;
                d[2 * x] = s[sx];
                d[2 * x + 1] = s[sx + 1];
            }
        }
    }
}

/// Resizes an NV12 frame of size `(sw, sh)` into YUY2 format by copying the nearest pixel.
unsafe fn scale_yuy2(src: &[u8], (sw, sh): (usize, usize), dst: *mut u8, stride: usize, w: usize, h: usize) {
    let xs: Vec<usize> = (0..w).map(|x| x * sw / w).collect();
    let uv_plane = &src[sw * sh..];
    for y in 0..h {
        let sy = y * sh / h;
        let luma = &src[sy * sw..];
        let uv = &uv_plane[(sy / 2) * sw..];
        let d = std::slice::from_raw_parts_mut(dst.add(y * stride), w * 2);
        for (x, px) in d.chunks_exact_mut(4).enumerate() {
            let (x0, x1) = (xs[2 * x], xs[2 * x + 1]);
            let c = (x0 / 2) * 2;
            px.copy_from_slice(&[luma[x0], uv[c], luma[x1], uv[c + 1]]);
        }
    }
}

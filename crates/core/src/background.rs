//! Replaces the background behind the person in the outgoing video.
//!
//! Frames are segmented by a small ONNX selfie model, smoothed over time so the
//! edge does not flicker, then composited in NV12. Everything runs locally on
//! the CPU and the model is embedded in the binary.
//!
//! The embedded weights come from
//! <https://huggingface.co/onnx-community/mediapipe_selfie_segmentation_landscape>
//! and are licensed under Apache-2.0.

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use tract_hir::internal::GenericFactoid;
use tract_onnx::prelude::*;

/// The landscape selfie model takes 256x144 RGB pictures scaled to 0..1.
const MODEL_WIDTH: usize = 256;
const MODEL_HEIGHT: usize = 144;
const MODEL_PIXELS: usize = MODEL_WIDTH * MODEL_HEIGHT;
const MODEL_BYTES: &[u8] = include_bytes!("../assets/selfie_segmentation_landscape.onnx");

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub enum BackgroundMode {
    #[default]
    Off,
    Blur,
    Color,
    Image,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct BackgroundSettings {
    pub mode: BackgroundMode,
    /// Blur strength from 0 (light) to 100 (strong).
    pub blur: u8,
    /// Hex color used by [`BackgroundMode::Color`], such as "#00b140".
    pub color: String,
    /// Background picture, either a data URL from the app or a file path.
    pub image: Option<String>,
}

impl Default for BackgroundSettings {
    fn default() -> Self {
        Self { mode: BackgroundMode::Off, blur: 60, color: "#00b140".into(), image: None }
    }
}

impl BackgroundSettings {
    fn blur_amount(&self) -> u8 {
        self.blur.min(100)
    }
}

/// Keeps the cached segmentation model, mask and background assets for the pipeline.
pub struct BackgroundProcessor {
    settings: BackgroundSettings,
    segmenter: Option<Segmenter>,
    scale: ScaleMap,
    mask_scale: ScaleMap,
    alpha: Vec<u8>,
    blur: BlurBackground,
    image: Option<ImageBackground>,
}

impl Default for BackgroundProcessor {
    fn default() -> Self {
        Self {
            settings: BackgroundSettings::default(),
            segmenter: None,
            scale: ScaleMap::default(),
            mask_scale: ScaleMap::default(),
            alpha: Vec::new(),
            blur: BlurBackground::default(),
            image: None,
        }
    }
}

impl BackgroundProcessor {
    /// Applies new settings, loading the model the first time a background is chosen.
    pub fn configure(&mut self, settings: &BackgroundSettings) {
        if self.settings != *settings {
            self.settings = settings.clone();
            self.image = None;
            self.scale = ScaleMap::default();
            self.mask_scale = ScaleMap::default();
            self.blur = BlurBackground::default();
            if self.settings.mode == BackgroundMode::Off {
                self.alpha.clear();
            }
        }
        if self.settings.mode != BackgroundMode::Off && self.segmenter.is_none() {
            match Segmenter::new() {
                Ok(s) => self.segmenter = Some(s),
                Err(e) => tracing::warn!("virtual background unavailable: {e}"),
            }
        }
    }

    pub fn is_active(&self) -> bool {
        self.settings.mode != BackgroundMode::Off && self.segmenter.is_some()
    }

    /// Replaces the background of a finished NV12 frame in place.
    pub fn apply(&mut self, frame: &mut [u8], (w, h): (usize, usize)) {
        if self.settings.mode == BackgroundMode::Off || w < 2 || h < 2 || frame.len() < w * h * 3 / 2 {
            return;
        }
        let Some(segmenter) = self.segmenter.as_mut() else { return };
        let mask = segmenter.run(frame, (w, h));

        if self.mask_scale.size() != (w, h) {
            self.mask_scale = ScaleMap::new(MODEL_WIDTH, MODEL_HEIGHT, w, h);
        }
        self.alpha.resize(w * h, 0);
        upsample_mask(&self.mask_scale, mask, &mut self.alpha);

        match self.settings.mode {
            BackgroundMode::Blur => {
                self.blur.prepare(frame, (w, h), self.settings.blur_amount());
                if self.scale.size() != (w, h) {
                    self.scale = ScaleMap::new(self.blur.width, self.blur.height, w, h);
                }
                compose_blur(frame, (w, h), &self.alpha, &self.blur, &self.scale);
            }
            BackgroundMode::Color => {
                let (y, u, v) = color_yuv(&self.settings.color);
                compose_flat(frame, (w, h), &self.alpha, y, u, v);
            }
            BackgroundMode::Image => {
                let wanted = self.settings.image.as_deref().unwrap_or_default();
                if self.image.as_ref().is_none_or(|img| img.key != wanted || img.size != (w, h)) {
                    match ImageBackground::load(wanted, (w, h)) {
                        Ok(img) => self.image = Some(img),
                        Err(e) => {
                            tracing::warn!("background image could not be used: {e}");
                            self.image = Some(ImageBackground::blank(wanted, (w, h)));
                        }
                    }
                }
                if let Some(img) = self.image.as_ref() {
                    compose_image(frame, (w, h), &self.alpha, &img.nv12);
                }
            }
            BackgroundMode::Off => {}
        }
    }
}

struct Segmenter {
    model: Arc<TypedRunnableModel>,
    input: Vec<f32>,
    mask: Vec<f32>,
    smoothed: Vec<f32>,
    has_previous: bool,
}

impl Segmenter {
    fn new() -> TractResult<Self> {
        let mut model = tract_onnx::onnx().model_for_read(&mut &MODEL_BYTES[..])?;
        // The graph is exported with a symbolic batch, but some internal layers
        // assume a batch of one. Fix the symbol before analysing the graph.
        if let Some(GenericFactoid::Only(dim)) = model.outlet_fact(model.inputs[0])?.shape.dim(0) {
            if let Some(symbol) = dim.symbols().into_iter().next() {
                model.set_symbols(&HashMap::from([(symbol, TDim::Val(1))]))?;
            }
        }
        let model = model
            .with_input_fact(0, f32::fact([1, 3, MODEL_HEIGHT, MODEL_WIDTH]).into())?
            .into_optimized()?
            .into_runnable()?;
        Ok(Self {
            model,
            input: vec![0.0; 3 * MODEL_PIXELS],
            mask: vec![0.0; MODEL_PIXELS],
            smoothed: vec![0.0; MODEL_PIXELS],
            has_previous: false,
        })
    }

    /// Returns a smoothed person mask where 1 is the foreground and 0 the background.
    fn run(&mut self, nv12: &[u8], (w, h): (usize, usize)) -> &[f32] {
        fill_model_input(&mut self.input, nv12, (w, h));
        let Ok(input) = Tensor::from_shape(&[1, 3, MODEL_HEIGHT, MODEL_WIDTH], &self.input) else {
            return &self.smoothed;
        };
        let out = match self.model.run(tvec!(input.into())) {
            Ok(out) => out,
            Err(e) => {
                tracing::warn!("segmentation failed: {e}");
                return &self.smoothed;
            }
        };
        let Ok(values) = out[0].to_plain_array_view::<f32>() else {
            return &self.smoothed;
        };
        let gain = if self.has_previous { 0.35 } else { 1.0 };
        let keep = 1.0 - gain;
        for (i, &raw) in values.iter().take(MODEL_PIXELS).enumerate() {
            // The graph already ends in a sigmoid, so this is a person probability.
            let p = raw.clamp(0.0, 1.0);
            let value = self.smoothed[i] * keep + p * gain;
            self.smoothed[i] = value;
            self.mask[i] = smoothstep(value);
        }
        self.has_previous = true;
        &self.mask
    }
}

/// Turns one NV12 frame into the model's normalized NCHW RGB float input.
fn fill_model_input(input: &mut [f32], nv12: &[u8], (w, h): (usize, usize)) {
    let (red, rest) = input.split_at_mut(MODEL_PIXELS);
    let (green, blue) = rest.split_at_mut(MODEL_PIXELS);
    let y_size = w * h;
    for my in 0..MODEL_HEIGHT {
        let sy = (my * h / MODEL_HEIGHT).min(h - 1);
        let uv_row = y_size + (sy / 2) * w;
        for mx in 0..MODEL_WIDTH {
            let sx = (mx * w / MODEL_WIDTH).min(w - 1);
            let i = sy * w + sx;
            let y = (nv12[i] as f32 - 16.0) * 1.164;
            let c = uv_row + (sx / 2) * 2;
            let u = nv12[c] as f32 - 128.0;
            let v = nv12[c + 1] as f32 - 128.0;
            let o = my * MODEL_WIDTH + mx;
            red[o] = (y + 1.596 * v).clamp(0.0, 255.0) / 255.0;
            green[o] = (y - 0.392 * u - 0.813 * v).clamp(0.0, 255.0) / 255.0;
            blue[o] = (y + 2.017 * u).clamp(0.0, 255.0) / 255.0;
        }
    }
}

/// Softens the edge between the person and the background.
fn smoothstep(p: f32) -> f32 {
    let t = ((p - 0.32) / 0.36).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Precomputed source coordinates for resampling one plane into another size.
#[derive(Default)]
struct ScaleMap {
    src_w: usize,
    src_h: usize,
    dst_w: usize,
    dst_h: usize,
    x0: Vec<u32>,
    x1: Vec<u32>,
    fx: Vec<f32>,
    y0: Vec<u32>,
    y1: Vec<u32>,
    fy: Vec<f32>,
}

impl ScaleMap {
    fn new(src_w: usize, src_h: usize, dst_w: usize, dst_h: usize) -> Self {
        let axis = |src: usize, dst: usize| {
            let scale = src as f32 / dst as f32;
            let mut a = Vec::with_capacity(dst);
            let mut b = Vec::with_capacity(dst);
            let mut f = Vec::with_capacity(dst);
            for i in 0..dst {
                let pos = (i as f32 + 0.5) * scale - 0.5;
                let lo = pos.floor();
                let hi = pos.ceil();
                a.push(lo.clamp(0.0, src.saturating_sub(1) as f32) as u32);
                b.push(hi.clamp(0.0, src.saturating_sub(1) as f32) as u32);
                f.push((pos - lo).clamp(0.0, 1.0));
            }
            (a, b, f)
        };
        let (x0, x1, fx) = axis(src_w, dst_w);
        let (y0, y1, fy) = axis(src_h, dst_h);
        Self { src_w, src_h, dst_w, dst_h, x0, x1, fx, y0, y1, fy }
    }

    fn size(&self) -> (usize, usize) {
        (self.dst_w, self.dst_h)
    }
}

fn upsample_mask(map: &ScaleMap, mask: &[f32], alpha: &mut [u8]) {
    for y in 0..map.dst_h {
        let (r0, r1, fy) = (map.y0[y] as usize, map.y1[y] as usize, map.fy[y]);
        let row0 = r0 * MODEL_WIDTH;
        let row1 = r1 * MODEL_WIDTH;
        let out = &mut alpha[y * map.dst_w..(y + 1) * map.dst_w];
        for x in 0..map.dst_w {
            let (c0, c1, fx) = (map.x0[x] as usize, map.x1[x] as usize, map.fx[x]);
            let top = mask[row0 + c0] + (mask[row0 + c1] - mask[row0 + c0]) * fx;
            let bottom = mask[row1 + c0] + (mask[row1 + c1] - mask[row1 + c0]) * fx;
            let p = top + (bottom - top) * fy;
            out[x] = (p * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
        }
    }
}

#[derive(Default)]
struct BlurBackground {
    size: (usize, usize),
    strength: u8,
    width: usize,
    height: usize,
    y: Vec<u8>,
    uv: Vec<u8>,
}

impl BlurBackground {
    fn prepare(&mut self, frame: &[u8], (w, h): (usize, usize), strength: u8) {
        if self.size == (w, h) && self.strength == strength && !self.y.is_empty() {
            // The scene changes every frame; only the small picture is refreshed here.
        } else {
            let factor = 4.0 + strength as f32 * 0.28;
            let mut sw = ((w as f32 / factor).round() as usize).clamp(32, w).max(2) & !1;
            let mut sh = (sw * h / w).max(2) & !1;
            if sw > w {
                sw = w & !1;
            }
            if sh > h {
                sh = h & !1;
            }
            self.size = (w, h);
            self.strength = strength;
            self.width = sw;
            self.height = sh;
            self.y.resize(sw * sh, 16);
            self.uv.resize(sw * sh / 2, 128);
        }
        downsample_nv12(frame, (w, h), &mut self.y, &mut self.uv, self.width, self.height);
        box_blur(&mut self.y, self.width, self.height, 1);
        box_blur(&mut self.uv, self.width & !1, self.height / 2, 1);
    }
}

fn downsample_nv12(src: &[u8], (w, h): (usize, usize), y: &mut [u8], uv: &mut [u8], sw: usize, sh: usize) {
    let y_size = w * h;
    for dy in 0..sh {
        let sy = ((dy as f32 + 0.5) * h as f32 / sh as f32) as usize;
        let sy = sy.min(h - 1);
        let dst = &mut y[dy * sw..(dy + 1) * sw];
        let src_row = &src[sy * w..sy * w + w];
        for (dx, out) in dst.iter_mut().enumerate() {
            let sx = ((dx as f32 + 0.5) * w as f32 / sw as f32) as usize;
            *out = src_row[sx.min(w - 1)];
        }
    }
    let cw = sw / 2;
    for dy in 0..sh / 2 {
        let sy = (((dy as f32 + 0.5) * h as f32 / sh as f32) as usize).min(h - 1);
        let src_row = &src[y_size + (sy / 2) * w..y_size + (sy / 2) * w + w];
        for dx in 0..cw {
            let sx = (((dx as f32 + 0.5) * w as f32 / sw as f32) as usize * 2).min(w - 2);
            let o = (dy * cw + dx) * 2;
            uv[o] = src_row[sx];
            uv[o + 1] = src_row[sx + 1];
        }
    }
}

/// Separable box blur with edge clamping, used only on the small background copy.
fn box_blur(plane: &mut [u8], w: usize, h: usize, radius: usize) {
    if w == 0 || h == 0 || radius == 0 {
        return;
    }
    let mut temp = vec![0u8; plane.len()];
    let norm = (radius * 2 + 1) as u32;
    for y in 0..h {
        let row = &plane[y * w..(y + 1) * w];
        let out = &mut temp[y * w..(y + 1) * w];
        for x in 0..w {
            let mut sum = 0u32;
            for k in 0..=radius * 2 {
                let sx = (x + k).saturating_sub(radius).min(w - 1);
                sum += row[sx] as u32;
            }
            out[x] = (sum / norm) as u8;
        }
    }
    for y in 0..h {
        for x in 0..w {
            let mut sum = 0u32;
            for k in 0..=radius * 2 {
                let sy = (y + k).saturating_sub(radius).min(h - 1);
                sum += temp[sy * w + x] as u32;
            }
            plane[y * w + x] = (sum / norm) as u8;
        }
    }
}

fn compose_blur(frame: &mut [u8], (w, h): (usize, usize), alpha: &[u8], bg: &BlurBackground, map: &ScaleMap) {
    if map.size() != (w, h) || bg.width != map.src_w || bg.height != map.src_h {
        return;
    }
    let y_size = w * h;
    let (luma, chroma) = frame.split_at_mut(y_size);
    for oy in 0..h {
        let (r0, r1, fy) = (map.y0[oy] as usize, map.y1[oy] as usize, map.fy[oy]);
        let y_row0 = r0 * bg.width;
        let y_row1 = r1 * bg.width;
        let a_row = &alpha[oy * w..(oy + 1) * w];
        let out = &mut luma[oy * w..(oy + 1) * w];
        for ox in 0..w {
            let (c0, c1, fx) = (map.x0[ox] as usize, map.x1[ox] as usize, map.fx[ox]);
            let top = bg.y[y_row0 + c0] as f32 + (bg.y[y_row0 + c1] as f32 - bg.y[y_row0 + c0] as f32) * fx;
            let bottom = bg.y[y_row1 + c0] as f32 + (bg.y[y_row1 + c1] as f32 - bg.y[y_row1 + c0] as f32) * fx;
            let background = top + (bottom - top) * fy;
            let a = a_row[ox] as f32;
            out[ox] = ((out[ox] as f32 * a + background * (255.0 - a)) / 255.0 + 0.5) as u8;
        }
    }

    let cw = w / 2;
    let ch = h / 2;
    let small_cw = bg.width / 2;
    for oy in 0..ch {
        let (r0, r1, fy) = (map.y0[oy * 2] as usize / 2, map.y1[oy * 2] as usize / 2, map.fy[oy * 2]);
        let row0 = r0 * small_cw * 2;
        let row1 = r1 * small_cw * 2;
        let a_row = &alpha[oy * 2 * w..oy * 2 * w + w];
        let out = &mut chroma[oy * w..(oy + 1) * w];
        for ox in 0..cw {
            let (c0, c1, fx) = (map.x0[ox * 2] as usize / 2, map.x1[ox * 2] as usize / 2, map.fx[ox * 2]);
            let s0 = c0 * 2;
            let s1 = c1 * 2;
            let top_u = bg.uv[row0 + s0] as f32 + (bg.uv[row0 + s1] as f32 - bg.uv[row0 + s0] as f32) * fx;
            let bottom_u = bg.uv[row1 + s0] as f32 + (bg.uv[row1 + s1] as f32 - bg.uv[row1 + s0] as f32) * fx;
            let top_v = bg.uv[row0 + s0 + 1] as f32 + (bg.uv[row0 + s1 + 1] as f32 - bg.uv[row0 + s0 + 1] as f32) * fx;
            let bottom_v = bg.uv[row1 + s0 + 1] as f32 + (bg.uv[row1 + s1 + 1] as f32 - bg.uv[row1 + s0 + 1] as f32) * fx;
            let bu = top_u + (bottom_u - top_u) * fy;
            let bv = top_v + (bottom_v - top_v) * fy;
            let a = a_row[ox * 2] as f32;
            out[ox * 2] = ((out[ox * 2] as f32 * a + bu * (255.0 - a)) / 255.0 + 0.5) as u8;
            out[ox * 2 + 1] = ((out[ox * 2 + 1] as f32 * a + bv * (255.0 - a)) / 255.0 + 0.5) as u8;
        }
    }
}

fn compose_flat(frame: &mut [u8], (w, h): (usize, usize), alpha: &[u8], y: u8, u: u8, v: u8) {
    let y_size = w * h;
    let (luma, chroma) = frame.split_at_mut(y_size);
    for (i, px) in luma.iter_mut().enumerate() {
        let a = alpha[i] as u32;
        *px = ((*px as u32 * a + y as u32 * (255 - a) + 127) / 255) as u8;
    }
    let cw = w / 2;
    for cy in 0..h / 2 {
        for cx in 0..cw {
            let a = alpha[cy * 2 * w + cx * 2] as u32;
            let i = cy * w + cx * 2;
            chroma[i] = ((chroma[i] as u32 * a + u as u32 * (255 - a) + 127) / 255) as u8;
            chroma[i + 1] = ((chroma[i + 1] as u32 * a + v as u32 * (255 - a) + 127) / 255) as u8;
        }
    }
}

fn compose_image(frame: &mut [u8], (w, h): (usize, usize), alpha: &[u8], image: &[u8]) {
    if image.len() < w * h * 3 / 2 {
        return;
    }
    let y_size = w * h;
    let (luma, chroma) = frame.split_at_mut(y_size);
    for (i, px) in luma.iter_mut().enumerate() {
        let a = alpha[i] as u32;
        *px = ((*px as u32 * a + image[i] as u32 * (255 - a) + 127) / 255) as u8;
    }
    for (i, px) in chroma.iter_mut().enumerate() {
        let cy = i / w;
        let cx = i % w;
        let a = alpha[cy * 2 * w + (cx / 2) * 2] as u32;
        *px = ((*px as u32 * a + image[y_size + i] as u32 * (255 - a) + 127) / 255) as u8;
    }
}

struct ImageBackground {
    key: String,
    size: (usize, usize),
    nv12: Vec<u8>,
}

impl ImageBackground {
    fn blank(key: &str, (w, h): (usize, usize)) -> Self {
        Self { key: key.to_string(), size: (w, h), nv12: vec![16; w * h * 3 / 2] }
    }

    fn load(key: &str, (w, h): (usize, usize)) -> Result<Self, String> {
        let bytes = if let Some(encoded) = key.strip_prefix("data:") {
            let payload = encoded.split_once(',').map_or(encoded, |(_, p)| p);
            BASE64.decode(payload.trim()).map_err(|e| format!("invalid image data: {e}"))?
        } else {
            std::fs::read(Path::new(key)).map_err(|e| format!("could not read {key}: {e}"))?
        };
        let image = image::load_from_memory(&bytes).map_err(|e| e.to_string())?.to_rgb8();
        let (iw, ih) = image.dimensions();
        if iw == 0 || ih == 0 {
            return Err("empty image".into());
        }
        let scale = (w as f32 / iw as f32).max(h as f32 / ih as f32);
        let nw = ((iw as f32 * scale).ceil() as u32).max(1);
        let nh = ((ih as f32 * scale).ceil() as u32).max(1);
        let resized = image::imageops::resize(&image, nw, nh, image::imageops::FilterType::Triangle);
        let x0 = (nw.saturating_sub(w as u32)) / 2;
        let y0 = (nh.saturating_sub(h as u32)) / 2;
        let mut nv12 = vec![0u8; w * h * 3 / 2];
        for y in 0..h {
            for x in 0..w {
                let p = resized.get_pixel((x0 + x as u32).min(nw - 1), (y0 + y as u32).min(nh - 1));
                let (yy, _u, _v) = rgb_yuv(p[0], p[1], p[2]);
                nv12[y * w + x] = yy;
            }
        }
        let cw = w / 2;
        for cy in 0..h / 2 {
            for cx in 0..cw {
                let p = resized.get_pixel(
                    (x0 + (cx * 2) as u32).min(nw - 1),
                    (y0 + (cy * 2) as u32).min(nh - 1),
                );
                let (_, u, v) = rgb_yuv(p[0], p[1], p[2]);
                let i = w * h + cy * w + cx * 2;
                nv12[i] = u;
                nv12[i + 1] = v;
            }
        }
        Ok(Self { key: key.to_string(), size: (w, h), nv12 })
    }
}

fn rgb_yuv(r: u8, g: u8, b: u8) -> (u8, u8, u8) {
    let (r, g, b) = (r as f32, g as f32, b as f32);
    let y = 16.0 + 0.257 * r + 0.504 * g + 0.098 * b;
    let u = 128.0 - 0.148 * r - 0.291 * g + 0.439 * b;
    let v = 128.0 + 0.439 * r - 0.368 * g - 0.071 * b;
    (y.clamp(16.0, 235.0) as u8, u.clamp(16.0, 240.0) as u8, v.clamp(16.0, 240.0) as u8)
}

fn color_yuv(color: &str) -> (u8, u8, u8) {
    let [r, g, b] = parse_hex_color(color).unwrap_or([0, 177, 64]);
    rgb_yuv(r, g, b)
}

/// Reads "#rgb", "#rrggbb" or the same without the hash.
fn parse_hex_color(value: &str) -> Option<[u8; 3]> {
    let hex = value.trim().trim_start_matches('#');
    let nibble = |c: u8| -> Option<u8> {
        match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            b'A'..=b'F' => Some(c - b'A' + 10),
            _ => None,
        }
    };
    match hex.len() {
        3 => {
            let mut out = [0u8; 3];
            for (i, c) in hex.bytes().enumerate() {
                let n = nibble(c)?;
                out[i] = n * 17;
            }
            Some(out)
        }
        6 => {
            let mut out = [0u8; 3];
            for (i, pair) in hex.as_bytes().chunks(2).enumerate() {
                out[i] = nibble(pair[0])? * 16 + nibble(pair[1])?;
            }
            Some(out)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hex_colors() {
        assert_eq!(parse_hex_color("#00b140"), Some([0, 177, 64]));
        assert_eq!(parse_hex_color("00B140"), Some([0, 177, 64]));
        assert_eq!(parse_hex_color("#0f8"), Some([0, 255, 136]));
        assert_eq!(parse_hex_color("green"), None);
    }

    #[test]
    fn chroma_key_is_broadcast_green() {
        let (y, u, v) = color_yuv("#00b140");
        assert!((90..=120).contains(&y), "unexpected green luma {y}");
        assert!(u < 110 && v < 110, "unexpected chroma {u}, {v}");
    }

    #[test]
    fn scale_map_covers_both_ends() {
        let map = ScaleMap::new(MODEL_WIDTH, MODEL_HEIGHT, 1920, 1080);
        assert_eq!((map.x0[0], map.x1[0]), (0, 0));
        assert_eq!((map.x0[1919], map.x1[1919]), (255, 255));
        assert_eq!((map.y0[1079], map.y1[1079]), (MODEL_HEIGHT as u32 - 1, MODEL_HEIGHT as u32 - 1));
    }

    #[test]
    fn blur_planes_stay_in_range() {
        let (w, h) = (64, 36);
        let mut frame = vec![128u8; w * h * 3 / 2];
        frame[..w * h].fill(200);
        let mut bg = BlurBackground::default();
        bg.prepare(&frame, (w, h), 100);
        assert_eq!(bg.y.len(), bg.width * bg.height);
        assert!(bg.y.iter().all(|&p| p > 150));
        assert_eq!(bg.uv.len(), bg.width * bg.height / 2);
    }

    #[test]
    fn segmentation_model_accepts_a_fixed_batch() {
        let mut seg = match Segmenter::new() {
            Ok(s) => s,
            Err(e) => panic!("model failed to load: {e}"),
        };
        let frame = vec![128u8; 256 * 144 * 3 / 2];
        let mask = seg.run(&frame, (256, 144));
        assert_eq!(mask.len(), MODEL_PIXELS);
        assert!(mask.iter().all(|p| (0.0..=1.0).contains(p)));
    }
}

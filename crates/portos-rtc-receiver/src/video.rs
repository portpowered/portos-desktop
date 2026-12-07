//! H.264 decoding and where decoded pictures go.

use minifb::{Key, ScaleMode, Window, WindowOptions};

/// Where decoded pictures go.
pub trait FrameSink {
    /// Shows one picture: `pixels` is `width * height` 0RGB values, row by row.
    fn show(&mut self, width: usize, height: usize, pixels: &[u32]);
    /// Keeps the sink responsive between pictures. False once it has been
    /// closed, which ends the session.
    fn pump(&mut self) -> bool;
}

/// Discards pictures (a headless instance, and tests).
pub struct NullSink;

impl FrameSink for NullSink {
    fn show(&mut self, _width: usize, _height: usize, _pixels: &[u32]) {}
    fn pump(&mut self) -> bool {
        true
    }
}

/// A window on this computer's screen, opened with the first picture.
struct WindowSink {
    title: String,
    window: Option<Window>,
    size: (usize, usize),
    closed: bool,
}

/// A sink that shows pictures in a window titled `title`.
#[must_use]
pub fn window_sink(title: String) -> Box<dyn FrameSink> {
    Box::new(WindowSink { title, window: None, size: (0, 0), closed: false })
}

impl FrameSink for WindowSink {
    fn show(&mut self, width: usize, height: usize, pixels: &[u32]) {
        if self.closed {
            return;
        }
        if self.window.is_none() || self.size != (width, height) {
            #[cfg(windows)]
            crate::dpi::make_dpi_aware();
            // Pictures open at their own size, pixel for pixel; bigger than
            // 1080p opens at half. The window scales them and can be resized.
            let (w, h) = if width > 1920 { (width / 2, height / 2) } else { (width, height) };
            let options = WindowOptions { resize: true, scale_mode: ScaleMode::AspectRatioStretch, ..WindowOptions::default() };
            match Window::new(&self.title, w, h, options) {
                Ok(window) => {
                    self.window = Some(window);
                    self.size = (width, height);
                }
                Err(e) => {
                    eprintln!("rtc-receiver: cannot open the video window: {e}");
                    self.closed = true;
                    return;
                }
            }
        }
        if let Some(window) = self.window.as_mut()
            && let Err(e) = window.update_with_buffer(pixels, width, height)
        {
            eprintln!("rtc-receiver: cannot draw the picture: {e}");
        }
    }

    fn pump(&mut self) -> bool {
        if self.closed {
            return false;
        }
        match self.window.as_mut() {
            None => true,
            Some(window) => {
                if !window.is_open() || window.is_key_down(Key::Escape) {
                    self.closed = true;
                    return false;
                }
                window.update();
                true
            }
        }
    }
}

/// A decoded picture, borrowed from the decoder until the next decode.
pub struct Picture<'a> {
    pub width: usize,
    pub height: usize,
    pub pixels: &'a [u32],
}

/// An H.264 decoder that turns Annex B access units into 0RGB pictures.
/// Windows: the Media Foundation decoder (every profile, GPU when it can).
/// Elsewhere: `OpenH264`, which handles Constrained Baseline and only some of
/// what cameras send at higher profiles.
pub struct Decoder {
    #[cfg(windows)]
    inner: crate::mf::MfDecoder,
    #[cfg(not(windows))]
    inner: openh264::decoder::Decoder,
    #[cfg(not(windows))]
    rgb: Vec<u8>,
    pixels: Vec<u32>,
}

impl Decoder {
    pub fn new() -> Result<Self, String> {
        #[cfg(windows)]
        let decoder = Self { inner: crate::mf::MfDecoder::new()?, pixels: Vec::new() };
        #[cfg(not(windows))]
        let decoder = Self {
            inner: openh264::decoder::Decoder::new().map_err(|e| format!("H.264 decoder: {e}"))?,
            rgb: Vec::new(),
            pixels: Vec::new(),
        };
        Ok(decoder)
    }

    /// Decodes one access unit (Annex B, start codes included). `None` while
    /// the decoder has no complete picture yet, as before the first keyframe.
    #[cfg(windows)]
    pub fn decode(&mut self, annex_b: &[u8]) -> Result<Option<Picture<'_>>, String> {
        let Some((width, height)) = self.inner.decode(annex_b, &mut self.pixels)? else { return Ok(None) };
        Ok(Some(Picture { width, height, pixels: &self.pixels }))
    }

    /// Decodes one access unit (Annex B, start codes included). `None` while
    /// the decoder has no complete picture yet, as before the first keyframe.
    #[cfg(not(windows))]
    pub fn decode(&mut self, annex_b: &[u8]) -> Result<Option<Picture<'_>>, String> {
        use openh264::formats::YUVSource;
        let Some(yuv) = self.inner.decode(annex_b).map_err(|e| e.to_string())? else { return Ok(None) };
        let (width, height) = yuv.dimensions();
        self.rgb.resize(width * height * 3, 0);
        yuv.write_rgb8(&mut self.rgb);
        self.pixels.clear();
        self.pixels.extend(self.rgb.chunks_exact(3).map(|p| (u32::from(p[0]) << 16) | (u32::from(p[1]) << 8) | u32::from(p[2])));
        Ok(Some(Picture { width, height, pixels: &self.pixels }))
    }
}

/// Converts the `crop` rectangle (x, y, width, height) of an NV12 picture
/// to 0RGB in `out`, returning its size. `luma` and `chroma` are the two
/// planes, `stride` bytes a row. BT.709, limited range, as HD cameras send.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn nv12_to_0rgb(
    luma: &[u8],
    chroma: &[u8],
    stride: usize,
    crop: (usize, usize, usize, usize),
    out: &mut Vec<u32>,
) -> (usize, usize) {
    let (x0, y0, width, height) = crop;
    out.clear();
    out.reserve(width * height);
    for row in y0..y0 + height {
        let y_row = luma.get(row * stride..).unwrap_or(&[]);
        let uv_row = chroma.get((row / 2) * stride..).unwrap_or(&[]);
        for col in x0..x0 + width {
            let y = i32::from(y_row.get(col).copied().unwrap_or(16)) - 16;
            let u = i32::from(uv_row.get(col & !1).copied().unwrap_or(128)) - 128;
            let v = i32::from(uv_row.get(col | 1).copied().unwrap_or(128)) - 128;
            let c = 298 * y + 128;
            let r = (c + 459 * v) >> 8;
            let g = (c - 55 * u - 136 * v) >> 8;
            let b = (c + 541 * u) >> 8;
            #[allow(clippy::cast_sign_loss)] // clamped to 0..=255 first
            let px = ((r.clamp(0, 255) as u32) << 16) | ((g.clamp(0, 255) as u32) << 8) | (b.clamp(0, 255) as u32);
            out.push(px);
        }
    }
    (width, height)
}

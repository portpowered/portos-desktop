//! H.264 decoding with `VideoToolbox`, the decoder that ships with macOS.
//!
//! Apple's licence covers it (unlike an `OpenH264` built from source), it
//! decodes every profile cameras send (Ring sends High) and uses the
//! hardware decoder when there is one. Access units arrive as Annex B;
//! `VideoToolbox` takes the parameter sets apart and the other NAL units
//! length-prefixed, so a new SPS or PPS (cameras resend them with every
//! keyframe, and change them when they switch encodings) starts a new
//! decompression session when it differs from the last.
//!
//! The functions are declared here rather than taken from a bindings
//! crate: about fifteen C functions of Core Foundation, Core Media, Core
//! Video and `VideoToolbox`, unchanged since macOS 10.8. Every `unsafe` block
//! makes one call or pointer access and says why it is sound.

use std::ffi::c_void;
use std::ptr;
use std::sync::{Mutex, PoisonError};

type OSStatus = i32;
/// Any Core Foundation object (format descriptions, buffers, sessions).
type CFTypeRef = *const c_void;

/// A C type only ever used behind a pointer.
#[repr(C)]
struct Opaque {
    _private: [u8; 0],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CMTime {
    value: i64,
    timescale: i32,
    flags: u32,
    epoch: i64,
}

/// `CGRect`: its origin (`CGPoint`) and size (`CGSize`), four doubles in
/// this order, laid out as the nested C structs are.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct CGRect {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

type OutputCallback = extern "C" fn(*mut c_void, *mut c_void, OSStatus, u32, *mut c_void, CMTime, CMTime);

#[repr(C)]
struct OutputCallbackRecord {
    callback: OutputCallback,
    refcon: *mut c_void,
}

const CF_NUMBER_SINT32: isize = 3;
/// `kCVPixelFormatType_32BGRA`: `VideoToolbox` converts to it on the GPU,
/// with the colour matrix the stream signals.
const PIXEL_FORMAT_32BGRA: u32 = u32::from_be_bytes(*b"BGRA");
const BLOCK_BUFFER_ASSURE_MEMORY_NOW: u32 = 1;
const PIXEL_BUFFER_LOCK_READ_ONLY: u64 = 1;
/// Each NAL unit in a sample is prefixed with its length in this many bytes.
const NAL_LENGTH_SIZE: i32 = 4;

#[allow(non_upper_case_globals, non_snake_case)]
#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFTypeDictionaryKeyCallBacks: Opaque;
    static kCFTypeDictionaryValueCallBacks: Opaque;
    fn CFRelease(cf: CFTypeRef);
    fn CFRetain(cf: CFTypeRef) -> CFTypeRef;
    fn CFDictionaryCreate(
        allocator: CFTypeRef,
        keys: *const CFTypeRef,
        values: *const CFTypeRef,
        count: isize,
        key_callbacks: *const Opaque,
        value_callbacks: *const Opaque,
    ) -> CFTypeRef;
    fn CFNumberCreate(allocator: CFTypeRef, kind: isize, value: *const c_void) -> CFTypeRef;
}

#[allow(non_upper_case_globals, non_snake_case)]
#[link(name = "CoreVideo", kind = "framework")]
unsafe extern "C" {
    static kCVPixelBufferPixelFormatTypeKey: CFTypeRef;
    fn CVPixelBufferGetPixelFormatType(buffer: CFTypeRef) -> u32;
    fn CVPixelBufferGetWidth(buffer: CFTypeRef) -> usize;
    fn CVPixelBufferGetHeight(buffer: CFTypeRef) -> usize;
    fn CVPixelBufferGetBytesPerRow(buffer: CFTypeRef) -> usize;
    fn CVPixelBufferLockBaseAddress(buffer: CFTypeRef, flags: u64) -> i32;
    fn CVPixelBufferGetBaseAddress(buffer: CFTypeRef) -> *const c_void;
    fn CVPixelBufferUnlockBaseAddress(buffer: CFTypeRef, flags: u64) -> i32;
}

#[allow(non_snake_case)]
#[link(name = "CoreMedia", kind = "framework")]
unsafe extern "C" {
    fn CMVideoFormatDescriptionCreateFromH264ParameterSets(
        allocator: CFTypeRef,
        count: usize,
        pointers: *const *const u8,
        sizes: *const usize,
        nal_length_size: i32,
        out: *mut CFTypeRef,
    ) -> OSStatus;
    fn CMVideoFormatDescriptionGetCleanAperture(description: CFTypeRef, origin_is_top_left: u8) -> CGRect;
    fn CMBlockBufferCreateWithMemoryBlock(
        structure_allocator: CFTypeRef,
        memory: *mut c_void,
        block_length: usize,
        block_allocator: CFTypeRef,
        custom_source: *const c_void,
        offset: usize,
        data_length: usize,
        flags: u32,
        out: *mut CFTypeRef,
    ) -> OSStatus;
    fn CMBlockBufferReplaceDataBytes(source: *const c_void, destination: CFTypeRef, offset: usize, length: usize) -> OSStatus;
    fn CMSampleBufferCreateReady(
        allocator: CFTypeRef,
        data: CFTypeRef,
        format: CFTypeRef,
        samples: isize,
        timing_entries: isize,
        timing: *const c_void,
        size_entries: isize,
        sizes: *const usize,
        out: *mut CFTypeRef,
    ) -> OSStatus;
}

#[allow(non_snake_case)]
#[link(name = "VideoToolbox", kind = "framework")]
unsafe extern "C" {
    fn VTDecompressionSessionCreate(
        allocator: CFTypeRef,
        format: CFTypeRef,
        decoder_specification: CFTypeRef,
        image_attributes: CFTypeRef,
        callback: *const OutputCallbackRecord,
        out: *mut CFTypeRef,
    ) -> OSStatus;
    fn VTDecompressionSessionDecodeFrame(
        session: CFTypeRef,
        sample: CFTypeRef,
        flags: u32,
        frame_refcon: *mut c_void,
        info: *mut u32,
    ) -> OSStatus;
    fn VTDecompressionSessionWaitForAsynchronousFrames(session: CFTypeRef) -> OSStatus;
    fn VTDecompressionSessionInvalidate(session: CFTypeRef);
}

/// One reference to a Core Foundation object, released on drop.
struct Owned(CFTypeRef);

impl Owned {
    fn new(object: CFTypeRef, what: &str) -> Result<Self, String> {
        if object.is_null() { Err(format!("VideoToolbox {what}: not created")) } else { Ok(Self(object)) }
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: the pointer is non-null (see `new`) and this value owns one reference to it.
        unsafe { CFRelease(self.0) };
    }
}

// SAFETY: Core Foundation reference counts are thread-safe, and the
// objects held (decoded pixel buffers) are only read, under a lock.
unsafe impl Send for Owned {}

/// A decompression session, invalidated on drop so that its output
/// callback has stopped before the slot it writes to goes away.
struct Session(Owned);

impl Drop for Session {
    fn drop(&mut self) {
        // SAFETY: a live session.
        let _ = unsafe { VTDecompressionSessionWaitForAsynchronousFrames(self.0.0) };
        // SAFETY: a live session; nothing uses it after this.
        unsafe { VTDecompressionSessionInvalidate(self.0.0) };
    }
}

/// What the output callback hands back: the newest picture, or the error
/// of the last frame that failed.
#[derive(Default)]
struct Slot {
    picture: Option<Owned>,
    status: OSStatus,
}

fn check(status: OSStatus, what: &str) -> Result<(), String> {
    if status == 0 { Ok(()) } else { Err(format!("VideoToolbox {what}: error {status}")) }
}

pub struct VtDecoder {
    // Declared before `slot`, so it is dropped (and invalidated) first.
    session: Option<Session>,
    format: Option<Owned>,
    aperture: Option<CGRect>,
    sps: Vec<u8>,
    pps: Vec<u8>,
    /// Where the output callback puts pictures; boxed so its address
    /// stays fixed while a session points at it.
    slot: Box<Mutex<Slot>>,
    /// The access unit's NAL units, length-prefixed (AVCC).
    sample: Vec<u8>,
}

impl VtDecoder {
    #[allow(clippy::unnecessary_wraps)] // the same shape as the other decoders'
    pub fn new() -> Result<Self, String> {
        Ok(Self { session: None, format: None, aperture: None, sps: Vec::new(), pps: Vec::new(), slot: Box::default(), sample: Vec::new() })
    }

    /// Decodes one access unit (Annex B). Converts the picture it yields
    /// into `pixels` (0RGB) and returns its size; `None` while no picture is
    /// ready, as before the first keyframe.
    pub fn decode(&mut self, annex_b: &[u8], pixels: &mut Vec<u32>) -> Result<Option<(usize, usize)>, String> {
        self.sample.clear();
        let mut changed = false;
        for nal in crate::video::nal_units(annex_b) {
            match nal.first().map(|b| b & 0x1f) {
                Some(7) => {
                    changed |= nal != self.sps.as_slice();
                    nal.clone_into(&mut self.sps);
                }
                Some(8) => {
                    changed |= nal != self.pps.as_slice();
                    nal.clone_into(&mut self.pps);
                }
                // Access unit delimiters carry nothing the decoder needs.
                Some(9) => {}
                _ => {
                    let len = u32::try_from(nal.len()).map_err(|_| "NAL unit too large".to_owned())?;
                    self.sample.extend_from_slice(&len.to_be_bytes());
                    self.sample.extend_from_slice(nal);
                }
            }
        }
        if (changed || self.session.is_none()) && !self.sps.is_empty() && !self.pps.is_empty() {
            self.open_session()?;
        }
        if self.sample.is_empty() || self.session.is_none() {
            return Ok(None);
        }
        self.decode_sample()?;
        let (picture, status) = {
            let mut slot = self.slot.lock().unwrap_or_else(PoisonError::into_inner);
            (slot.picture.take(), std::mem::take(&mut slot.status))
        };
        check(status, "decode")?;
        match picture {
            Some(buffer) => convert(&buffer, self.aperture, pixels).map(Some),
            None => Ok(None),
        }
    }

    /// Starts a session for the current SPS and PPS, replacing any other.
    fn open_session(&mut self) -> Result<(), String> {
        self.session = None;
        self.format = None;
        let sets = [self.sps.as_ptr(), self.pps.as_ptr()];
        let sizes = [self.sps.len(), self.pps.len()];
        let mut format: CFTypeRef = ptr::null();
        // SAFETY: two parameter sets, each pointer valid for its size, and
        // `format` a valid place for the result.
        let status = unsafe {
            CMVideoFormatDescriptionCreateFromH264ParameterSets(
                ptr::null(),
                2,
                sets.as_ptr(),
                sizes.as_ptr(),
                NAL_LENGTH_SIZE,
                &raw mut format,
            )
        };
        check(status, "parameter sets")?;
        let format = Owned::new(format, "parameter sets")?;
        // SAFETY: a live format description; 1 asks for the origin at the top left.
        self.aperture = Some(unsafe { CMVideoFormatDescriptionGetCleanAperture(format.0, 1) });
        let attributes = bgra_attributes()?;
        let record = OutputCallbackRecord { callback: on_output, refcon: ptr::from_ref::<Mutex<Slot>>(&self.slot).cast_mut().cast() };
        let mut session: CFTypeRef = ptr::null();
        // SAFETY: a live format description and attributes dictionary, a
        // callback record VideoToolbox copies, and `session` a valid place
        // for the result. The record's refcon is the boxed slot, which
        // outlives the session (see `Session`'s drop).
        let status =
            unsafe { VTDecompressionSessionCreate(ptr::null(), format.0, ptr::null(), attributes.0, &raw const record, &raw mut session) };
        check(status, "session")?;
        self.session = Some(Session(Owned::new(session, "session")?));
        self.format = Some(format);
        Ok(())
    }

    /// Decodes `self.sample`; the output callback has run when this returns.
    fn decode_sample(&self) -> Result<(), String> {
        let (Some(session), Some(format)) = (self.session.as_ref(), self.format.as_ref()) else { return Ok(()) };
        let len = self.sample.len();
        let mut block: CFTypeRef = ptr::null();
        // SAFETY: asks Core Media to allocate `len` bytes now (no memory
        // block given, default allocators); `block` is a valid place for the result.
        let status = unsafe {
            CMBlockBufferCreateWithMemoryBlock(
                ptr::null(),
                ptr::null_mut(),
                len,
                ptr::null(),
                ptr::null(),
                0,
                len,
                BLOCK_BUFFER_ASSURE_MEMORY_NOW,
                &raw mut block,
            )
        };
        check(status, "block buffer")?;
        let block = Owned::new(block, "block buffer")?;
        // SAFETY: copies `len` bytes from the sample into the block, which holds exactly `len`.
        check(unsafe { CMBlockBufferReplaceDataBytes(self.sample.as_ptr().cast(), block.0, 0, len) }, "block buffer")?;
        let sizes = [len];
        let mut sample: CFTypeRef = ptr::null();
        // SAFETY: one sample of `len` bytes in `block`, in the session's
        // format, with no timing; `sample` is a valid place for the result.
        let status =
            unsafe { CMSampleBufferCreateReady(ptr::null(), block.0, format.0, 1, 0, ptr::null(), 1, sizes.as_ptr(), &raw mut sample) };
        check(status, "sample")?;
        let sample = Owned::new(sample, "sample")?;
        let mut info = 0u32;
        // SAFETY: a live session and sample. Flags 0 decode synchronously,
        // so the output callback has run when this returns; `info` is a
        // valid place for the flags.
        let status = unsafe { VTDecompressionSessionDecodeFrame(session.0.0, sample.0, 0, ptr::null_mut(), &raw mut info) };
        check(status, "decode")
    }
}

/// The output callback: keeps the newest picture, or the error.
extern "C" fn on_output(refcon: *mut c_void, _frame: *mut c_void, status: OSStatus, _info: u32, image: *mut c_void, _: CMTime, _: CMTime) {
    // SAFETY: `refcon` is the decoder's boxed slot, which outlives the
    // session that calls this (see `Session`'s drop).
    let slot = unsafe { &*refcon.cast_const().cast::<Mutex<Slot>>() };
    let mut slot = slot.lock().unwrap_or_else(PoisonError::into_inner);
    if status != 0 {
        slot.status = status;
    } else if !image.is_null() {
        // SAFETY: a live pixel buffer for the length of this call; the
        // reference taken here keeps it past the call.
        slot.picture = Some(Owned(unsafe { CFRetain(image.cast_const()) }));
    }
    // A null picture with no error is a frame the decoder dropped.
}

/// The session's output: BGRA pixel buffers.
fn bgra_attributes() -> Result<Owned, String> {
    let kind = i32::from_be_bytes(PIXEL_FORMAT_32BGRA.to_be_bytes());
    // SAFETY: `kind` is a valid 32-bit integer for the call to read.
    let number = Owned::new(unsafe { CFNumberCreate(ptr::null(), CF_NUMBER_SINT32, (&raw const kind).cast()) }, "attributes")?;
    // SAFETY: a constant Core Video sets when it loads.
    let key = unsafe { kCVPixelBufferPixelFormatTypeKey };
    let keys = [key];
    let values = [number.0];
    let key_callbacks = &raw const kCFTypeDictionaryKeyCallBacks;
    let value_callbacks = &raw const kCFTypeDictionaryValueCallBacks;
    // SAFETY: one key and one value, both live Core Foundation objects, with
    // Core Foundation's own callbacks for them (the dictionary retains both).
    let dictionary = unsafe { CFDictionaryCreate(ptr::null(), keys.as_ptr(), values.as_ptr(), 1, key_callbacks, value_callbacks) };
    Owned::new(dictionary, "attributes")
}

/// Converts a BGRA pixel buffer to 0RGB in `pixels`, cropped to the clean
/// aperture, and returns the picture's size.
fn convert(buffer: &Owned, aperture: Option<CGRect>, pixels: &mut Vec<u32>) -> Result<(usize, usize), String> {
    let pb = buffer.0;
    // SAFETY: a live pixel buffer.
    let kind = unsafe { CVPixelBufferGetPixelFormatType(pb) };
    if kind != PIXEL_FORMAT_32BGRA {
        return Err(format!("VideoToolbox picture: pixel format {kind:#x}, expected BGRA"));
    }
    // SAFETY: a live pixel buffer.
    let width = unsafe { CVPixelBufferGetWidth(pb) };
    // SAFETY: a live pixel buffer.
    let height = unsafe { CVPixelBufferGetHeight(pb) };
    // SAFETY: a live pixel buffer.
    let stride = unsafe { CVPixelBufferGetBytesPerRow(pb) };
    // SAFETY: a live pixel buffer; balanced by the unlock below.
    check(unsafe { CVPixelBufferLockBaseAddress(pb, PIXEL_BUFFER_LOCK_READ_ONLY) }, "picture")?;
    // SAFETY: the buffer is locked.
    let base = unsafe { CVPixelBufferGetBaseAddress(pb) };
    let result = if base.is_null() || stride < width * 4 {
        Err(format!("VideoToolbox picture: {width}x{height} in rows of {stride} bytes"))
    } else {
        // SAFETY: a locked BGRA buffer holds `height` rows of `stride` bytes
        // from `base`; the slice is dropped before the unlock below.
        let data = unsafe { std::slice::from_raw_parts(base.cast::<u8>(), stride * height) };
        let (x, y, w, h) = crop(aperture, width, height);
        pixels.clear();
        pixels.reserve(w * h);
        for row in data.chunks_exact(stride).skip(y).take(h) {
            pixels.extend(row[x * 4..(x + w) * 4].as_chunks::<4>().0.iter().map(|&[b, g, r, _]| u32::from_le_bytes([b, g, r, 0])));
        }
        Ok((w, h))
    };
    // SAFETY: balances the lock above.
    let _ = unsafe { CVPixelBufferUnlockBaseAddress(pb, PIXEL_BUFFER_LOCK_READ_ONLY) };
    result
}

/// The picture inside a `width` x `height` buffer (x, y, width, height):
/// the clean aperture where it fits, else the whole buffer.
fn crop(aperture: Option<CGRect>, width: usize, height: usize) -> (usize, usize, usize, usize) {
    let whole = (0, 0, width, height);
    let Some(a) = aperture else { return whole };
    let parts = [a.x, a.y, a.width, a.height];
    if parts.iter().any(|v| !v.is_finite() || *v < 0.0 || *v > 65_536.0) {
        return whole;
    }
    // Checked above: finite, not negative, and small enough for any usize.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let [x, y, w, h] = parts.map(|v| v.round() as usize);
    if w == 0 || h == 0 || x + w > width || y + h > height { whole } else { (x, y, w, h) }
}

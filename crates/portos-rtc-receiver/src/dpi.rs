//! Marks the worker per-monitor DPI-aware, once, before it opens a window.
//! Otherwise Windows draws the video window at 96 DPI and stretches it to
//! the display's scale, which blurs the picture.

use std::sync::Once;

use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};

pub fn make_dpi_aware() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // SAFETY: plain call with a predefined context value. It fails when
        // the awareness was already set, which leaves things as they are.
        let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    });
}

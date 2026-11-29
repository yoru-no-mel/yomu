use crate::input::WheelPhase;
use std::{
    ffi::{CStr, c_char},
    os::unix::ffi::OsStrExt,
    path::PathBuf,
    sync::{Mutex, OnceLock},
};

static PATH: Mutex<Option<PathBuf>> = Mutex::new(None);
static CONTEXT: OnceLock<egui::Context> = OnceLock::new();
static SCROLL_PHASES: Mutex<Vec<WheelPhase>> = Mutex::new(Vec::new());

unsafe extern "C" {
    fn yomu_register_open_handler();
    fn yomu_monitor_scroll();
}

pub fn register() {
    // The AppKit helper registers a process-lifetime Apple Event handler.
    unsafe {
        yomu_register_open_handler();
    }
}

pub fn attach(ctx: &egui::Context) {
    if CONTEXT.set(ctx.clone()).is_ok() {
        // egui forwards the deltas but omits the native scroll phases.
        unsafe { yomu_monitor_scroll() };
    }
}

pub fn take_scroll_phases() -> Vec<WheelPhase> {
    std::mem::take(
        &mut *SCROLL_PHASES
            .lock()
            .unwrap_or_else(|error| error.into_inner()),
    )
}

#[unsafe(no_mangle)]
extern "C" fn yomu_scroll_phase(unphased: bool, began: bool) {
    let phase = if unphased {
        WheelPhase::Unphased
    } else if began {
        WheelPhase::Began
    } else {
        WheelPhase::Unknown
    };
    SCROLL_PHASES
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .push(phase);
}

pub fn take_latest() -> Option<PathBuf> {
    PATH.lock()
        .unwrap_or_else(|error| error.into_inner())
        .take()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn yomu_open_document(path: *const c_char) {
    if path.is_null() {
        return;
    }
    // AppKit keeps the NUL-terminated filesystem path valid for this call.
    let path = unsafe { CStr::from_ptr(path) }.to_bytes();
    *PATH.lock().unwrap_or_else(|error| error.into_inner()) =
        Some(std::ffi::OsStr::from_bytes(path).into());
    if let Some(ctx) = CONTEXT.get() {
        ctx.request_repaint();
    }
}

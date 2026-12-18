//! A picture of part of a window, as it is on screen, for saving the graph.

use std::ffi::c_void;

use gpui::{Bounds, Pixels, Window};

#[repr(C)]
#[derive(Clone, Copy)]
struct CGRect {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGWindowListCreateImage(
        rect: CGRect,
        list_option: u32,
        window_id: u32,
        image_option: u32,
    ) -> *mut c_void;
    fn CGImageCreateWithImageInRect(image: *mut c_void, rect: CGRect) -> *mut c_void;
    fn CGImageGetWidth(image: *mut c_void) -> usize;
    fn CGImageGetHeight(image: *mut c_void) -> usize;
    fn CGImageRelease(image: *mut c_void);
}

/// Only the window named, whatever is above or below it.
const INCLUDING_WINDOW: u32 = 1 << 3;
/// Without the window's shadow, at the screen's full resolution.
const IGNORE_FRAMING_BEST_RESOLUTION: u32 = (1 << 0) | (1 << 3);
/// `NSBitmapImageFileTypePNG`.
const PNG: usize = 4;

/// The part of the window in `bounds`, in window coordinates, as PNG bytes
/// at the screen's resolution. Our own window needs no screen recording
/// permission.
// objc's macros check a `cargo-clippy` feature this crate does not declare.
#[allow(unexpected_cfgs)]
pub fn png(window: &Window, bounds: Bounds<Pixels>) -> Result<Vec<u8>, String> {
    use objc::{class, msg_send, runtime::Object, sel, sel_impl};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let failed = || "Cannot take a picture of the window".to_string();
    let handle = HasWindowHandle::window_handle(window).map_err(|_| failed())?;
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return Err(failed());
    };
    let view = handle.ns_view.as_ptr() as *mut Object;
    let viewport = window.viewport_size();
    // SAFETY: on the main thread, with the window's live content view; every
    // image made here is released, and the bitmap is released after its
    // bytes are copied out.
    unsafe {
        let ns_window: *mut Object = msg_send![view, window];
        if ns_window.is_null() {
            return Err(failed());
        }
        let number: isize = msg_send![ns_window, windowNumber];
        let null = CGRect {
            x: f64::INFINITY,
            y: f64::INFINITY,
            width: 0.,
            height: 0.,
        };
        let whole = CGWindowListCreateImage(
            null,
            INCLUDING_WINDOW,
            number as u32,
            IGNORE_FRAMING_BEST_RESOLUTION,
        );
        if whole.is_null() {
            return Err(failed());
        }
        let (width, height) = (
            CGImageGetWidth(whole) as f64,
            CGImageGetHeight(whole) as f64,
        );
        let scale = width / f64::from(f32::from(viewport.width)).max(1.);
        // The content may sit below a title bar the picture includes.
        let top = height - f64::from(f32::from(viewport.height)) * scale;
        let rect = CGRect {
            x: (f64::from(f32::from(bounds.origin.x)) * scale).round(),
            y: (top + f64::from(f32::from(bounds.origin.y)) * scale).round(),
            width: (f64::from(f32::from(bounds.size.width)) * scale).round(),
            height: (f64::from(f32::from(bounds.size.height)) * scale).round(),
        };
        let part = CGImageCreateWithImageInRect(whole, rect);
        CGImageRelease(whole);
        if part.is_null() {
            return Err(failed());
        }
        let rep: *mut Object = msg_send![class!(NSBitmapImageRep), alloc];
        let rep: *mut Object = msg_send![rep, initWithCGImage: part];
        CGImageRelease(part);
        if rep.is_null() {
            return Err(failed());
        }
        let properties: *mut Object = msg_send![class!(NSDictionary), dictionary];
        let data: *mut Object = msg_send![rep, representationUsingType: PNG properties: properties];
        let bytes = if data.is_null() {
            None
        } else {
            let length: usize = msg_send![data, length];
            let start: *const u8 = msg_send![data, bytes];
            Some(std::slice::from_raw_parts(start, length).to_vec())
        };
        let () = msg_send![rep, release];
        bytes.ok_or_else(failed)
    }
}

/// Where a saved picture goes first: the Desktop, else the home folder.
pub fn default_dir() -> std::path::PathBuf {
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    let desktop = home.as_ref().map(|home| home.join("Desktop"));
    match desktop {
        Some(desktop) if desktop.is_dir() => desktop,
        _ => home.unwrap_or_else(|| "/".into()),
    }
}

/// A file name for the picture of a repository's graph.
pub fn file_name(repo: Option<&str>) -> String {
    let name = repo
        .and_then(|repo| std::path::Path::new(repo).file_name())
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty());
    match name {
        Some(name) => format!("{name} graph.png"),
        None => "graph.png".to_string(),
    }
}

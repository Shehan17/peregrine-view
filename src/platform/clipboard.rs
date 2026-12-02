//! Putting a picture on the clipboard, which arboard can't do without the
//! `image` crate.
//!
//! Windows gets two formats: "PNG", which keeps transparency and is what
//! browsers, chat apps and Office read first, and a plain bitmap over white
//! for apps like Paint that read only that. macOS gets PNG on the general
//! pasteboard. Linux pipes the PNG to `wl-copy` or `xclip`.

use std::fmt;

use resvg::tiny_skia::Pixmap;

/// Why a picture wasn't put on the clipboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyError {
    /// Neither `wl-copy` nor `xclip` is installed (Linux only).
    #[cfg_attr(any(windows, target_os = "macos"), allow(dead_code))]
    NoTool,
    Failed,
}

impl fmt::Display for CopyError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(match self {
            CopyError::NoTool => "Copying a picture needs wl-copy or xclip.",
            CopyError::Failed => "The picture couldn't be copied.",
        })
    }
}

/// Puts `image`, already encoded as `png`, on the clipboard. `window` is the
/// window that owns the clipboard data (Windows only).
#[cfg(windows)]
pub fn copy_image(png: Vec<u8>, image: &Pixmap, window: isize) -> Result<(), CopyError> {
    use win::*;

    let bitmap = bitmap_over_white(image).ok_or(CopyError::Failed)?;
    let png_format: Vec<u16> = "PNG".encode_utf16().chain([0]).collect();
    // SAFETY: the clipboard is opened before and closed after the calls that
    // need it. Each memory block is filled while locked and handed to the
    // clipboard, which then owns it; a block it didn't take is freed here.
    unsafe {
        // Another app may have it open for a moment.
        let mut opened = false;
        for _ in 0..10 {
            if OpenClipboard(window) != 0 {
                opened = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        if !opened {
            eprintln!("could not open the clipboard");
            return Err(CopyError::Failed);
        }
        EmptyClipboard();
        let png_id = RegisterClipboardFormatW(png_format.as_ptr());
        let png_set = png_id != 0 && set_data(png_id, &png);
        let bitmap_set = set_data(CF_DIB, &bitmap);
        CloseClipboard();
        if png_set || bitmap_set { Ok(()) } else { Err(CopyError::Failed) }
    }
}

/// Hands a copy of `bytes` to the open clipboard as `format`.
///
/// SAFETY: the clipboard must be open and owned by this thread.
#[cfg(windows)]
unsafe fn set_data(format: u32, bytes: &[u8]) -> bool {
    use win::*;

    unsafe {
        let memory = GlobalAlloc(GMEM_MOVEABLE, bytes.len());
        if memory == 0 {
            eprintln!("could not get {} bytes for the clipboard", bytes.len());
            return false;
        }
        let target = GlobalLock(memory).cast::<u8>();
        if target.is_null() {
            GlobalFree(memory);
            return false;
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), target, bytes.len());
        GlobalUnlock(memory);
        if SetClipboardData(format, memory) == 0 {
            eprintln!("SetClipboardData failed for format {format}");
            GlobalFree(memory);
            return false;
        }
        true
    }
}

/// A 32-bit bottom-up DIB of `image` drawn over white: a BITMAPINFOHEADER,
/// then the rows as BGRx. White, since apps that read only this format
/// ignore transparency and would show black.
#[cfg_attr(not(windows), allow(dead_code))]
fn bitmap_over_white(image: &Pixmap) -> Option<Vec<u8>> {
    let (width, height) = (image.width() as usize, image.height() as usize);
    let len = width.checked_mul(height)?.checked_mul(4)?.checked_add(40)?;
    let mut out = Vec::new();
    out.try_reserve_exact(len).ok()?;
    let header: [&[u8]; 11] = [
        &40u32.to_le_bytes(),
        &(width as i32).to_le_bytes(),
        // Positive: rows go from the bottom up, which every reader handles.
        &(height as i32).to_le_bytes(),
        &1u16.to_le_bytes(),
        &32u16.to_le_bytes(),
        // BI_RGB
        &0u32.to_le_bytes(),
        &((width * height * 4) as u32).to_le_bytes(),
        &0i32.to_le_bytes(),
        &0i32.to_le_bytes(),
        &0u32.to_le_bytes(),
        &0u32.to_le_bytes(),
    ];
    for part in header {
        out.extend_from_slice(part);
    }
    // Premultiplied RGBA over white is the color plus white times what's left.
    let data = image.data();
    for row in (0..height).rev() {
        for pixel in data[row * width * 4..(row + 1) * width * 4].as_chunks::<4>().0 {
            let white = 255 - pixel[3];
            let over = |c: u8| c.saturating_add(white);
            out.extend_from_slice(&[over(pixel[2]), over(pixel[1]), over(pixel[0]), 0]);
        }
    }
    Some(out)
}

#[cfg(target_os = "macos")]
pub fn copy_image(png: Vec<u8>, _image: &Pixmap, _window: isize) -> Result<(), CopyError> {
    use objc2_app_kit::{NSPasteboard, NSPasteboardTypePNG};
    use objc2_foundation::NSData;

    let pasteboard = NSPasteboard::generalPasteboard();
    pasteboard.clearContents();
    let data = NSData::with_bytes(&png);
    // SAFETY: NSPasteboardTypePNG is a constant AppKit defines.
    let set = unsafe { pasteboard.setData_forType(Some(&data), NSPasteboardTypePNG) };
    if set {
        Ok(())
    } else {
        eprintln!("NSPasteboard setData failed");
        Err(CopyError::Failed)
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn copy_image(png: Vec<u8>, _image: &Pixmap, _window: isize) -> Result<(), CopyError> {
    use std::io::{ErrorKind, Write};
    use std::process::{Command, Stdio};

    let wl_copy: (&str, &[&str]) = ("wl-copy", &["--type", "image/png"]);
    let xclip: (&str, &[&str]) = ("xclip", &["-selection", "clipboard", "-t", "image/png", "-i"]);
    let tools = if std::env::var_os("WAYLAND_DISPLAY").is_some() { [wl_copy, xclip] } else { [xclip, wl_copy] };
    for (program, args) in tools {
        let spawned = Command::new(program).args(args).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
        let mut child = match spawned {
            Ok(child) => child,
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => {
                eprintln!("could not run {program}: {e}");
                return Err(CopyError::Failed);
            }
        };
        let Some(mut stdin) = child.stdin.take() else { return Err(CopyError::Failed) };
        // The tool reads the whole picture before it serves the clipboard; feed it off this thread.
        let fed = std::thread::Builder::new().name("clipboard".into()).spawn(move || {
            if let Err(e) = stdin.write_all(&png) {
                eprintln!("could not send the picture to {program}: {e}");
            }
            drop(stdin);
            let _ = child.wait();
        });
        return fed.map(|_| ()).map_err(|e| {
            eprintln!("could not start clipboard thread: {e}");
            CopyError::Failed
        });
    }
    Err(CopyError::NoTool)
}

// The Windows declarations used above, from winuser.h and winbase.h.
#[cfg(windows)]
mod win {
    use std::ffi::c_void;

    pub const CF_DIB: u32 = 8;
    pub const GMEM_MOVEABLE: u32 = 0x2;

    #[link(name = "user32")]
    unsafe extern "system" {
        pub fn OpenClipboard(owner: isize) -> i32;
        pub fn EmptyClipboard() -> i32;
        pub fn CloseClipboard() -> i32;
        pub fn SetClipboardData(format: u32, memory: isize) -> isize;
        pub fn RegisterClipboardFormatW(name: *const u16) -> u32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        pub fn GlobalAlloc(flags: u32, bytes: usize) -> isize;
        pub fn GlobalLock(memory: isize) -> *mut c_void;
        pub fn GlobalUnlock(memory: isize) -> i32;
        pub fn GlobalFree(memory: isize) -> isize;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use resvg::tiny_skia::Color;

    #[test]
    fn bitmap_is_bottom_up_bgr_over_white() {
        let mut image = Pixmap::new(2, 2).unwrap();
        // Top row: opaque red, then nothing. Bottom row: half see-through blue, then opaque green.
        let pixels = image.pixels_mut();
        pixels[0] = Color::from_rgba8(255, 0, 0, 255).premultiply().to_color_u8();
        pixels[2] = Color::from_rgba8(0, 0, 255, 128).premultiply().to_color_u8();
        pixels[3] = Color::from_rgba8(0, 255, 0, 255).premultiply().to_color_u8();
        let dib = bitmap_over_white(&image).unwrap();
        assert_eq!(dib.len(), 40 + 16);
        assert_eq!(&dib[..4], &40u32.to_le_bytes());
        assert_eq!(&dib[8..12], &2i32.to_le_bytes());
        let body = &dib[40..];
        // The bottom row comes first: blue over white is light blue, then green.
        assert_eq!(&body[..8], &[255, 127, 127, 0, 0, 255, 0, 0]);
        // Then the top row: red, then plain white.
        assert_eq!(&body[8..], &[0, 0, 255, 0, 255, 255, 255, 0]);
    }
}

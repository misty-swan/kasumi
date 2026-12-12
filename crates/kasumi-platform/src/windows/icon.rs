//! Windows application icon extractor.
//!
//! Extracts PNG-encoded icons from:
//! - Microsoft Store / packaged apps (`entry.aumid`) via `SHCreateItemFromParsingName`
//!   (`shell:AppsFolder\<aumid>`) and `IShellItemImageFactory::GetImage`
//! - Win32 executables / files (`entry.exec_path`) via `SHGetFileInfoW`
//!   (`SHGFI_ICON | SHGFI_LARGEICON`) and `GetIconInfo`

use std::ffi::{c_void, OsStr};
use std::io::Cursor;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use image::imageops::FilterType;
use image::{ImageFormat, RgbaImage};
use kasumi_core::AppEntry;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{RPC_E_CHANGED_MODE, SIZE, S_FALSE, S_OK};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits, GetObjectW, BITMAP, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ,
};
use windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES;
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::UI::Shell::{
    IShellItemImageFactory, SHCreateItemFromParsingName, SHGetFileInfoW, SHFILEINFOW, SHGFI_ICON,
    SHGFI_LARGEICON, SIIGBF_BIGGERSIZEOK, SIIGBF_ICONONLY, SIIGBF_RESIZETOFIT,
};
use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, HICON, ICONINFO};

use crate::error::PlatformError;
use crate::traits::IconExtractor;

/// RAII guard that initializes COM in STA mode and uninitializes it on drop.
struct ComGuard {
    should_uninit: bool,
}

impl ComGuard {
    fn init_sta() -> Result<Self, PlatformError> {
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        if hr == S_OK || hr == S_FALSE {
            Ok(Self {
                should_uninit: true,
            })
        } else if hr == RPC_E_CHANGED_MODE {
            Ok(Self {
                should_uninit: false,
            })
        } else {
            Err(PlatformError::Os(format!(
                "CoInitializeEx failed: {hr:?}"
            )))
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            unsafe { CoUninitialize() };
        }
    }
}

/// RAII guard for an `HBITMAP` freed via `DeleteObject`.
struct HBitmapGuard(HBITMAP);

impl HBitmapGuard {
    fn new(handle: HBITMAP) -> Option<Self> {
        if handle.is_invalid() {
            None
        } else {
            Some(Self(handle))
        }
    }

    fn handle(&self) -> HBITMAP {
        self.0
    }
}

impl Drop for HBitmapGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            let _ = unsafe { DeleteObject(HGDIOBJ(self.0.0)) };
        }
    }
}

/// RAII guard for an `HICON` freed via `DestroyIcon`.
struct HIconGuard(HICON);

impl HIconGuard {
    fn new(handle: HICON) -> Option<Self> {
        if handle.is_invalid() {
            None
        } else {
            Some(Self(handle))
        }
    }

    fn handle(&self) -> HICON {
        self.0
    }
}

impl Drop for HIconGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            let _ = unsafe { DestroyIcon(self.0) };
        }
    }
}

/// RAII guard for a memory `HDC` freed via `DeleteDC`.
struct MemoryDcGuard(HDC);

impl MemoryDcGuard {
    fn create() -> Result<Self, PlatformError> {
        let dc = unsafe { CreateCompatibleDC(HDC::default()) };
        if dc.is_invalid() {
            return Err(PlatformError::Os("CreateCompatibleDC failed".to_string()));
        }
        Ok(Self(dc))
    }

    fn as_hdc(&self) -> HDC {
        self.0
    }
}

impl Drop for MemoryDcGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            let _ = unsafe { DeleteDC(self.0) };
        }
    }
}

/// Windows implementation of [`IconExtractor`].
#[derive(Debug, Default)]
pub struct WindowsIconExtractor;

impl WindowsIconExtractor {
    pub fn new() -> Self {
        Self
    }
}

impl IconExtractor for WindowsIconExtractor {
    fn extract_png(&self, entry: &AppEntry, size: u32) -> Result<Option<Vec<u8>>, PlatformError> {
        let mut settings_fallback_entry: Option<kasumi_core::AppEntry> = None;
        if let Some(p) = entry.exec_path.as_ref() {
            if p.to_string_lossy().starts_with("ms-settings:") {
                let sys_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
                let settings_exe = std::path::PathBuf::from(sys_root)
                    .join("ImmersiveControlPanel")
                    .join("SystemSettings.exe");
                if settings_exe.is_file() {
                    let mut cloned = entry.clone();
                    cloned.exec_path = Some(settings_exe);
                    settings_fallback_entry = Some(cloned);
                }
            }
        }
        let entry = settings_fallback_entry.as_ref().unwrap_or(entry);
        if size == 0 {
            return Ok(None);
        }

        let _com = ComGuard::init_sta()?;

        if let Some(shortcut_path) = entry.shortcut_path.as_deref().filter(|p| p.is_file()) {
            if let Ok(Some(png)) = extract_shell_item_icon_png(shortcut_path.as_os_str(), size) {
                return Ok(Some(png));
            }
        }

        if let Some(aumid) = entry
            .aumid
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let parsing_name = format!("shell:AppsFolder\\{aumid}");
            if let Ok(Some(png)) = extract_shell_item_icon_png(OsStr::new(&parsing_name), size) {
                return Ok(Some(png));
            }
        }

        if let Some(exec_path) = entry.exec_path.as_deref().filter(|p| p.is_file()) {
            if let Ok(Some(png)) = extract_shell_item_icon_png(exec_path.as_os_str(), size) {
                return Ok(Some(png));
            }
        }

        if let Some(shortcut_path) = entry.shortcut_path.as_deref().filter(|p| p.is_file()) {
            if let Ok(Some(png)) = extract_win32_icon_png(shortcut_path, size) {
                return Ok(Some(png));
            }
        }
        if let Some(exec_path) = entry.exec_path.as_deref().filter(|p| p.is_file()) {
            return extract_win32_icon_png(exec_path, size);
        }

        Ok(None)
    }
}

fn extract_shell_item_icon_png(
    parsing_name: &OsStr,
    size: u32,
) -> Result<Option<Vec<u8>>, PlatformError> {
    let wide = to_wide_null(parsing_name);

    let factory: IShellItemImageFactory =
        unsafe { SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None) }.map_err(|e| {
            PlatformError::Os(format!(
                "SHCreateItemFromParsingName({}) failed: {e}",
                parsing_name.to_string_lossy()
            ))
        })?;

    let desired = SIZE {
        cx: size as i32,
        cy: size as i32,
    };
    let hbitmap = unsafe { factory.GetImage(desired, SIIGBF_RESIZETOFIT | SIIGBF_BIGGERSIZEOK | SIIGBF_ICONONLY) }
        .map_err(|e| PlatformError::Os(format!("IShellItemImageFactory::GetImage failed: {e}")))?;

    let Some(bitmap_guard) = HBitmapGuard::new(hbitmap) else {
        return Ok(None);
    };

    let dc = MemoryDcGuard::create()?;
    let Some((width, height, mut rgba)) = hbitmap_to_rgba(dc.as_hdc(), bitmap_guard.handle())?
    else {
        return Ok(None);
    };

    // Guard against 24bpp / non-alpha bitmaps whose alpha byte is zeroed by GetDIBits.
    fill_opaque_alpha_if_missing(&mut rgba);

    encode_rgba_to_png(width, height, rgba, size).map(Some)
}

/// Extracts an icon for a Win32 executable/file via `SHGetFileInfoW` and `GetIconInfo`.
fn extract_win32_icon_png(path: &Path, size: u32) -> Result<Option<Vec<u8>>, PlatformError> {
    let wide = to_wide_null(path.as_os_str());
    let mut shfi = SHFILEINFOW::default();

    let res = unsafe {
        SHGetFileInfoW(
            PCWSTR(wide.as_ptr()),
            FILE_FLAGS_AND_ATTRIBUTES(0),
            Some(&mut shfi),
            std::mem::size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_LARGEICON,
        )
    };
    // Wrap immediately so any non-null HICON is always destroyed even on early return.
    let icon_guard = HIconGuard::new(shfi.hIcon);
    if res == 0 {
        return Ok(None);
    }
    let Some(icon_guard) = icon_guard else {
        return Ok(None);
    };

    let mut icon_info = ICONINFO::default();
    unsafe { GetIconInfo(icon_guard.handle(), &mut icon_info) }
        .map_err(|e| PlatformError::Os(format!("GetIconInfo failed: {e}")))?;

    // Immediately wrap both bitmaps in RAII guards so they are always freed via DeleteObject.
    let color_guard = HBitmapGuard::new(icon_info.hbmColor);
    let mask_guard = HBitmapGuard::new(icon_info.hbmMask);

    let dc = MemoryDcGuard::create()?;

    let (width, height, mut rgba) = match color_guard {
        Some(ref color_bm) => {
            let Some((w, h, pixels)) = hbitmap_to_rgba(dc.as_hdc(), color_bm.handle())? else {
                return Ok(None);
            };
            (w, h, pixels)
        }
        None => {
            // Monochrome icons store stacked AND (top half) and XOR (bottom half) masks in `hbmMask`.
            let Some(ref mask_bm) = mask_guard else {
                return Ok(None);
            };
            let Some((mw, mh, mask_rgba)) = hbitmap_to_rgba(dc.as_hdc(), mask_bm.handle())? else {
                return Ok(None);
            };
            let Some((w, h, pixels)) = decode_monochrome_mask_icon(mw, mh, &mask_rgba) else {
                return Ok(None);
            };
            return encode_rgba_to_png(w, h, pixels, size).map(Some);
        }
    };

    // Legacy 24bpp / non-alpha Win32 icons return all-zero alpha bytes from `GetDIBits`.
    // First try reconstructing transparency from `hbmMask` (black = opaque, white = transparent);
    // if the mask is unavailable, mismatched, fails to read, or still leaves every pixel transparent
    // while RGB data exists, fall back to opaque alpha (255).
    if all_alpha_zero(&rgba) {
        if let Some(ref mask_bm) = mask_guard {
            if let Ok(Some((mw, mh, mask_rgba))) = hbitmap_to_rgba(dc.as_hdc(), mask_bm.handle()) {
                if mw == width && mh == height {
                    apply_mask_alpha(&mut rgba, &mask_rgba);
                }
            }
        }
        fill_opaque_alpha_if_missing(&mut rgba);
    }

    encode_rgba_to_png(width, height, rgba, size).map(Some)
}

/// Returns `true` when every pixel in an RGBA8 buffer has alpha == 0.
fn all_alpha_zero(rgba: &[u8]) -> bool {
    !rgba.is_empty() && rgba.chunks_exact(4).all(|px| px[3] == 0)
}

/// Returns `true` when at least one pixel in an RGBA8 buffer has a non-zero RGB channel.
fn has_nonzero_rgb(rgba: &[u8]) -> bool {
    rgba.chunks_exact(4)
        .any(|px| px[0] != 0 || px[1] != 0 || px[2] != 0)
}

/// Applies a monochrome icon mask (`hbmMask`, converted to RGBA8) to the alpha channel of `rgba`.
/// Black mask pixels (`R == G == B == 0`) become opaque (`255`); all others become transparent (`0`).
fn apply_mask_alpha(rgba: &mut [u8], mask_rgba: &[u8]) {
    for (px, mask_px) in rgba.chunks_exact_mut(4).zip(mask_rgba.chunks_exact(4)) {
        px[3] = if mask_px[0] == 0 && mask_px[1] == 0 && mask_px[2] == 0 {
            255
        } else {
            0
        };
    }
}

/// If all pixels have alpha == 0 while non-zero RGB content is present, sets alpha to 255
/// so legacy 24bpp / non-alpha icons are not rendered completely invisible.
fn fill_opaque_alpha_if_missing(rgba: &mut [u8]) {
    if all_alpha_zero(rgba) && has_nonzero_rgb(rgba) {
        for px in rgba.chunks_exact_mut(4) {
            px[3] = 255;
        }
    }
}

/// Decodes a monochrome icon whose `hbmColor` is null and `hbmMask` holds stacked AND + XOR bitmaps.
fn decode_monochrome_mask_icon(
    mask_width: u32,
    mask_height: u32,
    mask_rgba: &[u8],
) -> Option<(u32, u32, Vec<u8>)> {
    if mask_width == 0 || mask_height < 2 || mask_height % 2 != 0 {
        return None;
    }
    let icon_height = mask_height / 2;
    let half_bytes = (mask_width as usize)
        .checked_mul(icon_height as usize)?
        .checked_mul(4)?;
    if mask_rgba.len() < half_bytes.checked_mul(2)? {
        return None;
    }

    let and_plane = &mask_rgba[..half_bytes];
    let xor_plane = &mask_rgba[half_bytes..half_bytes * 2];
    let mut out = vec![0u8; half_bytes];

    for ((dst, and_px), xor_px) in out
        .chunks_exact_mut(4)
        .zip(and_plane.chunks_exact(4))
        .zip(xor_plane.chunks_exact(4))
    {
        let opaque = and_px[0] == 0 && and_px[1] == 0 && and_px[2] == 0;
        if opaque {
            dst[0] = xor_px[0];
            dst[1] = xor_px[1];
            dst[2] = xor_px[2];
            dst[3] = 255;
        } else {
            dst[0] = 0;
            dst[1] = 0;
            dst[2] = 0;
            dst[3] = 0;
        }
    }

    Some((mask_width, icon_height, out))
}

/// Reads an `HBITMAP` into a top-down RGBA8 pixel buffer via `GetDIBits`.
fn hbitmap_to_rgba(hdc: HDC, hbitmap: HBITMAP) -> Result<Option<(u32, u32, Vec<u8>)>, PlatformError> {
    let mut bmp = BITMAP::default();
    let obj_bytes = unsafe {
        GetObjectW(
            HGDIOBJ(hbitmap.0),
            std::mem::size_of::<BITMAP>() as i32,
            Some(&mut bmp as *mut BITMAP as *mut c_void),
        )
    };
    if obj_bytes == 0 || bmp.bmWidth <= 0 || bmp.bmHeight == 0 {
        return Ok(None);
    }

    let width = bmp.bmWidth as u32;
    let height = bmp.bmHeight.unsigned_abs();

    let mut bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width as i32,
            // Negative height requests a top-down DIB so row 0 is the top scanline.
            biHeight: -(height as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        },
        bmiColors: [Default::default()],
    };

    let byte_len = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| PlatformError::Os("icon bitmap dimensions overflow".to_string()))?;
    let mut pixels = vec![0u8; byte_len];

    let scanlines = unsafe {
        GetDIBits(
            hdc,
            hbitmap,
            0,
            height,
            Some(pixels.as_mut_ptr() as *mut c_void),
            &mut bmi,
            DIB_RGB_COLORS,
        )
    };
    if scanlines == 0 {
        return Err(PlatformError::Os("GetDIBits returned 0 scanlines".to_string()));
    }

    // Convert BGRA (Windows DIB) to RGBA.
    for px in pixels.chunks_exact_mut(4) {
        px.swap(0, 2);
    }

    Ok(Some((width, height, pixels)))
}

/// Resizes an RGBA8 buffer to `target_size x target_size` and encodes it as PNG.
fn encode_rgba_to_png(
    width: u32,
    height: u32,
    rgba: Vec<u8>,
    target_size: u32,
) -> Result<Vec<u8>, PlatformError> {
    let img = RgbaImage::from_raw(width, height, rgba)
        .ok_or_else(|| PlatformError::Os("invalid RGBA buffer length for icon".to_string()))?;

    let final_img = if width == target_size && height == target_size {
        img
    } else {
        image::imageops::resize(&img, target_size, target_size, FilterType::Triangle)
    };

    let mut png_bytes = Vec::new();
    let mut cursor = Cursor::new(&mut png_bytes);
    final_img
        .write_to(&mut cursor, ImageFormat::Png)
        .map_err(|e| PlatformError::Os(format!("failed to encode PNG icon: {e}")))?;

    Ok(png_bytes)
}

fn to_wide_null(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

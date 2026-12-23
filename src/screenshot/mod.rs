use crate::capture::{find_display, DisplayCapture};
use crate::error::{FrameVaultError, Result};
use crate::storage::{ensure_disk_space, generate_capture_filename};
use std::fs::File;
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CPU_ACCESS_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};

/// Captures a single native-resolution PNG screenshot of the selected display.
pub fn capture_screenshot(display_name: &str, output_dir: &Path) -> Result<PathBuf> {
    std::fs::create_dir_all(output_dir)?;
    ensure_disk_space(output_dir, 20)?;

    let display = find_display(display_name)?;
    let mut cap = DisplayCapture::open(display)?;

    let mut frame_tex = None;
    for _ in 0..15 {
        if let Some(tex) = cap.acquire_frame(100)? {
            frame_tex = Some(tex);
            break;
        }
    }
    let tex = frame_tex.ok_or_else(|| {
        FrameVaultError::ScreenshotFailed("Timed out waiting for display frame.".into())
    })?;

    let w = cap.width();
    let h = cap.height();
    let staging_desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_STAGING,
        BindFlags: 0,
        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
        MiscFlags: 0,
    };

    let mut rgba = vec![0u8; (w as usize) * (h as usize) * 4];
    unsafe {
        let mut staging = None;
        cap.device()
            .CreateTexture2D(&staging_desc, None, Some(&mut staging))?;
        let staging = staging.ok_or_else(|| {
            FrameVaultError::ScreenshotFailed("Failed to allocate staging texture.".into())
        })?;

        cap.context().CopyResource(&staging, &tex);

        let mut map = D3D11_MAPPED_SUBRESOURCE::default();
        cap.context()
            .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut map))
            .map_err(|e| FrameVaultError::ScreenshotFailed(format!("Map failed: {e}")))?;

        let src_ptr = map.pData as *const u8;
        let src_pitch = map.RowPitch as usize;
        let row_len = (w as usize) * 4;
        for y in 0..(h as usize) {
            let src_row = std::slice::from_raw_parts(src_ptr.add(y * src_pitch), row_len);
            let dst_row = &mut rgba[y * row_len..(y + 1) * row_len];
            for (dst, src) in dst_row.chunks_exact_mut(4).zip(src_row.chunks_exact(4)) {
                // BGRA -> RGBA (force opaque alpha for desktop captures)
                dst[0] = src[2];
                dst[1] = src[1];
                dst[2] = src[0];
                dst[3] = 255;
            }
        }
        cap.context().Unmap(&staging, 0);
    }
    cap.release_frame();

    let filename = generate_capture_filename("FrameVault_Shot", "png");
    let out_path = output_dir.join(filename);
    write_png(&out_path, w, h, &rgba)?;
    let _ = crate::storage::recent::record_owned_capture(&out_path);
    Ok(out_path)
}

fn write_png(path: &Path, width: u32, height: u32, rgba: &[u8]) -> Result<()> {
    let file = File::create(path)?;
    let writer = BufWriter::new(file);
    let mut encoder = png::Encoder::new(writer, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::Fast);
    let mut png_writer = encoder
        .write_header()
        .map_err(|e| FrameVaultError::ScreenshotFailed(format!("PNG header error: {e}")))?;
    png_writer
        .write_image_data(rgba)
        .map_err(|e| FrameVaultError::ScreenshotFailed(format!("PNG write error: {e}")))?;
    Ok(())
}

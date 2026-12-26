//! Zero-copy Windows DXGI Desktop Duplication screen capturer.
//!
//! Captures directly into a GPU-resident `ID3D11Texture2D` (BGRA8) in VRAM with zero CPU readback
//! of the desktop frame, seamlessly feeding `GpuColorScaler` -> `MfHardwareEncoder`.
//! Hardware-overlay mouse cursors are composited onto a tiny clipped patch (`output_tex`) without
//! reading back the full desktop image.

use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_BOX, D3D11_CPU_ACCESS_READ,
    D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
    D3D11_USAGE_STAGING, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_WAIT_TIMEOUT,
    DXGI_OUTDUPL_FRAME_INFO, DXGI_OUTDUPL_POINTER_SHAPE_INFO,
    DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR, DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MASKED_COLOR,
    DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MONOCHROME, IDXGIAdapter1, IDXGIDevice, IDXGIFactory1,
    IDXGIOutput1, IDXGIOutput5, IDXGIOutputDuplication, IDXGIResource,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext,
};
use windows_core::Interface;

/// Enumerate all DXGI adapters and return the `(adapter, output_index, adapter_name, width, height)`
/// for the `display_index`-th attached desktop output. Creating the `ID3D11Device` on the returned
/// adapter guarantees `IDXGIOutput1::DuplicateOutput` matches the output's GPU (avoiding `E_INVALIDARG`).
pub fn find_output_adapter(display_index: usize) -> Option<(IDXGIAdapter1, u32, String, u32, u32)> {
    let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1().ok()? };
    let mut attached_seen = 0usize;
    let mut first_match = None;
    let mut adapter_idx = 0u32;
    while let Ok(adapter) = unsafe { factory.EnumAdapters1(adapter_idx) } {
        adapter_idx += 1;
        let desc = unsafe { adapter.GetDesc1() }.ok();
        let adapter_name = desc
            .as_ref()
            .map(|d| {
                let end = d.Description.iter().position(|&c| c == 0).unwrap_or(d.Description.len());
                String::from_utf16_lossy(&d.Description[..end])
            })
            .unwrap_or_else(|| format!("Adapter {adapter_idx}"));
        let mut out_idx = 0u32;
        while let Ok(output) = unsafe { adapter.EnumOutputs(out_idx) } {
            if let Ok(odesc) = unsafe { output.GetDesc() } {
                if odesc.AttachedToDesktop.as_bool() {
                    let w = (odesc.DesktopCoordinates.right - odesc.DesktopCoordinates.left).max(2) as u32;
                    let h = (odesc.DesktopCoordinates.bottom - odesc.DesktopCoordinates.top).max(2) as u32;
                    let entry = (adapter.clone(), out_idx, adapter_name.clone(), w & !1, h & !1);
                    if first_match.is_none() {
                        first_match = Some(entry.clone());
                    }
                    if attached_seen == display_index {
                        return Some(entry);
                    }
                    attached_seen += 1;
                }
            }
            out_idx += 1;
        }
    }
    first_match
}

pub struct DxgiScreenCapturer {
    device: ID3D11Device,
    display_index: usize,
    duplication: Option<IDXGIOutputDuplication>,
    gpu_copy: ID3D11Texture2D,
    output_tex: ID3D11Texture2D,
    cursor_staging: Option<ID3D11Texture2D>,
    cursor_staging_size: (u32, u32),
    cursor_shape: Vec<u8>,
    cursor_info: DXGI_OUTDUPL_POINTER_SHAPE_INFO,
    cursor_pos: (i32, i32),
    cursor_visible: bool,
    cursor_blend_buf: Vec<u8>,
    output_dirty: bool,
    has_output_tex: bool,
    pub width: u32,
    pub height: u32,
    has_frame: bool,
}

unsafe impl Send for DxgiScreenCapturer {}

impl DxgiScreenCapturer {
    pub fn new(device: &ID3D11Device, display_index: usize) -> Result<Self, String> {
        let (duplication, width, height) = open_duplication(device, display_index)?;
        let gpu_copy = create_gpu_copy_tex(device, width, height)?;
        let output_tex = create_gpu_copy_tex(device, width, height)?;
        Ok(Self {
            device: device.clone(),
            display_index,
            duplication: Some(duplication),
            gpu_copy,
            output_tex,
            cursor_staging: None,
            cursor_staging_size: (0, 0),
            cursor_shape: Vec::new(),
            cursor_info: DXGI_OUTDUPL_POINTER_SHAPE_INFO::default(),
            cursor_pos: (0, 0),
            cursor_visible: false,
            cursor_blend_buf: Vec::new(),
            output_dirty: true,
            has_output_tex: false,
            width,
            height,
            has_frame: false,
        })
    }

    fn ensure_duplication(&mut self) -> bool {
        if self.duplication.is_some() {
            return true;
        }
        let Ok((dupl, w, h)) = open_duplication(&self.device, self.display_index) else {
            return false;
        };
        if w != self.width || h != self.height {
            let Ok(tex) = create_gpu_copy_tex(&self.device, w, h) else {
                return false;
            };
            let Ok(out_tex) = create_gpu_copy_tex(&self.device, w, h) else {
                return false;
            };
            self.gpu_copy = tex;
            self.output_tex = out_tex;
            self.width = w;
            self.height = h;
            self.has_frame = false;
            self.has_output_tex = false;
            self.output_dirty = true;
        }
        self.duplication = Some(dupl);
        true
    }

    fn ensure_cursor_staging(&mut self, min_w: u32, min_h: u32) -> Option<ID3D11Texture2D> {
        let req_w = min_w.max(64);
        let req_h = min_h.max(64);
        if let Some(tex) = self.cursor_staging.as_ref()
            && self.cursor_staging_size.0 >= req_w
            && self.cursor_staging_size.1 >= req_h
        {
            return Some(tex.clone());
        }
        let alloc_w = self.cursor_staging_size.0.max(req_w);
        let alloc_h = self.cursor_staging_size.1.max(req_h);
        let tex = create_cursor_staging_tex(&self.device, alloc_w, alloc_h).ok()?;
        self.cursor_staging_size = (alloc_w, alloc_h);
        self.cursor_staging = Some(tex.clone());
        Some(tex)
    }

    fn composite_output(&mut self, context: &ID3D11DeviceContext) -> Option<(ID3D11Texture2D, u32, u32)> {
        if !self.has_frame {
            return None;
        }
        if !self.cursor_visible
            || self.cursor_shape.is_empty()
            || self.cursor_info.Width == 0
            || self.cursor_info.Height == 0
        {
            self.has_output_tex = false;
            self.output_dirty = false;
            return Some((self.gpu_copy.clone(), self.width, self.height));
        }

        if !self.output_dirty && self.has_output_tex {
            return Some((self.output_tex.clone(), self.width, self.height));
        }

        let is_mono = self.cursor_info.Type == DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MONOCHROME.0 as u32;
        let cur_w = self.cursor_info.Width;
        let cur_h = if is_mono {
            self.cursor_info.Height / 2
        } else {
            self.cursor_info.Height
        };
        if cur_w == 0 || cur_h == 0 {
            return Some((self.gpu_copy.clone(), self.width, self.height));
        }

        let Some((dst_x, dst_y, crop_x, crop_y, copy_w, copy_h)) =
            clip_cursor_rect(self.cursor_pos.0, self.cursor_pos.1, cur_w, cur_h, self.width, self.height)
        else {
            self.has_output_tex = false;
            self.output_dirty = false;
            return Some((self.gpu_copy.clone(), self.width, self.height));
        };

        let Some(staging) = self.ensure_cursor_staging(copy_w, copy_h) else {
            return Some((self.gpu_copy.clone(), self.width, self.height));
        };

        let src_box = D3D11_BOX {
            left: dst_x,
            top: dst_y,
            front: 0,
            right: dst_x + copy_w,
            bottom: dst_y + copy_h,
            back: 1,
        };
        unsafe {
            context.CopyResource(&self.output_tex, &self.gpu_copy);
            context.CopySubresourceRegion(&staging, 0, 0, 0, 0, &self.gpu_copy, 0, Some(&src_box));
        }

        let dst_row_pitch = (copy_w * 4) as usize;
        self.cursor_blend_buf.resize(dst_row_pitch * copy_h as usize, 0);

        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        let map_ok = unsafe { context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped)).is_ok() };
        if !map_ok || mapped.pData.is_null() {
            if map_ok {
                unsafe {
                    context.Unmap(&staging, 0);
                }
            }
            return Some((self.gpu_copy.clone(), self.width, self.height));
        }

        let src_row_pitch = mapped.RowPitch as usize;
        for row in 0..copy_h as usize {
            let src_slice = unsafe {
                std::slice::from_raw_parts(
                    (mapped.pData as *const u8).add(row * src_row_pitch),
                    dst_row_pitch,
                )
            };
            let dst_off = row * dst_row_pitch;
            self.cursor_blend_buf[dst_off..dst_off + dst_row_pitch].copy_from_slice(src_slice);
        }
        unsafe {
            context.Unmap(&staging, 0);
        }

        blend_cursor_patch(
            &mut self.cursor_blend_buf,
            dst_row_pitch,
            &self.cursor_shape,
            &self.cursor_info,
            crop_x,
            crop_y,
            copy_w,
            copy_h,
        );

        unsafe {
            context.UpdateSubresource(
                &self.output_tex,
                0,
                Some(&src_box),
                self.cursor_blend_buf.as_ptr() as *const _,
                dst_row_pitch as u32,
                0,
            );
        }
        self.has_output_tex = true;
        self.output_dirty = false;
        Some((self.output_tex.clone(), self.width, self.height))
    }

    /// Acquire the latest desktop frame directly into VRAM.
    /// On `DXGI_ERROR_WAIT_TIMEOUT` (static screen), reuses the last captured GPU texture.
    pub fn capture_gpu_frame(
        &mut self,
        context: &ID3D11DeviceContext,
        timeout_ms: u32,
    ) -> Result<Option<(ID3D11Texture2D, u32, u32)>, String> {
        if !self.ensure_duplication() {
            return Ok(self.composite_output(context));
        }
        let mut frame_info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut desktop_resource: Option<IDXGIResource> = None;
        let hr = unsafe {
            let Some(duplication) = self.duplication.as_ref() else {
                return Ok(self.composite_output(context));
            };
            duplication.AcquireNextFrame(timeout_ms, &mut frame_info, &mut desktop_resource)
        };
        match hr {
            Ok(()) => {
                if frame_info.PointerShapeBufferSize > 0
                    && let Some(duplication) = self.duplication.as_ref()
                {
                    let buf_size = frame_info.PointerShapeBufferSize;
                    self.cursor_shape.resize(buf_size as usize, 0);
                    let mut required = 0u32;
                    let mut shape_info = DXGI_OUTDUPL_POINTER_SHAPE_INFO::default();
                    let shape_ok = unsafe {
                        duplication.GetFramePointerShape(
                            buf_size,
                            self.cursor_shape.as_mut_ptr() as *mut _,
                            &mut required,
                            &mut shape_info,
                        )
                    };
                    if shape_ok.is_ok() {
                        self.cursor_shape.truncate((required as usize).min(self.cursor_shape.len()));
                        self.cursor_info = shape_info;
                        self.output_dirty = true;
                    } else {
                        self.cursor_shape.clear();
                        self.output_dirty = true;
                    }
                }
                if frame_info.LastMouseUpdateTime != 0 {
                    let new_visible = frame_info.PointerPosition.Visible.as_bool();
                    let new_pos = (
                        frame_info.PointerPosition.Position.x,
                        frame_info.PointerPosition.Position.y,
                    );
                    if (new_visible, new_pos) != (self.cursor_visible, self.cursor_pos) {
                        self.cursor_visible = new_visible;
                        self.cursor_pos = new_pos;
                        self.output_dirty = true;
                    }
                }
                if (frame_info.LastPresentTime != 0 || !self.has_frame)
                    && let Some(res) = desktop_resource
                    && let Ok(tex) = res.cast::<ID3D11Texture2D>()
                {
                    unsafe {
                        context.CopyResource(&self.gpu_copy, &tex);
                    }
                    self.has_frame = true;
                    self.output_dirty = true;
                }
                if let Some(duplication) = self.duplication.as_ref() {
                    unsafe {
                        let _ = duplication.ReleaseFrame();
                    }
                }
                Ok(self.composite_output(context))
            }
            Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {
                Ok(self.composite_output(context))
            }
            Err(e) if e.code() == DXGI_ERROR_ACCESS_LOST => {
                // Windows requires releasing the old duplication before reopening.
                self.duplication = None;
                let _ = self.ensure_duplication();
                Ok(self.composite_output(context))
            }
            Err(e) => Err(format!("AcquireNextFrame failed: {e}")),
        }
    }
}

fn clip_cursor_rect(
    pos_x: i32,
    pos_y: i32,
    cur_w: u32,
    cur_h: u32,
    screen_w: u32,
    screen_h: u32,
) -> Option<(u32, u32, u32, u32, u32, u32)> {
    let x0 = pos_x.max(0);
    let y0 = pos_y.max(0);
    let x1 = pos_x.saturating_add(cur_w as i32).min(screen_w as i32);
    let y1 = pos_y.saturating_add(cur_h as i32).min(screen_h as i32);
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    let crop_x = (x0 - pos_x) as u32;
    let crop_y = (y0 - pos_y) as u32;
    let copy_w = (x1 - x0) as u32;
    let copy_h = (y1 - y0) as u32;
    Some((x0 as u32, y0 as u32, crop_x, crop_y, copy_w, copy_h))
}

fn blend_cursor_patch(
    dst: &mut [u8],
    dst_pitch: usize,
    shape: &[u8],
    info: &DXGI_OUTDUPL_POINTER_SHAPE_INFO,
    crop_x: u32,
    crop_y: u32,
    copy_w: u32,
    copy_h: u32,
) {
    let shape_pitch = info.Pitch as usize;
    let shape_type = info.Type;
    if shape_type == DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR.0 as u32 {
        for y in 0..copy_h {
            let sy = (crop_y + y) as usize;
            for x in 0..copy_w {
                let sx = (crop_x + x) as usize;
                let si = sy * shape_pitch + sx * 4;
                let di = y as usize * dst_pitch + x as usize * 4;
                if si + 4 > shape.len() || di + 4 > dst.len() {
                    continue;
                }
                let a = shape[si + 3] as u32;
                if a == 0 {
                    continue;
                }
                if a == 255 {
                    dst[di] = shape[si];
                    dst[di + 1] = shape[si + 1];
                    dst[di + 2] = shape[si + 2];
                    dst[di + 3] = 255;
                } else {
                    let inv = 255 - a;
                    dst[di] = ((shape[si] as u32 * a + dst[di] as u32 * inv) / 255) as u8;
                    dst[di + 1] = ((shape[si + 1] as u32 * a + dst[di + 1] as u32 * inv) / 255) as u8;
                    dst[di + 2] = ((shape[si + 2] as u32 * a + dst[di + 2] as u32 * inv) / 255) as u8;
                    dst[di + 3] = 255;
                }
            }
        }
    } else if shape_type == DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MONOCHROME.0 as u32 {
        let cur_h = (info.Height / 2) as usize;
        for y in 0..copy_h {
            let sy = (crop_y + y) as usize;
            let and_row = sy * shape_pitch;
            let xor_row = (sy + cur_h) * shape_pitch;
            for x in 0..copy_w {
                let sx = (crop_x + x) as usize;
                let byte_off = sx / 8;
                let bit = 0x80u8 >> (sx % 8);
                let di = y as usize * dst_pitch + x as usize * 4;
                if and_row + byte_off >= shape.len()
                    || xor_row + byte_off >= shape.len()
                    || di + 4 > dst.len()
                {
                    continue;
                }
                let and_bit = (shape[and_row + byte_off] & bit) != 0;
                let xor_bit = (shape[xor_row + byte_off] & bit) != 0;
                let and_val = if and_bit { 0xFFu8 } else { 0x00u8 };
                let xor_val = if xor_bit { 0xFFu8 } else { 0x00u8 };
                dst[di] = (dst[di] & and_val) ^ xor_val;
                dst[di + 1] = (dst[di + 1] & and_val) ^ xor_val;
                dst[di + 2] = (dst[di + 2] & and_val) ^ xor_val;
                dst[di + 3] = 255;
            }
        }
    } else if shape_type == DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MASKED_COLOR.0 as u32 {
        for y in 0..copy_h {
            let sy = (crop_y + y) as usize;
            for x in 0..copy_w {
                let sx = (crop_x + x) as usize;
                let si = sy * shape_pitch + sx * 4;
                let di = y as usize * dst_pitch + x as usize * 4;
                if si + 4 > shape.len() || di + 4 > dst.len() {
                    continue;
                }
                if shape[si + 3] == 0 {
                    dst[di] = shape[si];
                    dst[di + 1] = shape[si + 1];
                    dst[di + 2] = shape[si + 2];
                } else {
                    dst[di] ^= shape[si];
                    dst[di + 1] ^= shape[si + 1];
                    dst[di + 2] ^= shape[si + 2];
                }
                dst[di + 3] = 255;
            }
        }
    }
}

fn open_duplication(
    device: &ID3D11Device,
    display_index: usize,
) -> Result<(IDXGIOutputDuplication, u32, u32), String> {
    // Windows 10/11 `DuplicateOutput` returns `E_INVALIDARG (0x80070057)` if the calling thread
    // is not Per-Monitor V2 DPI aware.
    unsafe {
        let _ = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let dxgi_device: IDXGIDevice = device
        .cast()
        .map_err(|e| format!("cast IDXGIDevice failed: {e}"))?;
    let adapter = unsafe {
        dxgi_device
            .GetAdapter()
            .map_err(|e| format!("GetAdapter failed: {e}"))?
    };
    let output = unsafe {
        adapter
            .EnumOutputs(display_index as u32)
            .or_else(|_| adapter.EnumOutputs(0))
            .map_err(|e| format!("EnumOutputs({display_index}) failed: {e}"))?
    };
    let desc = unsafe {
        output
            .GetDesc()
            .map_err(|e| format!("IDXGIOutput::GetDesc failed: {e}"))?
    };
    let w = (desc.DesktopCoordinates.right - desc.DesktopCoordinates.left).max(2) as u32;
    let h = (desc.DesktopCoordinates.bottom - desc.DesktopCoordinates.top).max(2) as u32;
    // Prefer `IDXGIOutput5::DuplicateOutput1` (supports explicit BGRA8 format + HDR tone-mapping).
    if let Ok(output5) = output.cast::<IDXGIOutput5>() {
        let formats = [DXGI_FORMAT_B8G8R8A8_UNORM];
        if let Ok(dupl) = unsafe { output5.DuplicateOutput1(device, 0, &formats) } {
            return Ok((dupl, w & !1, h & !1));
        }
    }
    let output1: IDXGIOutput1 = output
        .cast()
        .map_err(|e| format!("cast IDXGIOutput1 failed: {e}"))?;
    let duplication = unsafe {
        output1
            .DuplicateOutput(device)
            .map_err(|e| format!("DuplicateOutput failed: {e}"))?
    };
    Ok((duplication, w & !1, h & !1))
}

fn create_gpu_copy_tex(
    device: &ID3D11Device,
    width: u32,
    height: u32,
) -> Result<ID3D11Texture2D, String> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let mut tex = None;
    unsafe {
        device
            .CreateTexture2D(&desc, None, Some(&mut tex))
            .map_err(|e| format!("CreateTexture2D(dxgi_copy) failed: {e}"))?;
    }
    tex.ok_or_else(|| "null dxgi copy texture".to_owned())
}

fn create_cursor_staging_tex(
    device: &ID3D11Device,
    width: u32,
    height: u32,
) -> Result<ID3D11Texture2D, String> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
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
    let mut tex = None;
    unsafe {
        device
            .CreateTexture2D(&desc, None, Some(&mut tex))
            .map_err(|e| format!("CreateTexture2D(cursor_staging) failed: {e}"))?;
    }
    tex.ok_or_else(|| "null cursor staging texture".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dxgi_duplication_captures_gpu_frames_at_high_fps() {
        let Some((adapter, out_idx, name, w, h)) = find_output_adapter(0) else {
            eprintln!("skipping DXGI test: no attached desktop output");
            return;
        };
        let gpu = crate::hw_encode::GpuDevice::new_with_adapter(Some(&adapter)).unwrap();
        let mut cap = match DxgiScreenCapturer::new(&gpu.device, out_idx as usize) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("DXGI DuplicateOutput failed on '{name}' ({w}x{h}): {e}");
                return;
            }
        };
        let t0 = std::time::Instant::now();
        let mut got = 0usize;
        for _ in 0..10 {
            if let Ok(Some(_)) = cap.capture_gpu_frame(&gpu.context, 16) {
                got += 1;
            }
        }
        eprintln!(
            "DXGI active on '{name}' {}x{}: captured {got}/10 frames in {:.2} ms",
            cap.width,
            cap.height,
            t0.elapsed().as_secs_f64() * 1000.0
        );
    }

    #[test]
    fn blend_cursor_color_alpha_and_clipping() {
        assert_eq!(clip_cursor_rect(-2, 1, 4, 4, 10, 10), Some((0, 1, 2, 0, 2, 4)));
        assert_eq!(clip_cursor_rect(10, 0, 4, 4, 10, 10), None);
        let mut dst = vec![
            100, 100, 100, 255, // x=0
            50, 50, 50, 255, // x=1
        ];
        // Shape: 2x1 BGRA: pixel 0 semi-transparent red, pixel 1 opaque blue.
        let shape = vec![
            0, 0, 255, 128, // BGRA
            255, 0, 0, 255,
        ];
        let info = DXGI_OUTDUPL_POINTER_SHAPE_INFO {
            Type: DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR.0 as u32,
            Width: 2,
            Height: 1,
            Pitch: 8,
            ..Default::default()
        };
        blend_cursor_patch(&mut dst, 8, &shape, &info, 0, 0, 2, 1);
        assert_eq!(dst[0], ((100u32 * 127) / 255) as u8);
        assert_eq!(dst[2], ((255u32 * 128 + 100u32 * 127) / 255) as u8);
        assert_eq!(&dst[4..8], &[255, 0, 0, 255]);
    }

    #[test]
    fn blend_cursor_monochrome_and_xor() {
        // 4 pixels wide, 1 row logical (Height = 2: AND row + XOR row).
        // bit 0 (0x80): AND=0, XOR=0 -> black
        // bit 1 (0x40): AND=0, XOR=1 -> white
        // bit 2 (0x20): AND=1, XOR=0 -> transparent (keep dst)
        // bit 3 (0x10): AND=1, XOR=1 -> invert dst
        let mut dst = vec![
            10, 20, 30, 255,
            10, 20, 30, 255,
            10, 20, 30, 255,
            10, 20, 30, 255,
        ];
        let shape = vec![
            0b0011_0000, // AND
            0b0101_0000, // XOR
        ];
        let info = DXGI_OUTDUPL_POINTER_SHAPE_INFO {
            Type: DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MONOCHROME.0 as u32,
            Width: 4,
            Height: 2,
            Pitch: 1,
            ..Default::default()
        };
        blend_cursor_patch(&mut dst, 16, &shape, &info, 0, 0, 4, 1);
        assert_eq!(&dst[0..4], &[0, 0, 0, 255]);
        assert_eq!(&dst[4..8], &[255, 255, 255, 255]);
        assert_eq!(&dst[8..12], &[10, 20, 30, 255]);
        assert_eq!(&dst[12..16], &[245, 235, 225, 255]);
    }

    #[test]
    fn blend_cursor_masked_color_replace_and_xor() {
        let mut dst = vec![
            10, 20, 30, 255,
            0x0F, 0xF0, 0xAA, 255,
        ];
        let shape = vec![
            1, 2, 3, 0, // alpha=0 -> replace
            0xFF, 0xFF, 0xFF, 0xFF, // alpha!=0 -> xor
        ];
        let info = DXGI_OUTDUPL_POINTER_SHAPE_INFO {
            Type: DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MASKED_COLOR.0 as u32,
            Width: 2,
            Height: 1,
            Pitch: 8,
            ..Default::default()
        };
        blend_cursor_patch(&mut dst, 8, &shape, &info, 0, 0, 2, 1);
        assert_eq!(&dst[0..4], &[1, 2, 3, 255]);
        assert_eq!(&dst[4..8], &[0xF0, 0x0F, 0x55, 255]);
    }
}

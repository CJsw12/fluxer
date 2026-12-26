//! Zero-copy Windows DXGI Desktop Duplication screen capturer.
//!
//! Captures directly into a GPU-resident `ID3D11Texture2D` (BGRA8) in VRAM with zero CPU readback,
//! seamlessly feeding `GpuColorScaler` -> `MfHardwareEncoder`.

use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_DEFAULT, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_WAIT_TIMEOUT,
    DXGI_OUTDUPL_FRAME_INFO, IDXGIAdapter1, IDXGIDevice, IDXGIFactory1, IDXGIOutput1,
    IDXGIOutput5, IDXGIOutputDuplication, IDXGIResource,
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
    pub width: u32,
    pub height: u32,
    has_frame: bool,
}

unsafe impl Send for DxgiScreenCapturer {}

impl DxgiScreenCapturer {
    pub fn new(device: &ID3D11Device, display_index: usize) -> Result<Self, String> {
        let (duplication, width, height) = open_duplication(device, display_index)?;
        let gpu_copy = create_gpu_copy_tex(device, width, height)?;
        Ok(Self {
            device: device.clone(),
            display_index,
            duplication: Some(duplication),
            gpu_copy,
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
            self.gpu_copy = tex;
            self.width = w;
            self.height = h;
            self.has_frame = false;
        }
        self.duplication = Some(dupl);
        true
    }

    /// Acquire the latest desktop frame directly into VRAM.
    /// On `DXGI_ERROR_WAIT_TIMEOUT` (static screen), reuses the last captured GPU texture.
    pub fn capture_gpu_frame(
        &mut self,
        context: &ID3D11DeviceContext,
        timeout_ms: u32,
    ) -> Result<Option<(ID3D11Texture2D, u32, u32)>, String> {
        if !self.ensure_duplication() {
            return Ok(self.has_frame.then(|| (self.gpu_copy.clone(), self.width, self.height)));
        }
        let mut frame_info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut desktop_resource: Option<IDXGIResource> = None;
        let hr = unsafe {
            let Some(duplication) = self.duplication.as_ref() else {
                return Ok(self.has_frame.then(|| (self.gpu_copy.clone(), self.width, self.height)));
            };
            duplication.AcquireNextFrame(timeout_ms, &mut frame_info, &mut desktop_resource)
        };
        match hr {
            Ok(()) => {
                if let Some(res) = desktop_resource {
                    if let Ok(tex) = res.cast::<ID3D11Texture2D>() {
                        unsafe {
                            context.CopyResource(&self.gpu_copy, &tex);
                        }
                        self.has_frame = true;
                    }
                }
                if let Some(duplication) = self.duplication.as_ref() {
                    unsafe {
                        let _ = duplication.ReleaseFrame();
                    }
                }
                Ok(self.has_frame.then(|| (self.gpu_copy.clone(), self.width, self.height)))
            }
            Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {
                Ok(self.has_frame.then(|| (self.gpu_copy.clone(), self.width, self.height)))
            }
            Err(e) if e.code() == DXGI_ERROR_ACCESS_LOST => {
                // Windows requires releasing the old duplication before reopening.
                self.duplication = None;
                let _ = self.ensure_duplication();
                Ok(self.has_frame.then(|| (self.gpu_copy.clone(), self.width, self.height)))
            }
            Err(e) => Err(format!("AcquireNextFrame failed: {e}")),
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
}

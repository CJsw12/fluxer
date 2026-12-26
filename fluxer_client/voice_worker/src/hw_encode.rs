//! Windows Media Foundation Hardware Video Encoder + D3D11 GPU Color Converter/Scaler.
//!
//! Zero-copy path: `ID3D11Texture2D` (BGRA8) -> `ID3D11VideoProcessor` (NV12, scaled on GPU)
//! -> Hardware Encoder MFT (AMD AMF / NVIDIA NVENC / Intel QSV) -> Annex-B access units
//! fed into LiveKit's `VideoEncoderBackend::PreEncoded` passthrough track.

use std::ffi::c_void;
use std::sync::OnceLock;

use livekit::options::VideoCodec;
use livekit::webrtc::video_frame::{EncodedFrameType, EncodedVideoCodec};
use windows::Win32::Foundation::{HMODULE, RECT};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0,
    D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_CPU_ACCESS_READ,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
    D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_SDK_VERSION,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING,
    D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE, D3D11_VIDEO_PROCESSOR_CONTENT_DESC,
    D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC, D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0,
    D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC, D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0,
    D3D11_VIDEO_PROCESSOR_STREAM, D3D11_VIDEO_USAGE_OPTIMAL_QUALITY, D3D11_VPIV_DIMENSION_TEXTURE2D,
    D3D11_VPOV_DIMENSION_TEXTURE2D, D3D11_TEX2D_VPIV, D3D11_TEX2D_VPOV, D3D11CreateDevice,
    ID3D11Device, ID3D11DeviceContext, ID3D11Multithread, ID3D11Texture2D, ID3D11VideoContext,
    ID3D11VideoDevice, ID3D11VideoProcessor, ID3D11VideoProcessorEnumerator,
    ID3D11VideoProcessorInputView, ID3D11VideoProcessorOutputView,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12, DXGI_RATIONAL, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::IDXGISurface;
use windows::Win32::Media::MediaFoundation::{
    CODECAPI_AVEncCommonMeanBitRate, CODECAPI_AVEncCommonRateControlMode,
    CODECAPI_AVEncH264CABACEnable, CODECAPI_AVEncMPVDefaultBPictureCount,
    CODECAPI_AVEncMPVGOPSize, CODECAPI_AVEncVideoForceKeyFrame, CODECAPI_AVLowLatencyMode,
    ICodecAPI, IMFActivate, IMFDXGIDeviceManager, IMFMediaEventGenerator, IMFMediaType,
    IMFSample, IMFShutdown, IMFTransform, METransformHaveOutput, METransformNeedInput,
    MFCreateDXGIDeviceManager, MFCreateDXGISurfaceBuffer, MFCreateMediaType,
    MFCreateMemoryBuffer, MFCreateSample, MFStartup, MFTEnumEx, MFVideoFormat_AV1,
    MFVideoFormat_H264, MFVideoFormat_HEVC, MFVideoFormat_NV12, MFVideoInterlace_Progressive,
    MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG_HARDWARE, MFT_ENUM_FLAG_SORTANDFILTER,
    MFT_FRIENDLY_NAME_Attribute, MFT_MESSAGE_COMMAND_FLUSH, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
    MFT_MESSAGE_NOTIFY_END_OF_STREAM, MFT_MESSAGE_NOTIFY_START_OF_STREAM,
    MFT_MESSAGE_SET_D3D_MANAGER, MFT_OUTPUT_DATA_BUFFER, MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES,
    MFT_OUTPUT_STREAM_PROVIDES_SAMPLES, MFT_REGISTER_TYPE_INFO, MF_EVENT_FLAG_NO_WAIT,
    MF_MT_AVG_BITRATE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE,
    MF_MT_MAJOR_TYPE, MF_MT_MPEG2_PROFILE, MF_MT_SUBTYPE, MF_TRANSFORM_ASYNC,
    MF_TRANSFORM_ASYNC_UNLOCK, MF_VERSION, MFMediaType_Video, MFSTARTUP_NOSOCKET,
    MFSampleExtension_CleanPoint, eAVEncH264VProfile_Main,
};
use windows::Win32::System::Com::{
    COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree,
};
use windows::Win32::System::Variant::VARIANT;
use windows_core::{GUID, Interface, PWSTR};

/// Codecs supported by the Windows Media Foundation hardware pre-encoded pipeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HwCodec {
    H264,
    H265,
    Av1,
}

impl HwCodec {
    #[allow(dead_code)]
    pub fn from_video_codec(codec: VideoCodec) -> Option<Self> {
        match codec {
            VideoCodec::H264 => Some(Self::H264),
            VideoCodec::H265 => Some(Self::H265),
            VideoCodec::AV1 => Some(Self::Av1),
            VideoCodec::VP8 | VideoCodec::VP9 => None,
        }
    }

    pub fn to_video_codec(self) -> VideoCodec {
        match self {
            Self::H264 => VideoCodec::H264,
            Self::H265 => VideoCodec::H265,
            Self::Av1 => VideoCodec::AV1,
        }
    }

    pub fn to_encoded_codec(self) -> EncodedVideoCodec {
        match self {
            Self::H264 => EncodedVideoCodec::H264,
            Self::H265 => EncodedVideoCodec::H265,
            Self::Av1 => EncodedVideoCodec::AV1,
        }
    }

    fn mf_subtype(self) -> GUID {
        match self {
            Self::H264 => MFVideoFormat_H264,
            Self::H265 => MFVideoFormat_HEVC,
            Self::Av1 => MFVideoFormat_AV1,
        }
    }
}

/// Encoded bitstream access unit ready to pass to `NativeVideoSource::capture_encoded_frame`.
pub struct EncodedAccessUnit {
    pub payload: Vec<u8>,
    pub frame_type: EncodedFrameType,
    pub timestamp_us: i64,
}

/// Ensure COM MTA + Media Foundation are initialized once per process/thread.
pub fn ensure_com_and_mf() {
    static MF_INIT: OnceLock<Result<(), String>> = OnceLock::new();
    // Always ensure the calling thread has joined the MTA (harmless if already initialized).
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let _ = MF_INIT.get_or_init(|| unsafe {
        MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET).map_err(|e| format!("MFStartup failed: {e}"))
    });
}

fn pack_u32_pair(hi: u32, lo: u32) -> u64 {
    (u64::from(hi) << 32) | u64::from(lo)
}

fn set_codec_api_u32(api: &ICodecAPI, guid: &GUID, val: u32) {
    let var = VARIANT::from(val);
    unsafe {
        let _ = api.SetValue(guid, &var);
    }
}

fn set_codec_api_bool(api: &ICodecAPI, guid: &GUID, val: bool) {
    let var = VARIANT::from(val);
    unsafe {
        let _ = api.SetValue(guid, &var);
    }
}

/// Shared D3D11 device + MF DXGI Device Manager for zero-copy GPU capture/scale/encode.
pub struct GpuDevice {
    pub device: ID3D11Device,
    pub context: ID3D11DeviceContext,
    pub dxgi_manager: IMFDXGIDeviceManager,
}

// D3D11 multithread protection is enabled on creation, and COM interfaces are apartment-agile in MTA.
unsafe impl Send for GpuDevice {}
unsafe impl Sync for GpuDevice {}

impl GpuDevice {
    pub fn new() -> Result<Self, String> {
        Self::new_with_adapter(None)
    }

    pub fn new_with_adapter(
        adapter: Option<&windows::Win32::Graphics::Dxgi::IDXGIAdapter1>,
    ) -> Result<Self, String> {
        ensure_com_and_mf();
        let feature_levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
        let mut device = None;
        let mut context = None;
        let flags = D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT;
        let (driver_type, adapter_opt) = match adapter {
            Some(a) => (D3D_DRIVER_TYPE_UNKNOWN, Some(a.cast::<windows::Win32::Graphics::Dxgi::IDXGIAdapter>().map_err(|e| e.to_string())?)),
            None => (D3D_DRIVER_TYPE_HARDWARE, None),
        };
        unsafe {
            D3D11CreateDevice(
                adapter_opt.as_ref(),
                driver_type,
                HMODULE::default(),
                flags,
                Some(&feature_levels),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
            .map_err(|e| format!("D3D11CreateDevice failed: {e}"))?;
        }
        let device = device.ok_or_else(|| "D3D11CreateDevice returned null device".to_owned())?;
        let context = context.ok_or_else(|| "D3D11CreateDevice returned null context".to_owned())?;
        unsafe {
            if let Ok(mt) = device.cast::<ID3D11Multithread>() {
                let _ = mt.SetMultithreadProtected(true);
            }
        }
        let mut reset_token = 0u32;
        let mut manager = None;
        unsafe {
            MFCreateDXGIDeviceManager(&mut reset_token, &mut manager)
                .map_err(|e| format!("MFCreateDXGIDeviceManager failed: {e}"))?;
        }
        let dxgi_manager = manager.ok_or_else(|| "MFCreateDXGIDeviceManager returned null".to_owned())?;
        unsafe {
            dxgi_manager
                .ResetDevice(&device, reset_token)
                .map_err(|e| format!("IMFDXGIDeviceManager::ResetDevice failed: {e}"))?;
        }
        Ok(Self {
            device,
            context,
            dxgi_manager,
        })
    }
}

/// GPU-accelerated BGRA8 -> NV12 converter & scaler using `ID3D11VideoProcessor`.
pub struct GpuColorScaler {
    video_device: ID3D11VideoDevice,
    video_context: ID3D11VideoContext,
    enumerator: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
    output_nv12: ID3D11Texture2D,
    output_view: ID3D11VideoProcessorOutputView,
    upload_tex: Option<ID3D11Texture2D>,
    preview_tex: Option<ID3D11Texture2D>,
    preview_staging: Option<ID3D11Texture2D>,
    preview_w: u32,
    preview_h: u32,
    cached_input_view: Option<(usize, ID3D11VideoProcessorInputView)>,
    rects_dirty: bool,
}

unsafe impl Send for GpuColorScaler {}

impl GpuColorScaler {
    pub fn new(
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        src_w: u32,
        src_h: u32,
        dst_w: u32,
        dst_h: u32,
        fps: u32,
    ) -> Result<Self, String> {
        let src_w = src_w.max(2) & !1;
        let src_h = src_h.max(2) & !1;
        let dst_w = dst_w.max(2) & !1;
        let dst_h = dst_h.max(2) & !1;

        let video_device: ID3D11VideoDevice = device
            .cast()
            .map_err(|e| format!("QueryInterface ID3D11VideoDevice failed: {e}"))?;
        let video_context: ID3D11VideoContext = context
            .cast()
            .map_err(|e| format!("QueryInterface ID3D11VideoContext failed: {e}"))?;

        let content_desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: DXGI_RATIONAL {
                Numerator: fps,
                Denominator: 1,
            },
            InputWidth: src_w,
            InputHeight: src_h,
            OutputFrameRate: DXGI_RATIONAL {
                Numerator: fps,
                Denominator: 1,
            },
            OutputWidth: dst_w,
            OutputHeight: dst_h,
            Usage: D3D11_VIDEO_USAGE_OPTIMAL_QUALITY,
        };
        let enumerator = unsafe {
            video_device
                .CreateVideoProcessorEnumerator(&content_desc)
                .map_err(|e| format!("CreateVideoProcessorEnumerator failed: {e}"))?
        };
        let processor = unsafe {
            video_device
                .CreateVideoProcessor(&enumerator, 0)
                .map_err(|e| format!("CreateVideoProcessor failed: {e}"))?
        };

        let nv12_desc = D3D11_TEXTURE2D_DESC {
            Width: dst_w,
            Height: dst_h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_NV12,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut output_nv12 = None;
        unsafe {
            device
                .CreateTexture2D(&nv12_desc, None, Some(&mut output_nv12))
                .map_err(|e| format!("CreateTexture2D(NV12) failed: {e}"))?;
        }
        let output_nv12 = output_nv12.ok_or_else(|| "null NV12 output texture".to_owned())?;

        let out_view_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
            ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
            },
        };
        let mut output_view = None;
        unsafe {
            video_device
                .CreateVideoProcessorOutputView(&output_nv12, &enumerator, &out_view_desc, Some(&mut output_view))
                .map_err(|e| format!("CreateVideoProcessorOutputView failed: {e}"))?;
        }
        let output_view = output_view.ok_or_else(|| "null output view".to_owned())?;

        Ok(Self {
            video_device,
            video_context,
            enumerator,
            processor,
            src_w,
            src_h,
            dst_w,
            dst_h,
            output_nv12,
            output_view,
            upload_tex: None,
            preview_tex: None,
            preview_staging: None,
            preview_w: 0,
            preview_h: 0,
            cached_input_view: None,
            rects_dirty: true,
        })
    }

    pub fn dims(&self) -> (u32, u32, u32, u32) {
        (self.src_w, self.src_h, self.dst_w, self.dst_h)
    }

    /// Upload a CPU BGRA frame (e.g. from window capture) into a dynamic GPU texture.
    pub fn upload_bgra(
        &mut self,
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        bgra: &[u8],
        stride: usize,
        src_w: u32,
        src_h: u32,
    ) -> Result<ID3D11Texture2D, String> {
        let min_row = (src_w as usize).saturating_mul(4);
        let needed = stride.saturating_mul(src_h as usize);
        if stride < min_row || bgra.len() < needed {
            return Err("invalid BGRA upload buffer size".to_owned());
        }
        if self.upload_tex.is_none() || self.src_w != src_w || self.src_h != src_h {
            // `ID3D11VideoDevice::CreateVideoProcessorInputView` requires `D3D11_USAGE_DEFAULT`
            // (it rejects `D3D11_USAGE_DYNAMIC` with E_INVALIDARG).
            let desc = D3D11_TEXTURE2D_DESC {
                Width: src_w,
                Height: src_h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let mut tex = None;
            unsafe {
                device
                    .CreateTexture2D(&desc, None, Some(&mut tex))
                    .map_err(|e| format!("CreateTexture2D(upload) failed: {e}"))?;
            }
            self.upload_tex = tex;
        }
        let tex = self.upload_tex.as_ref().ok_or_else(|| "null upload texture".to_owned())?;
        unsafe {
            context.UpdateSubresource(
                tex,
                0,
                None,
                bgra.as_ptr() as *const c_void,
                stride as u32,
                0,
            );
        }
        Ok(tex.clone())
    }

    /// Convert `src_bgra` texture to NV12 and scale to `(dst_w, dst_h)` entirely on the GPU.
    pub fn convert_to_nv12(&mut self, src_bgra: &ID3D11Texture2D) -> Result<&ID3D11Texture2D, String> {
        let tex_key = src_bgra.as_raw() as usize;
        let input_view = match &self.cached_input_view {
            Some((k, view)) if *k == tex_key => view.clone(),
            _ => {
                let in_view_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                    FourCC: 0,
                    ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                    Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                        Texture2D: D3D11_TEX2D_VPIV {
                            MipSlice: 0,
                            ArraySlice: 0,
                        },
                    },
                };
                let mut view_opt: Option<ID3D11VideoProcessorInputView> = None;
                unsafe {
                    self.video_device
                        .CreateVideoProcessorInputView(
                            src_bgra,
                            &self.enumerator,
                            &in_view_desc,
                            Some(&mut view_opt),
                        )
                        .map_err(|e| format!("CreateVideoProcessorInputView failed: {e}"))?;
                }
                let view = view_opt.ok_or_else(|| "null input view".to_owned())?;
                self.cached_input_view = Some((tex_key, view.clone()));
                view
            }
        };

        let stream = D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: true.into(),
            OutputIndex: 0,
            InputFrameOrField: 0,
            PastFrames: 0,
            FutureFrames: 0,
            ppPastSurfaces: std::ptr::null_mut(),
            pInputSurface: std::mem::ManuallyDrop::new(Some(input_view)),
            ppFutureSurfaces: std::ptr::null_mut(),
            ppPastSurfacesRight: std::ptr::null_mut(),
            pInputSurfaceRight: std::mem::ManuallyDrop::new(None),
            ppFutureSurfacesRight: std::ptr::null_mut(),
        };
        unsafe {
            if self.rects_dirty {
                let src_rect = RECT {
                    left: 0,
                    top: 0,
                    right: self.src_w as i32,
                    bottom: self.src_h as i32,
                };
                let dst_rect = RECT {
                    left: 0,
                    top: 0,
                    right: self.dst_w as i32,
                    bottom: self.dst_h as i32,
                };
                self.video_context
                    .VideoProcessorSetStreamSourceRect(&self.processor, 0, true, Some(&src_rect));
                self.video_context
                    .VideoProcessorSetStreamDestRect(&self.processor, 0, true, Some(&dst_rect));
                self.video_context
                    .VideoProcessorSetOutputTargetRect(&self.processor, true, Some(&dst_rect));
                self.rects_dirty = false;
            }
            self.video_context
                .VideoProcessorBlt(&self.processor, &self.output_view, 0, &[stream])
                .map_err(|e| format!("VideoProcessorBlt failed: {e}"))?;
        }
        Ok(&self.output_nv12)
    }

    /// Downscale a GPU BGRA texture on GPU and read back RGBA bytes for the 5fps local preview.
    pub fn readback_preview_rgba(
        &mut self,
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        src_bgra: &ID3D11Texture2D,
        max_w: u32,
        max_h: u32,
    ) -> Option<(u32, u32, Vec<u8>)> {
        let (pw, ph) = crate::compute_scaled_dimensions(self.src_w, self.src_h, max_w, max_h)?;
        let pw = (pw & !1).max(2);
        let ph = (ph & !1).max(2);
        if self.preview_tex.is_none() || self.preview_w != pw || self.preview_h != ph {
            let gpu_desc = D3D11_TEXTURE2D_DESC {
                Width: pw,
                Height: ph,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let staging_desc = D3D11_TEXTURE2D_DESC {
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                ..gpu_desc
            };
            let mut gpu_tex = None;
            let mut staging_tex = None;
            unsafe {
                device.CreateTexture2D(&gpu_desc, None, Some(&mut gpu_tex)).ok()?;
                device.CreateTexture2D(&staging_desc, None, Some(&mut staging_tex)).ok()?;
            }
            self.preview_tex = gpu_tex;
            self.preview_staging = staging_tex;
            self.preview_w = pw;
            self.preview_h = ph;
        }
        let preview_tex = self.preview_tex.as_ref()?;
        let preview_staging = self.preview_staging.as_ref()?;

        let in_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
            FourCC: 0,
            ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPIV { MipSlice: 0, ArraySlice: 0 },
            },
        };
        let out_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
            ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
            },
        };
        let mut in_view = None;
        let mut out_view = None;
        unsafe {
            self.video_device
                .CreateVideoProcessorInputView(src_bgra, &self.enumerator, &in_desc, Some(&mut in_view))
                .ok()?;
            self.video_device
                .CreateVideoProcessorOutputView(preview_tex, &self.enumerator, &out_desc, Some(&mut out_view))
                .ok()?;
        }
        let in_view = in_view?;
        let out_view = out_view?;
        let src_rect = RECT { left: 0, top: 0, right: self.src_w as i32, bottom: self.src_h as i32 };
        let dst_rect = RECT { left: 0, top: 0, right: pw as i32, bottom: ph as i32 };
        self.rects_dirty = true;
        let stream = D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: true.into(),
            OutputIndex: 0,
            InputFrameOrField: 0,
            PastFrames: 0,
            FutureFrames: 0,
            ppPastSurfaces: std::ptr::null_mut(),
            pInputSurface: std::mem::ManuallyDrop::new(Some(in_view.clone())),
            ppFutureSurfaces: std::ptr::null_mut(),
            ppPastSurfacesRight: std::ptr::null_mut(),
            pInputSurfaceRight: std::mem::ManuallyDrop::new(None),
            ppFutureSurfacesRight: std::ptr::null_mut(),
        };
        let mut rgba = vec![0u8; (pw as usize) * (ph as usize) * 4];
        unsafe {
            self.video_context.VideoProcessorSetStreamSourceRect(&self.processor, 0, true, Some(&src_rect));
            self.video_context.VideoProcessorSetStreamDestRect(&self.processor, 0, true, Some(&dst_rect));
            self.video_context.VideoProcessorSetOutputTargetRect(&self.processor, true, Some(&dst_rect));
            let res = self.video_context.VideoProcessorBlt(&self.processor, &out_view, 0, &[stream]);
            res.ok()?;
            context.CopyResource(preview_staging, preview_tex);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            context.Map(preview_staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped)).ok()?;
            let src_ptr = mapped.pData as *const u8;
            let src_pitch = mapped.RowPitch as usize;
            let row_bytes = (pw as usize) * 4;
            for y in 0..(ph as usize) {
                let src_row = std::slice::from_raw_parts(src_ptr.add(y * src_pitch), row_bytes);
                let dst_row = &mut rgba[y * row_bytes..(y + 1) * row_bytes];
                for x in 0..(pw as usize) {
                    let i = x * 4;
                    dst_row[i] = src_row[i + 2];
                    dst_row[i + 1] = src_row[i + 1];
                    dst_row[i + 2] = src_row[i];
                    dst_row[i + 3] = 255;
                }
            }
            context.Unmap(preview_staging, 0);
        }
        Some((pw, ph, rgba))
    }
}

/// Pure-Rust Annex-B NALU parameter-set cache so every keyframe carries SPS/PPS (or VPS/SPS/PPS).
#[derive(Default)]
pub struct AnnexBCache {
    vps: Vec<u8>,
    sps: Vec<u8>,
    pps: Vec<u8>,
}

/// Returns `(nal_start, nal_end)` slices (including 3- or 4-byte start code) for an Annex-B buffer.
pub fn split_annex_b_nalus(data: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= data.len() {
        if data[i] == 0 && data[i + 1] == 0 {
            if i + 4 <= data.len() && data[i + 2] == 0 && data[i + 3] == 1 {
                starts.push((i, 4));
                i += 4;
                continue;
            } else if data[i + 2] == 1 {
                starts.push((i, 3));
                i += 3;
                continue;
            }
        }
        i += 1;
    }
    let mut out = Vec::with_capacity(starts.len());
    for idx in 0..starts.len() {
        let s = starts[idx].0;
        let e = starts.get(idx + 1).map_or(data.len(), |n| n.0);
        if e > s {
            out.push(&data[s..e]);
        }
    }
    out
}

fn nalu_header_offset(nalu: &[u8]) -> usize {
    if nalu.len() >= 4 && nalu[0] == 0 && nalu[1] == 0 && nalu[2] == 0 && nalu[3] == 1 {
        4
    } else if nalu.len() >= 3 && nalu[0] == 0 && nalu[1] == 0 && nalu[2] == 1 {
        3
    } else {
        0
    }
}

impl AnnexBCache {
    /// Inspect an encoded access unit, cache parameter sets, detect keyframe, and prepend any
    /// missing VPS/SPS/PPS before keyframes so late joiners and SFU switches always decode cleanly.
    pub fn process(&mut self, codec: HwCodec, data: &[u8], mf_clean_point: bool) -> (Vec<u8>, bool) {
        let mut is_key = mf_clean_point;
        let mut has_vps = false;
        let mut has_sps = false;
        let mut has_pps = false;

        match codec {
            HwCodec::H264 => {
                for nalu in split_annex_b_nalus(data) {
                    let off = nalu_header_offset(nalu);
                    if off >= nalu.len() {
                        continue;
                    }
                    match nalu[off] & 0x1F {
                        7 => {
                            self.sps = nalu.to_vec();
                            has_sps = true;
                        }
                        8 => {
                            self.pps = nalu.to_vec();
                            has_pps = true;
                        }
                        5 => is_key = true,
                        _ => {}
                    }
                }
                if is_key && (!has_sps || !has_pps) && !self.sps.is_empty() && !self.pps.is_empty() {
                    let mut out = Vec::with_capacity(self.sps.len() + self.pps.len() + data.len());
                    if !has_sps {
                        out.extend_from_slice(&self.sps);
                    }
                    if !has_pps {
                        out.extend_from_slice(&self.pps);
                    }
                    out.extend_from_slice(data);
                    return (out, true);
                }
            }
            HwCodec::H265 => {
                for nalu in split_annex_b_nalus(data) {
                    let off = nalu_header_offset(nalu);
                    if off >= nalu.len() {
                        continue;
                    }
                    match (nalu[off] >> 1) & 0x3F {
                        32 => {
                            self.vps = nalu.to_vec();
                            has_vps = true;
                        }
                        33 => {
                            self.sps = nalu.to_vec();
                            has_sps = true;
                        }
                        34 => {
                            self.pps = nalu.to_vec();
                            has_pps = true;
                        }
                        19 | 20 => is_key = true,
                        _ => {}
                    }
                }
                if is_key
                    && (!has_vps || !has_sps || !has_pps)
                    && !self.vps.is_empty()
                    && !self.sps.is_empty()
                    && !self.pps.is_empty()
                {
                    let mut out =
                        Vec::with_capacity(self.vps.len() + self.sps.len() + self.pps.len() + data.len());
                    if !has_vps {
                        out.extend_from_slice(&self.vps);
                    }
                    if !has_sps {
                        out.extend_from_slice(&self.sps);
                    }
                    if !has_pps {
                        out.extend_from_slice(&self.pps);
                    }
                    out.extend_from_slice(data);
                    return (out, true);
                }
            }
            HwCodec::Av1 => {}
        }
        (data.to_vec(), is_key)
    }
}

/// Hardware Media Foundation Video Encoder MFT (AMD AMF / NVIDIA NVENC / Intel QSV).
pub struct MfHardwareEncoder {
    transform: IMFTransform,
    event_gen: Option<IMFMediaEventGenerator>,
    codec_api: Option<ICodecAPI>,
    codec: HwCodec,
    pub name: String,
    fps: u32,
    bitrate_bps: u64,
    provides_samples: bool,
    output_buf_size: u32,
    cache: AnnexBCache,
    seen_keyframe: bool,
    pending_need_inputs: u32,
    last_emitted_ts_us: i64,
}

unsafe impl Send for MfHardwareEncoder {}

impl MfHardwareEncoder {
    pub fn new(
        gpu: &GpuDevice,
        codec: HwCodec,
        width: u32,
        height: u32,
        fps: u32,
        bitrate_bps: u64,
    ) -> Result<Self, String> {
        ensure_com_and_mf();
        let width = width.max(2) & !1;
        let height = height.max(2) & !1;
        let fps = fps.clamp(5, 120);
        let bitrate_bps = bitrate_bps.max(300_000);

        let output_reg = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: codec.mf_subtype(),
        };
        let mut activates_ptr: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut count = 0u32;
        unsafe {
            MFTEnumEx(
                MFT_CATEGORY_VIDEO_ENCODER,
                MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
                None,
                Some(&output_reg),
                &mut activates_ptr,
                &mut count,
            )
            .map_err(|e| format!("MFTEnumEx({codec:?}) failed: {e}"))?;
        }
        if count == 0 || activates_ptr.is_null() {
            if !activates_ptr.is_null() {
                unsafe { CoTaskMemFree(Some(activates_ptr as *const c_void)) };
            }
            return Err(format!("No hardware Media Foundation encoder found for {codec:?}"));
        }

        let activates = unsafe { std::slice::from_raw_parts(activates_ptr, count as usize) };
        let mut last_err = String::new();
        let mut selected = None;
        for act_opt in activates {
            let Some(act) = act_opt else { continue };
            let name = unsafe {
                let mut len = 0u32;
                let mut s = PWSTR::null();
                if act.GetAllocatedString(&MFT_FRIENDLY_NAME_Attribute, &mut s, &mut len).is_ok()
                    && !s.is_null()
                {
                    let out = s.to_string().unwrap_or_default();
                    CoTaskMemFree(Some(s.as_ptr() as *const c_void));
                    out
                } else {
                    format!("HW MFT ({codec:?})")
                }
            };
            let transform: IMFTransform = match unsafe { act.ActivateObject() } {
                Ok(t) => t,
                Err(e) => {
                    last_err = format!("{name}: ActivateObject failed: {e}");
                    continue;
                }
            };
            match Self::configure_transform(transform, gpu, codec, name, width, height, fps, bitrate_bps) {
                Ok(enc) => {
                    selected = Some(enc);
                    break;
                }
                Err(e) => {
                    last_err = e;
                }
            }
        }
        unsafe { CoTaskMemFree(Some(activates_ptr as *const c_void)) };
        selected.ok_or_else(|| {
            if last_err.is_empty() {
                format!("No usable hardware encoder for {codec:?}")
            } else {
                last_err
            }
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn configure_transform(
        transform: IMFTransform,
        gpu: &GpuDevice,
        codec: HwCodec,
        name: String,
        width: u32,
        height: u32,
        fps: u32,
        bitrate_bps: u64,
    ) -> Result<Self, String> {
        // Unlock async MFTs (required by AMD AMF / NVENC / QSV hardware encoders).
        let is_async = unsafe {
            let attrs = transform.GetAttributes().ok();
            let async_flag = attrs
                .as_ref()
                .and_then(|a| a.GetUINT32(&MF_TRANSFORM_ASYNC).ok())
                .unwrap_or(0);
            if async_flag != 0 {
                if let Some(a) = attrs {
                    let _ = a.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1);
                }
                true
            } else {
                false
            }
        };

        // Attach shared D3D11 DXGI Device Manager for zero-copy GPU texture encoding.
        unsafe {
            let mgr_raw = gpu.dxgi_manager.as_raw() as usize;
            let _ = transform.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, mgr_raw);
        }

        // Configure low-latency CBR zero-B-frame settings both before and after media types
        // (some AMD AMF / NVENC MFT versions ignore values set only before SetInputType).
        let apply_codec_api = |api: &ICodecAPI| {
            set_codec_api_bool(api, &CODECAPI_AVLowLatencyMode, true);
            set_codec_api_u32(api, &CODECAPI_AVEncCommonRateControlMode, 0); // CBR
            set_codec_api_u32(
                api,
                &CODECAPI_AVEncCommonMeanBitRate,
                bitrate_bps.min(u32::MAX as u64) as u32,
            );
            set_codec_api_u32(api, &CODECAPI_AVEncMPVDefaultBPictureCount, 0);
            set_codec_api_u32(api, &CODECAPI_AVEncMPVGOPSize, fps * 2);
            // CODECAPI_AVEncVideoMaxNumRefFrame = 1 (zero multi-ref reordering jitter)
            const MAX_NUM_REF_FRAME: GUID = GUID::from_u128(0x96421581_3f27_47a7_980a_7b12232c191a);
            set_codec_api_u32(api, &MAX_NUM_REF_FRAME, 1);
            if codec == HwCodec::H264 {
                set_codec_api_bool(api, &CODECAPI_AVEncH264CABACEnable, true);
            }
        };
        let codec_api: Option<ICodecAPI> = transform.cast().ok();
        if let Some(api) = &codec_api {
            apply_codec_api(api);
        }

        // Output type MUST be set before input type on MF encoders.
        let out_type: IMFMediaType = unsafe {
            MFCreateMediaType().map_err(|e| format!("{name}: MFCreateMediaType(out): {e}"))?
        };
        unsafe {
            out_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).map_err(|e| e.to_string())?;
            out_type.SetGUID(&MF_MT_SUBTYPE, &codec.mf_subtype()).map_err(|e| e.to_string())?;
            out_type
                .SetUINT32(&MF_MT_AVG_BITRATE, bitrate_bps.min(u32::MAX as u64) as u32)
                .map_err(|e| e.to_string())?;
            out_type
                .SetUINT64(&MF_MT_FRAME_SIZE, pack_u32_pair(width, height))
                .map_err(|e| e.to_string())?;
            out_type
                .SetUINT64(&MF_MT_FRAME_RATE, pack_u32_pair(fps, 1))
                .map_err(|e| e.to_string())?;
            out_type
                .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
                .map_err(|e| e.to_string())?;
            if codec == HwCodec::H264 {
                let _ = out_type.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_Main.0 as u32);
            }
            transform
                .SetOutputType(0, &out_type, 0)
                .map_err(|e| format!("{name}: SetOutputType failed: {e}"))?;
        }

        // Input type: NV12 progressive frames matching output dimensions/fps.
        let in_type: IMFMediaType = unsafe {
            MFCreateMediaType().map_err(|e| format!("{name}: MFCreateMediaType(in): {e}"))?
        };
        unsafe {
            in_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).map_err(|e| e.to_string())?;
            in_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12).map_err(|e| e.to_string())?;
            in_type
                .SetUINT64(&MF_MT_FRAME_SIZE, pack_u32_pair(width, height))
                .map_err(|e| e.to_string())?;
            in_type
                .SetUINT64(&MF_MT_FRAME_RATE, pack_u32_pair(fps, 1))
                .map_err(|e| e.to_string())?;
            in_type
                .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
                .map_err(|e| e.to_string())?;
            transform
                .SetInputType(0, &in_type, 0)
                .map_err(|e| format!("{name}: SetInputType(NV12) failed: {e}"))?;
        }
        if let Some(api) = &codec_api {
            apply_codec_api(api);
        }

        let (provides_samples, output_buf_size) = unsafe {
            let info = transform
                .GetOutputStreamInfo(0)
                .map_err(|e| format!("{name}: GetOutputStreamInfo failed: {e}"))?;
            let flags = info.dwFlags;
            let provides = (flags & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32)) != 0
                || (flags & (MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0 as u32)) != 0;
            (provides, info.cbSize.max(512 * 1024))
        };

        let event_gen: Option<IMFMediaEventGenerator> = if is_async {
            transform.cast().ok()
        } else {
            None
        };

        unsafe {
            transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)
                .map_err(|e| format!("{name}: BEGIN_STREAMING failed: {e}"))?;
            transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)
                .map_err(|e| format!("{name}: START_OF_STREAM failed: {e}"))?;
        }

        Ok(Self {
            transform,
            event_gen,
            codec_api,
            codec,
            name,
            fps,
            bitrate_bps,
            provides_samples,
            output_buf_size,
            cache: AnnexBCache::default(),
            seen_keyframe: false,
            pending_need_inputs: 0,
            last_emitted_ts_us: -1,
        })
    }

    pub fn set_bitrate(&mut self, new_bitrate_bps: u64) {
        let clamped = new_bitrate_bps.clamp(300_000, 30_000_000);
        let diff = clamped.abs_diff(self.bitrate_bps);
        if diff * 20 < self.bitrate_bps {
            return;
        }
        self.bitrate_bps = clamped;
        if let Some(api) = &self.codec_api {
            set_codec_api_u32(api, &CODECAPI_AVEncCommonMeanBitRate, clamped as u32);
        }
    }

    pub fn codec(&self) -> HwCodec {
        self.codec
    }

    pub fn encode_nv12(
        &mut self,
        nv12_tex: &ID3D11Texture2D,
        timestamp_us: i64,
        force_keyframe: bool,
    ) -> Result<Vec<EncodedAccessUnit>, String> {
        if force_keyframe || !self.seen_keyframe {
            if let Some(api) = &self.codec_api {
                set_codec_api_u32(api, &CODECAPI_AVEncVideoForceKeyFrame, 1);
            }
        }
        let sample: IMFSample = unsafe {
            MFCreateSample().map_err(|e| format!("MFCreateSample failed: {e}"))?
        };
        let dxgi_surface: IDXGISurface = nv12_tex
            .cast()
            .map_err(|e| format!("NV12 cast IDXGISurface failed: {e}"))?;
        let buffer = unsafe {
            MFCreateDXGISurfaceBuffer(
                &ID3D11Texture2D::IID,
                &dxgi_surface,
                0,
                false,
            )
            .map_err(|e| format!("MFCreateDXGISurfaceBuffer failed: {e}"))?
        };
        unsafe {
            sample.AddBuffer(&buffer).map_err(|e| format!("AddBuffer failed: {e}"))?;
            let hns_time = timestamp_us.saturating_mul(10);
            let hns_dur = 10_000_000i64 / i64::from(self.fps.max(1));
            let _ = sample.SetSampleTime(hns_time);
            let _ = sample.SetSampleDuration(hns_dur);
        }

        let mut out_units = Vec::new();
        if let Some(event_gen) = self.event_gen.clone() {
            let mut fed = false;
            let wait_start = std::time::Instant::now();
            let deadline = wait_start + std::time::Duration::from_millis(250);
            while std::time::Instant::now() < deadline {
                if !fed && self.pending_need_inputs > 0 {
                    unsafe {
                        self.transform
                            .ProcessInput(0, &sample, 0)
                            .map_err(|e| format!("ProcessInput(async) failed: {e}"))?;
                    }
                    self.pending_need_inputs -= 1;
                    fed = true;
                }
                match unsafe { event_gen.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
                    Ok(ev) => {
                        let ev_type = match unsafe { ev.GetType() } {
                            Ok(t) => t,
                            Err(_) => continue,
                        };
                        if ev_type == METransformNeedInput.0 as u32 {
                            self.pending_need_inputs = self.pending_need_inputs.saturating_add(1);
                        } else if ev_type == METransformHaveOutput.0 as u32 {
                            if let Some(au) = self.pull_output(timestamp_us)? {
                                out_units.push(au);
                            }
                            if fed {
                                break;
                            }
                        }
                    }
                    Err(e) => {
                        if fed && !out_units.is_empty() {
                            break;
                        }
                        if e.code().0 as u32 != 0xC00D_3E80 {
                            eprintln!("hw_encode({:?}): GetEvent err={e}", self.codec);
                            break;
                        }
                        if wait_start.elapsed() < std::time::Duration::from_micros(3000) {
                            std::thread::yield_now();
                        } else {
                            std::thread::sleep(std::time::Duration::from_millis(1));
                        }
                    }
                }
            }
            if !fed {
                eprintln!("hw_encode({:?}): timed out waiting for METransformNeedInput", self.codec);
                return Ok(out_units);
            }
            // Drain any extra events without losing METransformNeedInput credits!
            while let Ok(ev) = unsafe { event_gen.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
                match unsafe { ev.GetType() }.ok() {
                    Some(t) if t == METransformNeedInput.0 as u32 => {
                        self.pending_need_inputs = self.pending_need_inputs.saturating_add(1);
                    }
                    Some(t) if t == METransformHaveOutput.0 as u32 => {
                        if let Some(au) = self.pull_output(timestamp_us)? {
                            out_units.push(au);
                        }
                    }
                    _ => {}
                }
            }
        } else {
            unsafe {
                self.transform
                    .ProcessInput(0, &sample, 0)
                    .map_err(|e| format!("ProcessInput(sync) failed: {e}"))?;
            }
            while let Some(au) = self.pull_output(timestamp_us)? {
                out_units.push(au);
            }
        }

        Ok(out_units)
    }

    fn pull_output(&mut self, fallback_timestamp_us: i64) -> Result<Option<EncodedAccessUnit>, String> {
        let provided_sample = if !self.provides_samples {
            let s = unsafe { MFCreateSample().map_err(|e| e.to_string())? };
            let b = unsafe { MFCreateMemoryBuffer(self.output_buf_size).map_err(|e| e.to_string())? };
            unsafe {
                s.AddBuffer(&b).map_err(|e| e.to_string())?;
            }
            Some(s)
        } else {
            None
        };
        let mut out_buf = [MFT_OUTPUT_DATA_BUFFER {
            dwStreamID: 0,
            pSample: std::mem::ManuallyDrop::new(provided_sample.clone()),
            dwStatus: 0,
            pEvents: std::mem::ManuallyDrop::new(None),
        }];
        let mut status = 0u32;
        let hr = unsafe { self.transform.ProcessOutput(0, &mut out_buf, &mut status) };
        let sample_opt = unsafe { std::mem::ManuallyDrop::take(&mut out_buf[0].pSample) };
        let _events = unsafe { std::mem::ManuallyDrop::take(&mut out_buf[0].pEvents) };
        if hr.is_err() {
            return Ok(None);
        }
        let Some(sample) = sample_opt else {
            return Ok(None);
        };
        let clean_point = unsafe { sample.GetUINT32(&MFSampleExtension_CleanPoint).unwrap_or(0) != 0 };
        let raw_ts_us = unsafe {
            sample
                .GetSampleTime()
                .map(|hns| hns / 10)
                .unwrap_or(fallback_timestamp_us)
        };
        let ts_us = if self.last_emitted_ts_us >= 0 {
            raw_ts_us.max(self.last_emitted_ts_us + 1)
        } else {
            raw_ts_us.max(0)
        };
        self.last_emitted_ts_us = ts_us;
        let buf = unsafe { sample.ConvertToContiguousBuffer().map_err(|e| e.to_string())? };
        let mut raw_bytes = Vec::new();
        unsafe {
            let mut ptr = std::ptr::null_mut();
            let mut cur_len = 0u32;
            buf.Lock(&mut ptr, None, Some(&mut cur_len))
                .map_err(|e| format!("output buffer Lock failed: {e}"))?;
            if !ptr.is_null() && cur_len > 0 {
                raw_bytes.extend_from_slice(std::slice::from_raw_parts(ptr, cur_len as usize));
            }
            let _ = buf.Unlock();
        }
        if raw_bytes.is_empty() {
            return Ok(None);
        }
        let (payload, is_key) = self.cache.process(self.codec, &raw_bytes, clean_point);
        if is_key {
            self.seen_keyframe = true;
        }
        Ok(Some(EncodedAccessUnit {
            payload,
            frame_type: if is_key {
                EncodedFrameType::Key
            } else {
                EncodedFrameType::Delta
            },
            timestamp_us: ts_us,
        }))
    }
}

impl Drop for MfHardwareEncoder {
    fn drop(&mut self) {
        unsafe {
            let _ = self.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            let _ = self.transform.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
            if let Ok(shutdown) = self.transform.cast::<IMFShutdown>() {
                let _ = shutdown.Shutdown();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn annex_b_h264_caches_sps_pps_and_prepends_on_keyframe() {
        let mut cache = AnnexBCache::default();
        let sps = [0u8, 0, 0, 1, 0x67, 0x42, 0x00, 0x1F];
        let pps = [0u8, 0, 0, 1, 0x68, 0xCE, 0x38, 0x80];
        let idr = [0u8, 0, 0, 1, 0x65, 0x88, 0x84];
        let mut first = Vec::new();
        first.extend_from_slice(&sps);
        first.extend_from_slice(&pps);
        first.extend_from_slice(&idr);

        let (out1, key1) = cache.process(HwCodec::H264, &first, false);
        assert!(key1);
        assert_eq!(out1, first);

        // Subsequent IDR without SPS/PPS gets cached parameter sets prepended.
        let (out2, key2) = cache.process(HwCodec::H264, &idr, true);
        assert!(key2);
        assert_eq!(out2, first);

        // Delta frame stays untouched.
        let delta = [0u8, 0, 0, 1, 0x41, 0x9A, 0x22];
        let (out3, key3) = cache.process(HwCodec::H264, &delta, false);
        assert!(!key3);
        assert_eq!(out3, delta);
    }

    #[test]
    fn annex_b_h265_caches_vps_sps_pps_and_prepends_on_keyframe() {
        let mut cache = AnnexBCache::default();
        let vps = [0u8, 0, 0, 1, 0x40, 0x01, 0x0C];
        let sps = [0u8, 0, 0, 1, 0x42, 0x01, 0x01];
        let pps = [0u8, 0, 0, 1, 0x44, 0x01, 0xC0];
        let idr = [0u8, 0, 0, 1, 0x26, 0x01, 0xAF]; // NAL type 19
        let mut first = Vec::new();
        first.extend_from_slice(&vps);
        first.extend_from_slice(&sps);
        first.extend_from_slice(&pps);
        first.extend_from_slice(&idr);

        let (out1, key1) = cache.process(HwCodec::H265, &first, false);
        assert!(key1);
        assert_eq!(out1, first);

        let (out2, key2) = cache.process(HwCodec::H265, &idr, true);
        assert!(key2);
        assert_eq!(out2, first);
    }

    #[test]
    fn mf_hw_encoder_probes_and_encodes_h264_on_gpu() {
        let gpu = match GpuDevice::new() {
            Ok(g) => g,
            Err(e) => {
                eprintln!("skipping GPU test (no D3D11 device): {e}");
                return;
            }
        };
        let mut enc = match MfHardwareEncoder::new(&gpu, HwCodec::H264, 1280, 720, 60, 4_000_000) {
            Ok(e) => e,
            Err(e) => {
                eprintln!("skipping H264 HW MFT test: {e}");
                return;
            }
        };
        eprintln!("HW H264 encoder opened: {}", enc.name);
        let tex_desc = D3D11_TEXTURE2D_DESC {
            Width: 1280,
            Height: 720,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_NV12,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut tex = None;
        unsafe {
            gpu.device.CreateTexture2D(&tex_desc, None, Some(&mut tex)).unwrap();
        }
        let tex = tex.unwrap();
        let mut scaler = GpuColorScaler::new(&gpu.device, &gpu.context, 1280, 720, 1280, 720, 60).unwrap();
        let bgra = vec![128u8; 1280 * 720 * 4];
        let bgra_tex = scaler.upload_bgra(&gpu.device, &gpu.context, &bgra, 1280 * 4, 1280, 720).unwrap();
        let nv12_tex = scaler.convert_to_nv12(&bgra_tex).unwrap();
        let t0 = std::time::Instant::now();
        let mut total_units = 0usize;
        let mut prev_ts = -1i64;
        for i in 0..30i64 {
            let units = enc.encode_nv12(nv12_tex, i * 16_666, i == 0).unwrap();
            for u in &units {
                assert!(
                    u.timestamp_us > prev_ts,
                    "timestamps must be strictly monotonic: {} <= {}",
                    u.timestamp_us,
                    prev_ts
                );
                prev_ts = u.timestamp_us;
            }
            total_units += units.len();
        }
        eprintln!(
            "H264 30 frames ({total_units} units) encoded on GPU in {:.2} ms (monotonic ts ok)",
            t0.elapsed().as_secs_f64() * 1000.0
        );
        assert!(total_units >= 30, "HW H264 encoder should emit all 30 access units, got {total_units}");

        // Also probe H.265 and AV1 hardware MFT availability on this GPU.
        for codec in [HwCodec::H265, HwCodec::Av1] {
            match MfHardwareEncoder::new(&gpu, codec, 1280, 720, 60, 4_000_000) {
                Ok(mut e) => {
                    let units = e.encode_nv12(&tex, 0, true).unwrap_or_default();
                    eprintln!("HW {codec:?} encoder opened: {} (frame 0 units={})", e.name, units.len());
                }
                Err(err) => eprintln!("HW {codec:?} unavailable: {err}"),
            }
        }
    }
}

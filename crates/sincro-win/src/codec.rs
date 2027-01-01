use bytes::Bytes;
use sincro_protocol::VideoPreset;
use sincro_protocol::media::inspect_h264_annex_b;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum RelayProfile {
    Desktop,
    Reduced,
    Minimum,
}

impl RelayProfile {
    pub fn fps(self) -> u32 {
        match self {
            Self::Desktop => 15,
            Self::Reduced => 10,
            Self::Minimum => 8,
        }
    }

    pub fn limit(self, selected: VideoPreset) -> VideoPreset {
        match self {
            Self::Minimum => VideoPreset::Economico,
            Self::Reduced if selected != VideoPreset::Economico => VideoPreset::Leve,
            _ => selected,
        }
    }
}

#[derive(Debug, Clone)]
pub struct MftDescriptor {
    pub name: String,
    pub is_hardware: bool,
}

#[derive(Debug, Clone)]
pub struct EncodedAccessUnit {
    pub data: Bytes,
    pub is_idr: bool,
    pub has_sps_pps: bool,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone)]
pub struct DecodedRgbaFrame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[cfg(windows)]
mod imp {
    use super::*;
    use fast_image_resize::images::{Image, ImageRef};
    use fast_image_resize::{PixelType, ResizeAlg, ResizeOptions, Resizer};
    use std::collections::VecDeque;
    use std::mem::ManuallyDrop;
    use std::thread::ThreadId;
    use std::time::{Duration, Instant};
    use windows::Win32::Media::MediaFoundation::*;
    use windows::Win32::System::Com::{
        COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize,
    };
    use windows::Win32::System::Variant::VARIANT;
    use windows::core::{GUID, Interface, PWSTR};
    use yuv::{
        BufferStoreMut, YuvBiPlanarImage, YuvBiPlanarImageMut, YuvConversionMode, YuvRange,
        YuvStandardMatrix,
    };

    const MFT_TIMEOUT: Duration = Duration::from_millis(600);
    const HNS_PER_SEC: i64 = 10_000_000;

    struct MfRuntime {
        com_thread: Option<ThreadId>,
    }

    impl MfRuntime {
        fn start() -> Result<Self, String> {
            // SAFETY: Balanced with CoUninitialize / MFShutdown in Drop on the same thread.
            let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            let com_thread = hr.is_ok().then(|| std::thread::current().id());
            let mf = unsafe { MFStartup(MF_VERSION, MFSTARTUP_LITE) };
            let rt = Self { com_thread };
            mf.map_err(|e| format!("MFStartup falhou: {e}"))?;
            Ok(rt)
        }
    }

    impl Drop for MfRuntime {
        fn drop(&mut self) {
            // SAFETY: Balances successful MFStartup and CoInitializeEx from MfRuntime::start.
            unsafe {
                let _ = MFShutdown();
                if self.com_thread == Some(std::thread::current().id()) {
                    CoUninitialize();
                }
            }
        }
    }

    fn mf_pack_u64(hi: u32, lo: u32) -> u64 {
        ((hi as u64) << 32) | (lo as u64)
    }

    fn mf_unpack_u64(v: u64) -> (u32, u32) {
        ((v >> 32) as u32, (v & 0xFFFF_FFFF) as u32)
    }

    fn friendly_name(activate: &IMFActivate) -> String {
        let mut text = PWSTR::null();
        let mut len = 0u32;
        // SAFETY: String allocated by COM and freed via CoTaskMemFree.
        unsafe {
            if activate
                .GetAllocatedString(&MFT_FRIENDLY_NAME_Attribute, &mut text, &mut len)
                .is_err()
            {
                return "MFT H.264".into();
            }
            let s = text.to_string().unwrap_or_else(|_| "MFT H.264".into());
            CoTaskMemFree(Some(text.0 as *const _));
            s
        }
    }

    fn enum_mfts(
        category: GUID,
        flags: MFT_ENUM_FLAG,
        input: MFT_REGISTER_TYPE_INFO,
        output: MFT_REGISTER_TYPE_INFO,
    ) -> Result<Vec<IMFActivate>, String> {
        let mut list: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut count = 0u32;
        // SAFETY: Out pointers are valid; returned COM array is released with CoTaskMemFree.
        unsafe {
            MFTEnumEx(
                category,
                flags,
                Some(&input),
                Some(&output),
                &mut list,
                &mut count,
            )
            .map_err(|e| format!("MFTEnumEx falhou: {e}"))?;
            if list.is_null() || count == 0 {
                return Ok(Vec::new());
            }
            let items = std::slice::from_raw_parts_mut(list, count as usize)
                .iter_mut()
                .filter_map(Option::take)
                .collect();
            CoTaskMemFree(Some(list as *const _));
            Ok(items)
        }
    }

    pub fn list_h264_encoders() -> Result<Vec<MftDescriptor>, String> {
        let _rt = MfRuntime::start()?;
        let input = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: MFVideoFormat_NV12,
        };
        let output = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: MFVideoFormat_H264,
        };
        let mut out = Vec::new();
        for a in enum_mfts(
            MFT_CATEGORY_VIDEO_ENCODER,
            MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
            input,
            output,
        )? {
            out.push(MftDescriptor {
                name: friendly_name(&a),
                is_hardware: true,
            });
        }
        for a in enum_mfts(
            MFT_CATEGORY_VIDEO_ENCODER,
            MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER,
            input,
            output,
        )? {
            out.push(MftDescriptor {
                name: friendly_name(&a),
                is_hardware: false,
            });
        }
        Ok(out)
    }

    pub fn list_h264_decoders() -> Result<Vec<MftDescriptor>, String> {
        let _rt = MfRuntime::start()?;
        let input = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: MFVideoFormat_H264,
        };
        let output = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: MFVideoFormat_NV12,
        };
        let mut out = Vec::new();
        for a in enum_mfts(
            MFT_CATEGORY_VIDEO_DECODER,
            MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
            input,
            output,
        )? {
            out.push(MftDescriptor {
                name: friendly_name(&a),
                is_hardware: true,
            });
        }
        for a in enum_mfts(
            MFT_CATEGORY_VIDEO_DECODER,
            MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER,
            input,
            output,
        )? {
            out.push(MftDescriptor {
                name: friendly_name(&a),
                is_hardware: false,
            });
        }
        Ok(out)
    }

    pub struct H264Encoder {
        _activate: IMFActivate,
        transform: IMFTransform,
        events: Option<IMFMediaEventGenerator>,
        codec_api: Option<ICodecAPI>,
        name: String,
        is_hardware: bool,
        preset: VideoPreset,
        relay: Option<RelayProfile>,
        target_size: Option<(u32, u32)>,
        provides_samples: bool,
        output_size: u32,
        need_input: u32,
        pending: VecDeque<EncodedAccessUnit>,
        started: Instant,
        force_idr: bool,
        cached_sps_pps: Vec<u8>,
        resizer: Resizer,
        scaled_bgra: Vec<u8>,
        frame_index: u64,
        // Dropped last so MFShutdown runs after all COM interfaces are released.
        _runtime: MfRuntime,
    }

    // SAFETY: COM initialized as multithreaded; methods take `&mut self` (single-threaded access).
    unsafe impl Send for H264Encoder {}

    impl H264Encoder {
        pub fn new(preset: VideoPreset, allow_hardware: bool) -> Result<Self, String> {
            let runtime = MfRuntime::start()?;
            let input = MFT_REGISTER_TYPE_INFO {
                guidMajorType: MFMediaType_Video,
                guidSubtype: MFVideoFormat_NV12,
            };
            let output = MFT_REGISTER_TYPE_INFO {
                guidMajorType: MFMediaType_Video,
                guidSubtype: MFVideoFormat_H264,
            };

            let mut candidates: Vec<(IMFActivate, bool)> = Vec::new();
            if allow_hardware {
                for a in enum_mfts(
                    MFT_CATEGORY_VIDEO_ENCODER,
                    MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
                    input,
                    output,
                )? {
                    candidates.push((a, true));
                }
            }
            for a in enum_mfts(
                MFT_CATEGORY_VIDEO_ENCODER,
                MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER,
                input,
                output,
            )? {
                candidates.push((a, false));
            }

            let mut last_err = None;
            for (activate, is_hw) in candidates {
                let name = friendly_name(&activate);
                match Self::try_activate(&activate) {
                    Ok((transform, events, codec_api)) => {
                        tracing::info!(encoder = %name, hardware = is_hw, "encoder H.264 selecionado");
                        return Ok(Self {
                            _activate: activate,
                            transform,
                            events,
                            codec_api,
                            name,
                            is_hardware: is_hw,
                            preset,
                            relay: None,
                            target_size: None,
                            provides_samples: true,
                            output_size: 256 * 1024,
                            need_input: 0,
                            pending: VecDeque::new(),
                            started: Instant::now(),
                            force_idr: true,
                            cached_sps_pps: Vec::new(),
                            resizer: Resizer::new(),
                            scaled_bgra: Vec::new(),
                            frame_index: 0,
                            _runtime: runtime,
                        });
                    }
                    Err(e) => {
                        tracing::warn!(encoder = %name, hardware = is_hw, err = %e, "falha ao ativar encoder");
                        last_err = Some(e);
                    }
                }
            }

            Err(last_err
                .unwrap_or_else(|| "nenhum encoder H.264 Media Foundation disponível".into()))
        }

        fn try_activate(
            activate: &IMFActivate,
        ) -> Result<
            (
                IMFTransform,
                Option<IMFMediaEventGenerator>,
                Option<ICodecAPI>,
            ),
            String,
        > {
            // SAFETY: Valid COM activation and attribute queries.
            unsafe {
                let transform: IMFTransform = activate
                    .ActivateObject()
                    .map_err(|e| format!("ActivateObject: {e}"))?;
                let attrs = transform.GetAttributes().ok();
                let is_async = attrs
                    .as_ref()
                    .and_then(|a| a.GetUINT32(&MF_TRANSFORM_ASYNC).ok())
                    .unwrap_or(0)
                    == 1;
                let events = if is_async {
                    if let Some(a) = &attrs {
                        a.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)
                            .map_err(|e| format!("unlock async MFT: {e}"))?;
                        let _ = a.SetUINT32(&MF_LOW_LATENCY, 1);
                    }
                    Some(
                        transform
                            .cast::<IMFMediaEventGenerator>()
                            .map_err(|e| format!("IMFMediaEventGenerator: {e}"))?,
                    )
                } else {
                    if let Some(a) = &attrs {
                        let _ = a.SetUINT32(&MF_LOW_LATENCY, 1);
                    }
                    None
                };
                let codec_api = transform.cast::<ICodecAPI>().ok();
                Ok((transform, events, codec_api))
            }
        }

        pub fn name(&self) -> &str {
            &self.name
        }

        pub fn is_hardware(&self) -> bool {
            self.is_hardware
        }

        pub fn for_relay(selected: VideoPreset, profile: RelayProfile) -> Result<Self, String> {
            let mut encoder = Self::new(profile.limit(selected), true)?;
            encoder.relay = Some(profile);
            Ok(encoder)
        }

        fn fps(&self) -> u32 {
            self.relay
                .map_or(self.preset.target_fps(), RelayProfile::fps)
        }

        pub fn request_keyframe(&mut self) {
            self.force_idr = true;
        }

        pub fn cached_sps_pps(&self) -> &[u8] {
            &self.cached_sps_pps
        }

        fn try_set_codec_api(&self, guid: &GUID, val: VARIANT) -> bool {
            let Some(api) = &self.codec_api else {
                return false;
            };
            // SAFETY: COM interface and VARIANT are valid for the call.
            unsafe { api.SetValue(guid, &val) }.is_ok()
        }

        fn configure(&mut self, width: u32, height: u32) -> Result<(), String> {
            let fps = self.fps();
            let (bitrate, max_bitrate) = match self.relay {
                Some(RelayProfile::Desktop) => (600_000, 850_000),
                Some(RelayProfile::Reduced) => (320_000, 480_000),
                Some(RelayProfile::Minimum) => (180_000, 250_000),
                None => (
                    self.preset.target_bitrate_bps(),
                    self.preset.max_bitrate_bps(),
                ),
            };

            // Rate control before output media type helps NVIDIA/AMD drivers honor VBR cleanly.
            let modes = [
                eAVEncCommonRateControlMode_LowDelayVBR,
                eAVEncCommonRateControlMode_PeakConstrainedVBR,
                eAVEncCommonRateControlMode_CBR,
            ];
            for mode in modes {
                if self.try_set_codec_api(
                    &CODECAPI_AVEncCommonRateControlMode,
                    VARIANT::from(mode.0 as u32),
                ) {
                    break;
                }
            }
            let _ =
                self.try_set_codec_api(&CODECAPI_AVEncCommonMeanBitRate, VARIANT::from(bitrate));
            let _ =
                self.try_set_codec_api(&CODECAPI_AVEncCommonMaxBitRate, VARIANT::from(max_bitrate));
            let _ = self.try_set_codec_api(&CODECAPI_AVEncCommonLowLatency, VARIANT::from(true));
            let _ =
                self.try_set_codec_api(&CODECAPI_AVEncMPVDefaultBPictureCount, VARIANT::from(0u32));
            let _ =
                self.try_set_codec_api(&CODECAPI_AVEncMPVGOPSize, VARIANT::from((fps * 2).max(15)));

            // SAFETY: Valid Media Foundation type creation and configuration.
            unsafe {
                let out_type = MFCreateMediaType().map_err(|e| e.to_string())?;
                out_type
                    .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                    .map_err(|e| e.to_string())?;
                out_type
                    .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)
                    .map_err(|e| e.to_string())?;
                out_type
                    .SetUINT32(&MF_MT_AVG_BITRATE, bitrate)
                    .map_err(|e| e.to_string())?;
                out_type
                    .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
                    .map_err(|e| e.to_string())?;
                out_type
                    .SetUINT64(&MF_MT_FRAME_SIZE, mf_pack_u64(width, height))
                    .map_err(|e| e.to_string())?;
                out_type
                    .SetUINT64(&MF_MT_FRAME_RATE, mf_pack_u64(fps, 1))
                    .map_err(|e| e.to_string())?;
                out_type
                    .SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, mf_pack_u64(1, 1))
                    .map_err(|e| e.to_string())?;
                // Main profile (77) for broad compatibility across Intel/AMD/NVIDIA.
                let _ = out_type.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_Main.0 as u32);
                self.transform
                    .SetOutputType(0, &out_type, 0)
                    .map_err(|e| format!("SetOutputType H.264 ({width}x{height}): {e}"))?;

                let in_type = MFCreateMediaType().map_err(|e| e.to_string())?;
                in_type
                    .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                    .map_err(|e| e.to_string())?;
                in_type
                    .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)
                    .map_err(|e| e.to_string())?;
                in_type
                    .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
                    .map_err(|e| e.to_string())?;
                in_type
                    .SetUINT64(&MF_MT_FRAME_SIZE, mf_pack_u64(width, height))
                    .map_err(|e| e.to_string())?;
                in_type
                    .SetUINT64(&MF_MT_FRAME_RATE, mf_pack_u64(fps, 1))
                    .map_err(|e| e.to_string())?;
                in_type
                    .SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, mf_pack_u64(1, 1))
                    .map_err(|e| e.to_string())?;
                self.transform
                    .SetInputType(0, &in_type, 0)
                    .map_err(|e| format!("SetInputType NV12 ({width}x{height}): {e}"))?;

                self.refresh_output_stream_info()?;
                self.transform
                    .ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)
                    .map_err(|e| format!("BEGIN_STREAMING: {e}"))?;
                self.transform
                    .ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)
                    .map_err(|e| format!("START_OF_STREAM: {e}"))?;
            }
            self.target_size = Some((width, height));
            Ok(())
        }

        fn refresh_output_stream_info(&mut self) -> Result<(), String> {
            // SAFETY: Valid COM call on initialized IMFTransform.
            let info = unsafe {
                self.transform
                    .GetOutputStreamInfo(0)
                    .map_err(|e| format!("GetOutputStreamInfo: {e}"))?
            };
            let flags = info.dwFlags;
            self.provides_samples = (flags
                & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32
                    | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0 as u32))
                != 0;
            self.output_size = info.cbSize.max(512 * 1024);
            Ok(())
        }

        fn make_nv12_sample(
            &self,
            bgra: &[u8],
            width: u32,
            height: u32,
        ) -> Result<IMFSample, String> {
            let (w, h) = (width as usize, height as usize);
            let len = w * h * 3 / 2;
            // SAFETY: Buffer locked for exact `len` bytes and unlocked before returning.
            unsafe {
                let buffer = MFCreateMemoryBuffer(len as u32).map_err(|e| e.to_string())?;
                let mut ptr = std::ptr::null_mut();
                let mut max_len = 0u32;
                buffer
                    .Lock(&mut ptr, Some(&mut max_len), None)
                    .map_err(|e| e.to_string())?;
                if (max_len as usize) < len {
                    let _ = buffer.Unlock();
                    return Err("buffer NV12 menor que o esperado".into());
                }
                let slice = std::slice::from_raw_parts_mut(ptr, len);
                let (y, uv) = slice.split_at_mut(w * h);
                let mut nv12 = YuvBiPlanarImageMut {
                    y_plane: BufferStoreMut::Borrowed(y),
                    y_stride: width,
                    uv_plane: BufferStoreMut::Borrowed(uv),
                    uv_stride: width,
                    width,
                    height,
                };
                let conv = yuv::bgra_to_yuv_nv12(
                    &mut nv12,
                    &bgra[..w * h * 4],
                    width * 4,
                    YuvRange::Limited,
                    YuvStandardMatrix::Bt601,
                    YuvConversionMode::Balanced,
                );
                buffer.Unlock().map_err(|e| e.to_string())?;
                conv.map_err(|e| format!("BGRA->NV12: {e:?}"))?;
                buffer
                    .SetCurrentLength(len as u32)
                    .map_err(|e| e.to_string())?;

                let sample = MFCreateSample().map_err(|e| e.to_string())?;
                sample.AddBuffer(&buffer).map_err(|e| e.to_string())?;
                let elapsed = self.started.elapsed();
                let hns = (elapsed.as_nanos() / 100) as i64;
                sample.SetSampleTime(hns).map_err(|e| e.to_string())?;
                sample
                    .SetSampleDuration(HNS_PER_SEC / i64::from(self.fps().max(1)))
                    .map_err(|e| e.to_string())?;
                Ok(sample)
            }
        }

        fn prepare_scaled_bgra(
            &mut self,
            bgra: &[u8],
            src_w: u32,
            src_h: u32,
            dst_w: u32,
            dst_h: u32,
        ) -> Result<(), String> {
            let src_img =
                ImageRef::new(src_w, src_h, bgra, PixelType::U8x4).map_err(|e| e.to_string())?;
            let needed = (dst_w as usize) * (dst_h as usize) * 4;
            if self.scaled_bgra.len() != needed {
                self.scaled_bgra.resize(needed, 0);
            }
            let mut dst_img =
                Image::from_slice_u8(dst_w, dst_h, &mut self.scaled_bgra, PixelType::U8x4)
                    .map_err(|e| e.to_string())?;
            let opts = ResizeOptions::new()
                .use_alpha(false)
                .resize_alg(ResizeAlg::Convolution(
                    fast_image_resize::FilterType::Bilinear,
                ));
            self.resizer
                .resize(&src_img, &mut dst_img, Some(&opts))
                .map_err(|e| e.to_string())?;
            Ok(())
        }

        /// Preview the exact input after scaling, before compression.
        pub fn preview_bgra<'a>(&'a self, frame: &'a crate::CapturedFrame) -> (u32, u32, &'a [u8]) {
            let (w, h) = self.preset.fit_even_dimensions(frame.width, frame.height);
            if (w, h) == (frame.width, frame.height) {
                (w, h, &frame.bgra)
            } else {
                (w, h, &self.scaled_bgra)
            }
        }

        pub fn encode_bgra(
            &mut self,
            bgra: &[u8],
            src_w: u32,
            src_h: u32,
        ) -> Result<Vec<EncodedAccessUnit>, String> {
            let (dst_w, dst_h) = self.preset.fit_even_dimensions(src_w, src_h);
            if self.target_size != Some((dst_w, dst_h)) {
                if self.target_size.is_some() {
                    // Reconfigure cleanly for new source dimensions.
                    unsafe {
                        let _ = self.transform.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
                    }
                    self.need_input = 0;
                    self.pending.clear();
                }
                self.configure(dst_w, dst_h)?;
            }

            if self.force_idr || self.frame_index.is_multiple_of((self.fps() * 2) as u64) {
                let _ =
                    self.try_set_codec_api(&CODECAPI_AVEncVideoForceKeyFrame, VARIANT::from(1u32));
                self.force_idr = false;
            }
            self.frame_index += 1;

            let sample = if src_w == dst_w && src_h == dst_h {
                self.make_nv12_sample(bgra, dst_w, dst_h)?
            } else {
                self.prepare_scaled_bgra(bgra, src_w, src_h, dst_w, dst_h)?;
                self.make_nv12_sample(&self.scaled_bgra, dst_w, dst_h)?
            };

            let deadline = Instant::now() + MFT_TIMEOUT;
            if self.events.is_some() {
                // Async hardware MFT loop.
                while self.need_input == 0 {
                    match self.poll_async_event(deadline)? {
                        ev if ev == METransformNeedInput.0 as u32 => self.need_input += 1,
                        ev if ev == METransformHaveOutput.0 as u32 => {
                            if let Some(au) = self.pull_output(dst_w, dst_h)? {
                                self.pending.push_back(au);
                            }
                        }
                        _ => {}
                    }
                }
                self.need_input -= 1;
                // SAFETY: Valid COM ProcessInput call.
                unsafe {
                    self.transform
                        .ProcessInput(0, &sample, 0)
                        .map_err(|e| format!("ProcessInput (async): {e}"))?;
                }
                // Drain ready outputs without blocking unnecessarily.
                while let Some(ev) = self.try_poll_event_nonblocking()? {
                    if ev == METransformNeedInput.0 as u32 {
                        self.need_input += 1;
                    } else if ev == METransformHaveOutput.0 as u32
                        && let Some(au) = self.pull_output(dst_w, dst_h)?
                    {
                        self.pending.push_back(au);
                    }
                }
                // On the first couple frames, wait briefly for an output event so latency stays low.
                if self.pending.is_empty() && self.need_input == 0 {
                    let short_deadline = Instant::now() + Duration::from_millis(80);
                    while Instant::now() < short_deadline {
                        match self.try_poll_event_nonblocking()? {
                            Some(ev) if ev == METransformHaveOutput.0 as u32 => {
                                if let Some(au) = self.pull_output(dst_w, dst_h)? {
                                    self.pending.push_back(au);
                                    break;
                                }
                            }
                            Some(ev) if ev == METransformNeedInput.0 as u32 => {
                                self.need_input += 1;
                                break;
                            }
                            Some(_) => {}
                            None => std::thread::sleep(Duration::from_micros(250)),
                        }
                    }
                }
            } else {
                // Sync software MFT path.
                // SAFETY: Valid COM ProcessInput call.
                unsafe {
                    self.transform
                        .ProcessInput(0, &sample, 0)
                        .map_err(|e| format!("ProcessInput (sync): {e}"))?;
                }
                while let Some(au) = self.pull_output(dst_w, dst_h)? {
                    self.pending.push_back(au);
                }
            }

            Ok(self.pending.drain(..).collect())
        }

        fn poll_async_event(&self, deadline: Instant) -> Result<u32, String> {
            let events = self.events.as_ref().ok_or("sem event generator")?;
            loop {
                match unsafe { events.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
                    Ok(ev) => {
                        let (kind, status) = unsafe {
                            (
                                ev.GetType().map_err(|e| e.to_string())?,
                                ev.GetStatus().map_err(|e| e.to_string())?,
                            )
                        };
                        if kind == MEError.0 as u32 || status.is_err() {
                            return Err(format!(
                                "erro no encoder H.264: {}",
                                windows::core::Error::from(status)
                            ));
                        }
                        return Ok(kind);
                    }
                    Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => {
                        if Instant::now() >= deadline {
                            return Err("timeout aguardando encoder H.264".into());
                        }
                        std::thread::sleep(Duration::from_micros(250));
                    }
                    Err(e) => return Err(format!("GetEvent: {e}")),
                }
            }
        }

        fn try_poll_event_nonblocking(&self) -> Result<Option<u32>, String> {
            let Some(events) = &self.events else {
                return Ok(None);
            };
            match unsafe { events.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
                Ok(ev) => {
                    let (kind, status) = unsafe {
                        (
                            ev.GetType().map_err(|e| e.to_string())?,
                            ev.GetStatus().map_err(|e| e.to_string())?,
                        )
                    };
                    if kind == MEError.0 as u32 || status.is_err() {
                        return Err(format!(
                            "erro no encoder H.264: {}",
                            windows::core::Error::from(status)
                        ));
                    }
                    Ok(Some(kind))
                }
                Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => Ok(None),
                Err(e) => Err(format!("GetEvent: {e}")),
            }
        }

        fn pull_output(
            &mut self,
            width: u32,
            height: u32,
        ) -> Result<Option<EncodedAccessUnit>, String> {
            loop {
                // SAFETY: Output sample pointers are wrapped in ManuallyDrop and reclaimed right after ProcessOutput.
                let (res, sample_opt) = unsafe {
                    let offered = if self.provides_samples {
                        None
                    } else {
                        let s = MFCreateSample().map_err(|e| e.to_string())?;
                        let b =
                            MFCreateMemoryBuffer(self.output_size).map_err(|e| e.to_string())?;
                        s.AddBuffer(&b).map_err(|e| e.to_string())?;
                        Some(s)
                    };
                    let mut out_buf = MFT_OUTPUT_DATA_BUFFER {
                        dwStreamID: 0,
                        pSample: ManuallyDrop::new(offered),
                        dwStatus: 0,
                        pEvents: ManuallyDrop::new(None),
                    };
                    let mut status = 0u32;
                    let res = self.transform.ProcessOutput(
                        0,
                        std::slice::from_mut(&mut out_buf),
                        &mut status,
                    );
                    let _ = ManuallyDrop::into_inner(out_buf.pEvents);
                    (res, ManuallyDrop::into_inner(out_buf.pSample))
                };
                match res {
                    Ok(()) => {
                        let Some(sample) = sample_opt else {
                            return Ok(None);
                        };
                        let raw = copy_sample_bytes(&sample)?;
                        let (is_idr, has_sps_pps) = inspect_h264_annex_b(&raw);
                        if has_sps_pps {
                            self.cached_sps_pps = extract_parameter_sets(&raw);
                        }
                        let final_bytes =
                            if is_idr && !has_sps_pps && !self.cached_sps_pps.is_empty() {
                                let mut combined =
                                    Vec::with_capacity(self.cached_sps_pps.len() + raw.len());
                                combined.extend_from_slice(&self.cached_sps_pps);
                                combined.extend_from_slice(&raw);
                                Bytes::from(combined)
                            } else {
                                Bytes::from(raw)
                            };
                        return Ok(Some(EncodedAccessUnit {
                            data: final_bytes,
                            is_idr,
                            has_sps_pps: has_sps_pps || !self.cached_sps_pps.is_empty(),
                            width,
                            height,
                        }));
                    }
                    Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(None),
                    Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                        unsafe {
                            let t = self
                                .transform
                                .GetOutputAvailableType(0, 0)
                                .map_err(|e| e.to_string())?;
                            self.transform
                                .SetOutputType(0, &t, 0)
                                .map_err(|e| e.to_string())?;
                        }
                        self.refresh_output_stream_info()?;
                    }
                    Err(e) => return Err(format!("ProcessOutput encoder: {e}")),
                }
            }
        }
    }

    pub struct H264Decoder {
        _activate: IMFActivate,
        transform: IMFTransform,
        name: String,
        is_hardware: bool,
        width: u32,
        height: u32,
        coded_height: u32,
        stride: u32,
        provides_samples: bool,
        output_size: u32,
        _runtime: MfRuntime,
    }

    // SAFETY: Multithreaded COM + `&mut self` ownership.
    unsafe impl Send for H264Decoder {}

    impl H264Decoder {
        pub fn new() -> Result<Self, String> {
            let runtime = MfRuntime::start()?;
            let input = MFT_REGISTER_TYPE_INFO {
                guidMajorType: MFMediaType_Video,
                guidSubtype: MFVideoFormat_H264,
            };
            let output = MFT_REGISTER_TYPE_INFO {
                guidMajorType: MFMediaType_Video,
                guidSubtype: MFVideoFormat_NV12,
            };

            // Sync Microsoft H.264 decoder MFT uses DXVA/CPU seamlessly and doesn't require D3D11 device manager
            // to deliver CPU-readable NV12 samples; we still inspect hardware decoders first and record mode.
            let mut candidates: Vec<(IMFActivate, bool)> = Vec::new();
            for a in enum_mfts(
                MFT_CATEGORY_VIDEO_DECODER,
                MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER,
                input,
                output,
            )? {
                candidates.push((a, false));
            }
            for a in enum_mfts(
                MFT_CATEGORY_VIDEO_DECODER,
                MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
                input,
                output,
            )? {
                candidates.push((a, true));
            }

            let mut last_err = None;
            for (activate, is_hw) in candidates {
                let name = friendly_name(&activate);
                match Self::try_init(activate, is_hw, name.clone()) {
                    Ok((act, transform, provides_samples, output_size)) => {
                        tracing::info!(decoder = %name, hardware = is_hw, "decoder H.264 pronto");
                        return Ok(Self {
                            _activate: act,
                            transform,
                            name,
                            is_hardware: is_hw,
                            width: 0,
                            height: 0,
                            coded_height: 0,
                            stride: 0,
                            provides_samples,
                            output_size,
                            _runtime: runtime,
                        });
                    }
                    Err(e) => last_err = Some(e),
                }
            }
            Err(last_err
                .unwrap_or_else(|| "nenhum decoder H.264 Media Foundation disponível".into()))
        }

        fn try_init(
            activate: IMFActivate,
            _is_hw: bool,
            _name: String,
        ) -> Result<(IMFActivate, IMFTransform, bool, u32), String> {
            // SAFETY: Valid COM activation and type negotiation.
            unsafe {
                let transform: IMFTransform = activate
                    .ActivateObject()
                    .map_err(|e| format!("ActivateObject decoder: {e}"))?;
                if let Ok(attrs) = transform.GetAttributes() {
                    if attrs.GetUINT32(&MF_TRANSFORM_ASYNC).unwrap_or(0) == 1 {
                        let _ = attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1);
                    }
                    let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);
                }

                let in_type = MFCreateMediaType().map_err(|e| e.to_string())?;
                in_type
                    .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                    .map_err(|e| e.to_string())?;
                in_type
                    .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)
                    .map_err(|e| e.to_string())?;
                transform
                    .SetInputType(0, &in_type, 0)
                    .map_err(|e| format!("decoder SetInputType H.264: {e}"))?;

                set_nv12_output_type(&transform)?;
                let info = transform
                    .GetOutputStreamInfo(0)
                    .map_err(|e| e.to_string())?;
                let provides_samples = (info.dwFlags
                    & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32
                        | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0 as u32))
                    != 0;
                let output_size = info.cbSize.max(4 * 1024 * 1024);

                transform
                    .ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)
                    .map_err(|e| e.to_string())?;
                transform
                    .ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)
                    .map_err(|e| e.to_string())?;
                Ok((activate, transform, provides_samples, output_size))
            }
        }

        pub fn name(&self) -> &str {
            &self.name
        }

        pub fn is_hardware(&self) -> bool {
            self.is_hardware
        }

        pub fn flush(&mut self) {
            // SAFETY: Valid COM ProcessMessage.
            unsafe {
                let _ = self.transform.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
            }
        }

        pub fn decode_annex_b(
            &mut self,
            access_unit: &[u8],
        ) -> Result<Vec<DecodedRgbaFrame>, String> {
            if access_unit.is_empty() {
                return Ok(Vec::new());
            }
            // SAFETY: Copies Annex B bytes into MF memory buffer and submits to decoder.
            unsafe {
                let buf =
                    MFCreateMemoryBuffer(access_unit.len() as u32).map_err(|e| e.to_string())?;
                let mut ptr = std::ptr::null_mut();
                buf.Lock(&mut ptr, None, None).map_err(|e| e.to_string())?;
                std::ptr::copy_nonoverlapping(access_unit.as_ptr(), ptr, access_unit.len());
                buf.Unlock().map_err(|e| e.to_string())?;
                buf.SetCurrentLength(access_unit.len() as u32)
                    .map_err(|e| e.to_string())?;

                let sample = MFCreateSample().map_err(|e| e.to_string())?;
                sample.AddBuffer(&buf).map_err(|e| e.to_string())?;

                let input_res = self.transform.ProcessInput(0, &sample, 0);
                if let Err(e) = input_res
                    && e.code() != MF_E_NOTACCEPTING
                {
                    return Err(format!("decoder ProcessInput: {e}"));
                }
            }

            let mut frames = Vec::new();
            loop {
                let (res, sample_opt) = unsafe {
                    let offered = if self.provides_samples {
                        None
                    } else {
                        let s = MFCreateSample().map_err(|e| e.to_string())?;
                        let b =
                            MFCreateMemoryBuffer(self.output_size).map_err(|e| e.to_string())?;
                        s.AddBuffer(&b).map_err(|e| e.to_string())?;
                        Some(s)
                    };
                    let mut out_buf = MFT_OUTPUT_DATA_BUFFER {
                        dwStreamID: 0,
                        pSample: ManuallyDrop::new(offered),
                        dwStatus: 0,
                        pEvents: ManuallyDrop::new(None),
                    };
                    let mut status = 0u32;
                    let res = self.transform.ProcessOutput(
                        0,
                        std::slice::from_mut(&mut out_buf),
                        &mut status,
                    );
                    let _ = ManuallyDrop::into_inner(out_buf.pEvents);
                    (res, ManuallyDrop::into_inner(out_buf.pSample))
                };

                match res {
                    Ok(()) => {
                        if let Some(sample) = sample_opt {
                            if self.width == 0 || self.height == 0 {
                                self.update_output_dimensions()?;
                            }
                            if let Some(frame) = self.nv12_sample_to_rgba(&sample)? {
                                frames.push(frame);
                            }
                        }
                    }
                    Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => break,
                    Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                        unsafe {
                            set_nv12_output_type(&self.transform)?;
                            let info = self
                                .transform
                                .GetOutputStreamInfo(0)
                                .map_err(|e| e.to_string())?;
                            self.provides_samples = (info.dwFlags
                                & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32
                                    | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0 as u32))
                                != 0;
                            self.output_size = info.cbSize.max(4 * 1024 * 1024);
                        }
                        self.update_output_dimensions()?;
                    }
                    Err(e) => return Err(format!("decoder ProcessOutput: {e}")),
                }
            }
            Ok(frames)
        }

        fn update_output_dimensions(&mut self) -> Result<(), String> {
            // SAFETY: Valid COM call to inspect negotiated NV12 output dimensions.
            unsafe {
                let mt = self
                    .transform
                    .GetOutputCurrentType(0)
                    .map_err(|e| e.to_string())?;
                let packed = mt.GetUINT64(&MF_MT_FRAME_SIZE).map_err(|e| e.to_string())?;
                let (w, h) = mf_unpack_u64(packed);
                let stride = mt
                    .GetUINT32(&MF_MT_DEFAULT_STRIDE)
                    .ok()
                    .map(|v| (v as i32).unsigned_abs())
                    .unwrap_or(w);
                self.width = w;
                self.height = h;
                self.stride = stride.max(w);
                self.coded_height = h;
                // MFVideoArea has two fixed-point offsets followed by a SIZE. WGC uses a zero origin.
                let mut area = [0u8; 16];
                for key in [MF_MT_MINIMUM_DISPLAY_APERTURE, MF_MT_GEOMETRIC_APERTURE] {
                    let mut size = 0;
                    if mt.GetBlob(&key, &mut area, Some(&mut size)).is_ok()
                        && size == 16
                        && area[..8] == [0; 8]
                    {
                        let visible_w = u32::from_le_bytes([area[8], area[9], area[10], area[11]]);
                        let visible_h =
                            u32::from_le_bytes([area[12], area[13], area[14], area[15]]);
                        if (1..=w).contains(&visible_w)
                            && (1..=h).contains(&visible_h)
                            && visible_w % 2 == 0
                            && visible_h % 2 == 0
                        {
                            self.width = visible_w;
                            self.height = visible_h;
                            break;
                        }
                    }
                }
            }
            Ok(())
        }

        fn nv12_sample_to_rgba(
            &self,
            sample: &IMFSample,
        ) -> Result<Option<DecodedRgbaFrame>, String> {
            let (w, h) = (self.width, self.height);
            if w == 0 || h == 0 {
                return Ok(None);
            }
            let nv12 = copy_sample_bytes(sample)?;
            let stride = self.stride.max(w) as usize;
            // UV starts after the padded luma plane, even for cropped output.
            let y_plane_size = stride * (self.coded_height as usize);
            let uv_plane_size = stride * ((h as usize) / 2);
            if nv12.len() < y_plane_size + uv_plane_size {
                return Ok(None);
            }
            let (y, rest) = nv12.split_at(y_plane_size);
            let uv = &rest[..uv_plane_size];

            let img = YuvBiPlanarImage {
                y_plane: y,
                y_stride: stride as u32,
                uv_plane: uv,
                uv_stride: stride as u32,
                width: w,
                height: h,
            };
            let mut rgba = vec![0u8; (w as usize) * (h as usize) * 4];
            yuv::yuv_nv12_to_rgba(
                &img,
                &mut rgba,
                w * 4,
                YuvRange::Limited,
                YuvStandardMatrix::Bt601,
                YuvConversionMode::Balanced,
            )
            .map_err(|e| format!("NV12->RGBA: {e:?}"))?;

            Ok(Some(DecodedRgbaFrame {
                width: w,
                height: h,
                rgba,
            }))
        }
    }

    unsafe fn set_nv12_output_type(transform: &IMFTransform) -> Result<(), String> {
        let mut idx = 0u32;
        loop {
            let mt = match unsafe { transform.GetOutputAvailableType(0, idx) } {
                Ok(t) => t,
                Err(_) => break,
            };
            idx += 1;
            if let Ok(sub) = unsafe { mt.GetGUID(&MF_MT_SUBTYPE) }
                && sub == MFVideoFormat_NV12
            {
                unsafe { transform.SetOutputType(0, &mt, 0) }
                    .map_err(|e| format!("SetOutputType NV12: {e}"))?;
                return Ok(());
            }
        }
        Err("decoder não ofereceu saída NV12".into())
    }

    fn copy_sample_bytes(sample: &IMFSample) -> Result<Vec<u8>, String> {
        // SAFETY: Locks contiguous MF media buffer, copies bytes, and immediately unlocks.
        unsafe {
            let buf = sample
                .ConvertToContiguousBuffer()
                .map_err(|e| format!("ConvertToContiguousBuffer: {e}"))?;
            let mut ptr = std::ptr::null_mut();
            let mut current_len = 0u32;
            buf.Lock(&mut ptr, None, Some(&mut current_len))
                .map_err(|e| e.to_string())?;
            let bytes = std::slice::from_raw_parts(ptr, current_len as usize).to_vec();
            buf.Unlock().map_err(|e| e.to_string())?;
            Ok(bytes)
        }
    }

    /// Extracts SPS (NAL 7) and PPS (NAL 8) Annex B units from an encoded access unit.
    fn extract_parameter_sets(data: &[u8]) -> Vec<u8> {
        let mut starts = Vec::new();
        let mut i = 0;
        while i + 3 < data.len() {
            if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
                starts.push((i, 3));
                i += 3;
            } else if i + 4 < data.len()
                && data[i] == 0
                && data[i + 1] == 0
                && data[i + 2] == 0
                && data[i + 3] == 1
            {
                starts.push((i, 4));
                i += 4;
            } else {
                i += 1;
            }
        }
        let mut out = Vec::new();
        for idx in 0..starts.len() {
            let (pos, sc_len) = starts[idx];
            let end = starts.get(idx + 1).map(|(p, _)| *p).unwrap_or(data.len());
            if pos + sc_len < end {
                let nal_type = data[pos + sc_len] & 0x1F;
                if nal_type == 7 || nal_type == 8 {
                    out.extend_from_slice(&data[pos..end]);
                }
            }
        }
        out
    }
}

#[cfg(windows)]
pub use imp::{H264Decoder, H264Encoder, list_h264_decoders, list_h264_encoders};

#[cfg(not(windows))]
pub fn list_h264_encoders() -> Result<Vec<MftDescriptor>, String> {
    Ok(Vec::new())
}
#[cfg(not(windows))]
pub fn list_h264_decoders() -> Result<Vec<MftDescriptor>, String> {
    Ok(Vec::new())
}
#[cfg(not(windows))]
pub struct H264Encoder;
#[cfg(not(windows))]
impl H264Encoder {
    pub fn new(_: VideoPreset, _: bool) -> Result<Self, String> {
        Err("Media Foundation só está disponível no Windows".into())
    }
    pub fn name(&self) -> &str {
        ""
    }
    pub fn is_hardware(&self) -> bool {
        false
    }
    pub fn for_relay(selected: VideoPreset, profile: RelayProfile) -> Result<Self, String> {
        Self::new(profile.limit(selected), true)
    }
    pub fn request_keyframe(&mut self) {}
    pub fn cached_sps_pps(&self) -> &[u8] {
        &[]
    }
    pub fn encode_bgra(
        &mut self,
        _: &[u8],
        _: u32,
        _: u32,
    ) -> Result<Vec<EncodedAccessUnit>, String> {
        Err("indisponível".into())
    }
}
#[cfg(not(windows))]
pub struct H264Decoder;
#[cfg(not(windows))]
impl H264Decoder {
    pub fn new() -> Result<Self, String> {
        Err("Media Foundation só está disponível no Windows".into())
    }
    pub fn name(&self) -> &str {
        ""
    }
    pub fn is_hardware(&self) -> bool {
        false
    }
    pub fn flush(&mut self) {}
    pub fn decode_annex_b(&mut self, _: &[u8]) -> Result<Vec<DecodedRgbaFrame>, String> {
        Err("indisponível".into())
    }
}

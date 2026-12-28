use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceKind {
    Monitor,
    Window,
}

#[derive(Debug, Clone)]
pub struct CaptureSource {
    pub kind: SourceKind,
    pub handle: usize,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub is_primary: bool,
}

#[derive(Debug, Clone)]
pub struct CapturedFrame {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
    pub captured_at: Instant,
}

/// Bounded latest-frame handoff slot (size 1). Never accumulates old capture frames.
#[derive(Default)]
pub struct LatestFrameSlot {
    frame: Mutex<Option<CapturedFrame>>,
    ready: std::sync::Condvar,
    closed: AtomicBool,
    close_reason: Mutex<Option<String>>,
}

impl LatestFrameSlot {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn put(&self, frame: CapturedFrame) {
        if let Ok(mut guard) = self.frame.lock() {
            *guard = Some(frame);
            self.ready.notify_one();
        }
    }

    pub fn wait_frame(&self, timeout: Duration) -> Option<CapturedFrame> {
        let guard = self.frame.lock().ok()?;
        let (mut guard, _) = self
            .ready
            .wait_timeout_while(guard, timeout, |frame| frame.is_none() && !self.is_closed())
            .ok()?;
        guard.take()
    }

    pub fn take(&self) -> Option<CapturedFrame> {
        self.frame.lock().ok().and_then(|mut g| g.take())
    }

    pub fn mark_closed(&self, reason: String) {
        if let Ok(mut g) = self.close_reason.lock() {
            *g = Some(reason);
        }
        self.closed.store(true, Ordering::Release);
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    pub fn close_reason(&self) -> Option<String> {
        self.close_reason.lock().ok().and_then(|g| g.clone())
    }
}

#[cfg(windows)]
mod imp {
    use super::*;
    use windows_capture::capture::{CaptureControl, Context, GraphicsCaptureApiHandler};
    use windows_capture::frame::Frame as WcFrame;
    use windows_capture::graphics_capture_api::{GraphicsCaptureApi, InternalCaptureControl};
    use windows_capture::monitor::Monitor;
    use windows_capture::settings::{
        ColorFormat, CursorCaptureSettings, DirtyRegionSettings, DrawBorderSettings,
        MinimumUpdateIntervalSettings, SecondaryWindowSettings, Settings,
    };
    use windows_capture::window::Window;

    // WGC timestamps use 100 ns ticks. Keep fractional refresh periods across callbacks.
    struct Cadence {
        next: i64,
        period: i64,
    }
    impl Cadence {
        fn new(fps: u32) -> Self {
            Self {
                next: 0,
                period: 10_000_000 / i64::from(fps.clamp(1, 60)),
            }
        }
        fn accept(&mut self, now: i64) -> bool {
            if now + 5000 < self.next {
                return false;
            }
            if self.next == 0 || now - self.next >= self.period {
                self.next = now;
            }
            self.next += self.period;
            true
        }
    }
    #[test]
    fn high_refresh_does_not_quantize_60_to_48() {
        let mut last = -160000;
        let old = (0..144)
            .filter(|i| {
                let t = i * 10_000_000 / 144;
                if t - last < 160000 {
                    return false;
                }
                last = t;
                true
            })
            .count();
        assert_eq!(old, 48);
        for hz in [60, 75, 120, 144, 165, 240] {
            for fps in [20, 30, 60] {
                let mut cadence = Cadence::new(fps);
                let count = (0..hz * 10)
                    .filter(|i| cadence.accept(i * 10_000_000 / hz))
                    .count();
                assert_eq!(count, fps as usize * 10);
            }
        }
    }
    struct WgcHandler {
        cadence: Cadence,
        slot: Arc<LatestFrameSlot>,
    }

    impl GraphicsCaptureApiHandler for WgcHandler {
        type Flags = (Arc<LatestFrameSlot>, u32);
        type Error = String;

        fn new(ctx: Context<Self::Flags>) -> Result<Self, Self::Error> {
            Ok(Self {
                slot: ctx.flags.0,
                cadence: Cadence::new(ctx.flags.1),
            })
        }

        fn on_frame_arrived(
            &mut self,
            frame: &mut WcFrame,
            _control: InternalCaptureControl,
        ) -> Result<(), Self::Error> {
            if !self
                .cadence
                .accept(frame.timestamp().map_err(|e| e.to_string())?.Duration)
            {
                return Ok(());
            }
            let mut buffer = frame.buffer().map_err(|e| e.to_string())?;
            let width = buffer.width();
            let height = buffer.height();
            if width == 0 || height == 0 {
                return Ok(());
            }
            let expected = (width as usize) * (height as usize) * 4;
            let bgra = if buffer.has_padding() {
                let mut packed = Vec::with_capacity(expected);
                let _ = buffer.as_nopadding_buffer(&mut packed);
                packed.truncate(expected);
                packed
            } else {
                let raw = buffer.as_raw_buffer();
                if raw.len() >= expected {
                    raw[..expected].to_vec()
                } else {
                    return Ok(());
                }
            };
            self.slot.put(CapturedFrame {
                width,
                height,
                bgra,
                captured_at: Instant::now(),
            });
            Ok(())
        }

        fn on_closed(&mut self) -> Result<(), Self::Error> {
            self.slot
                .mark_closed("A janela ou monitor selecionado foi fechado/desconectado".into());
            Ok(())
        }
    }

    pub struct CaptureSession {
        control: Option<CaptureControl<WgcHandler, String>>,
        slot: Arc<LatestFrameSlot>,
    }

    impl CaptureSession {
        pub fn list_sources() -> Result<Vec<CaptureSource>, String> {
            if !GraphicsCaptureApi::is_supported().unwrap_or(false) {
                return Err("Windows Graphics Capture não é suportado nesta máquina".into());
            }
            let mut out = Vec::new();
            let primary = Monitor::primary().ok();
            for (idx, m) in Monitor::enumerate()
                .map_err(|e| e.to_string())?
                .into_iter()
                .enumerate()
            {
                let width = m.width().unwrap_or(0);
                let height = m.height().unwrap_or(0);
                let is_primary = primary.as_ref().is_some_and(|p| p == &m);
                let dev = m.device_string().unwrap_or_default();
                let name = if dev.is_empty() {
                    format!(
                        "Monitor {} ({width}×{height}{})",
                        idx + 1,
                        if is_primary { ", principal" } else { "" }
                    )
                } else {
                    format!(
                        "Monitor {}: {dev} ({width}×{height}{})",
                        idx + 1,
                        if is_primary { ", principal" } else { "" }
                    )
                };
                out.push(CaptureSource {
                    kind: SourceKind::Monitor,
                    handle: m.as_raw_hmonitor() as usize,
                    name,
                    width,
                    height,
                    is_primary,
                });
            }

            let own_pid = std::process::id();
            for w in Window::enumerate().map_err(|e| e.to_string())? {
                if !w.is_valid() || w.process_id().ok() == Some(own_pid) {
                    continue;
                }
                let Ok(title) = w.title() else { continue };
                let title = title.trim();
                if title.is_empty() {
                    continue;
                }
                let proc_name = w.process_name().unwrap_or_default();
                let name = if proc_name.is_empty() {
                    title.to_string()
                } else {
                    format!("{title} [{proc_name}]")
                };
                out.push(CaptureSource {
                    kind: SourceKind::Window,
                    handle: w.as_raw_hwnd() as usize,
                    name,
                    width: 0,
                    height: 0,
                    is_primary: false,
                });
            }
            Ok(out)
        }

        /// Starts WGC capture on an explicitly selected monitor or window.
        /// Keeps the Windows capture border visible (`DrawBorderSettings::Default`) for privacy transparency.
        pub fn start(
            source: &CaptureSource,
            capture_cursor: bool,
            target_fps: u32,
        ) -> Result<Self, String> {
            let slot = LatestFrameSlot::new();
            let cursor = if capture_cursor {
                CursorCaptureSettings::WithCursor
            } else {
                CursorCaptureSettings::WithoutCursor
            };
            let min_interval =
                if GraphicsCaptureApi::is_minimum_update_interval_supported().unwrap_or(false) {
                    MinimumUpdateIntervalSettings::Custom(Duration::ZERO)
                } else {
                    MinimumUpdateIntervalSettings::Default
                };

            let control = match source.kind {
                SourceKind::Monitor => {
                    let monitor =
                        Monitor::from_raw_hmonitor(source.handle as *mut core::ffi::c_void);
                    let settings = Settings::new(
                        monitor,
                        cursor,
                        DrawBorderSettings::Default,
                        SecondaryWindowSettings::Default,
                        min_interval,
                        DirtyRegionSettings::Default,
                        ColorFormat::Bgra8,
                        (slot.clone(), target_fps),
                    );
                    WgcHandler::start_free_threaded(settings).map_err(|e| e.to_string())?
                }
                SourceKind::Window => {
                    let window = Window::from_raw_hwnd(source.handle as *mut core::ffi::c_void);
                    if !window.is_valid() {
                        return Err("A janela selecionada não está mais disponível".into());
                    }
                    let settings = Settings::new(
                        window,
                        cursor,
                        DrawBorderSettings::Default,
                        SecondaryWindowSettings::Default,
                        min_interval,
                        DirtyRegionSettings::Default,
                        ColorFormat::Bgra8,
                        (slot.clone(), target_fps),
                    );
                    WgcHandler::start_free_threaded(settings).map_err(|e| e.to_string())?
                }
            };

            Ok(Self {
                control: Some(control),
                slot,
            })
        }

        pub fn slot(&self) -> Arc<LatestFrameSlot> {
            self.slot.clone()
        }

        pub fn stop(&mut self) {
            if let Some(ctrl) = self.control.take() {
                let _ = ctrl.stop();
            }
        }
    }

    impl Drop for CaptureSession {
        fn drop(&mut self) {
            self.stop();
        }
    }
}

#[cfg(windows)]
pub use imp::CaptureSession;

#[cfg(not(windows))]
pub struct CaptureSession {
    slot: Arc<LatestFrameSlot>,
}

#[cfg(not(windows))]
impl CaptureSession {
    pub fn list_sources() -> Result<Vec<CaptureSource>, String> {
        Err("WGC só está disponível no Windows".into())
    }
    pub fn start(_: &CaptureSource, _: bool, _: u32) -> Result<Self, String> {
        Err("WGC só está disponível no Windows".into())
    }
    pub fn slot(&self) -> Arc<LatestFrameSlot> {
        self.slot.clone()
    }
    pub fn stop(&mut self) {}
}

mod input;
mod screens;

pub use input::*;
pub use screens::*;

use crate::{SpatialAudioEngine, VectorUiCompositor};
#[cfg(feature = "native")]
use std::{
    collections::{BTreeMap, VecDeque},
    sync::Arc,
    time::Instant,
};
use std::{fmt, net::SocketAddr, time::Duration};
use strata_render::{FramePacket, WgpuRenderer};
use winit::event::MouseScrollDelta;
#[cfg(feature = "native")]
use winit::{
    application::ApplicationHandler,
    event::{DeviceEvent, DeviceId, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop},
    keyboard::PhysicalKey,
    window::{CursorGrabMode, Window, WindowId},
};

pub const FORBIDDEN_DEV_PORT: u16 = 8742;
pub const MAX_CATCH_UP_STEPS: u32 = 12;
#[cfg(feature = "native")]
const CLEAR_TRIANGLE: [[f32; 3]; 3] = [[0.0; 3]; 3];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AppRuntimeMode {
    Desktop,
    Headless,
}

pub struct NativeMcpConfig {
    pub bind: SocketAddr,
    pub bearer_token: String,
}

impl NativeMcpConfig {
    pub fn validate(&self) -> Result<(), AppConfigError> {
        validate_endpoint(self.bind, &self.bearer_token)
    }
}

impl From<NativeMcpConfig> for (SocketAddr, String) {
    fn from(config: NativeMcpConfig) -> Self {
        (config.bind, config.bearer_token)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AppConfigError {
    ForbiddenPort,
    NonLoopback,
    InvalidBearerToken,
}

impl fmt::Display for AppConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::ForbiddenPort => "reserved development port",
            Self::NonLoopback => "endpoint must bind to loopback",
            Self::InvalidBearerToken => "invalid bearer token",
        })
    }
}

impl std::error::Error for AppConfigError {}

pub struct AppConfig {
    pub title: String,
    pub dev_port: u16,
    pub mcp: Option<(SocketAddr, String)>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            title: "STRATA".into(),
            dev_port: 0,
            mcp: None,
        }
    }
}

impl AppConfig {
    pub fn validate(&self) -> Result<(), String> {
        self.validate_typed().map_err(|error| error.to_string())
    }

    pub fn validate_typed(&self) -> Result<(), AppConfigError> {
        if self.dev_port == FORBIDDEN_DEV_PORT {
            return Err(AppConfigError::ForbiddenPort);
        }
        if let Some((addr, token)) = &self.mcp {
            validate_endpoint(*addr, token)?;
        }
        Ok(())
    }
}

fn validate_endpoint(addr: SocketAddr, token: &str) -> Result<(), AppConfigError> {
    if addr.port() == FORBIDDEN_DEV_PORT {
        return Err(AppConfigError::ForbiddenPort);
    }
    if !addr.ip().is_loopback() {
        return Err(AppConfigError::NonLoopback);
    }
    if token.len() < 64 || token.len() % 2 != 0 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(AppConfigError::InvalidBearerToken);
    }
    Ok(())
}

pub trait HostApp {
    fn step(&mut self);
    fn frame(&self) -> FramePacket<'_>;
}

pub struct HeadlessHostApp<A> {
    pub app: A,
}

impl<A: HostApp> HeadlessHostApp<A> {
    pub fn new(config: &AppConfig, app: A) -> Result<Self, String> {
        config.validate()?;
        Ok(Self { app })
    }

    pub fn run(&mut self, ticks: u32) {
        for _ in 0..ticks {
            self.app.step();
        }
    }
}

pub struct FixedStepClock {
    step: Duration,
    accumulator: Duration,
    paused: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FixedFrame {
    pub steps: u32,
    pub alpha: f32,
    pub discarded: Duration,
}

impl Default for FixedStepClock {
    fn default() -> Self {
        Self::new(Duration::from_secs_f64(1.0 / 120.0))
    }
}

impl FixedStepClock {
    pub fn new(step: Duration) -> Self {
        assert!(!step.is_zero(), "fixed step must be nonzero");
        Self {
            step,
            accumulator: Duration::ZERO,
            paused: false,
        }
    }

    pub fn step_seconds(&self) -> f32 {
        self.step.as_secs_f32()
    }

    pub fn reset(&mut self) {
        self.accumulator = Duration::ZERO;
    }

    pub fn set_paused(&mut self, paused: bool) {
        if self.paused != paused {
            self.paused = paused;
            self.reset();
        }
    }

    pub fn advance(&mut self, elapsed: Duration) -> FixedFrame {
        if self.paused {
            return FixedFrame::default();
        }
        let elapsed = self.accumulator.saturating_add(elapsed);
        // Keep the fractional remainder while dropping whole steps beyond the cap.
        let step_ns = self.step.as_nanos();
        let total_steps = elapsed.as_nanos() / step_ns;
        let steps = total_steps.min(u128::from(MAX_CATCH_UP_STEPS)) as u32;
        let remainder = elapsed.as_nanos() % step_ns;
        self.accumulator = Duration::new(
            (remainder / 1_000_000_000) as u64,
            (remainder % 1_000_000_000) as u32,
        );
        FixedFrame {
            steps,
            alpha: (self.accumulator.as_secs_f64() / self.step.as_secs_f64()) as f32,
            discarded: elapsed - self.step * steps - self.accumulator,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Viewport {
    pub width_px: u32,
    pub height_px: u32,
    pub scale_factor: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub enum HostInputEvent {
    Button {
        binding: PhysicalBinding,
        pressed: bool,
        action: Option<String>,
    },
    Wheel(MouseScrollDelta),
    CursorMoved {
        x: f64,
        y: f64,
    },
    RelativeMotion {
        dx: f64,
        dy: f64,
    },
    Focused(bool),
    /// Clear any held actions and reset edge detectors.
    InputsCleared,
    PointerGrabbed(bool),
    PointerGrabFailed(String),
}

#[derive(Default)]
pub struct DesktopControls {
    pub screens: ScreenManager,
    pub bindings: InputBindingsManager,
    grab_request: Option<bool>,
}

impl DesktopControls {
    pub fn request_pointer_grab(&mut self, grab: bool) {
        self.grab_request = Some(grab);
    }
}

pub trait DesktopAppCallbacks {
    fn on_init(
        &mut self,
        renderer: &mut WgpuRenderer,
        audio: &mut SpatialAudioEngine,
        ui: &mut VectorUiCompositor,
    );
    fn on_input(&mut self, event: &HostInputEvent);
    fn on_fixed_step(&mut self, dt_s: f32);
    fn on_render(
        &mut self,
        alpha: f32,
        viewport: Viewport,
        renderer: &mut WgpuRenderer,
        audio: &mut SpatialAudioEngine,
        ui: &mut VectorUiCompositor,
    );

    fn on_controls(&mut self, _controls: &mut DesktopControls) {}
    fn on_screen_input(&mut self, _screen: &str, event: &HostInputEvent) {
        self.on_input(event);
    }
    fn on_audio(&mut self, _audio: &mut SpatialAudioEngine) {}
    fn on_time_discarded(&mut self, _elapsed: Duration) {}

    /// Return the frame that the host should present after on_render.
    fn frame(&self) -> FramePacket<'_> {
        FramePacket::triangles(&[], [0.0, 0.0, 0.0, 1.0])
    }

    /// Recreate game-owned GPU resources after a device rebuild.
    fn on_renderer_reset(&mut self, _renderer: &mut WgpuRenderer) {}
}

#[cfg(feature = "native")]
struct LegacyApp<A>(A);
#[cfg(feature = "native")]
impl<A: HostApp> DesktopAppCallbacks for LegacyApp<A> {
    fn on_init(
        &mut self,
        _: &mut WgpuRenderer,
        _: &mut SpatialAudioEngine,
        _: &mut VectorUiCompositor,
    ) {
    }
    fn on_input(&mut self, _: &HostInputEvent) {}
    fn on_fixed_step(&mut self, _: f32) {
        self.0.step();
    }
    fn on_render(
        &mut self,
        _: f32,
        _: Viewport,
        _: &mut WgpuRenderer,
        _: &mut SpatialAudioEngine,
        _: &mut VectorUiCompositor,
    ) {
    }
    fn frame(&self) -> FramePacket<'_> {
        self.0.frame()
    }
}

#[cfg(feature = "native")]
struct DesktopHost<A> {
    app: A,
    title: String,
    window: Option<Arc<Window>>,
    renderer: Option<WgpuRenderer>,
    audio: SpatialAudioEngine,
    ui: VectorUiCompositor,
    clock: FixedStepClock,
    controls: DesktopControls,
    held: BTreeMap<PhysicalBinding, ButtonPress>,
    pending: VecDeque<HostInputEvent>,
    screen_revision: u64,
    last: Instant,
    focused: bool,
    occluded: bool,
    grabbed: bool,
    discard_motion: bool,
    shift: bool,
    rebuild_attempted: bool,
    mode: HostMode,
    error: Option<String>,
}

#[cfg(feature = "native")]
#[derive(Clone, Copy)]
enum HostMode {
    Desktop,
    Legacy,
}

#[cfg(feature = "native")]
enum ButtonPress {
    Consumed,
    Delivered(Option<String>),
}

#[cfg(feature = "native")]
impl<A: DesktopAppCallbacks> DesktopHost<A> {
    fn reset_inputs(&mut self) {
        self.held.clear();
        self.pending.clear();
        self.ui.cancel_pointer();
        self.app.on_input(&HostInputEvent::InputsCleared);
    }

    fn reset_time(&mut self) {
        self.last = Instant::now();
        self.clock.reset();
    }

    fn sync_controls(&mut self) {
        self.app.on_controls(&mut self.controls);
        if self.screen_revision != self.controls.screens.revision {
            self.screen_revision = self.controls.screens.revision;
            self.reset_inputs();
            self.reset_time();
        }
        self.clock.set_paused(self.controls.screens.is_paused());
        let policy = self.controls.screens.active_policy();
        let request = self.controls.grab_request.take();
        if !self.focused || self.occluded || policy.modal || policy.show_cursor {
            self.release_pointer();
        } else if let Some(grab) = request {
            if grab {
                self.grab_pointer();
            } else {
                self.release_pointer();
            }
        }
    }

    fn grab_pointer(&mut self) {
        if self.grabbed {
            return;
        }
        let Some(window) = &self.window else {
            return;
        };
        let result = window
            .set_cursor_grab(CursorGrabMode::Locked)
            .or_else(|_| window.set_cursor_grab(CursorGrabMode::Confined));
        match result {
            Ok(()) => {
                window.set_cursor_visible(false);
                self.grabbed = true;
                self.discard_motion = true;
                self.app.on_input(&HostInputEvent::PointerGrabbed(true));
            }
            Err(error) => self
                .app
                .on_input(&HostInputEvent::PointerGrabFailed(error.to_string())),
        }
    }

    fn release_pointer(&mut self) {
        if !self.grabbed {
            return;
        }
        if let Some(window) = &self.window {
            let result = window.set_cursor_grab(CursorGrabMode::None);
            window.set_cursor_visible(true);
            if let Err(error) = result {
                self.app
                    .on_input(&HostInputEvent::PointerGrabFailed(error.to_string()));
            }
        }
        self.grabbed = false;
        self.discard_motion = false;
        self.app.on_input(&HostInputEvent::PointerGrabbed(false));
    }

    fn route(&mut self, event: HostInputEvent) {
        let screens = &self.controls.screens;
        if screens.active_policy().modal || screens.wants_cursor() || screens.is_paused() {
            if let Some(screen) = screens.active_id() {
                self.app.on_screen_input(screen, &event);
                self.sync_controls();
            }
        } else {
            self.pending.push_back(event);
        }
    }

    fn button(&mut self, binding: PhysicalBinding, pressed: bool) {
        if !self.focused || self.occluded {
            return;
        }
        let action = if pressed {
            if self.held.contains_key(&binding) {
                return;
            }
            let consumed = match binding {
                PhysicalBinding::Key(KeyCode::Escape) => {
                    let result = self.controls.screens.escape(&mut self.controls.bindings);
                    let consumed = result != EscapeAction::Unhandled || self.grabbed;
                    if consumed {
                        self.release_pointer();
                        self.sync_controls();
                    }
                    consumed
                }
                _ => {
                    self.controls.bindings.capture(binding) == Ok(true)
                        || (binding == PhysicalBinding::Key(KeyCode::Tab)
                            && self.controls.screens.traverse_focus(self.shift))
                }
            };
            if consumed {
                self.held.insert(binding, ButtonPress::Consumed);
                return;
            }
            let action = self
                .controls
                .bindings
                .action_for(binding)
                .map(str::to_owned);
            self.held
                .insert(binding, ButtonPress::Delivered(action.clone()));
            action
        } else if let Some(ButtonPress::Delivered(action)) = self.held.remove(&binding) {
            action
        } else {
            return;
        };
        self.route(HostInputEvent::Button {
            binding,
            pressed,
            action,
        });
    }

    fn init(&mut self, window: Arc<Window>) -> Result<(), String> {
        let size = window.inner_size();
        let first_init = self.renderer.is_none();
        let renderer = match self.renderer.as_mut() {
            Some(renderer) => renderer,
            None => self.renderer.insert(WgpuRenderer::open()?),
        };
        renderer.attach_surface(window.clone(), size.width, size.height)?;
        self.focused = window.has_focus();
        self.occluded = false;
        self.window = Some(window);
        if matches!(self.mode, HostMode::Desktop) && first_init {
            self.audio = SpatialAudioEngine::open_default();
            if size.width > 0 && size.height > 0 {
                self.ui.resize(size.width, size.height)?;
            }
            self.app.on_init(renderer, &mut self.audio, &mut self.ui);
        }
        self.reset_time();
        self.sync_controls();
        self.window.as_ref().unwrap().request_redraw();
        Ok(())
    }

    fn resize(&mut self, width: u32, height: u32) {
        if let Some(renderer) = &mut self.renderer {
            renderer.resize(width, height);
        }
        self.reset_time();
        if let Some(window) = &self.window {
            window.request_redraw();
        }
    }

    fn redraw(&mut self, window: &Arc<Window>) -> Result<(), String> {
        let size = window.inner_size();
        if self.occluded || size.width == 0 || size.height == 0 {
            self.reset_time();
            return Ok(());
        }
        self.sync_controls();
        let now = Instant::now();
        let elapsed = now - self.last;
        let frame = self.clock.advance(elapsed);
        self.last = now;
        if !frame.discarded.is_zero() {
            self.app.on_time_discarded(frame.discarded);
        }
        let revision = self.screen_revision;
        for _ in 0..frame.steps {
            while let Some(event) = self.pending.pop_front() {
                self.app.on_input(&event);
                self.sync_controls();
            }
            if revision != self.screen_revision {
                break;
            }
            self.app.on_fixed_step(self.clock.step_seconds());
            self.sync_controls();
            if revision != self.screen_revision {
                break;
            }
        }

        let renderer = self.renderer.as_mut().ok_or("renderer not initialized")?;
        if matches!(self.mode, HostMode::Desktop) {
            let viewport = Viewport {
                width_px: size.width,
                height_px: size.height,
                scale_factor: window.scale_factor(),
            };
            self.app.on_audio(&mut self.audio);
            self.audio.advance_silent_output(
                (elapsed.as_secs_f64() * f64::from(crate::MIX_SAMPLE_RATE)).min(4_800.0) as usize,
            );
            self.ui.resize(size.width, size.height)?;
            let alpha = if revision == self.screen_revision {
                frame.alpha
            } else {
                0.0
            };
            self.app
                .on_render(alpha, viewport, renderer, &mut self.audio, &mut self.ui);
        }
        let mut frame = self.app.frame();
        if frame.camera_desc.is_none() && frame.vertices.is_empty() {
            frame.vertices = &CLEAR_TRIANGLE;
        }
        match renderer.present_frame_packet(&frame) {
            Ok(()) => self.rebuild_attempted = false,
            Err(error) if self.rebuild_attempted => return Err(error),
            Err(_) => {
                self.rebuild_attempted = true;
                let scale_cfg = renderer.render_scale_config();
                renderer.detach_surface();
                let mut replacement = WgpuRenderer::open()?;
                replacement.set_render_scale_config(scale_cfg);
                replacement.attach_surface(window.clone(), size.width, size.height)?;
                self.app.on_renderer_reset(&mut replacement);
                *renderer = replacement;
                self.reset_time();
            }
        }
        self.sync_controls();
        window.request_redraw();
        Ok(())
    }
}

#[cfg(feature = "native")]
impl<A: DesktopAppCallbacks> ApplicationHandler for DesktopHost<A> {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let result = event_loop
            .create_window(Window::default_attributes().with_title(&self.title))
            .map_err(|error| error.to_string())
            .and_then(|window| self.init(Arc::new(window)));
        if let Err(error) = result {
            self.error = Some(error);
            event_loop.exit();
        }
    }

    fn suspended(&mut self, _: &ActiveEventLoop) {
        self.release_pointer();
        self.reset_inputs();
        self.reset_time();
        if let Some(renderer) = &mut self.renderer {
            renderer.detach_surface();
        }
        self.window = None;
        self.focused = false;
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        let Some(window) = self.window.clone().filter(|window| window.id() == id) else {
            return;
        };
        match event {
            WindowEvent::CloseRequested => {
                self.release_pointer();
                event_loop.exit();
            }
            WindowEvent::Resized(size) => self.resize(size.width, size.height),
            WindowEvent::ScaleFactorChanged { .. } => {
                let size = window.inner_size();
                self.resize(size.width, size.height);
            }
            WindowEvent::Focused(focused) => {
                self.focused = focused;
                if !focused {
                    self.shift = false;
                    self.controls.grab_request = None;
                    self.release_pointer();
                    self.reset_inputs();
                }
                self.app.on_input(&HostInputEvent::Focused(focused));
                self.sync_controls();
            }
            WindowEvent::Occluded(occluded) => {
                self.occluded = occluded;
                self.reset_time();
                if occluded {
                    self.release_pointer();
                    self.reset_inputs();
                } else {
                    window.request_redraw();
                }
            }
            WindowEvent::RedrawRequested => {
                if let Err(error) = self.redraw(&window) {
                    self.error = Some(error);
                    event_loop.exit();
                }
            }
            WindowEvent::ModifiersChanged(modifiers) => self.shift = modifiers.state().shift_key(),
            WindowEvent::KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } if !event.repeat => {
                if let PhysicalKey::Code(code) = event.physical_key {
                    self.button(PhysicalBinding::Key(code), event.state.is_pressed());
                }
            }
            WindowEvent::MouseInput { state, button, .. } => {
                self.button(PhysicalBinding::Mouse(button), state.is_pressed());
            }
            WindowEvent::MouseWheel { delta, .. } if self.focused && !self.occluded => {
                self.route(HostInputEvent::Wheel(delta))
            }
            WindowEvent::CursorMoved { position, .. }
                if self.focused && !self.occluded && !self.grabbed =>
            {
                self.route(HostInputEvent::CursorMoved {
                    x: position.x,
                    y: position.y,
                });
            }
            _ => {}
        }
    }

    fn device_event(&mut self, _: &ActiveEventLoop, _: DeviceId, event: DeviceEvent) {
        if let DeviceEvent::MouseMotion { delta: (dx, dy) } = event {
            if self.focused && self.grabbed && !std::mem::take(&mut self.discard_motion) {
                self.route(HostInputEvent::RelativeMotion { dx, dy });
            }
        }
    }
}

/// Call on the platform main thread. The window and presentation surface are created on resume.
#[cfg(feature = "native")]
pub fn run_desktop_app(
    config: AppConfig,
    callbacks: impl DesktopAppCallbacks,
) -> Result<(), String> {
    run_native(config, callbacks, HostMode::Desktop)
}

#[cfg(feature = "native")]
pub fn run_window(config: AppConfig, app: impl HostApp) -> Result<(), String> {
    run_native(config, LegacyApp(app), HostMode::Legacy)
}

#[cfg(feature = "native")]
fn run_native(
    config: AppConfig,
    app: impl DesktopAppCallbacks,
    mode: HostMode,
) -> Result<(), String> {
    config.validate()?;
    let events = EventLoop::new().map_err(|error| error.to_string())?;
    events.set_control_flow(ControlFlow::Wait);
    let mut host = DesktopHost {
        app,
        title: config.title,
        window: None,
        renderer: None,
        audio: SpatialAudioEngine::default(),
        ui: VectorUiCompositor::default(),
        clock: match mode {
            HostMode::Desktop => FixedStepClock::default(),
            HostMode::Legacy => FixedStepClock::new(Duration::from_secs_f64(1.0 / 60.0)),
        },
        controls: DesktopControls::default(),
        held: BTreeMap::new(),
        pending: VecDeque::new(),
        screen_revision: 0,
        last: Instant::now(),
        focused: false,
        occluded: false,
        grabbed: false,
        discard_motion: false,
        shift: false,
        rebuild_attempted: false,
        mode,
        error: None,
    };
    events
        .run_app(&mut host)
        .map_err(|error| error.to_string())?;
    host.error.map_or(Ok(()), Err)
}

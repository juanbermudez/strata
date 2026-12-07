use std::net::SocketAddr;
use std::sync::Arc;
use winit::{
    application::ApplicationHandler,
    event::WindowEvent,
    event_loop::{ActiveEventLoop, EventLoop},
    window::{Window, WindowId},
};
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
        if self.dev_port == 8742 {
            return Err("reserved development port".into());
        }
        if let Some((addr, key)) = &self.mcp {
            if !addr.ip().is_loopback() || addr.port() == 8742 {
                return Err("invalid local endpoint".into());
            }
            if key.len() < 64 || key.len() % 2 != 0 || !key.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err("invalid bearer token".into());
            }
        }
        Ok(())
    }
}
pub trait HostApp {
    fn step(&mut self);
    fn frame(&self) -> strata_render::FramePacket<'_>;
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
            self.app.step()
        }
    }
}
struct WindowHost<A> {
    app: A,
    title: String,
    window: Option<Arc<Window>>,
    surface: Option<strata_render::device::WindowSurface>,
    error: Option<String>,
    last: std::time::Instant,
}
impl<A: HostApp> ApplicationHandler for WindowHost<A> {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let result = (|| {
            let window = Arc::new(
                event_loop
                    .create_window(Window::default_attributes().with_title(&self.title))
                    .map_err(|e| e.to_string())?,
            );
            let size = window.inner_size();
            self.surface = Some(strata_render::device::WindowSurface::open(
                window.clone(),
                size.width,
                size.height,
            )?);
            window.request_redraw();
            self.window = Some(window);
            Ok(())
        })();
        if let Err(e) = result {
            self.error = Some(e);
            event_loop.exit()
        }
    }
    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        let (Some(window), Some(surface)) = (&self.window, &mut self.surface) else {
            return;
        };
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(size) => {
                surface.resize(size.width, size.height);
                window.request_redraw()
            }
            WindowEvent::RedrawRequested => {
                let tick = std::time::Duration::from_secs_f64(1. / 60.);
                let now = std::time::Instant::now();
                let elapsed = now.duration_since(self.last).min(tick * 12);
                self.last = now - elapsed;
                while now.duration_since(self.last) >= tick {
                    self.app.step();
                    self.last += tick;
                }
                if let Err(e) = surface.present(&self.app.frame()) {
                    self.error = Some(e);
                    event_loop.exit()
                } else {
                    window.request_redraw()
                }
            }
            _ => {}
        }
    }
}
pub fn run_window(config: AppConfig, app: impl HostApp) -> Result<(), String> {
    config.validate()?;
    let events = EventLoop::new().map_err(|e| e.to_string())?;
    let mut host = WindowHost {
        app,
        title: config.title,
        window: None,
        surface: None,
        error: None,
        last: std::time::Instant::now(),
    };
    events.run_app(&mut host).map_err(|e| e.to_string())?;
    host.error.map_or(Ok(()), Err)
}

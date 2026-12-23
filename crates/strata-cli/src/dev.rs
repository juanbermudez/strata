//! Local preview host runner for `strata dev`.

use strata_app::{AppConfig, HeadlessHostApp, HostApp};
use strata_render::FramePacket;
use strata_server::{ServerConfig, ShardDrainState};

use crate::{FIXTURE_TICKS, USAGE};

#[derive(Default)]
pub struct Preview {
    pub ticks: u64,
}

impl HostApp for Preview {
    fn step(&mut self) {
        self.ticks += 1;
    }
    fn frame(&self) -> FramePacket<'_> {
        FramePacket::triangles(
            &[[-0.5, -0.5, 0.], [0.5, -0.5, 0.], [0., 0.5, 0.]],
            [0., 0., 0., 1.],
        )
    }
}

pub fn run(mut args: &[&str]) -> Result<(), String> {
    let mut port = None;
    let mut ticks = None;
    let mut headless = false;
    while !args.is_empty() {
        args = match args {
            ["--port", value, rest @ ..] if port.is_none() => {
                port = Some(value.parse().map_err(|_| "invalid port")?);
                rest
            }
            ["--headless", rest @ ..] if !headless => {
                headless = true;
                rest
            }
            ["--ticks", value, rest @ ..] if ticks.is_none() => {
                ticks = Some(value.parse().map_err(|_| "invalid ticks")?);
                rest
            }
            _ => return Err(USAGE.into()),
        };
    }
    let dev_port = port.unwrap_or(0);
    ServerConfig {
        bind: ([127, 0, 0, 1], dev_port).into(),
        max_clients: 1,
        drain: ShardDrainState::Ok,
    }
    .validate()
    .map_err(|e| e.to_string())?;
    let config = AppConfig {
        dev_port,
        ..AppConfig::default()
    };
    if headless {
        let ticks = ticks.unwrap_or(FIXTURE_TICKS);
        let mut host = HeadlessHostApp::new(&config, Preview::default())?;
        host.run(ticks);
        println!("previewed {} ticks", host.app.ticks);
        Ok(())
    } else if ticks.is_some() {
        Err("--ticks requires --headless".into())
    } else {
        strata_app::run_window(config, Preview::default())
    }
}

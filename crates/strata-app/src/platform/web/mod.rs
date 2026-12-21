//! Browser service entry points. Callers can handle missing services before starting a frame.

use super::{
    AssetStore, AudioOutput, FrameClock, InputSource, PlatformError, SaveStore, SessionTransport,
};

pub fn frame_clock() -> Result<Box<dyn FrameClock>, PlatformError> {
    Err(PlatformError::Unavailable("browser frame clock".into()))
}

pub fn input_source() -> Result<Box<dyn InputSource>, PlatformError> {
    Err(PlatformError::Unavailable("browser input".into()))
}

pub fn audio_output() -> Result<Box<dyn AudioOutput>, PlatformError> {
    Err(PlatformError::Unavailable("browser audio".into()))
}

pub fn asset_store() -> Result<Box<dyn AssetStore>, PlatformError> {
    Err(PlatformError::Unimplemented("browser asset storage".into()))
}

pub fn save_store() -> Result<Box<dyn SaveStore>, PlatformError> {
    Err(PlatformError::Unimplemented("browser save storage".into()))
}

pub fn session_transport() -> Result<Box<dyn SessionTransport>, PlatformError> {
    Err(PlatformError::Unimplemented(
        "browser session transport".into(),
    ))
}

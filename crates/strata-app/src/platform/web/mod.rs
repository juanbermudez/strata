//! Browser ports. The concrete types also expose the host-side event and completion hooks.

pub mod audio;
pub mod clock;
pub mod input;
pub mod loss;
pub mod storage;
pub mod tickets;
pub mod transport;

pub use audio::WebAudioOutput;
pub use clock::WebFrameClock;
pub use input::WebInputSource;
pub use loss::DeviceLoss;
pub use storage::{WebAssetStore, WebSaveStore};
pub use transport::WebSessionTransport;

use super::{
    AssetStore, AudioOutput, FrameClock, InputSource, PlatformError, SaveStore, SessionTransport,
};

#[cfg(target_arch = "wasm32")]
use wasm_bindgen::prelude::*;

#[cfg(target_arch = "wasm32")]
struct Subscription(js_sys::Function);

#[cfg(target_arch = "wasm32")]
impl Drop for Subscription {
    fn drop(&mut self) {
        drop(self.0.call0(&JsValue::UNDEFINED));
    }
}

#[cfg(target_arch = "wasm32")]
fn unavailable(err: JsValue) -> PlatformError {
    PlatformError::Unavailable(format!("{err:?}"))
}

pub fn frame_clock() -> Result<Box<dyn FrameClock>, PlatformError> {
    #[cfg(target_arch = "wasm32")]
    return Ok(Box::new(WebFrameClock::from_document()?));
    #[cfg(not(target_arch = "wasm32"))]
    Err(PlatformError::Unavailable("browser frame clock".into()))
}

pub fn input_source() -> Result<Box<dyn InputSource>, PlatformError> {
    #[cfg(target_arch = "wasm32")]
    return Ok(Box::new(WebInputSource::from_document()?));
    #[cfg(not(target_arch = "wasm32"))]
    Err(PlatformError::Unavailable("browser input".into()))
}

pub fn audio_output() -> Result<Box<dyn AudioOutput>, PlatformError> {
    #[cfg(target_arch = "wasm32")]
    return Ok(Box::new(WebAudioOutput::from_worklet(
        "./audio_worklet.js",
    )?));
    #[cfg(not(target_arch = "wasm32"))]
    Err(PlatformError::Unavailable("browser audio".into()))
}

pub fn asset_store() -> Result<Box<dyn AssetStore>, PlatformError> {
    #[cfg(target_arch = "wasm32")]
    return Ok(Box::new(WebAssetStore::default()));
    #[cfg(not(target_arch = "wasm32"))]
    Err(PlatformError::Unimplemented("browser asset storage".into()))
}

pub fn save_store() -> Result<Box<dyn SaveStore>, PlatformError> {
    #[cfg(target_arch = "wasm32")]
    return Ok(Box::new(WebSaveStore::default()));
    #[cfg(not(target_arch = "wasm32"))]
    Err(PlatformError::Unimplemented("browser save storage".into()))
}

pub fn session_transport() -> Result<Box<dyn SessionTransport>, PlatformError> {
    #[cfg(target_arch = "wasm32")]
    return Ok(Box::new(WebSessionTransport::from_document()?));
    #[cfg(not(target_arch = "wasm32"))]
    Err(PlatformError::Unimplemented(
        "browser session transport".into(),
    ))
}

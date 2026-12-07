use rodio::{
    buffer::SamplesBuffer,
    dynamic_mixer::{self, DynamicMixer, DynamicMixerController},
    Source,
};
use std::sync::Arc;
use strata_core::AudioCueEvent;
pub trait AudioCueSink {
    fn play(&self, event: &AudioCueEvent, clip: SamplesBuffer<f32>);
}
pub struct MixerSink(Arc<DynamicMixerController<f32>>);
impl MixerSink {
    pub fn stereo(sample_rate: u32) -> (Self, DynamicMixer<f32>) {
        let (ctrl, mix) = dynamic_mixer::mixer(2, sample_rate);
        (Self(ctrl), mix)
    }
}
impl AudioCueSink for MixerSink {
    fn play(&self, event: &AudioCueEvent, clip: SamplesBuffer<f32>) {
        self.0.add(clip.amplify(event.gain));
    }
}

pub fn decode_mp3(
    reader: impl std::io::Read + std::io::Seek + Send + Sync + 'static,
) -> Result<SamplesBuffer<f32>, String> {
    let source = rodio::Decoder::new_mp3(reader).map_err(|e| e.to_string())?;
    Ok(SamplesBuffer::new(
        source.channels(),
        source.sample_rate(),
        source.convert_samples::<f32>().collect::<Vec<_>>(),
    ))
}

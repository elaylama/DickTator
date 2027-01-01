use std::path::Path;

pub(super) fn read(path: &Path) -> super::Result<Vec<f32>> {
    let file = hound::WavReader::open(path)?;
    let spec = file.spec();
    if spec.channels != 1 || spec.sample_rate != 16_000 {
        return Err("Expected 16 kHz mono".into());
    }
    let audio = match spec.sample_format {
        hound::SampleFormat::Float => file
            .into_samples::<f32>()
            .collect::<hound::Result<Vec<_>>>()?,
        hound::SampleFormat::Int => file
            .into_samples::<i16>()
            .map(|s| s.map(|v| f32::from(v) / 32768.0))
            .collect::<hound::Result<Vec<_>>>()?,
    };
    if audio.iter().any(|s| !s.is_finite()) {
        return Err("Non-finite PCM".into());
    }
    if audio.is_empty() {
        return Err("Empty recording".into());
    }
    Ok(audio)
}

//! Time one cold speech load and 21 cache hits with either file or immutable EXE input.
//! Run a new process for each cold sample. No microphone, audio files or translator.
//! Embedded mode reads the binaries before the clock starts to model the Windows EXE.
use dicktator_core::{Decoder, studio::SpeechModel};
use serde_json::json;
use std::{
    env, fs,
    path::PathBuf,
    sync::{Arc, OnceLock},
    time::Instant,
};

const USAGE: &str = "measure_startup <model-directory> [files|embedded]";

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args_os().skip(1);
    let dir = PathBuf::from(args.next().ok_or(USAGE)?);
    let embedded = match args.next() {
        None => cfg!(windows),
        Some(s) if s == "files" => false,
        Some(s) if s == "embedded" => true,
        _ => return Err(USAGE.into()),
    };
    if args.next().is_some() {
        return Err(USAGE.into());
    }

    static FILES: OnceLock<(Vec<u8>, Vec<u8>)> = OnceLock::new();
    let source = if embedded {
        let binaries = (
            fs::read(dir.join("en-ru-uk.tzf"))?,
            fs::read(dir.join("silero_vad.onnx"))?,
        );
        Some(FILES.get_or_init(|| binaries))
    } else {
        None
    };
    let load = || match source {
        Some((asr, vad)) => SpeechModel::Embedded { asr, vad, lid: &[] }.load(),
        None => SpeechModel::Files(dir.clone()).load(),
    };

    let start = Instant::now();
    let model = load()?;
    let cold = start.elapsed().as_micros();
    let start = Instant::now();
    let session = Decoder::new(&model, "ru")?;
    let first_session = start.elapsed().as_micros();
    drop(session);

    let mut warm = [0; 21];
    for t in &mut warm {
        let start = Instant::now();
        let cached = load()?;
        *t = start.elapsed().as_nanos();
        if !Arc::ptr_eq(&model, &cached) {
            return Err("Speech weights were not reused".into());
        }
    }
    warm.sort_unstable();
    println!(
        "{}",
        json!({
            "source": if embedded { "embedded" } else { "files" },
            "cold_us": cold,
            "first_session_us": first_session,
            "warm_runs": warm.len(),
            "warm_p50_us": warm[warm.len() / 2] as f64 / 1000.,
            "warm_p95_us": warm[(warm.len() * 95).div_ceil(100) - 1] as f64 / 1000.,
        })
    );
    Ok(())
}

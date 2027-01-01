//! Verified TinyASR weights shared by dictation, live capture and import.
use super::{MODEL, Result};
use crate::{
    Files, Models,
    weights::{Bytes, EmbeddedCheck, Weights, verified_file},
};
use std::{path::PathBuf, sync::Arc, thread};

const ASR: &str = "en-ru-uk.tzf";
const VAD: &str = "silero_vad.onnx";
static SPEECH: Weights<Models> = Weights::new();
static ASR_BYTES: EmbeddedCheck = EmbeddedCheck::new();
static VAD_BYTES: EmbeddedCheck = EmbeddedCheck::new();

pub enum SpeechModel {
    Embedded {
        asr: &'static [u8],
        vad: &'static [u8],
        lid: &'static [u8],
    },
    Files(PathBuf),
}

pub(crate) fn pinned(name: &str) -> Result<&'static str> {
    include_str!("../../../Resources/Models.lock")
        .lines()
        .skip(1)
        .find_map(|row| {
            let mut fields = row.split_ascii_whitespace();
            if fields.next() == Some(name) {
                fields.nth(1)
            } else {
                None
            }
        })
        .ok_or(MODEL)
}

impl SpeechModel {
    pub(super) fn detector(&self) -> crate::language::DetectorModel {
        use crate::language::DetectorModel;
        match self {
            Self::Embedded { lid, .. } => DetectorModel::Embedded(lid),
            Self::Files(root) => DetectorModel::Files(root.clone()),
        }
    }

    pub(super) fn threads() -> usize {
        thread::available_parallelism().map_or(1, |n| n.get().min(4))
    }

    pub fn load(self) -> Result<Arc<Models>> {
        self.load_with_threads(Self::threads())
    }

    pub(crate) fn load_with_threads(self, threads: usize) -> Result<Arc<Models>> {
        // Check the caller's own resources even on a cache hit. Only decode
        // bytes from the retaining check, never a later, unchecked read.
        let verify = |retain| -> Result<(Bytes, Bytes)> {
            match &self {
                Self::Embedded { asr, vad, .. } => {
                    if !ASR_BYTES.accepts(asr, pinned(ASR)?)
                        || !VAD_BYTES.accepts(vad, pinned(VAD)?)
                    {
                        return Err(MODEL);
                    }
                    Ok((Bytes::Borrowed(asr), Bytes::Borrowed(vad)))
                }
                Self::Files(root) => {
                    let read = |name: &str| {
                        verified_file(&root.join(name), pinned(name)?, retain, MODEL, MODEL)
                    };
                    Ok((read(ASR)?, read(VAD)?))
                }
            }
        };
        let build = |(asr, vad): (Bytes, Bytes)| {
            let mut models = Models::load(Files {
                asr: asr.as_slice(),
                vad: vad.as_slice(),
            })
            .map_err(|_| MODEL)?;
            models.set_threads(threads);
            Ok(models)
        };
        if threads == Self::threads() {
            SPEECH.get(verify, build)
        } else {
            // Benchmarks may request a different thread count. Never change
            // an executor that another session is already using.
            build(verify(true)?).map(Arc::new)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_uncompressed_pinned_models_are_accepted() {
        for row in include_str!("../../../Resources/Models.lock")
            .lines()
            .skip(1)
        {
            let mut fields = row.split_ascii_whitespace();
            let name = fields.next().unwrap();
            let archive = fields.next().unwrap();
            let digest = fields.next().unwrap();
            assert_eq!(pinned(name), Ok(digest));
            assert_ne!(pinned(name), Ok(archive));
            assert!(pinned("unknown").is_err());
        }
    }

    #[test]
    #[ignore = "requires the verified speech models"]
    fn shared_model_does_not_mask_missing_or_changed_resources() {
        let load = || {
            SpeechModel::Files("../.build/Models".into())
                .load()
                .unwrap()
        };
        let first = load();
        let second = load();
        assert!(Arc::ptr_eq(&first, &second));
        assert!(SpeechModel::Files("no-models".into()).load().is_err());
        assert!(
            SpeechModel::Embedded {
                asr: b"bad",
                vad: b"bad",
                lid: b"bad"
            }
            .load()
            .is_err()
        );
    }
}

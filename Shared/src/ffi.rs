//! macOS bridge. Swift holds the model owner for the lifetime of each
//! recognition session and confines every call to the recognition queue.
use crate::{
    Decoder, LANGUAGES, Models,
    language::{AutoDecoder, DetectorModel, Dictation},
    studio::SpeechModel,
};
use std::{
    ffi::{CStr, CString, c_char},
    ptr, slice,
    sync::Arc,
};

pub struct Live {
    decoder: Option<Dictation<'static>>,
    final_language: Option<&'static str>,
    output: CString,
}

impl Live {
    fn new(decoder: Dictation<'static>) -> *mut Self {
        Box::into_raw(Box::new(Self {
            decoder: Some(decoder),
            final_language: None,
            output: CString::default(),
        }))
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn dictation_model_load(directory: *const c_char, threads: u32) -> *const Models {
    if directory.is_null() {
        return ptr::null();
    }
    // SAFETY: Swift passes a NUL-terminated path for the duration of the call.
    let Ok(path) = (unsafe { CStr::from_ptr(directory) }).to_str() else {
        return ptr::null();
    };
    SpeechModel::Files(path.into())
        .load_with_threads(threads.clamp(1, 64) as usize)
        .map_or(ptr::null(), Arc::into_raw)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn dictation_model_free(model: *const Models) {
    if !model.is_null() {
        // SAFETY: each successful dictation_model_load transfers a strong
        // reference, released once by TinyASREngine after its last session.
        drop(unsafe { Arc::from_raw(model) });
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn dictation_new(
    model: *const Models,
    language: *const c_char,
    prime: bool,
) -> *mut Live {
    // SAFETY: RecognitionSession retains the model until after dictation_free.
    let Some(model) = (unsafe { model.as_ref() }) else {
        return ptr::null_mut();
    };
    if language.is_null() {
        return ptr::null_mut();
    }
    let Ok(lang) = (unsafe { CStr::from_ptr(language) }).to_str() else {
        return ptr::null_mut();
    };
    let Ok(decoder) = Decoder::with_priming(model, lang, prime) else {
        return ptr::null_mut();
    };
    Live::new(Dictation::Manual(decoder))
}

#[unsafe(no_mangle)]
unsafe extern "C" fn dictation_new_auto(
    model: *const Models,
    directory: *const c_char,
    fallback: *const c_char,
    prime: bool,
) -> *mut Live {
    // SAFETY: as with dictation_new, Swift retains the model until free and
    // keeps both NUL-terminated UTF-8 strings valid for the duration of this call.
    let Some(model) = (unsafe { model.as_ref() }) else {
        return ptr::null_mut();
    };
    if directory.is_null() || fallback.is_null() {
        return ptr::null_mut();
    }
    let (Ok(directory), Ok(fallback)) = (unsafe {
        (
            CStr::from_ptr(directory).to_str(),
            CStr::from_ptr(fallback).to_str(),
        )
    }) else {
        return ptr::null_mut();
    };
    if !LANGUAGES.contains(&fallback) {
        return ptr::null_mut();
    }
    let Ok(detector) = DetectorModel::Files(directory.into()).load() else {
        return ptr::null_mut();
    };
    let Ok(decoder) = AutoDecoder::with_priming(model, detector, fallback, prime) else {
        return ptr::null_mut();
    };
    Live::new(Dictation::Auto(decoder))
}

#[unsafe(no_mangle)]
unsafe extern "C" fn dictation_language(live: *const Live) -> *const c_char {
    // SAFETY: the queue borrows a live handle and receives a static string.
    let Some(live) = (unsafe { live.as_ref() }) else {
        return ptr::null();
    };
    match live
        .decoder
        .as_ref()
        .and_then(Dictation::active_language)
        .or(live.final_language)
    {
        Some("ru") => c"ru".as_ptr(),
        Some("en") => c"en".as_ptr(),
        _ => ptr::null(),
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn dictation_push(
    live: *mut Live,
    pcm: *const f32,
    count: usize,
    preview: *mut *const c_char,
) -> bool {
    // SAFETY: live is unique on the queue, preview points to a writable slot
    // and the audio buffer belongs to Swift for the duration of this call.
    let Some(out) = (unsafe { preview.as_mut() }) else {
        return false;
    };
    *out = ptr::null();
    let Some(live) = (unsafe { live.as_mut() }) else {
        return false;
    };
    let Some(decoder) = live.decoder.as_mut() else {
        return false;
    };
    if count == 0 {
        return true;
    }
    if pcm.is_null() || count > isize::MAX as usize / size_of::<f32>() {
        return false;
    }
    let samples = unsafe { slice::from_raw_parts(pcm, count) };
    let Ok(draft) = decoder.try_push(samples) else {
        return false;
    };
    if let Some(draft) = draft {
        let Ok(text) = CString::new(draft) else {
            return false;
        };
        live.output = text;
        *out = live.output.as_ptr();
    }
    true
}

#[unsafe(no_mangle)]
unsafe extern "C" fn dictation_finish(live: *mut Live) -> *const c_char {
    // SAFETY: each live handle is used by one queue. Taking the decoder
    // prevents a second finish or a push after the final event.
    let Some(live) = (unsafe { live.as_mut() }) else {
        return ptr::null();
    };
    let Some(decoder) = live.decoder.take() else {
        return ptr::null();
    };
    let Ok((text, language)) = decoder.try_finish() else {
        return ptr::null();
    };
    live.final_language = language;
    let Ok(text) = CString::new(text) else {
        return ptr::null();
    };
    live.output = text;
    live.output.as_ptr()
}

#[unsafe(no_mangle)]
unsafe extern "C" fn dictation_free(live: *mut Live) {
    if !live.is_null() {
        // SAFETY: ownership is transferred exactly once by RecognitionSession.
        drop(unsafe { Box::from_raw(live) });
    }
}

// AVAudioConverter supplies planar stereo at 16 kHz. Leave the channel
// decision to the same mixer as Studio instead of discarding channel two.
#[derive(Default)]
struct StereoInput {
    mixer: crate::studio::StereoSpeech,
    mono: Vec<f32>,
}

#[unsafe(no_mangle)]
extern "C" fn dictation_stereo_new() -> *mut StereoInput {
    Box::into_raw(Box::default())
}

#[unsafe(no_mangle)]
unsafe extern "C" fn dictation_stereo_push(
    input: *mut StereoInput,
    left: *const f32,
    right: *const f32,
    count: usize,
    written: *mut usize,
) -> *const f32 {
    // SAFETY: PCMConverter owns the handle, calls on a serial queue and
    // keeps both planes and the output count alive throughout the call.
    let Some(written) = (unsafe { written.as_mut() }) else {
        return ptr::null();
    };
    *written = 0;
    let Some(input) = (unsafe { input.as_mut() }) else {
        return ptr::null();
    };
    input.mono.clear();
    if count == 0 {
        input.mixer.push(&[], true, &mut input.mono);
    } else {
        if left.is_null() || right.is_null() || count > 4096 {
            return ptr::null();
        }
        let left = unsafe { slice::from_raw_parts(left, count) };
        let right = unsafe { slice::from_raw_parts(right, count) };
        let pairs = left.iter().zip(right).map(|(&l, &r)| [l, r]);
        input.mixer.push_pairs(pairs, false, &mut input.mono);
    }
    *written = input.mono.len();
    input.mono.as_ptr()
}

#[unsafe(no_mangle)]
unsafe extern "C" fn dictation_stereo_free(input: *mut StereoInput) {
    if !input.is_null() {
        // SAFETY: the owner releases this unique handle exactly once.
        drop(unsafe { Box::from_raw(input) });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn null_model_inputs_are_rejected() {
        unsafe {
            assert!(dictation_model_load(ptr::null(), 4).is_null());
            assert!(dictation_new(ptr::null(), c"ru".as_ptr(), true).is_null());
            assert!(dictation_new_auto(ptr::null(), c".".as_ptr(), c"en".as_ptr(), true).is_null());
            assert!(dictation_language(ptr::null()).is_null());
            dictation_model_free(ptr::null());
        }
    }

    #[test]
    #[ignore = "requires the pinned speech and language models"]
    fn auto_verifies_its_own_model_and_keeps_the_final_language_readable() {
        let root = c"../.build/Models".as_ptr();
        let en = c"en".as_ptr();
        // SAFETY: all calls are serialized. The model is freed only after
        // its sessions, and the test owns every pointer it passes.
        unsafe {
            let model = dictation_model_load(root, 4);
            assert!(!model.is_null());
            assert!(dictation_new_auto(model, ptr::null(), en, false).is_null());
            assert!(dictation_new_auto(model, root, ptr::null(), false).is_null());
            assert!(dictation_new_auto(model, root, c"auto".as_ptr(), false).is_null());
            assert!(dictation_new_auto(model, c"no-models".as_ptr(), en, false).is_null());

            let manual = dictation_new(model, en, false);
            assert!(!manual.is_null());
            let language = dictation_language(manual);
            assert!(!language.is_null());
            assert_eq!(CStr::from_ptr(language), c"en");
            assert!(!dictation_finish(manual).is_null());
            let language = dictation_language(manual);
            assert!(!language.is_null());
            assert_eq!(CStr::from_ptr(language), c"en");
            dictation_free(manual);

            let automatic = dictation_new_auto(model, root, en, true);
            assert!(!automatic.is_null());
            assert!(dictation_language(automatic).is_null());
            let samples = [0.0; 1601];
            let mut preview = ptr::null();
            assert!(dictation_push(
                automatic,
                samples.as_ptr(),
                samples.len(),
                &mut preview
            ));
            assert!(preview.is_null());
            let text = dictation_finish(automatic);
            assert!(!text.is_null());
            assert_eq!(CStr::from_ptr(text), c"");
            assert!(dictation_language(automatic).is_null());
            assert!(dictation_finish(automatic).is_null());
            assert!(!dictation_push(automatic, ptr::null(), 0, &mut preview));
            dictation_free(automatic);
            dictation_model_free(model);
        }
    }

    #[test]
    fn missing_session_is_rejected() {
        unsafe {
            let mut draft = c"old".as_ptr();
            assert!(!dictation_push(ptr::null_mut(), ptr::null(), 0, &mut draft));
            assert!(draft.is_null());
            assert!(dictation_finish(ptr::null_mut()).is_null());
            dictation_free(ptr::null_mut());
        }
    }

    #[test]
    fn planar_speech_mixes_both_inputs_rejects_invalid_buffers_and_drains_once() {
        let mixer = dictation_stereo_new();
        let samples = [0.5; 200];
        let reversed = [-0.5; 200];
        let mut n = 0;
        unsafe {
            let left = samples.as_ptr();
            let right = reversed.as_ptr();
            assert!(dictation_stereo_push(mixer, left, ptr::null(), 1, &mut n).is_null());
            assert!(dictation_stereo_push(mixer, left, right, 4097, &mut n).is_null());
            let mixed = dictation_stereo_push(mixer, left, right, 200, &mut n);
            assert_eq!(n, 160);
            assert_eq!(slice::from_raw_parts(mixed, n), &[0.5; 160]);
            let end = dictation_stereo_push(mixer, ptr::null(), ptr::null(), 0, &mut n);
            assert_eq!(n, 40);
            assert_eq!(slice::from_raw_parts(end, n), &[0.5; 40]);
            dictation_stereo_push(mixer, ptr::null(), ptr::null(), 0, &mut n);
            assert_eq!(n, 0);
            dictation_stereo_free(mixer);
        }
    }
}

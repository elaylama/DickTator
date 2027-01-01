//! Shared ownership stays in Swift. Multiple audio queues may call feed on
//! the same handle. The Rust handle's public API requires shared access only.
use super::{
    Assets, AudioExport, Config, Correction, Playback, SpeechModel, Studio, SuggestionJob,
};
use std::{
    ffi::{CStr, CString, c_char},
    path::Path,
    ptr, slice,
};

#[unsafe(no_mangle)]
unsafe extern "C" fn studio_english_message(message: *const c_char) -> *mut c_char {
    // SAFETY: the caller provides a UTF-8 C string for the duration of the call.
    unsafe { utf8(message) }
        .and_then(crate::messages::english_message)
        .map_or(ptr::null_mut(), owned)
}

fn owned(text: impl Into<Vec<u8>>) -> *mut c_char {
    CString::new(text).map_or(ptr::null_mut(), CString::into_raw)
}

unsafe fn utf8<'a>(value: *const c_char) -> Option<&'a str> {
    if value.is_null() {
        return None;
    }
    // SAFETY: the caller keeps each NUL-terminated argument valid for the call.
    unsafe { CStr::from_ptr(value) }.to_str().ok()
}

#[unsafe(no_mangle)]
unsafe extern "C" fn studio_text_language(text: *const c_char) -> u8 {
    match unsafe { utf8(text) }.and_then(crate::translation::text_language) {
        Some("ru") => 1,
        Some("en") => 2,
        _ => 0,
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn studio_audio_tracks(
    path: *const c_char,
    error: *mut *mut c_char,
) -> *mut c_char {
    let probe = || {
        let file = unsafe { utf8(path) }.ok_or(super::audio::FORMAT)?;
        let tracks = super::audio_tracks(Path::new(file))?;
        serde_json::to_vec(&tracks).map_err(|_| super::audio::FORMAT)
    };
    match probe() {
        Ok(data) => owned(data),
        Err(reason) => {
            if let Some(out) = unsafe { error.as_mut() } {
                *out = owned(reason);
            }
            ptr::null_mut()
        }
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn studio_start(
    json: *const c_char,
    root: *const c_char,
    error: *mut *mut c_char,
) -> *mut Studio {
    let start = || {
        let data = unsafe { utf8(json) }.ok_or("Не удалось прочитать параметры")?;
        let config: Config = serde_json::from_str(data).map_err(|_| "Проверь параметры записи")?;
        let folder = Path::new(unsafe { utf8(root) }.ok_or(super::MODEL)?);
        Studio::start(
            config,
            Assets {
                speech: SpeechModel::Files(folder.join("Models")),
                translations: folder.join("Translations"),
            },
        )
    };
    match start() {
        Ok(s) => Box::into_raw(Box::new(s)),
        Err(e) => {
            if let Some(out) = unsafe { error.as_mut() } {
                *out = owned(e);
            }
            ptr::null_mut()
        }
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn studio_feed(
    handle: *const Studio,
    track: usize,
    rate: u32,
    channels: usize,
    pcm: *const f32,
    count: usize,
    first_age_ns: u64,
    estimated: bool,
) -> bool {
    // SAFETY: Swift's buffer is valid for count floats. feed copies it before returning.
    let Some(studio) = (unsafe { handle.as_ref() }) else {
        return false;
    };
    if count == 0 {
        return studio.feed(track, rate, channels, &[]);
    }
    if pcm.is_null() || count > 65536 {
        return false;
    }
    let age = (first_age_ns != 0).then(|| std::time::Duration::from_nanos(first_age_ns));
    studio.feed_input(
        track,
        rate,
        channels,
        unsafe { slice::from_raw_parts(pcm, count) },
        super::PacketTime {
            age,
            estimated,
            max_delay: std::time::Duration::ZERO,
        },
    )
}

#[unsafe(no_mangle)]
unsafe extern "C" fn studio_confirm_idle(handle: *const Studio, track: usize, age_ns: u64) {
    // SAFETY: as in studio_feed, Swift retains the session during this call.
    if let Some(studio) = unsafe { handle.as_ref() }
        && let Some(through) =
            std::time::Instant::now().checked_sub(std::time::Duration::from_nanos(age_ns))
    {
        studio.confirm_idle(track, through);
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn studio_snapshot(handle: *const Studio) -> *mut c_char {
    let Some(s) = (unsafe { handle.as_ref() }) else {
        return ptr::null_mut();
    };
    serde_json::to_vec(&s.snapshot()).map_or(ptr::null_mut(), owned)
}
#[unsafe(no_mangle)]
unsafe extern "C" fn studio_waveform(handle: *const Studio) -> *mut c_char {
    let Some(rows) = (unsafe { handle.as_ref() }).and_then(Studio::waveform) else {
        return ptr::null_mut();
    };
    serde_json::to_vec(rows.as_ref()).map_or(ptr::null_mut(), owned)
}
#[unsafe(no_mangle)]
unsafe extern "C" fn studio_cues(handle: *const Studio, query: *const c_char) -> *mut c_char {
    let Some(s) = (unsafe { handle.as_ref() }) else {
        return ptr::null_mut();
    };
    let Some(query) = (unsafe { utf8(query) }) else {
        return ptr::null_mut();
    };
    serde_json::to_vec(&s.cues_matching(query)).map_or(ptr::null_mut(), owned)
}
#[unsafe(no_mangle)]
unsafe extern "C" fn studio_cue_indices(
    handle: *const Studio,
    query: *const c_char,
) -> *mut c_char {
    let Some(s) = (unsafe { handle.as_ref() }) else {
        return ptr::null_mut();
    };
    let Some(query) = (unsafe { utf8(query) }) else {
        return ptr::null_mut();
    };
    serde_json::to_vec(&s.cue_indices(query)).map_or(ptr::null_mut(), owned)
}
#[unsafe(no_mangle)]
unsafe extern "C" fn studio_nearest_row(
    handle: *const Studio,
    at: u64,
    track: i32,
    rows: *const usize,
    count: usize,
) -> isize {
    let Some(s) = (unsafe { handle.as_ref() }) else {
        return -1;
    };
    if track < -1 || count > isize::MAX as usize / size_of::<usize>() {
        return -1;
    }
    let matches = if rows.is_null() {
        if count != 0 {
            return -1;
        }
        None
    } else {
        // SAFETY: Swift borrows this contiguous index buffer only for the call.
        Some(unsafe { slice::from_raw_parts(rows, count) })
    };
    s.nearest_row(at, usize::try_from(track).ok(), matches)
        .map_or(-1, |row| row as isize)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn studio_text(handle: *const Studio, translated: bool) -> *mut c_char {
    unsafe { handle.as_ref() }.map_or(ptr::null_mut(), |s| owned(s.text(translated)))
}
#[unsafe(no_mangle)]
unsafe extern "C" fn studio_export(handle: *const Studio, folder: *const c_char) -> *mut c_char {
    let Some(s) = (unsafe { handle.as_ref() }) else {
        return owned("Нет результата");
    };
    let Some(dir) = (unsafe { utf8(folder) }) else {
        return owned("Проверь папку");
    };
    s.export(Path::new(dir))
        .err()
        .map_or(ptr::null_mut(), owned)
}
unsafe fn corrections(json: *const c_char) -> super::Result<Vec<Correction>> {
    const INVALID: &str = "Не удалось прочитать правки";
    let data = unsafe { utf8(json) }.ok_or(INVALID)?;
    serde_json::from_str(data).map_err(|_| INVALID)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn studio_suggest(
    handle: *const Studio,
    root: *const c_char,
    json: *const c_char,
    error: *mut *mut c_char,
) -> *mut SuggestionJob {
    let start = || {
        let session = unsafe { handle.as_ref() }.ok_or("Нет результата")?;
        let dir = unsafe { utf8(root) }.ok_or("Проверь модели перевода.")?;
        session.suggest(dir.into(), &unsafe { corrections(json) }?)
    };
    match start() {
        Ok(job) => Box::into_raw(Box::new(job)),
        Err(e) => {
            if let Some(out) = unsafe { error.as_mut() } {
                *out = owned(e);
            }
            ptr::null_mut()
        }
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn studio_suggestions_poll(job: *mut SuggestionJob) -> *mut c_char {
    // SAFETY: polled and released only from the editor's main thread.
    let Some(job) = (unsafe { job.as_mut() }) else {
        return ptr::null_mut();
    };
    serde_json::to_vec(&job.poll()).map_or(ptr::null_mut(), owned)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn studio_suggestions_free(job: *mut SuggestionJob) {
    if !job.is_null() {
        drop(unsafe { Box::from_raw(job) });
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn studio_revise(
    handle: *const Studio,
    json: *const c_char,
    folder: *const c_char,
) -> *mut c_char {
    let save = || {
        let session = unsafe { handle.as_ref() }.ok_or("Нет результата")?;
        let edits = unsafe { corrections(json) }?;
        let dir = unsafe { utf8(folder) }
            .filter(|s| !s.is_empty())
            .map(Path::new);
        session.revise(&edits, dir)
    };
    save().err().map_or(ptr::null_mut(), owned)
}

#[unsafe(no_mangle)]
extern "C" fn studio_wav_new() -> *mut AudioExport {
    Box::into_raw(Box::<AudioExport>::default())
}

#[unsafe(no_mangle)]
unsafe extern "C" fn studio_wav_run(
    job: *const AudioExport,
    handle: *const Studio,
    folder: *const c_char,
    track: i32,
    error: *mut *mut c_char,
) -> *mut c_char {
    let run = || {
        let session = unsafe { handle.as_ref() }.ok_or("Нет записи.")?;
        let job = unsafe { job.as_ref() }.ok_or("Нет задачи.")?;
        let parent = Path::new(unsafe { utf8(folder) }.ok_or("Проверь папку.")?);
        job.run(session, parent, (track != -1).then_some(track as usize))
    };
    match run() {
        Ok(path) => owned(path.to_string_lossy().as_bytes()),
        Err(e) => {
            if let Some(out) = unsafe { error.as_mut() } {
                *out = owned(e);
            }
            ptr::null_mut()
        }
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn studio_wav_progress(job: *const AudioExport) -> u8 {
    unsafe { job.as_ref() }.map_or(0, AudioExport::progress)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn studio_wav_cancel(job: *const AudioExport) {
    if let Some(job) = unsafe { job.as_ref() } {
        job.cancel();
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn studio_wav_free(job: *mut AudioExport) {
    // SAFETY: both the writer and main queue retain their Swift owner.
    if !job.is_null() {
        drop(unsafe { Box::from_raw(job) });
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn studio_player_new(
    handle: *const Studio,
    start_ms: u64,
    track: i32,
    error: *mut *mut c_char,
) -> *mut Playback {
    let Some(studio) = (unsafe { handle.as_ref() }) else {
        return ptr::null_mut();
    };
    let track = if track == -1 {
        None
    } else {
        Some(track as usize)
    };
    match studio.playback(start_ms, track) {
        Ok(player) => Box::into_raw(Box::new(player)),
        Err(e) => {
            if let Some(out) = unsafe { error.as_mut() } {
                *out = owned(e);
            }
            ptr::null_mut()
        }
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn studio_player_read(
    player: *mut Playback,
    buffer: *mut f32,
    samples: usize,
) -> i32 {
    if player.is_null() || buffer.is_null() || samples > 65536 {
        return -1;
    }
    // SAFETY: the playback queue is the sole owner and supplies samples
    // writable floats. The player retains no pointer into Swift memory.
    unsafe { (*player).read(slice::from_raw_parts_mut(buffer, samples)) }.map_or(-1, |n| n as i32)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn studio_player_free(player: *mut Playback) {
    if !player.is_null() {
        drop(unsafe { Box::from_raw(player) });
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn studio_set_gain(handle: *const Studio, track: usize, percent: u16) -> bool {
    unsafe { handle.as_ref() }.is_some_and(|s| s.set_gain(track, percent))
}
#[unsafe(no_mangle)]
unsafe extern "C" fn studio_pause(handle: *const Studio, paused: bool) {
    if let Some(s) = unsafe { handle.as_ref() } {
        s.pause(paused);
    }
}

// Swift seals all producers before this call. Keep accepting their queued
// packets until studio_stop, with a single cutoff shared by every input.
#[unsafe(no_mangle)]
unsafe extern "C" fn studio_freeze_input_clock(handle: *const Studio) {
    // SAFETY: Swift holds the session until all its capture queues finish.
    if let Some(s) = unsafe { handle.as_ref() }
        && s.mode.streams()
    {
        let mut clock = s.control.time();
        if !s.stopping() {
            let stop = std::time::Instant::now();
            let _ = clock.end.get_or_insert_default().set(stop);
        }
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn studio_stop(handle: *const Studio, error: *const c_char) {
    if let Some(s) = unsafe { handle.as_ref() } {
        if let Some(message) = unsafe { utf8(error) } {
            s.fail(message);
        } else {
            s.stop();
        }
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn studio_free(handle: *mut Studio) {
    // SAFETY: called once from deinit after all input callbacks release their object.
    if !handle.is_null() {
        drop(unsafe { Box::from_raw(handle) });
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn studio_string_free(value: *mut c_char) {
    // SAFETY: the caller returns exactly the allocation produced by owned.
    if !value.is_null() {
        drop(unsafe { CString::from_raw(value) });
    }
}

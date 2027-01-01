//! Local playback through the shared-mode render endpoint. Only the worker
//! owns COM objects. A new seek drops the previous job before taking output.
use super::{Com, audio::enumerator, driver::Watch};
use crate::interface::tr;
use dicktator_core::studio::{Playback, Studio};
use std::{
    cell::RefCell,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use windows::Win32::{Media::Audio::*, System::Com::CLSCTX_ALL};

type Result<T> = std::result::Result<T, &'static str>;
fn output_error() -> &'static str {
    tr(
        "Звук недоступен. Проверь устройство вывода.",
        "Audio unavailable. Check your output device.",
    )
}
static SPEAKERS: Mutex<()> = Mutex::new(());

// A blocked render endpoint must not accumulate waiting threads or seeks.
// Keep only the last replacement. The worker retires as soon as it's empty.
#[derive(Default)]
struct Pending {
    closed: bool,
    next: Option<Box<dyn FnOnce() + Send>>,
}

fn schedule(play: impl FnOnce() + Send + 'static) -> Result<()> {
    thread_local! {
        static WORKER: RefCell<Weak<Mutex<Pending>>> = const { RefCell::new(Weak::new()) };
    }
    WORKER.with_borrow_mut(|worker| {
        // The lock is held only between renders. If caught in that handoff,
        // start a new worker. The previous request has already been cancelled.
        if let Some(queue) = worker.upgrade()
            && let Ok(mut pending) = queue.try_lock()
            && !pending.closed
        {
            pending.next = Some(Box::new(play));
            return Ok(());
        }
        let queue = Arc::new(Mutex::new(Pending::default()));
        *worker = Arc::downgrade(&queue);
        thread::Builder::new()
            .name("studio-play".into())
            .spawn(move || {
                play();
                loop {
                    let mut pending = queue.lock().unwrap_or_else(|e| e.into_inner());
                    let Some(next) = pending.next.take() else {
                        pending.closed = true;
                        break;
                    };
                    drop(pending);
                    next();
                }
            })
            .map(|_| ())
            .map_err(|_| output_error())
    })
}

pub struct Player {
    pub stop: Arc<AtomicBool>,
    position: Arc<AtomicU64>,
    done: mpsc::Receiver<Result<()>>,
    driver: Arc<Watch>,
}

impl Player {
    pub fn start(studio: &Arc<Studio>, offset: u64, track: Option<usize>) -> Result<Self> {
        let (tx, done) = mpsc::channel();
        let position = Arc::new(AtomicU64::new(offset));
        let progress = position.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let driver = Arc::new(Watch::new());
        let watch = driver.clone();
        // A seek queued behind a stuck endpoint must not retain a closed project.
        let studio = Arc::downgrade(studio);
        schedule(move || {
            if flag.load(Ordering::Acquire) || !watch.opening() {
                return;
            }
            let Some(studio) = studio.upgrade() else {
                return;
            };
            let source = studio.playback(offset, track);
            drop(studio);
            let result = source.and_then(|source| {
                let _guard = SPEAKERS.lock().unwrap_or_else(|e| e.into_inner());
                if flag.load(Ordering::Acquire) || !watch.opening() {
                    return Ok(());
                }
                render(source, offset, &progress, &flag, &watch)
            });
            let _ = tx.send(watch.finish().map_err(|_| output_error()).and(result));
        })?;
        Ok(Self {
            stop,
            position,
            done,
            driver,
        })
    }

    pub fn position(&self) -> u64 {
        self.position.load(Ordering::Relaxed)
    }

    pub fn finished(&self) -> Option<Result<()>> {
        match self.done.try_recv() {
            Ok(value) => Some(value),
            Err(mpsc::TryRecvError::Empty) => self.driver.poll(false).map(|_| Err(output_error())),
            Err(mpsc::TryRecvError::Disconnected) => Some(Err(output_error())),
        }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

fn render(
    mut source: Playback,
    offset: u64,
    progress: &AtomicU64,
    stop: &AtomicBool,
    watch: &Watch,
) -> Result<()> {
    let _com = Com::worker().map_err(|_| output_error())?;
    // The shared engine converts to the endpoint's native format. No
    // exclusive access, volume writes or device reconfiguration.
    let format = WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_PCM as u16,
        nChannels: Playback::CHANNELS as u16,
        nSamplesPerSec: Playback::RATE,
        nAvgBytesPerSec: Playback::RATE * 4,
        nBlockAlign: 4,
        wBitsPerSample: 16,
        cbSize: 0,
    };
    unsafe {
        let device = enumerator()
            .and_then(|d| d.GetDefaultAudioEndpoint(eRender, eConsole))
            .map_err(|_| output_error())?;
        let client: IAudioClient = device
            .Activate(CLSCTX_ALL, None)
            .map_err(|_| output_error())?;
        client
            .Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                1_000_000,
                0,
                &format,
                None,
            )
            .map_err(|_| output_error())?;
        let sink: IAudioRenderClient = client.GetService().map_err(|_| output_error())?;
        let capacity = client.GetBufferSize().map_err(|_| output_error())?;
        if capacity == 0 {
            return Err(output_error());
        }
        let mut frames = 0u64;
        let mut eof = false;
        let mut audio = vec![0.; capacity.min(8192) as usize * Playback::CHANNELS];
        let mut last = Instant::now();
        let mut previous = 0;
        while !stop.load(Ordering::Acquire) {
            let buffered = client.GetCurrentPadding().map_err(|_| output_error())?;
            watch.progress().map_err(|_| output_error())?;
            if stop.load(Ordering::Acquire) {
                break;
            }
            let played = frames.saturating_sub(u64::from(buffered));
            if played != previous {
                progress.store(
                    offset + played * 1000 / u64::from(Playback::RATE),
                    Ordering::Relaxed,
                );
                previous = played;
                last = Instant::now();
            } else if last.elapsed() >= Duration::from_secs(5) {
                return Err(output_error());
            }
            if eof && buffered == 0 {
                break;
            }
            let free = capacity.saturating_sub(buffered).min(8192) as usize;
            if !eof && free > 0 {
                let n = source.read(&mut audio[..free * Playback::CHANNELS])?;
                if stop.load(Ordering::Acquire) {
                    break;
                }
                if n == 0 {
                    eof = true;
                    continue;
                }
                let raw = sink
                    .GetBuffer(n as u32)
                    .map_err(|_| output_error())?
                    .cast::<i16>();
                if stop.load(Ordering::Acquire) || watch.progress().is_err() {
                    sink.ReleaseBuffer(n as u32, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)
                        .map_err(|_| output_error())?;
                    break;
                }
                for (i, value) in audio[..n * Playback::CHANNELS].iter().enumerate() {
                    raw.add(i).write_unaligned((value * 32768.).round() as i16);
                }
                sink.ReleaseBuffer(n as u32, 0)
                    .map_err(|_| output_error())?;
                if frames == 0 {
                    if stop.load(Ordering::Acquire) || watch.progress().is_err() {
                        break;
                    }
                    client.Start().map_err(|_| output_error())?;
                }
                frames += n as u64;
            }
            if stop.load(Ordering::Acquire) {
                break;
            }
            thread::sleep(Duration::from_millis(8));
        }
        if frames > 0 {
            client.Stop().map_err(|_| output_error())?;
        }
    }
    Ok(())
}

#[test]
fn a_blocked_output_retains_only_the_latest_seek() {
    let (resume, wait) = mpsc::channel();
    let (report, played) = mpsc::channel();
    let first = report.clone();
    schedule(move || {
        first.send((thread::current().id(), 0)).unwrap();
        let _ = wait.recv();
    })
    .unwrap();
    let (worker, _) = played.recv_timeout(Duration::from_secs(3)).unwrap();
    for offset in 1..=100 {
        let report = report.clone();
        schedule(move || report.send((thread::current().id(), offset)).unwrap()).unwrap();
    }
    drop(report);
    resume.send(()).unwrap();
    assert_eq!(
        played.recv_timeout(Duration::from_secs(3)),
        Ok((worker, 100))
    );
    assert_eq!(
        played.recv_timeout(Duration::from_secs(3)),
        Err(mpsc::RecvTimeoutError::Disconnected)
    );
}

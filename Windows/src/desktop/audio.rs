//! WASAPI shared capture. Studio and hold-to-dictate own independent, short-lived clients.
mod timebase;

use super::{Com, driver::Access};
use std::{
    ptr, slice,
    sync::{OnceLock, mpsc},
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Devices::FunctionDiscovery::PKEY_Device_FriendlyName,
        Foundation::{E_ABORT, E_CHANGED_STATE, E_FAIL},
        Media::{Audio::*, Multimedia::WAVE_FORMAT_IEEE_FLOAT},
        System::Com::{
            CLSCTX_ALL, CoCreateInstance, CoTaskMemFree, STGM_READ,
            StructuredStorage::PropVariantToStringAlloc,
        },
    },
    core::{HSTRING, PWSTR, Result},
};
use windows_sys::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};

#[derive(Clone, Eq, PartialEq)]
pub struct Device {
    pub id: String,
    pub name: String,
}

// GetBuffer reports the first frame in 100 ns units, unlike the raw ticks
// returned by QueryPerformanceCounter. Do the scaling in integer arithmetic.
pub(super) fn qpc_now() -> Option<u64> {
    static FREQUENCY: OnceLock<u64> = OnceLock::new();
    let hz = *FREQUENCY.get_or_init(|| {
        let mut hz = 0;
        unsafe {
            QueryPerformanceFrequency(&mut hz);
        }
        hz.max(0) as u64
    });
    let mut now = 0;
    if hz == 0 || unsafe { QueryPerformanceCounter(&mut now) } == 0 {
        return None;
    }
    let now = u128::from(u64::try_from(now).ok()?) * 10_000_000 / u128::from(hz);
    u64::try_from(now).ok()
}

fn packet_age(first: u64) -> Option<Duration> {
    if first == 0 {
        return None;
    }
    let delay = qpc_now()?.checked_sub(first)?;
    // Match the Studio clock's upper bound on a trustworthy timestamp.
    let age = Duration::from_nanos(delay.checked_mul(100)?);
    (age <= timebase::MAX_AGE).then_some(age)
}

fn packet_stamp(timestamp: u64, flags: u32) -> Option<u64> {
    // A driver can return a negative reference time through the unsigned
    // WASAPI field even without TIMESTAMP_ERROR. Treat this like a missing
    // clock. Studio still applies its empty-queue bound after Pause or Mute.
    (timestamp != 0
        && timestamp <= i64::MAX as u64
        && flags & AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR.0 as u32 == 0)
        .then_some(timestamp)
}

pub(super) enum Packet {
    Empty,
    Skipped,
    Invalid,
    Timed(u64),
    Untimed(Instant),
}

// GetNextPacketSize == 0 proves that the queue was drained, not that
// the endpoint had no packet in progress. Leave an extra full buffer
// behind that observation. Never advance the boundary on a partial read.
#[derive(Clone, Copy)]
pub(super) struct QueueClock {
    since: Instant,
    guard: Duration,
    latest: u64,
}

impl QueueClock {
    pub(super) fn new(frames: Option<u32>, rate: u32) -> Self {
        let guard = frames
            .filter(|&n| n > 0)
            .map_or(Duration::from_secs(3), |n| {
                Duration::from_secs_f64(f64::from(n) / f64::from(rate))
                    .max(Duration::from_millis(200))
                    * 2
            });
        // The first packet can already be in flight when Start returns.
        let now = Instant::now();
        Self {
            since: now.checked_sub(guard).unwrap_or(now),
            guard,
            latest: 0,
        }
    }

    pub(super) fn drained(&mut self, checked: Instant) -> Instant {
        if let Some(bound) = checked.checked_sub(self.guard) {
            self.since = self.since.max(bound);
        }
        self.since
    }

    pub(super) fn max_delay(&self) -> Duration {
        self.since.elapsed()
    }

    // Never turn an expired, future or repeated positive QPC into a
    // newly arrived untimed packet. A separately confirmed device clock
    // is checked in timebase before it reaches the queue bound.
    pub(super) fn age(&mut self, stamp: u64) -> Option<Duration> {
        if stamp <= self.latest {
            return None;
        }
        let age = packet_age(stamp)?;
        // A stale stamp may still be younger than the core's 30 s
        // history but predate the last proven empty device queue.
        if age > self.max_delay() {
            return None;
        }
        self.latest = stamp;
        Some(age)
    }
}

// Frame counts are per channel. Keep complete frames before the stop,
// independently for every GetBuffer, even across loopback discontinuities.
fn retained_frames(
    frames: u32,
    rate: u32,
    age: Option<Duration>,
    delay: Duration,
    stopped_after: Option<Duration>,
) -> usize {
    let scale = |time: Duration| time.as_nanos() * u128::from(rate);
    let frames = u128::from(frames);
    match age {
        Some(age) => (scale(age.saturating_sub(delay)) / 1_000_000_000).min(frames) as usize,
        // Without QPC the packet must end before GetBuffer returned, or
        // before Stop returned if this stream already stopped successfully.
        // A different client's Stop may have held up our final drain.
        None => {
            let late = stopped_after.unwrap_or(delay);
            frames.saturating_sub(scale(late).div_ceil(1_000_000_000)) as usize
        }
    }
}

pub(super) fn frames_until(
    frames: u32,
    rate: u32,
    stamp: Option<u64>,
    stop: Option<Instant>,
    stopped_at: Option<Instant>,
) -> usize {
    match stop {
        None => frames as usize,
        Some(end) => retained_frames(
            frames,
            rate,
            stamp.and_then(packet_age),
            end.elapsed(),
            stopped_at.map(|stopped| stopped.saturating_duration_since(end)),
        ),
    }
}

pub(super) fn enumerator() -> Result<IMMDeviceEnumerator> {
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
}

// GetId and PropVariantToStringAlloc both return COM task allocations.
unsafe fn take_string(value: PWSTR) -> String {
    unsafe {
        let text = value.to_string().unwrap_or_default();
        CoTaskMemFree(Some(value.0.cast()));
        text
    }
}

fn describe(device: IMMDevice) -> Result<Device> {
    unsafe {
        let id = take_string(device.GetId()?);
        let store = device.OpenPropertyStore(STGM_READ)?;
        let prop = store.GetValue(&PKEY_Device_FriendlyName)?;
        let name = PropVariantToStringAlloc(&prop)?;
        Ok(Device {
            id,
            name: take_string(name),
        })
    }
}

pub fn devices() -> Result<Vec<Device>> {
    unsafe {
        let endpoints = enumerator()?.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE)?;
        Ok((0..endpoints.GetCount()?)
            .filter_map(|i| endpoints.Item(i).and_then(describe).ok())
            .filter(|d| !d.id.is_empty() && !d.name.is_empty())
            .collect())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Source {
    Mic(String),
    Speakers,
    Application(super::loopback::Application),
}

// A delayed key-down must not silently switch to the laptop microphone
// if a headset disappears while the previous phrase is finishing.
pub(super) enum DictationMic {
    Selected(String),
    PendingDefault(mpsc::Receiver<String>),
}

impl DictationMic {
    pub fn reserve(&self) -> std::result::Result<std::sync::Arc<Access>, &'static str> {
        let id = match self {
            Self::Selected(id) => id.as_str(),
            Self::PendingDefault(_) => "",
        };
        Access::microphone(id).reserve()
    }

    pub fn deferred(id: &str) -> Self {
        if !id.is_empty() {
            return Self::Selected(id.to_owned());
        }
        // This runs only for a pending press in a verified editor. No
        // persistent watcher, device activation or COM call on the UI thread.
        let (send, snapshot) = mpsc::channel();
        let Ok(lease) = Access::DefaultProbe.reserve() else {
            // Never reuse a snapshot from an earlier press.
            return Self::PendingDefault(snapshot);
        };
        let _ = std::thread::Builder::new()
            .name("check-input".into())
            .spawn(move || {
                let read = || -> Result<String> {
                    let _com = Com::worker()?;
                    unsafe {
                        let device = enumerator()?.GetDefaultAudioEndpoint(eCapture, eConsole)?;
                        Ok(take_string(device.GetId()?))
                    }
                };
                let result = read();
                drop(lease);
                if let Ok(id) = result
                    && !id.is_empty()
                {
                    let _ = send.send(id);
                }
            });
        Self::PendingDefault(snapshot)
    }

    fn request(&self) -> Result<(&str, Option<String>)> {
        match self {
            Self::Selected(id) => Ok((id, None)),
            Self::PendingDefault(snapshot) => {
                // A missing or incomplete snapshot can't authorize a different input.
                let id = snapshot.try_recv().map_err(|_| E_CHANGED_STATE)?;
                Ok(("", Some(id)))
            }
        }
    }
}

// Both WASAPI preparation and Start can block. A release during either
// call takes precedence even over a late device error.
pub(super) fn while_requested<T, E>(
    requested: &impl Fn() -> bool,
    call: impl FnOnce() -> std::result::Result<T, E>,
) -> std::result::Result<Option<T>, E> {
    if !requested() {
        return Ok(None);
    }
    let result = call();
    if requested() {
        result.map(Some)
    } else {
        Ok(None)
    }
}

#[derive(Clone, Copy)]
struct Stopped {
    returned: Instant,
    // The first usable time stamp can arrive after Stop. Freeze the
    // upper bound now, before another client can hold up the drain.
    observed_at: Option<u64>,
}

pub struct Capture {
    reader: IAudioCaptureClient,
    timebase: timebase::Timebase,
    client: IAudioClient,
    process: Option<super::process::Process>,
    pub rate: u32,
    pub channels: usize,
    pub(super) queue: QueueClock,
    received: bool,
    loopback: bool,
    started: bool,
    stopped_at: Option<Stopped>,
    _com: Com,
}

// Ask a two-channel endpoint for both channels. Letting the OS make mono
// here can suppress an inverted copy of the voice before the speech mixer.
// Keep the previous mono request for other layouts or an unknown format.
fn microphone_channels(client: &IAudioClient) -> usize {
    unsafe {
        let Ok(format) = client.GetMixFormat() else {
            return 1;
        };
        if format.is_null() {
            return 1;
        }
        let channels = (*format).nChannels;
        CoTaskMemFree(Some(format.cast()));
        if channels == 2 { 2 } else { 1 }
    }
}

impl Capture {
    pub fn is_microphone(&self) -> bool {
        !self.loopback
    }

    pub fn open(mic: &DictationMic, requested: impl Fn() -> bool) -> Result<Option<Self>> {
        let Some(mut input) = while_requested(&requested, || {
            let (id, expected) = mic.request()?;
            Self::prepare_checked(
                &Source::Mic(id.into()),
                true,
                expected.as_deref(),
                &requested,
            )
        })?
        else {
            return Ok(None);
        };
        // If key-up won the race with Start, dropping the input stops it.
        Ok(while_requested(&requested, || input.start())?.map(|()| input))
    }

    pub fn prepare(source: &Source, requested: &impl Fn() -> bool) -> Result<Self> {
        Self::prepare_checked(source, false, None, requested)
    }

    fn prepare_checked(
        source: &Source,
        dictation: bool,
        expected: Option<&str>,
        requested: &impl Fn() -> bool,
    ) -> Result<Self> {
        let check = || -> Result<()> {
            if requested() {
                Ok(())
            } else {
                Err(E_ABORT.into())
            }
        };
        let com = Com::worker()?;
        check()?;
        let loopback = !matches!(source, Source::Mic(_));
        let mut process = None;
        unsafe {
            let client: IAudioClient = match source {
                Source::Mic(id) => {
                    let devices = enumerator()?;
                    check()?;
                    let device = if id.is_empty() {
                        devices.GetDefaultAudioEndpoint(eCapture, eConsole)?
                    } else {
                        devices.GetDevice(&HSTRING::from(id))?
                    };
                    if let Some(expected) = expected {
                        check()?;
                        if take_string(device.GetId()?) != expected {
                            return Err(E_CHANGED_STATE.into());
                        }
                    }
                    check()?;
                    device.Activate(CLSCTX_ALL, None)?
                }
                Source::Speakers => {
                    let devices = enumerator()?;
                    check()?;
                    let device = devices.GetDefaultAudioEndpoint(eRender, eConsole)?;
                    check()?;
                    device.Activate(CLSCTX_ALL, None)?
                }
                Source::Application(app) => {
                    let (client, owner) = app.open(requested)?;
                    process = Some(owner);
                    client
                }
            };
            check()?;
            let channels = if loopback {
                2
            } else {
                microphone_channels(&client)
            };
            let rate = if dictation {
                dicktator_core::SAMPLE_RATE
            } else {
                48000
            };
            // Keep the floating-point output mix in f32 through software
            // gain, resampling and the meters. Quantize only at the WAV writer.
            let bytes = if loopback { 4 } else { 2 };
            let format = WAVEFORMATEX {
                wFormatTag: if loopback {
                    WAVE_FORMAT_IEEE_FLOAT
                } else {
                    WAVE_FORMAT_PCM
                } as u16,
                nChannels: channels as u16,
                nSamplesPerSec: rate,
                nAvgBytesPerSec: rate * (channels * bytes) as u32,
                nBlockAlign: (channels * bytes) as u16,
                wBitsPerSample: (bytes * 8) as u16,
                cbSize: 0,
            };
            let mut flags =
                AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
            if loopback {
                flags |= AUDCLNT_STREAMFLAGS_LOOPBACK;
            }
            check()?;
            client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                flags,
                2_000_000, // 200 ms in 100 ns units
                0,
                &format,
                None,
            )?;
            check()?;
            let frames = if dictation {
                None
            } else {
                let size = client.GetBufferSize().ok();
                check()?;
                size
            };
            let reader = client.GetService()?;
            Ok(Self {
                reader,
                timebase: timebase::Timebase::default(),
                client,
                process,
                rate,
                channels,
                queue: QueueClock::new(frames, rate),
                received: false,
                loopback,
                started: false,
                stopped_at: None,
                _com: com,
            })
        }
    }

    pub fn start(&mut self) -> Result<()> {
        unsafe { self.client.Start()? }
        self.stopped_at = None;
        self.started = true;
        Ok(())
    }

    pub fn stop(&mut self) -> Result<()> {
        if self.started {
            unsafe { self.client.Stop()? }
            self.stopped_at = Some(Stopped {
                returned: Instant::now(),
                observed_at: self.timebase.observe(None, qpc_now),
            });
            self.started = false;
        }
        Ok(())
    }

    #[cfg(test)]
    pub fn read(&mut self, buffer: &mut Vec<f32>) -> Result<()> {
        self.read_with_cutoff(buffer, &|| None).map(|_| ())
    }

    // Studio must place each packet separately. A silent app may leave
    // an arbitrarily long gap between two queued loopback packets.
    pub fn read_until(
        &mut self,
        buffer: &mut Vec<f32>,
        stop: &OnceLock<Instant>,
    ) -> Result<Packet> {
        self.read_buffers(buffer, &|| stop.get().copied(), true)
    }

    pub fn read_with_cutoff(
        &mut self,
        buffer: &mut Vec<f32>,
        cutoff: &impl Fn() -> Option<Instant>,
    ) -> Result<Option<Duration>> {
        let offset = buffer.len();
        let batch = self.read_buffers(buffer, cutoff, false)?;
        // A late ReleaseBuffer or GetNextPacketSize must not slide
        // previously read, untimestamped audio forward to the stop.
        if let Packet::Untimed(end) = batch
            && let Some(stop) = cutoff()
        {
            let frames = (buffer.len() - offset) / self.channels;
            let span = Duration::from_secs_f64(frames as f64 / f64::from(self.rate));
            return Ok(Some(end.min(stop).elapsed() + span));
        }
        Ok(match batch {
            Packet::Timed(first) => packet_age(first),
            _ => None,
        })
    }

    fn read_buffers(
        &mut self,
        buffer: &mut Vec<f32>,
        cutoff: &impl Fn() -> Option<Instant>,
        single: bool,
    ) -> Result<Packet> {
        let offset = buffer.len();
        let mut first = None;
        let mut untimed_end = None;
        if self.process.as_ref().is_some_and(|p| !p.alive()) {
            return Err(E_FAIL.into());
        }
        unsafe {
            while self.reader.GetNextPacketSize()? != 0 {
                let mut data = ptr::null_mut();
                let (mut frames, mut flags, mut timestamp, mut position) = (0, 0, 0, 0);
                self.reader.GetBuffer(
                    &mut data,
                    &mut frames,
                    &mut flags,
                    if single { Some(&mut position) } else { None },
                    Some(&mut timestamp),
                )?;
                if frames == 0 {
                    if single {
                        return Ok(Packet::Skipped);
                    }
                    break;
                }
                if single && frames as usize > 32_768 / self.channels {
                    self.reader.ReleaseBuffer(frames)?;
                    return Err(E_FAIL.into());
                }
                // Stop or key-up can occur *inside* any of these WASAPI calls.
                let stamp = packet_stamp(timestamp, flags);
                let stop = cutoff();
                // Use the untimed stop bound for a separate clock. The
                // first out-of-range stamp also fails packet_age below.
                let reliable = stamp.filter(|_| !self.timebase.separate());
                let kept = frames_until(
                    frames,
                    self.rate,
                    reliable,
                    stop,
                    self.stopped_at.map(|s| s.returned),
                );
                if kept == 0 {
                    self.reader.ReleaseBuffer(frames)?;
                    if single {
                        return Ok(Packet::Skipped);
                    }
                    break;
                }
                // Sample before copying PCM or waiting on ReleaseBuffer.
                // The first clock probe itself runs only after release.
                let packet = stamp.filter(|_| single).map(|ticks| timebase::Stamp {
                    ticks,
                    frame: position,
                    frames,
                    observed_at: self.timebase.observe(self.stopped_at, qpc_now),
                });
                let samples = kept * self.channels;
                if buffer.len() == offset {
                    first = stamp;
                }
                if first.is_none() {
                    untimed_end = Some(stop.unwrap_or_else(Instant::now));
                }
                // Loopback may have no packets while the selected app is
                // silent. The writer aligns these intervals to the same clock.
                let gap = !self.loopback
                    && self.received
                    && flags & AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY.0 as u32 != 0;
                let silent = flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0;
                if gap || (!silent && data.is_null()) {
                    self.reader.ReleaseBuffer(frames)?;
                    return Err(E_FAIL.into());
                }
                if silent {
                    buffer.resize(buffer.len() + samples, 0.0);
                } else if self.loopback {
                    let bytes = slice::from_raw_parts(data, samples * 4);
                    buffer.extend(
                        bytes
                            .as_chunks::<4>()
                            .0
                            .iter()
                            .map(|v| f32::from_le_bytes(*v)),
                    );
                } else {
                    // Exactly one little-endian i16 per channel per frame.
                    let bytes = slice::from_raw_parts(data, samples * 2);
                    buffer.extend(
                        bytes
                            .as_chunks::<2>()
                            .0
                            .iter()
                            .map(|v| i16::from_le_bytes(*v) as f32 / 32768.0),
                    );
                }
                self.reader.ReleaseBuffer(frames)?;
                self.received = true;
                if let Some(packet) = packet {
                    return Ok(self.timebase.packet(packet, self.queue.guard, &self.client));
                }
                if single || kept < frames as usize || buffer.len() >= 32_768 {
                    break;
                }
            }
            Ok(match (first, untimed_end) {
                (Some(stamp), _) => Packet::Timed(stamp),
                (_, Some(end)) => Packet::Untimed(end),
                _ => Packet::Empty,
            })
        }
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{thread::sleep, time::Duration};

    #[test]
    fn unreported_and_wrapped_driver_times_use_the_untimed_path() {
        let now = qpc_now().unwrap();
        assert_eq!(packet_stamp(0, 0), None);
        assert_eq!(packet_stamp(u64::MAX, 0), None);
        assert_eq!(packet_stamp((-187_739_226_892_i64) as u64, 0), None);
        assert_eq!(packet_stamp(1, 0), Some(1));
        assert_eq!(
            packet_stamp(now, AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR.0 as u32),
            None
        );
        assert_eq!(
            packet_stamp(now, AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY.0 as u32),
            Some(now)
        );
        let mut clock = QueueClock::new(None, 48_000);
        assert_eq!(clock.guard, Duration::from_secs(3));
        assert_eq!(clock.age(u64::MAX), None);
        assert_eq!(clock.age(now.saturating_sub(310_000_000)), None);
        assert_eq!(clock.age(now.saturating_sub(50_000_000)), None);
        assert!(clock.age(now).is_some());
        assert_eq!(clock.age(now), None);
        assert_eq!(clock.age(now - 1), None);
    }

    #[test]
    fn an_empty_queue_still_protects_the_device_buffer_and_an_inflight_packet() {
        let mut clock = QueueClock::new(Some(4_800), 48_000);
        let start = clock.since;
        assert_eq!(clock.drained(start + Duration::from_millis(300)), start);
        assert_eq!(
            clock.drained(start + Duration::from_millis(900)),
            start + Duration::from_millis(500)
        );
        let larger = QueueClock::new(Some(24_000), 48_000);
        assert_eq!(larger.guard, Duration::from_secs(1));
    }

    #[test]
    fn delayed_wasapi_reads_preserve_only_frames_before_key_up_or_stop() {
        let delay = Duration::from_secs(3);
        let frames =
            |age| retained_frames(160, 16_000, Some(Duration::from_millis(age)), delay, None);
        // Several queued packets, then a discontinuity and a late packet.
        assert_eq!(
            [frames(3020), frames(3010), frames(3005), frames(2900)],
            [160, 160, 80, 0]
        );
        let stereo = retained_frames(480, 48_000, Some(Duration::from_millis(3005)), delay, None);
        assert_eq!(stereo * 2, 480);
        assert_eq!(frames(3000), 0);
    }

    #[test]
    fn a_missing_packet_timestamp_cannot_admit_a_late_sample() {
        let frames = |delay| retained_frames(160, 16_000, None, delay, None);
        assert_eq!(frames(Duration::ZERO), 160);
        assert_eq!(frames(Duration::from_millis(5)), 80);
        assert_eq!(frames(Duration::from_nanos(5_000_001)), 79);
        assert_eq!(frames(Duration::from_secs(1)), 0);
        // Stop is quantized to whole source frames, including a
        // 48 kHz endpoint whose clock is independent of the system.
        for (ns, expected) in [(5_000_000, 240), (5_000_001, 239), (10_000_000, 0)] {
            let delay = Duration::from_nanos(ns);
            assert_eq!(retained_frames(480, 48_000, None, delay, None), expected);
            assert_eq!(
                retained_frames(480, 48_000, None, Duration::from_secs(4), Some(delay)),
                expected
            );
        }
        // An untimestamped microphone stopped 1 ms after the request.
        // A 4 s stall on a second endpoint cannot cost another 9 ms.
        assert_eq!(
            retained_frames(
                160,
                16_000,
                None,
                Duration::from_secs(4),
                Some(Duration::from_millis(1))
            ),
            144
        );
    }

    #[test]
    fn key_up_during_a_device_call_discards_a_late_success_or_error() {
        use std::cell::Cell;
        let held = Cell::new(true);
        let requested = || held.get();
        for result in [Ok(()), Err("late device error")] {
            held.set(true);
            assert_eq!(
                while_requested(&requested, || {
                    held.set(false);
                    result
                }),
                Ok(None)
            );
            let start: std::result::Result<Option<()>, ()> =
                while_requested(&requested, || panic!("started after key-up"));
            assert_eq!(start, Ok(None));
        }
    }

    #[test]
    fn delayed_capture_fails_closed_when_the_default_is_unknown() {
        let (send, snapshot) = mpsc::channel();
        let mic = DictationMic::PendingDefault(snapshot);
        assert_eq!(mic.request().unwrap_err().code(), E_CHANGED_STATE);
        send.send("headset".into()).unwrap();
        assert_eq!(mic.request().unwrap(), ("", Some("headset".to_owned())));
        drop(send);
        assert_eq!(mic.request().unwrap_err().code(), E_CHANGED_STATE);
        assert_eq!(
            DictationMic::deferred("fixed").request().unwrap(),
            ("fixed", None)
        );
    }

    #[test]
    #[ignore = "requires a configured test audio source"]
    fn shared_capture() {
        let _com = Com::worker().unwrap();
        let devices = devices().unwrap();
        assert!(!devices.is_empty());
        let (send, snapshot) = mpsc::channel();
        send.send("a-previously-connected-device".into()).unwrap();
        let rejected = Capture::open(&DictationMic::PendingDefault(snapshot), || true);
        assert_eq!(rejected.err().unwrap().code(), E_CHANGED_STATE);
        for id in ["", &devices[0].id] {
            let mut capture = Capture::open(&DictationMic::Selected(id.to_owned()), || true)
                .unwrap()
                .unwrap();
            let mut buffer = vec![];
            for _ in 0..30 {
                sleep(Duration::from_millis(10));
                capture.read(&mut buffer).unwrap();
            }
            capture.stop().unwrap();
            capture.read(&mut buffer).unwrap();
            assert!(buffer.len() > 2400, "got {} samples", buffer.len());
            assert!(buffer.iter().all(|v| v.abs() <= 1.0));
        }
    }
}

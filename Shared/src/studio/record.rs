use super::{
    Control, Result,
    audio::{self, Resampler},
    export::Wave,
};
use std::{
    path::Path,
    sync::mpsc::{Receiver, RecvTimeoutError, SyncSender},
    time::Duration,
};

pub(super) enum Input {
    Audio(Packet),
    // A producer confirmed that its queue contains no earlier audio.
    // Keep this marker in the same channel as PCM to preserve ordering.
    Idle { track: usize, through: Duration },
}

pub(super) struct Packet {
    pub track: usize,
    pub rate: u32,
    pub channels: usize,
    pub samples: Vec<f32>,
    pub end: Duration,
    pub timed: bool,
}
pub(super) struct Block {
    pub track: usize,
    pub pcm: Vec<f32>,
}

// The writer must keep consuming device packets even when recognition
// falls behind. Once input is sealed, backpressure is safe and prevents
// losing the last syllable just because the speech queue is full.
enum SpeechQueue<'a> {
    Capture(&'a SyncSender<Block>),
    Drain(&'a SyncSender<Block>),
    Behind,
}

impl SpeechQueue<'_> {
    fn send(&mut self, block: Block) {
        let failed = match self {
            Self::Capture(tx) => tx.try_send(block).is_err(),
            Self::Drain(tx) => tx.send(block).is_err(),
            Self::Behind => return,
        };
        if failed {
            *self = Self::Behind;
        }
    }

    fn seal(&mut self) {
        if let Self::Capture(tx) = *self {
            *self = Self::Drain(tx);
        }
    }

    fn check(&self, recording: bool) -> Result<()> {
        match self {
            Self::Behind if recording => {
                Err("Дорожки записаны. Обработай их в «Файлах» для полной расшифровки.")
            }
            Self::Behind => Err("Распознавание не успевает за звуком"),
            _ => Ok(()),
        }
    }
}

struct Source {
    envelope: super::waveform::Envelope,
    index: usize,
    frames: u64,
    filter: Resampler,
    wav: Option<Wave>,
    pending: Vec<f32>,
}

impl Source {
    fn new(index: usize, rate: u32, channels: usize, folder: Option<&Path>) -> Result<Self> {
        Ok(Self {
            envelope: super::waveform::Envelope::new(rate, channels),
            index,
            frames: 0,
            filter: Resampler::new(rate, channels)?,
            wav: folder
                .map(|dir| Wave::new(dir, index, rate, channels))
                .transpose()?,
            pending: Vec::new(),
        })
    }
    fn duration(&self) -> Duration {
        Duration::from_secs_f64(self.frames as f64 / self.filter.rate as f64)
    }
    fn write(&mut self, samples: &[f32], end: bool, speech: &mut SpeechQueue<'_>) -> Result<()> {
        if let Some(wav) = &mut self.wav {
            wav.write(samples)?;
            self.envelope.push(samples);
            if end {
                wav.finish()?;
            }
        }
        self.frames += (samples.len() / self.filter.channels) as u64;
        if !matches!(speech, SpeechQueue::Behind) {
            self.pending.extend(self.filter.convert(samples, end));
            if (end || self.pending.len() >= 800) && !self.pending.is_empty() {
                let block = Block {
                    track: self.index,
                    pcm: std::mem::take(&mut self.pending),
                };
                speech.send(block);
            }
        }
        Ok(())
    }

    fn pad(&mut self, until: Duration, speech: &mut SpeechQueue<'_>) -> Result<()> {
        let target = (until.as_secs_f64() * self.filter.rate as f64).round() as u64;
        let mut gap = target.saturating_sub(self.frames);
        let silence = [0.; 8192];
        while gap > 0 {
            let n = gap.min(4096);
            self.write(&silence[..n as usize * self.filter.channels], false, speech)?;
            gap -= n;
        }
        Ok(())
    }

    fn accept(&mut self, mut packet: Packet, speech: &mut SpeechQueue<'_>) -> Result<()> {
        if packet.rate != self.filter.rate || packet.channels != self.filter.channels {
            return Err("Формат источника изменился. Запусти запись заново.");
        }
        let frames = packet.samples.len() / packet.channels;
        if frames == 0 {
            return Ok(());
        }
        let start = packet
            .end
            .saturating_sub(Duration::from_secs_f64(frames as f64 / packet.rate as f64));
        // WASAPI loopback can deliver no packets at all while an app is idle.
        // Align the first packet and real gaps. Ignore ordinary scheduler jitter.
        let gap = if packet.timed { 8 } else { 120 };
        if self.frames == 0 || start > self.duration() + Duration::from_millis(gap) {
            self.pad(start, speech)?;
        } else if packet.timed && start.abs_diff(self.duration()) > Duration::from_millis(3) {
            // Independent input and render clocks can differ by tens of ppm.
            // Slew by at most one frame per packet at a low-energy transition.
            // Never drop an entire delayed packet to catch up with another lane.
            nudge(
                &mut packet.samples,
                packet.channels,
                start > self.duration(),
            );
        }
        self.write(&packet.samples, false, speech)
    }
}

fn nudge(samples: &mut Vec<f32>, channels: usize, lengthen: bool) {
    let frames = samples.len() / channels;
    if frames < 16 {
        return;
    }
    let mut best = channels;
    let mut cost = f32::MAX;
    for frame in 1..frames - 1 {
        let i = frame * channels;
        let mut delta = 0.;
        for j in i..i + channels {
            delta += (samples[j - channels] - samples[j]).abs()
                + (samples[j + channels] - samples[j]).abs();
        }
        if delta < cost {
            best = i;
            cost = delta;
            if cost == 0. {
                break;
            }
        }
    }
    if lengthen {
        let old = samples.len();
        samples.resize(old + channels, 0.);
        samples.copy_within(best..old, best + channels);
        for i in best..best + channels {
            samples[i] = (samples[i - channels] + samples[i + channels]) * 0.5;
        }
    } else {
        samples.drain(best..best + channels);
    }
}

pub(super) fn collect(
    control: &Control,
    count: usize,
    folder: Option<&Path>,
    rx: Receiver<Input>,
    speech: SyncSender<Block>,
    checkpoints: Option<SyncSender<u64>>,
) -> Result<()> {
    let mut sources: Vec<Option<Source>> = (0..count).map(|_| None).collect();
    let mut speech = SpeechQueue::Capture(&speech);
    let mut checked = Duration::ZERO;
    let mut next_checkpoint = 5_000;
    loop {
        // A quiet loopback and a stalled capture queue look identical from
        // the writer. Only advance a lane from its own packets, a confirmed
        // idle boundary, or the final drain after every producer has stopped.
        let now = match rx.recv_timeout(Duration::from_millis(25)) {
            Ok(Input::Audio(packet)) => {
                let index = packet.track;
                let peak = packet
                    .samples
                    .iter()
                    .fold(0f32, |p, v| p.max(audio::sample(*v).abs()));
                {
                    let mut state = control.lock();
                    let meter = &mut state.view.meters[index];
                    meter.level = (100. * peak.sqrt()).round() as u8;
                    meter.active |= peak > 1e-5;
                }
                let source = match &mut sources[index] {
                    Some(s) => s,
                    slot => slot.insert(Source::new(index, packet.rate, packet.channels, folder)?),
                };
                let end = packet.end;
                source.accept(packet, &mut speech)?;
                end
            }
            Ok(Input::Idle { track, through }) => {
                if let Some(source) = &mut sources[track]
                    && source.duration() < through
                {
                    control.lock().view.meters[track].level = 0;
                    source.pad(through, &mut speech)?;
                }
                through
            }
            Err(RecvTimeoutError::Timeout) if !control.stopped() => continue,
            Err(_) => break,
        };
        if folder.is_none() {
            speech.check(false)?;
        }
        if now >= checked + Duration::from_millis(100) {
            checked = now;
            // Never let a slow checkpoint or an unavailable disk delay
            // recording. Publish only audio covered by every WAV header.
            if let Some(tx) = &checkpoints
                && now.as_millis() >= u128::from(next_checkpoint)
            {
                let through = sources
                    .iter()
                    .map(|s| {
                        s.as_ref()
                            .and_then(|s| s.wav.as_ref())
                            .map_or(0, Wave::flushed_ms)
                    })
                    .min()
                    .unwrap_or_default();
                if through >= next_checkpoint && tx.try_send(through).is_ok() {
                    next_checkpoint = through + 15_000;
                }
            }
        }
    }
    speech.seal();
    let mut duration = control.time().duration();
    for src in sources.iter().flatten() {
        duration = duration.max(src.duration());
    }
    control.lock().view.duration_ms = duration.as_millis() as u64;
    let mut rows = Vec::with_capacity(count);
    for (i, src) in sources.into_iter().enumerate() {
        // Keep the same timeline even if a selected app never played any sound.
        let mut src = match src {
            Some(s) => s,
            None if folder.is_some() => Source::new(i, 48000, 2, folder)?,
            None => continue,
        };
        src.pad(duration, &mut speech)?;
        src.write(&[], true, &mut speech)?;
        if folder.is_some() {
            rows.push(src.envelope.finish(duration.as_millis() as u64));
        }
    }
    let _ = control.waveform.set(std::sync::Arc::new(rows));
    speech.check(folder.is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_capture_keeps_writing_after_an_overflow_and_never_claims_live_audio_was_saved() {
        let (tx, rx) = std::sync::mpsc::sync_channel(0);
        let mut queue = SpeechQueue::Capture(&tx);
        let dir = super::super::export::create_folder(&std::env::temp_dir()).unwrap();
        let mut source = Source::new(0, 16000, 1, Some(&dir)).unwrap();
        source.write(&[0.25; 1200], false, &mut queue).unwrap();
        assert!(matches!(queue, SpeechQueue::Behind));
        assert_eq!(
            rx.try_recv().err(),
            Some(std::sync::mpsc::TryRecvError::Empty)
        );
        source.write(&[-0.25; 1600], false, &mut queue).unwrap();
        queue.seal();
        source.write(&[], true, &mut queue).unwrap();
        assert_eq!(
            queue.check(false),
            Err("Распознавание не успевает за звуком")
        );
        assert!(queue.check(true).unwrap_err().contains("Дорожки записаны"));
        let mut file = hound::WavReader::open(dir.join("track-01.wav")).unwrap();
        let samples = file
            .samples::<i16>()
            .map(|v| v.unwrap())
            .collect::<Vec<_>>();
        assert_eq!(samples.len(), 2800);
        assert_eq!((&samples[0], &samples[2799]), (&8192, &-8192));
        drop(file);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn drain_respects_queue_capacity_and_forwards_a_partial_last_frame_once() {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let writer = std::thread::spawn(move || {
            let mut source = Source::new(0, 16000, 1, None).unwrap();
            let mut queue = SpeechQueue::Capture(&tx);
            source.write(&[0.25; 800], false, &mut queue).unwrap();
            source.write(&[-0.25; 17], false, &mut queue).unwrap();
            queue.seal();
            source.write(&[], true, &mut queue).unwrap();
            queue.check(false).unwrap();
        });
        let blocks = rx.into_iter().map(|block| block.pcm).collect::<Vec<_>>();
        writer.join().unwrap();
        assert_eq!(blocks.concat(), [vec![0.25; 800], vec![-0.25; 17]].concat());
    }

    #[test]
    fn tracks_preserve_leading_silence_and_are_aligned() {
        let (tx, rx) = std::sync::mpsc::sync_channel(64);
        let mut src = Source::new(1, 48000, 2, None).unwrap();
        let mut speech = SpeechQueue::Capture(&tx);
        src.accept(
            Packet {
                track: 1,
                channels: 2,
                rate: 48000,
                samples: vec![0.5; 9600],
                end: Duration::from_millis(350),
                timed: false,
            },
            &mut speech,
        )
        .unwrap();
        src.pad(Duration::from_secs(1), &mut speech).unwrap();
        src.write(&[], true, &mut speech).unwrap();
        speech.check(false).unwrap();
        let data: Vec<f32> = rx.try_iter().flat_map(|chunk| chunk.pcm).collect();
        assert_eq!(data.len(), 16000);
        assert!(data[..3950].iter().all(|v| *v == 0.));
        assert!((data[4100] - 0.5).abs() < 0.001);
        assert!(data[5700..].iter().all(|v| *v == 0.));
    }

    #[test]
    fn speech_recovers_inverted_and_one_sided_stereo_without_rewriting_recorded_audio() {
        use crate::studio::export::create_folder;
        let dir = create_folder(&std::env::temp_dir()).unwrap();
        let (tx, rx) = std::sync::mpsc::sync_channel(8);
        let mut source = Source::new(0, 16000, 2, Some(&dir)).unwrap();
        let mut speech = SpeechQueue::Capture(&tx);
        let input = (0..1607)
            .map(|n| if n % 2 == 0 { 0.5 } else { -0.25 })
            .collect::<Vec<_>>();
        let stereo = input
            .iter()
            .enumerate()
            .flat_map(|(n, &v)| match (n / 160) % 3 {
                0 => [v, -v],
                1 => [v, 0.],
                _ => [0., v],
            })
            .collect::<Vec<_>>();
        for packet in stereo.chunks(234) {
            source.write(packet, false, &mut speech).unwrap();
        }
        source.write(&[], true, &mut speech).unwrap();
        speech.check(false).unwrap();
        let pcm = rx
            .try_iter()
            .flat_map(|block| block.pcm)
            .collect::<Vec<_>>();
        assert_eq!(pcm, input);
        let file = dir.join("track-01.wav");
        let mut wav = hound::WavReader::open(&file).unwrap();
        assert_eq!(wav.spec().channels, 2);
        let recorded = wav
            .samples::<i16>()
            .map(|v| v.unwrap() as f32 / 32768.)
            .collect::<Vec<_>>();
        assert_eq!(recorded, stereo);
        drop(wav);
        let mut imported = Vec::new();
        audio::decode_file(&file, None, |samples, _, _| {
            imported.extend_from_slice(samples);
            Ok(())
        })
        .unwrap();
        assert_eq!(imported, input);
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn two_tracks(clock: super::super::Clock) -> Control {
        use super::super::Meter;
        let control = Control {
            restore_waveform: std::sync::Once::new(),
            state: Default::default(),
            waveform: Default::default(),
            media: Default::default(),
            stop: Default::default(),
            clock: std::sync::Mutex::new(clock),
        };
        control.lock().view.meters = vec![Meter::default(); 2];
        control
    }

    fn delayed_inputs(inputs: Vec<Input>, expected: [&[f32]; 2]) {
        let frames = expected[0].len();
        assert_eq!(expected[1].len(), frames);
        let control = two_tracks(super::super::Clock {
            start: None,
            end: None,
            before: Duration::from_secs_f64(frames as f64 / 16000.),
            history: Default::default(),
            gains: Vec::new(),
        });
        let (tx, rx) = std::sync::mpsc::sync_channel(inputs.len());
        for message in inputs {
            tx.send(message).unwrap();
        }
        drop(tx);
        let (speech, out) = std::sync::mpsc::sync_channel(64);
        let dir = super::super::export::create_folder(&std::env::temp_dir()).unwrap();
        collect(&control, 2, Some(&dir), rx, speech, None).unwrap();
        let mut pcm = [Vec::new(), Vec::new()];
        for block in out {
            pcm[block.track].extend(block.pcm);
        }
        let wav: Vec<Vec<_>> = (1..=2)
            .map(|i| {
                hound::WavReader::open(dir.join(format!("track-{i:02}.wav")))
                    .unwrap()
                    .samples::<i16>()
                    .map(|v| v.unwrap() as f32 / 32768.)
                    .collect()
            })
            .collect();
        std::fs::remove_dir_all(dir).unwrap();
        assert_eq!(control.lock().view.duration_ms, (frames / 16) as u64);
        for (i, reference) in expected.into_iter().enumerate() {
            assert_eq!(wav[i].len(), frames);
            assert_eq!(pcm[i].len(), frames);
            assert_eq!(wav[i], reference);
            assert_eq!(pcm[i], reference);
        }
    }

    #[test]
    fn untimed_devices_keep_private_packets_out_of_both_wav_and_speech() {
        use super::super::{Clock, Gain, Mode, Studio, Track};
        use std::{sync::Arc, time::Instant};

        let ms = Duration::from_millis;
        let start = Instant::now() - ms(2000);
        let (tx, rx) = std::sync::mpsc::sync_channel(32);
        let studio = Studio {
            control: Arc::new(two_tracks(Clock {
                start: Some(start),
                end: None,
                before: Duration::ZERO,
                history: Default::default(),
                gains: vec![Gain::new(100), Gain::new(100)],
            })),
            revision_gate: Default::default(),
            tx,
            mode: Mode::Record,
            tracks: ["ru", "en"]
                .map(|s| Track {
                    name: s.into(),
                    language: s.into(),
                })
                .to_vec(),
            input: None,
        };
        // Replay 100 ms packets without sleeping. Freeze placement at each
        // arrival and include replay delay in the 400 ms device queue bound.
        let at = |time| {
            let end = start + ms(time);
            studio.control.time().end = Some(Arc::new(end.into()));
            end
        };
        let send = |time, levels: [i8; 2]| {
            let end = at(time);
            for (track, level) in levels.into_iter().enumerate() {
                let block = [f32::from(level) / 8.; 1600];
                assert!(studio.feed_device(track, 16000, 1, &block, None, end.elapsed() + ms(400)));
            }
        };
        // ±7 are private markers. Only the muted track has to wait for
        // its queue to clear, while a pause closes both inputs.
        send(100, [1, -1]);
        studio.control.time().gains[0].set(0, ms(100));
        send(200, [7, -2]);
        studio.control.time().gains[0].set(100, ms(200));
        send(300, [7, -3]);
        send(600, [2, -4]);
        studio.control.time().set_paused(true);
        send(700, [7, -7]);
        at(900);
        studio.control.time().set_paused(false);
        send(1000, [7, -7]);
        send(1300, [3, -5]);
        studio.control.time().gains[1].set(0, ms(1000));
        send(1400, [4, -7]);
        studio.control.time().gains[1].set(100, ms(1100));
        send(1500, [5, -7]);
        send(1800, [6, -6]);
        studio.stop();
        assert_eq!(studio.control.time().duration(), ms(1500));

        let pcm = |levels: [i8; 15]| {
            levels
                .into_iter()
                .flat_map(|v| [f32::from(v) / 8.; 1600])
                .collect::<Vec<_>>()
        };
        delayed_inputs(
            rx.try_iter().collect(),
            [
                &pcm([1, 0, 0, 0, 0, 2, 0, 0, 0, 3, 4, 5, 0, 0, 6]),
                &pcm([-1, -2, -3, 0, 0, -4, 0, 0, 0, -5, 0, 0, 0, 0, -6]),
            ],
        );
    }

    fn tone(track: usize, end_ms: u64, length_ms: usize, level: f32) -> Input {
        Input::Audio(Packet {
            track,
            rate: 16000,
            channels: 1,
            samples: vec![level; length_ms * 16],
            end: Duration::from_millis(end_ms),
            timed: true,
        })
    }

    #[test]
    fn confirmed_idle_advances_only_its_lane_once_and_never_consumes_the_next_packet() {
        let idle = |ms| Input::Idle {
            track: 0,
            through: Duration::from_millis(ms),
        };
        let audio = vec![
            tone(0, 600, 0, 0.), // format notification can arrive late
            tone(1, 0, 0, 0.),
            tone(0, 100, 100, 0.125),
            idle(600),
            idle(600),
            idle(550),
            tone(1, 700, 700, -0.25),
            tone(0, 700, 100, 0.5),
        ];
        let first = [vec![0.125; 1600], vec![0.; 8000], vec![0.5; 1600]].concat();
        delayed_inputs(audio, [&first, &vec![-0.25; 11200]]);
    }

    #[test]
    fn a_slow_input_keeps_its_initial_packets_when_the_other_input_is_ahead() {
        let mut audio = vec![tone(0, 0, 0, 0.), tone(1, 0, 0, 0.)];
        for (i, sample) in [(1, 0.25), (0, -0.5)] {
            for n in 1..=6 {
                audio.push(tone(i, n * 100, 100, sample));
            }
        }
        delayed_inputs(audio, [&vec![-0.5; 9600], &vec![0.25; 9600]]);
    }

    #[test]
    fn one_long_callback_and_a_real_gap_keep_the_same_timeline() {
        let audio = vec![
            tone(0, 0, 0, 0.),
            tone(1, 0, 0, 0.),
            tone(0, 600, 600, -0.25),
            tone(1, 100, 100, 0.25),
            tone(1, 600, 200, 0.5),
        ];
        let second = [vec![0.25; 1600], vec![0.; 4800], vec![0.5; 3200]].concat();
        delayed_inputs(audio, [&vec![-0.25; 9600], &second]);
    }

    #[test]
    fn device_times_preserve_small_gaps_and_limit_clock_drift() {
        // Simulate the file writer without speech so no inference or device
        // speed affects the two clocks. One packet per 100 ms.
        let mut speech = SpeechQueue::Behind;
        for skew in [-12_i64, 12] {
            let mut lane = Source::new(0, 16000, 1, None).unwrap();
            for n in 1..=3600 {
                let end = Duration::from_micros((n * (100000 + skew)) as u64);
                lane.accept(
                    Packet {
                        track: 0,
                        rate: 16000,
                        channels: 1,
                        samples: vec![0.2; 1600],
                        end,
                        timed: true,
                    },
                    &mut speech,
                )
                .unwrap();
                assert!(end.abs_diff(lane.duration()) < Duration::from_millis(4));
            }
            let end = lane.duration() + Duration::from_millis(145);
            lane.accept(
                Packet {
                    track: 0,
                    rate: 16000,
                    channels: 1,
                    samples: vec![0.2; 1600],
                    end,
                    timed: true,
                },
                &mut speech,
            )
            .unwrap();
            assert_eq!(lane.duration(), end);
        }
        let mut stereo = [0.1, -0.2].repeat(64);
        nudge(&mut stereo, 2, true);
        assert_eq!(stereo, [0.1, -0.2].repeat(65));
        nudge(&mut stereo, 2, false);
        assert_eq!(stereo, [0.1, -0.2].repeat(64));
    }
}

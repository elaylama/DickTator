//! Opt-in hardware/CI checks. The children create synthetic audio sessions.
//! No microphone, user app or whole-system loopback is opened by this test.
use super::{Application, applications, supported};
use crate::desktop::{
    Com,
    audio::{Capture, Source, enumerator},
};
use std::{
    process::{Child, Command},
    thread,
    time::{Duration, Instant},
};
use windows::Win32::{Media::Audio::*, System::Com::CLSCTX_ALL};

struct Player(Child);

impl Player {
    fn new(frequency: u32) -> Self {
        let executable = std::env::current_exe().unwrap();
        let child = Command::new(executable)
            .env("DICKTATOR_TEST_FREQUENCY", frequency.to_string())
            .args([
                "--exact",
                "desktop::loopback::check::test_player",
                "--ignored",
                "--nocapture",
            ])
            .spawn()
            .unwrap();
        Self(child)
    }
    fn id(&self) -> u32 {
        self.0.id()
    }
}
impl Drop for Player {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

const RATE: u32 = 48_000;

#[test]
#[ignore = "internal test child. Only runs with DICKTATOR_TEST_FREQUENCY"]
fn test_player() {
    let Ok(request) = std::env::var("DICKTATOR_TEST_FREQUENCY") else {
        return;
    };
    let frequency = request.parse::<u32>().unwrap();
    let _com = Com::worker().unwrap();
    let start = Instant::now();
    if frequency == 0 {
        thread::sleep(Duration::from_secs(20));
        return;
    }
    let phase = std::f32::consts::TAU * frequency as f32 / RATE as f32;
    unsafe {
        let device = enumerator()
            .unwrap()
            .GetDefaultAudioEndpoint(eRender, eConsole)
            .unwrap();
        let client: IAudioClient = device.Activate(CLSCTX_ALL, None).unwrap();
        let format = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: 2,
            nSamplesPerSec: RATE,
            nAvgBytesPerSec: RATE * 4,
            nBlockAlign: 4,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        client
            .Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
                1_000_000,
                0,
                &format,
                None,
            )
            .unwrap();
        let audio: IAudioRenderClient = client.GetService().unwrap();
        let capacity = client.GetBufferSize().unwrap();
        let mut frame = 0;
        client.Start().unwrap();
        while start.elapsed() < Duration::from_secs(20) {
            let n = capacity - client.GetCurrentPadding().unwrap();
            if n > 0 {
                let buffer = audio.GetBuffer(n).unwrap().cast::<i16>();
                for i in 0..n as usize {
                    let sample = ((phase * (frame % RATE) as f32).sin() * 400.) as i16;
                    buffer.add(2 * i).write_unaligned(sample);
                    buffer.add(2 * i + 1).write_unaligned(sample);
                    frame += 1;
                }
                audio.ReleaseBuffer(n, 0).unwrap();
            }
            thread::sleep(Duration::from_millis(5));
        }
        client.Stop().unwrap();
    }
}

fn level(pcm: &[f32], hz: u32) -> f64 {
    let omega = std::f64::consts::TAU * f64::from(hz) / f64::from(RATE);
    let (mut real, mut imag) = (0., 0.);
    for (i, sample) in pcm.iter().step_by(2).enumerate() {
        let (s, c) = (i as f64 * omega).sin_cos();
        real += f64::from(*sample) * c;
        imag += f64::from(*sample) * s;
    }
    real.hypot(imag) * 4. / pcm.len() as f64
}

#[test]
#[ignore = "Windows build 20348+ with the Windows Audio service"]
fn process_capture() {
    let _com = Com::worker().unwrap();
    assert!(
        supported(),
        "Process loopback requires build 20348 or later"
    );
    let output = unsafe {
        enumerator()
            .unwrap()
            .GetDefaultAudioEndpoint(eRender, eConsole)
            .is_ok()
    };
    let (a, b) = if output { (520, 1380) } else { (0, 0) };
    println!("Default output endpoint available: {output}");
    let first = Player::new(a);
    let second = Player::new(b);
    let targets = if output {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let apps = applications().unwrap();
            let one = apps.iter().find(|app| app.pid == first.id());
            let two = apps.iter().find(|app| app.pid == second.id());
            if let (Some(x), Some(y)) = (one, two) {
                break [x.clone(), y.clone()];
            }
            assert!(
                Instant::now() < deadline,
                "Test players absent from render session list"
            );
            thread::sleep(Duration::from_millis(50));
        }
    } else {
        [
            Application::describe(first.id()).unwrap(),
            Application::describe(second.id()).unwrap(),
        ]
    };
    super::check_sources(&targets.clone().map(Source::Application))
        .expect("Windows reported overlapping sibling players");
    let mut sources = targets.map(|app| {
        Capture::prepare(&Source::Application(app), &|| true)
            .expect("IAudioClient process loopback activation or initialization failed")
    });
    let mut buffers = [Vec::new(), Vec::new()];
    for source in &mut sources {
        source.start().unwrap();
    }
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(1700) {
        for (source, pcm) in sources.iter_mut().zip(&mut buffers) {
            let mut packet = Vec::new();
            source.read(&mut packet).unwrap();
            pcm.extend_from_slice(&packet);
        }
        thread::sleep(Duration::from_millis(5));
    }
    for source in &mut sources {
        source.stop().unwrap();
    }
    if output {
        for (pcm, (own, other)) in buffers.iter().zip([(a, b), (b, a)]) {
            assert!(pcm.len() >= RATE as usize);
            let own_level = level(pcm, own);
            let other_level = level(pcm, other);
            println!("Selected {own} Hz · {own_level:.5}, other {other} Hz · {other_level:.5}");
            assert!(own_level > 0.0001 && own_level > other_level * 10.);
        }
        println!("Isolated two playing process trees");
    } else {
        for buffer in &buffers {
            let peak = buffer.iter().map(|v| v.abs()).fold(0.0_f32, f32::max);
            println!(
                "Silent client · {} stereo frames, peak {peak:.9}",
                buffer.len() / 2
            );
            assert!(
                buffer.iter().all(|v| v.abs() < 1e-5),
                "Silent process peak {peak:.9}"
            );
        }
        println!("Two silent process clients activated. No render endpoint for the signal test.");
    }
}

#[test]
fn measures_selected_signal_in_interleaved_audio() {
    let pcm = (0..RATE)
        .flat_map(|n| {
            let value = (std::f32::consts::TAU * 520. * n as f32 / RATE as f32).sin() * 0.012;
            [value, value]
        })
        .collect::<Vec<_>>();
    assert!((level(&pcm, 520) - 0.012).abs() < 1e-5);
    assert!(level(&pcm, 1380) < 0.00001);
}

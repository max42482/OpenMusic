//! Turns what the speakers play into a spectrum and beats for the visuals.
//! On Windows it records the speakers (WASAPI loopback), so songs playing in the Spotify
//! app move the visuals too. Elsewhere it listens to OpenMusic's own playback.

use crate::player::{lock, SharedTap, TapBuffer, ANALYSIS_FRAMES};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{ErrorKind, FromSample, SampleFormat, SizedSample};
use rustfft::num_complex::Complex;
use rustfft::{Fft, FftPlanner};
use serde::Serialize;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};

pub const BANDS: usize = 48;
const SIZE: usize = ANALYSIS_FRAMES;
const LOW_HZ: f32 = 35.0;
const HIGH_HZ: f32 = 16_000.0;
/// How many decibels below the loudest recent sound still show; quieter is empty.
const RANGE_DB: f32 = 50.0;
/// About 1.4 seconds of bass energy to compare a new hit against.
const HISTORY: usize = 43;
const FRAME: Duration = Duration::from_millis(33);
const RETRY: Duration = Duration::from_secs(3);

#[derive(Serialize, Clone, PartialEq, Debug)]
pub struct Frame {
    bands: Vec<f32>,
    level: f32,
    bass: f32,
    mid: f32,
    high: f32,
    /// 0 most of the time; 0.4 to 1 on the frame a kick or snare lands, by how hard it hits.
    beat: f32,
}

impl Frame {
    fn silent(&self) -> bool {
        self.beat == 0.0 && self.bands.iter().all(|b| *b == 0.0)
    }
}

pub struct Analyzer {
    fft: Arc<dyn Fft<f32>>,
    window: Vec<f32>,
    buf: Vec<Complex<f32>>,
    bands: [f32; BANDS],
    loudest: f32,
    energy: VecDeque<f32>,
    since_beat: u32,
}

impl Default for Analyzer {
    fn default() -> Self {
        let window = (0..SIZE)
            .map(|i| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / (SIZE - 1) as f32).cos())
            .collect();
        Self {
            fft: FftPlanner::new().plan_fft_forward(SIZE),
            window,
            buf: vec![Complex::default(); SIZE],
            bands: [0.0; BANDS],
            loudest: -50.0,
            energy: VecDeque::with_capacity(HISTORY),
            since_beat: 0,
        }
    }
}

fn smooth(old: f32, new: f32) -> f32 {
    let k = if new > old { 0.65 } else { 0.2 };
    old + (new - old) * k
}

impl Analyzer {
    /// Lets everything sink to zero when nothing is playing.
    pub fn quiet(&mut self) -> Frame {
        for b in &mut self.bands {
            *b = if *b < 0.01 { 0.0 } else { *b * 0.82 };
        }
        self.energy.clear();
        self.frame(44_100, 0.0)
    }

    pub fn analyze(&mut self, mono: &[f32], rate: u32) -> Frame {
        if mono.len() < SIZE || rate == 0 {
            return self.quiet();
        }
        let start = mono.len() - SIZE;
        for (i, slot) in self.buf.iter_mut().enumerate() {
            *slot = Complex::new(mono[start + i] * self.window[i], 0.0);
        }
        self.fft.process(&mut self.buf);

        // A full-scale sine through the Hann window peaks at SIZE / 4, so this makes it 0 dB.
        let scale = (SIZE as f32 / 4.0).powi(2);
        let bin_hz = rate as f32 / SIZE as f32;
        let top = HIGH_HZ.min(rate as f32 / 2.0);
        let mut db = [0.0f32; BANDS];
        for (b, value) in db.iter_mut().enumerate() {
            let (lo, hi) = edges(b, top);
            let first = ((lo / bin_hz).floor() as usize).max(1);
            let last = ((hi / bin_hz).ceil() as usize).clamp(first + 1, SIZE / 2);
            let power = self.buf[first..last].iter().map(|c| c.norm_sqr()).fold(0.0, f32::max) / scale;
            // Music has less energy up high; tilting 3 dB per octave keeps the treble visible.
            *value = 10.0 * (power + 1e-12).log10() + 3.0 * ((lo * hi).sqrt() / 1000.0).log2();
        }

        // Follow the loudest band so the visuals look the same at any volume, but never boost
        // near-silence into noise.
        let peak = db.iter().copied().fold(f32::MIN, f32::max);
        self.loudest = peak.max(self.loudest - 0.1).max(-50.0);
        let floor = self.loudest - RANGE_DB;
        for (band, d) in self.bands.iter_mut().zip(db) {
            *band = smooth(*band, ((d - floor) / RANGE_DB).clamp(0.0, 1.0));
        }

        let kick_bins = ((40.0 / bin_hz) as usize).max(1)..((150.0 / bin_hz).ceil() as usize).max(2);
        let kick: f32 = self.buf[kick_bins].iter().map(|c| c.norm_sqr()).sum::<f32>() / scale;
        let beat = self.detect_beat(kick);
        self.frame(rate, beat)
    }

    fn detect_beat(&mut self, kick: f32) -> f32 {
        self.since_beat = self.since_beat.saturating_add(1);
        let average = if self.energy.is_empty() {
            0.0
        } else {
            self.energy.iter().sum::<f32>() / self.energy.len() as f32
        };
        let mut beat = 0.0;
        // Needs a little history, a clear jump over it, and a gap of about a quarter second.
        if self.energy.len() >= 10 && kick > average * 1.5 && kick > 1e-5 && self.since_beat >= 8 {
            beat = (0.4 + (kick / average - 1.5) / 2.0).clamp(0.4, 1.0);
            self.since_beat = 0;
        }
        if self.energy.len() == HISTORY {
            self.energy.pop_front();
        }
        self.energy.push_back(kick);
        beat
    }

    fn frame(&self, rate: u32, beat: f32) -> Frame {
        let top = HIGH_HZ.min(rate as f32 / 2.0);
        let mut sums = [(0.0f32, 0u32); 3];
        for (b, value) in self.bands.iter().enumerate() {
            let (lo, hi) = edges(b, top);
            let center = (lo * hi).sqrt();
            let group = if center < 150.0 { 0 } else if center < 2000.0 { 1 } else { 2 };
            sums[group].0 += value;
            sums[group].1 += 1;
        }
        let mean = |(sum, n): (f32, u32)| if n == 0 { 0.0 } else { sum / n as f32 };
        let round = |v: f32| (v * 1000.0).round() / 1000.0;
        Frame {
            bands: self.bands.iter().map(|b| round(*b)).collect(),
            level: round(self.bands.iter().sum::<f32>() / BANDS as f32),
            bass: round(mean(sums[0])),
            mid: round(mean(sums[1])),
            high: round(mean(sums[2])),
            beat: round(beat),
        }
    }
}

/// Bands are spaced evenly on a log scale, like hearing.
fn edges(band: usize, top: f32) -> (f32, f32) {
    let at = |i: usize| LOW_HZ * (top / LOW_HZ).powf(i as f32 / BANDS as f32);
    (at(band), at(band + 1))
}

struct Capture {
    _stream: cpal::Stream,
    broken: Arc<AtomicBool>,
    ring: SharedTap,
}

fn output_ids(host: &cpal::Host) -> Vec<cpal::DeviceId> {
    match host.output_devices() {
        Ok(devices) => devices.filter_map(|d| d.id().ok()).collect(),
        Err(e) => {
            eprintln!("openmusic: can't list audio outputs: {e}");
            Vec::new()
        }
    }
}

/// Records every output device, because the default one isn't always where Spotify plays.
/// The visuals then follow whichever has sound. Recording an output only works on Windows.
fn open_all(host: &cpal::Host) -> (Vec<Capture>, Vec<String>) {
    let mut captures = Vec::new();
    let mut errors = Vec::new();
    let devices = match host.output_devices() {
        Ok(d) => d,
        Err(e) => return (captures, vec![format!("can't list audio outputs: {e}")]),
    };
    for device in devices {
        let name = device
            .description()
            .map(|d| d.name().to_string())
            .unwrap_or_else(|_| "unknown output".into());
        match open_loopback(&device) {
            Ok(c) => captures.push(c),
            Err(e) => errors.push(format!("{name}: {e}")),
        }
    }
    (captures, errors)
}

fn open_loopback(device: &cpal::Device) -> Result<Capture, String> {
    let supported = device
        .default_output_config()
        .map_err(|e| format!("can't read the output format: {e}"))?;
    let channels = supported.channels() as usize;
    let rate = supported.sample_rate();
    let config = supported.config();
    let ring: SharedTap = Arc::new(Mutex::new(TapBuffer::default()));
    let broken = Arc::new(AtomicBool::new(false));
    let stream = match supported.sample_format() {
        SampleFormat::F32 => build::<f32>(device, config, &ring, channels, rate, &broken),
        SampleFormat::I16 => build::<i16>(device, config, &ring, channels, rate, &broken),
        SampleFormat::I32 => build::<i32>(device, config, &ring, channels, rate, &broken),
        SampleFormat::U16 => build::<u16>(device, config, &ring, channels, rate, &broken),
        other => Err(format!("output format {other} isn't supported")),
    }?;
    stream.play().map_err(|e| format!("can't start recording: {e}"))?;
    Ok(Capture { _stream: stream, broken, ring })
}

fn build<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    ring: &SharedTap,
    channels: usize,
    rate: u32,
    broken: &Arc<AtomicBool>,
) -> Result<cpal::Stream, String>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let ring = Arc::clone(ring);
    let flag = Arc::clone(broken);
    let mut scratch: Vec<f32> = Vec::new();
    device
        .build_input_stream(
            config,
            move |data: &[T], _: &cpal::InputCallbackInfo| {
                scratch.clear();
                scratch.extend(data.iter().map(|s| f32::from_sample_(*s)));
                lock(&ring).push(&scratch, channels, rate);
            },
            move |e| match e.kind() {
                // A skipped packet is harmless for visuals.
                ErrorKind::Xrun => {}
                ErrorKind::DeviceNotAvailable | ErrorKind::StreamInvalidated | ErrorKind::DeviceChanged => {
                    eprintln!("openmusic: recording the speakers stopped: {e}");
                    flag.store(true, Ordering::Relaxed);
                }
                _ => eprintln!("openmusic: recording the speakers: {e}"),
            },
            None,
        )
        .map_err(|e| format!("can't record it: {e}"))
}

pub fn spawn(app: AppHandle, tap: SharedTap) -> Result<(), String> {
    thread::Builder::new()
        .name("openmusic-visual".into())
        .spawn(move || run(app, tap))
        .map(|_| ())
        .map_err(|e| format!("Can't start the visuals thread: {e}"))
}

fn loudness(mono: &[f32]) -> f32 {
    mono.iter().map(|x| x * x).sum::<f32>() / mono.len().max(1) as f32
}

/// The loudest sound among the recordings and OpenMusic's own playback.
fn pick_samples(captures: &[Capture], tap: &SharedTap) -> Option<(Vec<f32>, u32)> {
    captures
        .iter()
        .map(|c| &c.ring)
        .chain(std::iter::once(tap))
        .filter_map(|ring| {
            let buf = lock(ring);
            buf.fresh().then(|| buf.mono())
        })
        .max_by(|a, b| loudness(&a.0).total_cmp(&loudness(&b.0)))
}

fn run(app: AppHandle, tap: SharedTap) {
    let host = cpal::default_host();
    let mut analyzer = Analyzer::default();
    let mut captures: Vec<Capture> = Vec::new();
    let mut known: Vec<cpal::DeviceId> = Vec::new();
    let mut check_at = Instant::now();
    let mut errors: Vec<String> = Vec::new();
    let mut was_silent = false;
    let mut next = Instant::now();

    loop {
        next += FRAME;
        thread::sleep(next.saturating_duration_since(Instant::now()));
        if Instant::now() > next + FRAME * 4 {
            next = Instant::now();
        }

        // Reopen when a recording broke or speakers or headphones were plugged in or out.
        if cfg!(windows) && Instant::now() >= check_at {
            check_at = Instant::now() + RETRY;
            let ids = output_ids(&host);
            let changed = ids.len() != known.len() || ids.iter().any(|id| !known.contains(id));
            if changed || captures.iter().any(|c| c.broken.load(Ordering::Relaxed)) {
                captures.clear();
                let (opened, failed) = open_all(&host);
                captures = opened;
                known = ids;
                if captures.is_empty() && failed != errors {
                    let message = format!(
                        "The visuals can't hear your speakers, so they only follow songs from your music folders. {}",
                        failed.join("; ")
                    );
                    eprintln!("openmusic: {message}");
                    if let Err(e) = app.emit("visual-error", message) {
                        eprintln!("openmusic: failed to send the visuals error to the window: {e}");
                    }
                }
                errors = failed;
            }
        }

        let frame = match pick_samples(&captures, &tap) {
            Some((mono, rate)) => analyzer.analyze(&mono, rate),
            None => analyzer.quiet(),
        };

        let silent = frame.silent();
        if silent && was_silent {
            continue;
        }
        was_silent = silent;
        if let Err(e) = app.emit("visual", frame) {
            eprintln!("openmusic: failed to send visuals to the window: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::PI;

    fn tone(hz: f32, amp: f32, len: usize) -> Vec<f32> {
        (0..len).map(|i| (2.0 * PI * hz * i as f32 / 44_100.0).sin() * amp).collect()
    }

    fn band_of(hz: f32) -> usize {
        (0..BANDS).find(|b| edges(*b, HIGH_HZ).1 > hz).unwrap()
    }

    #[test]
    fn a_tone_lights_its_own_band() {
        let mut a = Analyzer::default();
        let mono = tone(1000.0, 0.5, SIZE);
        let mut f = a.quiet();
        for _ in 0..10 {
            f = a.analyze(&mono, 44_100);
        }
        let lit = band_of(1000.0);
        assert!(f.bands[lit] > 0.9, "band {lit} = {}", f.bands[lit]);
        assert!(f.bands[2] < 0.3, "low band {}", f.bands[2]);
        assert!(f.mid > f.bass);
    }

    #[test]
    fn same_picture_at_any_volume() {
        let loud = {
            let mut a = Analyzer::default();
            (0..40).map(|_| a.analyze(&tone(200.0, 0.8, SIZE), 44_100)).last().unwrap()
        };
        let soft = {
            let mut a = Analyzer::default();
            (0..40).map(|_| a.analyze(&tone(200.0, 0.05, SIZE), 44_100)).last().unwrap()
        };
        let b = band_of(200.0);
        assert!((loud.bands[b] - soft.bands[b]).abs() < 0.05, "{} vs {}", loud.bands[b], soft.bands[b]);
    }

    #[test]
    fn kicks_are_beats_and_a_steady_hum_is_not() {
        let mut a = Analyzer::default();
        let hum = tone(440.0, 0.1, SIZE);
        let mut kick = tone(60.0, 0.9, SIZE);
        for (k, h) in kick.iter_mut().zip(&hum) {
            *k += h;
        }
        let mut beats = 0;
        for frame in 0..120 {
            let mono = if frame % 15 == 14 { &kick } else { &hum };
            if a.analyze(mono, 44_100).beat > 0.0 {
                beats += 1;
            }
        }
        assert_eq!(beats, 8, "one beat per kick");
    }

    #[test]
    fn silence_sinks_to_nothing() {
        let mut a = Analyzer::default();
        a.analyze(&tone(100.0, 0.5, SIZE), 44_100);
        let mut f = a.quiet();
        for _ in 0..60 {
            f = a.quiet();
        }
        assert!(f.silent());
    }
}

//! Playback runs on its own thread because the audio device handle can't move between threads.
//! A tap copies the samples on their way to the speakers, for the visuals when the system's
//! output can't be recorded (see visual.rs).

use crate::effects::{Effects, Fx, Shared};
use rodio::source::SeekError;
use std::sync::atomic::{AtomicU64, Ordering};
use rodio::{ChannelCount, Decoder, DeviceSinkBuilder, MixerDeviceSink, Player, Sample, SampleRate, Source};
use serde::Serialize;
use std::collections::VecDeque;
use std::fs::File;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};

pub enum Cmd {
    Load { id: String, path: String, duration: f64 },
    Toggle,
    Seek(f64),
    Volume(f32),
    Effects(Effects),
}

pub struct PlayerHandle {
    tx: Sender<Cmd>,
}

impl PlayerHandle {
    pub fn spawn(app: AppHandle, volume: f32, tap: SharedTap, effects: Effects) -> Result<Self, String> {
        let (tx, rx) = mpsc::channel();
        let effects = Shared::new(effects);
        thread::Builder::new()
            .name("openmusic-audio".into())
            .spawn(move || run(app, rx, volume, tap, effects))
            .map_err(|e| format!("Can't start the audio thread: {e}"))?;
        Ok(Self { tx })
    }

    pub fn send(&self, cmd: Cmd) -> Result<(), String> {
        self.tx
            .send(cmd)
            .map_err(|_| "The audio thread has stopped".to_string())
    }
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct Tick {
    id: String,
    playing: bool,
    position: f64,
    duration: f64,
}

struct Current {
    id: String,
    player: Player,
    duration: f64,
    ended: bool,
    clock: Arc<Clock>,
}

/// Where the song is, counted in the file's own time. The player's clock runs in real time,
/// which differs from the song's once it is slowed or sped up.
#[derive(Default)]
struct Clock {
    samples: AtomicU64,
    start_ms: AtomicU64,
    per_second: AtomicU64,
}

impl Clock {
    fn seconds(&self) -> f64 {
        let per_second = self.per_second.load(Ordering::Relaxed).max(1) as f64;
        self.start_ms.load(Ordering::Relaxed) as f64 / 1000.0 + self.samples.load(Ordering::Relaxed) as f64 / per_second
    }

    fn restart_at(&self, seconds: f64) {
        self.start_ms.store((seconds.max(0.0) * 1000.0) as u64, Ordering::Relaxed);
        self.samples.store(0, Ordering::Relaxed);
    }
}

fn run(app: AppHandle, rx: Receiver<Cmd>, mut volume: f32, tap: SharedTap, effects: Arc<Shared>) {
    // Opened on first play, so the app still starts on a machine with no audio output.
    let mut device: Option<MixerDeviceSink> = None;
    let mut current: Option<Current> = None;

    loop {
        match rx.recv_timeout(Duration::from_millis(33)) {
            Ok(cmd) => {
                if let Err(message) = handle(cmd, &mut device, &mut current, &tap, &mut volume, &effects) {
                    emit(&app, "player-error", message);
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }

        let Some(cur) = current.as_mut() else { continue };
        let finished = cur.player.empty();
        if finished && !cur.ended {
            cur.ended = true;
            emit(&app, "track-ended", cur.id.clone());
        }
        let playing = !finished && !cur.player.is_paused();
        let mut position = cur.clock.seconds();
        if cur.duration > 0.0 {
            position = position.min(cur.duration);
        }
        emit(
            &app,
            "tick",
            Tick {
                id: cur.id.clone(),
                playing,
                position,
                duration: cur.duration,
            },
        );
    }
}

fn emit<T: Serialize + Clone>(app: &AppHandle, event: &str, payload: T) {
    if let Err(e) = app.emit(event, payload) {
        eprintln!("openmusic: failed to send {event} to the window: {e}");
    }
}

fn handle(
    cmd: Cmd,
    device: &mut Option<MixerDeviceSink>,
    current: &mut Option<Current>,
    tap: &Arc<Mutex<TapBuffer>>,
    volume: &mut f32,
    effects: &Arc<Shared>,
) -> Result<(), String> {
    match cmd {
        Cmd::Load { id, path, duration } => {
            let file = File::open(&path).map_err(|e| format!("Can't open {path}: {e}"))?;
            let decoder = Decoder::try_from(file).map_err(|e| format!("Can't play {path}: {e}"))?;
            let total = decoder
                .total_duration()
                .map(|d| d.as_secs_f64())
                .filter(|d| *d > 0.0)
                .unwrap_or(duration);
            let sink = match device.take() {
                Some(sink) => sink,
                None => DeviceSinkBuilder::open_default_sink()
                    .map_err(|e| format!("No audio output available: {e}"))?,
            };
            let player = Player::connect_new(sink.mixer());
            *device = Some(sink);
            player.set_volume(*volume as rodio::Float);
            lock(tap).clear();
            let clock = Arc::new(Clock::default());
            clock.per_second.store(
                decoder.sample_rate().get() as u64 * decoder.channels().get() as u64,
                Ordering::Relaxed,
            );
            let tapped = Tap {
                inner: decoder,
                shared: Arc::clone(tap),
                local: Vec::with_capacity(TAP_CHUNK),
                clock: Arc::clone(&clock),
            };
            player.append(Fx::new(tapped, Arc::clone(effects)));
            // Replacing the old player drops it, which stops the previous song.
            *current = Some(Current {
                id,
                player,
                duration: total,
                ended: false,
                clock,
            });
        }
        Cmd::Toggle => {
            if let Some(cur) = current {
                if cur.player.is_paused() {
                    cur.player.play();
                } else {
                    cur.player.pause();
                }
            }
        }
        Cmd::Seek(seconds) => {
            if let Some(cur) = current {
                cur.player
                    .try_seek(Duration::from_secs_f64(seconds.max(0.0)))
                    .map_err(|e| format!("Can't jump to that spot: {e}"))?;
                lock(tap).clear();
            }
        }
        Cmd::Effects(settings) => effects.set(settings),
        Cmd::Volume(v) => {
            *volume = v.clamp(0.0, 1.0);
            if let Some(cur) = current {
                cur.player.set_volume(*volume as rodio::Float);
            }
        }
    }
    Ok(())
}

/// The tap only holds plain samples, so a panic elsewhere can't leave it in a bad state.
pub fn lock(tap: &Mutex<TapBuffer>) -> std::sync::MutexGuard<'_, TapBuffer> {
    tap.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

const TAP_CHUNK: usize = 1024;
const TAP_CAPACITY: usize = 8192;
pub const ANALYSIS_FRAMES: usize = 2048;
/// Samples older than this belong to a paused or finished song.
const FRESH: Duration = Duration::from_millis(150);

pub type SharedTap = Arc<Mutex<TapBuffer>>;

#[derive(Default)]
pub struct TapBuffer {
    samples: VecDeque<f32>,
    channels: usize,
    rate: u32,
    written: Option<Instant>,
}

impl TapBuffer {
    pub fn push(&mut self, chunk: &[Sample], channels: usize, rate: u32) {
        if channels != self.channels || rate != self.rate {
            self.samples.clear();
            self.channels = channels;
            self.rate = rate;
        }
        self.samples.extend(chunk.iter().copied());
        self.written = Some(Instant::now());
        // Enough for one analysis however many channels the device has.
        let capacity = TAP_CAPACITY.max(ANALYSIS_FRAMES * 2 * channels.max(1));
        let excess = self.samples.len().saturating_sub(capacity);
        // Drop whole frames only, so left and right never swap.
        let excess = excess.div_ceil(channels.max(1)) * channels.max(1);
        self.samples.drain(..excess.min(self.samples.len()));
    }

    fn clear(&mut self) {
        self.samples.clear();
    }

    /// True while samples keep arriving, so a paused song doesn't keep moving the visuals.
    pub fn fresh(&self) -> bool {
        self.written.is_some_and(|t| t.elapsed() < FRESH)
    }

    pub fn mono(&self) -> (Vec<f32>, u32) {
        let ch = self.channels.max(1);
        let frames = self.samples.len() / ch;
        let take = frames.min(ANALYSIS_FRAMES);
        let start = (frames - take) * ch;
        let out = (0..take)
            .map(|f| {
                let base = start + f * ch;
                (0..ch).map(|c| self.samples[base + c]).sum::<f32>() / ch as f32
            })
            .collect();
        (out, self.rate.max(1))
    }
}

struct Tap<S> {
    inner: S,
    shared: Arc<Mutex<TapBuffer>>,
    local: Vec<Sample>,
    clock: Arc<Clock>,
}

impl<S: Source> Tap<S> {
    fn flush(&mut self) {
        if self.local.is_empty() {
            return;
        }
        let channels = self.inner.channels().get() as usize;
        let rate = self.inner.sample_rate().get();
        lock(&self.shared).push(&self.local, channels, rate);
        self.local.clear();
    }
}

impl<S: Source> Iterator for Tap<S> {
    type Item = Sample;

    fn next(&mut self) -> Option<Sample> {
        let sample = self.inner.next();
        match sample {
            Some(s) => {
                self.clock.samples.fetch_add(1, Ordering::Relaxed);
                self.local.push(s);
                let ch = self.inner.channels().get() as usize;
                if self.local.len() >= TAP_CHUNK && self.local.len().is_multiple_of(ch) {
                    self.flush();
                }
            }
            None => self.flush(),
        }
        sample
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.inner.size_hint()
    }
}

impl<S: Source> Source for Tap<S> {
    fn current_span_len(&self) -> Option<usize> {
        self.inner.current_span_len()
    }

    fn channels(&self) -> ChannelCount {
        self.inner.channels()
    }

    fn sample_rate(&self) -> SampleRate {
        self.inner.sample_rate()
    }

    fn total_duration(&self) -> Option<Duration> {
        self.inner.total_duration()
    }

    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        self.local.clear();
        self.inner.try_seek(pos)?;
        self.clock.restart_at(pos.as_secs_f64());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tap_buffer_keeps_whole_frames() {
        let mut buf = TapBuffer::default();
        let chunk: Vec<f32> = (0..TAP_CAPACITY + 7).map(|i| i as f32).collect();
        buf.push(&chunk[..TAP_CAPACITY + 6], 2, 44_100);
        assert_eq!(buf.samples.len() % 2, 0);
        assert!(buf.samples.len() <= TAP_CAPACITY);
        assert_eq!(*buf.samples.front().unwrap() as usize % 2, 0, "buffer must start on a left sample");
    }

    #[test]
    fn mono_averages_channels() {
        let mut buf = TapBuffer::default();
        buf.push(&[1.0, 0.0, 1.0, 0.0], 2, 48_000);
        let (mono, rate) = buf.mono();
        assert_eq!(mono, vec![0.5, 0.5]);
        assert_eq!(rate, 48_000);
    }
}

#[cfg(test)]
mod decode_tests {
    use super::*;
    use std::f32::consts::PI;
    use std::io::Write;

    fn write_wav(path: &std::path::Path, rate: u32, seconds: f32) {
        let samples = (rate as f32 * seconds) as u32;
        let data_len = samples * 2;
        let mut f = File::create(path).unwrap();
        f.write_all(b"RIFF").unwrap();
        f.write_all(&(36 + data_len).to_le_bytes()).unwrap();
        f.write_all(b"WAVEfmt ").unwrap();
        f.write_all(&16u32.to_le_bytes()).unwrap();
        f.write_all(&1u16.to_le_bytes()).unwrap();
        f.write_all(&1u16.to_le_bytes()).unwrap();
        f.write_all(&rate.to_le_bytes()).unwrap();
        f.write_all(&(rate * 2).to_le_bytes()).unwrap();
        f.write_all(&2u16.to_le_bytes()).unwrap();
        f.write_all(&16u16.to_le_bytes()).unwrap();
        f.write_all(b"data").unwrap();
        f.write_all(&data_len.to_le_bytes()).unwrap();
        for i in 0..samples {
            let v = ((2.0 * PI * 440.0 * i as f32 / rate as f32).sin() * 12000.0) as i16;
            f.write_all(&v.to_le_bytes()).unwrap();
        }
    }

    #[test]
    fn tap_sees_decoded_audio_and_can_seek() {
        let dir = std::env::temp_dir().join("openmusic-decode-test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("tone.wav");
        write_wav(&path, 22_050, 1.0);
        let decoder = Decoder::try_from(File::open(&path).unwrap()).unwrap();
        let total = decoder.total_duration().unwrap().as_secs_f64();
        assert!((total - 1.0).abs() < 0.05, "duration {total}");
        let shared = Arc::new(Mutex::new(TapBuffer::default()));
        let mut tap = Tap { inner: decoder, shared: Arc::clone(&shared), local: Vec::new(), clock: Arc::new(Clock::default()) };
        tap.try_seek(Duration::from_millis(500)).unwrap();
        let rest = tap.by_ref().count();
        assert!(rest > 10_000 && rest < 12_000, "samples after seek {rest}");
        let (mono, rate) = shared.lock().unwrap().mono();
        assert_eq!(rate, 22_050);
        assert_eq!(mono.len(), ANALYSIS_FRAMES);
    }
}

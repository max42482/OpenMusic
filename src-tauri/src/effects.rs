//! Equalizer, reverb and speed for songs from your music folders. The settings can change while
//! a song plays: the audio checks a version number and rebuilds its filters when it moves on.

use rodio::source::SeekError;
use rodio::{ChannelCount, Sample, SampleRate, Source};
use serde::{Deserialize, Serialize};
use std::f32::consts::PI;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const BANDS: [f32; 10] = [32.0, 64.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0];
/// How many output frames pass between checks for new settings.
const CHECK_EVERY: u32 = 256;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Effects {
    pub on: bool,
    /// Decibels per band, -12 to 12, in the order of BANDS.
    pub gains: Vec<f32>,
    /// 0.5 to 1.5; below 1 is slowed (lower and slower), above is sped up.
    pub speed: f32,
    /// 0 to 1.
    pub reverb: f32,
    pub preset: String,
}

impl Default for Effects {
    fn default() -> Self {
        Self {
            on: false,
            gains: vec![0.0; BANDS.len()],
            speed: 1.0,
            reverb: 0.0,
            preset: "flat".into(),
        }
    }
}

impl Effects {
    fn clean(mut self) -> Self {
        self.gains.resize(BANDS.len(), 0.0);
        for g in &mut self.gains {
            *g = if g.is_finite() { g.clamp(-12.0, 12.0) } else { 0.0 };
        }
        self.speed = if self.speed.is_finite() { self.speed.clamp(0.5, 1.5) } else { 1.0 };
        self.reverb = if self.reverb.is_finite() { self.reverb.clamp(0.0, 1.0) } else { 0.0 };
        self
    }

    fn speed(&self) -> f64 {
        if self.on { self.speed as f64 } else { 1.0 }
    }
}

#[derive(Default)]
pub struct Shared {
    effects: Mutex<Effects>,
    version: AtomicU64,
}

impl Shared {
    pub fn new(effects: Effects) -> Arc<Self> {
        Arc::new(Self { effects: Mutex::new(effects.clean()), version: AtomicU64::new(1) })
    }

    pub fn set(&self, effects: Effects) {
        *self.effects.lock().unwrap_or_else(|p| p.into_inner()) = effects.clean();
        self.version.fetch_add(1, Ordering::Release);
    }

    fn get(&self) -> Effects {
        self.effects.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }
}

/// A standard peaking or shelving filter (Robert Bristow-Johnson's audio EQ cookbook).
#[derive(Clone, Copy, Default)]
struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
}

#[derive(Clone, Copy, Default)]
struct History {
    x1: f32,
    x2: f32,
    y1: f32,
    y2: f32,
}

enum Shape {
    LowShelf,
    Peak,
    HighShelf,
}

impl Biquad {
    fn new(shape: Shape, freq: f32, gain_db: f32, rate: f32) -> Self {
        let a = 10f32.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * freq / rate;
        let (sin, cos) = w0.sin_cos();
        let q = 1.1;
        let alpha = sin / (2.0 * q);
        let (b0, b1, b2, a0, a1, a2) = match shape {
            Shape::Peak => (1.0 + alpha * a, -2.0 * cos, 1.0 - alpha * a, 1.0 + alpha / a, -2.0 * cos, 1.0 - alpha / a),
            Shape::LowShelf => {
                let s = 2.0 * a.sqrt() * alpha;
                (
                    a * ((a + 1.0) - (a - 1.0) * cos + s),
                    2.0 * a * ((a - 1.0) - (a + 1.0) * cos),
                    a * ((a + 1.0) - (a - 1.0) * cos - s),
                    (a + 1.0) + (a - 1.0) * cos + s,
                    -2.0 * ((a - 1.0) + (a + 1.0) * cos),
                    (a + 1.0) + (a - 1.0) * cos - s,
                )
            }
            Shape::HighShelf => {
                let s = 2.0 * a.sqrt() * alpha;
                (
                    a * ((a + 1.0) + (a - 1.0) * cos + s),
                    -2.0 * a * ((a - 1.0) + (a + 1.0) * cos),
                    a * ((a + 1.0) + (a - 1.0) * cos - s),
                    (a + 1.0) - (a - 1.0) * cos + s,
                    2.0 * ((a - 1.0) - (a + 1.0) * cos),
                    (a + 1.0) - (a - 1.0) * cos - s,
                )
            }
        };
        Self { b0: b0 / a0, b1: b1 / a0, b2: b2 / a0, a1: a1 / a0, a2: a2 / a0 }
    }

    fn run(&self, h: &mut History, x: f32) -> f32 {
        let y = self.b0 * x + self.b1 * h.x1 + self.b2 * h.x2 - self.a1 * h.y1 - self.a2 * h.y2;
        *h = History { x1: x, x2: h.x1, y1: y, y2: h.y1 };
        y
    }
}

/// A small Freeverb style room: four combs in parallel, then two allpasses.
struct Room {
    combs: Vec<(Vec<f32>, usize, f32)>,
    passes: Vec<(Vec<f32>, usize)>,
}

impl Room {
    fn new(rate: u32, spread: usize) -> Self {
        let scale = rate as f32 / 44_100.0;
        let len = |n: usize| (((n + spread) as f32 * scale) as usize).max(1);
        Self {
            combs: [1116, 1188, 1277, 1356].iter().map(|n| (vec![0.0; len(*n)], 0, 0.0)).collect(),
            passes: [556, 441].iter().map(|n| (vec![0.0; len(*n)], 0)).collect(),
        }
    }

    fn run(&mut self, x: f32, size: f32) -> f32 {
        let feedback = 0.7 + 0.28 * size;
        let damp = 0.25;
        let mut out = 0.0;
        for (buf, i, low) in &mut self.combs {
            let y = buf[*i];
            *low = y * (1.0 - damp) + *low * damp;
            buf[*i] = x + *low * feedback;
            *i = (*i + 1) % buf.len();
            out += y;
        }
        for (buf, i) in &mut self.passes {
            let b = buf[*i];
            buf[*i] = out + b * 0.5;
            *i = (*i + 1) % buf.len();
            out = b - out;
        }
        out * 0.25
    }
}

/// Built when the settings or the format change; holds everything per channel.
struct Chain {
    filters: Vec<Biquad>,
    history: Vec<Vec<History>>,
    rooms: Vec<Room>,
    reverb: f32,
    headroom: f32,
}

impl Chain {
    fn new(effects: &Effects, channels: usize, rate: u32) -> Self {
        let mut filters = Vec::new();
        if effects.on {
            for (i, (&freq, &gain)) in BANDS.iter().zip(&effects.gains).enumerate() {
                if gain.abs() < 0.05 || freq >= rate as f32 * 0.45 {
                    continue;
                }
                let shape = match i {
                    0 => Shape::LowShelf,
                    9 => Shape::HighShelf,
                    _ => Shape::Peak,
                };
                filters.push(Biquad::new(shape, freq, gain, rate as f32));
            }
        }
        let boost = effects.gains.iter().copied().fold(0.0f32, f32::max);
        let reverb = if effects.on { effects.reverb } else { 0.0 };
        Self {
            history: vec![vec![History::default(); filters.len()]; channels],
            filters,
            rooms: if reverb > 0.0 { (0..channels).map(|c| Room::new(rate, c * 23)).collect() } else { Vec::new() },
            reverb,
            // Boosting bands adds loudness that would clip, so the whole sound comes down a bit.
            headroom: if effects.on { 10f32.powf(-boost * 0.6 / 20.0) } else { 1.0 },
        }
    }

    fn run(&mut self, channel: usize, x: f32) -> f32 {
        let mut y = x * self.headroom;
        let history = &mut self.history[channel];
        for (f, h) in self.filters.iter().zip(history.iter_mut()) {
            y = f.run(h, y);
        }
        if let Some(room) = self.rooms.get_mut(channel) {
            let wet = room.run(y, self.reverb);
            y = y * (1.0 - 0.35 * self.reverb) + wet * 1.4 * self.reverb;
        }
        y
    }
}

pub struct Fx<S> {
    inner: S,
    shared: Arc<Shared>,
    seen: u64,
    speed: f64,
    chain: Chain,
    channels: usize,
    rate: u32,
    /// Which channel the next output sample belongs to.
    channel: usize,
    frames: u32,
    /// For speed changes: the two source frames being blended and how far between them.
    current: Vec<f32>,
    following: Vec<f32>,
    between: f64,
    primed: bool,
}

impl<S: Source> Fx<S> {
    pub fn new(inner: S, shared: Arc<Shared>) -> Self {
        let channels = inner.channels().get() as usize;
        let rate = inner.sample_rate().get();
        let effects = shared.get();
        Self {
            chain: Chain::new(&effects, channels, rate),
            speed: effects.speed(),
            seen: shared.version.load(Ordering::Acquire),
            shared,
            inner,
            channels,
            rate,
            channel: 0,
            frames: 0,
            current: Vec::new(),
            following: Vec::new(),
            between: 0.0,
            primed: false,
        }
    }

    fn refresh(&mut self) {
        let version = self.shared.version.load(Ordering::Acquire);
        if version != self.seen {
            self.seen = version;
            let effects = self.shared.get();
            self.chain = Chain::new(&effects, self.channels, self.rate);
            self.speed = effects.speed();
        }
    }

    fn read_frame(&mut self) -> Option<Vec<f32>> {
        let mut frame = Vec::with_capacity(self.channels);
        for _ in 0..self.channels {
            frame.push(self.inner.next()?);
        }
        Some(frame)
    }

    /// Reads the source slower or faster than it plays, blending neighbouring frames.
    fn resampled(&mut self) -> Option<Sample> {
        if self.channel == 0 {
            if !self.primed {
                self.current = self.read_frame()?;
                self.following = self.read_frame().unwrap_or_else(|| self.current.clone());
                self.between = 0.0;
                self.primed = true;
            }
            while self.between >= 1.0 {
                self.current = std::mem::take(&mut self.following);
                self.following = self.read_frame()?;
                self.between -= 1.0;
            }
        }
        let a = self.current[self.channel];
        let b = self.following[self.channel];
        Some(a + (b - a) * self.between as f32)
    }
}

impl<S: Source> Iterator for Fx<S> {
    type Item = Sample;

    fn next(&mut self) -> Option<Sample> {
        if self.channel == 0 {
            self.frames = self.frames.wrapping_add(1);
            if self.frames.is_multiple_of(CHECK_EVERY) {
                self.refresh();
            }
        }
        // Reads straight until the speed first changes. After that the blend path stays on until
        // a seek; at normal speed it lands exactly on each frame, so nothing is lost.
        let straight = !self.primed && (self.speed - 1.0).abs() < 1e-6;
        let x = if straight { self.inner.next()? } else { self.resampled()? };
        let y = self.chain.run(self.channel, x);
        self.channel += 1;
        if self.channel == self.channels {
            self.channel = 0;
            if !straight {
                self.between += self.speed;
            }
        }
        Some(y)
    }
}

impl<S: Source> Source for Fx<S> {
    fn current_span_len(&self) -> Option<usize> {
        None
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
        self.inner.try_seek(pos)?;
        self.channel = 0;
        self.primed = false;
        self.between = 0.0;
        self.chain = Chain::new(&self.shared.get(), self.channels, self.rate);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rodio::buffer::SamplesBuffer;
    use std::num::NonZero;

    fn tone(hz: f32, seconds: f32) -> SamplesBuffer {
        let rate = 44_100;
        let samples: Vec<f32> = (0..(rate as f32 * seconds) as usize)
            .map(|i| (2.0 * PI * hz * i as f32 / rate as f32).sin() * 0.25)
            .collect();
        SamplesBuffer::new(NonZero::new(1).unwrap(), NonZero::new(rate).unwrap(), samples)
    }

    fn rms(samples: &[f32]) -> f32 {
        (samples.iter().map(|x| x * x).sum::<f32>() / samples.len() as f32).sqrt()
    }

    fn with(effects: Effects, source: SamplesBuffer) -> Vec<f32> {
        Fx::new(source, Shared::new(effects)).collect()
    }

    #[test]
    fn off_changes_nothing() {
        let plain: Vec<f32> = tone(440.0, 0.2).collect();
        let fx = with(Effects { gains: vec![12.0; 10], ..Effects::default() }, tone(440.0, 0.2));
        assert_eq!(plain, fx);
    }

    #[test]
    fn boosting_a_band_makes_it_louder_and_leaves_others() {
        let mut gains = vec![0.0; 10];
        gains[5] = 9.0;
        let on = Effects { on: true, gains, ..Effects::default() };
        let base = rms(&tone(1000.0, 0.5).collect::<Vec<_>>());
        let boosted = rms(&with(on.clone(), tone(1000.0, 0.5))[4000..]);
        let elsewhere = rms(&with(on, tone(60.0, 0.5))[4000..]);
        assert!(boosted > base * 1.5, "{boosted} vs {base}");
        // The rest only drops by the headroom.
        assert!(elsewhere < base && elsewhere > base * 0.5, "{elsewhere} vs {base}");
    }

    #[test]
    fn slowed_takes_longer_and_sped_up_shorter() {
        let n = tone(440.0, 1.0).count();
        let slow = with(Effects { on: true, speed: 0.8, ..Effects::default() }, tone(440.0, 1.0)).len();
        let fast = with(Effects { on: true, speed: 1.25, ..Effects::default() }, tone(440.0, 1.0)).len();
        assert!((slow as f32 / n as f32 - 1.25).abs() < 0.01, "{slow} / {n}");
        assert!((fast as f32 / n as f32 - 0.8).abs() < 0.01, "{fast} / {n}");
    }

    #[test]
    fn reverb_rings_after_the_sound_stops() {
        let mut samples: Vec<f32> = tone(440.0, 0.3).collect();
        samples.extend(std::iter::repeat_n(0.0, 8000));
        let source = SamplesBuffer::new(NonZero::new(1).unwrap(), NonZero::new(44_100).unwrap(), samples.clone());
        let wet = with(Effects { on: true, reverb: 0.8, ..Effects::default() }, source);
        let tail = rms(&wet[samples.len() - 6000..samples.len() - 2000]);
        assert!(tail > 0.005, "tail {tail}");
    }

    #[test]
    fn settings_apply_while_playing() {
        let shared = Shared::new(Effects::default());
        let mut fx = Fx::new(tone(440.0, 1.0), Arc::clone(&shared));
        let first: Vec<f32> = fx.by_ref().take(2000).collect();
        shared.set(Effects { on: true, speed: 0.5, ..Effects::default() });
        let rest = fx.count();
        assert!(first.len() + rest > 44_100 + 30_000, "speed change didn't take: {}", first.len() + rest);
    }

    #[test]
    fn stereo_channels_stay_in_order() {
        let samples: Vec<f32> = (0..2000).flat_map(|_| [0.5, -0.5]).collect();
        let source = SamplesBuffer::new(NonZero::new(2).unwrap(), NonZero::new(44_100).unwrap(), samples);
        let out = with(Effects { on: true, speed: 0.75, ..Effects::default() }, source);
        assert!(out.chunks(2).all(|f| f[0] > 0.4 && f[1] < -0.4));
    }
}

//! Bounded tap of rendered stereo. FFT and timing run outside the audio callback.
use rtrb::{Producer, RingBuffer};
use rustfft::{Fft, FftPlanner, num_complex::Complex};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
const BLOCK: usize = 256;
struct Block {
    samples: [[f32; 2]; BLOCK],
    epoch: u64,
    due: Instant,
}

pub(crate) struct Tap {
    sender: Producer<Block>,
    partial: [[f32; 2]; BLOCK],
    used: usize,
    rate: u32,
    due: Instant,
    offset: usize,
    epoch: Arc<AtomicU64>,
    active: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    generation: Option<u64>,
    output: std::sync::Weak<AtomicU64>,
    enabled: bool,
}
impl Tap {
    pub fn new(rate: u32, output: Arc<AtomicU64>) -> Self {
        let (sender, mut receiver) = RingBuffer::<Block>::new(32);
        let epoch = Arc::new(AtomicU64::new(0));
        let active = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let (worker_epoch, worker_active, worker_stop, result) = (
            epoch.clone(),
            active.clone(),
            stop.clone(),
            Arc::downgrade(&output),
        );
        // All FFT plans, scratch buffers and windows are allocated before the callback starts.
        let mut engine = Engine::new(rate);
        let _ = std::thread::Builder::new()
            .name("noir-spectrum".into())
            .spawn(move || {
                let mut generation = u64::MAX;
                let mut pending = std::collections::VecDeque::with_capacity(128);
                while !worker_stop.load(Ordering::Relaxed) {
                    let enabled = worker_active.load(Ordering::Acquire);
                    let current = worker_epoch.load(Ordering::Acquire);
                    if current != generation || !enabled {
                        engine.reset();
                        pending.clear();
                        generation = current;
                        if let Some(result) = result.upgrade() {
                            result.store(0, Ordering::Relaxed);
                        }
                    }
                    for _ in 0..32 {
                        let Ok(block) = receiver.pop() else { break };
                        if !enabled || block.epoch != current {
                            continue;
                        }
                        for sample in block.samples {
                            engine.push(sample);
                        }
                        if let Some(levels) = engine.analyze() {
                            if pending.len() == 128 {
                                pending.pop_front();
                            }
                            pending.push_back((block.due, levels));
                        }
                    }
                    let now = Instant::now();
                    while pending.front().is_some_and(|(due, _)| *due <= now) {
                        let (_, levels) = pending.pop_front().unwrap();
                        if worker_active.load(Ordering::Acquire)
                            && worker_epoch.load(Ordering::Acquire) == current
                            && let Some(result) = result.upgrade()
                        {
                            result.store(u64::from_le_bytes(levels), Ordering::Relaxed);
                        }
                    }
                    std::thread::sleep(Duration::from_millis(if enabled { 2 } else { 12 }));
                }
            });
        Self {
            sender,
            partial: [[0.; 2]; BLOCK],
            used: 0,
            rate: rate.max(1),
            due: Instant::now(),
            offset: 0,
            epoch,
            active,
            stop,
            generation: None,
            output: Arc::downgrade(&output),
            enabled: false,
        }
    }
    pub fn timing(&mut self, delay: Duration) {
        self.due = Instant::now() + delay.min(Duration::from_millis(500));
        self.offset = 0;
    }
    pub fn enable(&mut self, enabled: bool) {
        self.enabled = enabled;
        if !enabled {
            self.reset();
        }
    }
    pub fn begin(&mut self, generation: u64) {
        if !self.enabled {
            return;
        }
        if self.generation != Some(generation) {
            self.used = 0;
            self.epoch.fetch_add(1, Ordering::AcqRel);
            self.generation = Some(generation);
        }
        self.active.store(true, Ordering::Release);
    }
    pub fn reset(&mut self) {
        if self.generation.take().is_some() {
            self.epoch.fetch_add(1, Ordering::AcqRel);
        }
        self.used = 0;
        self.active.store(false, Ordering::Release);
        if let Some(output) = self.output.upgrade() {
            output.store(0, Ordering::Relaxed);
        }
    }
    pub fn push(&mut self, sample: [f32; 2]) {
        if !self.enabled {
            return;
        }
        self.partial[self.used] = sample;
        self.used += 1;
        self.offset += 1;
        if self.used == BLOCK {
            let due = self.due + Duration::from_secs_f64(self.offset as f64 / f64::from(self.rate));
            let block = Block {
                samples: self.partial,
                epoch: self.epoch.load(Ordering::Relaxed),
                due,
            };
            // A busy visualizer loses a visual block, never an audio frame.
            if self.sender.push(block).is_err() {
                self.epoch.fetch_add(1, Ordering::AcqRel);
            }
            self.used = 0;
        }
    }
}
impl Drop for Tap {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

struct Engine {
    rate: f32,
    n: usize,
    ring: Vec<[f32; 2]>,
    cursor: usize,
    filled: usize,
    since: usize,
    fft: Arc<dyn Fft<f32>>,
    buffer: Vec<Complex<f32>>,
    scratch: Vec<Complex<f32>>,
    window: Vec<f32>,
    peak: [f32; 3],
    envelope: [f32; 4],
    baseline: f32,
    previous_bass: f32,
    beat: f32,
    refractory: f32,
}
impl Engine {
    fn new(rate: u32) -> Self {
        let n = ((rate as f32 * 0.04) as usize)
            .next_power_of_two()
            .clamp(2048, 8192);
        let fft = FftPlanner::<f32>::new().plan_fft_forward(n);
        let scratch = vec![Complex::default(); fft.get_inplace_scratch_len()];
        Self {
            rate: rate as f32,
            n,
            ring: vec![[0.; 2]; n],
            cursor: 0,
            filled: 0,
            since: 0,
            fft,
            buffer: vec![Complex::default(); n],
            scratch,
            window: (0..n)
                .map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / n as f32).cos())
                .collect(),
            peak: [0.02; 3],
            envelope: [0.; 4],
            baseline: 0.,
            previous_bass: 0.,
            beat: 0.,
            refractory: 0.,
        }
    }
    fn reset(&mut self) {
        self.cursor = 0;
        self.filled = 0;
        self.since = 0;
        self.peak = [0.02; 3];
        self.envelope = [0.; 4];
        self.baseline = 0.;
        self.previous_bass = 0.;
        self.beat = 0.;
        self.refractory = 0.;
    }
    fn push(&mut self, sample: [f32; 2]) {
        self.ring[self.cursor] = sample.map(|v| if v.is_finite() { v } else { 0. });
        self.cursor = (self.cursor + 1) % self.n;
        self.filled = (self.filled + 1).min(self.n);
        self.since += 1;
    }
    fn analyze(&mut self) -> Option<[u8; 8]> {
        if self.filled < self.n || self.since < self.n / 4 {
            return None;
        }
        let dt = self.since as f32 / self.rate;
        self.since = 0;
        let mut power = [0f32; 3];
        for channel in 0..2 {
            let mean = self.ring.iter().map(|s| s[channel]).sum::<f32>() / self.n as f32;
            for i in 0..self.n {
                self.buffer[i] = Complex::new(
                    (self.ring[(self.cursor + i) % self.n][channel] - mean) * self.window[i],
                    0.,
                );
            }
            self.fft
                .process_with_scratch(&mut self.buffer, &mut self.scratch);
            for (i, value) in self.buffer.iter().enumerate().take(self.n / 2 + 1).skip(1) {
                let hz = i as f32 * self.rate / self.n as f32;
                let band = if (20. ..250.).contains(&hz) {
                    0
                } else if (250. ..4000.).contains(&hz) {
                    1
                } else if (4000. ..=20000.).contains(&hz) {
                    2
                } else {
                    continue;
                };
                power[band] += value.norm_sqr() / (self.n * self.n) as f32 / 0.375;
            }
        }
        let rms = power.map(f32::sqrt);
        let total = power.iter().sum::<f32>().sqrt();
        let amplitude = if total < 0.0002 {
            0.
        } else {
            total / (total + 0.035)
        };
        self.refractory = (self.refractory - dt).max(0.);
        if rms[0] > self.baseline.max(0.004) * 1.6
            && rms[0] - self.previous_bass > 0.008
            && self.refractory == 0.
        {
            self.beat = amplitude;
            self.refractory = 0.15;
        } else {
            self.beat *= (-dt / 0.12).exp();
        }
        self.baseline += (rms[0] - self.baseline) * (1. - (-dt / 0.4).exp());
        self.previous_bass = rms[0];
        let mut targets = [amplitude, 0., 0., 0.];
        for i in 0..3 {
            self.peak[i] = rms[i].max(self.peak[i] * (-dt / 4.).exp()).max(0.008);
            targets[i + 1] = (rms[i] / self.peak[i]).min(1.) * amplitude;
        }
        for (envelope, target) in self.envelope.iter_mut().zip(targets) {
            let tau = if target > *envelope { 0.012 } else { 0.18 };
            *envelope += (target - *envelope) * (1. - (-dt / tau).exp());
        }
        let mut levels = [0u8; 8];
        for (value, envelope) in levels.iter_mut().zip(self.envelope) {
            *value = (envelope * 100.).round().clamp(0., 100.) as u8;
        }
        levels[4] = (self.beat * 100.).round().clamp(0., 100.) as u8;
        Some(levels)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn tone(rate: u32, hz: f32) -> [u8; 8] {
        let mut engine = Engine::new(rate);
        let mut levels = [0; 8];
        for i in 0..rate / 2 {
            let sample = (std::f32::consts::TAU * i as f32 * hz / rate as f32).sin() * 0.2;
            engine.push([sample, -sample]);
            if i % 256 == 255
                && let Some(v) = engine.analyze()
            {
                levels = v;
            }
        }
        levels
    }
    #[test]
    fn fft_separates_bands_and_retains_antiphase_stereo() {
        for rate in [44100, 48000, 96000] {
            for (hz, band) in [(55., 1), (900., 2), (9000., 3)] {
                let v = tone(rate, hz);
                assert!(v[0] > 50 && v[band] > 50, "{rate} {hz} {v:?}");
                assert!((1..4).all(|i| i == band || v[i] < v[band] / 2), "{v:?}");
            }
        }
    }
    #[test]
    fn silence_and_dc_do_not_create_spectral_motion() {
        for sample in [[0., 0.], [0.2, -0.2]] {
            let mut e = Engine::new(48000);
            for _ in 0..e.n {
                e.push(sample);
            }
            assert_eq!(e.analyze().unwrap(), [0; 8]);
        }
    }
    #[test]
    fn bass_onset_emits_a_beat_and_silence_releases_it() {
        let mut engine = Engine::new(48000);
        let mut peak = 0;
        let mut last = [0; 8];
        for i in 0..48000 {
            let sample = if i < 4800 {
                (std::f32::consts::TAU * i as f32 * 80. / 48000.).sin() * 0.3
            } else {
                0.
            };
            engine.push([sample, sample]);
            if i % 256 == 255
                && let Some(levels) = engine.analyze()
            {
                peak = peak.max(levels[4]);
                last = levels;
            }
        }
        assert!(peak > 30);
        assert!(last[4] < 2 && last[..4].iter().all(|v| *v < 2));
    }
}

use std::sync::atomic::{AtomicU64, Ordering};
const FREQUENCIES: [f64; 10] = [
    31., 62., 125., 250., 500., 1000., 2000., 4000., 8000., 16000.,
];
const IDENTITY: [f64; 5] = [1., 0., 0., 0., 0.];

pub(crate) struct Control(AtomicU64);
impl Default for Control {
    fn default() -> Self {
        Self(AtomicU64::new(pack(false, [0; 10], 0)))
    }
}
fn pack(enabled: bool, gains: [i8; 10], preamp: i8) -> u64 {
    let mut value = u64::from(enabled) << 55 | ((preamp + 12) as u64) << 50;
    for (i, gain) in gains.iter().enumerate() {
        value |= ((*gain + 12) as u64) << (i * 5);
    }
    value
}
impl Control {
    pub fn set(
        &self,
        enabled: bool,
        gains: [i8; 10],
        preamp: i8,
    ) -> Result<(), crate::PlaybackError> {
        if !(-12..=12).contains(&preamp) || gains.iter().any(|g| !(-12..=12).contains(g)) {
            return Err(crate::PlaybackError("EQ: диапазон от −12 до +12 дБ"));
        }
        self.0
            .store(pack(enabled, gains, preamp), Ordering::Release);
        Ok(())
    }
    pub fn load(&self) -> u64 {
        self.0.load(Ordering::Acquire)
    }
}

pub(crate) struct Dsp {
    rate: f64,
    coefficients: [[f64; 5]; 10],
    target: [[f64; 5]; 10],
    state: [[[f64; 2]; 10]; 2],
    gain: f64,
    target_gain: f64,
    wet: f64,
    target_wet: f64,
    remaining: u32,
    packed: u64,
    generation: u64,
}
impl Dsp {
    pub fn new(rate: u32) -> Self {
        Self {
            rate: f64::from(rate.max(1)),
            coefficients: [IDENTITY; 10],
            target: [IDENTITY; 10],
            state: [[[0.; 2]; 10]; 2],
            gain: 1.,
            target_gain: 1.,
            wet: 0.,
            target_wet: 0.,
            remaining: 0,
            packed: pack(false, [0; 10], 0),
            generation: 0,
        }
    }
    pub fn sync(&mut self, control: &Control, generation: u64) {
        if self.generation != generation {
            self.state = [[[0.; 2]; 10]; 2];
            self.generation = generation;
        }
        let packed = control.load();
        if packed != self.packed {
            self.packed = packed;
            self.configure(
                packed >> 55 & 1 == 1,
                std::array::from_fn(|i| ((packed >> (i * 5)) & 31) as i8 - 12),
                ((packed >> 50) & 31) as i8 - 12,
            );
        }
    }
    pub fn configure(&mut self, enabled: bool, gains: [i8; 10], preamp: i8) {
        self.target_wet = if enabled { 1. } else { 0. };
        for (i, frequency) in FREQUENCIES.iter().enumerate() {
            self.target[i] = if *frequency >= self.rate * 0.49 {
                IDENTITY
            } else {
                peak(*frequency / self.rate, f64::from(gains[i]))
            };
        }
        // Sum of positive gains is conservative headroom for cascaded peaking filters.
        let headroom: i32 = gains.iter().map(|g| i32::from((*g).max(0))).sum();
        self.target_gain = 10f64.powf(f64::from(i32::from(preamp) - headroom) / 20.);
        self.remaining = (self.rate * 0.02).ceil() as u32;
    }
    pub fn process(&mut self, input: [f32; 2]) -> [f32; 2] {
        if self.remaining > 0 {
            let n = f64::from(self.remaining);
            for i in 0..10 {
                for j in 0..5 {
                    self.coefficients[i][j] += (self.target[i][j] - self.coefficients[i][j]) / n;
                }
            }
            self.gain += (self.target_gain - self.gain) / n;
            self.wet += (self.target_wet - self.wet) / n;
            self.remaining -= 1;
        }
        if self.wet == 0. {
            return input;
        }
        std::array::from_fn(|channel| {
            let dry = f64::from(input[channel]);
            let mut x = dry * self.gain;
            for (c, z) in self.coefficients.iter().zip(self.state[channel].iter_mut()) {
                let y = c[0] * x + z[0];
                z[0] = c[1] * x - c[3] * y + z[1];
                z[1] = c[2] * x - c[4] * y;
                x = y;
            }
            let value = dry + (x - dry) * self.wet;
            if value.is_finite() {
                value.clamp(-1., 1.) as f32
            } else {
                self.state[channel] = [[0.; 2]; 10];
                0.
            }
        })
    }
}

fn peak(normalized: f64, db: f64) -> [f64; 5] {
    let a = 10f64.powf(db / 40.);
    let w = std::f64::consts::TAU * normalized;
    let alpha = w.sin() / (2. * std::f64::consts::SQRT_2);
    let a0 = 1. + alpha / a;
    [
        (1. + alpha * a) / a0,
        -2. * w.cos() / a0,
        (1. - alpha * a) / a0,
        -2. * w.cos() / a0,
        (1. - alpha / a) / a0,
    ]
}

#[cfg(test)]
mod tests {
    #[test]
    fn stereo_state_headroom_smoothing_and_low_sample_rate_are_safe() {
        let mut eq = super::Dsp::new(22050);
        eq.configure(true, [12; 10], 12);
        let first = eq.process([0.1, 0.0]);
        assert!((first[0] - 0.1).abs() < 0.01);
        for i in 0..50000 {
            let out = eq.process([if i % 2 == 0 { 4.0 } else { -4.0 }, 0.0]);
            assert!(out[0].is_finite() && out[0].abs() <= 1.0);
            assert_eq!(out[1], 0.0);
        }
        let control = super::Control::default();
        assert!(control.set(true, [13; 10], 0).is_err());
        control.set(true, [1; 10], -2).unwrap();
        eq.sync(&control, 1);
        eq.process([0.1, 0.0]);
        eq.sync(&control, 2);
        assert_eq!(eq.state, [[[0.; 2]; 10]; 2]);
    }
    #[test]
    fn equalizer_changes_spectrum_and_bypass_is_exact() {
        let mut eq = super::Dsp::new(48000);
        eq.configure(true, [0, 0, 0, 0, 0, 6, 0, 0, 0, 0], 0);
        let mut center = 0.0;
        let mut other = 0.0;
        for i in 0..96000 {
            let x = (i as f32 * std::f32::consts::TAU * 1000.0 / 48000.0).sin() * 0.1;
            let y = (i as f32 * std::f32::consts::TAU * 250.0 / 48000.0).sin() * 0.1;
            let out = eq.process([x, y]);
            if i > 48000 {
                center += out[0] * out[0];
                other += out[1] * out[1];
            }
        }
        assert!(center > other * 3.0);
        eq.configure(false, [0; 10], 0);
        for _ in 0..4800 {
            eq.process([0.0; 2]);
        }
        assert_eq!(eq.process([0.123, -0.321]), [0.123, -0.321]);
    }
}

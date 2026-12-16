//! Output levels for the visualizer. No audio leaves the render thread.
pub(crate) struct Analyzer {
    rate: f32,
    coeff: [f32; 2],
    filters: [[f32; 2]; 2],
    power: [f32; 4],
    envelope: [f32; 4],
    generation: Option<u64>,
    spectral: Option<crate::spectrum::Tap>,
    volume: f32,
}

impl Analyzer {
    pub fn new(rate: u32) -> Self {
        let rate = rate.max(1) as f32;
        Self {
            rate,
            coeff: [180., 3000.].map(|hz| 1. - (-std::f32::consts::TAU * hz / rate).exp()),
            filters: [[0.; 2]; 2],
            power: [0.; 4],
            envelope: [0.; 4],
            generation: None,
            spectral: None,
            volume: 1.,
        }
    }
    pub fn with_spectrum(rate: u32, output: std::sync::Arc<std::sync::atomic::AtomicU64>) -> Self {
        let mut meter = Self::new(rate);
        meter.spectral = Some(crate::spectrum::Tap::new(rate, output));
        meter
    }
    pub fn spectral_active(&mut self, active: bool, volume: f32) {
        self.volume = volume;
        if let Some(tap) = &mut self.spectral {
            tap.enable(active);
        }
    }
    pub fn timing(&mut self, delay: std::time::Duration) {
        if let Some(tap) = &mut self.spectral {
            tap.timing(delay);
        }
    }

    pub fn reset(&mut self) {
        self.generation = None;
        if let Some(tap) = &mut self.spectral {
            tap.reset();
        }
    }

    pub fn begin(&mut self, generation: u64) {
        if let Some(tap) = &mut self.spectral {
            tap.begin(generation);
        }
        if self.generation != Some(generation) {
            self.generation = Some(generation);
            self.filters = [[0.; 2]; 2];
            self.envelope = [0.; 4];
        }
        self.power = [0.; 4];
    }

    #[inline]
    pub fn push(&mut self, stereo: [f32; 2]) {
        if let Some(tap) = &mut self.spectral {
            tap.push(stereo.map(|v| v * self.volume));
        }
        // Keep L and R separate so phase cancellation cannot hide a stereo transient.
        for (sample, state) in stereo.into_iter().zip(&mut self.filters) {
            state[0] += self.coeff[0] * (sample - state[0]);
            state[1] += self.coeff[1] * (sample - state[1]);
            let bands = [sample, state[0], state[1] - state[0], sample - state[1]];
            for (p, value) in self.power.iter_mut().zip(bands) {
                *p += value * value;
            }
        }
    }

    pub fn finish(&mut self, frames: usize, volume: f32) -> [u8; 4] {
        if frames == 0 || volume == 0. {
            self.reset();
            return [0; 4];
        }
        // Immediate attack, ~85 ms release, independent of the output buffer size.
        let decay = (-(frames as f32) / (self.rate * 0.085)).exp();
        std::array::from_fn(|i| {
            let rms = (self.power[i] / (2. * frames as f32)).sqrt() * volume;
            let gain = [10., 14., 18., 34.][i];
            let drive = (rms - 0.0002).max(0.) * gain;
            let target = drive / (drive + 1.);
            self.envelope[i] = target.max(self.envelope[i] * decay);
            (self.envelope[i] * 100.).round() as u8
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn tone(meter: &mut Analyzer, hz: f32, gain: f32) -> [u8; 4] {
        meter.begin(1);
        for n in 0..960 {
            let sample = (std::f32::consts::TAU * n as f32 * hz / meter.rate).sin() * 0.2;
            meter.push([sample, -sample]);
        }
        meter.finish(960, gain)
    }
    #[test]
    fn tones_light_the_correct_band_for_each_output_rate() {
        for rate in [44100, 48000, 96000] {
            for (hz, band) in [(55., 1), (900., 2), (9000., 3)] {
                let v = tone(&mut Analyzer::new(rate), hz, 0.7);
                assert!(
                    v[band] > 45 && (1..=3).all(|i| i == band || v[band] > v[i]),
                    "{rate} Hz, {hz} Hz, {v:?}"
                );
            }
        }
    }
    #[test]
    fn transient_survives_between_ui_ticks_but_not_seek_or_mute() {
        let mut m = Analyzer::new(48000);
        let hit = tone(&mut m, 80., 1.);
        assert!(hit[0] > 50);
        m.begin(1);
        let release = m.finish(1920, 1.);
        assert!(release[0] > 20 && release[0] < hit[0]);
        for _ in 0..12 {
            m.begin(1);
            m.finish(1920, 1.);
        }
        assert_eq!(m.finish(1920, 1.), [0; 4]);
        tone(&mut m, 440., 1.);
        m.begin(2);
        assert_eq!(m.finish(480, 1.), [0; 4]);
        assert_eq!(tone(&mut m, 80., 0.), [0; 4]);
    }
}

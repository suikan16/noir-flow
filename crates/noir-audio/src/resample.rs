use crate::local::LocalDecoder;
use rubato::{FftFixedIn, Resampler};

pub(crate) struct OutputDecoder {
    source: LocalDecoder,
    converter: Option<FftFixedIn<f32>>,
    pending: Vec<f32>,
    cursor: usize,
    eof: bool,
    input_frames: u64,
    emitted: u64,
    skip: usize,
    pub(crate) rate: u32,
    pub(crate) channels: usize,
    pub(crate) duration_ms: Option<u64>,
}
impl OutputDecoder {
    pub(crate) fn new(source: LocalDecoder, rate: u32) -> Result<Self, &'static str> {
        if rate != source.rate
            && (!(8000..=384000).contains(&source.rate) || !(8000..=384000).contains(&rate))
        {
            return Err("Частота вне поддерживаемого диапазона 8–384 кГц");
        }
        let converter = if rate == source.rate {
            None
        } else {
            Some(
                FftFixedIn::new(
                    source.rate as usize,
                    rate as usize,
                    1024,
                    2,
                    source.channels,
                )
                .map_err(|_| "Не удалось создать resampler")?,
            )
        };
        let skip = converter
            .as_ref()
            .map_or(0, |converter| converter.output_delay());
        Ok(Self {
            channels: source.channels,
            duration_ms: source.duration_ms,
            source,
            converter,
            pending: vec![],
            cursor: 0,
            eof: false,
            input_frames: 0,
            emitted: 0,
            skip,
            rate,
        })
    }
    pub(crate) fn seek_ms(&mut self, position: u64) -> Result<(), &'static str> {
        self.source.seek_ms(position)?;
        if let Some(converter) = &mut self.converter {
            converter.reset();
            self.skip = converter.output_delay();
        }
        self.pending.clear();
        self.cursor = 0;
        self.eof = false;
        self.input_frames = 0;
        self.emitted = 0;
        Ok(())
    }
    pub(crate) fn next(&mut self) -> Result<Option<Vec<f32>>, &'static str> {
        let Some(converter) = &mut self.converter else {
            return self.source.next();
        };
        loop {
            let target = self
                .input_frames
                .saturating_mul(u64::from(self.rate))
                .div_ceil(u64::from(self.source.rate));
            if self.eof && self.emitted >= target {
                return Ok(None);
            }
            let needed = converter.input_frames_next();
            let mut input = vec![vec![0.0; needed]; self.channels];
            let mut filled = 0;
            while filled < needed && !self.eof {
                if self.cursor == self.pending.len() {
                    match self.source.next()? {
                        Some(block) => {
                            self.pending = block;
                            self.cursor = 0;
                        }
                        None => {
                            self.eof = true;
                            break;
                        }
                    }
                }
                let frames =
                    ((self.pending.len() - self.cursor) / self.channels).min(needed - filled);
                for frame in 0..frames {
                    for (channel, buffer) in input.iter_mut().enumerate() {
                        buffer[filled + frame] =
                            self.pending[self.cursor + frame * self.channels + channel];
                    }
                }
                filled += frames;
                self.cursor += frames * self.channels;
                self.input_frames += frames as u64;
            }
            let output = converter
                .process(&input, None)
                .map_err(|_| "Ошибка преобразования частоты")?;
            let skip = self.skip.min(output[0].len());
            self.skip -= skip;
            let mut frames = output[0].len() - skip;
            if self.eof {
                let target = self
                    .input_frames
                    .saturating_mul(u64::from(self.rate))
                    .div_ceil(u64::from(self.source.rate));
                frames = frames.min(target.saturating_sub(self.emitted) as usize);
            }
            self.emitted += frames as u64;
            if frames == 0 {
                continue;
            }
            let mut interleaved = Vec::with_capacity(frames * self.channels);
            for frame in skip..skip + frames {
                for buffer in &output {
                    interleaved.push(buffer[frame]);
                }
            }
            return Ok(Some(interleaved));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn decoder(frames: u32, rate: u32, output: u32) -> OutputDecoder {
        let source = LocalDecoder::new(Box::new(std::io::Cursor::new(crate::local::tests::wav(
            rate, frames,
        ))))
        .unwrap();
        OutputDecoder::new(source, output).unwrap()
    }
    #[test]
    fn seek_discards_filter_history_and_emits_only_remaining_duration() {
        let mut decoder = decoder(4410, 44100, 48000);
        assert!(decoder.next().unwrap().is_some());
        decoder.seek_ms(50).unwrap();
        let mut samples = Vec::new();
        while let Some(block) = decoder.next().unwrap() {
            samples.extend(block);
        }
        assert_eq!(samples.len(), 2400);
        assert!((samples[1200] - 0.25).abs() < 0.001);
    }
    #[test]
    fn downsampling_filters_frequencies_above_output_nyquist() {
        let mut wav = crate::local::tests::wav(48000, 4800);
        for (frame, sample) in wav[44..].as_chunks_mut::<2>().0.iter_mut().enumerate() {
            let value = (10000.0
                * (2.0 * std::f64::consts::PI * 18000.0 * frame as f64 / 48000.0).sin())
                as i16;
            sample.copy_from_slice(&value.to_le_bytes());
        }
        let source = LocalDecoder::new(Box::new(std::io::Cursor::new(wav))).unwrap();
        let mut decoder = OutputDecoder::new(source, 16000).unwrap();
        let mut samples = Vec::new();
        while let Some(block) = decoder.next().unwrap() {
            samples.extend(block);
        }
        let middle = &samples[200..1400];
        let rms = (middle.iter().map(|x| x * x).sum::<f32>() / middle.len() as f32).sqrt();
        assert!(rms < 0.005, "alias rms={rms}");
    }
    #[test]
    fn conversion_preserves_duration_including_short_tail() {
        for (frames, source, output, expected) in [
            (4410, 44100, 48000, 4800),
            (5, 44100, 48000, 6),
            (4800, 48000, 44100, 4410),
        ] {
            let mut decoder = decoder(frames, source, output);
            let mut count = 0;
            while let Some(block) = decoder.next().unwrap() {
                count += block.len();
            }
            assert_eq!(count, expected);
        }
    }
}

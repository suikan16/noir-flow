use std::io::{Read, Seek, SeekFrom};
use symphonia::core::{
    codecs::audio::AudioDecoder,
    formats::{FormatOptions, FormatReader, SeekMode, SeekTo, TrackType},
    io::{MediaSource, MediaSourceStream},
    units::{Time, TimeBase, Timestamp},
};

enum Container {
    Wave,
    Flac,
    Mp3,
}

fn check_container<S: Read + Seek + ?Sized>(
    source: &mut S,
) -> Result<(Container, u64), &'static str> {
    const INVALID: &str = "Некорректный файл или слишком большие метаданные аудио";
    let length = source.seek(SeekFrom::End(0)).map_err(|_| INVALID)?;
    source.seek(SeekFrom::Start(0)).map_err(|_| INVALID)?;
    let mut budget = 1024 * 1024u64;
    for _ in 0..4096 {
        let start = source.stream_position().map_err(|_| INVALID)?;
        let mut header = [0; 10];
        source.read_exact(&mut header[..4]).map_err(|_| INVALID)?;
        if &header[..3] == b"ID3" {
            source.read_exact(&mut header[4..]).map_err(|_| INVALID)?;
            if header[6..10].iter().any(|byte| byte & 0x80 != 0) {
                return Err(INVALID);
            }
            let size = header[6..10]
                .iter()
                .fold(0u64, |size, byte| (size << 7) | u64::from(*byte))
                + if header[3] == 4 && header[5] & 0x10 != 0 {
                    10
                } else {
                    0
                };
            budget = budget.checked_sub(size).ok_or(INVALID)?;
            if size > 256 * 1024 || start + size + 10 > length {
                return Err(INVALID);
            }
            source
                .seek(SeekFrom::Current(size as i64))
                .map_err(|_| INVALID)?;
            continue;
        }
        if &header[..4] == b"fLaC" {
            for _ in 0..4096 {
                source.read_exact(&mut header[..4]).map_err(|_| INVALID)?;
                let size = u32::from_be_bytes([0, header[1], header[2], header[3]]);
                budget = budget.checked_sub(u64::from(size)).ok_or(INVALID)?;
                if size > 256 * 1024
                    || source.stream_position().map_err(|_| INVALID)? + u64::from(size) > length
                {
                    return Err(INVALID);
                }
                source
                    .seek(SeekFrom::Current(i64::from(size)))
                    .map_err(|_| INVALID)?;
                if header[0] & 0x80 != 0 {
                    source.seek(SeekFrom::Start(start)).map_err(|_| INVALID)?;
                    return Ok((Container::Flac, start));
                }
            }
            return Err(INVALID);
        }
        if &header[..4] == b"RIFF" {
            source.seek(SeekFrom::Current(4)).map_err(|_| INVALID)?;
            source.read_exact(&mut header[..4]).map_err(|_| INVALID)?;
            if &header[..4] != b"WAVE" {
                return Err(INVALID);
            }
            let container_start = start;
            for _ in 0..4096 {
                let start = source.stream_position().map_err(|_| INVALID)?;
                if start == length {
                    source
                        .seek(SeekFrom::Start(container_start))
                        .map_err(|_| INVALID)?;
                    return Ok((Container::Wave, container_start));
                }
                source.read_exact(&mut header[..8]).map_err(|_| INVALID)?;
                let size = u64::from(u32::from_le_bytes(header[4..8].try_into().unwrap()));
                if start + 8 + size > length {
                    return Err(INVALID);
                }
                if &header[..4] != b"data" {
                    budget = budget.checked_sub(size).ok_or(INVALID)?;
                    if size > 256 * 1024 {
                        return Err(INVALID);
                    }
                }
                source
                    .seek(SeekFrom::Current((size + (size & 1)) as i64))
                    .map_err(|_| INVALID)?;
            }
            return Err(INVALID);
        }
        if header[0] != 0xff
            || header[1] & 0xe0 != 0xe0
            || header[1] & 0x18 == 0x08
            || header[1] & 6 != 2
            || matches!(header[2] >> 4, 0 | 15)
            || header[2] & 0x0c == 0x0c
        {
            return Err(INVALID);
        }
        source.seek(SeekFrom::Start(start)).map_err(|_| INVALID)?;
        return Ok((Container::Mp3, start));
    }
    Err(INVALID)
}

fn frames_to_skip(
    position: u64,
    base: TimeBase,
    actual: Timestamp,
    rate: u32,
) -> Result<u64, &'static str> {
    let denom = i128::from(base.denom.get());
    let requested = i128::from(position) * denom;
    let actual = i128::from(actual.get()) * i128::from(base.numer.get()) * 1000;
    let difference = requested
        .checked_sub(actual)
        .ok_or("Перемотка вне диапазона")?
        .max(0);
    let frames = difference
        .checked_mul(i128::from(rate))
        .ok_or("Перемотка вне диапазона")?
        / (denom * 1000);
    u64::try_from(frames).map_err(|_| "Перемотка вне диапазона")
}

pub(crate) struct LocalDecoder {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track_id: u32,
    pub(crate) codec: &'static str,
    pub(crate) bits: Option<u32>,
    pub(crate) rate: u32,
    pub(crate) channels: usize,
    pub(crate) duration_ms: Option<u64>,
    time_base: Option<TimeBase>,
    skip_frames: u64,
}

impl LocalDecoder {
    pub(crate) fn new(mut source: Box<dyn MediaSource>) -> Result<Self, &'static str> {
        let (container, offset) = check_container(source.as_mut())?;
        source
            .seek(SeekFrom::Start(0))
            .map_err(|_| "Ошибка чтения аудио")?;
        let mut mss = MediaSourceStream::new(source, Default::default());
        mss.seek(SeekFrom::Start(offset))
            .map_err(|_| "Ошибка чтения аудио")?;
        use symphonia::default::formats::{FlacReader, MpaReader, WavReader};
        // Instantiate exactly the validated container; a scanning probe could bypass its bounds.
        let format: Box<dyn FormatReader> = match container {
            Container::Wave => Box::new(
                WavReader::try_new(mss, FormatOptions::default())
                    .map_err(|_| "Неподдерживаемый WAV")?,
            ),
            Container::Flac => Box::new(
                FlacReader::try_new(mss, FormatOptions::default())
                    .map_err(|_| "Неподдерживаемый FLAC")?,
            ),
            Container::Mp3 => Box::new(
                MpaReader::try_new(mss, FormatOptions::default())
                    .map_err(|_| "Неподдерживаемый MP3")?,
            ),
        };
        let track = format
            .default_track(TrackType::Audio)
            .ok_or("Аудиодорожка не найдена")?;
        let track_id = track.id;
        let time_base = track.time_base;
        let duration_ms = track
            .duration
            .zip(time_base)
            .and_then(|(duration, base)| base.calc_duration(duration))
            .and_then(|time| u64::try_from(time.as_millis()).ok());
        let params = track
            .codec_params
            .as_ref()
            .and_then(|p| p.audio())
            .ok_or("Неизвестный аудиоформат")?;
        let rate = params.sample_rate.ok_or("Неизвестная частота аудио")?;
        let channels = params
            .channels
            .as_ref()
            .map(|c| c.count())
            .ok_or("Неизвестное число каналов")?;
        if rate == 0 || !(1..=2).contains(&channels) {
            return Err("Формат аудио не поддерживается");
        }
        // Check declared allocation before constructing the codec, not only after decoding.
        if params
            .max_frames_per_packet
            .is_some_and(|frames| frames > 131_072)
        {
            return Err("Слишком большой аудиопакет");
        }
        let decoder = symphonia::default::get_codecs()
            .make_audio_decoder(params, &Default::default())
            .map_err(|_| "Декодер недоступен")?;
        use symphonia::core::codecs::audio::well_known::{CODEC_ID_FLAC, CODEC_ID_MP3};
        let codec = match params.codec {
            CODEC_ID_MP3 => "MP3",
            CODEC_ID_FLAC => "FLAC",
            _ => "PCM",
        };
        let bits = if codec == "MP3" {
            None
        } else {
            params.bits_per_sample
        };
        Ok(Self {
            codec,
            bits,
            format,
            decoder,
            track_id,
            rate,
            channels,
            duration_ms,
            time_base,
            skip_frames: 0,
        })
    }
    pub(crate) fn next(&mut self) -> Result<Option<Vec<f32>>, &'static str> {
        loop {
            let Some(packet) = self
                .format
                .next_packet()
                .map_err(|_| "Ошибка чтения аудио")?
            else {
                return Ok(None);
            };
            if packet.track_id != self.track_id {
                continue;
            }
            if packet.data.len() > 1024 * 1024 {
                return Err("Слишком большой аудиопакет");
            }
            let buffer = self
                .decoder
                .decode(&packet)
                .map_err(|_| "Ошибка декодирования аудио")?;
            if buffer.spec().rate() != self.rate
                || buffer.spec().channels().count() != self.channels
            {
                return Err("Изменился формат аудиодорожки");
            }
            if buffer.samples_interleaved() > 262_144 {
                return Err("Слишком большой аудиопакет");
            }
            let mut samples = vec![0.0; buffer.samples_interleaved()];
            buffer.copy_to_slice_interleaved(&mut samples);
            let skip = self.skip_frames.min((samples.len() / self.channels) as u64) as usize;
            self.skip_frames -= skip as u64;
            if skip > 0 {
                samples.drain(..skip * self.channels);
            }
            if samples.is_empty() {
                continue;
            }
            return Ok(Some(samples));
        }
    }
    pub(crate) fn seek_ms(&mut self, position: u64) -> Result<(), &'static str> {
        if self.duration_ms.is_some_and(|duration| position > duration) {
            return Err("Перемотка вне диапазона");
        }
        let base = self.time_base.ok_or("Перемотка недоступна")?;
        let seeked = self
            .format
            .seek(
                SeekMode::Accurate,
                SeekTo::Time {
                    time: Time::from_millis_u64(position),
                    track_id: Some(self.track_id),
                },
            )
            .map_err(|_| "Перемотка не удалась")?;
        self.skip_frames = frames_to_skip(position, base, seeked.actual_ts, self.rate)?;
        self.decoder.reset();
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::Cursor;

    pub(crate) fn wav(rate: u32, frames: u32) -> Vec<u8> {
        let pcm: Vec<u8> = (0..frames).flat_map(|_| 8192i16.to_le_bytes()).collect();
        let mut wav = Vec::new();
        wav.extend(b"RIFF");
        wav.extend((36u32 + pcm.len() as u32).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16u32.to_le_bytes());
        wav.extend(1u16.to_le_bytes());
        wav.extend(1u16.to_le_bytes());
        wav.extend(rate.to_le_bytes());
        wav.extend((rate * 2).to_le_bytes());
        wav.extend(2u16.to_le_bytes());
        wav.extend(16u16.to_le_bytes());
        wav.extend(b"data");
        wav.extend((pcm.len() as u32).to_le_bytes());
        wav.extend(pcm);
        wav
    }

    #[test]
    fn duration_and_seek_bounds_are_known_before_output() {
        let mut decoder = LocalDecoder::new(Box::new(Cursor::new(wav(1000, 100)))).unwrap();
        assert_eq!(decoder.duration_ms, Some(100));
        assert!(decoder.seek_ms(101).is_err());
        decoder.seek_ms(20).unwrap();
        assert_eq!(decoder.next().unwrap().unwrap().len(), 80);
    }

    #[test]
    fn oversized_container_metadata_is_rejected_before_probe() {
        let mut wave = wav(1000, 100);
        wave[36..40].copy_from_slice(b"LIST");
        wave[40..44].copy_from_slice(&0x7fff_ffffu32.to_le_bytes());
        assert!(check_container(&mut Cursor::new(wave)).is_err());
        assert!(
            check_container(&mut Cursor::new(b"ID3\x04\0\0\x7f\x7f\x7f\x7f".to_vec())).is_err()
        );
        assert!(check_container(&mut Cursor::new(b"fLaC\x84\x7f\xff\xff".to_vec())).is_err());
        assert!(check_container(&mut Cursor::new(wav(1000, 100))).is_ok());
    }

    #[test]
    fn probe_cannot_scan_past_an_unchecked_or_fake_mpeg_prefix() {
        let flac = b"fLaC\x84\x7f\xff\xff";
        let mut junk = b"JUNK".to_vec();
        junk.extend(flac);
        assert!(check_container(&mut Cursor::new(junk)).is_err());
        let mut fake_mpeg = vec![0xff, 0xfb, 0x90, 0];
        fake_mpeg.extend(flac);
        assert!(LocalDecoder::new(Box::new(Cursor::new(fake_mpeg))).is_err());
    }

    #[test]
    fn decodes_local_wav_incrementally_to_original_float_samples() {
        let pcm: Vec<u8> = [0i16, 16384, -16384, 8192]
            .iter()
            .flat_map(|x| x.to_le_bytes())
            .collect();
        let mut wav = Vec::new();
        wav.extend(b"RIFF");
        wav.extend((36u32 + pcm.len() as u32).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16u32.to_le_bytes());
        wav.extend(1u16.to_le_bytes());
        wav.extend(2u16.to_le_bytes());
        wav.extend(44100u32.to_le_bytes());
        wav.extend(176400u32.to_le_bytes());
        wav.extend(4u16.to_le_bytes());
        wav.extend(16u16.to_le_bytes());
        wav.extend(b"data");
        wav.extend((pcm.len() as u32).to_le_bytes());
        wav.extend(pcm);
        let mut decoder = LocalDecoder::new(Box::new(Cursor::new(wav))).unwrap();
        let samples = decoder.next().unwrap().unwrap();
        assert_eq!(samples, [0.0, 0.5, -0.5, 0.25]);
        assert!(decoder.next().unwrap().is_none());
    }

    #[test]
    fn invalid_source_returns_an_error() {
        assert!(LocalDecoder::new(Box::new(Cursor::new(b"broken".to_vec()))).is_err());
    }

    #[test]
    fn seek_decodes_at_requested_position() {
        let mut wav = Vec::new();
        let pcm: Vec<u8> = (0..2000)
            .flat_map(|i| (if i < 1000 { 0i16 } else { 16384i16 }).to_le_bytes())
            .collect();
        wav.extend(b"RIFF");
        wav.extend((36u32 + pcm.len() as u32).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16u32.to_le_bytes());
        wav.extend(1u16.to_le_bytes());
        wav.extend(1u16.to_le_bytes());
        wav.extend(1000u32.to_le_bytes());
        wav.extend(2000u32.to_le_bytes());
        wav.extend(2u16.to_le_bytes());
        wav.extend(16u16.to_le_bytes());
        wav.extend(b"data");
        wav.extend((pcm.len() as u32).to_le_bytes());
        wav.extend(pcm);
        let mut decoder = LocalDecoder::new(Box::new(Cursor::new(wav))).unwrap();
        decoder.seek_ms(1000).unwrap();
        let samples = decoder.next().unwrap().unwrap();
        assert!(!samples.is_empty());
        assert!(samples.iter().all(|sample| *sample == 0.5));
    }

    #[test]
    fn seek_counts_frames_without_rounding_packet_time_to_milliseconds() {
        let base = TimeBase::try_new(1, 44_100).unwrap();
        assert_eq!(
            frames_to_skip(100, base, Timestamp::new(1152), 44_100).unwrap(),
            3258
        );
    }
}

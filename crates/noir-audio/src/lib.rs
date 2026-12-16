use std::fmt;

mod device;
mod equalizer;
mod local;
mod meter;
mod playback;
mod resample;
mod spectrum;
pub use device::{OutputDevice, output_devices};
pub use playback::*;
pub use symphonia::core::io::MediaSource;

pub const SAMPLE_LIMIT: usize = 512 * 1024;

#[derive(Debug)]
pub struct DecodeSummary {
    pub codec: &'static str,
    pub sample_rate: u32,
    pub channels: usize,
    pub decoded_frames: u64,
}

#[derive(Debug)]
pub struct DecodeError;
impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Не удалось декодировать ограниченный образец аудио.")
    }
}
impl std::error::Error for DecodeError {}

pub fn decode_sample(bytes: Vec<u8>, extension: &str) -> Result<DecodeSummary, DecodeError> {
    use std::io::Cursor;
    use symphonia::core::{
        errors::Error,
        formats::{FormatOptions, TrackType, probe::Hint},
        io::MediaSourceStream,
    };
    if bytes.is_empty() || bytes.len() > SAMPLE_LIMIT {
        return Err(DecodeError);
    }
    let mss = MediaSourceStream::new(Box::new(Cursor::new(bytes)), Default::default());
    let mut hint = Hint::new();
    hint.with_extension(extension);
    let mut format = symphonia::default::get_probe()
        .probe(&hint, mss, FormatOptions::default(), Default::default())
        .map_err(|_| DecodeError)?;
    let track = format.default_track(TrackType::Audio).ok_or(DecodeError)?;
    let track_id = track.id;
    let params = track
        .codec_params
        .as_ref()
        .and_then(|params| params.audio())
        .ok_or(DecodeError)?;
    use symphonia::core::codecs::audio::well_known::{
        CODEC_ID_FLAC, CODEC_ID_MP3, CODEC_ID_PCM_S16LE,
    };
    let codec = match params.codec {
        CODEC_ID_MP3 => "MP3",
        CODEC_ID_FLAC => "FLAC",
        CODEC_ID_PCM_S16LE => "PCM",
        _ => "Other",
    };
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(params, &Default::default())
        .map_err(|_| DecodeError)?;
    let mut summary = DecodeSummary {
        codec,
        sample_rate: 0,
        channels: 0,
        decoded_frames: 0,
    };
    // shortcut: validate a bounded sample only; full streaming/seek belongs to the audio engine.
    for _ in 0..1024 {
        let packet = match format.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) | Err(Error::IoError(_)) => break,
            Err(_) => return Err(DecodeError),
        };
        if packet.track_id != track_id {
            continue;
        }
        match decoder.decode(&packet) {
            Ok(buffer) => {
                summary.sample_rate = buffer.spec().rate();
                summary.channels = buffer.spec().channels().count();
                summary.decoded_frames += buffer.frames() as u64;
                if summary.decoded_frames >= summary.sample_rate as u64 {
                    break;
                }
            }
            Err(Error::DecodeError(_)) | Err(Error::IoError(_)) => continue,
            Err(_) => return Err(DecodeError),
        }
    }
    if summary.decoded_frames == 0 || summary.sample_rate == 0 || summary.channels == 0 {
        return Err(DecodeError);
    }
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_real_pcm_wav_even_with_an_mp3_hint() {
        let pcm: Vec<u8> = (0..256i16).flat_map(i16::to_le_bytes).collect();
        let mut wav = Vec::new();
        wav.extend(b"RIFF");
        wav.extend((36u32 + pcm.len() as u32).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16u32.to_le_bytes());
        wav.extend(1u16.to_le_bytes());
        wav.extend(1u16.to_le_bytes());
        wav.extend(44100u32.to_le_bytes());
        wav.extend(88200u32.to_le_bytes());
        wav.extend(2u16.to_le_bytes());
        wav.extend(16u16.to_le_bytes());
        wav.extend(b"data");
        wav.extend((pcm.len() as u32).to_le_bytes());
        wav.extend(pcm);
        let result = decode_sample(wav, "mp3").unwrap();
        assert_eq!(result.sample_rate, 44100);
        assert_eq!(result.codec, "PCM");
        assert_eq!(result.channels, 1);
        assert_eq!(result.decoded_frames, 256);
    }

    #[test]
    fn corrupt_and_oversized_samples_are_rejected() {
        assert!(decode_sample(b"not audio".to_vec(), "mp3").is_err());
        assert!(decode_sample(vec![0; SAMPLE_LIMIT + 1], "mp3").is_err());
    }
}

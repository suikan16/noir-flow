use std::sync::Arc;
use std::sync::atomic::Ordering;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, SupportedStreamConfig, SupportedStreamConfigRange};
use rtrb::Consumer;

use crate::playback::{PcmFrame, Realtime, render_dsp};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputDevice {
    pub id: String,
    pub name: String,
}

pub fn output_devices() -> Result<Vec<OutputDevice>, &'static str> {
    let devices = cpal::default_host()
        .output_devices()
        .map_err(|_| "Не удалось получить аудиоустройства")?;
    devices
        .take(128)
        .map(|device| {
            let id = device
                .id()
                .map_err(|_| "Не удалось определить устройство")?
                .to_string();
            let description = device
                .description()
                .map_err(|_| "Не удалось прочитать имя устройства")?;
            let name = description
                .name()
                .chars()
                .filter(|ch| !ch.is_control())
                .take(256)
                .collect();
            Ok(OutputDevice { id, name })
        })
        .collect()
}

pub(crate) struct Output {
    pub(crate) rate: u32,
    pub(crate) channels: u16,
    pub(crate) format: String,
    pub(crate) name: String,
    // Keep the stream alive while playback is active.
    _stream: cpal::Stream,
}

fn select_config(
    configs: impl Iterator<Item = SupportedStreamConfigRange>,
    rate: u32,
) -> Option<SupportedStreamConfig> {
    configs
        .filter(|config| {
            (config.channels() == 1 || config.channels() == 2)
                && matches!(
                    config.sample_format(),
                    SampleFormat::F32 | SampleFormat::I16 | SampleFormat::U16
                )
                && config.max_sample_rate() >= 8000
                && config.min_sample_rate() <= 384000
        })
        .max_by_key(|config| {
            (
                config.min_sample_rate() <= rate && rate <= config.max_sample_rate(),
                config.channels(),
                config.sample_format() == SampleFormat::F32,
            )
        })
        .and_then(|config| {
            let selected = rate.clamp(
                config.min_sample_rate().max(8000),
                config.max_sample_rate().min(384000),
            );
            config.try_with_sample_rate(selected)
        })
}

pub(crate) fn open_output(
    rate: u32,
    device_id: Option<&str>,
    pcm: Consumer<PcmFrame>,
    rt: Arc<Realtime>,
) -> Result<Output, &'static str> {
    let host = cpal::default_host();
    let device = if let Some(id) = device_id {
        host.device_by_id(&id.parse().map_err(|_| "Некорректное устройство")?)
    } else {
        host.default_output_device()
    }
    .ok_or("Устройство вывода не найдено")?;
    let configs = device
        .supported_output_configs()
        .map_err(|_| "Не удалось получить форматы устройства")?;
    let selected =
        select_config(configs, rate).ok_or("Устройство не поддерживает нужный формат и частоту")?;
    let output_rate = selected.sample_rate();
    let channels = selected.channels();
    let name = device
        .description()
        .map_err(|_| "Не удалось прочитать имя устройства")?
        .name()
        .chars()
        .filter(|ch| !ch.is_control())
        .take(256)
        .collect();
    let format = selected.sample_format();
    let stream_config = selected.config();
    let stream = match format {
        SampleFormat::F32 => build_stream::<f32>(&device, stream_config, pcm, rt)?,
        SampleFormat::I16 => build_stream::<i16>(&device, stream_config, pcm, rt)?,
        SampleFormat::U16 => build_stream::<u16>(&device, stream_config, pcm, rt)?,
        _ => return Err("Формат устройства не поддерживается"),
    };
    stream
        .play()
        .map_err(|_| "Не удалось запустить аудиоустройство")?;
    Ok(Output {
        _stream: stream,
        rate: output_rate,
        channels,
        format: format.to_string(),
        name,
    })
}

fn build_stream<T: cpal::SizedSample + cpal::FromSample<f32>>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    mut pcm: Consumer<PcmFrame>,
    rt: Arc<Realtime>,
) -> Result<cpal::Stream, &'static str> {
    let channels = usize::from(config.channels);
    let mut dsp = crate::equalizer::Dsp::new(config.sample_rate);
    let mut meter = crate::meter::Analyzer::with_spectrum(config.sample_rate, rt.spectrum.clone());
    let callback_rt = rt.clone();
    device
        .build_output_stream(
            config,
            move |output: &mut [T], info| {
                let timestamp = info.timestamp();
                meter.timing(timestamp.playback.duration_since(timestamp.callback));
                render_dsp(
                    output,
                    channels,
                    &mut pcm,
                    &callback_rt,
                    &mut dsp,
                    &mut meter,
                )
            },
            move |_| {
                rt.device_failed.store(true, Ordering::Release);
            },
            None,
        )
        .map_err(|_| "Не удалось открыть аудиоустройство")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(
        channels: u16,
        min: u32,
        max: u32,
        format: SampleFormat,
    ) -> SupportedStreamConfigRange {
        SupportedStreamConfigRange::new(
            channels,
            min,
            max,
            cpal::SupportedBufferSize::Unknown,
            format,
        )
    }

    #[test]
    fn output_selects_source_rate_and_prefers_stereo_float() {
        let configs = [
            config(1, 44_100, 48_000, SampleFormat::I16),
            config(2, 44_100, 48_000, SampleFormat::F32),
            config(2, 96_000, 96_000, SampleFormat::F32),
        ];
        let selected = select_config(configs.into_iter(), 44_100).unwrap();
        assert_eq!(selected.sample_rate(), 44_100);
        assert_eq!(selected.channels(), 2);
        assert_eq!(selected.sample_format(), SampleFormat::F32);
    }

    #[test]
    fn output_rejects_missing_rate_and_unsupported_formats() {
        let configs = [
            config(2, 48_000, 48_000, SampleFormat::F32),
            config(2, 44_100, 44_100, SampleFormat::I8),
        ];
        assert_eq!(
            select_config(configs.into_iter(), 44_100)
                .unwrap()
                .sample_rate(),
            48_000
        );
    }
}

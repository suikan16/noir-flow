use std::{
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering},
        mpsc::{self, SyncSender},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use crate::{device, local::LocalDecoder};
use rtrb::{Consumer, Producer, RingBuffer};

#[derive(Clone, Copy)]
pub(crate) struct PcmFrame {
    samples: [f32; 2],
    generation: u64,
    position_ms: u64,
}

#[derive(Default)]
pub(crate) struct Realtime {
    pub(crate) equalizer: crate::equalizer::Control,
    generation: AtomicU64,
    paused: AtomicBool,
    volume: AtomicU32,
    position_ms: AtomicU64,
    rendered_frames: AtomicU64,
    level: Arc<AtomicU32>,
    pub(crate) spectrum: Arc<AtomicU64>,
    pub(crate) device_failed: AtomicBool,
    cancelled: AtomicBool,
    seeking: AtomicBool,
    rendering: AtomicBool,
}

struct RenderGuard<'a>(&'a AtomicBool);
impl Drop for RenderGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}
fn begin_render(rt: &Realtime) -> Option<RenderGuard<'_>> {
    rt.rendering.store(true, Ordering::SeqCst);
    let guard = RenderGuard(&rt.rendering);
    if rt.seeking.load(Ordering::SeqCst) {
        return None;
    }
    Some(guard)
}

pub(crate) fn render_dsp<T: cpal::Sample + cpal::FromSample<f32>>(
    output: &mut [T],
    channels: usize,
    pcm: &mut Consumer<PcmFrame>,
    rt: &Realtime,
    dsp: &mut crate::equalizer::Dsp,
    meter: &mut crate::meter::Analyzer,
) {
    output.fill(T::EQUILIBRIUM);
    if channels == 0 || rt.paused.load(Ordering::Acquire) {
        meter.reset();
        rt.level.store(0, Ordering::Relaxed);
        return;
    }
    // Two SeqCst flags let seek wait outside the realtime callback, which never waits.
    let Some(_active) = begin_render(rt) else {
        return;
    };
    let generation = rt.generation.load(Ordering::Acquire);
    dsp.sync(&rt.equalizer, generation);
    let volume = f32::from_bits(rt.volume.load(Ordering::Relaxed));
    // Bound stale-frame work by the ring size, even if a producer refills concurrently.
    let mut remaining = pcm.slots();
    let mut rendered = 0;
    let spectral = Arc::strong_count(&rt.spectrum) > 1;
    let watching = spectral || Arc::strong_count(&rt.level) > 1;
    meter.spectral_active(spectral, volume);
    if watching {
        meter.begin(generation);
    } else {
        meter.reset();
    }
    let mut energy = 0.0f32;
    'frames: for frame in output.chunks_exact_mut(channels) {
        let next = loop {
            if remaining == 0 {
                break 'frames;
            }
            remaining -= 1;
            match pcm.pop() {
                Ok(item) if item.generation == generation => break item,
                Ok(_) => continue,
                Err(_) => break 'frames,
            }
        };
        let samples = dsp.process(next.samples);
        let stereo = if channels == 1 {
            [(samples[0] + samples[1]) * 0.5; 2]
        } else {
            samples
        };
        if watching {
            meter.push(stereo);
        } else {
            energy += stereo[0] * stereo[0] + stereo[1] * stereo[1];
        }
        for (index, sample) in frame.iter_mut().enumerate() {
            let value = match (channels, index) {
                (1, _) => (samples[0] + samples[1]) * 0.5,
                (_, 0) => samples[0],
                (_, 1) => samples[1],
                _ => 0.0,
            };
            *sample = T::from_sample(value * volume);
        }
        rt.position_ms.store(next.position_ms, Ordering::Relaxed);
        rendered += 1;
    }
    let levels = if watching {
        meter.finish(output.len() / channels, volume)
    } else {
        // Legacy WatchPlayback uses a single RMS value.
        let rms = (energy / (2. * rendered.max(1) as f32)).sqrt();
        [(rms * volume * 480.).clamp(0., 100.) as u8, 0, 0, 0]
    };
    rt.level
        .store(u32::from_le_bytes(levels), Ordering::Relaxed);
    rt.rendered_frames.fetch_add(rendered, Ordering::Relaxed);
}

#[cfg(test)]
fn render<T: cpal::Sample + cpal::FromSample<f32>>(
    output: &mut [T],
    channels: usize,
    pcm: &mut Consumer<PcmFrame>,
    rt: &Realtime,
) {
    render_dsp(
        output,
        channels,
        pcm,
        rt,
        &mut crate::equalizer::Dsp::new(48000),
        &mut crate::meter::Analyzer::new(48000),
    );
}

fn queue_samples(
    pcm: &mut Producer<PcmFrame>,
    samples: &[f32],
    channels: usize,
    index: &mut usize,
    generation: u64,
    rate: u32,
    start_frame: u64,
) -> bool {
    while *index + channels <= samples.len() {
        let samples_for_frame = if channels == 1 {
            [samples[*index]; 2]
        } else {
            [samples[*index], samples[*index + 1]]
        };
        let frame_number = start_frame.saturating_add((*index / channels) as u64);
        let frame = PcmFrame {
            samples: samples_for_frame,
            generation,
            position_ms: frame_number.saturating_mul(1000) / u64::from(rate),
        };
        if pcm.push(frame).is_err() {
            return false;
        }
        *index += channels;
    }
    true
}

const RING_FRAMES: usize = 96_000;
const PLAYING: u8 = 0;
const ENDED: u8 = 1;
const FAILED: u8 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaybackState {
    Playing,
    Paused,
    Ended,
    Failed,
}

#[derive(Debug)]
pub struct PlaybackError(pub &'static str);
impl std::fmt::Display for PlaybackError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for PlaybackError {}

enum Command {
    Seek(u64, SyncSender<Result<(), &'static str>>),
}

/// Local file playback. Open and drop can block; run them off an async runtime thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Signal {
    pub codec: String,
    pub bits: Option<u32>,
    pub source_rate: u32,
    pub source_channels: usize,
    pub output_rate: u32,
    pub output_channels: u16,
    pub output_format: String,
    pub device_name: String,
}

pub struct LocalPlayer {
    signal: Signal,
    realtime: Arc<Realtime>,
    state: Arc<AtomicU8>,
    commands: SyncSender<Command>,
    worker: Option<JoinHandle<()>>,
    duration_ms: Option<u64>,
    failure: Arc<Mutex<Option<&'static str>>>,
}

impl LocalPlayer {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, PlaybackError> {
        let file =
            std::fs::File::open(path).map_err(|_| PlaybackError("Не удалось открыть аудиофайл"))?;
        Self::open_file(file)
    }
    /// Accept an already validated file handle; Core must not reopen an IPC path here.
    pub fn open_file(file: std::fs::File) -> Result<Self, PlaybackError> {
        Self::open_source(Box::new(file))
    }
    /// A bounded seekable source, owned only by Core and the decoder worker.
    pub fn open_source(source: Box<dyn crate::MediaSource>) -> Result<Self, PlaybackError> {
        Self::open_source_on(source, None)
    }
    pub fn open_source_on(
        source: Box<dyn crate::MediaSource>,
        device_id: Option<String>,
    ) -> Result<Self, PlaybackError> {
        let realtime = Arc::new(Realtime {
            volume: AtomicU32::new(1.0f32.to_bits()),
            paused: AtomicBool::new(true),
            ..Default::default()
        });
        let state = Arc::new(AtomicU8::new(PLAYING));
        let (commands, receiver) = mpsc::sync_channel(4);
        let (ready, result) = mpsc::sync_channel(1);
        let rt = realtime.clone();
        let status = state.clone();
        let failure = Arc::new(Mutex::new(None));
        let worker_failure = failure.clone();
        let worker = thread::Builder::new()
            .name("noir-local-audio".into())
            .spawn(move || {
                let result = run_local(source, device_id, rt, status.clone(), receiver, ready);
                if let Err(message) = result {
                    *worker_failure.lock().unwrap() = Some(message);
                    status.store(FAILED, Ordering::Release);
                }
            })
            .map_err(|_| PlaybackError("Не удалось запустить аудиопоток"))?;
        match result.recv() {
            Ok(Ok((duration_ms, signal))) => Ok(Self {
                signal,
                realtime,
                state,
                commands,
                worker: Some(worker),
                duration_ms,
                failure,
            }),
            Ok(Err(message)) => {
                let _ = worker.join();
                Err(PlaybackError(message))
            }
            Err(_) => {
                let _ = worker.join();
                Err(PlaybackError("Не удалось открыть аудио"))
            }
        }
    }
    pub fn set_paused(&self, paused: bool) {
        self.realtime.paused.store(paused, Ordering::Release);
    }
    pub fn set_equalizer(
        &self,
        enabled: bool,
        gains: [i8; 10],
        preamp: i8,
    ) -> Result<(), PlaybackError> {
        self.realtime.equalizer.set(enabled, gains, preamp)
    }
    pub fn set_volume(&self, volume: f32) -> Result<(), PlaybackError> {
        if !volume.is_finite() || !(0.0..=1.0).contains(&volume) {
            return Err(PlaybackError("Громкость вне диапазона"));
        }
        self.realtime
            .volume
            .store(volume.to_bits(), Ordering::Relaxed);
        Ok(())
    }
    /// Wait for decoder acknowledgement. Call only on the dedicated audio owner.
    pub fn seek_ms(&self, position: u64) -> Result<(), PlaybackError> {
        if self.state() == PlaybackState::Failed {
            return Err(PlaybackError("Аудиопоток остановлен после ошибки"));
        }
        let (ack, result) = mpsc::sync_channel(1);
        self.commands
            .try_send(Command::Seek(position, ack))
            .map_err(|_| PlaybackError("Очередь перемотки занята"))?;
        result
            .recv_timeout(Duration::from_secs(3))
            .map_err(|_| PlaybackError("Нет подтверждения перемотки"))?
            .map_err(PlaybackError)
    }
    pub fn signal(&self) -> &Signal {
        &self.signal
    }
    pub fn duration_ms(&self) -> Option<u64> {
        self.duration_ms
    }
    pub fn error_message(&self) -> Option<&'static str> {
        if self.realtime.device_failed.load(Ordering::Acquire) {
            Some("Ошибка аудиоустройства")
        } else {
            self.failure.lock().ok().and_then(|message| *message)
        }
    }
    pub fn position_ms(&self) -> u64 {
        self.realtime.position_ms.load(Ordering::Relaxed)
    }
    pub fn level(&self) -> u8 {
        self.realtime.level.load(Ordering::Relaxed) as u8
    }
    pub fn meter(&self) -> std::sync::Weak<AtomicU32> {
        Arc::downgrade(&self.realtime.level)
    }
    pub fn spectrum(&self) -> std::sync::Weak<AtomicU64> {
        Arc::downgrade(&self.realtime.spectrum)
    }
    pub fn played_ms(&self) -> u64 {
        self.realtime
            .rendered_frames
            .load(Ordering::Relaxed)
            .saturating_mul(1000)
            / u64::from(self.signal().output_rate.max(1))
    }
    pub fn state(&self) -> PlaybackState {
        if self.realtime.device_failed.load(Ordering::Acquire)
            || self.state.load(Ordering::Acquire) == FAILED
        {
            PlaybackState::Failed
        } else if self.state.load(Ordering::Acquire) == ENDED {
            PlaybackState::Ended
        } else if self.realtime.paused.load(Ordering::Acquire) {
            PlaybackState::Paused
        } else {
            PlaybackState::Playing
        }
    }
}

impl Drop for LocalPlayer {
    fn drop(&mut self) {
        self.realtime.cancelled.store(true, Ordering::Release);
        // Disconnecting the channel wakes the owner even when the bounded queue is full.
        let (replacement, _) = mpsc::sync_channel(1);
        drop(std::mem::replace(&mut self.commands, replacement));
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn run_local(
    source: Box<dyn crate::MediaSource>,
    device_id: Option<String>,
    rt: Arc<Realtime>,
    state: Arc<AtomicU8>,
    commands: mpsc::Receiver<Command>,
    ready: SyncSender<Result<(Option<u64>, Signal), &'static str>>,
) -> Result<(), &'static str> {
    let setup = (|| {
        let decoder = LocalDecoder::new(source)?;
        let (producer, consumer) = RingBuffer::new(RING_FRAMES);
        let output = device::open_output(decoder.rate, device_id.as_deref(), consumer, rt.clone())?;
        let signal = Signal {
            codec: decoder.codec.into(),
            bits: decoder.bits,
            source_rate: decoder.rate,
            source_channels: decoder.channels,
            output_rate: output.rate,
            output_channels: output.channels,
            output_format: output.format.clone(),
            device_name: output.name.clone(),
        };
        let decoder = crate::resample::OutputDecoder::new(decoder, output.rate)?;
        Ok::<_, &'static str>((decoder, producer, output, signal))
    })();
    let (decoder, producer, _output, signal) = match setup {
        Ok(parts) => parts,
        Err(error) => {
            let _ = ready.send(Err(error));
            return Err(error);
        }
    };
    let _ = ready.send(Ok((decoder.duration_ms, signal)));
    run_output_decoder(decoder, producer, rt, state, commands)
}

#[cfg(test)]
fn run_decoder(
    decoder: LocalDecoder,
    producer: Producer<PcmFrame>,
    rt: Arc<Realtime>,
    state: Arc<AtomicU8>,
    commands: mpsc::Receiver<Command>,
) -> Result<(), &'static str> {
    let rate = decoder.rate;
    run_output_decoder(
        crate::resample::OutputDecoder::new(decoder, rate)?,
        producer,
        rt,
        state,
        commands,
    )
}
fn run_output_decoder(
    mut decoder: crate::resample::OutputDecoder,
    mut producer: Producer<PcmFrame>,
    rt: Arc<Realtime>,
    state: Arc<AtomicU8>,
    commands: mpsc::Receiver<Command>,
) -> Result<(), &'static str> {
    let mut samples = Vec::new();
    let mut index = 0;
    let mut frame_start = 0u64;
    let mut chunk_start = 0u64;
    let mut eof = false;
    loop {
        if rt.cancelled.load(Ordering::Acquire) {
            return Ok(());
        }
        if rt.device_failed.load(Ordering::Acquire) {
            return Err("Ошибка аудиоустройства");
        }
        match commands.try_recv() {
            Ok(Command::Seek(position, ack)) => {
                if decoder
                    .duration_ms
                    .is_some_and(|duration| position > duration)
                {
                    let _ = ack.send(Err("Перемотка вне диапазона"));
                    continue;
                }
                rt.seeking.store(true, Ordering::SeqCst);
                while rt.rendering.load(Ordering::SeqCst) {
                    if rt.cancelled.load(Ordering::Acquire) {
                        return Ok(());
                    }
                    thread::sleep(Duration::from_millis(1));
                }
                if let Err(error) = decoder.seek_ms(position) {
                    let _ = ack.send(Err(error));
                    return Err(error);
                }
                rt.generation.fetch_add(1, Ordering::AcqRel);
                rt.level.store(0, Ordering::Relaxed);
                rt.position_ms.store(position, Ordering::Relaxed);
                frame_start = position.saturating_mul(u64::from(decoder.rate)) / 1000;
                samples.clear();
                index = 0;
                eof = false;
                state.store(PLAYING, Ordering::Release);
                rt.seeking.store(false, Ordering::SeqCst);
                let _ = ack.send(Ok(()));
            }
            Err(mpsc::TryRecvError::Disconnected) => return Ok(()),
            Err(mpsc::TryRecvError::Empty) => {}
        }
        if rt.device_failed.load(Ordering::Acquire) {
            return Err("Ошибка аудиоустройства");
        }
        if index == samples.len() && !eof {
            match decoder.next()? {
                Some(next) => {
                    samples = next;
                    index = 0;
                    chunk_start = frame_start;
                    frame_start =
                        frame_start.saturating_add((samples.len() / decoder.channels) as u64);
                }
                None => eof = true,
            }
        }
        if eof {
            if producer.slots() == RING_FRAMES && !rt.rendering.load(Ordering::SeqCst) {
                // No callback can still publish the last frame's start after this end position.
                rt.position_ms.store(
                    decoder.duration_ms.unwrap_or_else(|| {
                        frame_start.saturating_mul(1000) / u64::from(decoder.rate)
                    }),
                    Ordering::Relaxed,
                );
                state.store(ENDED, Ordering::Release);
            }
            thread::sleep(Duration::from_millis(5));
        } else {
            let generation = rt.generation.load(Ordering::Acquire);
            if !queue_samples(
                &mut producer,
                &samples,
                decoder.channels,
                &mut index,
                generation,
                decoder.rate,
                chunk_start,
            ) {
                thread::sleep(Duration::from_millis(3));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn output_callback_uses_equalizer_control_without_touching_other_channel() {
        let rt = Realtime::default();
        rt.volume.store(1.0f32.to_bits(), Ordering::Relaxed);
        rt.equalizer
            .set(true, [0, 0, 0, 0, 0, -12, 0, 0, 0, 0], 0)
            .unwrap();
        let (mut producer, mut consumer) = RingBuffer::new(48000);
        for i in 0..48000 {
            producer
                .push(PcmFrame {
                    samples: [
                        (i as f32 * std::f32::consts::TAU * 1000. / 48000.).sin() * 0.1,
                        0.,
                    ],
                    generation: 0,
                    position_ms: 0,
                })
                .unwrap();
        }
        let mut output = [0f32; 96000];
        render_dsp(
            &mut output,
            2,
            &mut consumer,
            &rt,
            &mut crate::equalizer::Dsp::new(48000),
            &mut crate::meter::Analyzer::new(48000),
        );
        let power: f32 = output[48000..]
            .iter()
            .step_by(2)
            .map(|x| x * x)
            .sum::<f32>()
            / 24000.;
        assert!(power < 0.0004 && power > 0.0001);
        assert!(output.iter().skip(1).step_by(2).all(|x| *x == 0.));
    }
    use super::*;
    use rtrb::RingBuffer;

    #[test]
    fn seek_waits_for_active_callback_before_acknowledging_new_position() {
        let decoder = LocalDecoder::new(Box::new(std::io::Cursor::new(crate::local::tests::wav(
            1000, 100,
        ))))
        .unwrap();
        let rt = Arc::new(Realtime::default());
        let active = begin_render(&rt).unwrap();
        let worker_rt = rt.clone();
        let (producer, _consumer) = RingBuffer::new(RING_FRAMES);
        let (commands, receiver) = mpsc::sync_channel(4);
        let worker = thread::spawn(move || {
            run_decoder(
                decoder,
                producer,
                worker_rt,
                Arc::new(AtomicU8::new(PLAYING)),
                receiver,
            )
        });
        let (ack, result) = mpsc::sync_channel(1);
        commands.send(Command::Seek(20, ack)).unwrap();
        assert!(result.recv_timeout(Duration::from_millis(30)).is_err());
        rt.position_ms.store(99, Ordering::Relaxed);
        drop(active);
        assert_eq!(result.recv_timeout(Duration::from_secs(1)).unwrap(), Ok(()));
        assert_eq!(rt.position_ms.load(Ordering::Acquire), 20);
        rt.cancelled.store(true, Ordering::Release);
        assert!(worker.join().unwrap().is_ok());
    }

    #[test]
    fn owner_drains_eof_seeks_after_end_and_stops_with_a_full_queue() {
        let decoder = LocalDecoder::new(Box::new(std::io::Cursor::new(crate::local::tests::wav(
            1000, 100,
        ))))
        .unwrap();
        let rt = Arc::new(Realtime {
            volume: AtomicU32::new(1.0f32.to_bits()),
            ..Default::default()
        });
        let state = Arc::new(AtomicU8::new(PLAYING));
        let (producer, mut consumer) = RingBuffer::new(RING_FRAMES);
        let (commands, receiver) = mpsc::sync_channel(4);
        let worker_rt = rt.clone();
        let worker_state = state.clone();
        let worker = thread::spawn(move || {
            run_decoder(decoder, producer, worker_rt, worker_state, receiver)
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while state.load(Ordering::Acquire) != ENDED {
            render(&mut [0.0f32; 128], 1, &mut consumer, &rt);
            assert!(std::time::Instant::now() < deadline);
            thread::yield_now();
        }
        assert_eq!(rt.position_ms.load(Ordering::Acquire), 100);
        rt.paused.store(true, Ordering::Release);
        let (ack, result) = mpsc::sync_channel(1);
        commands.send(Command::Seek(20, ack)).unwrap();
        assert_eq!(result.recv_timeout(Duration::from_secs(1)).unwrap(), Ok(()));
        assert_eq!(state.load(Ordering::Acquire), PLAYING);
        assert_eq!(rt.position_ms.load(Ordering::Acquire), 20);
        for _ in 0..4 {
            let (ack, _) = mpsc::sync_channel(1);
            let _ = commands.try_send(Command::Seek(30, ack));
        }
        rt.cancelled.store(true, Ordering::Release);
        assert!(worker.join().unwrap().is_ok());
    }

    #[test]
    fn device_failure_stops_owner_without_consuming_audio() {
        let decoder = LocalDecoder::new(Box::new(std::io::Cursor::new(crate::local::tests::wav(
            1000, 100,
        ))))
        .unwrap();
        let rt = Arc::new(Realtime::default());
        rt.device_failed.store(true, Ordering::Release);
        let (producer, _consumer) = RingBuffer::new(RING_FRAMES);
        let (_commands, receiver) = mpsc::sync_channel(4);
        assert!(
            run_decoder(
                decoder,
                producer,
                rt,
                Arc::new(AtomicU8::new(PLAYING)),
                receiver
            )
            .is_err()
        );
    }

    fn realtime() -> Realtime {
        Realtime {
            volume: AtomicU32::new(0.5f32.to_bits()),
            generation: AtomicU64::new(2),
            ..Default::default()
        }
    }

    #[test]
    fn meter_follows_rendered_frames_without_changing_samples() {
        let rt = realtime();
        let levels = rt.level.clone();
        let (mut producer, mut consumer) = RingBuffer::new(480);
        for n in 0..480 {
            let v = 0.25 * (std::f32::consts::TAU * n as f32 / 480.).sin();
            producer
                .push(PcmFrame {
                    samples: [v, -v],
                    generation: 2,
                    position_ms: 0,
                })
                .unwrap();
        }
        let mut output = [0f32; 960];
        render(&mut output, 2, &mut consumer, &rt);
        assert_eq!(&output[240..242], &[0.125, -0.125]);
        let [total, bass, mid, high] = levels.load(Ordering::Relaxed).to_le_bytes();
        assert!(total > 20 && bass > mid && bass > high);
        rt.paused.store(true, Ordering::Relaxed);
        render(&mut output, 2, &mut consumer, &rt);
        assert_eq!(levels.load(Ordering::Relaxed), 0);
    }
    #[test]
    fn callback_applies_volume_without_advancing_during_pause() {
        let rt = realtime();
        let (mut producer, mut consumer) = RingBuffer::new(2);
        for position_ms in [10, 20] {
            producer
                .push(PcmFrame {
                    samples: [0.8, -0.4],
                    generation: 2,
                    position_ms,
                })
                .ok()
                .unwrap();
        }
        rt.paused.store(true, Ordering::Relaxed);
        let mut output = [1.0f32; 2];
        render(&mut output, 2, &mut consumer, &rt);
        assert_eq!(output, [0.0, 0.0]);
        assert_eq!(rt.position_ms.load(Ordering::Relaxed), 0);
        assert!(
            producer
                .push(PcmFrame {
                    samples: [1.0; 2],
                    generation: 2,
                    position_ms: 99
                })
                .is_err()
        );
        rt.paused.store(false, Ordering::Relaxed);
        render(&mut output, 2, &mut consumer, &rt);
        assert_eq!(output, [0.4, -0.2]);
        assert_eq!(rt.level.load(Ordering::Relaxed), 100);
        assert_eq!(rt.rendered_frames.load(Ordering::Relaxed), 1);
        assert_eq!(rt.position_ms.load(Ordering::Relaxed), 10);
        assert!(
            producer
                .push(PcmFrame {
                    samples: [1.0; 2],
                    generation: 2,
                    position_ms: 99
                })
                .is_ok()
        );
    }

    #[test]
    fn seek_discards_cancelled_pcm_and_underrun_is_silence() {
        let rt = realtime();
        let (mut producer, mut consumer) = RingBuffer::new(3);
        for generation in [1, 1, 2] {
            producer
                .push(PcmFrame {
                    samples: [0.5, 0.25],
                    generation,
                    position_ms: 500,
                })
                .ok()
                .unwrap();
        }
        let mut output = [1.0f32; 4];
        render(&mut output, 2, &mut consumer, &rt);
        assert_eq!(output, [0.25, 0.125, 0.0, 0.0]);
        assert_eq!(rt.position_ms.load(Ordering::Relaxed), 500);
    }

    #[test]
    fn mono_output_averages_channels_and_short_buffer_is_silent() {
        let rt = realtime();
        let (mut producer, mut consumer) = RingBuffer::new(1);
        producer
            .push(PcmFrame {
                samples: [0.8, -0.4],
                generation: 2,
                position_ms: 10,
            })
            .ok()
            .unwrap();
        let mut output = [1.0f32; 2];
        render(&mut output, 1, &mut consumer, &rt);
        assert_eq!(output, [0.1, 0.0]);
        assert_eq!(rt.position_ms.load(Ordering::Relaxed), 10);
    }

    #[test]
    fn partial_interleaved_frame_does_not_consume_audio() {
        let rt = realtime();
        let (mut producer, mut consumer) = RingBuffer::new(1);
        producer
            .push(PcmFrame {
                samples: [0.8, -0.4],
                generation: 2,
                position_ms: 10,
            })
            .ok()
            .unwrap();
        let mut output = [1.0f32; 1];
        render(&mut output, 2, &mut consumer, &rt);
        assert_eq!(output, [0.0]);
        assert_eq!(rt.position_ms.load(Ordering::Relaxed), 0);
        let mut full = [1.0f32; 2];
        render(&mut full, 2, &mut consumer, &rt);
        assert_eq!(full, [0.4, -0.2]);
    }

    #[test]
    fn producer_resumes_after_ring_fills_without_losing_frames() {
        let (mut producer, mut consumer) = RingBuffer::new(1);
        let samples = [0.25, -0.25, 0.5, -0.5];
        let mut index = 0;
        assert!(!queue_samples(
            &mut producer,
            &samples,
            2,
            &mut index,
            2,
            1000,
            100
        ));
        assert_eq!(index, 2);
        let first = consumer.pop().unwrap();
        assert_eq!(first.samples, [0.25, -0.25]);
        assert_eq!(first.position_ms, 100);
        assert!(queue_samples(
            &mut producer,
            &samples,
            2,
            &mut index,
            2,
            1000,
            100
        ));
        let second = consumer.pop().unwrap();
        assert_eq!(second.samples, [0.5, -0.5]);
        assert_eq!(second.position_ms, 101);
        assert_eq!(second.generation, 2);
    }
}

mod checkpoint;
mod feedback;
use checkpoint::{checkpoint_key, restore, save_changes};
use noir_audio::{LocalPlayer, PlaybackState as AudioState};
use noir_domain::{PlaybackState, PlaybackStatus, Request, Snapshot};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::sync::mpsc;
use std::{
    fs::{File, OpenOptions},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::sync::oneshot;

struct Job {
    request: Request,
    media_generation: Option<u64>,
    reply: oneshot::Sender<Snapshot>,
}

#[derive(Clone)]
pub(crate) struct AudioOwner {
    sender: mpsc::SyncSender<Job>,
    events: tokio::sync::watch::Sender<(u64, u8)>,
    pub(crate) meter: tokio::sync::watch::Receiver<noir_ipc::MeterSource>,
    pub(crate) spectrum: tokio::sync::watch::Receiver<noir_ipc::SpectrumSource>,
    pub(crate) now_playing: tokio::sync::watch::Receiver<Option<crate::smtc::NowPlaying>>,
}

pub(crate) fn is_audio(request: &Request) -> bool {
    matches!(
        request,
        Request::OpenLocal { .. }
            | Request::PlayTrack { .. }
            | Request::PlayTunedWave { .. }
            | Request::PlayWaveWithFeedback
            | Request::PlayWave
            | Request::PlayQueue { .. }
            | Request::Next
            | Request::Previous
            | Request::Pause
            | Request::Resume
            | Request::SeekTrack { .. }
            | Request::Seek { .. }
            | Request::SetRepeat { .. }
            | Request::EnableListening { .. }
            | Request::ClearListening
            | Request::EditQueue { .. }
            | Request::SetSleep { .. }
            | Request::ShuffleUpcoming
            | Request::SetVolume { .. }
            | Request::SetEqualizer { .. }
            | Request::OutputDevices
            | Request::SetOutput { .. }
            | Request::PlaybackSnapshot
    )
}

impl AudioOwner {
    pub(crate) fn subscribe(&self) -> tokio::sync::watch::Receiver<(u64, u8)> {
        self.events.subscribe()
    }
    pub(crate) fn start(
        demo: bool,
        settings: Option<crate::storage::Settings>,
    ) -> std::io::Result<Self> {
        let (sender, receiver) = mpsc::sync_channel::<Job>(4);
        let (events, _) = tokio::sync::watch::channel((0u64, 0u8));
        let changes = events.clone();
        let (output_meter, meter) = tokio::sync::watch::channel(noir_ipc::MeterSource::new());
        let (output_spectrum, spectrum) =
            tokio::sync::watch::channel(noir_ipc::SpectrumSource::new());
        let (media, now_playing) = tokio::sync::watch::channel(None);
        std::thread::Builder::new()
            .name("noir-audio-owner".into())
            .spawn(move || {
                let mut player: Option<LocalPlayer> = None;
                let mut playback = PlaybackState {
                    playback_events_supported: true,
                    sleep_supported: true,
                    queue_controls: true,
                    wave_supported: !demo,
                    wave_session_supported: !demo,
                    wave_meter_supported: true,
                    volume_percent: 70,
                    ..Default::default()
                };
                if let Some(db)=&settings {restore(db,&mut playback);}
                let mut checkpoint=checkpoint_key(&playback);
                let mut metadata = Vec::new();
                let mut recent_tracks = std::collections::VecDeque::<String>::new();
                let mut session = None;
                let mut feedback=feedback::Reporter::default();
                let mut remote_halted = false;
                let mut remote_current = false;
                let mut last_tick = None;
                let mut sleep=SleepTimer::default();
                let mut listening=crate::listening::Recorder::new(settings.as_ref());
                loop {
                    sync_playback(&player, &mut playback);
                    if let Some(track) = &playback.track
                        && track.id.provider == "yandex"
                        && !track.id.value.is_empty()
                        && recent_tracks.back().map(String::as_str) != Some(track.id.value.as_str())
                    {
                        if let Some(index) = recent_tracks.iter().position(|id| id == &track.id.value) {
                            recent_tracks.remove(index);
                        }
                        recent_tracks.push_back(track.id.value.clone());
                        while recent_tracks.len() > 30 {
                            recent_tracks.pop_front();
                        }
                    }
                    sleep.tick(&mut playback, std::time::Instant::now(), || { if let Some(p)=&player {p.set_paused(true);} });
                    save_changes(settings.as_ref(),&playback,&mut checkpoint);
                    if remote_current && playback.status == PlaybackStatus::Error { remote_halted = true; }
                    let played=player.as_ref().map_or(0,LocalPlayer::played_ms);
                    listening.sample(settings.as_ref(), &playback,played,false);
                    if !remote_halted && playback.wave_feedback {
                        feedback.observe(&playback,&metadata,played);
                    }
                    if feedback.failed() && playback.wave_feedback && !remote_halted {
                        playback.wave_feedback=false;
                        playback.error=Some("Яндекс не подтвердил событие. Учёт прослушиваний отключён до нового запуска волны.".into());
                    }
                    if remote_current && !remote_halted && !sleep.hold && playback.wave_active
                        && matches!(playback.status, PlaybackStatus::Playing | PlaybackStatus::Ended)
                        && let Err(message) = extend_wave(&mut playback, |last| wave_batch(last, &mut metadata, session.as_mut()))
                    {
                        remote_halted = true;
                        playback.error = Some(message.into());
                    }
                    if remote_current && !remote_halted && !sleep.hold && playback.status == PlaybackStatus::Ended
                        && let Some(index) = crate::queue::after_end(&playback)
                    {
                        let id = playback.queue[index].clone();
                        playback.queue_index = Some(index);
                        if let Err(message) = replace_remote(&mut player, &mut playback, &id) {
                            remote_halted = true;
                            playback.error = Some(message.into());
                        }
                    }
                    if !demo {
                        crate::smtc::publish(&media, &playback, player.is_some());
                    }
                    let current_meter=player.as_ref().filter(|_| playback.status==PlaybackStatus::Playing).map(LocalPlayer::meter).unwrap_or_default();
                    if !output_meter.borrow().ptr_eq(&current_meter) {
                        output_meter.send_replace(current_meter);
                    }
                    let current_spectrum=player.as_ref().filter(|_| playback.status==PlaybackStatus::Playing).map(LocalPlayer::spectrum).unwrap_or_default();
                    if !output_spectrum.borrow().ptr_eq(&current_spectrum) {output_spectrum.send_replace(current_spectrum);}
                    if changes.receiver_count() > 0 {
                        let tick = (playback.generation,playback.status.clone(),playback.position_ms / 1000,playback.sleep_seconds,remote_halted);
                        let refresh=last_tick.as_ref()!=Some(&tick);
                        let level=if playback.wave_active && playback.status==PlaybackStatus::Playing {
                            player.as_ref().map_or(0, LocalPlayer::level)
                        } else {0};
                        changes.send_if_modified(|(revision,old)| {
                            if refresh { *revision=revision.wrapping_add(1); }
                            std::mem::replace(old,level)!=level || refresh
                        });
                        last_tick=Some(tick);
                    }
                    let job = if playback.status == PlaybackStatus::Playing || sleep.deadline.is_some() {
                        let wait=if playback.status == PlaybackStatus::Playing {Duration::from_millis(200)}else{sleep.deadline.unwrap().saturating_duration_since(std::time::Instant::now())};
                        let wait=if changes.receiver_count()>0 {wait.min(Duration::from_secs(1))} else {wait};
                        match receiver.recv_timeout(wait) {
                            Ok(job) => job,
                            Err(mpsc::RecvTimeoutError::Timeout) => continue,
                            Err(mpsc::RecvTimeoutError::Disconnected) => break,
                        }
                    } else {
                        match receiver.recv() { Ok(job) => job, Err(_) => break }
                    };
                    sync_playback(&player, &mut playback);
                    if remote_current && playback.status == PlaybackStatus::Error { remote_halted = true; }
                    if job.reply.is_closed() || job.media_generation.is_some_and(|generation| generation != playback.generation) { continue; }
                    let notify = !matches!(job.request, Request::PlaybackSnapshot | Request::OutputDevices);
                    let result = job.request.validate().map_err(|error| error.0).and_then(|()| {
                        if matches!(job.request, Request::PlayWave | Request::PlayWaveWithFeedback | Request::PlayTunedWave { .. } | Request::PlayTrack { .. } | Request::PlayQueue { .. }) {
                            // Explicit user action starts a fresh attempt; EOF never retries by itself.
                            remote_halted = false;
                            playback.wave_supported = !demo;
                        }
                        let played=player.as_ref().map_or(0,LocalPlayer::played_ms);
                        if matches!(job.request,Request::EnableListening{..}|Request::ClearListening){
                            return listening.change(settings.as_ref(),job.request,played);
                        }
                        if matches!(job.request,Request::Next|Request::Previous|Request::PlayQueue{..}|Request::PlayTrack{..}|Request::PlayWave|Request::PlayWaveWithFeedback|Request::PlayTunedWave{..}|Request::OpenLocal{..}|Request::Pause){
                            listening.sample(settings.as_ref(), &playback,played,true);
                        }
                        if let Request::SetSleep {minutes,after_track}=job.request {
                            return sleep.set(&playback,minutes,after_track,std::time::Instant::now());
                        }
                        if !remote_halted && matches!(job.request, Request::Next)
                            && let Err(message) = extend_wave(&mut playback, |last| wave_batch(last, &mut metadata, session.as_mut())) {
                                remote_halted = true;
                                playback.error = Some(message.into());
                                return Err(message);
                            }
                        if player.is_none() && let Some(index)=playback.queue_index && playback.status==PlaybackStatus::Paused {
                            let seek=match &job.request {
                                Request::SeekTrack{generation,position_ms} if *generation==playback.generation=>Some(*position_ms),
                                Request::Seek{position_ms}=>Some(*position_ms),
                                _=>None,
                            };
                            if let Some(position)=seek {
                                playback.position_ms=position.min(playback.duration_ms.unwrap_or_default().saturating_sub(1));
                                return Ok(());
                            }
                            if matches!(job.request,Request::Resume) && !remote_halted {
                                let id=playback.queue[index].clone();
                                remote_current=true;
                                return play_track(&mut player,&mut playback,&id).inspect_err(|message|{
                                    remote_halted=true;
                                    playback.status=PlaybackStatus::Error;
                                    playback.error=Some((*message).into());
                                });
                            }
                        }
                        let selection = match &job.request {
                            Request::PlayWave | Request::PlayTunedWave { .. } | Request::PlayWaveWithFeedback if !remote_halted && playback.wave_supported => {
                                let recent = wave_seed_history(settings.as_ref(), &recent_tracks);
                                session = match &job.request {
                                    Request::PlayTunedWave { choices } => Some(noir_yandex::WaveSession::with_recent(*choices, recent)),
                                    _ => Some(noir_yandex::WaveSession::with_recent([0; 3], recent)),
                                };
                                let ids = wave_batch(None, &mut metadata, session.as_mut()).inspect_err(|message| {
                                    remote_halted = true;
                                    playback.error = Some((*message).into());
                                })?;
                                Some((ids, 0))
                            }
                            Request::PlayWave | Request::PlayTunedWave { .. } | Request::PlayWaveWithFeedback => return Err("Моя волна недоступна в этом сеансе."),
                            Request::PlayTrack { id } => Some((vec![id.clone()], 0)),
                            Request::PlayQueue { ids, index } => Some((ids.clone(), *index)),
                            Request::Next | Request::Previous => {
                                let index = crate::queue::adjacent(&playback, matches!(job.request, Request::Next))
                                    .ok_or("В этой стороне очереди больше нет треков.")?;
                                Some((playback.queue.clone(), index))
                            }
                            _ => None,
                        };
                        if let Some((ids, index)) = selection {
                            if remote_halted { return Err("Сеанс воспроизведения Яндекс Музыки остановлен после ошибки. Перезапустите Core."); }
                            if playback.wave_feedback { feedback.end(played,playback.status==PlaybackStatus::Ended); }
                            if !matches!(job.request, Request::Next | Request::Previous) {
                                playback.queue_added.clear();
                                playback.wave_feedback=matches!(job.request,Request::PlayWaveWithFeedback);
                                playback.wave_active = matches!(job.request, Request::PlayWave|Request::PlayWaveWithFeedback|Request::PlayTunedWave{..});
                                if playback.wave_feedback { feedback.new_session(session.as_ref().and_then(noir_yandex::WaveSession::session_id)); }
                                if playback.wave_active { playback.repeat = Default::default(); }
                            }
                            playback.queue = ids;
                            playback.queue_index = Some(index);
                            let id = playback.queue[index].clone();
                            let result = replace_remote(&mut player, &mut playback, &id);
                            remote_current = true;
                            if let Err(message) = result { remote_halted = true; playback.error = Some(message.into()); }
                            result
                        } else {
                            let local = matches!(job.request, Request::OpenLocal { .. });
                            let result = apply(&mut player, &mut playback, job.request);
                            if local && result.is_ok() {
                                if playback.wave_feedback {feedback.end(played,false);}
                                playback.wave_feedback=false;
                                remote_current = false;
                                playback.wave_active = false;
                                playback.queue_added.clear();
                                playback.queue.clear();
                                playback.queue_index = None;
                            }
                            result
                        }
                    });
                    sync_playback(&player, &mut playback);
                    sleep.tick(&mut playback,std::time::Instant::now(), || { if let Some(p)=&player {p.set_paused(true);} });
                    save_changes(settings.as_ref(),&playback,&mut checkpoint);
                    if remote_halted { playback.wave_supported = false; playback.wave_active = false; playback.wave_feedback=false; }
                    if !playback.wave_active { metadata.clear(); session = None; }
                    playback.wave_next = upcoming(&playback, &metadata);
                    let message = result.err();
                    let snapshot = Snapshot {
                        playback: Some(playback.clone()),
                        failed: Some(message.is_some()),
                        status: message.unwrap_or("").into(),
                        ..Default::default()
                    };
                    let _ = job.reply.send(snapshot);
                    if notify { changes.send_modify(|(revision,_)| *revision=revision.wrapping_add(1)); }
                }
            })?;
        Ok(Self {
            sender,
            events,
            meter,
            spectrum,
            now_playing,
        })
    }

    pub(crate) async fn request(&self, request: Request) -> Snapshot {
        self.submit(request, None).await
    }

    pub(crate) async fn submit(&self, request: Request, media_generation: Option<u64>) -> Snapshot {
        let timeout = if matches!(
            request,
            Request::PlayTrack { .. }
                | Request::PlayTunedWave { .. }
                | Request::PlayWaveWithFeedback
                | Request::PlayWave
                | Request::Resume
                | Request::PlayQueue { .. }
                | Request::Next
                | Request::Previous
        ) {
            40
        } else {
            8
        };
        let (reply, result) = oneshot::channel();
        if self
            .sender
            .try_send(Job {
                request,
                media_generation,
                reply,
            })
            .is_err()
        {
            return failure("Аудиопоток занят или остановлен. Команда не принята.");
        }
        match tokio::time::timeout(Duration::from_secs(timeout), result).await {
            Ok(Ok(snapshot)) => snapshot,
            _ => failure("Нет подтверждения аудиокоманды. Обновите состояние перед повтором."),
        }
    }
}

#[derive(Default)]
struct SleepTimer {
    deadline: Option<std::time::Instant>,
    generation: Option<u64>,
    hold: bool,
}
impl SleepTimer {
    fn set(
        &mut self,
        state: &PlaybackState,
        minutes: Option<u16>,
        after_track: bool,
        now: std::time::Instant,
    ) -> Result<(), &'static str> {
        if after_track
            && !matches!(
                state.status,
                PlaybackStatus::Playing | PlaybackStatus::Paused
            )
        {
            return Err("Сначала включите трек.");
        }
        self.generation = after_track.then_some(state.generation);
        self.deadline = minutes.map(|m| now + Duration::from_secs(u64::from(m) * 60));
        Ok(())
    }
    fn tick(&mut self, state: &mut PlaybackState, now: std::time::Instant, pause: impl FnOnce()) {
        if state.status != PlaybackStatus::Ended {
            self.hold = false;
        }
        if self.generation != Some(state.generation) || state.status == PlaybackStatus::Error {
            self.generation = None;
        }
        if self.deadline.is_some_and(|end| now >= end)
            || (self.generation.is_some() && state.status == PlaybackStatus::Ended)
        {
            self.deadline = None;
            self.generation = None;
            self.hold = state.status == PlaybackStatus::Ended;
            if state.status == PlaybackStatus::Playing {
                pause();
                state.status = PlaybackStatus::Paused;
            }
        }
        state.sleep_after_track = self.generation.is_some();
        state.sleep_seconds = self
            .deadline
            .map(|end| end.saturating_duration_since(now).as_secs_f64().ceil() as u64);
    }
}
#[test]
fn sleep_expires_without_ui_and_holds_eof_before_repeat() {
    let now = std::time::Instant::now();
    let mut timer = SleepTimer::default();
    let mut state = PlaybackState {
        status: PlaybackStatus::Paused,
        repeat: noir_domain::RepeatMode::One,
        ..Default::default()
    };
    timer.set(&state, Some(5), false, now).unwrap();
    timer.tick(&mut state, now + Duration::from_secs(40), || panic!());
    assert_eq!(state.sleep_seconds, Some(260));
    state.status = PlaybackStatus::Playing;
    let mut paused = false;
    timer.tick(&mut state, now + Duration::from_secs(300), || paused = true);
    assert!(paused && state.sleep_seconds.is_none());
    timer.set(&state, None, true, now).unwrap();
    state.generation += 1;
    timer.tick(&mut state, now, || panic!());
    assert!(!state.sleep_after_track);
    timer.set(&state, None, true, now).unwrap();
    state.status = PlaybackStatus::Ended;
    for _ in 0..2 {
        timer.tick(&mut state, now, || panic!());
        assert!(timer.hold && !state.sleep_after_track);
    }
    state.status = PlaybackStatus::Playing;
    timer.tick(&mut state, now, || panic!());
    assert!(!timer.hold);
    assert!(
        Request::SetSleep {
            minutes: Some(0),
            after_track: false
        }
        .validate()
        .is_err()
    );
    assert!(
        Request::SetSleep {
            minutes: Some(5),
            after_track: true
        }
        .validate()
        .is_err()
    );
}
fn sync_playback(player: &Option<LocalPlayer>, playback: &mut PlaybackState) {
    if let Some(player) = player {
        playback.status = match player.state() {
            AudioState::Playing => PlaybackStatus::Playing,
            AudioState::Paused => PlaybackStatus::Paused,
            AudioState::Ended => PlaybackStatus::Ended,
            AudioState::Failed => PlaybackStatus::Error,
        };
        playback.position_ms = player.position_ms();
        let signal = player.signal();
        playback.signal = Some(noir_domain::Signal {
            codec: signal.codec.clone(),
            bits: signal.bits,
            source_rate: signal.source_rate,
            source_channels: signal.source_channels,
            output_rate: signal.output_rate,
            output_channels: signal.output_channels,
            output_format: signal.output_format.clone(),
            device_name: signal.device_name.clone(),
        });
        if playback.status == PlaybackStatus::Error {
            playback.error = Some(
                player
                    .error_message()
                    .unwrap_or("Аудиопоток остановлен после ошибки.")
                    .into(),
            );
        }
    }
}

fn replace_remote(
    player: &mut Option<LocalPlayer>,
    playback: &mut PlaybackState,
    id: &noir_domain::MediaId,
) -> Result<(), &'static str> {
    // Retire A before resolving B: a failed B must never leave A resumable.
    *player = None;
    playback.queue_revision = fastrand::u64(1..);
    playback.generation = playback.generation.wrapping_add(1).max(1);
    playback.status = PlaybackStatus::Error;
    playback.title = None;
    playback.track = None;
    playback.position_ms = 0;
    playback.duration_ms = None;
    playback.signal = None;
    play_track(player, playback, id)?;
    sync_playback(player, playback);
    Ok(())
}

fn upcoming(
    state: &PlaybackState,
    metadata: &[(noir_domain::Track, Option<String>)],
) -> Vec<noir_domain::Track> {
    if !state.wave_active {
        return vec![];
    }
    let Some(index) = state.queue_index else {
        return vec![];
    };
    state
        .queue
        .iter()
        .skip(index + 1)
        .take(200)
        .filter_map(|id| {
            metadata
                .iter()
                .find(|(track, _)| track.id == *id)
                .map(|(track, _)| track.clone())
        })
        .collect()
}

fn wave_batch(
    previous: Option<i64>,
    metadata: &mut Vec<(noir_domain::Track, Option<String>)>,
    session: Option<&mut noir_yandex::WaveSession>,
) -> Result<Vec<noir_domain::MediaId>, &'static str> {
    let token = saved_token()?;
    let response =
        noir_yandex::YandexProvider::my_wave(&token, previous, session).map_err(|error| error.0)?;
    let ids = response.tracks.iter().map(|t| t.id.clone()).collect();
    if previous.is_none() {
        metadata.clear();
    }
    metadata.extend(
        response
            .tracks
            .into_iter()
            .map(|track| (track, response.batch_id.clone())),
    );
    metadata.drain(..metadata.len().saturating_sub(200));
    Ok(ids)
}

fn wave_seed_history(
    settings: Option<&crate::storage::Settings>,
    memory: &std::collections::VecDeque<String>,
) -> Vec<String> {
    let mut ids = settings.map_or_else(Vec::new, |db| db.recent_played_ids(30));
    for id in memory {
        if let Some(index) = ids.iter().position(|known| known == id) {
            ids.remove(index);
        }
        ids.push(id.clone());
    }
    let excess = ids.len().saturating_sub(30);
    ids.drain(..excess);
    ids
}

fn extend_wave(
    state: &mut PlaybackState,
    mut fetch: impl FnMut(Option<i64>) -> Result<Vec<noir_domain::MediaId>, &'static str>,
) -> Result<(), &'static str> {
    if !state.wave_active {
        return Ok(());
    }
    // At most two batches: even a one-track response fills both upcoming slots.
    for _ in 0..2 {
        let index = state.queue_index.ok_or("Нет текущего трека волны.")?;
        if index >= state.queue.len() {
            return Err("Нет трека волны.");
        }
        if state.queue.len() - index > 2 {
            break;
        }
        let tail = state.queue.last().ok_or("Нет трека волны.")?;
        let batch = fetch(Some(
            tail.value.parse().map_err(|_| "Некорректный трек волны.")?,
        ))?;
        if batch.is_empty()
            || batch.len() > 100
            || state.queue.ends_with(&batch)
            || batch.first() == Some(tail)
        {
            return Err("Станция не вернула продолжение.");
        }
        let remove = (state.queue.len() + batch.len()).saturating_sub(200);
        state.queue.drain(..remove);
        state.queue_added.retain_mut(|i| {
            if *i < remove {
                false
            } else {
                *i -= remove;
                true
            }
        });
        state.queue_index = Some(index - remove);
        state.queue.extend(batch);
        state.queue_revision = fastrand::u64(1..);
    }
    Ok(())
}

#[test]
fn wave_prefetch_fills_short_batches_before_boundary() {
    let id = |n: usize| noir_domain::MediaId {
        provider: "yandex".into(),
        value: n.to_string(),
    };
    let mut state = PlaybackState {
        wave_active: true,
        queue: vec![id(1)],
        queue_index: Some(0),
        ..Default::default()
    };
    let mut calls = 0;
    extend_wave(&mut state, |last| {
        calls += 1;
        Ok(vec![id(last.unwrap() as usize + 1)])
    })
    .unwrap();
    assert_eq!(calls, 2);
    assert_eq!(state.queue, vec![id(1), id(2), id(3)]);
    assert_eq!(state.queue_index, Some(0));
    extend_wave(&mut state, |_| panic!("two future tracks already buffered")).unwrap();
    state.queue_index = Some(1);
    extend_wave(&mut state, |last| {
        assert_eq!(last, Some(3));
        Ok(vec![id(4)])
    })
    .unwrap();
    assert_eq!(state.queue[state.queue_index.unwrap()], id(2));
    assert_eq!(state.queue.len() - state.queue_index.unwrap() - 1, 2);
}

#[test]
fn wave_prefetch_preserves_current_track_and_two_upcoming_slots() {
    let id = |n: usize| noir_domain::MediaId {
        provider: "yandex".into(),
        value: n.to_string(),
    };
    let mut state = PlaybackState {
        queue: (1..=200).map(id).collect(),
        queue_index: Some(199),
        ..Default::default()
    };
    extend_wave(&mut state, |_| panic!()).unwrap();
    state.wave_active = true;
    assert!(extend_wave(&mut state, |_| Ok(vec![id(200)])).is_err());
    extend_wave(&mut state, |last| {
        assert_eq!(last, Some(200));
        Ok(vec![id(201), id(202)])
    })
    .unwrap();
    assert_eq!(state.queue.len(), 200);
    assert_eq!(state.queue[state.queue_index.unwrap()], id(200));
    assert_eq!(
        state.queue[crate::queue::adjacent(&state, true).unwrap()],
        id(201)
    );
    extend_wave(&mut state, |_| panic!()).unwrap();
}

fn saved_token() -> Result<String, &'static str> {
    crate::active_token()
        .map_err(|_| "Не удалось прочитать сохранённый вход.")?
        .ok_or("Сохранённого входа нет.")
}

fn play_track(
    player: &mut Option<LocalPlayer>,
    playback: &mut PlaybackState,
    id: &noir_domain::MediaId,
) -> Result<(), &'static str> {
    let token = saved_token()?;
    let stream = noir_yandex::open_track(&token, id).map_err(|error| error.0)?;
    let opened = LocalPlayer::open_source_on(stream.source, playback.selected_output.clone())
        .map_err(|error| error.0)?;
    opened
        .set_volume(f32::from(playback.volume_percent) / 100.0)
        .map_err(|error| error.0)?;
    opened
        .set_equalizer(
            playback.equalizer.enabled,
            playback.equalizer.gains_db,
            playback.equalizer.preamp_db,
        )
        .map_err(|e| e.0)?;
    if playback.position_ms > 0 {
        opened.seek_ms(playback.position_ms).map_err(|e| e.0)?;
    }
    playback.title = Some(format!("{} — {}", stream.track.artists, stream.track.title));
    playback.track = Some(stream.track.clone());
    playback.duration_ms = opened
        .duration_ms()
        .or(Some(stream.track.duration_ms).filter(|duration| *duration > 0));
    playback.error = None;
    *player = Some(opened);
    player.as_ref().unwrap().set_paused(false);
    Ok(())
}

fn failure(message: &str) -> Snapshot {
    Snapshot {
        failed: Some(true),
        status: message.into(),
        ..Default::default()
    }
}

fn apply(
    player: &mut Option<LocalPlayer>,
    playback: &mut PlaybackState,
    request: Request,
) -> Result<(), &'static str> {
    request.validate().map_err(|error| error.0)?;
    match request {
        Request::SetEqualizer { settings } => {
            if let Some(player) = player {
                player
                    .set_equalizer(settings.enabled, settings.gains_db, settings.preamp_db)
                    .map_err(|e| e.0)?;
            }
            playback.equalizer = settings;
        }
        Request::OpenLocal { path } => {
            let file = open_local(&path)?;
            let opened =
                LocalPlayer::open_source_on(Box::new(file), playback.selected_output.clone())
                    .map_err(|error| error.0)?;
            opened
                .set_volume(f32::from(playback.volume_percent) / 100.0)
                .map_err(|error| error.0)?;
            playback.generation = playback.generation.wrapping_add(1).max(1);
            playback.title = Path::new(&path).file_name().map(|name| {
                name.to_string_lossy()
                    .chars()
                    .filter(|ch| !ch.is_control())
                    .take(256)
                    .collect()
            });
            playback.track = None;
            opened
                .set_equalizer(
                    playback.equalizer.enabled,
                    playback.equalizer.gains_db,
                    playback.equalizer.preamp_db,
                )
                .map_err(|e| e.0)?;
            playback.duration_ms = opened.duration_ms();
            playback.error = None;
            // Opening is paused. Only an explicit Resume begins output.
            *player = Some(opened);
        }
        Request::SetVolume { percent } => {
            if let Some(player) = player {
                player
                    .set_volume(f32::from(percent) / 100.0)
                    .map_err(|error| error.0)?;
            }
            playback.volume_percent = percent;
        }
        Request::Pause | Request::Resume => {
            let player = player
                .as_ref()
                .ok_or("Сначала откройте локальный аудиофайл.")?;
            if player.state() == AudioState::Failed {
                return Err("Аудиопоток остановлен после ошибки.");
            }
            if matches!(request, Request::Resume) && player.state() == AudioState::Ended {
                player.seek_ms(0).map_err(|error| error.0)?;
            }
            player.set_paused(matches!(request, Request::Pause));
        }
        Request::SeekTrack {
            generation,
            position_ms,
        } => {
            if generation != playback.generation {
                return Err("Трек уже изменился.");
            }
            player
                .as_ref()
                .ok_or("Сначала выберите трек.")?
                .seek_ms(position_ms)
                .map_err(|error| error.0)?;
        }
        Request::Seek { position_ms } => player
            .as_ref()
            .ok_or("Сначала откройте локальный аудиофайл.")?
            .seek_ms(position_ms)
            .map_err(|error| error.0)?,
        Request::OutputDevices => {
            playback.output_devices = noir_audio::output_devices()?
                .into_iter()
                .map(|device| noir_domain::OutputDevice {
                    id: device.id,
                    name: device.name,
                })
                .collect();
        }
        Request::SetOutput { id } => {
            if let Some(id) = &id {
                let devices = noir_audio::output_devices()?;
                if !devices.iter().any(|device| &device.id == id) {
                    return Err("Устройство больше недоступно. Обновите список.");
                }
            }
            playback.selected_output = id;
        }
        Request::EditQueue { revision, edit } => crate::queue::edit(playback, revision, edit)?,
        Request::ShuffleUpcoming => crate::queue::shuffle_upcoming(playback)?,
        Request::SetRepeat { mode } => {
            if playback.wave_active || playback.queue_index.is_none() {
                return Err("Повтор доступен только для обычной очереди.");
            }
            playback.repeat = mode;
        }
        Request::PlaybackSnapshot => {}
        _ => return Err("Неизвестная аудиокоманда."),
    }
    Ok(())
}

fn validate_path(path: &str) -> Result<PathBuf, &'static str> {
    const INVALID: &str = "Нужен обычный локальный файл без сетевых путей и ссылок.";
    let bytes = path.as_bytes();
    if bytes.len() < 4
        || bytes.len() > 32_768
        || !bytes[0].is_ascii_alphabetic()
        || bytes[1] != b':'
        || !matches!(bytes[2], b'\\' | b'/')
    {
        return Err(INVALID);
    }
    for part in path[3..].split(['\\', '/']) {
        let base = part.split('.').next().unwrap_or("").to_ascii_uppercase();
        if part.is_empty()
            || part.ends_with(['.', ' '])
            || part
                .chars()
                .any(|ch| ch.is_control() || matches!(ch, ':' | '*' | '?' | '"' | '<' | '>' | '|'))
            || matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            || (base.len() == 4
                && (base.starts_with("COM") || base.starts_with("LPT"))
                && matches!(base.as_bytes()[3], b'1'..=b'9'))
        {
            return Err(INVALID);
        }
    }
    Ok(PathBuf::from(path))
}

fn open_local(path: &str) -> Result<File, &'static str> {
    const INVALID: &str = "Не удалось открыть обычный локальный файл без ссылок.";
    let path = validate_path(path)?;
    let root = PathBuf::from(&path.as_os_str().to_string_lossy()[..3]);
    // canonicalize resolves a mapped network drive to UNC; reject it before traversing.
    let canonical_root = std::fs::canonicalize(&root).map_err(|_| INVALID)?;
    if !canonical_root
        .to_string_lossy()
        .eq_ignore_ascii_case(&format!(r"\\?\{}", root.display()))
    {
        return Err(INVALID);
    }
    let mut ancestors: Vec<_> = path.ancestors().skip(1).collect();
    ancestors.reverse();
    let mut guards = Vec::new();
    for directory in ancestors {
        // Deny deletion/reparse changes until the final file handle is open.
        let guard = OpenOptions::new()
            .read(true)
            .share_mode(1)
            .custom_flags(0x0020_0000 | 0x0200_0000)
            .open(directory)
            .map_err(|_| INVALID)?;
        if guard.metadata().map_err(|_| INVALID)?.file_attributes() & 0x400 != 0 {
            return Err(INVALID);
        }
        guards.push(guard);
    }
    let file = OpenOptions::new()
        .read(true)
        .share_mode(1)
        .custom_flags(0x0020_0000)
        .open(path)
        .map_err(|_| INVALID)?;
    let metadata = file.metadata().map_err(|_| INVALID)?;
    if !metadata.is_file() || metadata.file_attributes() & 0x400 != 0 {
        return Err(INVALID);
    }
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seek_from_a_previous_track_cannot_move_the_new_track() {
        let mut player = None;
        let mut playback = PlaybackState {
            generation: 2,
            position_ms: 1234,
            ..Default::default()
        };
        assert_eq!(
            apply(
                &mut player,
                &mut playback,
                Request::SeekTrack {
                    generation: 1,
                    position_ms: 90000
                }
            ),
            Err("Трек уже изменился.")
        );
        assert_eq!(playback.position_ms, 1234);
    }
    #[test]
    fn paths_reject_network_devices_ads_and_relative_names() {
        for path in [
            "",
            "song.wav",
            "C:track.wav",
            r"\track.wav",
            r"\\server\share\track.wav",
            r"\\?\C:\track.wav",
            r"C:\track.wav:secret",
            "https://example.test/a.mp3",
            "C:\\Music\\..\\song.wav",
            "C:\\Music\\NUL.wav",
            "C:\\Music\\song. ",
        ] {
            assert!(validate_path(path).is_err(), "accepted {path}");
        }
        assert!(validate_path(r"C:\Music\song.wav").is_ok());
    }

    #[tokio::test]
    async fn late_system_media_command_cannot_affect_a_new_track() {
        let owner = AudioOwner::start(true, None).unwrap();
        let initial = owner
            .request(Request::PlaybackSnapshot)
            .await
            .playback
            .unwrap();
        let stale = owner
            .submit(
                Request::SetVolume { percent: 25 },
                Some(initial.generation + 1),
            )
            .await;
        assert_eq!(stale.failed, Some(true));
        let current = owner
            .request(Request::PlaybackSnapshot)
            .await
            .playback
            .unwrap();
        assert_eq!(initial.volume_percent, current.volume_percent);
    }

    #[tokio::test]
    async fn playback_events_coalesce_without_snapshot_feedback() {
        let owner = AudioOwner::start(true, None).unwrap();
        let initial = owner.request(Request::PlaybackSnapshot).await;
        assert!(initial.playback.unwrap().playback_events_supported);
        let mut events = owner.subscribe();
        for percent in [40, 60, 80] {
            owner.request(Request::SetVolume { percent }).await;
        }
        let latest = owner
            .request(Request::PlaybackSnapshot)
            .await
            .playback
            .unwrap();
        assert_eq!(latest.volume_percent, 80);
        assert!(events.has_changed().unwrap());
        events.borrow_and_update();
        owner.request(Request::PlaybackSnapshot).await;
        assert!(!events.has_changed().unwrap());
    }

    #[tokio::test]
    async fn audio_errors_do_not_connect_provider_and_snapshot_remains_available() {
        let owner = AudioOwner::start(true, None).unwrap();
        let initial = owner.request(Request::PlaybackSnapshot).await;
        assert_eq!(initial.playback.unwrap().status, PlaybackStatus::Stopped);
        for request in [
            Request::SetVolume { percent: 101 },
            Request::OpenLocal {
                path: r"\\server\track.wav".into(),
            },
            Request::Pause,
        ] {
            let result = owner.request(request).await;
            assert_eq!(result.failed, Some(true));
            assert_eq!(result.playback.unwrap().status, PlaybackStatus::Stopped);
        }
        let changed = owner.request(Request::SetVolume { percent: 35 }).await;
        assert_eq!(changed.playback.unwrap().volume_percent, 35);
        assert_eq!(
            owner.request(Request::PlaybackSnapshot).await.failed,
            Some(false)
        );
    }

    #[test]
    fn safe_open_rejects_directory_and_accepts_regular_file() {
        let root = std::env::temp_dir().join(format!("noir-path-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        assert!(open_local(root.to_str().unwrap()).is_err());
        let file = root.join("track.wav");
        std::fs::write(&file, b"not audio").unwrap();
        assert!(open_local(file.to_str().unwrap()).is_ok());
        std::fs::remove_file(file).unwrap();
        std::fs::remove_dir(root).unwrap();
    }

    #[test]
    fn wave_seed_history_keeps_latest_unique_tracks_in_chronological_order() {
        let memory = std::collections::VecDeque::from([
            "1".to_string(),
            "2".to_string(),
            "3".to_string(),
            "4".to_string(),
        ]);
        assert_eq!(wave_seed_history(None, &memory), ["1", "2", "3", "4"]);
        let mut many = std::collections::VecDeque::new();
        for id in 0..40 {
            many.push_back(id.to_string());
        }
        let ids = wave_seed_history(None, &many);
        assert_eq!(ids.len(), 30);
        assert_eq!(ids.first().map(String::as_str), Some("10"));
        assert_eq!(ids.last().map(String::as_str), Some("39"));
    }
}

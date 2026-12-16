use crate::controls::{Kind, Mailbox};
use crate::{AppWindow, format_duration};
use noir_domain::{PlaybackStatus, Request};
use slint::{ComponentHandle, Model};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicU8, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

fn seek_ms(seconds: f32) -> Option<u64> {
    (seconds.is_finite() && (0.0..=u32::MAX as f32 / 1000.0).contains(&seconds))
        .then(|| (f64::from(seconds) * 1000.0).round() as u64)
}

fn displayed_position(position: u64, elapsed: u64, duration: u64, playing: bool) -> u64 {
    position
        .saturating_add(if playing { elapsed.min(1500) } else { 0 })
        .min(duration)
}

fn queue_window(
    mut ids: Vec<noir_domain::MediaId>,
    mut index: usize,
) -> (Vec<noir_domain::MediaId>, usize) {
    if ids.len() > 10_000 {
        let start = index.saturating_sub(5000).min(ids.len() - 10_000);
        ids = ids.drain(start..start + 10_000).collect();
        index -= start;
    }
    (ids, index)
}

type KnownTracks = std::collections::HashMap<String, (String, String)>;

fn remember_wave_metadata(known: &mut KnownTracks, track: &noir_domain::Track) {
    known.insert(
        track.id.value.clone(),
        (track.title.clone(), track.artists.clone()),
    );
}

// Fixed-size ring keyed by queue position: advancing the current track moves
// existing cards instead of recreating them.
fn wave_card_window(
    known: &KnownTracks,
    playback: &noir_domain::PlaybackState,
) -> ([crate::WaveCard; 8], f32) {
    let mut cards = std::array::from_fn::<_, 8, _>(|_| crate::WaveCard {
        position: -1000,
        track: Default::default(),
    });
    let Some(index) = playback.queue_index else {
        return (cards, -1000.0);
    };
    if index >= playback.queue.len() {
        return (cards, -1000.0);
    }
    for position in index.saturating_sub(3)..=index.saturating_add(4).min(playback.queue.len() - 1)
    {
        let id = &playback.queue[position];
        let (title, artists) = known.get(&id.value).cloned().unwrap_or_default();
        cards[position % 8] = crate::WaveCard {
            position: position as i32,
            track: crate::TrackData {
                provider: id.provider.as_str().into(),
                id: id.value.as_str().into(),
                title: title.into(),
                artists: artists.into(),
                ..Default::default()
            },
        };
    }
    (cards, index as f32)
}

fn enqueue(ui: &AppWindow, sender: &Arc<Mailbox>, request: Request) {
    let loading_track = matches!(
        &request,
        Request::PlayTrack { .. }
            | Request::PlayTunedWave { .. }
            | Request::PlayWaveWithFeedback
            | Request::PlayWave
            | Request::PlayQueue { .. }
            | Request::Next
            | Request::Previous
    );
    if sender.request(request) {
        ui.set_audio_busy(true);
        if loading_track {
            ui.set_audio_message("Загружаем трек…".into());
        }
    } else {
        ui.set_audio_message("Очередь управления занята. Дождитесь ответа.".into());
    }
}
fn collection_request(
    rows: impl Iterator<Item = crate::TrackData>,
    shuffle: bool,
) -> Result<Request, noir_domain::ProviderError> {
    let mut ids = rows
        .filter(|row| !row.unavailable)
        .take(10000)
        .map(|row| noir_domain::MediaId {
            provider: row.provider.into(),
            value: row.id.into(),
        })
        .collect::<Vec<_>>();
    if shuffle {
        fastrand::shuffle(&mut ids);
    }
    let request = Request::PlayQueue { ids, index: 0 };
    request.validate()?;
    Ok(request)
}

pub(crate) fn attach(ui: &AppWindow) {
    let sender = Arc::new(Mailbox::default());
    let weak = ui.as_weak();
    let collection = sender.clone();
    ui.on_play_collection(move |shuffle| {
        if let Some(ui) = weak.upgrade() {
            match collection_request(ui.get_tracks().iter(), shuffle) {
                Ok(request) => enqueue(&ui, &collection, request),
                Err(error) => ui.set_audio_message(error.to_string().into()),
            }
        }
    });
    let weak = ui.as_weak();
    let selected_queue = sender.clone();
    ui.on_add_selection_to_queue(move || {
        let Some(ui) = weak.upgrade() else { return };
        let ids = ui
            .get_tracks()
            .iter()
            .filter(|row| row.selected && !row.unavailable)
            .map(|row| noir_domain::MediaId {
                provider: row.provider.into(),
                value: row.id.into(),
            })
            .collect::<Vec<_>>();
        let revision = ui.get_queue_key().parse::<u64>().unwrap_or(0);
        let request = Request::EditQueue {
            revision,
            edit: noir_domain::QueueEdit::AddMany { ids },
        };
        if let Err(error) = request.validate() {
            ui.set_audio_message(error.to_string().into());
            return;
        }
        enqueue(&ui, &selected_queue, request);
        ui.set_queue_open(true);
    });
    let eq_sender = sender.clone();
    let weak = ui.as_weak();
    ui.on_apply_equalizer(move |enabled, gains, preamp| {
        if let Some(ui) = weak.upgrade() {
            let settings = noir_domain::EqualizerSettings {
                enabled,
                gains_db: std::array::from_fn(|i| gains.row_data(i).unwrap_or(0) as i8),
                preamp_db: preamp as i8,
            };
            if settings.validate().is_ok() && eq_sender.request(Request::SetEqualizer { settings })
            {
                ui.set_eq_busy(true);
            } else {
                ui.set_eq_message("Очередь управления занята.".into());
            }
        }
    });
    let receiver = sender.clone();
    let generation = Arc::new(AtomicU64::new(0));
    let progress = Arc::new(Mutex::new((0u64, 0u64, Instant::now())));
    let level = Arc::new(AtomicU8::new(0));

    ui.set_wave_cards(slint::ModelRc::new(slint::VecModel::from(
        (0..8)
            .map(|_| crate::WaveCard {
                position: -1000,
                track: Default::default(),
            })
            .collect::<Vec<_>>(),
    )));
    let known_tracks = Arc::new(Mutex::new(std::collections::HashMap::<
        String,
        (String, String),
    >::new()));
    let clock = progress.clone();
    let weak = ui.as_weak();
    ui.on_progress_tick(move || {
        if let Some(ui) = weak.upgrade() {
            if ui.window().is_minimized() {
                ui.set_audio_animate(false);
                return;
            }
            ui.set_elapsed_time(
                format_duration((ui.get_audio_position() as f64 * 1000.0) as u64).into(),
            );
            let (position, duration, at) = *clock.lock().unwrap();
            ui.set_audio_position(
                displayed_position(
                    position,
                    at.elapsed().as_millis() as u64,
                    duration,
                    ui.get_audio_playing(),
                ) as f32
                    / 1000.0,
            );
        }
    });
    let weak = ui.as_weak();
    let shuffle = sender.clone();
    ui.on_shuffle_upcoming(move || {
        if let Some(ui) = weak.upgrade() {
            enqueue(&ui, &shuffle, Request::ShuffleUpcoming);
        }
    });
    let weak = ui.as_weak();
    let repeat = sender.clone();
    ui.on_change_repeat(move || {
        if let Some(ui) = weak.upgrade() {
            use noir_domain::RepeatMode::*;
            let mode = match ui.get_repeat_mode() {
                0 => All,
                1 => One,
                _ => Off,
            };
            enqueue(&ui, &repeat, Request::SetRepeat { mode });
        }
    });
    let weak = ui.as_weak();
    let queue = sender.clone();
    ui.on_edit_queue(move |index, delta| {
        let Some(ui) = weak.upgrade() else { return };
        let Ok(revision) = ui.get_queue_key().parse::<u64>() else {
            return;
        };
        use noir_domain::QueueEdit;
        let edit = match index {
            -2 => QueueEdit::Clear,
            -1 => QueueEdit::Add {
                id: noir_domain::MediaId {
                    provider: ui.get_target_provider().into(),
                    value: ui.get_target_id().into(),
                },
                next: delta == 1,
            },
            0.. if delta == 0 => QueueEdit::Remove {
                index: index as usize,
            },
            0.. => QueueEdit::Move {
                index: index as usize,
                to: index.saturating_add(delta) as usize,
            },
            _ => return,
        };
        enqueue(&ui, &queue, Request::EditQueue { revision, edit });
    });
    let weak = ui.as_weak();
    let sleep = sender.clone();
    ui.on_sleep_timer(move |minutes| {
        if let Some(ui) = weak.upgrade()
            && (-1..=1440).contains(&minutes)
        {
            enqueue(
                &ui,
                &sleep,
                Request::SetSleep {
                    minutes: (minutes > 0).then_some(minutes as u16),
                    after_track: minutes == -1,
                },
            );
        }
    });
    let weak = ui.as_weak();
    let wave = sender.clone();
    ui.on_start_tuned_wave(move |m, d, l| {
        if let Some(ui) = weak.upgrade() {
            let request = Request::PlayTunedWave {
                choices: [m as u8, d as u8, l as u8],
            };
            if request.validate().is_ok() && wave.request(request) {
                ui.set_audio_busy(true);
                ui.set_audio_message("Загружаем подборку…".into());
            } else {
                ui.set_wave_notice(
                    "Не удалось запустить подборку. Очередь управления занята.".into(),
                );
            }
        }
    });
    let wave = sender.clone();
    let weak = ui.as_weak();
    ui.on_start_wave(move || {
        if let Some(ui) = weak.upgrade() {
            enqueue(
                &ui,
                &wave,
                if ui.get_feedback_opt_in() {
                    Request::PlayWaveWithFeedback
                } else {
                    Request::PlayWave
                },
            );
        }
    });
    let weak = ui.as_weak();
    let next = sender.clone();
    ui.on_next_track(move || {
        if let Some(ui) = weak.upgrade() {
            enqueue(&ui, &next, Request::Next);
        }
    });
    let weak = ui.as_weak();
    let previous = sender.clone();
    ui.on_previous_track(move || {
        if let Some(ui) = weak.upgrade() {
            enqueue(&ui, &previous, Request::Previous);
        }
    });
    let weak = ui.as_weak();
    let outputs = sender.clone();
    ui.on_refresh_outputs(move || {
        if let Some(ui) = weak.upgrade() {
            enqueue(&ui, &outputs, Request::OutputDevices);
        }
    });
    let output_ids = Arc::new(Mutex::new(Vec::<String>::new()));
    let selected_ids = output_ids.clone();
    let weak = ui.as_weak();
    let outputs = sender.clone();
    ui.on_select_output(move |index| {
        if let Some(ui) = weak.upgrade() {
            let id = if index == 0 {
                None
            } else {
                let Some(id) = selected_ids
                    .lock()
                    .unwrap()
                    .get(index as usize - 1)
                    .cloned()
                else {
                    return;
                };
                Some(id)
            };
            enqueue(&ui, &outputs, Request::SetOutput { id });
        }
    });
    let weak = ui.as_weak();
    let history = sender.clone();
    ui.on_play_recent(move |value| {
        if let Some(ui) = weak.upgrade() {
            enqueue(
                &ui,
                &history,
                Request::PlayTrack {
                    id: noir_domain::MediaId {
                        provider: "yandex".into(),
                        value: value.into(),
                    },
                },
            );
        }
    });
    let weak = ui.as_weak();
    let tracks = sender.clone();
    ui.on_play_track(move |provider, id, row| {
        if let Some(ui) = weak.upgrade() {
            let source = ui.get_tracks();
            let clicked = usize::try_from(row).ok().map(|n| {
                source
                    .iter()
                    .take(n)
                    .filter(|track| !track.unavailable)
                    .count()
            });
            let ids: Vec<_> = source
                .iter()
                .filter(|track| !track.unavailable)
                .map(|track| noir_domain::MediaId {
                    provider: track.provider.into(),
                    value: track.id.into(),
                })
                .collect();
            let same = |track: &noir_domain::MediaId| {
                track.provider == provider.as_str() && track.value == id.as_str()
            };
            let Some(index) = clicked
                .or_else(|| ids.iter().position(same))
                .filter(|n| ids.get(*n).is_some_and(same))
            else {
                return;
            };
            let (ids, index) = queue_window(ids, index);
            enqueue(&ui, &tracks, Request::PlayQueue { ids, index });
        }
    });
    let weak = ui.as_weak();
    let play = sender.clone();
    ui.on_toggle_playback(move || {
        if let Some(ui) = weak.upgrade() {
            let request = if ui.get_audio_playing() {
                Request::Pause
            } else {
                Request::Resume
            };
            enqueue(&ui, &play, request);
        }
    });
    let weak = ui.as_weak();
    let seek = sender.clone();
    let seek_generation = generation.clone();
    ui.on_seek_audio(move |seconds, final_value| {
        if let (Some(ui), Some(position_ms)) = (weak.upgrade(), seek_ms(seconds)) {
            ui.set_seek_pending(true);
            ui.set_audio_time(
                format!(
                    "{} / {}",
                    format_duration(position_ms),
                    format_duration((ui.get_audio_duration() as f64 * 1000.0).round() as u64)
                )
                .into(),
            );
            seek.live(
                Request::SeekTrack {
                    generation: seek_generation.load(Ordering::Acquire),
                    position_ms,
                },
                Kind::Seek,
                final_value,
            );
        }
    });
    let weak = ui.as_weak();
    ui.on_volume_audio(move |percent, final_value| {
        if let Some(ui) = weak.upgrade() {
            ui.set_volume_pending(true);
            ui.set_audio_volume(percent.clamp(0, 100));
            sender.live(
                Request::SetVolume {
                    percent: percent.clamp(0, 100) as u8,
                },
                Kind::Volume,
                final_value,
            );
        }
    });
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let mut last = None;
        let mut command_error = String::new();
        let mut disconnected = false;
        let mut poll_at = Instant::now();
        let mut watcher: Option<std::thread::JoinHandle<()>> = None;
        let mut retry_watch = poll_at;
        loop {
            let work = receiver.take(poll_at);
            let request = work.request;
            let equalizer_command = matches!(request, Request::SetEqualizer { .. });
            let live_ack = work.ack;
            let explicit = !matches!(request, Request::PlaybackSnapshot);
            let hard = explicit && live_ack.is_none();
            let result = noir_ipc::request(&request);
            poll_at = Instant::now() + Duration::from_secs(1);
            if let Some((kind, serial)) = live_ack {
                receiver.ack(kind, serial);
            }
            if result.is_err() {
                receiver.cancel_live();
            }
            let (playback, available) = match result {
                Ok(snapshot) => {
                    if disconnected {
                        command_error.clear();
                        disconnected = false;
                    }
                    if explicit {
                        command_error = if snapshot.failed == Some(true) {
                            snapshot.status
                        } else {
                            String::new()
                        };
                    }
                    let available = snapshot.playback.is_some();
                    (snapshot.playback, available)
                }
                Err(_) => {
                    disconnected = true;
                    command_error = "Связь с плеером прервана. Результат команды неизвестен; после подключения проверьте состояние.".into();
                    (None, false)
                }
            };
            if playback
                .as_ref()
                .is_some_and(|s| s.playback_events_supported)
                && Instant::now() >= retry_watch
                && watcher.as_ref().is_none_or(|handle| handle.is_finished())
            {
                retry_watch = Instant::now() + Duration::from_secs(8);
                let mailbox = Arc::downgrade(&receiver);
                let level = level.clone();
                watcher = std::thread::Builder::new()
                    .name("noir-playback-events".into())
                    .spawn(move || {
                        let _ = noir_ipc::watch_playback(|refresh, value| {
                            level.store(value, Ordering::Relaxed);
                            let Some(receiver) = mailbox.upgrade() else {
                                return false;
                            };
                            if refresh {
                                receiver.playback_event(true);
                            }
                            true
                        });
                        level.store(0, Ordering::Relaxed);
                        if let Some(receiver) = mailbox.upgrade() {
                            receiver.playback_event(false);
                        }
                    })
                    .ok();
            }
            let message = playback
                .as_ref()
                .and_then(|state| state.error.clone())
                .unwrap_or_else(|| command_error.clone());
            let current = (playback.clone(), available, message.clone());
            if !explicit && last.as_ref() == Some(&current) {
                continue;
            }
            last = Some(current);
            let progress = progress.clone();
            let controls = receiver.clone();
            let generation = generation.clone();
            let output_ids = output_ids.clone();
            let known_tracks = known_tracks.clone();
            let received_at = Instant::now();
            if weak
                .upgrade_in_event_loop(move |ui| {
                    if equalizer_command { ui.set_eq_busy(false); ui.set_eq_message(message.clone().into()); }
                    if hard {
                        ui.set_audio_busy(false);
                    }
                    ui.set_audio_available(available);
                    if !message.is_empty() && ui.get_audio_message() != message {
                        ui.invoke_show_error(message.clone().into());
                    }
                    ui.set_audio_message(message.into());
                    if let Some(playback) = playback {
                        crate::equalizer::sync(&ui, &playback.equalizer);
                        ui.set_audio_context(playback.generation.to_string().into());
                        if generation.swap(playback.generation,Ordering::AcqRel)!=playback.generation { controls.cancel_seek(); }
                        let (seeking,volume_pending)=controls.busy();
                        ui.set_seek_pending(seeking); ui.set_volume_pending(volume_pending);
                        let mut devices = playback.output_devices.clone();
                        if let Some(id) = &playback.selected_output && !devices.iter().any(|device| &device.id == id) {
                            devices.push(noir_domain::OutputDevice { id: id.clone(), name: "Выбранное устройство недоступно".into() });
                        }
                        *output_ids.lock().unwrap() = devices.iter().map(|device| device.id.clone()).collect();
                        let names: Vec<slint::SharedString> = std::iter::once("Системное устройство".into()).chain(devices.iter().map(|device| device.name.clone().into())).collect();
                        ui.set_output_names(std::rc::Rc::new(slint::VecModel::from(names)).into());
                        ui.set_output_index(playback.selected_output.as_ref().and_then(|id| devices.iter().position(|device| &device.id == id)).map_or(0, |index| index as i32 + 1));
                        ui.set_signal_text(playback.signal.as_ref().map(|signal| format!("Источник: {} · {} Гц · {} кан. · {}\nВывод: {} Гц · {} кан. · {} · {}\n{} · {} · {}; громкость {}%", signal.codec, signal.source_rate, signal.source_channels, signal.bits.map(|bits| format!("{} бит", bits)).unwrap_or_else(|| "разрядность не определена".into()), signal.output_rate, signal.output_channels, signal.output_format, signal.device_name, if signal.source_rate == signal.output_rate { "Без resampling" } else { "Resampling FFT" }, "Микшер Windows", if playback.equalizer.enabled { "EQ10 включён · защита пиков" } else { "EQ выключен" }, playback.volume_percent)).unwrap_or_else(|| "Параметры появятся после открытия трека".into()).into());
                        let current = playback.queue_index.and_then(|index| playback.queue.get(index));
                        ui.set_current_provider(current.map(|id| id.provider.as_str()).unwrap_or("").into());
                        ui.set_current_id(current.map(|id| id.value.as_str()).unwrap_or("").into());
                        let wrap = playback.repeat == noir_domain::RepeatMode::All && current.is_some();
                        ui.set_queue_controls(playback.queue_controls && current.is_some());
                        let key=if ui.get_queue_controls() && playback.queue_revision!=0{playback.queue_revision.to_string()}else{String::new()};
                        if ui.get_queue_key()!=key{
                            ui.set_queue_key(key.clone().into());
                            if key.is_empty(){ui.set_queue_open(false);ui.set_queue_rows(Default::default());}
                            else {
                                let names=ui.get_queue_rows().iter().chain(ui.get_tracks().iter()).filter(|row|!row.title.is_empty()).map(|row|(row.id.clone().to_string(),(row.title,row.artists))).collect::<std::collections::HashMap<_,_>>();
                                let mut names = names;
                                for track in &playback.wave_next { names.insert(track.id.value.clone(), (track.title.clone().into(), track.artists.clone().into())); }
                                let carousel = [-2i32,2,-1,1,0].into_iter().filter_map(|offset| {
                                    let index = playback.queue_index?.checked_add_signed(offset as isize)?;
                                    let id = playback.queue.get(index)?;
                                    let (mut title,mut artists) = names.get(&id.value).cloned().unwrap_or_default();
                                    if offset == 0 && let Some(track) = &playback.track { title = track.title.clone().into(); artists = track.artists.clone().into(); }
                                    Some(crate::CarouselItem { offset, track: crate::TrackData { provider: id.provider.as_str().into(), id: id.value.as_str().into(), title, artists, ..Default::default() } })
                                }).collect::<Vec<_>>();
                                ui.set_carousel_items(std::rc::Rc::new(slint::VecModel::from(carousel)).into());
                                let added=playback.queue_added.iter().copied().collect::<std::collections::HashSet<_>>();
                                let rows=playback.queue.iter().enumerate().skip(playback.queue_index.unwrap_or_default()+1).map(|(i,id)|{
                                    let (title,artists)=names.get(&id.value).cloned().unwrap_or_default();
                                    crate::TrackData{title,artists,id:id.value.as_str().into(),provider:id.provider.as_str().into(),selected:added.contains(&i),..Default::default()}
                                }).collect::<Vec<_>>();
                                ui.set_queue_first(playback.queue_index.unwrap_or_default() as i32+1);
                                ui.set_queue_rows(std::rc::Rc::new(slint::VecModel::from(rows)).into());
                            }
                        }
                        ui.set_can_shuffle(playback.queue_index.is_some_and(|i| i + 2 < playback.queue.len()));
                        ui.set_repeat_mode(match playback.repeat { noir_domain::RepeatMode::Off => 0, noir_domain::RepeatMode::All => 1, noir_domain::RepeatMode::One => 2 });
                        ui.set_queue_previous(wrap || playback.queue_index.is_some_and(|index| index > 0));
                        ui.set_sleep_supported(playback.sleep_supported);
                        ui.set_sleep_status(if playback.sleep_after_track {"До конца трека".into()}else if let Some(s)=playback.sleep_seconds{format!("Осталось {}:{:02}",s/60,s%60).into()}else{Default::default()});
                        ui.set_wave_supported(playback.wave_supported);
                        ui.set_wave_session_supported(playback.wave_session_supported);
                        ui.set_wave_active(playback.wave_active);
                        ui.set_feedback_active(playback.wave_feedback);
                        {
                            let mut known = known_tracks.lock().unwrap();
                            if known.len() > 400 {
                                known.clear();
                            }
                            if let Some(track) = &playback.track {
                                remember_wave_metadata(&mut known, track);
                            }
                            for track in &playback.wave_next {
                                remember_wave_metadata(&mut known, track);
                            }
                            let (cards, target) = wave_card_window(&known, &playback);
                            drop(known);
                            let model = ui.get_wave_cards();
                            for (slot, card) in cards.into_iter().enumerate() {
                                if model.row_data(slot).as_ref() != Some(&card) {
                                    model.set_row_data(slot, card);
                                }
                            }
                            if ui.get_wave_position() != target {
                                ui.set_wave_move((ui.get_wave_position() - target).abs() <= 1.0);
                                ui.set_wave_position(target);
                            }
                        }
                        ui.set_queue_next(wrap || playback.wave_active || playback.queue_index.is_some_and(|index| index + 1 < playback.queue.len()));
                        *progress.lock().unwrap() = (playback.position_ms, playback.duration_ms.unwrap_or(playback.position_ms), received_at);
                        ui.set_audio_animate(!ui.window().is_minimized());
                        ui.set_audio_ready(
                            playback.title.is_some() && playback.status != PlaybackStatus::Error,
                        );
                        ui.set_audio_playing(playback.status == PlaybackStatus::Playing);
                        ui.set_audio_title(playback.track.as_ref().map(|track|track.title.clone()).or(playback.title.clone()).unwrap_or_else(|| "Выберите трек".into()).into());
                        ui.set_audio_artist(playback.track.as_ref().map(|track|track.artists.clone()).unwrap_or_default().into());
                        let status = match playback.status {
                            PlaybackStatus::Stopped => "Выберите трек",
                            PlaybackStatus::Loading => "Загружаем трек…",
                            PlaybackStatus::Playing => "Воспроизведение",
                            PlaybackStatus::Paused => "Пауза",
                            PlaybackStatus::Ended => "Конец трека",
                            PlaybackStatus::Error => "Ошибка аудио",
                        };
                        ui.set_audio_status(status.into());
                        if !seeking { ui.set_audio_time(
                            format!(
                                "{} / {}",
                                format_duration(playback.position_ms),
                                playback
                                    .duration_ms
                                    .map(format_duration)
                                    .unwrap_or_else(|| "—".into())
                            )
                            .into(),
                        );
                        ui.set_audio_position(playback.position_ms as f32 / 1000.0); }
                        ui.set_elapsed_time(format_duration(playback.position_ms).into());
                        ui.set_duration_time(format_duration(playback.duration_ms.unwrap_or_default()).into());
                        ui.set_audio_duration(playback.duration_ms.unwrap_or(0) as f32 / 1000.0);
                        if !volume_pending { ui.set_audio_volume(i32::from(playback.volume_percent)); }
                    } else {
                        ui.set_audio_context("disconnected".into());
                        ui.set_seek_pending(false); ui.set_volume_pending(false);
                        ui.set_audio_ready(false);
                        ui.set_audio_playing(false);
                    }
                })
                .is_err()
            {
                return;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_queue_keeps_selected_item_at_each_boundary() {
        for selected in [0, 6000, 11999] {
            let ids = (0..12000)
                .map(|id| noir_domain::MediaId {
                    provider: "yandex".into(),
                    value: id.to_string(),
                })
                .collect();
            let (ids, index) = queue_window(ids, selected);
            assert_eq!(ids.len(), 10000);
            assert_eq!(ids[index].value, selected.to_string());
        }
    }
    #[test]
    fn progress_advances_only_while_playing_and_never_predicts_past_snapshot_horizon() {
        assert_eq!(displayed_position(10_000, 250, 20_000, true), 10_250);
        assert_eq!(displayed_position(10_000, 250, 20_000, false), 10_000);
        assert_eq!(displayed_position(19_900, 250, 20_000, true), 20_000);
        assert_eq!(displayed_position(10_000, 9000, 20_000, true), 11_500);
    }
    #[test]
    fn seek_values_are_finite_nonnegative_and_bounded() {
        assert_eq!(seek_ms(1.25), Some(1250));
        assert_eq!(seek_ms(-1.0), None);
        assert_eq!(seek_ms(f32::NAN), None);
        assert_eq!(seek_ms(f32::INFINITY), None);
        assert_eq!(seek_ms(f32::MAX), None);
    }
    #[test]
    fn wave_card_window_keeps_visible_identities_while_the_queue_advances() {
        let mut known = KnownTracks::new();
        let mut playback = noir_domain::PlaybackState {
            wave_active: true,
            queue: (0..20)
                .map(|i| noir_domain::MediaId {
                    provider: "yandex".into(),
                    value: i.to_string(),
                })
                .collect(),
            queue_index: Some(5),
            ..Default::default()
        };
        for track in &playback.queue {
            remember_wave_metadata(
                &mut known,
                &noir_domain::Track {
                    id: track.clone(),
                    title: format!("Track {}", track.value),
                    artists: "Artist".into(),
                    ..Default::default()
                },
            );
        }
        let (before, target) = wave_card_window(&known, &playback);
        assert_eq!(target, 5.0);
        for position in 2..=9 {
            let card = &before[position % 8];
            assert_eq!(card.position, position as i32);
            assert_eq!(card.track.title, format!("Track {position}"));
        }
        playback.queue_index = Some(6);
        let (after, target) = wave_card_window(&known, &playback);
        assert_eq!(target, 6.0);
        for position in 3..=9 {
            assert_eq!(before[position % 8], after[position % 8]);
        }
        assert_eq!(after[2].position, 10);
    }
    #[test]
    fn normal_playlist_uses_the_same_card_window_as_wave() {
        let playback = noir_domain::PlaybackState {
            wave_active: false,
            queue: (1..=5)
                .map(|id| noir_domain::MediaId {
                    provider: "yandex".into(),
                    value: id.to_string(),
                })
                .collect(),
            queue_index: Some(2),
            ..Default::default()
        };
        let (cards, position) = wave_card_window(&KnownTracks::new(), &playback);
        assert_eq!(position, 2.0);
        for (i, card) in cards.iter().take(5).enumerate() {
            assert_eq!(card.position, i as i32);
            assert_eq!(card.track.id, (i + 1).to_string());
        }
    }

    #[test]
    fn first_wave_track_has_no_invented_history() {
        let playback = noir_domain::PlaybackState {
            wave_active: true,
            queue: (1..=3)
                .map(|id| noir_domain::MediaId {
                    provider: "yandex".into(),
                    value: id.to_string(),
                })
                .collect(),
            queue_index: Some(0),
            ..Default::default()
        };
        let (cards, target) = wave_card_window(&KnownTracks::new(), &playback);
        assert_eq!(target, 0.0);
        assert_eq!(cards.iter().filter(|c| c.position >= 0).count(), 3);
        assert_eq!(cards[0].track.id, "1");
        assert_eq!(cards[2].track.id, "3");
    }

    #[test]
    fn wave_card_window_is_empty_when_the_station_is_inactive() {
        let playback = noir_domain::PlaybackState::default();
        let (cards, target) = wave_card_window(&KnownTracks::new(), &playback);
        assert_eq!(target, -1000.0);
        assert!(cards.iter().all(|card| card.position == -1000));
    }
}

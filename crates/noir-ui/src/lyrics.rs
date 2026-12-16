use crate::{AppWindow, LyricData};
use noir_core::lyrics::Lyrics;
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::{
    collections::VecDeque,
    sync::{Arc, Condvar, Mutex},
};

type Cache = Arc<Mutex<VecDeque<(String, Option<Lyrics>)>>>;
struct Job {
    context: String,
    id: String,
    title: String,
    artist: String,
    duration: u64,
}

fn active_line(lyrics: &Lyrics, ms: u64) -> i32 {
    if !lyrics.synced {
        return -1;
    }
    lyrics.lines.partition_point(|line| line.at_ms <= ms) as i32 - 1
}
fn line_window(lyrics: &Lyrics, index: i32) -> Vec<LyricData> {
    let mut rows = vec![
        LyricData {
            text: "".into(),
            position: -1000
        };
        20
    ];
    let center = index.max(0) as usize;
    for (i, line) in lyrics
        .lines
        .iter()
        .enumerate()
        .skip(center.saturating_sub(5))
        .take(12)
    {
        rows[i % 20] = LyricData {
            text: line.text.as_str().into(),
            position: i as i32,
        };
    }
    rows
}
fn present(ui: &AppWindow, lyrics: &Lyrics, force: bool) {
    if !lyrics.synced {
        if force {
            ui.set_lyrics_plain(
                lyrics
                    .lines
                    .iter()
                    .map(|line| line.text.as_str())
                    .collect::<Vec<_>>()
                    .join("\n")
                    .into(),
            );
        }
        return;
    }
    let index = active_line(lyrics, (ui.get_audio_position().max(0.0) * 1000.0) as u64);
    if !force && ui.get_lyric_index() == index {
        return;
    }
    ui.set_lyric_index(index);
    let rows = line_window(lyrics, index);
    let model = ui.get_lyric_lines();
    if model.row_count() != rows.len() {
        ui.set_lyric_lines(ModelRc::new(VecModel::from(rows)));
    } else {
        for (slot, row) in rows.into_iter().enumerate() {
            if model.row_data(slot).as_ref() != Some(&row) {
                model.set_row_data(slot, row);
            }
        }
    }
}

pub fn attach(ui: &AppWindow) {
    let cache: Cache = Arc::default();
    let loaded = Arc::new(Mutex::new(None::<Lyrics>));
    let pending = Arc::new((Mutex::new(None::<Job>), Condvar::new()));
    let weak = ui.as_weak();
    let data = loaded.clone();
    ui.on_sync_lyrics(move || {
        if let Some(ui) = weak.upgrade()
            && ui.get_lyrics_open()
            && matches!(ui.get_player_mode(), 1 | 3)
            && let Some(lyrics) = data.lock().unwrap().as_ref()
        {
            present(&ui, lyrics, false);
        }
    });
    let weak = ui.as_weak();
    let (cache_ui, loaded_ui, pending_ui) = (cache.clone(), loaded.clone(), pending.clone());
    ui.on_load_lyrics(move || {
        let Some(ui) = weak.upgrade() else { return };
        ui.set_lyric_lines(Default::default());
        ui.set_lyrics_plain("".into());
        ui.set_lyric_index(-1);
        *loaded_ui.lock().unwrap() = None;
        if ui.get_lyrics_key().is_empty() {
            return;
        }
        let id = format!("{}:{}", ui.get_current_provider(), ui.get_current_id());
        if let Some((_, lyrics)) = cache_ui.lock().unwrap().iter().find(|(key, _)| key == &id) {
            if let Some(lyrics) = lyrics {
                ui.set_lyrics_synced(lyrics.synced);
                ui.set_lyrics_message(
                    if lyrics.synced {
                        ""
                    } else {
                        "Текст без синхронизации · LRCLIB"
                    }
                    .into(),
                );
                present(&ui, lyrics, true);
                *loaded_ui.lock().unwrap() = Some(lyrics.clone());
            } else {
                ui.set_lyrics_message("Текст для этой записи не найден".into());
            }
            return;
        }
        ui.set_lyrics_message("Загрузка текста…".into());
        *pending_ui.0.lock().unwrap() = Some(Job {
            context: ui.get_lyrics_key().into(),
            id,
            title: ui.get_audio_title().into(),
            artist: ui.get_audio_artist().into(),
            duration: ui.get_audio_duration().round() as u64,
        });
        pending_ui.1.notify_one();
    });
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        loop {
            let job = {
                let mut slot = pending.0.lock().unwrap();
                while slot.is_none() {
                    slot = pending.1.wait(slot).unwrap();
                }
                slot.take().unwrap()
            };
            let result = noir_core::lyrics::load(&job.title, &job.artist, job.duration);
            if let Ok(lyrics) = &result {
                let mut cache = cache.lock().unwrap();
                if cache.len() >= 8 {
                    cache.pop_front();
                }
                cache.push_back((job.id, lyrics.clone()));
            }
            let loaded = loaded.clone();
            if weak
                .upgrade_in_event_loop(move |ui| {
                    if ui.get_lyrics_key() != job.context {
                        return;
                    }
                    match result {
                        Ok(Some(lyrics)) => {
                            ui.set_lyrics_synced(lyrics.synced);
                            ui.set_lyrics_message(
                                if lyrics.synced {
                                    ""
                                } else {
                                    "Текст без синхронизации · LRCLIB"
                                }
                                .into(),
                            );
                            present(&ui, &lyrics, true);
                            *loaded.lock().unwrap() = Some(lyrics);
                        }
                        Ok(None) => ui.set_lyrics_message("Текст для этой записи не найден".into()),
                        Err(message) => {
                            ui.set_lyrics_message("Не удалось получить текст".into());
                            ui.invoke_show_error(message.into());
                        }
                    }
                })
                .is_err()
            {
                break;
            }
        }
    });
}

#[test]
fn line_follows_pause_seek_and_intro_without_invented_timing() {
    let lyrics = Lyrics {
        synced: true,
        lines: noir_core::lyrics::parse_lrc("[00:02.00]First\n[00:05.50]Second"),
    };
    assert_eq!(active_line(&lyrics, 0), -1);
    assert_eq!(active_line(&lyrics, 2000), 0);
    assert_eq!(active_line(&lyrics, 5500), 1);
    assert_eq!(active_line(&lyrics, 2400), 0);
}

#[test]
fn lyric_window_preserves_line_identity_through_scroll_and_seek() {
    let lyrics = Lyrics {
        synced: true,
        lines: (0..60)
            .map(|i| noir_core::lyrics::Line {
                at_ms: i * 1000,
                text: format!("Line {i}"),
            })
            .collect(),
    };
    let before = line_window(&lyrics, 19);
    let after = line_window(&lyrics, 20);
    for i in 15..26 {
        assert_eq!(before[i % 20], after[i % 20]);
    }
    let seek = line_window(&lyrics, 2);
    assert_eq!(seek[2].text, "Line 2");
    assert!(seek.iter().all(|line| line.position < 14));
}

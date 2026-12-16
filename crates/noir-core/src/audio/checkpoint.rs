use crate::storage::Settings;
use noir_domain::{
    EqualizerSettings, MediaId, PlaybackState, PlaybackStatus, RepeatMode, Request, Track,
};

#[derive(PartialEq)]
pub(super) struct Key {
    revision: u64,
    position: u64,
    status: PlaybackStatus,
    volume: u8,
    equalizer: EqualizerSettings,
    output: Option<String>,
    repeat: RepeatMode,
}
pub(super) fn checkpoint_key(s: &PlaybackState) -> Key {
    let revision = if !s.wave_active
        && s.queue_index.is_some()
        && s.track.is_some()
        && s.status != PlaybackStatus::Error
    {
        s.queue_revision
    } else {
        0
    };
    Key {
        revision,
        position: if revision == 0 {
            0
        } else if s.status == PlaybackStatus::Playing {
            s.position_ms / 10000
        } else {
            s.position_ms
        },
        status: s.status.clone(),
        volume: s.volume_percent,
        equalizer: s.equalizer.clone(),
        output: s.selected_output.clone(),
        repeat: s.repeat.clone(),
    }
}
type SavedQueue = (
    u64,
    Vec<MediaId>,
    usize,
    Track,
    Option<u64>,
    Vec<usize>,
    u64,
);
const QUEUE: &str = "queue-v1";
const POSITION: &str = "position-v1";
const AUDIO: &str = "audio-v1";
pub(super) fn save_changes(db: Option<&Settings>, s: &PlaybackState, old: &mut Key) {
    let Some(db) = db else { return };
    let new = checkpoint_key(s);
    if *old == new {
        return;
    }
    let result = (|| -> rusqlite::Result<()> {
        if new.revision != old.revision {
            let value = if new.revision != 0 {
                serde_json::to_string(&(
                    new.revision,
                    &s.queue,
                    s.queue_index,
                    &s.track,
                    s.duration_ms,
                    &s.queue_added,
                    s.position_ms,
                ))
                .map_err(|_| rusqlite::Error::InvalidQuery)?
            } else {
                String::new()
            };
            db.set(QUEUE, &value)?;
        } else if new.revision != 0 && (new.position != old.position || new.status != old.status) {
            db.set(POSITION, &format!("[{},{}]", new.revision, s.position_ms))?;
        }
        if new.volume != old.volume
            || new.output != old.output
            || new.equalizer != old.equalizer
            || new.repeat != old.repeat
        {
            let value =
                serde_json::to_string(&(new.volume, &new.output, &new.equalizer, &new.repeat))
                    .map_err(|_| rusqlite::Error::InvalidQuery)?;
            db.set(AUDIO, &value)?;
        }
        Ok(())
    })();
    if result.is_err() {
        tracing::warn!("playback_checkpoint_failed");
    }
    *old = new;
}
pub(super) fn restore(db: &Settings, s: &mut PlaybackState) {
    if let Some((volume, output, eq, repeat)) = db.get(AUDIO).and_then(|v| {
        serde_json::from_str::<(u8, Option<String>, EqualizerSettings, RepeatMode)>(&v).ok()
    }) && volume <= 100
        && eq.validate().is_ok()
        && (Request::SetOutput { id: output.clone() })
            .validate()
            .is_ok()
    {
        s.volume_percent = volume;
        s.selected_output = output;
        s.equalizer = eq;
        s.repeat = repeat;
    }
    if !s.wave_supported {
        return;
    }
    let Some((revision, ids, index, track, duration, added, initial)) = db
        .get(QUEUE)
        .filter(|v| v.len() <= 1024 * 1024)
        .and_then(|v| serde_json::from_str::<SavedQueue>(&v).ok())
    else {
        return;
    };
    if revision == 0
        || ids.get(index) != Some(&track.id)
        || !track.available
        || added.len() > ids.len()
        || added.iter().any(|i| *i >= ids.len())
        || [&track.title, &track.artists, &track.album]
            .iter()
            .any(|t| t.len() > 4096 || t.chars().any(char::is_control))
        || (Request::PlayQueue {
            ids: ids.clone(),
            index,
        })
        .validate()
        .is_err()
    {
        return;
    }
    let pos = db
        .get(POSITION)
        .and_then(|v| serde_json::from_str::<(u64, u64)>(&v).ok())
        .filter(|p| p.0 == revision)
        .map_or(initial, |p| p.1);
    s.position_ms = duration.map_or(0, |length| if pos < length { pos } else { 0 });
    s.duration_ms = duration;
    s.title = Some(track.title.clone());
    s.track = Some(track);
    s.queue = ids;
    s.queue_index = Some(index);
    s.queue_added = added;
    s.queue_revision = revision;
    s.generation = fastrand::u64(1..);
    s.status = PlaybackStatus::Paused;
}

#[test]
fn restores_paused_without_network_and_rejects_stale_positions() {
    let db = Settings::from_connection(rusqlite::Connection::open_in_memory().unwrap()).unwrap();
    let mut before = checkpoint_key(&PlaybackState::default());
    let id = MediaId {
        provider: "yandex".into(),
        value: "8".into(),
    };
    let mut s = PlaybackState {
        queue_revision: 8,
        queue: vec![id.clone()],
        queue_index: Some(0),
        track: Some(Track {
            id,
            available: true,
            ..Default::default()
        }),
        volume_percent: 37,
        duration_ms: Some(36000),
        position_ms: 1000,
        status: PlaybackStatus::Playing,
        ..Default::default()
    };
    save_changes(Some(&db), &s, &mut before);
    s.position_ms = 18000;
    save_changes(Some(&db), &s, &mut before);
    let load = || {
        let mut p = PlaybackState {
            wave_supported: true,
            ..Default::default()
        };
        restore(&db, &mut p);
        p
    };
    let p = load();
    assert_eq!(p.status, PlaybackStatus::Paused);
    assert_eq!((p.position_ms, p.volume_percent), (18000, 37));
    db.set(POSITION, "[9,23000]").unwrap();
    assert_eq!(load().position_ms, 1000);
    s.wave_active = true;
    save_changes(Some(&db), &s, &mut before);
    assert!(load().queue.is_empty());
    db.set(QUEUE, "bad").unwrap();
    assert!(load().queue.is_empty());
}

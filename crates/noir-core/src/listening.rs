use crate::storage::Settings;
use noir_domain::{MediaId, PlaybackState, PlaybackStatus, Request, Snapshot, Track};
use rusqlite::params;

#[derive(Default)]
pub(crate) struct Recorder {
    enabled: bool,
    generation: u64,
    session: i64,
    started: i64,
    base: u64,
    written: u64,
}
fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}
impl Recorder {
    pub fn new(db: Option<&Settings>) -> Self {
        Self {
            enabled: db.is_some_and(Settings::listening_enabled),
            ..Default::default()
        }
    }
    fn reset(&mut self, played: u64) {
        self.session = fastrand::i64(1..);
        self.base = played;
        self.written = 0;
        self.started = now();
    }
    pub fn change(
        &mut self,
        db: Option<&Settings>,
        request: Request,
        played: u64,
    ) -> Result<(), &'static str> {
        let error = "Не удалось изменить локальную историю.";
        let db = db.ok_or(error)?;
        match request {
            Request::EnableListening { enabled } => {
                db.set("record-plays", if enabled { "1" } else { "0" })
                    .map_err(|_| error)?;
                self.enabled = enabled;
            }
            Request::ClearListening => {
                let tx = db.db.unchecked_transaction().map_err(|_| error)?;
                tx.execute_batch(
                    "DELETE FROM plays; DELETE FROM settings WHERE key='recent-playlists'",
                )
                .map_err(|_| error)?;
                tx.commit().map_err(|_| error)?;
            }
            _ => return Err(error),
        }
        self.reset(played);
        Ok(())
    }
    pub fn sample(
        &mut self,
        db: Option<&Settings>,
        state: &PlaybackState,
        played: u64,
        flush: bool,
    ) {
        let (Some(db), Some(track)) = (db, state.track.as_ref()) else {
            return;
        };
        if self.generation != state.generation || self.session == 0 {
            self.generation = state.generation;
            self.reset(0);
        }
        let total = played.saturating_sub(self.base);
        if !self.enabled
            || total <= self.written
            || (!flush && state.status == PlaybackStatus::Playing && total - self.written < 15000)
        {
            return;
        }
        let source = if state.wave_active {
            "Моя волна"
        } else {
            "Очередь"
        };
        let first = self.written == 0;
        self.written = total;
        let result=db.db.execute("INSERT INTO plays VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9) ON CONFLICT(session) DO UPDATE SET played=excluded.played",
            params![self.session,self.started,track.id.provider,track.id.value,track.title,track.artists,track.album,source,total as i64]);
        if result.is_err(){tracing::warn!("listening_write_failed");}
        else if first && db.db.execute("DELETE FROM plays WHERE session IN (SELECT session FROM plays ORDER BY started DESC,session DESC LIMIT -1 OFFSET 10000)",[]).is_err(){tracing::warn!("listening_prune_failed");}
    }
}
impl Settings {
    pub fn recent_playlists(&self) -> Vec<noir_domain::Playlist> {
        self.get("recent-playlists")
            .and_then(|v| serde_json::from_str::<Vec<noir_domain::Playlist>>(&v).ok())
            .unwrap_or_default()
            .into_iter()
            .filter(|p| noir_domain::validate_playlist_id(&p.id).is_ok() && p.title.len() <= 1024)
            .take(3)
            .collect()
    }
    pub fn recent_played_ids(&self, limit: usize) -> Vec<String> {
        let limit = limit.min(100);
        if limit == 0 {
            return Vec::new();
        }
        let Ok(mut statement) = self.db.prepare(
            "SELECT track FROM plays WHERE provider='yandex' ORDER BY started DESC, session DESC LIMIT ?1",
        ) else {
            return Vec::new();
        };
        let Ok(rows) = statement.query_map([(limit * 4) as i64], |row| row.get::<_, String>(0))
        else {
            return Vec::new();
        };
        let mut seen = std::collections::HashSet::new();
        let mut ids = Vec::new();
        for id in rows.flatten() {
            if (1..=64).contains(&id.len())
                && id.bytes().all(|byte| byte.is_ascii_digit())
                && !id.bytes().all(|byte| byte == b'0')
                && seen.insert(id.clone())
            {
                ids.push(id);
                if ids.len() == limit {
                    break;
                }
            }
        }
        ids.reverse();
        ids
    }
    pub fn remember_playlist(&self, id: &MediaId, title: &str) -> rusqlite::Result<()> {
        let tx = self.db.unchecked_transaction()?;
        if !self.listening_enabled() {
            return Ok(());
        }
        let mut list = self.recent_playlists();
        list.retain(|p| p.id != *id);
        list.insert(
            0,
            noir_domain::Playlist {
                id: id.clone(),
                title: title.into(),
                ..Default::default()
            },
        );
        list.truncate(3);
        self.set(
            "recent-playlists",
            &serde_json::to_string(&list).map_err(|_| rusqlite::Error::InvalidQuery)?,
        )?;
        tx.commit()
    }
    pub fn listening_enabled(&self) -> bool {
        self.get("record-plays").as_deref() != Some("0")
    }
    pub fn listening(
        &self,
        s: &mut Snapshot,
        period: u8,
        query: &str,
        offset: u32,
    ) -> rusqlite::Result<()> {
        if period == 0 {
            let needle = query.to_lowercase();
            let mut statement=self.db.prepare("SELECT provider,track,title,artist,album,source,played,CASE date(started,'unixepoch','localtime') WHEN date('now','localtime') THEN 'Сегодня' WHEN date('now','localtime','-1 day') THEN 'Вчера' ELSE strftime('%d.%m.%Y',started,'unixepoch','localtime') END || strftime('  %H:%M',started,'unixepoch','localtime') FROM plays ORDER BY started DESC,session DESC")?;
            let mut rows = statement.query([])?;
            let mut skip = offset;
            while let Some(row) = rows.next()? {
                let track = Track {
                    id: MediaId {
                        provider: row.get(0)?,
                        value: row.get(1)?,
                    },
                    title: row.get(2)?,
                    artists: row.get(3)?,
                    album: row.get(4)?,
                    available: true,
                    ..Default::default()
                };
                if !needle.is_empty()
                    && ![&track.title, &track.artists, &track.album]
                        .iter()
                        .any(|v| v.to_lowercase().contains(&needle))
                {
                    continue;
                }
                if skip > 0 {
                    skip -= 1;
                    continue;
                }
                if s.tracks.len() == 40 {
                    s.next_offset = Some(offset + 40);
                    break;
                }
                s.tracks.push(track);
                s.listening_rows.push((
                    row.get(7)?,
                    row.get(5)?,
                    row.get::<_, i64>(6)?.max(0) as u64,
                ));
            }
            return Ok(());
        }
        let days = match period {
            1 => 0,
            2 => 6,
            3 => 29,
            4 => 364,
            _ => 100000,
        };
        let condition = " WHERE date(started,'unixepoch','localtime')>=date('now','localtime',?1)";
        let since = format!("-{days} days");
        let (count, total): (i64, i64) = self.db.query_row(
            &format!("SELECT count(*),coalesce(sum(played),0) FROM plays{condition}"),
            [&since],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        s.listening_rows.push((
            "Воспроизведения".into(),
            count.to_string(),
            total.max(0) as u64,
        ));
        for (section, field, order) in [
            ("Треки", "title || ' · ' || artist", "2 DESC"),
            ("Исполнители", "artist", "2 DESC"),
            ("Альбомы", "album", "2 DESC"),
            (
                "Активность",
                "date(started,'unixepoch','localtime')",
                "1 DESC",
            ),
        ] {
            let mut st=self.db.prepare(&format!("SELECT {field},sum(played) FROM plays{condition} AND ({field})!='' GROUP BY 1 ORDER BY {order} LIMIT 7"))?;
            for result in st.query_map([&since], |r| {
                Ok((section.into(), r.get(0)?, r.get::<_, i64>(1)?.max(0) as u64))
            })? {
                s.listening_rows.push(result?);
            }
        }
        Ok(())
    }
}

#[test]
fn batches_rendered_time_and_never_resurrects_cleared_plays() {
    let db = Settings::from_connection(rusqlite::Connection::open_in_memory().unwrap()).unwrap();
    let mut r = Recorder::new(Some(&db));
    let state = PlaybackState {
        generation: 1,
        status: PlaybackStatus::Playing,
        track: Some(Track {
            title: "Луна".into(),
            artists: "А".into(),
            ..Default::default()
        }),
        ..Default::default()
    };
    let read = |period| {
        let mut s = Snapshot::default();
        db.listening(&mut s, period, "лун", 0).unwrap();
        s
    };
    r.sample(Some(&db), &state, 4000, false);
    assert!(read(0).tracks.is_empty());
    r.sample(Some(&db), &state, 17500, false);
    r.sample(Some(&db), &state, 21000, true);
    assert_eq!(read(1).listening_rows[0].2, 21000);
    assert_eq!(read(0).tracks.len(), 1);
    let list = MediaId {
        provider: "yandex".into(),
        value: "1:7".into(),
    };
    db.remember_playlist(&list, "А").unwrap();
    db.remember_playlist(&list, "Б").unwrap();
    assert_eq!(db.recent_playlists().len(), 1);
    r.change(Some(&db), Request::ClearListening, 21000).unwrap();
    assert!(db.recent_playlists().is_empty());
    r.sample(Some(&db), &state, 21000, true);
    assert!(read(0).tracks.is_empty());
    r.change(
        Some(&db),
        Request::EnableListening { enabled: false },
        22000,
    )
    .unwrap();
    r.sample(Some(&db), &state, 52000, true);
    assert_eq!(read(5).listening_rows[0].2, 0);
    assert!(!db.listening_enabled());
}

#[test]
fn recent_played_ids_are_unique_chronological_and_yandex_only() {
    let db = Settings::from_connection(rusqlite::Connection::open_in_memory().unwrap()).unwrap();
    for (session, started, provider, track) in [
        (1, 10, "yandex", "123"),
        (2, 20, "local", "456"),
        (3, 30, "yandex", "789"),
        (4, 40, "yandex", "123"),
        (5, 50, "yandex", "bad"),
    ] {
        db.db
            .execute(
                "INSERT INTO plays VALUES(?1,?2,?3,?4,'t','a','', 'Моя волна',1000)",
                params![session, started, provider, track],
            )
            .unwrap();
    }
    assert_eq!(db.recent_played_ids(10), ["789", "123"]);
    assert_eq!(db.recent_played_ids(1), ["123"]);
}

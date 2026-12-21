use serde::{Deserialize, Serialize};
use std::future::Future;
pub const MAX_PLAYLIST_ADD_TRACKS: usize = 1000;
pub const MAX_PLAYLIST_TRACKS: usize = 100_000;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PlaylistEntry {
    pub index: usize,
    pub id: MediaId,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct MediaId {
    pub provider: String,
    pub value: String,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Track {
    pub id: MediaId,
    pub title: String,
    pub artists: String,
    pub album: String,
    pub duration_ms: u64,
    pub available: bool,
    #[serde(default)]
    pub liked: bool,
    #[serde(default)]
    pub added_at: Option<String>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Playlist {
    pub id: MediaId,
    pub title: String,
    pub track_count: u32,
    #[serde(default)]
    pub owner: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub revision: Option<i64>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SearchCategory {
    #[default]
    All,
    Tracks,
    Albums,
    Artists,
    Playlists,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalPin {
    pub category: SearchCategory,
    pub id: MediaId,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EntitySavedState {
    pub category: SearchCategory,
    pub id: MediaId,
    pub saved: bool,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Album {
    pub id: MediaId,
    pub title: String,
    pub artists: String,
    pub year: Option<u16>,
    pub release_type: String,
    pub track_count: u32,
    pub description: String,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Artist {
    pub id: MediaId,
    pub name: String,
    pub description: String,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CatalogPage {
    pub tracks: Vec<Track>,
    pub albums: Vec<Album>,
    pub artists: Vec<Artist>,
    pub playlists: Vec<Playlist>,
    pub best: Option<(SearchCategory, MediaId)>,
    pub next_page: Option<u32>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Page<T> {
    pub items: Vec<T>,
    pub next_offset: Option<u32>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderError(pub &'static str);
impl std::fmt::Display for ProviderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for ProviderError {}

pub trait MusicProvider: Send {
    fn collection(
        &mut self,
        offset: u32,
    ) -> impl Future<Output = Result<Page<Track>, ProviderError>> + Send;
    fn search(
        &mut self,
        query: &str,
        page: u32,
    ) -> impl Future<Output = Result<Page<Track>, ProviderError>> + Send;
    fn playlists(&mut self) -> impl Future<Output = Result<Vec<Playlist>, ProviderError>> + Send;
    fn playlist(
        &mut self,
        id: &MediaId,
        offset: u32,
    ) -> impl Future<Output = Result<Page<Track>, ProviderError>> + Send;
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct WaveOptions {
    pub choices: [u8; 3],
    pub allowed: [u8; 3],
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum QueueEdit {
    Add { id: MediaId, next: bool },
    AddMany { ids: Vec<MediaId> },
    Remove { index: usize },
    Move { index: usize, to: usize },
    Clear,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Request {
    Home,
    Discovery {
        kind: u8,
        offset: u32,
    },
    Listening {
        period: u8,
        query: String,
        offset: u32,
    },
    EnableListening {
        enabled: bool,
    },
    ClearListening,
    EditQueue {
        revision: u64,
        edit: QueueEdit,
    },
    SetEqualizer {
        settings: EqualizerSettings,
    },
    EqualizerPresets,
    SaveEqualizerPreset {
        name: String,
        settings: EqualizerSettings,
    },
    WaveOptions,
    SetWaveOptions {
        choices: [u8; 3],
    },
    TrackRating {
        id: MediaId,
    },
    SetDisliked {
        id: MediaId,
        disliked: bool,
    },
    SetLiked {
        id: MediaId,
        liked: bool,
    },
    SetEntitySaved {
        category: SearchCategory,
        id: MediaId,
        saved: bool,
    },
    CreatePlaylist {
        title: String,
    },
    DeletePlaylist {
        id: MediaId,
    },
    RenamePlaylist {
        id: MediaId,
        title: String,
    },
    SetPlaylistDescription {
        id: MediaId,
        description: String,
    },
    AddToPlaylist {
        playlist: MediaId,
        track: MediaId,
    },
    AddTracksToPlaylist {
        playlist: MediaId,
        tracks: Vec<MediaId>,
    },
    RemovePlaylistEntries {
        playlist: MediaId,
        revision: i64,
        entries: Vec<PlaylistEntry>,
    },
    MovePlaylistEntry {
        playlist: MediaId,
        revision: i64,
        entry: PlaylistEntry,
        to: usize,
    },
    RemoveFromPlaylist {
        playlist: MediaId,
        track: MediaId,
    },
    PlayTrack {
        id: MediaId,
    },
    Artwork {
        id: MediaId,
    },
    ArtworkEntity {
        category: SearchCategory,
        id: MediaId,
    },
    ArtworkCategory,
    BeginLogin,
    CheckLogin {
        attempt: u64,
    },
    CancelLogin {
        attempt: u64,
    },
    Logout,
    PlayWave,
    PlayWaveWithFeedback,
    PlayTunedWave {
        choices: [u8; 3],
    },
    SetSleep {
        minutes: Option<u16>,
        after_track: bool,
    },
    ShuffleUpcoming,
    SetRepeat {
        mode: RepeatMode,
    },
    PlayQueue {
        ids: Vec<MediaId>,
        index: usize,
    },
    Next,
    Previous,
    Snapshot,
    Collection {
        offset: u32,
    },
    Search {
        query: String,
        page: u32,
    },
    SearchPlaylists {
        query: String,
        page: u32,
    },
    SearchCatalog {
        query: String,
        category: SearchCategory,
        page: u32,
    },
    SavedCatalog {
        category: SearchCategory,
        page: u32,
    },
    SearchHistory,
    ClearSearchHistory,
    Album {
        id: MediaId,
        offset: u32,
    },
    Artist {
        id: MediaId,
    },
    Playlists,
    Playlist {
        id: MediaId,
        offset: u32,
    },
    SetTheme {
        theme: String,
    },
    SetSidebar {
        collapsed: bool,
    },
    SetReducedMotion {
        enabled: bool,
    },
    SetLocalPin {
        pin: LocalPin,
        pinned: bool,
    },
    OpenLocal {
        path: String,
    },
    Pause,
    Resume,
    Seek {
        position_ms: u64,
    },
    SeekTrack {
        generation: u64,
        position_ms: u64,
    },
    SetVolume {
        percent: u8,
    },
    PlaybackSnapshot,
    WatchPlayback,
    WatchWaveMeter,
    WatchWaveSpectrum,
    OutputDevices,
    SetOutput {
        id: Option<String>,
    },
}

impl Request {
    /// Validate bounded wire values; Core must additionally enforce local-file path safety.
    pub fn validate(&self) -> Result<(), ProviderError> {
        match self {
            Self::Discovery { kind, offset } if *kind > 2 || *offset > 10000 => {
                Err(ProviderError("Недопустимый раздел рекомендаций."))
            }
            Self::SavedCatalog { category, page } => {
                if matches!(category, SearchCategory::Albums | SearchCategory::Artists)
                    && *page < 250
                {
                    Ok(())
                } else {
                    Err(ProviderError("Недопустимый раздел сохранённого каталога."))
                }
            }
            Self::SearchCatalog { page, .. } if *page >= 250 => {
                Err(ProviderError("Достигнут предел результатов поиска."))
            }
            Self::SearchCatalog { query, page, .. }
            | Self::SearchPlaylists { query, page }
            | Self::Search { query, page }
                if query.trim().is_empty()
                    || query.chars().count() > 256
                    || query.chars().any(char::is_control)
                    || *page == u32::MAX =>
            {
                Err(ProviderError("Введите от 1 до 256 символов для поиска."))
            }
            Self::Album { id, .. } | Self::Artist { id } => {
                Self::PlayTrack { id: id.clone() }.validate()
            }
            Self::SetEqualizer { settings } => settings.validate(),
            Self::SaveEqualizerPreset { name, settings } => {
                settings.validate()?;
                if name.trim().is_empty()
                    || name.chars().count() > 40
                    || name.chars().any(char::is_control)
                {
                    Err(ProviderError("Название пресета: от 1 до 40 символов."))
                } else {
                    Ok(())
                }
            }
            Self::SetWaveOptions { choices: [m, d, l] }
            | Self::PlayTunedWave { choices: [m, d, l] }
                if *m >= 5 || *d >= 4 || *l >= 3 =>
            {
                Err(ProviderError("Недопустимые параметры волны."))
            }
            Self::SetDisliked { id, .. } | Self::TrackRating { id } | Self::SetLiked { id, .. } => {
                Self::PlayTrack { id: id.clone() }.validate()
            }
            Self::CreatePlaylist { title } => validate_playlist_title(title),
            Self::DeletePlaylist { id } => validate_playlist_id(id),
            Self::SetPlaylistDescription { id, description } => {
                validate_playlist_id(id)?;
                if description.chars().count() > 1000
                    || description
                        .chars()
                        .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
                {
                    Err(ProviderError(
                        "Описание: до 1000 символов без управляющих знаков.",
                    ))
                } else {
                    Ok(())
                }
            }
            Self::RenamePlaylist { id, title } => {
                validate_playlist_id(id)?;
                validate_playlist_title(title)
            }
            Self::AddToPlaylist { playlist, track }
            | Self::RemoveFromPlaylist { playlist, track } => {
                validate_playlist_id(playlist)?;
                Self::PlayTrack { id: track.clone() }.validate()
            }
            Self::SetEntitySaved { category, id, .. } => {
                if !matches!(category, SearchCategory::Albums | SearchCategory::Artists) {
                    return Err(ProviderError("Недопустимый тип сохранения."));
                }
                Self::PlayTrack { id: id.clone() }.validate()
            }
            Self::SetLocalPin { pin, .. } => Self::ArtworkEntity {
                category: pin.category,
                id: pin.id.clone(),
            }
            .validate(),
            Self::Artwork { id } => Self::PlayTrack { id: id.clone() }.validate(),
            Self::ArtworkEntity { category, id } => match category {
                SearchCategory::Albums | SearchCategory::Artists => {
                    Self::PlayTrack { id: id.clone() }.validate()
                }
                SearchCategory::Playlists => validate_playlist_id(id),
                _ => Err(ProviderError("Недопустимый тип обложки.")),
            },
            Self::MovePlaylistEntry {
                playlist,
                revision,
                entry,
                to,
            } => {
                validate_playlist_id(playlist)?;
                Self::PlayTrack {
                    id: entry.id.clone(),
                }
                .validate()?;
                if *revision < 0
                    || entry.index >= MAX_PLAYLIST_TRACKS
                    || *to >= MAX_PLAYLIST_TRACKS
                    || entry.index == *to
                {
                    Err(ProviderError("Некорректное перемещение трека."))
                } else {
                    Ok(())
                }
            }
            Self::RemovePlaylistEntries {
                playlist,
                revision,
                entries,
            } => {
                validate_playlist_id(playlist)?;
                if *revision < 0 || entries.is_empty() || entries.len() > MAX_PLAYLIST_ADD_TRACKS {
                    return Err(ProviderError("Некорректное выделение плейлиста."));
                }
                let mut unique = std::collections::HashSet::new();
                for entry in entries {
                    Self::PlayTrack {
                        id: entry.id.clone(),
                    }
                    .validate()?;
                    if entry.index >= MAX_PLAYLIST_TRACKS || !unique.insert(entry.index) {
                        return Err(ProviderError("Некорректные позиции треков."));
                    }
                }
                Ok(())
            }
            Self::AddTracksToPlaylist { playlist, tracks } => {
                validate_playlist_id(playlist)?;
                if tracks.is_empty() || tracks.len() > MAX_PLAYLIST_ADD_TRACKS {
                    return Err(ProviderError("Выберите от 1 до 1000 треков."));
                }
                let mut unique = std::collections::HashSet::new();
                for id in tracks {
                    Self::PlayTrack { id: id.clone() }.validate()?;
                    if !unique.insert(id) {
                        return Err(ProviderError("В выбранных треках есть дубли."));
                    }
                }
                Ok(())
            }
            Self::Listening {
                period,
                query,
                offset,
            } if *period > 5
                || query.len() > 512
                || query.chars().any(char::is_control)
                || *offset > 10000 =>
            {
                Err(ProviderError("Недопустимый запрос истории."))
            }
            Self::SetOutput { id: Some(id) }
                if id.is_empty() || id.len() > 4096 || id.chars().any(char::is_control) =>
            {
                Err(ProviderError("Некорректное аудиоустройство."))
            }
            Self::PlayQueue { ids, index } => {
                if ids.is_empty() || ids.len() > 10_000 || *index >= ids.len() {
                    return Err(ProviderError("Некорректная очередь воспроизведения."));
                }
                for id in ids {
                    Self::PlayTrack { id: id.clone() }.validate()?;
                }
                Ok(())
            }
            Self::PlayTrack { id }
                if id.provider != "yandex"
                    || id.value.is_empty()
                    || id.value.len() > 20
                    || !id.value.bytes().all(|byte| byte.is_ascii_digit())
                    || id.value.parse::<u64>().map_or(true, |number| number == 0) =>
            {
                Err(ProviderError("Некорректный идентификатор трека."))
            }
            Self::OpenLocal { path }
                if path.is_empty() || path.len() > 32_768 || path.contains('\0') =>
            {
                Err(ProviderError("Некорректный путь к локальному аудиофайлу."))
            }
            Self::EditQueue {
                edit: QueueEdit::Add { id, .. },
                ..
            } => Self::PlayTrack { id: id.clone() }.validate(),
            Self::EditQueue {
                edit: QueueEdit::AddMany { ids },
                ..
            } => {
                if ids.is_empty() || ids.len() > 1000 {
                    return Err(ProviderError("Выберите от 1 до 1000 треков."));
                }
                ids.iter()
                    .try_for_each(|id| Self::PlayTrack { id: id.clone() }.validate())
            }
            Self::SetSleep {
                minutes: Some(m),
                after_track,
            } if *after_track || !(1..=1440).contains(m) => {
                Err(ProviderError("Таймер должен быть от 1 до 1440 минут."))
            }
            Self::SetVolume { percent } if *percent > 100 => {
                Err(ProviderError("Громкость должна быть от 0 до 100."))
            }
            _ => Ok(()),
        }
    }
}

pub fn validate_playlist_title(title: &str) -> Result<(), ProviderError> {
    if title.trim().is_empty()
        || title.len() > 400
        || title.chars().count() > 100
        || title.chars().any(char::is_control)
    {
        Err(ProviderError(
            "Название плейлиста: от 1 до 100 символов без управляющих знаков.",
        ))
    } else {
        Ok(())
    }
}
pub fn validate_playlist_id(id: &MediaId) -> Result<(), ProviderError> {
    if id.provider == "yandex"
        && id.value.len() <= 40
        && id.value.split_once(':').is_some_and(|(uid, kind)| {
            [uid, kind].iter().all(|v| {
                !v.is_empty()
                    && v.bytes().all(|b| b.is_ascii_digit())
                    && v.parse::<i64>().is_ok_and(|n| n > 0)
            })
        })
    {
        Ok(())
    } else {
        Err(ProviderError("Некорректный идентификатор плейлиста."))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum RepeatMode {
    #[default]
    Off,
    All,
    One,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlaybackStatus {
    #[default]
    Stopped,
    Loading,
    Playing,
    Paused,
    Ended,
    Error,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaybackState {
    #[serde(default)]
    pub playback_events_supported: bool,
    #[serde(default)]
    pub sleep_supported: bool,
    #[serde(default)]
    pub sleep_seconds: Option<u64>,
    #[serde(default)]
    pub sleep_after_track: bool,
    #[serde(default)]
    pub equalizer: EqualizerSettings,
    #[serde(default)]
    pub generation: u64,
    #[serde(default)]
    pub track: Option<Track>,
    #[serde(default)]
    pub output_devices: Vec<OutputDevice>,
    #[serde(default)]
    pub selected_output: Option<String>,
    #[serde(default)]
    pub signal: Option<Signal>,
    #[serde(default)]
    pub queue: Vec<MediaId>,
    #[serde(default)]
    pub wave_supported: bool,
    #[serde(default)]
    pub wave_session_supported: bool,
    #[serde(default)]
    pub wave_meter_supported: bool,
    #[serde(default)]
    pub wave_feedback: bool,
    #[serde(default)]
    pub wave_active: bool,
    #[serde(default)]
    pub wave_next: Vec<Track>,
    #[serde(default)]
    pub repeat: RepeatMode,
    #[serde(default)]
    pub queue_controls: bool,
    #[serde(default)]
    pub queue_revision: u64,
    #[serde(default)]
    pub queue_added: Vec<usize>,
    #[serde(default)]
    pub queue_index: Option<usize>,
    pub status: PlaybackStatus,
    pub title: Option<String>,
    pub position_ms: u64,
    pub duration_ms: Option<u64>,
    pub volume_percent: u8,
    pub error: Option<String>,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutputDevice {
    pub id: String,
    pub name: String,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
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
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Snapshot {
    #[serde(default)]
    pub listening_enabled: Option<bool>,
    #[serde(default)]
    pub listening_rows: Vec<(String, String, u64)>,
    #[serde(default)]
    pub wave_options_supported: bool,
    #[serde(default)]
    pub wave_options: Option<WaveOptions>,
    #[serde(default)]
    pub track_rating: Option<(bool, bool)>,
    #[serde(default)]
    pub signed_in: Option<bool>,
    #[serde(default)]
    pub login_attempt: Option<u64>,
    #[serde(default)]
    pub login_prompt: Option<(String, String)>,
    #[serde(default)]
    pub account_changed: bool,
    #[serde(default)]
    pub playlist_delete_supported: bool,
    #[serde(default)]
    pub playlist_description_supported: bool,
    #[serde(default)]
    pub playlist_description: String,
    #[serde(default)]
    pub saved_catalog_supported: bool,
    #[serde(default)]
    pub local_pins_supported: bool,
    #[serde(default)]
    pub entity_saved_supported: bool,
    #[serde(default)]
    pub entity_saved: Option<EntitySavedState>,
    #[serde(default)]
    pub local_pins: Vec<LocalPin>,
    #[serde(default)]
    pub catalog_artwork_supported: bool,
    #[serde(default)]
    pub playlist_bulk_add_supported: bool,
    #[serde(default)]
    pub playlist_bulk_remove_supported: bool,
    #[serde(default)]
    pub playlist_move_supported: bool,
    #[serde(default)]
    pub playlist_revision: Option<i64>,
    #[serde(default)]
    pub mutation_uncertain: bool,
    #[serde(default)]
    pub search_history: Vec<String>,
    #[serde(default)]
    pub catalog: Option<CatalogPage>,
    #[serde(default)]
    pub entity_title: String,
    #[serde(default)]
    pub entity_subtitle: String,
    #[serde(default)]
    pub equalizer_presets: Vec<EqualizerPreset>,
    #[serde(default)]
    pub artwork: Option<Artwork>,
    pub tracks: Vec<Track>,
    pub playlists: Vec<Playlist>,
    pub next_offset: Option<u32>,
    pub status: String,
    pub source: String,
    pub theme: String,
    pub sidebar_collapsed: bool,
    #[serde(default)]
    pub reduced_motion: bool,
    #[serde(default)]
    pub failed: Option<bool>,
    #[serde(default)]
    pub playback: Option<PlaybackState>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Artwork {
    pub path: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EqualizerSettings {
    pub enabled: bool,
    pub gains_db: [i8; 10],
    pub preamp_db: i8,
}
impl EqualizerSettings {
    pub fn validate(&self) -> Result<(), ProviderError> {
        if !(-12..=12).contains(&self.preamp_db)
            || self.gains_db.iter().any(|g| !(-12..=12).contains(g))
        {
            Err(ProviderError("Эквалайзер: диапазон от −12 до +12 дБ."))
        } else {
            Ok(())
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EqualizerPreset {
    pub name: String,
    pub settings: EqualizerSettings,
}

#[cfg(test)]
mod playback_tests {
    use super::*;
    #[test]
    fn entity_artwork_keeps_type_and_identifier_validation_at_the_wire_boundary() {
        let id = |value: &str| MediaId {
            provider: "yandex".into(),
            value: value.into(),
        };
        for category in [SearchCategory::Albums, SearchCategory::Artists] {
            assert!(
                Request::ArtworkEntity {
                    category,
                    id: id("42")
                }
                .validate()
                .is_ok()
            );
            assert!(
                Request::ArtworkEntity {
                    category,
                    id: id("42:1")
                }
                .validate()
                .is_err()
            );
            assert!(
                Request::ArtworkEntity {
                    category,
                    id: id("../42")
                }
                .validate()
                .is_err()
            );
        }
        assert!(
            Request::ArtworkEntity {
                category: SearchCategory::Playlists,
                id: id("42:1")
            }
            .validate()
            .is_ok()
        );
        for category in [SearchCategory::All, SearchCategory::Tracks] {
            assert!(
                Request::ArtworkEntity {
                    category,
                    id: id("42")
                }
                .validate()
                .is_err()
            );
        }
    }
    #[test]
    fn saved_catalog_only_accepts_bounded_album_and_artist_pages() {
        for category in [SearchCategory::Albums, SearchCategory::Artists] {
            assert!(
                Request::SavedCatalog {
                    category,
                    page: 249
                }
                .validate()
                .is_ok()
            );
            assert!(
                Request::SavedCatalog {
                    category,
                    page: 250
                }
                .validate()
                .is_err()
            );
        }
        for category in [
            SearchCategory::All,
            SearchCategory::Tracks,
            SearchCategory::Playlists,
        ] {
            assert!(
                Request::SavedCatalog { category, page: 0 }
                    .validate()
                    .is_err()
            );
        }
    }
    #[test]
    fn remove_selection_validates_positions_and_allows_distinct_duplicate_occurrences() {
        let id = MediaId {
            provider: "yandex".into(),
            value: "2".into(),
        };
        let entry = |index| PlaylistEntry {
            index,
            id: id.clone(),
        };
        let request = |revision, entries| Request::RemovePlaylistEntries {
            playlist: MediaId {
                provider: "yandex".into(),
                value: "42:1000".into(),
            },
            revision,
            entries,
        };
        assert!(request(9, vec![entry(1), entry(3)]).validate().is_ok());
        assert!(request(9, vec![entry(1), entry(1)]).validate().is_err());
        assert!(
            request(9, vec![entry(MAX_PLAYLIST_TRACKS)])
                .validate()
                .is_err()
        );
        assert!(request(-1, vec![entry(1)]).validate().is_err());
        assert!(request(9, vec![]).validate().is_err());
    }
    #[test]
    fn bulk_add_rejects_empty_oversized_duplicate_and_foreign_ids() {
        let id = |provider: &str, value: &str| MediaId {
            provider: provider.into(),
            value: value.into(),
        };
        let request = |tracks| Request::AddTracksToPlaylist {
            playlist: id("yandex", "42:1000"),
            tracks,
        };
        assert!(request(vec![id("yandex", "1")]).validate().is_ok());
        assert!(request(vec![]).validate().is_err());
        assert!(
            request(vec![id("yandex", "1"); MAX_PLAYLIST_ADD_TRACKS + 1])
                .validate()
                .is_err()
        );
        assert!(
            request(vec![id("yandex", "1"), id("yandex", "1")])
                .validate()
                .is_err()
        );
        assert!(request(vec![id("other", "1")]).validate().is_err());
    }
    #[test]
    fn old_playback_snapshot_disables_subscriptions_and_one_time_sessions() {
        let mut wire = serde_json::to_value(PlaybackState::default()).unwrap();
        for field in [
            "wave_session_supported",
            "playback_events_supported",
            "wave_meter_supported",
        ] {
            wire.as_object_mut().unwrap().remove(field);
        }
        let old: PlaybackState = serde_json::from_value(wire).unwrap();
        assert!(
            !old.wave_session_supported
                && !old.playback_events_supported
                && !old.wave_meter_supported
        );
    }

    #[test]
    fn old_core_snapshots_do_not_enable_new_playlist_commands() {
        let mut wire = serde_json::to_value(Snapshot::default()).unwrap();
        for field in [
            "entity_saved_supported",
            "entity_saved",
            "playlist_move_supported",
            "playlist_description_supported",
            "playlist_description",
            "local_pins_supported",
            "local_pins",
            "saved_catalog_supported",
            "playlist_delete_supported",
            "playlist_bulk_add_supported",
            "mutation_uncertain",
        ] {
            wire.as_object_mut().unwrap().remove(field);
        }
        let snapshot: Snapshot = serde_json::from_value(wire).unwrap();
        assert!(!snapshot.playlist_delete_supported);
        assert!(!snapshot.entity_saved_supported);
        assert!(snapshot.entity_saved.is_none());
        assert!(!snapshot.playlist_move_supported);
        assert!(!snapshot.playlist_description_supported);
        assert!(snapshot.playlist_description.is_empty());
        assert!(!snapshot.local_pins_supported);
        assert!(snapshot.local_pins.is_empty());
        assert!(!snapshot.saved_catalog_supported);
        assert!(!snapshot.playlist_bulk_add_supported);
        assert!(!snapshot.mutation_uncertain);
    }
    #[test]
    fn move_playlist_entry_validates_positions_revision_id_and_wire() {
        let command = |from, to, revision| Request::MovePlaylistEntry {
            playlist: MediaId {
                provider: "yandex".into(),
                value: "42:1000".into(),
            },
            revision,
            entry: PlaylistEntry {
                index: from,
                id: MediaId {
                    provider: "yandex".into(),
                    value: "2".into(),
                },
            },
            to,
        };
        for request in [command(0, 2, 9), command(2, 0, 9)] {
            assert!(request.validate().is_ok());
            let decoded: Request =
                serde_json::from_str(&serde_json::to_string(&request).unwrap()).unwrap();
            assert!(decoded.validate().is_ok());
        }
        for request in [
            command(0, 0, 9),
            command(MAX_PLAYLIST_TRACKS, 0, 9),
            command(0, MAX_PLAYLIST_TRACKS, 9),
            command(0, 1, -1),
        ] {
            assert!(request.validate().is_err());
        }
    }
    #[test]
    fn entity_saved_commands_are_typed_and_backward_compatible() {
        for category in [SearchCategory::Albums, SearchCategory::Artists] {
            let request = Request::SetEntitySaved {
                category,
                id: MediaId {
                    provider: "yandex".into(),
                    value: "7".into(),
                },
                saved: true,
            };
            assert!(request.validate().is_ok());
            let decoded: Request =
                serde_json::from_str(&serde_json::to_string(&request).unwrap()).unwrap();
            assert!(decoded.validate().is_ok());
        }
        for category in [
            SearchCategory::All,
            SearchCategory::Tracks,
            SearchCategory::Playlists,
        ] {
            assert!(
                Request::SetEntitySaved {
                    category,
                    id: MediaId {
                        provider: "yandex".into(),
                        value: "7".into()
                    },
                    saved: false
                }
                .validate()
                .is_err()
            );
        }
        assert!(
            Request::SetEntitySaved {
                category: SearchCategory::Albums,
                id: MediaId::default(),
                saved: true
            }
            .validate()
            .is_err()
        );
    }
    #[test]
    fn playlist_description_validates_multiline_clear_and_unicode_bounds() {
        let request = |description: String| Request::SetPlaylistDescription {
            id: MediaId {
                provider: "yandex".into(),
                value: "42:1000".into(),
            },
            description,
        };
        for value in [String::new(), "Ночь\r\n\tМузыка".into(), "я".repeat(1000)] {
            let command = request(value);
            assert!(command.validate().is_ok());
            let decoded: Request =
                serde_json::from_str(&serde_json::to_string(&command).unwrap()).unwrap();
            assert!(decoded.validate().is_ok());
        }
        for value in ["я".repeat(1001), "text\0".into(), "text\u{7f}".into()] {
            assert!(request(value).validate().is_err());
        }
        assert!(
            Request::SetPlaylistDescription {
                id: MediaId::default(),
                description: String::new()
            }
            .validate()
            .is_err()
        );
    }
    #[test]
    fn mutations_validate_ids_titles_and_bounds() {
        for request in [
            Request::CreatePlaylist {
                title: "   ".into(),
            },
            Request::CreatePlaylist {
                title: "a\nname".into(),
            },
            Request::CreatePlaylist {
                title: "a".repeat(101),
            },
            Request::RenamePlaylist {
                id: MediaId::default(),
                title: "Name".into(),
            },
            Request::SetLiked {
                id: MediaId::default(),
                liked: true,
            },
            Request::AddToPlaylist {
                playlist: MediaId::default(),
                track: MediaId::default(),
            },
        ] {
            assert!(request.validate().is_err());
        }
        assert!(
            Request::CreatePlaylist {
                title: "Вечер".into()
            }
            .validate()
            .is_ok()
        );
    }
    #[test]
    fn queue_rejects_empty_oversized_invalid_ids_and_index() {
        let id = MediaId {
            provider: "yandex".into(),
            value: "42".into(),
        };
        assert!(
            Request::PlayQueue {
                ids: vec![id.clone()],
                index: 0
            }
            .validate()
            .is_ok()
        );
        for request in [
            Request::PlayQueue {
                ids: vec![],
                index: 0,
            },
            Request::PlayQueue {
                ids: vec![id.clone()],
                index: 1,
            },
            Request::PlayQueue {
                ids: vec![id; 10_001],
                index: 0,
            },
            Request::PlayQueue {
                ids: vec![MediaId::default()],
                index: 0,
            },
        ] {
            assert!(request.validate().is_err());
        }
    }

    #[test]
    fn play_track_ids_are_provider_bound_positive_and_bounded() {
        for (provider, value) in [
            ("demo", "42"),
            ("yandex", "0"),
            ("yandex", "../42"),
            ("yandex", ""),
            ("yandex", "99999999999999999999"),
        ] {
            assert!(
                Request::PlayTrack {
                    id: MediaId {
                        provider: provider.into(),
                        value: value.into()
                    }
                }
                .validate()
                .is_err()
            );
        }
        assert!(
            Request::PlayTrack {
                id: MediaId {
                    provider: "yandex".into(),
                    value: "42".into()
                }
            }
            .validate()
            .is_ok()
        );
    }

    #[test]
    fn playback_volume_accepts_only_percent_range() {
        assert!(Request::SetVolume { percent: 0 }.validate().is_ok());
        assert!(Request::SetVolume { percent: 100 }.validate().is_ok());
        assert!(Request::SetVolume { percent: 101 }.validate().is_err());
    }

    #[test]
    fn local_path_must_be_nonempty_bounded_and_without_null() {
        assert!(
            Request::OpenLocal {
                path: "C:\\Music\\track.flac".into()
            }
            .validate()
            .is_ok()
        );
        assert!(Request::OpenLocal { path: "".into() }.validate().is_err());
        assert!(
            Request::OpenLocal {
                path: "C:\\x\0y".into()
            }
            .validate()
            .is_err()
        );
        assert!(
            Request::OpenLocal {
                path: "a".repeat(32_769)
            }
            .validate()
            .is_err()
        );
    }

    #[test]
    fn missing_playback_capability_is_not_a_ready_player() {
        assert!(Snapshot::default().playback.is_none());
        let legacy = r#"{"tracks":[],"playlists":[],"next_offset":null,"status":"ok","source":"test","theme":"ruby","sidebar_collapsed":false}"#;
        let snapshot: Snapshot = serde_json::from_str(legacy).unwrap();
        assert!(snapshot.playback.is_none());
    }

    #[test]
    fn playback_request_and_snapshot_survive_json_roundtrip() {
        let command = Request::OpenLocal {
            path: "C:\\Music\\track.flac".into(),
        };
        let wire = serde_json::to_string(&command).unwrap();
        let decoded: Request = serde_json::from_str(&wire).unwrap();
        assert!(matches!(decoded, Request::OpenLocal { path } if path == "C:\\Music\\track.flac"));
        let playback = PlaybackState {
            status: PlaybackStatus::Playing,
            title: Some("track.flac".into()),
            position_ms: 1234,
            duration_ms: Some(9999),
            volume_percent: 70,
            error: None,
            queue: vec![],
            queue_index: None,
            ..Default::default()
        };
        let snapshot = Snapshot {
            playback: Some(playback.clone()),
            ..Default::default()
        };
        let wire = serde_json::to_string(&snapshot).unwrap();
        let decoded: Snapshot = serde_json::from_str(&wire).unwrap();
        assert_eq!(decoded.playback, Some(playback));
    }

    #[test]
    fn playback_unit_commands_deserialize_from_existing_serde_wire_format() {
        use serde::de::value::{Error, StrDeserializer};
        assert!(matches!(
            Request::deserialize(StrDeserializer::<Error>::new("Pause")).unwrap(),
            Request::Pause
        ));
        assert!(matches!(
            Request::deserialize(StrDeserializer::<Error>::new("Resume")).unwrap(),
            Request::Resume
        ));
        assert!(matches!(
            Request::deserialize(StrDeserializer::<Error>::new("PlaybackSnapshot")).unwrap(),
            Request::PlaybackSnapshot
        ));
    }
}

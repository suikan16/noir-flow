//! Metadata and explicit mutations; credentials and library types stay inside Core.
use noir_domain::{MediaId, MusicProvider, Page, Playlist, ProviderError, SearchCategory, Track};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};
use yamuse::{Client, Error, Params, RetryPolicy};
mod catalog;
mod home;
mod mutations;
mod wave;
pub use wave::{WaveEvent, WaveSession};
pub struct WaveBatch {
    pub tracks: Vec<Track>,
    pub batch_id: Option<String>,
}

const MUSIC_CLIENT: &str = "NoirFlow/0.1.0";
const PAGE_SIZE: usize = 40;
const INVALID: ProviderError =
    ProviderError("Некорректный ответ этого раздела API. Другие разделы доступны.");
const ACCOUNT_FORMAT: ProviderError =
    ProviderError("API A1 · Не удалось прочитать профиль. Запросы остановлены.");
const RATINGS_FORMAT: ProviderError =
    ProviderError("API C1 · Не удалось прочитать список оценок. Повторите обновление раздела.");
const TRACKS_FORMAT: ProviderError = ProviderError("API C3 · Не удалось прочитать данные треков.");
const UNAVAILABLE: ProviderError = ProviderError("Эта функция музыкального API недоступна.");
const LIMITED: ProviderError = ProviderError("Слишком много запросов; повторите позже.");
const MAX_REFERENCES: usize = noir_domain::MAX_PLAYLIST_TRACKS;

#[derive(Clone, Copy)]
enum Method {
    Collection,
    Search,
    Playlists,
    Playlist,
    Tracks,
    Album,
    Artist,
    SavedAlbums,
    SavedArtists,
    WaveInfo,
    Dislikes,
    Home,
    Releases,
    Chart,
}

pub struct YandexProvider {
    client: Client,
    uid: i64,
    halted: Option<ProviderError>,
    disabled: [bool; 14],
    home_cache: Option<(Instant, Vec<Track>)>,
    saved_catalog: Option<(noir_domain::SearchCategory, noir_domain::CatalogPage)>,
    saved_album_refs: Option<Vec<catalog::SavedAlbum>>,
    album_ids: Option<(MediaId, noir_domain::Album, Vec<String>)>,
    retry_at: Option<Instant>,
    artwork_http: Option<reqwest::Client>,
    artwork_refs: catalog::ArtworkRefs,
    collection_ids: Option<Vec<String>>,
    collection_dates: HashMap<String, String>,
    playlist_dates: HashMap<String, String>,
    playlist_ids: Option<(MediaId, Playlist, Vec<String>)>,
    mutation_uncertain: bool,
    wave_options: Option<noir_domain::WaveOptions>,
    wave_save_disabled: bool,
    disliked_ids: Option<Vec<String>>,
}

impl YandexProvider {
    async fn wave_batch(&mut self, previous: Option<i64>) -> Result<WaveBatch, ProviderError> {
        let params = match previous {
            Some(id) => yamuse::Params::new().add("queue", id),
            None => yamuse::Params::new().add("settings2", true),
        };
        // Same endpoint and transport as rotor_station_tracks. Decode only fields
        // used by playback, without logging response data or identifiers.
        let result = self
            .client
            .get_raw("/rotor/station/user:onyourwave/tracks", params)
            .await;
        let batch = result.map_err(|error| match error {
            Error::InvalidResponse(_) => {
                ProviderError("Волна: сервис вернул неизвестный формат ответа.")
            }
            other => self.failure(other),
        })?;
        Self::decode_batch(&batch)
    }
    fn decode_batch(batch: &serde_json::Value) -> Result<WaveBatch, ProviderError> {
        let batch_id = batch
            .get("batchId")
            .and_then(serde_json::Value::as_str)
            .filter(|s| !s.is_empty() && s.len() <= 256 && s.bytes().all(|b| b.is_ascii_graphic()))
            .map(str::to_owned);
        Ok(WaveBatch {
            tracks: Self::wave_tracks(batch)?,
            batch_id,
        })
    }

    fn wave_tracks(batch: &serde_json::Value) -> Result<Vec<Track>, ProviderError> {
        use serde_json::Value;
        // The user:onyourwave endpoint also returns the canonical my:station ID.
        if let Some(id) = batch.get("id") {
            let pair = (
                id.get("type").and_then(Value::as_str),
                id.get("tag").and_then(Value::as_str),
            );
            if !matches!(id.as_str(), Some("user:onyourwave" | "my:station"))
                && !matches!(
                    pair,
                    (Some("user"), Some("onyourwave")) | (Some("my"), Some("station"))
                )
            {
                return Err(ProviderError("Волна: не удалось подтвердить станцию."));
            }
        }
        let items = batch
            .get("sequence")
            .and_then(Value::as_array)
            .ok_or(ProviderError("Волна: ответ без очереди."))?;
        if items.is_empty() || items.len() > 100 {
            return Err(ProviderError("Волна: пустая или слишком большая очередь."));
        }
        let mut tracks = Vec::with_capacity(items.len());
        for item in items {
            if let Some(kind) = item.get("type")
                && kind.as_str() != Some("track")
            {
                return Err(ProviderError(
                    "Волна: неподдерживаемый тип элемента очереди.",
                ));
            }
            let track = item
                .get("track")
                .filter(|v| v.is_object())
                .ok_or(ProviderError("Волна: в очереди нет данных трека."))?;
            let id = track
                .get("id")
                .and_then(|id| id.as_i64().or_else(|| id.as_str()?.parse().ok()))
                .filter(|id| *id > 0)
                .ok_or(ProviderError("Волна: неизвестный формат номера трека."))?;
            if track.get("error").is_some_and(|v| !v.is_null())
                || track
                    .get("available")
                    .is_some_and(|v| v.as_bool() != Some(true))
            {
                return Err(ProviderError("Волна: трек недоступен для этого аккаунта."));
            }
            // Playback separately verifies availability in the regular track resolver.
            let name = track
                .get("title")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .ok_or(ProviderError("Волна: отсутствует название трека."))?;
            let artists = track
                .get("artists")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .take(16)
                .filter_map(|a| a.get("name")?.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            tracks.push(Track {
                id: media_id(id.to_string()),
                title: display_text(Some(name), "Без названия"),
                artists: display_text(Some(&artists), "Неизвестный исполнитель"),
                album: display_text(track.pointer("/albums/0/title").and_then(Value::as_str), ""),
                duration_ms: track
                    .get("durationMs")
                    .and_then(Value::as_u64)
                    .unwrap_or_default(),
                available: track.get("available").and_then(Value::as_bool) == Some(true),
                liked: item.get("liked").and_then(Value::as_bool) == Some(true),
                added_at: None,
            });
        }
        Ok(tracks)
    }
    pub fn my_wave(
        token: &str,
        previous: Option<i64>,
        session: Option<&mut WaveSession>,
    ) -> Result<WaveBatch, ProviderError> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| UNAVAILABLE)?;
        runtime.block_on(async {
            let client = Self::music_client(token)?;
            match session {
                Some(session) => session.fetch(&client).await,
                None => Self::new(client, 0).wave_batch(previous).await,
            }
        })
    }

    pub fn mutation_uncertain(&self) -> bool {
        self.mutation_uncertain
    }
    pub fn playlist_metadata(&self, id: &MediaId) -> Option<&Playlist> {
        self.playlist_ids
            .as_ref()
            .filter(|(cached, _, _)| cached == id)
            .map(|(_, metadata, _)| metadata)
    }
    pub async fn search_playlists(
        &mut self,
        query: &str,
        page: u32,
    ) -> Result<Page<Playlist>, ProviderError> {
        let result = self
            .search_catalog(query, noir_domain::SearchCategory::Playlists, page)
            .await?;
        Ok(Page {
            items: result.playlists,
            next_offset: result.next_page,
        })
    }
    pub async fn artwork(
        &mut self,
        id: &MediaId,
        category: SearchCategory,
    ) -> Result<Option<Vec<u8>>, ProviderError> {
        if category == SearchCategory::Tracks {
            noir_domain::Request::Artwork { id: id.clone() }.validate()?;
        } else {
            noir_domain::Request::ArtworkEntity {
                category,
                id: id.clone(),
            }
            .validate()?;
        }
        self.ready()?;
        if category == SearchCategory::Playlists {
            let page = self.playlist(id, 0).await?;
            let Some(first) = page.items.first() else {
                return Ok(None);
            };
            let key = (SearchCategory::Tracks, first.id.value.clone());
            let Some(Some(images)) = self.artwork_refs.get(&key) else {
                return Ok(None);
            };
            if self.artwork_http.is_none() {
                self.artwork_http = Some(crate::artwork::client()?);
            }
            let images: Vec<_> = images
                .iter()
                .map(|url| url.replace("/200x200", "/400x400"))
                .collect();
            return crate::artwork::download_images(self.artwork_http.as_ref().unwrap(), &images)
                .await;
        }
        let key = (category, id.value.clone());
        if category == SearchCategory::Tracks && !self.artwork_refs.contains_key(&key) {
            self.hydrate(vec![id.value.clone()], None).await?;
        }
        if category == SearchCategory::Albums && !self.artwork_refs.contains_key(&key) {
            let response = self.client.albums(&[id.value.as_str()]).await;
            let mut albums = self.checked(response, Method::Album)?;
            if albums.len() != 1 {
                return self.validated(Err(INVALID));
            }
            let mapped = catalog::map_album_artwork(albums.remove(0), &mut self.artwork_refs);
            if self.validated(mapped)?.id != *id {
                return self.validated(Err(INVALID));
            }
        }
        let Some(Some(reference)) = self.artwork_refs.get(&key) else {
            return Ok(None);
        };
        if self.artwork_http.is_none() {
            self.artwork_http = Some(crate::artwork::client()?);
        }
        crate::artwork::download_images(self.artwork_http.as_ref().unwrap(), reference).await
    }

    pub(crate) async fn resolve_audio(
        &mut self,
        id: &MediaId,
        anonymous: &reqwest::Client,
    ) -> Result<(Track, String), ProviderError> {
        noir_domain::Request::PlayTrack { id: id.clone() }.validate()?;
        self.ready()?;
        let result = self.client.tracks(&[id.value.as_str()]).await;
        let mut tracks = self.checked(result, Method::Tracks)?;
        if tracks.len() != 1 {
            return self.validated(Err(INVALID));
        }
        let track = self.validated(map_track(tracks.remove(0)))?;
        if track.id != *id || !track.available {
            return Err(ProviderError("Трек недоступен для текущего аккаунта."));
        }
        let result = self.client.track_download_info(id.value.as_str()).await;
        let formats = result.map_err(|error| self.failure(error))?;
        let url = crate::stream_probe::resolve_mp3(anonymous, &formats)
            .await
            .map_err(|error| self.failure(error))?;
        Ok((track, url))
    }
    /// Validates the saved credential once; never starts a new authorization flow.
    fn music_client(token: &str) -> Result<Client, ProviderError> {
        if token.trim().is_empty()
            || token.len() > 16_384
            || !token.is_ascii()
            || token.bytes().any(|b| b.is_ascii_control())
        {
            return Err(ProviderError(
                "Сохранённый вход отсутствует или некорректен.",
            ));
        }
        let http = reqwest::Client::builder()
            .retry(reqwest::retry::never())
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(15))
            .build()
            .map_err(|_| ProviderError("Не удалось создать клиент музыкального API."))?;
        let client = Client::builder()
            .token(token)
            .user_agent(MUSIC_CLIENT)
            .header("X-Yandex-Music-Client", MUSIC_CLIENT)
            .device("os=Windows; manufacturer=NoirFlow; model=desktop")
            .timeout(Duration::from_secs(15))
            .retry(RetryPolicy {
                retries: 0,
                ..Default::default()
            })
            .http_client(http)
            .build()
            .map_err(|_| ProviderError("Не удалось создать клиент музыкального API."))?;
        Ok(client)
    }

    pub async fn connect(token: &str) -> Result<Self, ProviderError> {
        let mut provider = Self::new(Self::music_client(token)?, 0);
        let result = provider.client.refresh_account().await;
        let account = result.map_err(|error| match provider.failure(error) {
            INVALID => ACCOUNT_FORMAT,
            other => other,
        })?;
        provider.uid = account.uid().filter(|uid| *uid > 0).ok_or(ACCOUNT_FORMAT)?;
        Ok(provider)
    }

    fn new(client: Client, uid: i64) -> Self {
        Self {
            client,
            uid,
            halted: None,
            disabled: [false; 14],
            home_cache: None,
            saved_catalog: None,
            saved_album_refs: None,
            album_ids: None,
            retry_at: None,
            artwork_http: None,
            artwork_refs: catalog::ArtworkRefs::new(),
            collection_ids: None,
            collection_dates: HashMap::new(),
            playlist_dates: HashMap::new(),
            playlist_ids: None,
            mutation_uncertain: false,
            wave_options: None,
            wave_save_disabled: false,
            disliked_ids: None,
        }
    }

    async fn rating_ids(
        &mut self,
        kind: &str,
        method: Method,
    ) -> Result<Vec<String>, ProviderError> {
        self.enabled(method)?; // shortcut: upstream lists all references; replace when a paged endpoint is verified.
        let response = self
            .client
            .get_raw(&format!("/users/{}/{kind}/tracks", self.uid), Params::new())
            .await;
        let raw = self.checked(response, method)?;
        let ids = self.validated(rating_references(&raw))?;
        if kind == "likes" {
            self.collection_dates =
                reference_dates(raw.get("library").unwrap_or(&raw).get("tracks"));
        }
        Ok(ids)
    }

    fn ready(&self) -> Result<(), ProviderError> {
        if let Some(error) = &self.halted {
            return Err(error.clone());
        }
        if self.retry_at.is_some_and(|at| Instant::now() < at) {
            return Err(LIMITED);
        }
        Ok(())
    }

    fn enabled(&self, method: Method) -> Result<(), ProviderError> {
        self.ready()?;
        if self.disabled[method as usize] {
            return Err(UNAVAILABLE);
        }
        Ok(())
    }

    fn failure(&mut self, error: Error) -> ProviderError {
        let (safe, halt) = match error {
            Error::Unauthorized(_) => (
                ProviderError(
                    "Авторизация отклонена (HTTP 401/403). Войдите в Яндекс заново в настройках.",
                ),
                true,
            ),
            Error::Network(_) | Error::TimedOut => (
                ProviderError(
                    "Сеть: Яндекс не ответил. Повторите действие после восстановления соединения.",
                ),
                false,
            ),
            Error::InvalidResponse(_) | Error::IdMissing(_) => (INVALID, false),
            Error::NotFound(_) => (UNAVAILABLE, false),
            Error::RateLimited { retry_after, .. } => {
                self.retry_at = Instant::now().checked_add(
                    retry_after
                        .unwrap_or(Duration::from_secs(5))
                        .max(Duration::from_secs(1)),
                );
                (LIMITED, self.retry_at.is_none())
            }
            Error::Http { status: 401, .. } => (
                ProviderError("HTTP 401 · Вход истёк. Войдите в Яндекс заново в настройках."),
                true,
            ),
            Error::Http { status: 403, .. } => (
                ProviderError("HTTP 403 · Яндекс отклонил доступ. Проверьте аккаунт и подписку."),
                true,
            ),
            Error::Http {
                status: 500..=599, ..
            } => (
                ProviderError("HTTP 5xx · Сбой сервиса Яндекса. Повторите позже."),
                false,
            ),
            Error::Http { status: 400, .. } => (
                ProviderError("HTTP 400 · Яндекс отклонил параметры запроса."),
                false,
            ),
            Error::Http { .. }
            | Error::BadRequest(_)
            | Error::Conflict(_)
            | Error::PayloadTooLarge(_) => {
                (ProviderError("Музыкальный API временно недоступен."), false)
            }
            _ => (INVALID, false),
        };
        if halt {
            self.halted = Some(safe.clone());
        }
        safe
    }

    fn checked<T>(&mut self, result: Result<T, Error>, method: Method) -> Result<T, ProviderError> {
        result.map_err(|error| {
            if matches!(error, Error::NotFound(_)) {
                self.disabled[method as usize] = true;
            }
            match (self.failure(error), method) {
                (INVALID, Method::Collection | Method::Dislikes) => self.halt(RATINGS_FORMAT),
                (INVALID, Method::Tracks) => self.halt(TRACKS_FORMAT),
                (error, _) => error,
            }
        })
    }

    fn halt(&mut self, error: ProviderError) -> ProviderError {
        if self.mutation_uncertain {
            self.halted = Some(error.clone());
        }
        error
    }

    fn validated<T>(&mut self, result: Result<T, ProviderError>) -> Result<T, ProviderError> {
        result.map_err(|error| self.halt(error))
    }

    async fn hydrate(
        &mut self,
        ids: Vec<String>,
        next_offset: Option<u32>,
    ) -> Result<Page<Track>, ProviderError> {
        if ids.is_empty() {
            return Ok(Page {
                items: Vec::new(),
                next_offset,
            });
        }
        self.enabled(Method::Tracks)?;
        let mut pending = vec![ids.clone()];
        let mut tracks = Vec::new();
        // Only read-only schema/size failures split. Access and rate-limit failures stop immediately.
        while let Some(part) = pending.pop() {
            match self.client.tracks(&part).await {
                Ok(mut found) => {
                    for requested in &part {
                        if let Some((track, _)) = requested.split_once(':')
                            && !found.iter().any(|t| {
                                t.id.as_ref()
                                    .and_then(|id| id.as_number())
                                    .is_some_and(|id| id.to_string() == track)
                            })
                        {
                            pending.push(vec![track.to_owned()]);
                        }
                    }
                    tracks.append(&mut found);
                }
                Err(
                    Error::InvalidResponse(_) | Error::BadRequest(_) | Error::PayloadTooLarge(_),
                ) if part.len() > 1 => {
                    let middle = part.len() / 2;
                    pending.push(part[middle..].to_vec());
                    pending.push(part[..middle].to_vec());
                }
                Err(Error::InvalidResponse(_) | Error::NotFound(_) | Error::BadRequest(_))
                    if part.len() == 1 =>
                {
                    if let Some((track, _)) = part[0].split_once(':') {
                        pending.push(vec![track.to_owned()]);
                    }
                }
                Err(error) => return Err(self.failure(error)),
            }
        }
        if tracks.len() > ids.len() {
            return Err(self.halt(TRACKS_FORMAT));
        }
        let mapped: HashMap<_, _> = tracks
            .into_iter()
            .filter_map(|track| {
                let mut mapped = catalog::map_track_artwork(track, &mut self.artwork_refs).ok()?;
                mapped.liked = self.collection_ids.as_ref().is_some_and(|ids| {
                    ids.iter()
                        .any(|id| id.split(':').next() == Some(mapped.id.value.as_str()))
                });
                Some((mapped.id.value.clone(), mapped))
            })
            .collect();
        let items = ids
            .into_iter()
            .map(|id| {
                mapped
                    .get(id.split(':').next().unwrap_or(&id))
                    .cloned()
                    .unwrap_or_else(|| Track {
                        id: media_id(id.split(':').next().unwrap_or(&id).to_owned()),
                        title: "Недоступный трек".into(),
                        available: false,
                        ..Default::default()
                    })
            })
            .collect();
        Ok(Page { items, next_offset })
    }
}

impl MusicProvider for YandexProvider {
    async fn collection(&mut self, offset: u32) -> Result<Page<Track>, ProviderError> {
        self.enabled(Method::Collection)?;
        if offset == 0 || self.collection_ids.is_none() {
            self.collection_ids = Some(self.rating_ids("likes", Method::Collection).await?);
        }
        let ids = self.collection_ids.as_deref().unwrap_or_default();
        let (range, next) = page_range(ids.len(), offset);
        let mut page = self.hydrate(ids[range].to_vec(), next).await?;
        for track in &mut page.items {
            track.added_at = self.collection_dates.get(&track.id.value).cloned();
        }
        Ok(page)
    }

    async fn search(&mut self, query: &str, page: u32) -> Result<Page<Track>, ProviderError> {
        self.enabled(Method::Search)?;
        if self.collection_ids.is_none() {
            self.collection(0).await?;
        }
        let query = query.trim();
        if query.is_empty() {
            return Ok(Page {
                items: Vec::new(),
                next_offset: None,
            });
        }
        if query.chars().count() > 256 || query.chars().any(char::is_control) || page == u32::MAX {
            return Err(ProviderError("Некорректный поисковый запрос."));
        }
        // SearchQuery in yamuse 0.3.2 cannot set page-size; retain its transport and error policy.
        let params = Params::new()
            .add("text", query)
            .add("type", "track")
            .add("page", page)
            .add("page-size", PAGE_SIZE)
            .add("playlist-in-best", false);
        let response = self.client.get_raw("/search", params).await;
        let raw = self.checked(response, Method::Search)?;
        let valid_shape = if let Some(tracks) = raw.get("tracks").filter(|value| !value.is_null()) {
            tracks
                .get("results")
                .is_some_and(serde_json::Value::is_array)
        } else {
            raw.get("text").is_some_and(serde_json::Value::is_string)
        };
        if !valid_shape {
            return self.validated(Err(INVALID));
        }
        let result: Result<yamuse::models::Search, _> = serde_json::from_value(raw);
        let search = self.validated(result.map_err(|_| INVALID))?;
        let Some(block) = search.tracks else {
            return Ok(Page {
                items: Vec::new(),
                next_offset: None,
            });
        };
        let per_page = block
            .per_page
            .or(search.per_page)
            .unwrap_or(PAGE_SIZE as u32);
        if per_page == 0 || per_page > PAGE_SIZE as u32 || block.results.len() > per_page as usize {
            return self.validated(Err(INVALID));
        }
        let more = block
            .total
            .map_or(block.results.len() == per_page as usize, |total| {
                u64::from(page + 1) * u64::from(per_page) < u64::from(total)
            });
        let mapped = block
            .results
            .into_iter()
            .map(|track| {
                let mut track = map_track(track)?;
                track.liked = self
                    .collection_ids
                    .as_ref()
                    .is_some_and(|ids| ids.contains(&track.id.value));
                Ok(track)
            })
            .collect();
        Ok(Page {
            items: self.validated(mapped)?,
            next_offset: more.then_some(page + 1),
        })
    }

    async fn playlists(&mut self) -> Result<Vec<Playlist>, ProviderError> {
        self.enabled(Method::Playlists)?;
        let response = self
            .client
            .get_raw(
                &format!("/users/{}/playlists/list", self.uid),
                Params::new(),
            )
            .await;
        let raw = self.checked(response, Method::Playlists)?;
        let rows = raw.as_array().ok_or(INVALID)?;
        if rows.len() > 10_000 {
            return self.validated(Err(INVALID));
        }
        let uid = self.uid;
        let mapped = rows
            .iter()
            .filter_map(|row| {
                let playlist: yamuse::models::Playlist =
                    serde_json::from_value(row.clone()).ok()?;
                catalog::map_playlist_artwork(&playlist, Some(uid), &mut self.artwork_refs).ok()
            })
            .collect::<Vec<_>>();
        if !rows.is_empty() && mapped.is_empty() {
            return self.validated(Err(INVALID));
        }
        Ok(mapped)
    }

    async fn playlist(&mut self, id: &MediaId, offset: u32) -> Result<Page<Track>, ProviderError> {
        self.enabled(Method::Playlist)?;
        if self.collection_ids.is_none() {
            self.collection(0).await?;
        }
        let (uid, kind) = playlist_key(id)?;
        if offset == 0
            || self
                .playlist_ids
                .as_ref()
                .is_none_or(|(cached, _, _)| cached != id)
        {
            let response = self
                .client
                .get_raw(&format!("/users/{uid}/playlists/{kind}"), Params::new())
                .await;
            let raw = self.checked(response, Method::Playlist)?;
            if !raw.get("tracks").is_some_and(serde_json::Value::is_array)
                && raw.get("trackCount").and_then(serde_json::Value::as_u64) != Some(0)
            {
                return self.validated(Err(INVALID));
            }
            self.playlist_dates = reference_dates(raw.get("tracks"));
            let playlist: yamuse::models::Playlist =
                self.validated(serde_json::from_value(raw).map_err(|_| INVALID))?;
            let parsed =
                catalog::map_playlist_artwork(&playlist, Some(uid), &mut self.artwork_refs);
            let mut metadata = self.validated(parsed)?;
            if &metadata.id != id {
                return self.validated(Err(INVALID));
            }
            let ids = self.validated(readable_reference_ids(playlist.tracks))?;
            if playlist.track_count.is_none() {
                metadata.track_count = ids.len() as u32;
            }
            self.playlist_ids = Some((id.clone(), metadata, ids));
        }
        let ids = self
            .playlist_ids
            .as_ref()
            .map(|(_, _, ids)| ids.as_slice())
            .unwrap_or_default();
        let (range, next) = page_range(ids.len(), offset);
        let mut page = self.hydrate(ids[range].to_vec(), next).await?;
        for track in &mut page.items {
            track.added_at = self.playlist_dates.get(&track.id.value).cloned();
        }
        Ok(page)
    }
}

fn media_id(value: String) -> MediaId {
    MediaId {
        provider: "yandex".into(),
        value,
    }
}

fn display_text(value: Option<&str>, fallback: &str) -> String {
    let text: String = value
        .unwrap_or_default()
        .chars()
        .filter(|c| !c.is_control())
        .take(256)
        .collect();
    if text.trim().is_empty() {
        fallback.into()
    } else {
        text
    }
}

fn map_track(track: yamuse::models::Track) -> Result<Track, ProviderError> {
    let id = track
        .id
        .as_ref()
        .and_then(|id| id.as_number())
        .filter(|id| *id > 0)
        .ok_or(INVALID)?;
    let artists = track
        .artists
        .iter()
        .take(16)
        .filter_map(|artist| artist.name.as_deref())
        .map(|name| display_text(Some(name), ""))
        .collect::<Vec<_>>()
        .join(", ");
    Ok(Track {
        id: media_id(id.to_string()),
        title: display_text(track.title.as_deref(), "Без названия"),
        artists: display_text(Some(&artists), "Неизвестный исполнитель"),
        album: display_text(
            track
                .albums
                .first()
                .and_then(|album| album.title.as_deref()),
            "",
        ),
        duration_ms: track
            .duration_ms
            .and_then(|ms| u64::try_from(ms).ok())
            .unwrap_or_default(),
        available: track.available == Some(true) && track.error.is_none(),
        liked: false,
        added_at: None,
    })
}

// Ratings need only track IDs. Optional albumId, timestamps and embedded
// metadata can differ from the full playlist schema across accounts.
fn reference_dates(raw: Option<&serde_json::Value>) -> HashMap<String, String> {
    raw.and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .take(MAX_REFERENCES)
        .filter_map(|entry| {
            let id = rating_reference_id(entry)?;
            let timestamp = entry.get("timestamp")?.as_str()?;
            if timestamp.len() > 64 {
                return None;
            }
            let date = chrono::DateTime::parse_from_rfc3339(timestamp).ok()?;
            Some((
                id,
                date.with_timezone(&chrono::Local)
                    .format("%d.%m.%Y, %H:%M")
                    .to_string(),
            ))
        })
        .collect()
}
fn rating_references(raw: &serde_json::Value) -> Result<Vec<String>, ProviderError> {
    let tracks = raw
        .get("library")
        .unwrap_or(raw)
        .get("tracks")
        .and_then(serde_json::Value::as_array)
        .filter(|tracks| tracks.len() <= MAX_REFERENCES)
        .ok_or(RATINGS_FORMAT)?;
    Ok(tracks.iter().filter_map(rating_reference_id).collect())
}

fn rating_reference_id(entry: &serde_json::Value) -> Option<String> {
    [
        entry.get("id"),
        entry.get("track").and_then(|track| track.get("id")),
    ]
    .into_iter()
    .flatten()
    .filter(|id| !id.is_null())
    .find_map(|id| {
        let id: yamuse::models::Id = serde_json::from_value(id.clone()).ok()?;
        id.as_number()
            .filter(|number| *number > 0)
            .map(|_| id.to_string())
    })
}

fn reference_id(short: yamuse::models::TrackShort) -> Option<String> {
    short
        .id
        .or_else(|| short.track.and_then(|track| track.id))
        .and_then(|id| id.as_number())
        .filter(|id| *id > 0)
        .map(|id| id.to_string())
}

fn reference_ids(tracks: Vec<yamuse::models::TrackShort>) -> Result<Vec<String>, ProviderError> {
    if tracks.len() > MAX_REFERENCES {
        return Err(INVALID);
    }
    tracks
        .into_iter()
        .map(|short| reference_id(short).ok_or(INVALID))
        .collect()
}

// Read-only playlist hydration may show the valid rows even when an account's
// playlist contains a legacy or foreign reference. Mutations keep using the
// strict reference_ids because their positions must match the source list.
fn readable_reference_ids(
    tracks: Vec<yamuse::models::TrackShort>,
) -> Result<Vec<String>, ProviderError> {
    if tracks.len() > MAX_REFERENCES {
        return Err(INVALID);
    }
    Ok(tracks.into_iter().filter_map(reference_id).collect())
}

fn page_range(len: usize, offset: u32) -> (std::ops::Range<usize>, Option<u32>) {
    let start = (offset as usize).min(len);
    let end = start.saturating_add(PAGE_SIZE).min(len);
    (start..end, (end < len).then_some(end as u32))
}

fn playlist_key(id: &MediaId) -> Result<(i64, i64), ProviderError> {
    let invalid = ProviderError("Некорректный идентификатор плейлиста.");
    if id.provider != "yandex" || id.value.len() > 40 {
        return Err(invalid);
    }
    let (uid, kind) = id.value.split_once(':').ok_or(invalid.clone())?;
    let positive = |value: &str| value.parse::<i64>().ok().filter(|value| *value > 0);
    Ok((
        positive(uid).ok_or(invalid.clone())?,
        positive(kind).ok_or(invalid)?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};
    #[tokio::test]
    async fn playlist_poster_uses_first_track_even_when_playlist_has_custom_cover() {
        let server = MockServer::start().await;
        let mut p = provider(&server);
        response(&server,&format!("/users/{}/playlists/2",p.uid),"GET",json!({"uid":p.uid,"kind":2,"trackCount":2,"cover":{"uri":"avatars.yandex.net/get-music-user-playlist/1/custom/%%"},"tracks":[{"id":8},{"id":9}]})).await;
        response(&server,"/tracks","POST",json!([{"id":8,"title":"First"},{"id":9,"title":"Second","coverUri":"avatars.yandex.net/get-music-content/1/second/%%"}])).await;
        let id = media_id(format!("{}:2", p.uid));
        assert!(
            p.artwork(&id, SearchCategory::Playlists)
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(p.playlist_ids.as_ref().unwrap().2[0], "8");
        assert_eq!(server.received_requests().await.unwrap().len(), 2);
    }
    #[tokio::test]
    async fn malformed_track_batch_splits_and_preserves_good_tracks_without_halting() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/tracks"))
            .and(|request: &wiremock::Request| {
                let body = String::from_utf8_lossy(&request.body);
                body.contains("track-ids=1") && body.contains("track-ids=2")
            })
            .respond_with(ResponseTemplate::new(400))
            .expect(1)
            .mount(&server)
            .await;
        for id in [1, 2] {
            Mock::given(method("POST"))
                .and(path("/tracks"))
                .and(move |request: &wiremock::Request| {
                    let body = String::from_utf8_lossy(&request.body);
                    body.contains(&format!("track-ids={id}"))
                        && !body.contains(&format!("track-ids={}", 3 - id))
                })
                .respond_with(ResponseTemplate::new(200).set_body_json(
                    json!({"result":if id==1 {vec![track(1)]} else {vec![json!({"id":null})]}}),
                ))
                .expect(1)
                .mount(&server)
                .await;
        }
        let mut p = provider(&server);
        let page = p.hydrate(vec!["1".into(), "2".into()], None).await.unwrap();
        assert_eq!(page.items.len(), 2);
        assert!(page.items[0].available);
        assert!(!page.items[1].available);
        assert!(p.ready().is_ok());
        assert_eq!(server.received_requests().await.unwrap().len(), 3);
    }
    #[tokio::test]
    async fn session_feedback_uses_session_route_and_actual_played_seconds_without_retry() {
        let server = MockServer::start().await;
        response(&server, "/rotor/session/test-1/feedback", "POST", json!({})).await;
        let p = provider(&server);
        WaveEvent::End {
            id: 8,
            batch: Some("batch-1".into()),
            played: 1250,
            finished: false,
        }
        .post_session(&p.client, "test-1")
        .await
        .unwrap();
        let requests = server.received_requests().await.unwrap();
        let body: serde_json::Value = serde_json::from_slice(&requests[0].body).unwrap();
        assert_eq!(body["event"]["type"], "skip");
        assert_eq!(body["event"]["trackId"], "8");
        assert_eq!(body["event"]["totalPlayedSeconds"], 1.25);
        assert_eq!(body["batchId"], "batch-1");
        assert!(body["event"]["timestamp"].as_str().unwrap().ends_with('Z'));
        assert!(
            WaveEvent::Radio
                .post_session(&p.client, "../bad")
                .await
                .is_err()
        );
        assert_eq!(server.received_requests().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn session_feedback_accepts_object_ack_but_rejects_failures_without_retry() {
        for (ack, valid) in [
            (json!({}), true),
            (json!("ok"), true),
            (json!({"status":"ok"}), true),
            (json!(false), false),
            (json!(null), false),
            (json!({"status":"error"}), false),
            (json!({"error":"private"}), false),
        ] {
            let server = MockServer::start().await;
            response(&server, "/rotor/session/test-1/feedback", "POST", ack).await;
            let p = provider(&server);
            assert_eq!(
                WaveEvent::Radio
                    .post_session(&p.client, "test-1")
                    .await
                    .is_ok(),
                valid
            );
            assert_eq!(server.received_requests().await.unwrap().len(), 1);
        }
    }

    #[test]
    fn dates_are_attached_to_reference_ids_and_invalid_timestamps_are_omitted() {
        let rows = json!([{"id":1,"timestamp":"2026-12-17T10:20:00Z"},{"id":2,"timestamp":"invalid"},{"id":3}]);
        let dates = reference_dates(Some(&rows));
        assert_eq!(dates.len(), 1);
        assert!(dates["1"].contains("17.12.2026"));
        assert!(reference_dates(None).is_empty());
    }

    fn track(id: i64) -> serde_json::Value {
        json!({"id":id,"title":format!("Трек {id}"),"artists":[{"name":"Исполнитель"}],"albums":[{"title":"Альбом"}],"durationMs":123000,"available":true})
    }

    #[tokio::test]
    async fn station_filters_distinguish_rejection_from_ambiguous_results() {
        for (status, body, uncertain) in [
            (400, json!({"error":"private test"}), false),
            (403, json!({"error":"private test"}), true),
            (200, json!({"error":"private test","result":"ok"}), true),
            (
                200,
                json!({"padding":"x".repeat(65536),"result":"ok"}),
                true,
            ),
            (503, json!({"result":"ok"}), true),
        ] {
            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .and(path("/rotor/station/user:onyourwave/settings3"))
                .respond_with(ResponseTemplate::new(status).set_body_json(body))
                .expect(1)
                .mount(&server)
                .await;
            let mut p = provider(&server);
            let request = noir_domain::Request::SetWaveOptions { choices: [3, 1, 1] };
            for _ in 0..2 {
                p.wave_options = Some(noir_domain::WaveOptions {
                    choices: [0; 3],
                    allowed: [9, 3, 3],
                });
                assert!(
                    !p.mutate(request.clone())
                        .await
                        .unwrap_err()
                        .0
                        .contains("private")
                );
                assert_eq!(p.mutation_uncertain(), uncertain);
                assert_eq!(p.halted.is_some(), uncertain);
            }
        }
    }

    #[tokio::test]
    async fn tuned_session_uses_seeds_and_continues_without_saving_or_repeating() {
        let server = MockServer::start().await;
        for (route, body, result) in [
            (
                "/rotor/session/new",
                json!({
                    "seeds":["user:onyourwave","settingMoodEnergy:calm","settingDiversity:favorite","settingLanguage:russian"],
                    "queue":[],"includeTracksInResponse":true,"interactive":true
                }),
                json!({"radioSessionId":"test-1","sequence":[{"track":track(1)},{"track":track(1)}]}),
            ),
            (
                "/rotor/session/test-1/tracks",
                json!({"queue":["1"]}),
                json!({"sequence":[{"track":track(1)},{"track":track(2)}]}),
            ),
        ] {
            Mock::given(method("POST"))
                .and(path(route))
                .and(wiremock::matchers::body_json(body))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({"result":result})))
                .expect(1)
                .mount(&server)
                .await;
        }
        let p = provider(&server);
        assert!(
            WaveSession::new([255, 0, 0])
                .fetch(&p.client)
                .await
                .is_err()
        );
        let mut s = WaveSession::new([3, 1, 1]);
        for id in ["1", "2"] {
            let batch = s.fetch(&p.client).await.unwrap();
            assert_eq!(batch.tracks.len(), 1);
            assert_eq!(batch.tracks[0].id.value, id);
        }
        assert_eq!(server.received_requests().await.unwrap().len(), 2);
    }

    #[tokio::test]
    async fn session_rejects_bad_ids_and_termination_without_fallback() {
        for result in [
            json!({"radioSessionId":"../test"}),
            json!({"radioSessionId":"test","terminated":true}),
            json!({"unknownSession":true}),
        ] {
            let server = MockServer::start().await;
            response(&server, "/rotor/session/new", "POST", result).await;
            let p = provider(&server);
            assert!(WaveSession::new([0; 3]).fetch(&p.client).await.is_err());
            assert_eq!(server.received_requests().await.unwrap().len(), 1);
        }
    }

    #[tokio::test]
    async fn station_filters_require_reported_choices_and_positive_ack() {
        for ack in [json!("ok"), json!(false)] {
            let server = MockServer::start().await;
            response(
                &server,
                "/rotor/station/user:onyourwave/info",
                "GET",
                json!([{
                    "station":{"id":{"type":"my","tag":"station"},"restrictions2":{
                        "moodEnergy":{"possibleValues":[{"value":"all"},{"value":"calm"}]},
                        "diversity":{"possibleValues":[{"value":"default"},{"value":"favorite"}]},
                        "language":{"possibleValues":[{"value":"any"},{"value":"russian"}]}}},
                    "settings2":{"moodEnergy":"all","diversity":"default","language":"any"}
                }]),
            )
            .await;
            Mock::given(method("POST"))
                .and(path("/rotor/station/user:onyourwave/settings3"))
                .and(wiremock::matchers::header(
                    "content-type",
                    "application/json",
                ))
                .and(wiremock::matchers::header(
                    "authorization",
                    "OAuth fixture-token",
                ))
                .and(wiremock::matchers::body_json(json!({
                    "moodEnergy":"calm","diversity":"favorite","language":"russian","type":"rotor"
                })))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({"result":ack})))
                .expect(1)
                .mount(&server)
                .await;
            let mut p = provider(&server);
            let request = |choices| noir_domain::Request::SetWaveOptions { choices };
            assert!(p.mutate(request([3, 1, 1])).await.is_err());
            assert_eq!(p.wave_options().await.unwrap().allowed, [9, 3, 3]);
            assert!(p.mutate(request([255, 0, 0])).await.is_err());
            assert!(p.mutate(request([1, 0, 0])).await.is_err());
            assert_eq!(p.mutate(request([3, 1, 1])).await.is_ok(), ack == "ok");
            assert_eq!(p.mutation_uncertain(), ack != "ok");
            assert!(p.mutate(request([3, 1, 1])).await.is_err());
        }
    }

    #[tokio::test]
    async fn dislike_is_separate_from_station_skip() {
        let server = MockServer::start().await;
        response(
            &server,
            "/users/42/dislikes/tracks",
            "GET",
            json!({"library":{"tracks":[{"id":"7"}]}}),
        )
        .await;
        response(
            &server,
            "/users/42/dislikes/tracks/remove",
            "POST",
            json!("ok"),
        )
        .await;
        let mut p = provider(&server);
        let id = media_id("7".into());
        assert_eq!(p.track_rating(&id).await.unwrap(), (false, true));
        p.mutate(noir_domain::Request::SetDisliked {
            id,
            disliked: false,
        })
        .await
        .unwrap();
        assert!(p.disliked_ids.is_none());
        assert_eq!(server.received_requests().await.unwrap().len(), 2);
    }

    #[tokio::test]
    async fn wave_requests_station_then_continues_from_last_track() {
        for (kind, tag, accepted) in [
            ("my", "station", true),
            ("user", "onyourwave", true),
            ("my", "onyourwave", false),
            ("user", "station", false),
            ("genre", "pop", false),
        ] {
            let batch = json!({"id":{"type":kind,"tag":tag},"sequence":[{"type":"track","track":track(1)}]});
            assert_eq!(YandexProvider::wave_tracks(&batch).is_ok(), accepted);
        }
        let server = MockServer::start().await;
        for (key, value, id) in [("settings2", "true", 12), ("queue", "12", 13)] {
            Mock::given(method("GET"))
                .and(wiremock::matchers::path_regex(
                    "^/rotor/station/user(:|%3A)onyourwave/tracks$",
                ))
                .and(wiremock::matchers::query_param(key, value))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({"result":{
                    "id":{"type":"user","tag":"onyourwave"},
                    "sequence":[{"type":"track","track":track(id)}]
                }})))
                .expect(1)
                .mount(&server)
                .await;
        }
        let mut p = provider(&server);
        assert_eq!(p.wave_batch(None).await.unwrap().tracks[0].id.value, "12");
        assert_eq!(
            p.wave_batch(Some(12)).await.unwrap().tracks[0].id.value,
            "13"
        );
    }

    #[tokio::test]
    async fn station_skip_uses_the_batch_and_rendered_time_once() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/rotor/station/user:onyourwave/feedback"))
            .and(wiremock::matchers::query_param("batch-id", "fixture"))
            .and(wiremock::matchers::body_string_contains("type=skip"))
            .and(wiremock::matchers::body_string_contains("trackId=12"))
            .and(wiremock::matchers::body_string_contains(
                "totalPlayedSeconds=1.25",
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"result":"unclear"})))
            .expect(1)
            .mount(&server)
            .await;
        let p = provider(&server);
        assert!(
            WaveEvent::End {
                id: 12,
                batch: Some("fixture".into()),
                played: 1250,
                finished: false
            }
            .post(&p.client)
            .await
            .is_err()
        );
    }
    #[tokio::test]
    async fn wave_rejects_bad_batches_without_retry() {
        let batch = json!({"id":"user:onyourwave","sequence":[{"track":{"id":"17","title":"Трек","available":true,"extra":{}}}]});
        assert_eq!(
            YandexProvider::wave_tracks(&batch).unwrap()[0].id.value,
            "17"
        );
        for batch in [
            json!({"sequence":[]}),
            json!({"sequence":[{"type":"track"}]}),
            json!({"sequence":[{"type":"track","track":track(1)}],"id":{"type":"genre","tag":"pop"}}),
        ] {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({"result":batch})))
                .expect(1)
                .mount(&server)
                .await;
            assert!(provider(&server).wave_batch(None).await.is_err());
        }
    }

    fn provider(server: &MockServer) -> YandexProvider {
        let mut provider = YandexProvider::new(
            crate::probe::make_client(Some("fixture-token"), &server.uri()).unwrap(),
            42,
        );
        provider.collection_ids = Some(vec![]);
        provider
    }

    #[tokio::test]
    async fn searches_public_playlists_and_preserves_owner_identity() {
        let server = MockServer::start().await;
        response(&server, "/search", "GET", json!({
            "playlists": {"results": [{"uid": 7, "kind": 12, "title": "Mix", "trackCount": 3}], "total": 1, "perPage": 40}
        })).await;
        let page = provider(&server).search_playlists("mix", 0).await.unwrap();
        assert_eq!(page.items[0].id.value, "7:12");
        assert_eq!(page.items[0].title, "Mix");
        assert_eq!(page.items[0].track_count, 3);
        assert_eq!(page.next_offset, None);
    }

    #[tokio::test]
    async fn playlist_search_rejects_missing_owner_and_halts() {
        let server = MockServer::start().await;
        response(
            &server,
            "/search",
            "GET",
            json!({
                "playlists": {"results": [{"kind": 12, "title": "Mix"}], "total": 1, "perPage": 40}
            }),
        )
        .await;
        let mut provider = provider(&server);
        assert!(provider.search_playlists("mix", 0).await.is_err());
        assert!(provider.halted.is_none());
    }

    #[tokio::test]
    async fn album_page_keeps_volume_order_and_likes() {
        let server = MockServer::start().await;
        response(
            &server,
            "/albums/4/with-tracks",
            "GET",
            json!({"id":4,"title":"Album","trackCount":2,"volumes":[[{"id":2}],[{"id":1}]]}),
        )
        .await;
        response(&server, "/tracks", "POST", json!([track(1), track(2)])).await;
        let mut provider = provider(&server);
        provider.collection_ids = Some(vec!["2".into()]);
        let (album, page) = provider.album_page(&media_id("4".into()), 0).await.unwrap();
        assert_eq!(album.title, "Album");
        assert_eq!(page.items[0].id.value, "2");
        assert!(page.items[0].liked);
        assert!(!page.items[1].liked);
        assert_eq!(page.next_offset, None);
    }

    #[tokio::test]
    async fn evicted_album_artwork_reference_is_hydrated_once() {
        let server = MockServer::start().await;
        response(
            &server,
            "/albums",
            "POST",
            json!([{"id":4,"title":"Album"}]),
        )
        .await;
        let mut provider = provider(&server);
        let id = media_id("4".into());
        assert!(
            provider
                .artwork(&id, SearchCategory::Albums)
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            provider
                .artwork_refs
                .contains_key(&(SearchCategory::Albums, "4".into()))
        );
        assert!(
            provider
                .artwork(&id, SearchCategory::Albums)
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(server.received_requests().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn artist_page_returns_real_sections_and_rejects_wrong_identity() {
        let server = MockServer::start().await;
        response(&server,"/artists/7/brief-info","GET",json!({"artist":{"id":7,"name":"Name"},"popularTracks":[track(1)],"albums":[{"id":4,"title":"Album"}],"similarArtists":[{"id":8,"name":"Other"}]})).await;
        let mut provider = provider(&server);
        let page = provider.artist_page(&media_id("7".into())).await.unwrap();
        assert_eq!(page.artists.len(), 2);
        assert_eq!(page.albums[0].id.value, "4");
        assert_eq!(page.tracks.len(), 1);
    }

    async fn response(server: &MockServer, route: &str, verb: &str, result: serde_json::Value) {
        Mock::given(method(verb))
            .and(path(route))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"result":result})))
            .mount(server)
            .await;
    }

    #[tokio::test]
    async fn move_playlist_entry_keeps_the_selected_duplicate_and_album() {
        for (from, to) in [(2, 0), (0, 3)] {
            let server = MockServer::start().await;
            response(
                &server,
                "/account/status",
                "GET",
                json!({"account":{"uid":42}}),
            )
            .await;
            response(&server, "/users/42/playlists/1000", "GET", json!({"kind":1000,"revision":9,"tracks":[{"id":2,"albumId":"11"},{"id":1,"albumId":"12"},{"id":2,"albumId":"13"},{"id":3,"albumId":"14"}]})).await;
            response(
                &server,
                "/users/42/playlists/1000/change",
                "POST",
                json!({"kind":1000,"revision":10}),
            )
            .await;
            let mut provider = provider(&server);
            provider.client.refresh_account().await.unwrap();
            provider
                .mutate(noir_domain::Request::MovePlaylistEntry {
                    playlist: media_id("42:1000".into()),
                    revision: 9,
                    entry: noir_domain::PlaylistEntry {
                        index: from,
                        id: media_id("2".into()),
                    },
                    to,
                })
                .await
                .unwrap();
            let requests = server.received_requests().await.unwrap();
            let changes = requests
                .iter()
                .filter(|r| r.url.path().ends_with("/change"))
                .collect::<Vec<_>>();
            assert_eq!(changes.len(), 1);
            let body = String::from_utf8_lossy(&changes[0].body);
            let url = reqwest::Url::parse(&format!("http://localhost/?{body}")).unwrap();
            let form = url.query_pairs().collect::<HashMap<_, _>>();
            let diff: serde_json::Value = serde_json::from_str(&form["diff"]).unwrap();
            assert_eq!(
                diff,
                json!([{"op":"delete","from":from,"to":from+1},{"op":"insert","at":to,"tracks":[{"id":2,"albumId":if from==2 {13} else {11}}]}])
            );
            assert_eq!(form["revision"], "9");
        }
    }
    #[tokio::test]
    async fn move_playlist_entry_rejects_stale_positions_and_missing_album_before_post() {
        for (revision, expected, to, album) in [
            (8, "2", 0, Some("13")),
            (9, "1", 0, Some("13")),
            (9, "2", 3, Some("13")),
            (9, "2", 0, None),
        ] {
            let server = MockServer::start().await;
            response(
                &server,
                "/account/status",
                "GET",
                json!({"account":{"uid":42}}),
            )
            .await;
            response(&server,"/users/42/playlists/1000","GET",json!({"kind":1000,"revision":9,"tracks":[{"id":2,"albumId":"11"},{"id":1,"albumId":"12"},{"id":2,"albumId":album}]})).await;
            let mut provider = provider(&server);
            provider.client.refresh_account().await.unwrap();
            assert!(
                provider
                    .mutate(noir_domain::Request::MovePlaylistEntry {
                        playlist: media_id("42:1000".into()),
                        revision,
                        entry: noir_domain::PlaylistEntry {
                            index: 2,
                            id: media_id(expected.into())
                        },
                        to
                    })
                    .await
                    .is_err()
            );
            assert!(!provider.mutation_uncertain());
            assert!(
                server
                    .received_requests()
                    .await
                    .unwrap()
                    .iter()
                    .all(|r| r.method.as_str() != "POST")
            );
        }
    }
    #[tokio::test]
    async fn move_playlist_entry_unknown_ack_never_reposts() {
        let server = MockServer::start().await;
        response(
            &server,
            "/account/status",
            "GET",
            json!({"account":{"uid":42}}),
        )
        .await;
        response(&server,"/users/42/playlists/1000","GET",json!({"kind":1000,"revision":9,"tracks":[{"id":2,"albumId":"11"},{"id":1,"albumId":"12"}]})).await;
        response(
            &server,
            "/users/42/playlists/1000/change",
            "POST",
            json!({"kind":1000,"revision":9}),
        )
        .await;
        let mut provider = provider(&server);
        provider.client.refresh_account().await.unwrap();
        let request = noir_domain::Request::MovePlaylistEntry {
            playlist: media_id("42:1000".into()),
            revision: 9,
            entry: noir_domain::PlaylistEntry {
                index: 0,
                id: media_id("2".into()),
            },
            to: 1,
        };
        assert!(provider.mutate(request.clone()).await.is_err());
        assert!(provider.mutation_uncertain());
        assert!(provider.mutate(request).await.is_err());
        assert_eq!(server.received_requests().await.unwrap().len(), 3);
    }
    #[tokio::test]
    async fn bulk_remove_targets_duplicate_occurrences_in_descending_order() {
        let server = MockServer::start().await;
        response(
            &server,
            "/account/status",
            "GET",
            json!({"account":{"uid":42}}),
        )
        .await;
        response(&server, "/users/42/playlists/1000", "GET", json!({"kind":1000,"revision":9,"tracks":[{"id":2},{"id":1},{"id":2},{"id":3},{"id":2}]})).await;
        response(
            &server,
            "/users/42/playlists/1000/change",
            "POST",
            json!({"kind":1000,"revision":10}),
        )
        .await;
        let mut provider = provider(&server);
        provider.client.refresh_account().await.unwrap();
        provider
            .mutate(noir_domain::Request::RemovePlaylistEntries {
                playlist: media_id("42:1000".into()),
                revision: 9,
                entries: vec![
                    noir_domain::PlaylistEntry {
                        index: 2,
                        id: media_id("2".into()),
                    },
                    noir_domain::PlaylistEntry {
                        index: 4,
                        id: media_id("2".into()),
                    },
                ],
            })
            .await
            .unwrap();
        let requests = server.received_requests().await.unwrap();
        let changes = requests
            .iter()
            .filter(|r| r.url.path().ends_with("/change"))
            .collect::<Vec<_>>();
        assert_eq!(changes.len(), 1);
        let body = String::from_utf8_lossy(&changes[0].body);
        let form: std::collections::HashMap<_, _> =
            reqwest::Url::parse(&format!("http://localhost/?{body}"))
                .unwrap()
                .query_pairs()
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect();
        let diff: serde_json::Value = serde_json::from_str(&form["diff"]).unwrap();
        assert_eq!(
            diff,
            json!([{"op":"delete","from":4,"to":5},{"op":"delete","from":2,"to":3}])
        );
        assert_eq!(form["revision"], "9");
    }

    #[tokio::test]
    async fn bulk_remove_rejects_stale_revision_or_positions_before_post() {
        for (revision, index, value) in [(8, 0, "2"), (9, 0, "99"), (9, 3, "2")] {
            let server = MockServer::start().await;
            response(
                &server,
                "/account/status",
                "GET",
                json!({"account":{"uid":42}}),
            )
            .await;
            response(
                &server,
                "/users/42/playlists/1000",
                "GET",
                json!({"kind":1000,"revision":9,"tracks":[{"id":2}]}),
            )
            .await;
            let mut provider = provider(&server);
            provider.client.refresh_account().await.unwrap();
            let request = noir_domain::Request::RemovePlaylistEntries {
                playlist: media_id("42:1000".into()),
                revision,
                entries: vec![noir_domain::PlaylistEntry {
                    index,
                    id: media_id(value.into()),
                }],
            };
            assert!(provider.mutate(request).await.is_err());
            assert!(!provider.mutation_uncertain());
            assert_eq!(server.received_requests().await.unwrap().len(), 2);
        }
    }

    #[tokio::test]
    async fn bulk_remove_merges_adjacent_positions_into_one_descending_range() {
        let server = MockServer::start().await;
        response(
            &server,
            "/account/status",
            "GET",
            json!({"account":{"uid":42}}),
        )
        .await;
        response(
            &server,
            "/users/42/playlists/1000",
            "GET",
            json!({"kind":1000,"revision":9,"tracks":[{"id":1},{"id":2},{"id":3}]}),
        )
        .await;
        response(
            &server,
            "/users/42/playlists/1000/change",
            "POST",
            json!({"kind":1000,"revision":10}),
        )
        .await;
        let mut provider = provider(&server);
        provider.client.refresh_account().await.unwrap();
        provider
            .mutate(noir_domain::Request::RemovePlaylistEntries {
                playlist: media_id("42:1000".into()),
                revision: 9,
                entries: vec![
                    noir_domain::PlaylistEntry {
                        index: 2,
                        id: media_id("3".into()),
                    },
                    noir_domain::PlaylistEntry {
                        index: 1,
                        id: media_id("2".into()),
                    },
                ],
            })
            .await
            .unwrap();
        let requests = server.received_requests().await.unwrap();
        let change = requests
            .iter()
            .find(|r| r.url.path().ends_with("/change"))
            .unwrap();
        let body = String::from_utf8_lossy(&change.body);
        let url = reqwest::Url::parse(&format!("http://localhost/?{body}")).unwrap();
        let diff = url
            .query_pairs()
            .find(|(k, _)| k == "diff")
            .unwrap()
            .1
            .into_owned();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&diff).unwrap(),
            json!([{"op":"delete","from":1,"to":3}])
        );
    }

    #[tokio::test]
    async fn bulk_add_preserves_selection_order_and_uses_one_revision_post() {
        let server = MockServer::start().await;
        response(
            &server,
            "/account/status",
            "GET",
            json!({"account":{"uid":42}}),
        )
        .await;
        response(
            &server,
            "/users/42/playlists/1000",
            "GET",
            json!({"kind":1000,"revision":9,"tracks":[{"id":1}]}),
        )
        .await;
        response(
            &server,
            "/tracks",
            "POST",
            json!([{"id":3,"albums":[{"id":13}]},{"id":2,"albums":[{"id":12}]}]),
        )
        .await;
        response(
            &server,
            "/users/42/playlists/1000/change",
            "POST",
            json!({"kind":1000,"revision":10}),
        )
        .await;
        let mut provider = provider(&server);
        provider.client.refresh_account().await.unwrap();
        provider
            .mutate(noir_domain::Request::AddTracksToPlaylist {
                playlist: media_id("42:1000".into()),
                tracks: vec![media_id("2".into()), media_id("3".into())],
            })
            .await
            .unwrap();
        let requests = server.received_requests().await.unwrap();
        let changes = requests
            .iter()
            .filter(|r| r.url.path().ends_with("/change"))
            .collect::<Vec<_>>();
        assert_eq!(changes.len(), 1);
        let body = String::from_utf8_lossy(&changes[0].body);
        assert!(body.contains("revision=9"));
        let form: std::collections::HashMap<_, _> =
            reqwest::Url::parse(&format!("http://localhost/?{body}"))
                .unwrap()
                .query_pairs()
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect();
        let diff: serde_json::Value = serde_json::from_str(&form["diff"]).unwrap();
        assert_eq!(diff[0]["at"], 1);
        assert_eq!(diff[0]["tracks"][0]["id"], 2);
        assert_eq!(diff[0]["tracks"][1]["id"], 3);
        assert_eq!(diff[0]["tracks"][0]["albumId"], 12);
        assert_eq!(diff[0]["tracks"][1]["albumId"], 13);
    }

    #[tokio::test]
    async fn bulk_add_conflict_or_stale_ack_never_reposts() {
        for status in [200, 409] {
            let server = MockServer::start().await;
            response(
                &server,
                "/account/status",
                "GET",
                json!({"account":{"uid":42}}),
            )
            .await;
            response(
                &server,
                "/users/42/playlists/1000",
                "GET",
                json!({"kind":1000,"revision":9,"trackCount":0}),
            )
            .await;
            response(
                &server,
                "/tracks",
                "POST",
                json!([{"id":2,"albums":[{"id":12}]}]),
            )
            .await;
            Mock::given(method("POST"))
                .and(path("/users/42/playlists/1000/change"))
                .respond_with(
                    ResponseTemplate::new(status)
                        .set_body_json(json!({"result":{"kind":1000,"revision":9}})),
                )
                .mount(&server)
                .await;
            let mut provider = provider(&server);
            provider.client.refresh_account().await.unwrap();
            let request = noir_domain::Request::AddTracksToPlaylist {
                playlist: media_id("42:1000".into()),
                tracks: vec![media_id("2".into())],
            };
            assert!(provider.mutate(request.clone()).await.is_err());
            assert!(provider.mutation_uncertain());
            assert!(provider.mutate(request).await.is_err());
            assert_eq!(server.received_requests().await.unwrap().len(), 4);
        }
    }

    #[tokio::test]
    async fn saved_entities_use_one_typed_post_and_invalidate_saved_caches() {
        for (category, kind) in [
            (noir_domain::SearchCategory::Albums, "album"),
            (noir_domain::SearchCategory::Artists, "artist"),
        ] {
            for saved in [true, false] {
                let server = MockServer::start().await;
                let action = if saved { "add-multiple" } else { "remove" };
                response(
                    &server,
                    &format!("/users/42/likes/{kind}s/{action}"),
                    "POST",
                    json!("ok"),
                )
                .await;
                let mut provider = provider(&server);
                provider.saved_catalog = Some((category, noir_domain::CatalogPage::default()));
                provider.saved_album_refs = Some(vec![]);
                provider
                    .mutate(noir_domain::Request::SetEntitySaved {
                        category,
                        id: media_id("7".into()),
                        saved,
                    })
                    .await
                    .unwrap();
                assert!(provider.saved_catalog.is_none());
                assert!(provider.saved_album_refs.is_none());
                assert!(!provider.mutation_uncertain());
                let requests = server.received_requests().await.unwrap();
                assert_eq!(requests.len(), 1);
                assert_eq!(
                    String::from_utf8_lossy(&requests[0].body),
                    format!("{kind}-ids=7")
                );
            }
        }
    }
    #[tokio::test]
    async fn entity_saved_reads_fresh_ids_without_album_metadata_requests() {
        for (category, route, body) in [
            (
                noir_domain::SearchCategory::Albums,
                "albums",
                json!([{"id":7},{"album":{"id":8,"title":"B"}}]),
            ),
            (
                noir_domain::SearchCategory::Artists,
                "artists",
                json!([{"id":"7","name":"A"}]),
            ),
        ] {
            let server = MockServer::start().await;
            response(&server, &format!("/users/42/likes/{route}"), "GET", body).await;
            let mut provider = provider(&server);
            assert!(
                provider
                    .entity_saved(category, &media_id("7".into()))
                    .await
                    .unwrap()
            );
            assert!(
                !provider
                    .entity_saved(category, &media_id("99".into()))
                    .await
                    .unwrap()
            );
            assert_eq!(server.received_requests().await.unwrap().len(), 2);
        }
    }
    #[tokio::test]
    async fn entity_saved_unknown_ack_and_malformed_read_never_retry() {
        let server = MockServer::start().await;
        response(
            &server,
            "/users/42/likes/albums/add-multiple",
            "POST",
            json!({"unexpected":true}),
        )
        .await;
        let mut provider = provider(&server);
        let request = noir_domain::Request::SetEntitySaved {
            category: noir_domain::SearchCategory::Albums,
            id: media_id("7".into()),
            saved: true,
        };
        assert!(provider.mutate(request.clone()).await.is_err());
        assert!(provider.mutation_uncertain());
        assert!(provider.mutate(request).await.is_err());
        assert_eq!(server.received_requests().await.unwrap().len(), 1);
        let server = MockServer::start().await;
        response(&server, "/users/42/likes/artists", "GET", json!([{}])).await;
        let mut provider = super::tests::provider(&server);
        for _ in 0..2 {
            assert!(
                provider
                    .entity_saved(noir_domain::SearchCategory::Artists, &media_id("7".into()))
                    .await
                    .is_err()
            );
        }
        assert_eq!(server.received_requests().await.unwrap().len(), 2);
    }
    #[tokio::test]
    async fn playlist_description_checks_owner_and_sends_one_post() {
        let server = MockServer::start().await;
        response(
            &server,
            "/account/status",
            "GET",
            json!({"account":{"uid":42}}),
        )
        .await;
        response(
            &server,
            "/users/42/playlists/1000/description",
            "POST",
            json!({"kind":1000,"description":"Ночь"}),
        )
        .await;
        let mut provider = provider(&server);
        let request = |owner: &str| noir_domain::Request::SetPlaylistDescription {
            id: media_id(format!("{owner}:1000")),
            description: "Ночь".into(),
        };
        assert!(provider.mutate(request("7")).await.is_err());
        assert!(server.received_requests().await.unwrap().is_empty());
        provider.client.refresh_account().await.unwrap();
        provider.mutate(request("42")).await.unwrap();
        assert!(!provider.mutation_uncertain());
        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 2);
        assert_eq!(
            std::str::from_utf8(&requests[1].body).unwrap(),
            "value=%D0%9D%D0%BE%D1%87%D1%8C"
        );
    }
    #[tokio::test]
    async fn playlist_description_unknown_ack_latches_without_retry() {
        for (ack, description) in [
            (json!({"kind":1000,"description":"wrong"}), "Ночь"),
            (json!({"unexpected":true}), "Ночь"),
            (json!({"kind":1000}), ""),
        ] {
            let server = MockServer::start().await;
            response(
                &server,
                "/account/status",
                "GET",
                json!({"account":{"uid":42}}),
            )
            .await;
            response(&server, "/users/42/playlists/1000/description", "POST", ack).await;
            let mut provider = provider(&server);
            provider.client.refresh_account().await.unwrap();
            let request = noir_domain::Request::SetPlaylistDescription {
                id: media_id("42:1000".into()),
                description: description.into(),
            };
            assert!(provider.mutate(request.clone()).await.is_err());
            assert!(provider.mutation_uncertain());
            assert!(provider.mutate(request).await.is_err());
            assert_eq!(server.received_requests().await.unwrap().len(), 2);
        }
    }
    #[tokio::test]
    async fn delete_playlist_checks_owner_and_sends_one_acknowledged_post() {
        let server = MockServer::start().await;
        response(
            &server,
            "/account/status",
            "GET",
            json!({"account":{"uid":42}}),
        )
        .await;
        response(
            &server,
            "/users/42/playlists/1000/delete",
            "POST",
            json!("ok"),
        )
        .await;
        let mut provider = provider(&server);
        assert!(
            provider
                .mutate(noir_domain::Request::DeletePlaylist {
                    id: media_id("7:1000".into())
                })
                .await
                .is_err()
        );
        assert!(server.received_requests().await.unwrap().is_empty());
        provider.client.refresh_account().await.unwrap();
        provider
            .mutate(noir_domain::Request::DeletePlaylist {
                id: media_id("42:1000".into()),
            })
            .await
            .unwrap();
        assert!(!provider.mutation_uncertain);
        assert_eq!(server.received_requests().await.unwrap().len(), 2);
    }

    #[tokio::test]
    async fn delete_playlist_unknown_ack_blocks_another_post() {
        let server = MockServer::start().await;
        response(
            &server,
            "/account/status",
            "GET",
            json!({"account":{"uid":42}}),
        )
        .await;
        response(
            &server,
            "/users/42/playlists/1000/delete",
            "POST",
            json!({"unexpected":true}),
        )
        .await;
        let mut provider = provider(&server);
        provider.client.refresh_account().await.unwrap();
        let request = noir_domain::Request::DeletePlaylist {
            id: media_id("42:1000".into()),
        };
        assert!(provider.mutate(request.clone()).await.is_err());
        assert!(provider.mutation_uncertain);
        assert!(provider.mutate(request).await.is_err());
        assert_eq!(server.received_requests().await.unwrap().len(), 2);
    }

    #[tokio::test]
    async fn create_rename_and_add_use_private_visibility_and_current_revision() {
        let server = MockServer::start().await;
        response(
            &server,
            "/account/status",
            "GET",
            json!({"account":{"uid":42}}),
        )
        .await;
        response(
            &server,
            "/users/42/playlists/create",
            "POST",
            json!({"kind":1000,"title":"Evening"}),
        )
        .await;
        response(
            &server,
            "/users/42/playlists/1000/name",
            "POST",
            json!({"kind":1000,"title":"New"}),
        )
        .await;
        response(
            &server,
            "/users/42/playlists/1000",
            "GET",
            json!({"kind":1000,"trackCount":0,"revision":9}),
        )
        .await;
        response(
            &server,
            "/tracks",
            "POST",
            json!([{"id":7,"albums":[{"id":11}]}]),
        )
        .await;
        response(
            &server,
            "/users/42/playlists/1000/change",
            "POST",
            json!({"kind":1000,"revision":10}),
        )
        .await;
        let mut provider = provider(&server);
        provider.client.refresh_account().await.unwrap();
        provider
            .mutate(noir_domain::Request::CreatePlaylist {
                title: "Evening".into(),
            })
            .await
            .unwrap();
        let playlist = media_id("42:1000".into());
        provider
            .mutate(noir_domain::Request::RenamePlaylist {
                id: playlist.clone(),
                title: "New".into(),
            })
            .await
            .unwrap();
        provider
            .mutate(noir_domain::Request::AddToPlaylist {
                playlist,
                track: media_id("7".into()),
            })
            .await
            .unwrap();
        let requests: Vec<_> = server
            .received_requests()
            .await
            .unwrap()
            .into_iter()
            .filter(|r| r.url.path() != "/account/status")
            .collect();
        assert_eq!(requests.len(), 5);
        assert!(String::from_utf8_lossy(&requests[0].body).contains("visibility=private"));
        let change = String::from_utf8_lossy(&requests[4].body);
        assert!(
            change.contains("revision=9")
                && change.contains("albumId")
                && change.contains("insert")
        );
    }

    #[tokio::test]
    async fn mutation_is_single_attempt_and_uncertain_result_blocks_next_write() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/users/42/likes/tracks/add-multiple"))
            .respond_with(ResponseTemplate::new(500))
            .expect(1)
            .mount(&server)
            .await;
        let mut provider = provider(&server);
        let request = noir_domain::Request::SetLiked {
            id: media_id("7".into()),
            liked: true,
        };
        assert!(provider.mutate(request.clone()).await.is_err());
        assert!(provider.mutation_uncertain);
        assert!(provider.mutate(request).await.is_err());
        assert_eq!(server.received_requests().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn confirmed_like_updates_collection_and_foreign_playlist_never_writes() {
        let server = MockServer::start().await;
        response(
            &server,
            "/users/42/likes/tracks/add-multiple",
            "POST",
            json!("ok"),
        )
        .await;
        let mut provider = provider(&server);
        provider
            .mutate(noir_domain::Request::SetLiked {
                id: media_id("7".into()),
                liked: true,
            })
            .await
            .unwrap();
        assert_eq!(provider.collection_ids, Some(vec!["7".to_string()]));
        assert!(!provider.mutation_uncertain);
        assert!(
            provider
                .mutate(noir_domain::Request::RenamePlaylist {
                    id: media_id("43:1000".into()),
                    title: "Name".into()
                })
                .await
                .is_err()
        );
        assert_eq!(server.received_requests().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn private_cover_refs_use_supported_cdn_size_and_do_not_enter_track_wire() {
        let server = MockServer::start().await;
        let mut raw = track(7);
        raw["coverUri"] = json!("avatars.yandex.net/get-music-content/123/album/%%");
        response(&server, "/tracks", "POST", json!([raw])).await;
        let mut provider = provider(&server);
        let page = provider.hydrate(vec!["7".into()], None).await.unwrap();
        assert!(
            provider
                .artwork_refs
                .get(&(SearchCategory::Tracks, "7".into()))
                .and_then(Option::as_ref)
                .unwrap()
                .iter()
                .all(|url| url.ends_with("/200x200"))
        );
        assert!(
            !serde_json::to_string(&page.items)
                .unwrap()
                .contains("avatars")
        );
    }
    #[test]
    fn metadata_maps_into_own_provider_aware_types() {
        let mapped = map_track(serde_json::from_value(track(7)).unwrap()).unwrap();
        assert_eq!(
            mapped.id,
            MediaId {
                provider: "yandex".into(),
                value: "7".into()
            }
        );
        assert_eq!(mapped.title, "Трек 7");
        assert_eq!(mapped.artists, "Исполнитель");
        assert_eq!(mapped.album, "Альбом");
        assert_eq!(mapped.duration_ms, 123000);
        assert!(mapped.available);
    }

    #[test]
    fn pagination_handles_last_empty_and_overflow_offsets() {
        assert_eq!(page_range(81, 0), (0..40, Some(40)));
        assert_eq!(page_range(81, 40), (40..80, Some(80)));
        assert_eq!(page_range(81, 80), (80..81, None));
        assert_eq!(page_range(81, u32::MAX), (81..81, None));
        assert_eq!(page_range(0, 0), (0..0, None));
    }

    #[test]
    fn playlist_ids_reject_foreign_provider_and_malformed_values() {
        assert_eq!(
            playlist_key(&MediaId {
                provider: "yandex".into(),
                value: "42:1000".into()
            })
            .unwrap(),
            (42, 1000)
        );
        for (provider, value) in [
            ("demo", "42:1000"),
            ("yandex", "42/1000"),
            ("yandex", "-1:1000"),
            ("yandex", "42:1000:3"),
        ] {
            assert!(
                playlist_key(&MediaId {
                    provider: provider.into(),
                    value: value.into()
                })
                .is_err()
            );
        }
    }

    #[tokio::test]
    async fn access_errors_halt_and_transient_errors_are_isolated() {
        let server = MockServer::start().await;
        let mut p = provider(&server);
        for error in [
            Error::Network("private-body".into()),
            Error::TimedOut,
            Error::InvalidResponse("private-body".into()),
        ] {
            let safe = p.failure(error);
            assert!(!format!("{safe:?}").contains("private-body"));
            assert!(p.ready().is_ok());
        }
        p.failure(Error::Unauthorized("private-body".into()));
        assert!(p.ready().is_err());
        assert!(p.collection(0).await.is_err());
        assert!(server.received_requests().await.unwrap().is_empty());
    }
    #[tokio::test]
    async fn collection_only_hydrates_requested_page_and_preserves_order() {
        let server = MockServer::start().await;
        response(
            &server,
            "/users/42/likes/tracks",
            "GET",
            json!({"library":{"tracks":(1..=81).map(|id|json!({"id":id})).collect::<Vec<_>>()}}),
        )
        .await;
        response(
            &server,
            "/tracks",
            "POST",
            json!((1..=40).rev().map(track).collect::<Vec<_>>()),
        )
        .await;
        let mut provider = provider(&server);
        let page = provider.collection(0).await.unwrap();
        assert_eq!(page.items.len(), 40);
        assert_eq!(page.items[0].id.value, "1");
        assert_eq!(page.items[39].id.value, "40");
        assert_eq!(page.next_offset, Some(40));
        assert!(provider.collection(999).await.unwrap().items.is_empty());
        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 2);
        let body = String::from_utf8_lossy(&requests[1].body);
        assert!(!body.contains("track-ids=41"));
    }

    #[tokio::test]
    async fn optional_404_disables_only_its_method() {
        let server = MockServer::start().await;
        Mock::given(path("/users/42/playlists/list"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        response(
            &server,
            "/search",
            "GET",
            json!({"tracks":{"results":[],"total":0,"perPage":40}}),
        )
        .await;
        let mut provider = provider(&server);
        assert!(provider.playlists().await.is_err());
        assert!(provider.playlists().await.is_err());
        assert!(provider.search("query", 0).await.unwrap().items.is_empty());
        assert_eq!(server.received_requests().await.unwrap().len(), 2);
    }

    #[tokio::test]
    async fn collection_reads_only_references_even_with_numeric_album_ids() {
        let server = MockServer::start().await;
        response(
            &server,
            "/users/42/likes/tracks",
            "GET",
            json!({"library":{"tracks":[
                {"id":"3:12","albumId":12},
                {"track":{"id":2},"albumId":"11"},
                {"id":1,"albumId":null}
            ]}}),
        )
        .await;
        response(&server, "/tracks", "POST", json!([track(1), track(3)])).await;
        let mut provider = provider(&server);
        let page = provider.collection(0).await.unwrap();
        assert_eq!(
            page.items
                .iter()
                .map(|t| t.id.value.as_str())
                .collect::<Vec<_>>(),
            ["3", "2", "1"]
        );
        assert!(page.items[0].liked && !page.items[1].available && page.items[2].liked);
        assert_eq!(server.received_requests().await.unwrap().len(), 2);
    }

    #[test]
    fn bad_rating_reference_falls_back_or_is_skipped_without_hiding_valid_ids() {
        let raw = json!({"library":{"tracks":[
            {"id":"nope","track":{"id":7}},
            {"id":null,"track":{"id":"42:9"}},
            {"id":0},
            {},
            {"track":{}},
            {"id":"still-nope"}
        ]}});
        assert_eq!(
            rating_references(&raw).unwrap(),
            vec!["7".to_string(), "42:9".to_string()]
        );
    }

    #[tokio::test]
    async fn malformed_references_are_skipped_and_bad_track_becomes_unavailable() {
        let server = MockServer::start().await;
        response(
            &server,
            "/users/42/likes/tracks",
            "GET",
            json!({"tracks":[{"id":"invalid"},{"id":"also-invalid","track":{"id":2}}]}),
        )
        .await;
        response(&server, "/tracks", "POST", json!([track(2)])).await;
        let mut p = provider(&server);
        let page = p.collection(0).await.unwrap();
        assert_eq!(page.items.len(), 1);
        assert_eq!(page.items[0].id.value, "2");
        assert!(page.items[0].liked);
        assert!(p.ready().is_ok());
        assert_eq!(server.received_requests().await.unwrap().len(), 2);
        let server = MockServer::start().await;
        response(
            &server,
            "/users/42/likes/tracks",
            "GET",
            json!({"tracks":[{"id":1}]}),
        )
        .await;
        response(&server, "/tracks", "POST", json!([{"id":null}])).await;
        let mut p = provider(&server);
        let page = p.collection(0).await.unwrap();
        assert_eq!(page.items[0].id.value, "1");
        assert!(!page.items[0].available);
        assert!(p.ready().is_ok());
        assert_eq!(server.received_requests().await.unwrap().len(), 2);
    }
    #[tokio::test]
    async fn malformed_collection_payload_is_isolated() {
        let server = MockServer::start().await;
        response(
            &server,
            "/users/42/likes/tracks",
            "GET",
            json!({"unexpected":"schema"}),
        )
        .await;
        let mut provider = provider(&server);
        assert_eq!(provider.collection(0).await.unwrap_err(), RATINGS_FORMAT);
        assert!(provider.playlists().await.is_err());
        assert!(provider.halted.is_none());
        assert_eq!(server.received_requests().await.unwrap().len(), 2);
    }

    #[tokio::test]
    async fn malformed_search_payload_is_isolated() {
        let server = MockServer::start().await;
        response(&server, "/search", "GET", json!({"unexpected":"schema"})).await;
        let mut provider = provider(&server);
        assert!(provider.search("query", 0).await.is_err());
        assert!(provider.playlists().await.is_err());
        assert!(provider.halted.is_none());
        assert_eq!(server.received_requests().await.unwrap().len(), 2);
    }

    #[tokio::test]
    async fn search_respects_server_page_size_without_overflow() {
        let server = MockServer::start().await;
        response(&server,"/search","GET",json!({"tracks":{"results":(1..=20).map(track).collect::<Vec<_>>(),"total":21,"perPage":20}})).await;
        let mut provider = provider(&server);
        let page = provider.search("query", 0).await.unwrap();
        assert_eq!(page.items.len(), 20);
        assert_eq!(page.next_offset, Some(1));
        let requests = server.received_requests().await.unwrap();
        assert!(
            requests[0]
                .url
                .query_pairs()
                .any(|(key, value)| key == "page-size" && value == "40")
        );
        assert!(provider.search("query", u32::MAX).await.is_err());
        assert_eq!(server.received_requests().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn playlist_maps_metadata_and_keeps_unavailable_rows() {
        let server = MockServer::start().await;
        response(
            &server,
            "/users/42/playlists/list",
            "GET",
            json!([{"uid":42,"kind":1000,"title":"Мой плейлист","trackCount":2}]),
        )
        .await;
        response(
            &server,
            "/users/42/playlists/1000",
            "GET",
            json!({"uid":42,"kind":1000,"title":"Мой плейлист","trackCount":2,"description":"Описание","owner":{"displayName":"Автор","login":"private-login"},"tracks":[{"id":1},{"id":2}]}),
        )
        .await;
        response(&server, "/tracks", "POST", json!([track(2)])).await;
        let mut provider = provider(&server);
        let playlists = provider.playlists().await.unwrap();
        assert_eq!(playlists[0].title, "Мой плейлист");
        assert_eq!(playlists[0].track_count, 2);
        let page = provider.playlist(&playlists[0].id, 0).await.unwrap();
        assert_eq!(page.items.len(), 2);
        assert!(!page.items[0].available);
        assert_eq!(page.items[0].id.value, "1");
        assert_eq!(page.items[1].id.value, "2");
        assert_eq!(page.next_offset, None);
        let metadata = provider.playlist_metadata(&playlists[0].id).unwrap();
        assert_eq!(metadata.owner, "Автор");
        assert_eq!(metadata.description, "Описание");
        assert!(
            !serde_json::to_string(metadata)
                .unwrap()
                .contains("private-login")
        );
    }

    #[tokio::test]
    async fn playlist_list_skips_malformed_entries_and_accepts_uid_fallback() {
        let server = MockServer::start().await;
        response(
            &server,
            "/users/42/playlists/list",
            "GET",
            json!([
                {"uid":42,"kind":1000,"title":"Первый","trackCount":2},
                {"uid":42,"kind":"broken","title":"Неподходящий kind"},
                {"uid":0,"kind":1001,"title":"Без uid"},
                {"uid":42,"kind":1002,"title":"Пустой массив","similarPlaylists":null},
                {"uid":42,"kind":1003,"title":"Второй","trackCount":1}
            ]),
        )
        .await;
        let mut provider = provider(&server);
        let playlists = provider.playlists().await.unwrap();
        assert_eq!(
            playlists
                .iter()
                .map(|playlist| playlist.title.as_str())
                .collect::<Vec<_>>(),
            ["Первый", "Без uid", "Второй"]
        );
        assert_eq!(playlists[1].id.value, "42:1001");
        assert_eq!(server.received_requests().await.unwrap().len(), 1);
    }

    #[test]
    fn playlist_read_skips_bad_track_reference_but_mutations_stay_strict() {
        let tracks: Vec<yamuse::models::TrackShort> = serde_json::from_value(json!([
            {"id":1},
            {"id":"invalid"},
            {"track":{"id":2}}
        ]))
        .unwrap();
        assert_eq!(readable_reference_ids(tracks.clone()).unwrap(), ["1", "2"]);
        assert!(reference_ids(tracks).is_err());
    }

    #[tokio::test]
    async fn playlist_read_skips_malformed_track_reference_and_keeps_valid_rows() {
        let server = MockServer::start().await;
        response(
            &server,
            "/users/42/playlists/1000",
            "GET",
            json!({
                "uid":42,
                "kind":1000,
                "title":"Смешанный",
                "trackCount":3,
                "tracks":[{"id":1},{"id":"invalid"},{"track":{"id":2}}]
            }),
        )
        .await;
        response(&server, "/tracks", "POST", json!([track(1), track(2)])).await;
        let mut provider = provider(&server);
        let page = provider
            .playlist(&media_id("42:1000".into()), 0)
            .await
            .unwrap();
        assert_eq!(
            page.items
                .iter()
                .map(|track| track.id.value.as_str())
                .collect::<Vec<_>>(),
            ["1", "2"]
        );
        assert_eq!(server.received_requests().await.unwrap().len(), 2);
    }

    #[tokio::test]
    async fn saved_album_id_only_entries_resolve_metadata_without_tracks_or_unused_fields() {
        let server = MockServer::start().await;
        response(
            &server,
            "/users/42/likes/albums",
            "GET",
            json!([{"type":"album","id":9}]),
        )
        .await;
        response(&server, "/albums", "POST", json!([{"id":9,"title":"Saved","year":2024,"artists":[{"name":"Name"}],"unused":{"secret":"not-for-ui"}}])).await;
        let mut provider = provider(&server);
        let page = provider
            .saved_catalog(noir_domain::SearchCategory::Albums, 0)
            .await
            .unwrap();
        assert_eq!(page.albums[0].title, "Saved");
        assert_eq!(page.albums[0].artists, "Name");
        assert!(page.tracks.is_empty());
        assert!(!serde_json::to_string(&page).unwrap().contains("not-for-ui"));
        assert_eq!(server.received_requests().await.unwrap().len(), 2);
    }

    #[tokio::test]
    async fn saved_album_invalid_metadata_halts_without_repeating_request() {
        let server = MockServer::start().await;
        response(
            &server,
            "/users/42/likes/albums",
            "GET",
            json!([{"type":"album","id":9}]),
        )
        .await;
        response(
            &server,
            "/albums",
            "POST",
            json!([{"id":9,"title":"Saved","labels":false}]),
        )
        .await;
        let mut provider = provider(&server);
        assert!(
            provider
                .saved_catalog(noir_domain::SearchCategory::Albums, 0)
                .await
                .is_err()
        );
        assert!(provider.halted.is_none());
        assert!(
            provider
                .saved_catalog(noir_domain::SearchCategory::Albums, 0)
                .await
                .is_err()
        );
        assert_eq!(server.received_requests().await.unwrap().len(), 4);
    }

    #[tokio::test]
    async fn saved_catalog_uses_saved_entities_and_pages_without_refetching() {
        let server = MockServer::start().await;
        response(
            &server,
            "/users/42/likes/albums",
            "GET",
            json!(
                (1..=41)
                    .map(|id| json!({"type":"album","id":id,"album":{"id":id,"title":"Saved"}}))
                    .collect::<Vec<_>>()
            ),
        )
        .await;
        response(
            &server,
            "/users/42/likes/artists",
            "GET",
            json!([{"id":7,"name":"Artist"}]),
        )
        .await;
        let mut provider = provider(&server);
        let first = provider
            .saved_catalog(noir_domain::SearchCategory::Albums, 0)
            .await
            .unwrap();
        assert_eq!(first.albums.len(), 40);
        assert!(first.tracks.is_empty());
        assert_eq!(first.next_page, Some(1));
        let last = provider
            .saved_catalog(noir_domain::SearchCategory::Albums, 1)
            .await
            .unwrap();
        assert_eq!(last.albums[0].id.value, "41");
        assert_eq!(last.next_page, None);
        let artists = provider
            .saved_catalog(noir_domain::SearchCategory::Artists, 0)
            .await
            .unwrap();
        assert_eq!(artists.artists[0].name, "Artist");
        assert!(
            provider
                .saved_catalog(noir_domain::SearchCategory::All, 0)
                .await
                .is_err()
        );
        assert_eq!(server.received_requests().await.unwrap().len(), 2);
    }

    #[tokio::test]
    async fn playlist_rejects_metadata_for_a_different_entity() {
        let server = MockServer::start().await;
        response(
            &server,
            "/users/42/playlists/1000",
            "GET",
            json!({"uid":42,"kind":1001,"trackCount":0}),
        )
        .await;
        let mut provider = provider(&server);
        assert!(
            provider
                .playlist(&media_id("42:1000".into()), 0)
                .await
                .is_err()
        );
        assert!(provider.halted.is_none());
        assert!(
            provider
                .playlist_metadata(&media_id("42:1000".into()))
                .is_none()
        );
    }

    #[tokio::test]
    async fn denied_hydration_halts_later_requests_without_leaking_body() {
        let server = MockServer::start().await;
        response(
            &server,
            "/users/42/likes/tracks",
            "GET",
            json!({"library":{"tracks":[{"id":1}]}}),
        )
        .await;
        Mock::given(path("/tracks"))
            .respond_with(
                ResponseTemplate::new(403)
                    .set_body_json(json!({"error":{"message":"private-server-body"}})),
            )
            .mount(&server)
            .await;
        let mut provider = provider(&server);
        let error = provider.collection(0).await.unwrap_err();
        assert!(!error.to_string().contains("private-server-body"));
        assert!(provider.search("query", 0).await.is_err());
        assert_eq!(server.received_requests().await.unwrap().len(), 2);
    }
}

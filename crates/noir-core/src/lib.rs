mod account;
mod artwork;
mod audio;
mod listening;
pub mod lyrics;
mod queue;
mod smtc;
mod storage;
use interprocess::local_socket::tokio::prelude::*;
use noir_domain::{
    MediaId, MusicProvider, Page, Playlist, ProviderError, Request, SearchCategory, Snapshot, Track,
};
use noir_yandex::YandexProvider;
use std::{path::PathBuf, sync::Arc, time::Duration};
use tokio::sync::{Mutex, Semaphore};

struct State {
    settings: storage::Settings,
    snapshot: Snapshot,
    artwork_cache: Arc<std::sync::Mutex<artwork::Cache>>,
    provider: Option<YandexProvider>,
    attempted: bool,
    demo: bool,
}
impl State {
    async fn provider(&mut self) -> Result<&mut YandexProvider, ProviderError> {
        if !self.attempted {
            self.attempted = true;
            let token = active_token()
                .map_err(|_| ProviderError("Не удалось прочитать защищённый вход Windows."))?
                .ok_or(ProviderError(
                    "Войдите в Яндекс Музыку в разделе «Настройки».",
                ))?;
            match YandexProvider::connect(&token).await {
                Ok(provider) => self.provider = Some(provider),
                Err(error) => {
                    if error.0.starts_with("Сеть:") || error.0.starts_with("HTTP 5xx") {
                        self.attempted = false;
                    }
                    return Err(error);
                }
            }
        }
        self.provider.as_mut().ok_or(ProviderError(
            "Сеанс API остановлен. Перезапустите Core после устранения ошибки.",
        ))
    }
    async fn load_artwork(
        &mut self,
        id: MediaId,
        category: SearchCategory,
    ) -> Result<(), ProviderError> {
        let cache = self.artwork_cache.clone();
        let lookup = id.clone();
        let cached =
            tokio::task::spawn_blocking(move || cache.lock().unwrap().get(&lookup, category))
                .await
                .map_err(|_| ProviderError("Кеш обложек недоступен."))??;
        if let Some(art) = cached {
            self.snapshot.artwork = Some(art);
        } else if !self.demo {
            let bytes = self.provider().await?.artwork(&id, category).await?;
            if let Some(bytes) = bytes {
                let cache = self.artwork_cache.clone();
                self.snapshot.artwork = Some(
                    tokio::task::spawn_blocking(move || {
                        let png = artwork::decode(bytes, category)?;
                        cache.lock().unwrap().store(&id, category, &png)
                    })
                    .await
                    .map_err(|_| ProviderError("Не удалось обработать обложку."))??,
                );
            }
        }
        Ok(())
    }
    async fn dispatch(&mut self, request: Request) -> Snapshot {
        let cache_key = match &request {
            Request::Home => Some("home-recommendations".to_owned()),
            Request::Collection { offset } if *offset < 10000 => {
                Some(format!("collection-page-{offset}"))
            }
            Request::Playlists => Some("library-playlists".to_owned()),
            _ => None,
        };
        self.snapshot.artwork = None;
        self.snapshot.listening_enabled = Some(self.settings.listening_enabled());
        self.snapshot.listening_rows.clear();
        self.snapshot.wave_options_supported = !self.demo;
        self.snapshot.wave_options = None;
        self.snapshot.track_rating = None;
        self.snapshot.failed = Some(false);
        self.snapshot.playlist_delete_supported = !self.demo;
        self.snapshot.playlist_description_supported = !self.demo;
        self.snapshot.saved_catalog_supported = !self.demo;
        self.snapshot.catalog_artwork_supported = !self.demo;
        self.snapshot.playlist_bulk_add_supported = !self.demo;
        self.snapshot.playlist_bulk_remove_supported = !self.demo;
        self.snapshot.playlist_move_supported = !self.demo;
        self.snapshot.entity_saved_supported = !self.demo;
        self.snapshot.playlist_revision = None;
        let saving_wave = matches!(request, Request::SetWaveOptions { .. });
        if let Err(error) = self.apply(request).await {
            self.snapshot.failed = Some(true);
            self.snapshot.status = error.to_string();
            if let Some(key) = &cache_key
                && let Some(data) = self.settings.get(key).filter(|s| s.len() <= 512 * 1024)
                && let Ok((tracks, playlists, next)) =
                    serde_json::from_str::<(Vec<Track>, Vec<Playlist>, Option<u32>)>(&data)
            {
                self.snapshot.tracks = tracks;
                self.snapshot.playlists = playlists;
                self.snapshot.next_offset = next;
                self.snapshot.failed = Some(false);
                self.snapshot.status =
                    format!("Сохранённая копия · обновление не удалось: {error}");
            }
            tracing::warn!("operation_failed");
        } else if let Some(key) = cache_key {
            let data = serde_json::to_string(&(
                &self.snapshot.tracks,
                &self.snapshot.playlists,
                self.snapshot.next_offset,
            ));
            if let Ok(data) = data
                && data.len() <= 512 * 1024
            {
                let _ = self.settings.set(&key, &data);
            }
        }
        self.snapshot.search_history = self.settings.search_history();
        self.snapshot.mutation_uncertain = self
            .provider
            .as_ref()
            .is_some_and(YandexProvider::mutation_uncertain);
        if !saving_wave && self.snapshot.failed == Some(true) && self.snapshot.mutation_uncertain {
            self.snapshot.status = "Результат изменения не подтверждён. Проверьте библиотеку; повторные изменения заблокированы до перезапуска Core.".into();
        }
        self.snapshot.clone()
    }
    async fn load_entity_saved(&mut self, category: noir_domain::SearchCategory, id: &MediaId) {
        let result = match self.provider().await {
            Ok(provider) => provider.entity_saved(category, id).await,
            Err(error) => Err(error),
        };
        match result {
            Ok(saved) => {
                self.snapshot.entity_saved = Some(noir_domain::EntitySavedState {
                    category,
                    id: id.clone(),
                    saved,
                })
            }
            Err(error) => {
                self.snapshot.status = format!(
                    "{} Состояние сохранения недоступно: {error}",
                    self.snapshot.status
                )
            }
        }
    }
    async fn apply(&mut self, request: Request) -> Result<(), ProviderError> {
        match request {
            Request::SavedCatalog { category, page } => {
                Request::SavedCatalog { category, page }.validate()?;
                self.snapshot.tracks.clear();
                self.snapshot.playlists.clear();
                self.snapshot.catalog = None;
                self.snapshot.next_offset = None;
                let result = if self.demo {
                    noir_domain::CatalogPage::default()
                } else {
                    self.provider().await?.saved_catalog(category, page).await?
                };
                self.snapshot.next_offset = result.next_page;
                self.snapshot.catalog = Some(result);
                self.snapshot.status = "Сохранённый каталог загружен.".into();
            }
            Request::BeginLogin
            | Request::Logout
            | Request::CancelLogin { .. }
            | Request::CheckLogin { .. } => return Err(ProviderError("Команда входа вне сеанса.")),
            Request::SearchHistory => {}
            Request::ClearSearchHistory => {
                self.settings
                    .clear_search_history()
                    .map_err(|_| ProviderError("Не удалось очистить историю поиска."))?;
            }
            Request::SearchCatalog {
                query,
                category,
                page,
            } => {
                Request::SearchCatalog {
                    query: query.clone(),
                    category,
                    page,
                }
                .validate()?;
                self.snapshot.tracks.clear();
                self.snapshot.playlists.clear();
                self.snapshot.catalog = None;
                self.snapshot.next_offset = None;
                let result = if self.demo {
                    noir_domain::CatalogPage::default()
                } else {
                    self.provider()
                        .await?
                        .search_catalog(&query, category, page)
                        .await?
                };
                self.snapshot.tracks = result.tracks.clone();
                self.snapshot.next_offset = result.next_page;
                self.snapshot.catalog = Some(result);
                if page == 0 {
                    self.settings
                        .record_search(&query)
                        .map_err(|_| ProviderError("Не удалось сохранить историю поиска."))?;
                }
                self.snapshot.status = "Поиск завершён.".into();
            }
            Request::Album { id, offset } => {
                self.snapshot.entity_saved = None;
                self.snapshot.catalog = None;
                self.snapshot.tracks.clear();
                self.snapshot.playlists.clear();
                self.snapshot.next_offset = None;
                let (album, page) = self.provider().await?.album_page(&id, offset).await?;
                self.snapshot.entity_title = album.title;
                self.snapshot.entity_subtitle = format!(
                    "{} · {} · {} треков",
                    album.artists,
                    album.year.map_or(String::new(), |y| y.to_string()),
                    album.track_count
                );
                self.snapshot.tracks = page.items;
                self.snapshot.next_offset = page.next_offset;
                self.snapshot.status = album.description;
                if offset == 0 {
                    self.load_entity_saved(noir_domain::SearchCategory::Albums, &id)
                        .await;
                }
            }
            Request::Artist { id } => {
                self.snapshot.entity_saved = None;
                self.snapshot.catalog = None;
                self.snapshot.tracks.clear();
                self.snapshot.playlists.clear();
                self.snapshot.next_offset = None;
                let result = self.provider().await?.artist_page(&id).await?;
                let artist = result
                    .artists
                    .first()
                    .ok_or(ProviderError("Исполнитель не найден."))?;
                self.snapshot.entity_title = artist.name.clone();
                self.snapshot.entity_subtitle = artist.description.clone();
                self.snapshot.tracks = result.tracks.clone();
                self.snapshot.catalog = Some(result);
                self.snapshot.status = "Популярные треки и альбомы исполнителя.".into();
                self.load_entity_saved(noir_domain::SearchCategory::Artists, &id)
                    .await;
            }
            Request::EqualizerPresets => {
                self.snapshot.equalizer_presets = self.settings.equalizer_presets();
            }
            Request::SaveEqualizerPreset { name, settings } => {
                Request::SaveEqualizerPreset {
                    name: name.clone(),
                    settings: settings.clone(),
                }
                .validate()?;
                self.settings
                    .save_equalizer_preset(name.trim(), settings)
                    .map_err(|_| {
                        ProviderError(
                            "Не удалось сохранить пресет (до 32 пользовательских пресетов).",
                        )
                    })?;
                self.snapshot.equalizer_presets = self.settings.equalizer_presets();
            }
            Request::WaveOptions if !self.demo => {
                self.snapshot.wave_options = Some(self.provider().await?.wave_options().await?);
            }
            Request::TrackRating { id } if !self.demo => {
                self.snapshot.track_rating = Some(self.provider().await?.track_rating(&id).await?);
            }
            Request::WaveOptions | Request::TrackRating { .. } => {
                return Err(ProviderError("Недоступно в demo."));
            }
            mutation @ (Request::SetWaveOptions { .. }
            | Request::SetDisliked { .. }
            | Request::SetLiked { .. }
            | Request::SetEntitySaved { .. }
            | Request::CreatePlaylist { .. }
            | Request::DeletePlaylist { .. }
            | Request::RenamePlaylist { .. }
            | Request::SetPlaylistDescription { .. }
            | Request::AddToPlaylist { .. }
            | Request::AddTracksToPlaylist { .. }
            | Request::RemovePlaylistEntries { .. }
            | Request::MovePlaylistEntry { .. }
            | Request::RemoveFromPlaylist { .. }) => {
                mutation.validate()?;
                if self.demo {
                    return Err(ProviderError("Изменения недоступны в demo."));
                }
                self.provider().await?.mutate(mutation).await?;
                self.snapshot.status = "Изменение подтверждено Яндекс Музыкой.".into();
            }
            Request::Home => {
                self.snapshot.tracks = if self.demo {
                    demo_page(&Request::Collection { offset: 0 }).items
                } else {
                    self.provider().await?.recommendations().await?
                };
                self.snapshot.catalog = None;
                self.snapshot.playlists.clear();
                self.snapshot.next_offset = None;
                self.snapshot.status = "Персональные рекомендации Яндекс Музыки.".into();
            }
            Request::Discovery { kind, offset } => {
                if self.demo {
                    return Err(ProviderError("Рекомендации Яндекса доступны после входа."));
                }
                let page = self.provider().await?.discovery(kind, offset).await?;
                self.snapshot.tracks = page.tracks.clone();
                self.snapshot.next_offset = page.next_page;
                self.snapshot.playlists.clear();
                self.snapshot.catalog = Some(page);
                self.snapshot.status = "Данные Яндекс Музыки загружены.".into();
            }
            Request::Listening {
                period,
                query,
                offset,
            } => {
                self.snapshot.tracks.clear();
                self.snapshot.catalog = None;
                self.snapshot.next_offset = None;
                self.snapshot.playlists = self.settings.recent_playlists();
                self.snapshot.status = "История и статистика хранятся на этом устройстве.".into();
                self.settings
                    .listening(&mut self.snapshot, period, &query, offset)
                    .map_err(|_| ProviderError("Не удалось прочитать локальную историю."))?;
            }
            Request::Snapshot => {}
            Request::ArtworkCategory => {
                self.artwork_cache.lock().unwrap().begin_category();
            }
            Request::Artwork { id } => {
                Request::Artwork { id: id.clone() }.validate()?;
                self.load_artwork(id, SearchCategory::Tracks).await?;
            }
            Request::ArtworkEntity { category, id } => {
                Request::ArtworkEntity {
                    category,
                    id: id.clone(),
                }
                .validate()?;
                self.load_artwork(id, category).await?;
            }
            Request::PlayTrack { .. }
            | Request::PlayTunedWave { .. }
            | Request::PlayWaveWithFeedback
            | Request::PlayWave
            | Request::PlayQueue { .. }
            | Request::Next
            | Request::Previous
            | Request::OpenLocal { .. }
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
            | Request::WatchWaveMeter
            | Request::WatchWaveSpectrum
            | Request::WatchPlayback
            | Request::PlaybackSnapshot
            | Request::OutputDevices
            | Request::SetOutput { .. } => {
                return Err(ProviderError(
                    "Локальное воспроизведение ещё не подключено.",
                ));
            }
            Request::SetTheme { theme } => {
                self.settings
                    .set_theme(&theme)
                    .map_err(|_| ProviderError("Не удалось сохранить тему."))?;
                self.snapshot.theme = theme;
            }
            Request::SetReducedMotion { enabled } => {
                self.settings
                    .set_reduced_motion(enabled)
                    .map_err(|_| ProviderError("Не удалось сохранить настройку анимаций."))?;
                self.snapshot.reduced_motion = enabled;
            }
            Request::SetLocalPin { pin, pinned } => {
                self.settings.set_local_pin(&pin, pinned).map_err(|_| {
                    ProviderError("Не удалось изменить локальные закрепления (до 128).")
                })?;
                self.snapshot.local_pins = self
                    .settings
                    .local_pins()
                    .map_err(|_| ProviderError("Не удалось прочитать локальные закрепления."))?;
            }
            Request::SetSidebar { collapsed } => {
                self.settings
                    .set_collapsed(collapsed)
                    .map_err(|_| ProviderError("Не удалось сохранить вид панели."))?;
                self.snapshot.sidebar_collapsed = collapsed;
            }
            Request::Playlists => {
                self.snapshot.catalog = None;
                self.snapshot.tracks.clear();
                self.snapshot.next_offset = None;
                self.snapshot.playlists = if self.demo {
                    vec![]
                } else {
                    self.provider().await?.playlists().await?
                };
                self.snapshot.status = if self.demo {
                    "Тестовый провайдер: плейлистов нет."
                } else {
                    "Плейлисты загружены."
                }
                .into();
            }
            Request::SearchPlaylists { query, page } => {
                self.snapshot.catalog = None;
                self.snapshot.tracks.clear();
                self.snapshot.playlists.clear();
                self.snapshot.next_offset = None;
                if self.demo {
                    self.snapshot.status = "Тестовый провайдер: результаты отсутствуют.".into();
                } else {
                    let result = self
                        .provider()
                        .await?
                        .search_playlists(&query, page)
                        .await?;
                    self.snapshot.playlists = result.items;
                    self.snapshot.next_offset = result.next_offset;
                    self.snapshot.status = "Поиск плейлистов завершён.".into();
                }
            }
            request => {
                self.snapshot.catalog = None;
                self.snapshot.tracks.clear();
                self.snapshot.playlists.clear();
                self.snapshot.next_offset = None;
                let page = if self.demo {
                    demo_page(&request)
                } else {
                    let provider = self.provider().await?;
                    match request {
                        Request::Collection { offset } => provider.collection(offset).await?,
                        Request::Search { query, page } => {
                            if query.trim().is_empty()
                                || query.len() > 1024
                                || query.chars().count() > 256
                            {
                                return Err(ProviderError(
                                    "Введите от 1 до 256 символов для поиска.",
                                ));
                            }
                            provider.search(query.trim(), page).await?
                        }
                        Request::Playlist { id, offset } => {
                            let page = provider.playlist(&id, offset).await?;
                            let metadata = provider
                                .playlist_metadata(&id)
                                .cloned()
                                .ok_or(ProviderError("Нет метаданных плейлиста."))?;
                            if offset == 0
                                && self
                                    .settings
                                    .remember_playlist(&id, &metadata.title)
                                    .is_err()
                            {
                                tracing::warn!("recent_playlist_write_failed");
                            }
                            self.snapshot.entity_title = metadata.title;
                            self.snapshot.playlist_revision = metadata.revision;
                            self.snapshot.playlist_description = metadata.description.clone();
                            self.snapshot.entity_subtitle = [
                                metadata.owner,
                                format!("{} треков", metadata.track_count),
                                metadata.description,
                            ]
                            .into_iter()
                            .filter(|s| !s.is_empty())
                            .collect::<Vec<_>>()
                            .join(" · ");
                            page
                        }
                        _ => unreachable!(),
                    }
                };
                self.snapshot.tracks = page.items;
                self.snapshot.next_offset = page.next_offset;
                self.snapshot.status = if self.demo {
                    "Тестовые данные библиотеки, без аудио."
                } else {
                    "Данные Яндекс Музыки загружены."
                }
                .into();
            }
        }
        Ok(())
    }
}

fn demo_page(request: &Request) -> Page<Track> {
    let rows = vec![Track {
        id: MediaId {
            provider: "demo".into(),
            value: "1".into(),
        },
        title: "Орбита · тестовый трек".into(),
        artists: "Тестовый провайдер Noir Flow".into(),
        album: "Демонстрационные данные · без аудио".into(),
        duration_ms: 184000,
        available: false,
        liked: false,
        added_at: None,
    }];
    let items = match request {
        Request::Collection { offset: 0 } => rows,
        Request::Search { query, page: 0 } => rows
            .into_iter()
            .filter(|t| t.title.to_lowercase().contains(&query.to_lowercase()))
            .collect(),
        _ => vec![],
    };
    Page {
        items,
        next_offset: None,
    }
}

#[tokio::main(flavor = "current_thread")]
pub async fn run_cli() {
    tracing_subscriber::fmt()
        .with_ansi(false)
        .without_time()
        .with_target(false)
        .try_init()
        .ok();
    if run().await.is_err() {
        tracing::error!(
            "core_stopped: запуск Core невозможен; проверьте наличие другого экземпляра и доступ к хранилищу"
        );
        if !noir_ipc::is_embedded() {
            std::process::exit(1);
        }
    }
}
static PROFILE: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();

fn active_token() -> Result<Option<String>, noir_windows::StoreError> {
    let current = noir_windows::TokenStore::yandex()?.session()?;
    if current.as_ref().map(|(profile, _)| profile) != PROFILE.get().and_then(Option::as_ref) {
        return Err(noir_windows::StoreError);
    }
    Ok(current.map(|(_, token)| token))
}

fn resolve_data_directory(
    explicit: Option<PathBuf>,
    exe_dir: Option<&std::path::Path>,
    local_app_data: Option<&std::ffi::OsStr>,
) -> PathBuf {
    if let Some(path) = explicit {
        return path;
    }
    if let Some(directory) = exe_dir
        && directory.join("portable.flag").is_file()
    {
        return directory.join("Data");
    }
    PathBuf::from(local_app_data.unwrap_or_default()).join("NoirFlow")
}

async fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut demo = false;
    let mut data_dir = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--demo" => demo = true,
            "--data-dir" => data_dir = Some(PathBuf::from(args.next().ok_or("missing directory")?)),
            "--wave" | "--smoke" => {}
            _ => return Err("unknown argument".into()),
        }
    }
    if demo {
        noir_ipc::use_demo_pipe();
    }
    let listener = noir_ipc::listen()?;
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(std::path::Path::to_path_buf));
    let local_app_data = std::env::var_os("LOCALAPPDATA");
    let directory = resolve_data_directory(data_dir, exe_dir.as_deref(), local_app_data.as_deref());
    let profile = if demo {
        None
    } else {
        noir_windows::TokenStore::yandex()?
            .session()?
            .map(|(profile, _)| profile)
    };
    let signed_in = (!demo).then_some(profile.is_some());
    let directory = match profile.as_deref() {
        Some("") => directory,
        Some(id) => directory.join("profiles").join(id),
        None if demo => directory,
        None => directory.join("signed-out"),
    };
    let _ = PROFILE.set(profile);
    std::fs::create_dir_all(&directory)?;
    let database = directory.join(if demo { "demo.sqlite3" } else { "noir.sqlite3" });
    let settings = storage::Settings::from_connection(rusqlite::Connection::open(&database)?)?;
    let audio_settings =
        storage::Settings::from_connection(rusqlite::Connection::open(&database)?)?;
    let snapshot = Snapshot {
        source: if demo {
            "Тестовый провайдер · вымышленные данные"
        } else {
            "Яндекс Музыка"
        }
        .into(),
        signed_in,
        theme: settings.theme(),
        sidebar_collapsed: settings.collapsed(),
        reduced_motion: settings.reduced_motion(),
        local_pins_supported: true,
        local_pins: settings.local_pins()?,
        status: "Готов к загрузке коллекции.".into(),
        ..Default::default()
    };
    let state = Arc::new(Mutex::new(State {
        settings,
        snapshot,
        artwork_cache: Arc::new(std::sync::Mutex::new(artwork::Cache::new(
            directory.join("covers-v1"),
        ))),
        provider: None,
        attempted: false,
        demo,
    }));
    let audio = Arc::new(audio::AudioOwner::start(demo, Some(audio_settings))?);
    let login = Arc::new(Mutex::new(None));
    let boundary = Arc::new(tokio::sync::RwLock::new(()));
    if !demo {
        smtc::start(&audio, directory.join("covers-v1"), boundary.clone());
    }
    let slots = Arc::new(Semaphore::new(8));
    let provider_slots = Arc::new(Semaphore::new(4));
    let event_slots = Arc::new(Semaphore::new(2));
    let meter_slots = Arc::new(Semaphore::new(2));
    tracing::info!("core_ready");
    loop {
        let mut connection = listener.accept().await?;
        // Wait for a slot instead of dropping an accepted request on a wave burst:
        // closing the pipe here makes the client report a false disconnect.
        let Ok(permit) = slots.clone().acquire_owned().await else {
            continue;
        };
        let state = state.clone();
        let audio = audio.clone();
        let login = login.clone();
        let boundary = boundary.clone();
        let provider_slots = provider_slots.clone();
        let event_slots = event_slots.clone();
        let meter_slots = meter_slots.clone();
        tokio::spawn(async move {
            let _permit = permit;
            let Ok(Ok(request)) = tokio::time::timeout(
                Duration::from_secs(3),
                noir_ipc::receive::<Request>(&mut connection),
            )
            .await
            else {
                return;
            };
            if matches!(
                request,
                Request::WatchWaveMeter | Request::WatchWaveSpectrum
            ) {
                let Ok(_slot) = meter_slots.try_acquire_owned() else {
                    return;
                };
                if matches!(request, Request::WatchWaveSpectrum) {
                    let _ = noir_ipc::serve_wave_spectrum(connection, audio.spectrum.clone()).await;
                } else {
                    let _ = noir_ipc::serve_wave_meter(connection, audio.meter.clone()).await;
                }
                return;
            }
            if matches!(request, Request::WatchPlayback) {
                let Ok(_slot) = event_slots.try_acquire_owned() else {
                    return;
                };
                let _ = noir_ipc::serve_playback_events(connection, audio.subscribe()).await;
                return;
            }
            let operation = async {
                if matches!(
                    request,
                    Request::BeginLogin
                        | Request::CheckLogin { .. }
                        | Request::CancelLogin { .. }
                        | Request::Logout
                ) {
                    let mut login = login.lock().await;
                    let changing = matches!(request, Request::Logout | Request::CheckLogin { .. });
                    let _exclusive = if changing {
                        Some(boundary.write().await)
                    } else {
                        None
                    };
                    let snapshot = account::handle(&mut login, request, demo).await;
                    if snapshot.account_changed {
                        let _ = tokio::time::timeout(
                            Duration::from_secs(1),
                            noir_ipc::send(&mut connection, &snapshot),
                        )
                        .await;
                        if noir_ipc::is_embedded() {
                            // Restart the whole app so no data from the old account survives.
                            if let Ok(exe) = std::env::current_exe() {
                                let _ = std::process::Command::new(exe).spawn();
                            }
                        }
                        std::process::exit(0);
                    }
                    return noir_ipc::send(&mut connection, &snapshot).await;
                }
                let _shared = boundary.read().await;
                let snapshot = if let Err(error) = request.validate() {
                    Snapshot {
                        failed: Some(true),
                        status: error.to_string(),
                        ..Default::default()
                    }
                } else if audio::is_audio(&request) {
                    if demo
                        && matches!(
                            request,
                            Request::PlayTrack { .. }
                                | Request::PlayTunedWave { .. }
                                | Request::PlayWaveWithFeedback
                                | Request::PlayWave
                                | Request::PlayQueue { .. }
                                | Request::Next
                                | Request::Previous
                        )
                    {
                        Snapshot {
                            failed: Some(true),
                            status: "В demo-режиме Яндекс Музыка не вызывается.".into(),
                            ..Default::default()
                        }
                    } else {
                        audio.request(request).await
                    }
                } else {
                    let Ok(_provider_permit) = provider_slots.try_acquire_owned() else {
                        return noir_ipc::send(
                            &mut connection,
                            &Snapshot {
                                failed: Some(true),
                                status: "Библиотека занята. Повторите запрос позже.".into(),
                                ..Default::default()
                            },
                        )
                        .await;
                    };
                    let result = tokio::time::timeout(Duration::from_secs(40), async {
                        state.lock().await.dispatch(request).await
                    })
                    .await;
                    match result {
                        Ok(snapshot) => snapshot,
                        Err(_) => {
                            let mut state = state.lock().await;
                            if state.provider.is_none() {
                                state.attempted = false;
                            }
                            Snapshot {
                                failed: Some(true),
                                status: "Запрос превысил время ожидания. Другие разделы доступны; обновите этот раздел позже."
                                    .into(),
                                ..Default::default()
                            }
                        }
                    }
                };
                noir_ipc::send(&mut connection, &snapshot).await
            };
            if tokio::time::timeout(Duration::from_secs(45), operation)
                .await
                .is_err()
            {
                tracing::warn!("ipc_operation_timeout");
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fresh_temp_dir(label: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "noir-flow-{label}-{}-{}",
            std::process::id(),
            fastrand::u64(..)
        ));
        std::fs::create_dir_all(&path).unwrap();
        path
    }
    #[test]
    fn portable_flag_keeps_data_next_to_executable() {
        let exe_dir = fresh_temp_dir("portable");
        std::fs::write(exe_dir.join("portable.flag"), b"").unwrap();
        let local = exe_dir.join("local-app-data");
        let resolved = resolve_data_directory(None, Some(&exe_dir), Some(local.as_os_str()));
        assert_eq!(resolved, exe_dir.join("Data"));
        std::fs::remove_dir_all(&exe_dir).unwrap();
    }
    #[test]
    fn explicit_data_directory_overrides_portable_flag() {
        let exe_dir = fresh_temp_dir("explicit-data");
        std::fs::write(exe_dir.join("portable.flag"), b"").unwrap();
        let explicit = exe_dir.join("chosen-data");
        assert_eq!(
            resolve_data_directory(Some(explicit.clone()), Some(&exe_dir), None),
            explicit
        );
        std::fs::remove_dir_all(&exe_dir).unwrap();
    }
    #[test]
    fn missing_portable_flag_keeps_local_app_data() {
        let exe_dir = fresh_temp_dir("normal-data");
        let local = exe_dir.join("local-app-data");
        let resolved = resolve_data_directory(None, Some(&exe_dir), Some(local.as_os_str()));
        assert_eq!(resolved, local.join("NoirFlow"));
        std::fs::remove_dir_all(&exe_dir).unwrap();
    }
    #[tokio::test]
    async fn cached_collection_survives_unavailable_provider_without_hiding_staleness() {
        let settings =
            storage::Settings::from_connection(rusqlite::Connection::open_in_memory().unwrap())
                .unwrap();
        let track = Track {
            title: "Cached".into(),
            ..Default::default()
        };
        settings
            .set(
                "collection-page-0",
                &serde_json::to_string(&(vec![track.clone()], Vec::<Playlist>::new(), None::<u32>))
                    .unwrap(),
            )
            .unwrap();
        let mut state = State {
            settings,
            snapshot: Snapshot::default(),
            artwork_cache: Default::default(),
            provider: None,
            attempted: true,
            demo: false,
        };
        let result = state.dispatch(Request::Collection { offset: 0 }).await;
        assert_eq!(result.tracks, vec![track]);
        assert_eq!(result.failed, Some(false));
        assert!(result.status.starts_with("Сохранённая копия"));
    }
    #[tokio::test]
    async fn unsupported_playback_commands_fail_without_provider_or_metadata_mutation() {
        for demo in [true, false] {
            let settings =
                storage::Settings::from_connection(rusqlite::Connection::open_in_memory().unwrap())
                    .unwrap();
            let track = Track {
                id: MediaId {
                    provider: "test".into(),
                    value: "42".into(),
                },
                title: "Existing".into(),
                ..Default::default()
            };
            let snapshot = Snapshot {
                tracks: vec![track.clone()],
                next_offset: Some(40),
                ..Default::default()
            };
            let mut state = State {
                settings,
                snapshot,
                artwork_cache: Default::default(),
                provider: None,
                attempted: true,
                demo,
            };
            for command in [
                Request::OpenLocal {
                    path: "C:\\Music\\track.wav".into(),
                },
                Request::Pause,
                Request::Resume,
                Request::Seek { position_ms: 1000 },
                Request::SetVolume { percent: 40 },
                Request::PlaybackSnapshot,
            ] {
                let result = state.dispatch(command).await;
                assert_eq!(result.failed, Some(true));
                assert_eq!(
                    result.status,
                    "Локальное воспроизведение ещё не подключено."
                );
                assert_eq!(result.tracks, vec![track.clone()]);
                assert_eq!(result.next_offset, Some(40));
                assert!(result.playback.is_none());
                assert!(state.provider.is_none());
            }
            let result = state.dispatch(Request::Snapshot).await;
            assert_eq!(result.failed, Some(false));
            assert_eq!(result.tracks, vec![track]);
            assert_eq!(result.next_offset, Some(40));
        }
    }
    #[tokio::test]
    async fn dispatch_distinguishes_failure_from_empty_success_and_resets_it() {
        let settings =
            storage::Settings::from_connection(rusqlite::Connection::open_in_memory().unwrap())
                .unwrap();
        let mut state = State {
            settings,
            snapshot: Snapshot::default(),
            artwork_cache: Default::default(),
            provider: None,
            attempted: false,
            demo: true,
        };
        let failed = state
            .dispatch(Request::SetTheme {
                theme: "invalid".into(),
            })
            .await;
        assert_eq!(failed.failed, Some(true));
        let empty = state.dispatch(Request::Collection { offset: 40 }).await;
        assert_eq!(empty.failed, Some(false));
        assert!(empty.tracks.is_empty());
        assert!(empty.next_offset.is_none());
    }
    #[test]
    fn older_snapshot_without_failure_field_is_readable() {
        let mut value = serde_json::to_value(Snapshot::default()).unwrap();
        value.as_object_mut().unwrap().remove("failed");
        let snapshot: Snapshot = serde_json::from_value(value).unwrap();
        assert_eq!(snapshot.failed, None);
    }
    #[test]
    fn demo_is_explicit_unavailable_and_filtered() {
        let page = demo_page(&Request::Collection { offset: 0 });
        assert_eq!(page.items[0].id.provider, "demo");
        assert!(!page.items[0].available);
        assert!(
            demo_page(&Request::Collection { offset: 40 })
                .items
                .is_empty()
        );
        assert!(
            demo_page(&Request::Search {
                query: "nothing".into(),
                page: 0
            })
            .items
            .is_empty()
        );
    }
}

#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

use noir_domain::{MediaId, Playlist, Request, SearchCategory, Snapshot};
use slint::{ComponentHandle, Model, ModelRc, Timer, TimerMode, VecModel};
use std::{
    io,
    process::Command,
    rc::Rc,
    sync::{Arc, Condvar, Mutex},
    time::Duration,
};

slint::include_modules!();
mod account;
mod artwork;
mod audio;
mod catalog;
mod controls;
mod equalizer;
mod history;
mod library;
mod lyrics;
mod player_mode;
mod state;
mod track_meter;
mod update;
mod wave;
use state::{PageBuffer, Pending, Work, format_duration, response_is_current, should_start_core};

// Coalescing slots bound pending work, including while a network request is in flight.
#[derive(Default)]
struct QueueState {
    pending: Pending<Request>,
    stopped: bool,
}
#[derive(Default)]
struct Mailbox {
    state: Mutex<QueueState>,
    ready: Condvar,
}
impl Mailbox {
    fn put(&self, work: Work<Request>) {
        self.state.lock().unwrap().pending.put(work);
        self.ready.notify_one();
    }
    fn take(&self) -> Option<Work<Request>> {
        let mut state = self.state.lock().unwrap();
        loop {
            if state.stopped {
                return None;
            }
            if let Some(work) = state.pending.pop() {
                return Some(work);
            }
            state = self.ready.wait(state).unwrap();
        }
    }
    fn stop(&self) {
        self.state.lock().unwrap().stopped = true;
        self.ready.notify_one();
    }
}

#[derive(Clone, Default, PartialEq)]
enum View {
    #[default]
    Collection,
    Search,
    Playlists,
    Settings,
    Home,
    Listening,
    Statistics,
    Wave,
    Playlist(MediaId, String, bool),
    Album(MediaId, String),
    Artist(MediaId, String),
    Saved(SearchCategory),
    Discovery(u8),
}
#[derive(Clone, Default)]
struct Location {
    view: View,
    query: String,
    scroll: f32,
    category: SearchCategory,
    section: i32,
}
struct UiState {
    revision: u64,
    settings_revision: u64,
    motion_revision: u64,
    listening_offset: u32,
    listening_filter: String,
    stats_period: u8,
    view: View,
    query: String,
    category: SearchCategory,
    catalog: PageBuffer<CatalogData>,
    pages: PageBuffer<TrackData>,
    playlists: Vec<Playlist>,
    history: history::History<Location>,
    restore_scroll: Option<f32>,
    playlist_revision: Option<i64>,
}
impl Default for UiState {
    fn default() -> Self {
        Self {
            revision: 0,
            settings_revision: 0,
            motion_revision: 0,
            listening_offset: 0,
            listening_filter: String::new(),
            stats_period: 2,
            view: View::default(),
            query: String::new(),
            category: SearchCategory::All,
            catalog: PageBuffer::default(),
            pages: PageBuffer::default(),
            playlists: Vec::new(),
            history: history::History::new(Location::default(), 32),
            restore_scroll: None,
            playlist_revision: None,
        }
    }
}
impl UiState {
    fn playlist_editable(&self, id: &MediaId) -> bool {
        matches!(self.view, View::Playlists)
            && self.playlists.iter().any(|playlist| &playlist.id == id)
    }
    fn catalog_mode(&self) -> bool {
        matches!(
            self.view,
            View::Saved(_) | View::Playlists | View::Discovery(_)
        ) || (matches!(self.view, View::Search) && self.category != SearchCategory::Tracks)
    }
    fn autoload_tracks(&self) -> bool {
        matches!(
            self.view,
            View::Collection | View::Playlist(..) | View::Album(..)
        )
    }
    fn next(&self) -> Option<u32> {
        if self.catalog_mode() {
            self.catalog.next
        } else {
            self.pages.next
        }
    }
    fn failed(&self) -> bool {
        if self.catalog_mode() {
            self.catalog.failed
        } else {
            self.pages.failed
        }
    }
    fn row_count(&self) -> usize {
        if self.catalog_mode() {
            self.catalog.items.len()
        } else {
            self.pages.items.len()
        }
    }
    fn current_request(&self, offset: u32) -> Option<Request> {
        match &self.view {
            View::Home => Some(Request::Home),
            View::Discovery(kind) => Some(Request::Discovery {
                kind: *kind,
                offset,
            }),
            View::Saved(category) => Some(Request::SavedCatalog {
                category: *category,
                page: offset,
            }),
            View::Collection => Some(Request::Collection { offset }),
            View::Search if !self.query.trim().is_empty() => Some(Request::SearchCatalog {
                query: self.query.trim().into(),
                category: self.category,
                page: offset,
            }),
            View::Search => Some(Request::SearchHistory),
            View::Album(id, _) => Some(Request::Album {
                id: id.clone(),
                offset,
            }),
            View::Artist(id, _) => Some(Request::Artist { id: id.clone() }),
            View::Playlists => Some(Request::Playlists),
            View::Listening | View::Statistics => Some(Request::Listening {
                period: if self.view == View::Statistics {
                    self.stats_period
                } else {
                    0
                },
                query: if self.view == View::Listening {
                    self.listening_filter.clone()
                } else {
                    String::new()
                },
                offset: if self.view == View::Listening {
                    self.listening_offset
                } else {
                    0
                },
            }),
            View::Wave | View::Settings => Some(Request::Snapshot),
            View::Playlist(id, _, _) => Some(Request::Playlist {
                id: id.clone(),
                offset,
            }),
        }
    }
}

#[derive(Clone)]
struct Controller {
    ui: slint::Weak<AppWindow>,
    state: Arc<Mutex<UiState>>,
    mailbox: Arc<Mailbox>,
    debounce: Rc<Timer>,
}
impl Controller {
    fn refresh(&self) {
        self.refresh_with_reconnect(false);
    }
    fn refresh_with_reconnect(&self, reconnect: bool) {
        self.debounce.stop();
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        ui.set_view_failed(false);
        ui.set_entity_saved_known(false);
        let mut state = self.state.lock().unwrap();
        state.revision += 1;
        state.playlist_revision = None;
        ui.set_playlist_bulk_remove_available(false);
        state.pages.replace(Vec::new(), None);
        state.catalog.replace(Vec::new(), None);
        let request = state
            .current_request(0)
            .or_else(|| reconnect.then_some(Request::Snapshot));
        ui.invoke_reset_artwork();
        ui.set_has_next(false);
        ui.set_loading_more(false);
        ui.set_load_more_failed(false);
        ui.get_tracks()
            .as_any()
            .downcast_ref::<VecModel<TrackData>>()
            .unwrap()
            .clear();
        ui.invoke_clear_selection();
        ui.set_playlists(ModelRc::default());
        ui.set_catalog_items(ModelRc::default());
        ui.set_loading(request.is_some());
        if let Some(request) = request {
            self.mailbox.put(Work::View {
                revision: state.revision,
                request,
                reconnect,
            });
        } else {
            ui.set_status("Введи название трека, альбома или исполнителя.".into());
        }
    }
    fn navigate(&self, view: View) {
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        {
            let mut state = self.state.lock().unwrap();
            if state.view != view {
                let query = state.query.clone();
                let category = state.category;
                state.history.current_mut().scroll = ui.get_list_scroll();
                state.history.current_mut().section = ui.get_entity_section();
                state.history.visit(Location {
                    view: view.clone(),
                    query,
                    scroll: 0.0,
                    category,
                    section: 0,
                });
            }
            state.view = view.clone();
            state.restore_scroll = None;
            ui.set_can_back(state.history.can_back());
            ui.set_can_forward(state.history.can_forward());
        }
        ui.set_list_scroll(0.0);
        self.show_view(view);
    }
    fn show_view(&self, view: View) {
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        let (index, heading, eyebrow) = match &view {
            View::Collection => (0, "Любимые треки", "КОЛЛЕКЦИЯ"),
            View::Search => (1, "Поиск музыки", "ОТКРОЙ НОВОЕ"),
            View::Playlists => (2, "Мои плейлисты", "МУЗЫКАЛЬНЫЕ ИСТОРИИ"),
            View::Home => (10, "Главная", "ТВОЙ NOIR FLOW"),
            View::Discovery(0) => (13, "Микс дня", "ДЛЯ ВАС"),
            View::Discovery(1) => (14, "Новинки", "СВЕЖИЕ РЕЛИЗЫ"),
            View::Discovery(_) => (15, "Чарты", "ПОПУЛЯРНОЕ СЕЙЧАС"),
            View::Listening => (11, "История", "НА ЭТОМ УСТРОЙСТВЕ"),
            View::Statistics => (12, "Статистика", "НА ЭТОМ УСТРОЙСТВЕ"),
            View::Wave => (9, "Моя волна", "ПЕРСОНАЛЬНЫЙ ПОТОК"),
            View::Settings => (3, "Настройки", "ТВОЁ ПРОСТРАНСТВО"),
            View::Playlist(_, title, _) => (4, title.as_str(), "ПЛЕЙЛИСТ"),
            View::Album(_, title) => (5, title.as_str(), "АЛЬБОМ"),
            View::Artist(_, title) => (6, title.as_str(), "ИСПОЛНИТЕЛЬ"),
            View::Saved(SearchCategory::Albums) => (7, "Избранные альбомы", "КОЛЛЕКЦИЯ"),
            View::Saved(_) => (8, "Избранные исполнители", "КОЛЛЕКЦИЯ"),
        };
        ui.set_playlist_editable(matches!(&view, View::Playlist(_, _, true)));
        ui.set_view(index);
        ui.set_entity_artwork(match &view {
            View::Album(id, _) => ArtworkData {
                kind: 2,
                provider: id.provider.clone().into(),
                id: id.value.clone().into(),
            },
            View::Artist(id, _) => ArtworkData {
                kind: 3,
                provider: id.provider.clone().into(),
                id: id.value.clone().into(),
            },
            View::Playlist(id, _, _) => ArtworkData {
                kind: 4,
                provider: id.provider.clone().into(),
                id: id.value.clone().into(),
            },
            _ => ArtworkData::default(),
        });
        ui.set_entity_section(0);
        ui.set_confirm_clear(false);
        ui.set_entity_subtitle("".into());
        ui.set_entity_description("".into());
        ui.set_playlist_reorder_context("".into());
        if index == 3 {
            ui.invoke_refresh_outputs();
            ui.invoke_eq_load_presets();
        }
        ui.set_heading(heading.into());
        ui.set_eyebrow(eyebrow.into());
        self.refresh();
    }
    fn history_move(&self, backwards: bool) {
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        let location = {
            let mut state = self.state.lock().unwrap();
            state.history.current_mut().scroll = ui.get_list_scroll();
            state.history.current_mut().section = ui.get_entity_section();
            let location = if backwards {
                state.history.back()
            } else {
                state.history.forward()
            };
            if let Some(ref location) = location {
                state.view = location.view.clone();
                state.query = location.query.clone();
                state.category = location.category;
                state.restore_scroll = Some(location.scroll);
            }
            ui.set_can_back(state.history.can_back());
            ui.set_can_forward(state.history.can_forward());
            location
        };
        if let Some(location) = location {
            ui.set_query(location.query.into());
            ui.set_search_category(catalog::category_index(location.category));
            ui.set_list_scroll(0.0);
            self.show_view(location.view);
            ui.set_entity_section(location.section);
        }
    }
    fn search(&self, query: String) {
        self.debounce.stop();
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        let revision = {
            let mut state = self.state.lock().unwrap();
            state.revision += 1; // Invalidate before debounce, not when the request finally starts.
            if !matches!(state.view, View::Search) {
                let category = state.category;
                state.history.current_mut().scroll = ui.get_list_scroll();
                state.history.visit(Location {
                    view: View::Search,
                    query: query.clone(),
                    scroll: 0.0,
                    category,
                    section: 0,
                });
            } else {
                state.history.current_mut().query = query.clone();
            }
            state.view = View::Search;
            state.query = query;
            state.restore_scroll = None;
            state.pages.replace(Vec::new(), None);
            state.catalog.replace(Vec::new(), None);
            state.revision
        };
        ui.set_list_scroll(0.0);
        {
            let state = self.state.lock().unwrap();
            ui.set_can_back(state.history.can_back());
            ui.set_can_forward(state.history.can_forward());
        }
        ui.set_view(1);
        ui.set_view_failed(false);
        ui.invoke_reset_artwork();
        ui.set_heading("Поиск музыки".into());
        ui.set_eyebrow("ОТКРОЙ НОВОЕ".into());
        ui.get_tracks()
            .as_any()
            .downcast_ref::<VecModel<TrackData>>()
            .unwrap()
            .clear();
        ui.set_playlists(ModelRc::default());
        ui.set_catalog_items(ModelRc::default());
        ui.set_has_next(false);
        ui.set_loading_more(false);
        ui.set_load_more_failed(false);
        let has_query = !self.state.lock().unwrap().query.trim().is_empty();
        ui.set_loading(has_query);
        if !has_query {
            self.refresh();
            return;
        }
        let state = self.state.clone();
        let mailbox = self.mailbox.clone();
        self.debounce.start(
            TimerMode::SingleShot,
            Duration::from_millis(300),
            move || {
                let state = state.lock().unwrap();
                if response_is_current(revision, state.revision)
                    && let Some(request) = state.current_request(0)
                {
                    mailbox.put(Work::View {
                        revision,
                        request,
                        reconnect: false,
                    });
                }
            },
        );
    }
    fn load_more(&self, automatic: bool) {
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        let mut state = self.state.lock().unwrap();
        let catalog_mode = state.catalog_mode();
        let Some(offset) = (if catalog_mode {
            state.catalog.begin(automatic)
        } else {
            state.pages.begin(automatic)
        }) else {
            return;
        };
        let Some(request) = state.current_request(offset) else {
            state.pages.finish(Err(()));
            return;
        };
        state.revision += 1;
        ui.set_loading_more(true);
        ui.set_load_more_failed(false);
        self.mailbox.put(Work::View {
            revision: state.revision,
            request,
            reconnect: false,
        });
    }

    fn set_search_category(&self, index: i32) {
        {
            let mut state = self.state.lock().unwrap();
            state.category = catalog::category_from_index(index);
            state.history.current_mut().category = state.category;
            state.restore_scroll = None;
        }
        if let Some(ui) = self.ui.upgrade() {
            ui.set_search_category(index);
            ui.set_list_scroll(0.0);
        }
        self.refresh();
    }
}

fn apply_result(
    ui: &AppWindow,
    state: &Mutex<UiState>,
    revision: u64,
    result: io::Result<Snapshot>,
) {
    let mut state = state.lock().unwrap();
    if !response_is_current(revision, state.revision) {
        return;
    }
    ui.set_loading(false);
    let catalog_mode = state.catalog_mode();
    match result {
        Ok(snapshot) => {
            let Some(failed) = snapshot.failed else {
                ui.set_view_failed(true);
                ui.set_connected(false);
                ui.invoke_show_error("Обновите плеер до новой версии.".into());
                return;
            };
            ui.set_connected(true);
            ui.set_listening_supported(snapshot.listening_enabled.is_some());
            ui.set_listening_enabled(snapshot.listening_enabled.unwrap_or(false));
            if state.view == View::Home && snapshot.failed != Some(true) {
                let home = snapshot
                    .tracks
                    .iter()
                    .take(7)
                    .map(|track| TrackData {
                        provider: track.id.provider.as_str().into(),
                        id: track.id.value.as_str().into(),
                        title: track.title.as_str().into(),
                        artists: track.artists.as_str().into(),
                        album: track.album.as_str().into(),
                        duration: format_duration(track.duration_ms).into(),
                        liked: track.liked,
                        unavailable: !track.available,
                        selected: false,
                        added: track.added_at.clone().unwrap_or_default().into(),
                    })
                    .collect::<Vec<_>>();
                if ui.get_queue_key().is_empty() {
                    let hero = [(0, -2), (4, 2), (1, -1), (3, 1), (2, 0)]
                        .into_iter()
                        .filter_map(|(i, offset)| {
                            home.get(i)
                                .cloned()
                                .map(|track| CarouselItem { track, offset })
                        })
                        .collect::<Vec<_>>();
                    ui.set_carousel_items(Rc::new(VecModel::from(hero)).into());
                }
                ui.set_home_recommendations(Rc::new(VecModel::from(home)).into());
            }
            if matches!(state.view, View::Home | View::Listening | View::Statistics) {
                if state.view == View::Home {
                    let playlists = snapshot
                        .playlists
                        .iter()
                        .take(3)
                        .map(|p| PlaylistData {
                            title: p.title.as_str().into(),
                            provider: p.id.provider.as_str().into(),
                            id: p.id.value.as_str().into(),
                            ..Default::default()
                        })
                        .collect::<Vec<_>>();
                    ui.set_recent_playlists(Rc::new(VecModel::from(playlists)).into());
                }
                ui.set_listening_offset(state.listening_offset as i32);
                ui.set_listening_period(state.stats_period as i32);
                let mut local = Vec::new();
                for (i, (section, label, ms)) in snapshot.listening_rows.iter().enumerate() {
                    let track = snapshot.tracks.get(i);
                    let title = track.map_or_else(|| label.clone(), |t| t.title.clone());
                    let subtitle = track.map_or_else(
                        || section.clone(),
                        |t| format!("{}  ·  {}", t.artists, label),
                    );
                    local.push(HistoryRow {
                        title: title.into(),
                        subtitle: subtitle.into(),
                        date: if track.is_some() {
                            section.as_str().into()
                        } else {
                            Default::default()
                        },
                        id: track
                            .map(|t| t.id.value.as_str().into())
                            .unwrap_or_default(),
                        time: format_duration(*ms).into(),
                    });
                }
                ui.set_listening_rows(Rc::new(VecModel::from(local)).into());
            }
            ui.set_entity_saved_supported(snapshot.entity_saved_supported);
            if matches!(state.view, View::Album(..) | View::Artist(..))
                && let Some(saved) = &snapshot.entity_saved
            {
                let target = ui.get_entity_artwork();
                if target.kind == catalog::category_index(saved.category)
                    && target.provider.as_str() == saved.id.provider
                    && target.id.as_str() == saved.id.value
                {
                    ui.set_entity_saved(saved.saved);
                    ui.set_entity_saved_known(true);
                }
            }
            catalog::set_pins(ui, &snapshot);
            ui.set_playlist_delete_supported(snapshot.playlist_delete_supported);
            ui.set_wave_options_supported(snapshot.wave_options_supported);
            if state.view == View::Wave
                && snapshot.signed_in == Some(true)
                && snapshot.wave_options_supported
            {
                ui.invoke_configure_wave();
            }
            ui.set_playlist_description_supported(snapshot.playlist_description_supported);
            ui.set_saved_catalog_supported(snapshot.saved_catalog_supported);
            ui.set_catalog_artwork_supported(snapshot.catalog_artwork_supported);
            ui.set_playlist_bulk_add_supported(snapshot.playlist_bulk_add_supported);
            if snapshot.mutation_uncertain {
                ui.set_mutation_blocked(true);
            }
            ui.set_source(snapshot.source.into());
            if failed {
                ui.invoke_show_error(snapshot.status.clone().into());
            }
            ui.set_status(snapshot.status.into());
            ui.set_search_history(
                Rc::new(VecModel::from(
                    snapshot
                        .search_history
                        .into_iter()
                        .map(Into::into)
                        .collect::<Vec<slint::SharedString>>(),
                ))
                .into(),
            );
            let empty_search = matches!(state.view, View::Search) && state.query.trim().is_empty();
            let tracks = snapshot
                .tracks
                .into_iter()
                .filter(|_| !empty_search)
                .map(|track| TrackData {
                    provider: track.id.provider.into(),
                    id: track.id.value.into(),
                    title: track.title.into(),
                    artists: track.artists.into(),
                    album: track.album.into(),
                    duration: format_duration(track.duration_ms).into(),
                    unavailable: !track.available,
                    liked: track.liked,
                    selected: false,
                    added: track.added_at.clone().unwrap_or_default().into(),
                })
                .collect::<Vec<_>>();
            let rows = if matches!(state.view, View::Playlists) {
                catalog::rows(
                    &noir_domain::CatalogPage {
                        playlists: snapshot.playlists.clone(),
                        ..Default::default()
                    },
                    false,
                )
            } else {
                snapshot
                    .catalog
                    .as_ref()
                    .filter(|_| !empty_search)
                    .map(|page| catalog::rows(page, matches!(state.view, View::Artist(..))))
                    .unwrap_or_default()
            };
            let catalog_missing = !failed
                && matches!(state.view, View::Search | View::Saved(_))
                && !empty_search
                && snapshot.catalog.is_none();
            let failed = failed || catalog_missing;
            if !failed && matches!(state.view, View::Playlist(..)) {
                ui.set_entity_description(snapshot.playlist_description.into());
                state.playlist_revision = snapshot.playlist_revision;
                if let View::Playlist(id, _, _) = &state.view {
                    ui.set_playlist_reorder_context(
                        format!(
                            "{}:{}:{:?}",
                            id.provider, id.value, snapshot.playlist_revision
                        )
                        .into(),
                    );
                }
                ui.set_playlist_move_available(
                    snapshot.playlist_move_supported && snapshot.playlist_revision.is_some(),
                );
                ui.set_playlist_bulk_remove_available(
                    snapshot.playlist_bulk_remove_supported && snapshot.playlist_revision.is_some(),
                );
            }
            ui.set_view_failed(failed);
            if catalog_missing {
                ui.invoke_show_error("Для поиска нужна новая версия музыкального ядра.".into());
            }
            if catalog_mode {
                if state.catalog.loading {
                    state.catalog.finish(if failed {
                        Err(())
                    } else {
                        Ok((rows, snapshot.next_offset))
                    });
                } else if !failed {
                    state.catalog.replace(rows, snapshot.next_offset);
                }
                if !failed {
                    state.pages.replace(tracks, None);
                }
            } else {
                if state.pages.loading {
                    state.pages.finish(if failed {
                        Err(())
                    } else {
                        Ok((tracks, snapshot.next_offset))
                    });
                } else if !failed && !empty_search {
                    state.pages.replace(tracks, snapshot.next_offset);
                }
                if !failed {
                    state.catalog.replace(rows, None);
                }
            }
            catalog::set_tracks(ui, &state.pages.items);
            catalog::show(ui, &state.catalog.items);
            if !failed {
                ui.set_artwork_revision(ui.get_artwork_revision().wrapping_add(1));
            }
            if matches!(state.view, View::Playlists) && !failed {
                state.playlists = snapshot.playlists;
            }
            ui.set_playlists(
                Rc::new(VecModel::from(
                    state
                        .playlists
                        .iter()
                        .map(|p| PlaylistData {
                            provider: p.id.provider.clone().into(),
                            id: p.id.value.clone().into(),
                            title: p.title.clone().into(),
                            count: p.track_count.to_string().into(),
                        })
                        .collect::<Vec<_>>(),
                ))
                .into(),
            );
            if !failed
                && matches!(
                    state.view,
                    View::Playlist(..) | View::Album(..) | View::Artist(..)
                )
            {
                if !snapshot.entity_title.is_empty() {
                    ui.set_heading(snapshot.entity_title.into());
                }
                ui.set_entity_subtitle(snapshot.entity_subtitle.into());
            }
            if !failed
                && (!state.autoload_tracks() || state.pages.next.is_none())
                && !history::needs_more_for_scroll(
                    state.restore_scroll,
                    state.row_count(),
                    state.next().is_some() && matches!(state.view, View::Search | View::Saved(_)),
                )
                && let Some(scroll) = state.restore_scroll.take()
            {
                ui.set_list_scroll(scroll);
            }
        }
        Err(_) => {
            ui.set_view_failed(true);
            if state.pages.loading {
                state.pages.finish(Err(()));
            }
            if state.catalog.loading {
                state.catalog.finish(Err(()));
            }
            ui.set_connected(false);
            ui.invoke_show_error("Не удалось связаться с музыкальным ядром.".into());
        }
    }
    ui.set_loading_more(false);
    ui.set_load_more_failed(state.failed());
    ui.set_has_next(state.next().is_some());
    let autoload = (state.autoload_tracks()
        || (matches!(state.view, View::Search | View::Saved(_))
            && history::needs_more_for_scroll(
                state.restore_scroll,
                state.row_count(),
                state.next().is_some(),
            )))
        && state.next().is_some()
        && !state.failed()
        && ui.get_connected();
    let artwork = ((state.autoload_tracks() && state.pages.next.is_none())
        || matches!(
            state.view,
            View::Saved(_) | View::Artist(..) | View::Album(..) | View::Playlists
        ))
        && !state.failed()
        && ui.get_connected();
    drop(state);
    if autoload {
        ui.invoke_load_more(true);
    } else if artwork {
        ui.invoke_load_category_artwork();
    }
}
fn start_core(demo: bool) -> io::Result<()> {
    let _ = demo;
    static START: std::sync::Once = std::sync::Once::new();
    START.call_once(|| {
        std::thread::spawn(noir_core::run_cli);
    });
    Ok(())
}

fn connect_core(demo: bool) -> io::Result<Snapshot> {
    match noir_ipc::request_with_stage(&Request::Snapshot) {
        Ok(snapshot) => Ok(snapshot),
        Err(noir_ipc::RequestError::Connect(error)) if should_start_core(error.kind()) => {
            start_core(demo)?;
            for _ in 0..30 {
                std::thread::sleep(Duration::from_millis(100));
                match noir_ipc::request_with_stage(&Request::Snapshot) {
                    Ok(snapshot) => return Ok(snapshot),
                    Err(noir_ipc::RequestError::Connect(error))
                        if should_start_core(error.kind()) => {}
                    Err(error) => return Err(error.into_io()),
                }
            }
            Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Плеер не запустился вовремя",
            ))
        }
        Err(error) => Err(error.into_io()),
    }
}

fn spawn_worker(
    ui: slint::Weak<AppWindow>,
    state: Arc<Mutex<UiState>>,
    mailbox: Arc<Mailbox>,
    demo: bool,
) {
    std::thread::spawn(move || {
        let initial = connect_core(demo);
        if let Ok(snapshot) = initial {
            let state = state.clone();
            let _ = ui.upgrade_in_event_loop(move |ui| {
                ui.set_listening_supported(snapshot.listening_enabled.is_some());
                ui.set_account_enabled(snapshot.signed_in.is_some());
                ui.set_signed_in(snapshot.signed_in.unwrap_or(false));
                if state.lock().unwrap().settings_revision == 0 {
                    ui.set_collapsed(snapshot.sidebar_collapsed);
                }
                if state.lock().unwrap().motion_revision == 0 {
                    ui.set_reduced_motion(snapshot.reduced_motion);
                }
            });
        }
        while let Some(work) = mailbox.take() {
            match work {
                Work::View {
                    revision,
                    request,
                    reconnect,
                } => {
                    if !response_is_current(revision, state.lock().unwrap().revision) {
                        continue;
                    }
                    let result = if reconnect {
                        connect_core(demo).and_then(|snapshot| {
                            if matches!(request, Request::Snapshot) {
                                Ok(snapshot)
                            } else if response_is_current(revision, state.lock().unwrap().revision)
                            {
                                noir_ipc::request(&request)
                            } else {
                                Err(io::Error::other("Запрос устарел"))
                            }
                        })
                    } else {
                        noir_ipc::request(&request)
                    };
                    let state = state.clone();
                    if ui
                        .upgrade_in_event_loop(move |ui| {
                            apply_result(&ui, &state, revision, result)
                        })
                        .is_err()
                    {
                        break;
                    }
                }
                Work::ReducedMotion(enabled) => {
                    let result = noir_ipc::request(&Request::SetReducedMotion { enabled });
                    let saved = result.is_ok_and(|snapshot| {
                        snapshot.failed == Some(false) && snapshot.reduced_motion == enabled
                    });
                    let _ = ui.upgrade_in_event_loop(move |ui| {
                        ui.set_settings_status(if saved { "" } else { "Не удалось сохранить настройку анимаций. Проверь подключение к ядру." }.into());
                    });
                }
                Work::Sidebar(collapsed) => {
                    let result = noir_ipc::request(&Request::SetSidebar { collapsed });
                    let saved =
                        result.is_ok_and(|snapshot| snapshot.sidebar_collapsed == collapsed);
                    let _ = ui.upgrade_in_event_loop(move |ui| {
                        ui.set_settings_status(
                            if saved {
                                ""
                            } else {
                                "Не удалось сохранить состояние панели. Проверь подключение к ядру."
                            }
                            .into(),
                        )
                    });
                }
            }
        }
    });
}

fn main() -> Result<(), slint::PlatformError> {
    #[cfg(target_os = "windows")]
    {
        use slint::winit_030::winit::platform::windows::{
            CornerPreference, WindowAttributesExtWindows,
        };
        slint::BackendSelector::new()
            .with_winit_window_attributes_hook(|attributes| {
                attributes.with_corner_preference(CornerPreference::Round)
            })
            .select()?;
    }
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if args.first().map(String::as_str) == Some("--apply-update") {
        std::process::exit(update::apply_update(&args[1..]));
    }
    noir_ipc::use_embedded_pipe();
    if args.iter().any(|arg| arg == "--demo") {
        noir_ipc::use_demo_pipe();
    }
    let ui = AppWindow::new()?;
    ui.set_app_version(env!("CARGO_PKG_VERSION").into());
    update::attach(&ui);
    player_mode::attach(&ui);
    lyrics::attach(&ui);
    account::attach(&ui);
    audio::attach(&ui);
    track_meter::attach(&ui);
    equalizer::attach(&ui);
    artwork::attach(&ui);
    ui.set_tracks(Rc::new(VecModel::<TrackData>::default()).into());
    let mailbox = Arc::new(Mailbox::default());
    let controller = Controller {
        ui: ui.as_weak(),
        state: Arc::new(Mutex::new(UiState::default())),
        mailbox: mailbox.clone(),
        debounce: Rc::new(Timer::default()),
    };
    let nav = controller.clone();
    library::attach(&ui, controller.clone());
    wave::attach(&ui);
    ui.on_navigate(move |index| {
        nav.navigate(match index {
            1 => View::Search,
            2 => View::Playlists,
            9 => View::Wave,
            10 => View::Home,
            11 => View::Listening,
            12 => View::Statistics,
            13 => View::Discovery(0),
            14 => View::Discovery(1),
            15 => View::Discovery(2),
            3 => View::Settings,
            7 => View::Saved(SearchCategory::Albums),
            8 => View::Saved(SearchCategory::Artists),
            _ => View::Collection,
        })
    });
    let listening = controller.clone();
    ui.on_filter_listening(move |period, page, query| {
        {
            let mut state = listening.state.lock().unwrap();
            if state.view == View::Statistics && (1..=5).contains(&period) {
                state.stats_period = period as u8;
            } else if state.view == View::Listening {
                state.listening_filter = query.into();
                state.listening_offset = if page == 0 {
                    0
                } else {
                    (state.listening_offset as i32 + page * 40).clamp(0, 9960) as u32
                };
            } else {
                return;
            }
        }
        listening.refresh();
    });
    let changes = controller.clone();
    ui.on_change_listening(move |clear| {
        let Some(ui) = changes.ui.upgrade() else {
            return;
        };
        if ui.get_listening_busy() {
            return;
        }
        ui.set_listening_busy(true);
        let request = if clear {
            Request::ClearListening
        } else {
            Request::EnableListening {
                enabled: !ui.get_listening_enabled(),
            }
        };
        let weak = ui.as_weak();
        std::thread::spawn(move || {
            let ok = noir_ipc::request(&request).is_ok_and(|s| s.failed == Some(false));
            let _ = weak.upgrade_in_event_loop(move |ui| {
                ui.set_listening_busy(false);
                ui.set_confirm_clear(false);
                if ok {
                    ui.invoke_refresh_listening();
                } else {
                    ui.invoke_show_error("Изменение истории не подтверждено.".into());
                }
            });
        });
    });
    let changes = controller.clone();
    ui.on_refresh_listening(move || {
        let mut state = changes.state.lock().unwrap();
        state.listening_offset = 0;
        if matches!(state.view, View::Listening | View::Home | View::Statistics) {
            drop(state);
            changes.refresh();
        }
    });
    let search = controller.clone();
    ui.on_query_edited(move |query| search.search(query.into()));
    let search_category = controller.clone();
    ui.on_category_selected(move |index| search_category.set_search_category(index));
    let open = controller.clone();
    ui.on_open_catalog(move |kind, provider, id, title| {
        let id = MediaId {
            provider: provider.into(),
            value: id.into(),
        };
        match kind {
            1 => {
                if let Some(ui) = open.ui.upgrade() {
                    ui.invoke_play_track(id.provider.into(), id.value.into(), -1);
                }
            }
            2 => open.navigate(View::Album(id, title.into())),
            3 => open.navigate(View::Artist(id, title.into())),
            4 => {
                let editable = open.state.lock().unwrap().playlist_editable(&id);
                open.navigate(View::Playlist(id, title.into(), editable));
            }
            _ => {}
        }
    });
    let section = controller.clone();
    ui.on_entity_selected(move |index| {
        if let Some(ui) = section.ui.upgrade() {
            ui.set_entity_section(index);
            ui.set_list_scroll(0.0);
            catalog::show(&ui, &section.state.lock().unwrap().catalog.items);
        }
    });
    let recent = controller.clone();
    ui.on_choose_search(move |query| {
        if let Some(ui) = recent.ui.upgrade() {
            ui.set_query(query.clone());
        }
        recent.search(query.into());
    });
    let clear = controller.clone();
    ui.on_clear_search_history(move || {
        let mut state = clear.state.lock().unwrap();
        state.revision += 1;
        clear.mailbox.put(Work::View {
            revision: state.revision,
            request: Request::ClearSearchHistory,
            reconnect: false,
        });
    });
    let playlist = controller.clone();
    ui.on_open_playlist(move |index| {
        let selection = {
            let state = playlist.state.lock().unwrap();
            state
                .playlists
                .get(index as usize)
                .cloned()
                .map(|item| (item, !matches!(state.view, View::Search)))
        };
        if let Some((item, editable)) = selection {
            playlist.navigate(View::Playlist(item.id, item.title, editable));
        }
    });
    let more = controller.clone();
    let history = controller.clone();
    ui.on_history_back(move || history.history_move(true));
    let history = controller.clone();
    ui.on_history_forward(move || history.history_move(false));
    ui.on_load_more(move |automatic| more.load_more(automatic));
    let reconnect = controller.clone();
    ui.on_reconnect(move || reconnect.refresh_with_reconnect(true));
    let sidebar = controller.clone();
    ui.on_collapse_sidebar(move |collapsed| {
        sidebar.state.lock().unwrap().settings_revision += 1;
        sidebar.mailbox.put(Work::Sidebar(collapsed));
    });
    let motion = controller.clone();
    ui.on_motion_changed(move |enabled| {
        motion.state.lock().unwrap().motion_revision += 1;
        motion.mailbox.put(Work::ReducedMotion(enabled));
    });
    spawn_worker(
        ui.as_weak(),
        controller.state.clone(),
        mailbox.clone(),
        args.iter().any(|arg| arg == "--demo"),
    );
    controller.navigate(if args.iter().any(|arg| arg == "--wave") {
        View::Wave
    } else {
        View::Home
    });
    let smoke_timer = Timer::default();
    if args.iter().any(|arg| arg == "--smoke") {
        smoke_timer.start(TimerMode::SingleShot, Duration::from_secs(8), || {
            let _ = slint::quit_event_loop();
        });
    }
    let update_ready = update::ready_timer(&args);
    update::schedule_old_cleanup();
    let result = ui.run();
    drop(update_ready);
    mailbox.stop();
    result
}

#[cfg(test)]
mod search_tests {
    use super::*;
    #[test]
    fn own_playlist_catalog_preserves_editing_only_on_owned_route() {
        let id = MediaId {
            provider: "yandex".into(),
            value: "1:2".into(),
        };
        let mut state = UiState {
            view: View::Playlists,
            playlists: vec![Playlist {
                id: id.clone(),
                ..Default::default()
            }],
            ..Default::default()
        };
        assert!(state.playlist_editable(&id));
        assert!(!state.playlist_editable(&MediaId {
            provider: "yandex".into(),
            value: "1:3".into()
        }));
        state.view = View::Search;
        assert!(!state.playlist_editable(&id));
    }
    #[test]
    fn saved_views_use_catalog_pages_even_after_a_track_search() {
        for category in [SearchCategory::Albums, SearchCategory::Artists] {
            let mut state = UiState {
                view: View::Saved(category),
                category: SearchCategory::Tracks,
                query: "old search".into(),
                ..Default::default()
            };
            state.catalog.replace(vec![CatalogData::default()], Some(1));
            assert!(state.catalog_mode());
            assert_eq!(state.row_count(), 1);
            assert_eq!(state.next(), Some(1));
            assert!(
                matches!(state.current_request(1),Some(Request::SavedCatalog {category:c,page:1}) if c==category)
            );
        }
    }

    #[test]
    fn selected_category_controls_request_and_page() {
        let mut state = UiState {
            view: View::Search,
            query: "  mix  ".into(),
            category: SearchCategory::Tracks,
            ..UiState::default()
        };
        assert!(
            matches!(state.current_request(2), Some(Request::SearchCatalog { query, category: SearchCategory::Tracks, page: 2 }) if query == "mix")
        );
        state.category = SearchCategory::Playlists;
        assert!(
            matches!(state.current_request(3), Some(Request::SearchCatalog { query, category: SearchCategory::Playlists, page: 3 }) if query == "mix")
        );
        state.query = "  ".into();
        assert!(matches!(
            state.current_request(0),
            Some(Request::SearchHistory)
        ));
    }
}

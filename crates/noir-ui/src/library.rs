use crate::{AppWindow, Controller, View};
use noir_domain::{MediaId, Request};
use slint::{ComponentHandle, Model, VecModel};
use std::{cell::RefCell, rc::Rc};

fn id(provider: slint::SharedString, value: slint::SharedString) -> MediaId {
    MediaId {
        provider: provider.into(),
        value: value.into(),
    }
}

fn same_track(track: &crate::TrackData, target: &MediaId) -> bool {
    track.provider.as_str() == target.provider.as_str()
        && track.id.as_str() == target.value.as_str()
}

fn apply_track_liked(rows: &slint::VecModel<crate::TrackData>, target: &MediaId, liked: bool) {
    for index in 0..rows.row_count() {
        if let Some(mut row) = rows.row_data(index)
            && same_track(&row, target)
            && row.liked != liked
        {
            row.liked = liked;
            rows.set_row_data(index, row);
        }
    }
}

fn apply_liked(ui: &AppWindow, target: &MediaId, liked: bool) {
    let track_models = [
        ui.get_tracks(),
        ui.get_home_recommendations(),
        ui.get_queue_rows(),
    ];
    for model in &track_models {
        if let Some(rows) = model
            .as_any()
            .downcast_ref::<slint::VecModel<crate::TrackData>>()
        {
            apply_track_liked(rows, target, liked);
        }
    }
    let carousel = ui.get_carousel_items();
    if let Some(items) = carousel
        .as_any()
        .downcast_ref::<slint::VecModel<crate::CarouselItem>>()
    {
        for index in 0..items.row_count() {
            if let Some(mut item) = items.row_data(index)
                && same_track(&item.track, target)
                && item.track.liked != liked
            {
                item.track.liked = liked;
                items.set_row_data(index, item);
            }
        }
    }
    let wave_cards = ui.get_wave_cards();
    if let Some(cards) = wave_cards
        .as_any()
        .downcast_ref::<slint::VecModel<crate::WaveCard>>()
    {
        for index in 0..cards.row_count() {
            if let Some(mut card) = cards.row_data(index)
                && same_track(&card.track, target)
                && card.track.liked != liked
            {
                card.track.liked = liked;
                cards.set_row_data(index, card);
            }
        }
    }
}

fn current_is(ui: &AppWindow, target: &MediaId) -> bool {
    ui.get_current_provider().as_str() == target.provider.as_str()
        && ui.get_current_id().as_str() == target.value.as_str()
}

pub(super) fn mutate(ui: &AppWindow, request: Request) {
    if ui.get_mutation_busy() || ui.get_mutation_blocked() {
        return;
    }
    if let Err(error) = request.validate() {
        ui.set_mutation_message(error.to_string().into());
        return;
    }
    let (kind, title) = match &request {
        Request::CreatePlaylist { title } => (1, title.trim().to_owned()),
        Request::RenamePlaylist { title, .. } => (2, title.trim().to_owned()),
        Request::DeletePlaylist { .. } => (3, String::new()),
        _ => (0, String::new()),
    };
    ui.set_mutation_busy(true);
    ui.set_mutation_message("".into());
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        // Never reconnect or resend a mutation after an absent acknowledgement.
        let result = noir_ipc::request(&request);
        let _ = weak.upgrade_in_event_loop(move |ui| {
            ui.set_mutation_busy(false);
            match result {
                Ok(snapshot) if snapshot.failed == Some(false) => {
                    if let Request::SetWaveOptions { .. } = &request {
                        crate::wave::saved(&ui);
                        ui.set_wave_notice("".into());
                        return;
                    }
                    match &request {
                        Request::SetLiked { id, liked } => {
                            // Only the heart changes; the current page and its scroll stay put.
                            apply_liked(&ui, id, *liked);
                            if current_is(&ui, id) {
                                ui.set_now_liked(*liked);
                                if *liked {
                                    ui.set_now_disliked(false);
                                }
                            }
                            if !ui.get_rating_key().is_empty() {
                                ui.invoke_load_rating();
                            }
                            ui.set_editor_mode(0);
                            ui.set_mutation_message("".into());
                            return;
                        }
                        Request::SetDisliked { id, disliked } => {
                            if current_is(&ui, id) {
                                ui.set_now_disliked(*disliked);
                                if *disliked {
                                    ui.set_now_liked(false);
                                }
                            }
                            if !ui.get_rating_key().is_empty() {
                                ui.invoke_load_rating();
                            }
                            ui.set_editor_mode(0);
                            ui.set_mutation_message("".into());
                            return;
                        }
                        _ => {}
                    }
                    ui.set_editor_mode(0);
                    ui.set_mutation_message("".into());
                    ui.invoke_library_changed(kind, title.into());
                }
                result => {
                    if result.as_ref().map_or(true, |s| s.failed.is_none() || s.mutation_uncertain) { ui.set_mutation_blocked(true); }
                    let wave_save = matches!(request,Request::SetWaveOptions{..});
                    if wave_save && result.as_ref().is_ok_and(|s| s.failed == Some(true)) {
                        ui.set_wave_save_disabled(true);
                    }
                    let message = result.ok().map(|s| s.status).unwrap_or_else(|| if wave_save {
                        "Нет ответа от плеера. После перезапуска проверьте настройки волны.".into()
                    } else  { "Результат неизвестен; повтор заблокирован до повторного открытия окна. Перед новым действием проверьте библиотеку.".into() });
                    ui.set_wave_notice(message.clone().into());
                    ui.set_status(message.clone().into());
                    ui.set_mutation_message(message.into());
                }
            }
        });
    });
}

fn show_selection(ui: &AppWindow, selection: &crate::state::Selection) {
    let tracks = ui.get_tracks();
    let model = tracks
        .as_any()
        .downcast_ref::<VecModel<crate::TrackData>>()
        .unwrap();
    for (index, mut track) in model.iter().enumerate() {
        let selected = selection.rows.contains(&index);
        if track.selected != selected {
            track.selected = selected;
            model.set_row_data(index, track);
        }
    }
    ui.set_selected_count(selection.rows.len() as i32);
}

pub(super) fn attach(ui: &AppWindow, controller: Controller) {
    ui.set_playlist_bulk_limit(noir_domain::MAX_PLAYLIST_ADD_TRACKS as i32);
    let bulk = Rc::new(RefCell::new(Vec::<MediaId>::new()));
    let entries_context = Rc::new(RefCell::new(None::<(i64, Vec<noir_domain::PlaylistEntry>)>));
    let selection = Rc::new(RefCell::new(crate::state::Selection::default()));
    let selected = selection.clone();
    let weak = ui.as_weak();
    ui.on_select_track(move |index, control, shift| {
        if let Some(ui) = weak.upgrade() {
            let mut selected = selected.borrow_mut();
            selected.click(index as usize, ui.get_tracks().row_count(), control, shift);
            show_selection(&ui, &selected);
        }
    });
    let selected = selection.clone();
    let weak = ui.as_weak();
    ui.on_select_all_tracks(move || {
        if let Some(ui) = weak.upgrade() {
            let mut selected = selected.borrow_mut();
            selected.all(ui.get_tracks().row_count());
            show_selection(&ui, &selected);
        }
    });
    let weak = ui.as_weak();
    ui.on_clear_selection(move || {
        selection.borrow_mut().clear();
        if let Some(ui) = weak.upgrade() {
            show_selection(&ui, &selection.borrow());
        }
    });
    let filter = controller.clone();
    ui.on_collection_changed(move || {
        if let Some(ui) = filter.ui.upgrade() {
            let mut state = filter.state.lock().unwrap();
            if matches!(state.view, View::Collection) {
                state.restore_scroll = None;
                ui.set_list_scroll(0.0);
                crate::catalog::set_tracks(&ui, &state.pages.items);
            }
        }
    });
    let filter = controller.clone();
    ui.on_saved_catalog_changed(move || {
        if let Some(ui) = filter.ui.upgrade() {
            let mut state = filter.state.lock().unwrap();
            if matches!(state.view, View::Saved(_) | View::Playlists) {
                state.restore_scroll = None;
                ui.set_list_scroll(0.0);
                crate::catalog::show(&ui, &state.catalog.items);
            }
        }
    });
    let layout = controller.clone();
    ui.on_catalog_layout_changed(move || {
        if let Some(ui) = layout.ui.upgrade() {
            crate::catalog::show(&ui, &layout.state.lock().unwrap().catalog.items);
        }
    });
    let pins = controller.clone();
    ui.on_set_local_pin(move |kind, provider, value, pinned| {
        let Some(ui) = pins.ui.upgrade() else { return; };
        if ui.get_local_pin_busy() || !ui.get_local_pins_supported() { return; }
        let request = Request::SetLocalPin { pin: noir_domain::LocalPin { category: crate::catalog::category_from_index(kind), id: id(provider,value) }, pinned };
        if request.validate().is_err() { return; }
        ui.set_local_pin_busy(true);
        let weak = ui.as_weak();
        let state = pins.state.clone();
        std::thread::spawn(move || {
            let result = noir_ipc::request(&request);
            let _ = weak.upgrade_in_event_loop(move |ui| {
                ui.set_local_pin_busy(false);
                match result {
                    Ok(snapshot) if snapshot.failed == Some(false) => {
                        crate::catalog::set_pins(&ui, &snapshot);
                        crate::catalog::show(&ui, &state.lock().unwrap().catalog.items);
                    }
                    _ => {
                        ui.set_local_pins_supported(false);
                        ui.invoke_show_error("Локальное закрепление не подтверждено. Обнови страницу перед следующим действием.".into());
                    }
                }
            });
        });
    });
    let context = Rc::new(RefCell::new(None::<MediaId>));
    let saved_ui = ui.as_weak();
    ui.on_set_entity_saved(move |saved| {
        let Some(ui) = saved_ui.upgrade() else {
            return;
        };
        if !ui.get_entity_saved_supported()
            || !ui.get_entity_saved_known()
            || ui.get_loading()
            || ui.get_loading_more()
            || ui.get_view_failed()
            || !matches!(ui.get_view(), 5 | 6)
        {
            return;
        }
        let target = ui.get_entity_artwork();
        mutate(
            &ui,
            Request::SetEntitySaved {
                category: crate::catalog::category_from_index(target.kind),
                id: id(target.provider, target.id),
                saved,
            },
        );
    });
    let reorder = controller.clone();
    ui.on_move_playlist_entry(move |from, delta| {
        let Some(ui) = reorder.ui.upgrade() else {
            return;
        };
        if !ui.get_playlist_move_available()
            || ui.get_loading()
            || ui.get_loading_more()
            || ui.get_has_next()
            || ui.get_view_failed()
            || ui.get_mutation_busy()
            || ui.get_mutation_blocked()
        {
            return;
        }
        let request = {
            let state = reorder.state.lock().unwrap();
            let View::Playlist(playlist, _, true) = &state.view else {
                return;
            };
            let Some(revision) = state.playlist_revision else {
                return;
            };
            let Ok(from) = usize::try_from(from) else {
                return;
            };
            let Some(track) = state.pages.items.get(from) else {
                return;
            };
            let to = (from as i64 + i64::from(delta)).clamp(0, state.pages.items.len() as i64 - 1)
                as usize;
            if from == to {
                return;
            }
            Request::MovePlaylistEntry {
                playlist: playlist.clone(),
                revision,
                entry: noir_domain::PlaylistEntry {
                    index: from,
                    id: id(track.provider.clone(), track.id.clone()),
                },
                to,
            }
        };
        mutate(&ui, request);
    });
    let captured = context.clone();
    let captured_bulk = bulk.clone();
    let captured_entries = entries_context.clone();
    let capture_ui = ui.as_weak();
    let state = controller.state.clone();
    ui.on_capture_editor(move || {
        *captured.borrow_mut() = match &state.lock().unwrap().view {
            View::Playlist(id, _, _) => Some(id.clone()),
            _ => None,
        };
        if let Some(ui) = capture_ui.upgrade()
            && ui.get_editor_mode() == 5
        {
            let tracks = ui
                .get_tracks()
                .iter()
                .filter(|track| track.selected)
                .map(|track| id(track.provider, track.id))
                .collect::<Vec<_>>();
            ui.set_bulk_count(tracks.len() as i32);
            *captured_bulk.borrow_mut() = tracks;
        }
        if let Some(ui) = capture_ui.upgrade() {
            let revision = state.lock().unwrap().playlist_revision;
            let entries = if ui.get_editor_mode() == 6 {
                ui.get_tracks()
                    .iter()
                    .enumerate()
                    .filter(|(_, track)| track.selected)
                    .map(|(index, track)| noir_domain::PlaylistEntry {
                        index,
                        id: id(track.provider, track.id),
                    })
                    .collect::<Vec<_>>()
            } else if ui.get_editor_mode() == 1 {
                vec![noir_domain::PlaylistEntry {
                    index: ui.get_target_index() as usize,
                    id: id(ui.get_target_provider(), ui.get_target_id()),
                }]
            } else {
                Vec::new()
            };
            if ui.get_editor_mode() == 6 {
                ui.set_bulk_count(entries.len() as i32);
            }
            *captured_entries.borrow_mut() = revision
                .filter(|_| !entries.is_empty())
                .map(|revision| (revision, entries));
        }
    });
    let changed = controller.clone();
    ui.on_library_changed(move |kind, title| {
        if kind == 1 || kind == 3 {
            changed.navigate(View::Playlists);
        } else if kind == 2 {
            let view = changed.state.lock().unwrap().view.clone();
            if let View::Playlist(id, _, editable) = view {
                changed.navigate(View::Playlist(id, title.into(), editable));
            }
        } else {
            changed.refresh();
        }
    });
    let weak = ui.as_weak();
    ui.on_set_liked(move |provider, value, liked| {
        if let Some(ui) = weak.upgrade() {
            mutate(
                &ui,
                Request::SetLiked {
                    id: id(provider, value),
                    liked,
                },
            );
        }
    });
    let weak = ui.as_weak();
    ui.on_choose_playlist(move || {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        if ui.get_mutation_busy() {
            return;
        }
        ui.set_mutation_busy(true);
        ui.set_playlist_choices(slint::ModelRc::default());
        ui.set_mutation_message("".into());
        PLAYLISTS.with(|p| p.borrow_mut().clear());
        // Model storage stays on the UI thread; the response arrives through a callback.
        let weak = ui.as_weak();
        std::thread::spawn(move || {
            let result = noir_ipc::request(&Request::Playlists);
            let _ = weak.upgrade_in_event_loop(move |ui| {
                ui.set_mutation_busy(false);
                match result {
                    Ok(s) if s.failed == Some(false) => {
                        let names: Vec<_> =
                            s.playlists.iter().map(|p| p.title.clone().into()).collect();
                        ui.set_playlist_choices(Rc::new(VecModel::from(names)).into());
                        ui.set_playlist_choice(0);
                        // IDs are passed only within the local UI callback, never printed.
                        PLAYLISTS.with(|p| {
                            *p.borrow_mut() = s.playlists.into_iter().map(|p| p.id).collect()
                        });
                        if ui.get_playlist_choices().row_count() == 0 {
                            ui.set_mutation_message(
                                "Сначала создайте плейлист в разделе «Плейлисты».".into(),
                            );
                        }
                    }
                    result => ui.set_mutation_message(
                        result
                            .ok()
                            .map(|s| s.status)
                            .unwrap_or_else(|| "Не удалось загрузить плейлисты.".into())
                            .into(),
                    ),
                }
            });
        });
    });
    let weak = ui.as_weak();
    ui.on_add_to_playlist(move |index, provider, value| {
        if let Some(ui) = weak.upgrade() {
            let playlist = PLAYLISTS.with(|p| p.borrow().get(index as usize).cloned());
            if let Some(playlist) = playlist {
                mutate(
                    &ui,
                    Request::AddToPlaylist {
                        playlist,
                        track: id(provider, value),
                    },
                );
            }
        }
    });
    let weak = ui.as_weak();
    ui.on_add_selected_to_playlist(move |index| {
        if let Some(ui) = weak.upgrade()
            && let Some(playlist) = PLAYLISTS.with(|p| p.borrow().get(index as usize).cloned())
        {
            mutate(
                &ui,
                Request::AddTracksToPlaylist {
                    playlist,
                    tracks: bulk.borrow().clone(),
                },
            );
        }
    });
    let current = context.clone();
    let single_entries = entries_context.clone();
    let weak = ui.as_weak();
    ui.on_remove_from_playlist(move |provider, value| {
        if let Some(ui) = weak.upgrade()
            && let Some(playlist) = current.borrow().clone()
            && let Some((revision, entries)) = single_entries.borrow().clone()
            && entries
                .first()
                .is_some_and(|entry| entry.id == id(provider, value))
        {
            mutate(
                &ui,
                Request::RemovePlaylistEntries {
                    playlist,
                    revision,
                    entries,
                },
            );
        }
    });
    let current = context.clone();
    let weak = ui.as_weak();
    ui.on_remove_selected_from_playlist(move || {
        if let Some(ui) = weak.upgrade()
            && let Some(playlist) = current.borrow().clone()
            && let Some((revision, entries)) = entries_context.borrow().clone()
        {
            mutate(
                &ui,
                Request::RemovePlaylistEntries {
                    playlist,
                    revision,
                    entries,
                },
            );
        }
    });
    let weak = ui.as_weak();
    let deleting = context.clone();
    let delete_ui = ui.as_weak();
    ui.on_delete_playlist(move || {
        if let Some(ui) = delete_ui.upgrade()
            && let Some(id) = deleting.borrow().clone()
        {
            mutate(&ui, Request::DeletePlaylist { id });
        }
    });
    let description_context = context.clone();
    let description_ui = ui.as_weak();
    ui.on_save_playlist_description(move |description| {
        if let Some(ui) = description_ui.upgrade()
            && ui.get_playlist_description_supported()
            && ui.get_playlist_editable()
            && !ui.get_loading()
            && !ui.get_view_failed()
            && let Some(id) = description_context.borrow().clone()
        {
            mutate(
                &ui,
                Request::SetPlaylistDescription {
                    id,
                    description: description.into(),
                },
            );
        }
    });
    ui.on_save_playlist(move |create, title| {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let request = if create {
            Request::CreatePlaylist {
                title: title.into(),
            }
        } else {
            let Some(id) = context.borrow().clone() else {
                return;
            };
            Request::RenamePlaylist {
                id,
                title: title.into(),
            }
        };
        mutate(&ui, request);
    });
}
thread_local! { static PLAYLISTS: RefCell<Vec<MediaId>> = const { RefCell::new(Vec::new()) }; }

#[cfg(test)]
mod tests {
    use super::*;

    fn track(provider: &str, id: &str, liked: bool) -> crate::TrackData {
        crate::TrackData {
            provider: provider.into(),
            id: id.into(),
            title: "Track".into(),
            artists: "Artist".into(),
            album: "Album".into(),
            added: "".into(),
            duration: "3:00".into(),
            unavailable: false,
            liked,
            selected: false,
        }
    }

    #[test]
    fn liked_updates_only_matching_rows_in_place() {
        let target = MediaId {
            provider: "yandex".into(),
            value: "7".into(),
        };
        let rows = VecModel::from(vec![
            track("yandex", "7", false),
            track("yandex", "8", true),
            track("local", "7", false),
        ]);
        apply_track_liked(&rows, &target, true);
        assert!(rows.row_data(0).unwrap().liked);
        assert!(rows.row_data(1).unwrap().liked);
        assert!(!rows.row_data(2).unwrap().liked);
        assert_eq!(rows.row_data(1).unwrap().id.as_str(), "8");
        apply_track_liked(&rows, &target, false);
        assert!(!rows.row_data(0).unwrap().liked);
        assert!(rows.row_data(1).unwrap().liked);
    }
}

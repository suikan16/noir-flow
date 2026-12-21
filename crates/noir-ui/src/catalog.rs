use crate::{AppWindow, CatalogData};
use noir_domain::{CatalogPage, SearchCategory};
use slint::{Model, VecModel};
use std::rc::Rc;

pub fn category_index(category: SearchCategory) -> i32 {
    match category {
        SearchCategory::All => 0,
        SearchCategory::Tracks => 1,
        SearchCategory::Albums => 2,
        SearchCategory::Artists => 3,
        SearchCategory::Playlists => 4,
    }
}
pub fn category_from_index(index: i32) -> SearchCategory {
    match index {
        1 => SearchCategory::Tracks,
        2 => SearchCategory::Albums,
        3 => SearchCategory::Artists,
        4 => SearchCategory::Playlists,
        _ => SearchCategory::All,
    }
}
pub fn rows(page: &CatalogPage, artist_page: bool) -> Vec<CatalogData> {
    let mut rows = Vec::new();
    if !artist_page {
        for track in &page.tracks {
            rows.push(CatalogData {
                kind: 1,
                provider: track.id.provider.clone().into(),
                id: track.id.value.clone().into(),
                title: track.title.clone().into(),
                subtitle: track.artists.clone().into(),
                label: "Трек".into(),
                available: track.available,
                ..Default::default()
            });
        }
    }
    for album in &page.albums {
        rows.push(CatalogData {
            kind: 2,
            provider: album.id.provider.clone().into(),
            id: album.id.value.clone().into(),
            title: album.title.clone().into(),
            subtitle: format!(
                "{}{}",
                album.artists,
                album.year.map_or(String::new(), |y| format!(" · {y}"))
            )
            .into(),
            label: "Альбом".into(),
            available: true,
            ..Default::default()
        });
    }
    for artist in page.artists.iter().skip(usize::from(artist_page)) {
        rows.push(CatalogData {
            kind: 3,
            provider: artist.id.provider.clone().into(),
            id: artist.id.value.clone().into(),
            title: artist.name.clone().into(),
            subtitle: artist.description.clone().into(),
            label: "Исполнитель".into(),
            available: true,
            ..Default::default()
        });
    }
    for playlist in &page.playlists {
        rows.push(CatalogData {
            kind: 4,
            provider: playlist.id.provider.clone().into(),
            id: playlist.id.value.clone().into(),
            title: playlist.title.clone().into(),
            subtitle: format!("{} треков", playlist.track_count).into(),
            label: "Плейлист".into(),
            available: true,
            ..Default::default()
        });
    }
    if let Some((kind, id)) = &page.best {
        if let Some(row) = rows.iter_mut().find(|row| {
            row.kind == category_index(*kind)
                && row.id.as_str() == id.value
                && row.provider.as_str() == id.provider
        }) {
            row.best = true;
        }
        rows.sort_by_key(|row| !row.best);
    }
    let mut previous = None;
    for row in &mut rows {
        let group = if row.best { 0 } else { row.kind };
        row.section_start = previous != Some(group);
        row.section = match group {
            0 => "Лучшее совпадение",
            1 => "Треки",
            2 => "Альбомы",
            3 => "Исполнители",
            _ => "Плейлисты",
        }
        .into();
        previous = Some(group);
    }
    rows
}
pub fn show(ui: &AppWindow, rows: &[CatalogData]) {
    let section = ui.get_entity_section();
    let filtered = rows
        .iter()
        .filter(|row| ui.get_view() != 6 || row.kind == if section == 2 { 3 } else { 2 })
        .cloned()
        .map(|mut row| {
            row.pinned = ui.get_local_pins().iter().any(|pin| {
                pin.kind == row.kind && pin.provider == row.provider && pin.id == row.id
            });
            row
        })
        .filter(|row| !matches!(ui.get_view(), 2 | 7 | 8) || !ui.get_pinned_only() || row.pinned)
        .collect::<Vec<_>>();
    let filtered = if matches!(ui.get_view(), 2 | 7 | 8) {
        saved_rows(
            &filtered,
            ui.get_saved_query().as_str(),
            ui.get_saved_sort(),
        )
    } else {
        filtered
    };
    ui.set_catalog_grid_slots(
        Rc::new(VecModel::from(
            (0..ui.get_catalog_columns().max(1)).collect::<Vec<_>>(),
        ))
        .into(),
    );
    ui.set_catalog_grid_starts(
        Rc::new(VecModel::from(
            (0..filtered.len())
                .step_by(ui.get_catalog_columns().max(1) as usize)
                .map(|i| i as i32)
                .collect::<Vec<_>>(),
        ))
        .into(),
    );
    ui.set_catalog_items(Rc::new(VecModel::from(filtered)).into());
}
pub fn set_pins(ui: &AppWindow, snapshot: &noir_domain::Snapshot) {
    ui.set_local_pins_supported(snapshot.local_pins_supported);
    ui.set_local_pins(
        Rc::new(VecModel::from(
            snapshot
                .local_pins
                .iter()
                .map(|pin| crate::ArtworkData {
                    kind: category_index(pin.category),
                    provider: pin.id.provider.clone().into(),
                    id: pin.id.value.clone().into(),
                })
                .collect::<Vec<_>>(),
        ))
        .into(),
    );
}
fn saved_rows(rows: &[CatalogData], query: &str, sort: i32) -> Vec<CatalogData> {
    let query = query.to_lowercase();
    let words = query.split_whitespace().collect::<Vec<_>>();
    let mut rows = rows
        .iter()
        .filter(|row| {
            words.is_empty() || {
                let metadata = format!("{} {}", row.title, row.subtitle).to_lowercase();
                words.iter().all(|word| metadata.contains(word))
            }
        })
        .cloned()
        .collect::<Vec<_>>();
    if sort == 1 {
        rows.sort_by_cached_key(|row| row.title.to_lowercase());
    }
    rows.sort_by_key(|row| !row.pinned);
    rows
}
fn collection_tracks(tracks: &[crate::TrackData], query: &str, sort: i32) -> Vec<crate::TrackData> {
    let query = query.to_lowercase();
    let words = query.split_whitespace().collect::<Vec<_>>();
    let mut tracks = tracks
        .iter()
        .filter(|track| {
            words.is_empty() || {
                let metadata =
                    format!("{} {} {}", track.title, track.artists, track.album).to_lowercase();
                words.iter().all(|word| metadata.contains(word))
            }
        })
        .cloned()
        .collect::<Vec<_>>();
    if (1..=3).contains(&sort) {
        tracks.sort_by_cached_key(|track| match sort {
            1 => track.title.to_lowercase(),
            2 => track.artists.to_lowercase(),
            _ => track.album.to_lowercase(),
        });
    }
    tracks
}
pub fn set_tracks(ui: &AppWindow, tracks: &[crate::TrackData]) {
    ui.set_track_total(tracks.len() as i32);
    let tracks = if ui.get_view() == 0 {
        collection_tracks(
            tracks,
            ui.get_collection_query().as_str(),
            ui.get_collection_sort(),
        )
    } else {
        tracks.to_vec()
    };
    ui.get_tracks()
        .as_any()
        .downcast_ref::<VecModel<crate::TrackData>>()
        .unwrap()
        .set_vec(tracks);
    ui.invoke_clear_selection();
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pinned_saved_entities_precede_unpinned_in_both_sort_orders() {
        let rows = vec![
            CatalogData {
                id: "1".into(),
                title: "Alpha".into(),
                ..Default::default()
            },
            CatalogData {
                id: "2".into(),
                title: "Zulu".into(),
                pinned: true,
                ..Default::default()
            },
            CatalogData {
                id: "3".into(),
                title: "Beta".into(),
                pinned: true,
                ..Default::default()
            },
        ];
        let ids = |sort| {
            saved_rows(&rows, "", sort)
                .into_iter()
                .map(|r| r.id.to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(0), ["2", "3", "1"]);
        assert_eq!(ids(1), ["3", "2", "1"]);
    }
    #[test]
    fn saved_filter_uses_loaded_metadata_and_stable_sort_without_changing_ids() {
        let rows = vec![
            CatalogData {
                id: "1".into(),
                title: "Я".into(),
                subtitle: "Луна · 2026".into(),
                ..Default::default()
            },
            CatalogData {
                id: "2".into(),
                title: "Сны".into(),
                subtitle: "Луна · 2025".into(),
                ..Default::default()
            },
            CatalogData {
                id: "3".into(),
                title: "сны".into(),
                subtitle: "Луна · 2024".into(),
                ..Default::default()
            },
        ];
        let ids = |query, sort| {
            saved_rows(&rows, query, sort)
                .iter()
                .map(|r| r.id.to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(ids("  ЛУНА   2025 ", 0), ["2"]);
        assert_eq!(ids("СНЫ", 1), ["2", "3"]);
        assert_eq!(ids("", 1), ["2", "3", "1"]);
        assert_eq!(ids("", 0), ["1", "2", "3"]);
        assert!(ids("нет совпадений", 0).is_empty());
        assert_eq!(rows[0].id.as_str(), "1");
    }
    #[test]
    fn collection_filter_matches_all_words_across_metadata_without_changing_source() {
        let tracks = vec![
            crate::TrackData {
                id: "1".into(),
                title: "Ночной свет".into(),
                artists: "Луна".into(),
                album: "Сны".into(),
                ..Default::default()
            },
            crate::TrackData {
                id: "2".into(),
                title: "Свет".into(),
                artists: "Другой".into(),
                ..Default::default()
            },
        ];
        let filtered = collection_tracks(&tracks, "  ЛУНА   свет  ", 0);
        assert_eq!(
            filtered.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
            ["1"]
        );
        assert_eq!(collection_tracks(&tracks, "сны", 0).len(), 1);
        assert!(collection_tracks(&tracks, "нет совпадений", 0).is_empty());
        assert_eq!(tracks.len(), 2);
    }
    #[test]
    fn collection_sort_is_stable_and_preserves_duplicate_occurrences_and_default_order() {
        let tracks = vec![
            crate::TrackData {
                id: "1".into(),
                title: "Я".into(),
                artists: "Б".into(),
                album: "А".into(),
                ..Default::default()
            },
            crate::TrackData {
                id: "2".into(),
                title: "А".into(),
                artists: "А".into(),
                album: "Б".into(),
                ..Default::default()
            },
            crate::TrackData {
                id: "2".into(),
                title: "а".into(),
                artists: "А".into(),
                album: "Б".into(),
                ..Default::default()
            },
        ];
        let ids = |sort| {
            collection_tracks(&tracks, "", sort)
                .iter()
                .map(|t| t.id.to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(0), ["1", "2", "2"]);
        assert_eq!(ids(1), ["2", "2", "1"]);
        assert_eq!(ids(2), ["2", "2", "1"]);
        assert_eq!(ids(3), ["1", "2", "2"]);
        assert_eq!(ids(99), ids(0));
    }
    #[test]
    fn all_results_have_one_header_per_group_and_separate_best_match() {
        let id = |n: &str| noir_domain::MediaId {
            provider: "yandex".into(),
            value: n.into(),
        };
        let page = CatalogPage {
            tracks: vec![
                noir_domain::Track {
                    id: id("1"),
                    ..Default::default()
                },
                noir_domain::Track {
                    id: id("2"),
                    ..Default::default()
                },
            ],
            albums: vec![
                noir_domain::Album {
                    id: id("3"),
                    ..Default::default()
                },
                noir_domain::Album {
                    id: id("4"),
                    ..Default::default()
                },
            ],
            artists: vec![noir_domain::Artist {
                id: id("5"),
                ..Default::default()
            }],
            best: Some((SearchCategory::Albums, id("3"))),
            ..Default::default()
        };
        let rows = rows(&page, false);
        let headers = rows
            .iter()
            .filter(|row| row.section_start)
            .map(|row| row.section.as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            headers,
            ["Лучшее совпадение", "Треки", "Альбомы", "Исполнители"]
        );
        assert_eq!(
            rows.iter()
                .filter(|row| row.kind == 1 && row.section_start)
                .count(),
            1
        );
        assert_eq!(rows[0].label.as_str(), "Альбом");
    }
    #[test]
    fn best_match_is_first_and_artist_page_excludes_its_own_link() {
        let id = noir_domain::MediaId {
            provider: "yandex".into(),
            value: "4".into(),
        };
        let page = CatalogPage {
            tracks: vec![noir_domain::Track {
                id: id.clone(),
                title: "Track".into(),
                ..Default::default()
            }],
            albums: vec![noir_domain::Album {
                id: id.clone(),
                title: "Album".into(),
                ..Default::default()
            }],
            artists: vec![
                noir_domain::Artist {
                    id: id.clone(),
                    name: "Self".into(),
                    ..Default::default()
                },
                noir_domain::Artist {
                    id: noir_domain::MediaId {
                        value: "5".into(),
                        ..id.clone()
                    },
                    name: "Related".into(),
                    ..Default::default()
                },
            ],
            best: Some((SearchCategory::Albums, id)),
            ..Default::default()
        };
        let search = rows(&page, false);
        assert_eq!(search[0].kind, 2);
        assert!(search[0].best);
        let artist = rows(&page, true);
        assert!(
            artist
                .iter()
                .all(|row| row.kind != 1 && row.title != "Self")
        );
        assert!(artist.iter().any(|row| row.title == "Related"));
    }
}

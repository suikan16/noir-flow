use super::*;
use noir_domain::{Album, Artist, CatalogPage, SearchCategory};
pub(super) struct ArtworkRefs {
    entries: HashMap<(SearchCategory, String), Option<Vec<String>>>,
    order: std::collections::VecDeque<(SearchCategory, String)>,
}
impl ArtworkRefs {
    pub(super) fn new() -> Self {
        Self {
            entries: HashMap::new(),
            order: std::collections::VecDeque::new(),
        }
    }
    pub(super) fn get(&self, key: &(SearchCategory, String)) -> Option<&Option<Vec<String>>> {
        self.entries.get(key)
    }
    pub(super) fn contains_key(&self, key: &(SearchCategory, String)) -> bool {
        self.entries.contains_key(key)
    }
    fn insert(&mut self, key: (SearchCategory, String), value: Option<Vec<String>>) {
        if self.entries.contains_key(&key) {
            if let Some(index) = self.order.iter().position(|stored| stored == &key) {
                self.order.remove(index);
            }
        } else if self.entries.len() >= 4096
            && let Some(old) = self.order.pop_front()
        {
            self.entries.remove(&old);
        }
        self.order.push_back(key.clone());
        self.entries.insert(key, value);
    }
}

pub(super) fn remember_artwork(
    refs: &mut ArtworkRefs,
    category: SearchCategory,
    id: &MediaId,
    cover: Option<String>,
) {
    let key = (category, id.value.clone());
    // shortcut: bounded private refs; revisit the metadata page after entity refs are evicted.
    refs.insert(
        key,
        cover.filter(|url| url.len() <= 1024).map(|url| vec![url]),
    );
}
pub(super) fn map_track_artwork(
    track: yamuse::models::Track,
    refs: &mut ArtworkRefs,
) -> Result<Track, ProviderError> {
    let cover = track.cover_url("200x200").or_else(|| {
        track
            .albums
            .first()
            .and_then(|album| album.cover_url("200x200"))
    });
    let track = map_track(track)?;
    remember_artwork(refs, SearchCategory::Tracks, &track.id, cover);
    Ok(track)
}
pub(super) fn map_album_artwork(
    album: yamuse::models::Album,
    refs: &mut ArtworkRefs,
) -> Result<Album, ProviderError> {
    let cover = album.cover_url("200x200");
    let album = map_album(album)?;
    remember_artwork(refs, SearchCategory::Albums, &album.id, cover);
    Ok(album)
}
fn map_artist_artwork(
    artist: yamuse::models::Artist,
    refs: &mut ArtworkRefs,
) -> Result<Artist, ProviderError> {
    let cover = artist.cover_url("200x200");
    let artist = map_artist(artist)?;
    remember_artwork(refs, SearchCategory::Artists, &artist.id, cover);
    Ok(artist)
}
pub(super) fn map_playlist_artwork(
    playlist: &yamuse::models::Playlist,
    fallback_uid: Option<i64>,
    refs: &mut ArtworkRefs,
) -> Result<Playlist, ProviderError> {
    let playlist_cover = playlist.cover.as_ref();
    let cover = playlist
        .cover
        .as_ref()
        .and_then(|cover| cover.url("200x200"));
    let playlist = map_playlist(playlist, fallback_uid)?;
    let images = cover.map(|url| vec![url]).or_else(|| {
        let cover = playlist_cover?;
        let urls: Vec<_> = cover
            .items_uri
            .iter()
            .take(4)
            .map(|uri| yamuse::models::normalize_image_url(uri, "200x200"))
            .collect();
        (!urls.is_empty()).then_some(urls)
    });
    refs.insert(
        (SearchCategory::Playlists, playlist.id.value.clone()),
        images.filter(|urls| urls.iter().all(|url| url.len() <= 1024)),
    );
    Ok(playlist)
}

#[derive(Clone)]
pub(super) enum SavedAlbum {
    Metadata(Album),
    Reference(String),
}

fn artist_parse_error(raw: &serde_json::Value) -> ProviderError {
    if !raw.get("artist").is_some_and(|v| v.is_object())
        || serde_json::from_value::<yamuse::models::Artist>(raw["artist"].clone()).is_err()
    {
        return ProviderError("Некорректные основные сведения об исполнителе.");
    }
    if !raw.get("popularTracks").is_some_and(|v| v.is_array())
        || serde_json::from_value::<Vec<yamuse::models::Track>>(raw["popularTracks"].clone())
            .is_err()
    {
        return ProviderError("Некорректный список популярных треков исполнителя.");
    }
    if raw
        .get("albums")
        .is_some_and(|v| serde_json::from_value::<Vec<yamuse::models::Album>>(v.clone()).is_err())
    {
        return ProviderError("Некорректный список альбомов исполнителя.");
    }
    if raw
        .get("similarArtists")
        .is_some_and(|v| serde_json::from_value::<Vec<yamuse::models::Artist>>(v.clone()).is_err())
    {
        return ProviderError("Некорректный список похожих исполнителей.");
    }
    ProviderError("Некорректные дополнительные сведения об исполнителе.")
}
fn parse_artist_info(raw: serde_json::Value) -> Result<yamuse::models::BriefInfo, ProviderError> {
    if !raw.get("artist").is_some_and(|v| v.is_object())
        || !raw.get("popularTracks").is_some_and(|v| v.is_array())
    {
        return Err(artist_parse_error(&raw));
    }
    // Unused upstream fields must not make the four displayed sections unreadable.
    let fields = ["artist", "popularTracks", "albums", "similarArtists"]
        .into_iter()
        .filter_map(|key| raw.get(key).map(|value| (key.to_owned(), value.clone())))
        .collect::<serde_json::Map<_, _>>();
    serde_json::from_value(serde_json::Value::Object(fields)).map_err(|_| artist_parse_error(&raw))
}

fn category_key(category: SearchCategory) -> &'static str {
    match category {
        SearchCategory::All => "all",
        SearchCategory::Tracks => "track",
        SearchCategory::Albums => "album",
        SearchCategory::Artists => "artist",
        SearchCategory::Playlists => "playlist",
    }
}
fn map_album(album: yamuse::models::Album) -> Result<Album, ProviderError> {
    let id = album.id.filter(|id| *id > 0).ok_or(INVALID)?;
    Ok(Album {
        id: media_id(id.to_string()),
        title: display_text(album.title.as_deref(), "Без названия"),
        artists: album
            .artists
            .iter()
            .take(16)
            .filter_map(|a| a.name.as_deref())
            .map(|n| display_text(Some(n), ""))
            .collect::<Vec<_>>()
            .join(", "),
        year: album.year.and_then(|y| u16::try_from(y).ok()),
        release_type: display_text(album.r#type.as_deref(), ""),
        track_count: album
            .track_count
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or_default(),
        description: display_text(album.description.as_deref(), ""),
    })
}
fn map_artist(artist: yamuse::models::Artist) -> Result<Artist, ProviderError> {
    let id = artist
        .id
        .and_then(|id| id.as_number())
        .filter(|id| *id > 0)
        .ok_or(INVALID)?;
    Ok(Artist {
        id: media_id(id.to_string()),
        name: display_text(artist.name.as_deref(), "Неизвестный исполнитель"),
        description: display_text(
            artist.description.as_ref().and_then(|d| d.text.as_deref()),
            "",
        ),
    })
}
pub(super) fn map_playlist(
    playlist: &yamuse::models::Playlist,
    fallback_uid: Option<i64>,
) -> Result<Playlist, ProviderError> {
    let uid = playlist
        .uid
        .filter(|n| *n > 0)
        .or_else(|| {
            playlist
                .owner
                .as_ref()
                .and_then(|o| o.uid)
                .filter(|n| *n > 0)
        })
        .or(fallback_uid.filter(|n| *n > 0))
        .ok_or(INVALID)?;
    let kind = playlist.kind.filter(|n| *n > 0).ok_or(INVALID)?;
    Ok(Playlist {
        id: media_id(format!("{uid}:{kind}")),
        title: display_text(playlist.title.as_deref(), "Без названия"),
        track_count: playlist
            .track_count
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or_default(),
        owner: display_text(
            playlist
                .owner
                .as_ref()
                .and_then(|o| o.display_name.as_deref().or(o.name.as_deref())),
            "",
        ),
        description: display_text(playlist.description.as_deref(), ""),
        revision: playlist.revision.filter(|revision| *revision >= 0),
    })
}
fn block(
    raw: &serde_json::Value,
    key: &str,
    page: u32,
) -> Result<(Vec<serde_json::Value>, bool), ProviderError> {
    let Some(value) = raw.get(key).filter(|v| !v.is_null()) else {
        return Ok((Vec::new(), false));
    };
    let results = value
        .get("results")
        .and_then(|v| v.as_array())
        .ok_or(INVALID)?;
    let size = value
        .get("perPage")
        .or_else(|| raw.get("perPage"))
        .and_then(|v| v.as_u64())
        .unwrap_or(PAGE_SIZE as u64);
    if size == 0 || size > PAGE_SIZE as u64 || results.len() > size as usize {
        return Err(INVALID);
    }
    let more = value
        .get("total")
        .and_then(|v| v.as_u64())
        .map_or(results.len() == size as usize, |total| {
            (u64::from(page) + 1) * size < total
        });
    if more && results.is_empty() {
        return Err(INVALID);
    }
    Ok((results.clone(), more))
}
fn parse_search(
    raw: serde_json::Value,
    category: SearchCategory,
    page: u32,
    refs: &mut ArtworkRefs,
) -> Result<CatalogPage, ProviderError> {
    if page >= 250 {
        return Err(INVALID);
    }
    let key = match category {
        SearchCategory::All => None,
        SearchCategory::Tracks => Some("tracks"),
        SearchCategory::Albums => Some("albums"),
        SearchCategory::Artists => Some("artists"),
        SearchCategory::Playlists => Some("playlists"),
    };
    if !raw.get("text").is_some_and(|v| v.is_string())
        && !key.map_or_else(
            || {
                ["tracks", "albums", "artists", "playlists"]
                    .iter()
                    .any(|k| raw.get(*k).is_some())
            },
            |key| raw.get(key).is_some(),
        )
    {
        return Err(INVALID);
    }
    let mut result = CatalogPage::default();
    let mut more = false;
    if key.is_none() || key == Some("tracks") {
        let (rows, next) = block(&raw, "tracks", page)?;
        result.tracks = rows
            .into_iter()
            .map(|row| {
                serde_json::from_value(row)
                    .map_err(|_| INVALID)
                    .and_then(|track| map_track_artwork(track, refs))
            })
            .collect::<Result<_, _>>()?;
        more |= next;
    }
    if key.is_none() || key == Some("albums") {
        let (rows, next) = block(&raw, "albums", page)?;
        result.albums = rows
            .into_iter()
            .map(|row| {
                serde_json::from_value(row)
                    .map_err(|_| INVALID)
                    .and_then(|album| map_album_artwork(album, refs))
            })
            .collect::<Result<_, _>>()?;
        more |= next;
    }
    if key.is_none() || key == Some("artists") {
        let (rows, next) = block(&raw, "artists", page)?;
        result.artists = rows
            .into_iter()
            .map(|row| {
                serde_json::from_value(row)
                    .map_err(|_| INVALID)
                    .and_then(|artist| map_artist_artwork(artist, refs))
            })
            .collect::<Result<_, _>>()?;
        more |= next;
    }
    if key.is_none() || key == Some("playlists") {
        let (rows, next) = block(&raw, "playlists", page)?;
        let row_count = rows.len();
        result.playlists = rows
            .into_iter()
            .filter_map(|row| {
                let playlist: yamuse::models::Playlist = serde_json::from_value(row).ok()?;
                map_playlist_artwork(&playlist, None, refs).ok()
            })
            .collect();
        if row_count > 0 && result.playlists.is_empty() {
            return Err(INVALID);
        }
        more |= next;
    }
    if category == SearchCategory::All {
        result.tracks.truncate(5);
        result.albums.truncate(5);
        result.artists.truncate(5);
        result.playlists.truncate(5);
        if let Some(best) = raw.get("best") {
            let id = best.get("result").and_then(|v| v.get("id"));
            let value = id
                .and_then(|id| {
                    id.as_i64()
                        .or_else(|| id.as_str().and_then(|s| s.parse().ok()))
                })
                .filter(|n| *n > 0);
            let kind = match best.get("type").and_then(|v| v.as_str()) {
                Some("track") => Some(SearchCategory::Tracks),
                Some("album") => Some(SearchCategory::Albums),
                Some("artist") => Some(SearchCategory::Artists),
                _ => None,
            };
            result.best = kind
                .zip(value)
                .map(|(kind, id)| (kind, media_id(id.to_string())));
        }
    } else {
        // shortcut: at most 250 pages (10,000 rows); widen only with bounded result eviction.
        result.next_page = (more && page < 249).then_some(page + 1);
    }
    Ok(result)
}

impl YandexProvider {
    pub async fn entity_saved(
        &mut self,
        category: SearchCategory,
        id: &MediaId,
    ) -> Result<bool, ProviderError> {
        noir_domain::Request::SetEntitySaved {
            category,
            id: id.clone(),
            saved: false,
        }
        .validate()?;
        self.ready()?;
        let ids = match category {
            SearchCategory::Albums => {
                let response = self.client.liked_albums(Some(self.uid)).await;
                let likes = self.checked(response, Method::SavedAlbums)?;
                if likes.len() > 10_000 {
                    return self.validated(Err(INVALID));
                }
                likes
                    .into_iter()
                    .map(|like| {
                        like.id
                            .as_ref()
                            .and_then(|id| id.as_number())
                            .or_else(|| like.album.as_ref().and_then(|album| album.id))
                            .filter(|id| *id > 0)
                            .ok_or(INVALID)
                    })
                    .collect::<Result<Vec<_>, _>>()
            }
            SearchCategory::Artists => {
                let response = self.client.liked_artists(Some(self.uid)).await;
                let artists = self.checked(response, Method::SavedArtists)?;
                if artists.len() > 10_000 {
                    return self.validated(Err(INVALID));
                }
                artists
                    .into_iter()
                    .map(|artist| {
                        artist
                            .id
                            .as_ref()
                            .and_then(|id| id.as_number())
                            .filter(|id| *id > 0)
                            .ok_or(INVALID)
                    })
                    .collect::<Result<Vec<_>, _>>()
            }
            _ => return Err(INVALID),
        };
        let ids = self.validated(ids)?;
        Ok(ids.contains(&id.value.parse::<i64>().map_err(|_| INVALID)?))
    }
    async fn saved_albums_page(&mut self, page: u32) -> Result<CatalogPage, ProviderError> {
        if page == 0 || self.saved_album_refs.is_none() {
            let response = self.client.liked_albums(Some(self.uid)).await;
            let likes = self
                .checked(response, Method::SavedAlbums)
                .map_err(|error| {
                    if error == INVALID {
                        ProviderError("Не удалось разобрать список избранных альбомов.")
                    } else {
                        error
                    }
                })?;
            if likes.len() > 10_000 {
                return self.validated(Err(INVALID));
            }
            let refs = likes
                .into_iter()
                .map(|like| {
                    if let Some(album) = like.album {
                        return map_album_artwork(album, &mut self.artwork_refs)
                            .map(SavedAlbum::Metadata);
                    }
                    like.id
                        .and_then(|id| id.as_number())
                        .filter(|id| *id > 0)
                        .map(|id| SavedAlbum::Reference(id.to_string()))
                        .ok_or(ProviderError("В избранном альбоме отсутствует ID."))
                })
                .collect::<Result<Vec<_>, _>>();
            self.saved_album_refs = Some(self.validated(refs)?);
        }
        let cached = self.saved_album_refs.as_ref().unwrap();
        let start = (page as usize * PAGE_SIZE).min(cached.len());
        let end = (start + PAGE_SIZE).min(cached.len());
        let more = end < cached.len();
        let missing = cached[start..end]
            .iter()
            .filter_map(|album| match album {
                SavedAlbum::Reference(id) => Some(id.clone()),
                _ => None,
            })
            .collect::<Vec<_>>();
        if !missing.is_empty() {
            let response = self.client.albums(&missing).await;
            let albums = self
                .checked(response, Method::SavedAlbums)
                .map_err(|error| {
                    if error == INVALID {
                        ProviderError("Не удалось разобрать метаданные избранных альбомов.")
                    } else {
                        error
                    }
                })?;
            if albums.len() > missing.len() {
                return self.validated(Err(INVALID));
            }
            let mapped = albums
                .into_iter()
                .map(|album| map_album_artwork(album, &mut self.artwork_refs))
                .collect::<Result<Vec<_>, _>>();
            let mut mapped_by_id = HashMap::new();
            for album in self.validated(mapped)? {
                if !missing.contains(&album.id.value)
                    || mapped_by_id.insert(album.id.value.clone(), album).is_some()
                {
                    return self.validated(Err(INVALID));
                }
            }
            let mut resolved = Vec::new();
            for reference in &self.saved_album_refs.as_ref().unwrap()[start..end] {
                resolved.push(match reference {
                    SavedAlbum::Metadata(album) => SavedAlbum::Metadata(album.clone()),
                    SavedAlbum::Reference(id) => SavedAlbum::Metadata(
                        mapped_by_id
                            .get(id)
                            .cloned()
                            .ok_or(ProviderError("Сохранённый альбом недоступен."))?,
                    ),
                });
            }
            self.saved_album_refs.as_mut().unwrap()[start..end].clone_from_slice(&resolved);
        }
        let albums = self.saved_album_refs.as_ref().unwrap()[start..end]
            .iter()
            .filter_map(|album| match album {
                SavedAlbum::Metadata(album) => Some(album.clone()),
                _ => None,
            })
            .collect();
        Ok(CatalogPage {
            albums,
            next_page: more.then_some(page + 1),
            ..Default::default()
        })
    }
    pub async fn saved_catalog(
        &mut self,
        category: SearchCategory,
        page: u32,
    ) -> Result<CatalogPage, ProviderError> {
        let method = match category {
            SearchCategory::Albums => Method::SavedAlbums,
            SearchCategory::Artists => Method::SavedArtists,
            _ => return Err(ProviderError("Недопустимый раздел сохранённого каталога.")),
        };
        if page >= 250 {
            return Err(INVALID);
        }
        self.enabled(method)?;
        if category == SearchCategory::Albums {
            return self.saved_albums_page(page).await;
        }
        if page == 0
            || self
                .saved_catalog
                .as_ref()
                .is_none_or(|(cached, _)| *cached != category)
        {
            let response = self.client.liked_artists(Some(self.uid)).await;
            let artists = self.checked(response, method)?;
            if artists.len() > 10_000 {
                return self.validated(Err(INVALID));
            }
            let artists = artists
                .into_iter()
                .map(|artist| map_artist_artwork(artist, &mut self.artwork_refs))
                .collect::<Result<Vec<_>, _>>();
            let result = CatalogPage {
                artists: self.validated(artists)?,
                ..Default::default()
            };
            self.saved_catalog = Some((category, result));
        }
        let (_, cached) = self.saved_catalog.as_ref().unwrap();
        let start = page as usize * PAGE_SIZE;
        let artists = cached
            .artists
            .iter()
            .skip(start)
            .take(PAGE_SIZE)
            .cloned()
            .collect();
        Ok(CatalogPage {
            artists,
            next_page: (start + PAGE_SIZE < cached.artists.len()).then_some(page + 1),
            ..Default::default()
        })
    }
    pub async fn search_catalog(
        &mut self,
        query: &str,
        category: SearchCategory,
        page: u32,
    ) -> Result<CatalogPage, ProviderError> {
        noir_domain::Request::SearchCatalog {
            query: query.into(),
            category,
            page,
        }
        .validate()?;
        self.enabled(Method::Search)?;
        if matches!(category, SearchCategory::All | SearchCategory::Tracks)
            && self.collection_ids.is_none()
        {
            self.collection(0).await?;
        }
        let response = self
            .client
            .get_raw(
                "/search",
                Params::new()
                    .add("text", query.trim())
                    .add("type", category_key(category))
                    .add("page", page)
                    .add("page-size", PAGE_SIZE)
                    .add("playlist-in-best", false),
            )
            .await;
        let raw = self.checked(response, Method::Search)?;
        let parsed = parse_search(raw, category, page, &mut self.artwork_refs);
        let mut result = self.validated(parsed)?;
        for track in &mut result.tracks {
            track.liked = self
                .collection_ids
                .as_ref()
                .is_some_and(|ids| ids.contains(&track.id.value));
        }
        Ok(result)
    }
    pub async fn album_page(
        &mut self,
        id: &MediaId,
        offset: u32,
    ) -> Result<(Album, Page<Track>), ProviderError> {
        noir_domain::Request::Album {
            id: id.clone(),
            offset,
        }
        .validate()?;
        self.enabled(Method::Album)?;
        if self.collection_ids.is_none() {
            self.collection(0).await?;
        }
        if offset == 0
            || self
                .album_ids
                .as_ref()
                .is_none_or(|(cached, _, _)| cached != id)
        {
            let response = self
                .client
                .get_raw(&format!("/albums/{}/with-tracks", id.value), Params::new())
                .await;
            let raw = self.checked(response, Method::Album)?;
            let parsed = (|| {
                if !raw.get("volumes").is_some_and(|v| v.is_array()) {
                    return Err(INVALID);
                }
                let album: yamuse::models::Album =
                    serde_json::from_value(raw).map_err(|_| INVALID)?;
                let mut ids = Vec::new();
                for track in album.volumes.iter().flatten() {
                    if ids.len() >= 10_000 {
                        return Err(INVALID);
                    }
                    ids.push(
                        track
                            .id
                            .as_ref()
                            .and_then(|id| id.as_number())
                            .filter(|n| *n > 0)
                            .ok_or(INVALID)?
                            .to_string(),
                    );
                }
                let mapped = map_album_artwork(album, &mut self.artwork_refs)?;
                if &mapped.id != id {
                    return Err(INVALID);
                }
                Ok((id.clone(), mapped, ids))
            })();
            self.album_ids = Some(self.validated(parsed)?);
        }
        let (_, album, ids) = self.album_ids.as_ref().unwrap();
        let album = album.clone();
        let (range, next) = page_range(ids.len(), offset);
        let ids = ids[range].to_vec();
        Ok((album, self.hydrate(ids, next).await?))
    }
    pub async fn artist_page(&mut self, id: &MediaId) -> Result<CatalogPage, ProviderError> {
        noir_domain::Request::Artist { id: id.clone() }.validate()?;
        self.enabled(Method::Artist)?;
        if self.collection_ids.is_none() {
            self.collection(0).await?;
        }
        let response = self
            .client
            .get_raw(&format!("/artists/{}/brief-info", id.value), Params::new())
            .await;
        let raw = self.checked(response, Method::Artist)?;
        let parsed = (|| {
            let info = parse_artist_info(raw)?;
            if info.popular_tracks.len() > 1000
                || info.albums.len() > 1000
                || info.similar_artists.len() > 1000
            {
                return Err(INVALID);
            }
            let artist = map_artist_artwork(info.artist.ok_or(INVALID)?, &mut self.artwork_refs)?;
            if &artist.id != id {
                return Err(INVALID);
            }
            let mut artists = vec![artist];
            artists.extend(
                info.similar_artists
                    .into_iter()
                    .take(20)
                    .map(|artist| map_artist_artwork(artist, &mut self.artwork_refs))
                    .collect::<Result<Vec<_>, _>>()?,
            );
            Ok(CatalogPage {
                artists,
                albums: info
                    .albums
                    .into_iter()
                    .take(40)
                    .map(|album| map_album_artwork(album, &mut self.artwork_refs))
                    .collect::<Result<_, _>>()?,
                tracks: info
                    .popular_tracks
                    .into_iter()
                    .take(40)
                    .map(|track| map_track_artwork(track, &mut self.artwork_refs))
                    .collect::<Result<_, _>>()?,
                ..Default::default()
            })
        })();
        let mut result = self.validated(parsed)?;
        for track in &mut result.tracks {
            track.liked = self
                .collection_ids
                .as_ref()
                .is_some_and(|ids| ids.contains(&track.id.value));
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn recently_refreshed_metadata_refs_survive_bounded_cache_eviction() {
        let mut refs = ArtworkRefs::new();
        for value in 1..=4096 {
            remember_artwork(
                &mut refs,
                SearchCategory::Tracks,
                &media_id(value.to_string()),
                None,
            );
        }
        remember_artwork(
            &mut refs,
            SearchCategory::Tracks,
            &media_id("1".into()),
            Some("recent".into()),
        );
        remember_artwork(
            &mut refs,
            SearchCategory::Albums,
            &media_id("1".into()),
            None,
        );
        assert_eq!(
            refs.get(&(SearchCategory::Tracks, "1".into()))
                .as_ref()
                .and_then(|v| v.as_ref())
                .and_then(|v| v.first())
                .map(String::as_str),
            Some("recent")
        );
        assert!(refs.get(&(SearchCategory::Tracks, "2".into())).is_none());
    }
    fn parse_search(
        raw: serde_json::Value,
        category: SearchCategory,
        page: u32,
    ) -> Result<CatalogPage, ProviderError> {
        super::parse_search(raw, category, page, &mut ArtworkRefs::new())
    }
    #[test]
    fn catalog_artwork_refs_are_typed_and_stay_out_of_wire_metadata() {
        let uri = "avatars.yandex.net/get-music-content/123/album/%%";
        let raw = json!({"text":"q","tracks":{"results":[{"id":1,"coverUri":uri}],"total":1},"albums":{"results":[{"id":1,"coverUri":uri}],"total":1},"artists":{"results":[{"id":1,"cover":{"uri":uri}}],"total":1},"playlists":{"results":[{"uid":1,"kind":1,"cover":{"uri":uri}}],"total":1}});
        let mut refs = ArtworkRefs::new();
        let page = super::parse_search(raw, SearchCategory::All, 0, &mut refs).unwrap();
        for (category, id) in [
            (SearchCategory::Tracks, "1"),
            (SearchCategory::Albums, "1"),
            (SearchCategory::Artists, "1"),
            (SearchCategory::Playlists, "1:1"),
        ] {
            assert!(
                refs.get(&(category, id.into()))
                    .and_then(Option::as_ref)
                    .is_some_and(|urls| urls.iter().all(|url| url.ends_with("/200x200")))
            );
        }
        assert!(!serde_json::to_string(&page).unwrap().contains("avatars"));
    }

    #[test]
    fn playlist_mosaic_keeps_private_image_references() {
        let playlist:yamuse::models::Playlist=serde_json::from_value(json!({"uid":1,"kind":2,"cover":{"type":"mosaic","itemsUri":["avatars.yandex.net/get-music-content/1/a/%%","avatars.yandex.net/get-music-content/1/b/%%"]}})).unwrap();
        let mut refs = ArtworkRefs::new();
        let mapped = map_playlist_artwork(&playlist, None, &mut refs).unwrap();
        let urls = refs
            .get(&(SearchCategory::Playlists, mapped.id.value))
            .unwrap()
            .as_ref()
            .unwrap();
        assert_eq!(urls.len(), 2);
        assert!(urls.iter().all(|url| url.ends_with("/200x200")));
        assert!(
            !serde_json::to_string(&mapped.title)
                .unwrap()
                .contains("avatars")
        );
    }
    #[test]
    fn artist_ignores_unused_fields_but_validates_displayed_sections() {
        let raw = json!({"artist":{"id":7,"name":"Name"},"popularTracks":[],"albums":[],"similarArtists":[],"lastReleaseIds":["new-format"]});
        assert!(parse_artist_info(raw).is_ok());
        assert!(
            parse_artist_info(json!({"artist":{"id":7},"popularTracks":{},"albums":[]})).is_err()
        );
        assert!(
            parse_artist_info(json!({"artist":{"id":7},"popularTracks":[],"albums":false}))
                .is_err()
        );
    }
    #[test]
    fn catalog_stops_after_ten_thousand_rows() {
        let page = parse_search(
            json!({"albums":{"results":[{"id":1}],"perPage":40,"total":100_000}}),
            SearchCategory::Albums,
            249,
        )
        .unwrap();
        assert_eq!(page.next_page, None);
    }

    #[test]
    fn catalog_maps_categories_and_best_without_exposing_provider_payloads() {
        let page = parse_search(json!({"text":"q", "best":{"type":"album","result":{"id":4}},
            "albums":{"results":[{"id":4,"title":"Album","year":2024,"artists":[{"name":"Name"}]}],"total":1},
            "artists":{"results":[{"id":"7","name":"Name"}],"total":1},
            "tracks":{"results":[],"total":0},"playlists":{"results":[],"total":0}
        }), SearchCategory::All, 0).unwrap();
        assert_eq!(page.albums[0].artists, "Name");
        assert_eq!(page.artists[0].id.value, "7");
        assert_eq!(page.best.unwrap().1.value, "4");
        assert_eq!(page.next_page, None);
    }

    #[test]
    fn missing_block_is_empty_only_with_valid_echo_and_invalid_pages_fail() {
        assert!(
            parse_search(json!({"text":"q"}), SearchCategory::Albums, 0)
                .unwrap()
                .albums
                .is_empty()
        );
        assert!(parse_search(json!({"unexpected":true}), SearchCategory::Albums, 0).is_err());
        assert!(
            parse_search(
                json!({"albums":{"results":[{"id":1}],"perPage":0}}),
                SearchCategory::Albums,
                0
            )
            .is_err()
        );
        assert!(
            parse_search(
                json!({"albums":{"results":[{"id":-1}]}}),
                SearchCategory::Albums,
                0
            )
            .is_err()
        );
        assert!(
            parse_search(
                json!({"albums":{"results":[],"total":100}}),
                SearchCategory::Albums,
                0
            )
            .is_err()
        );
    }
}

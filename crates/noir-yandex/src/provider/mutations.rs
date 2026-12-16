use super::*;
use noir_domain::Request;

impl YandexProvider {
    async fn add_tracks(
        &mut self,
        playlist: &MediaId,
        tracks: Vec<MediaId>,
    ) -> Result<(), ProviderError> {
        noir_domain::Request::AddTracksToPlaylist {
            playlist: playlist.clone(),
            tracks: tracks.clone(),
        }
        .validate()?;
        let kind = self.own_playlist(playlist)?;
        let current = self.editable_playlist(playlist).await?;
        let revision = current.revision.unwrap();
        let existing = self.validated(reference_ids(current.tracks))?;
        if existing.len().saturating_add(tracks.len()) > MAX_REFERENCES {
            return Err(ProviderError("Плейлист превышает допустимый размер."));
        }
        if tracks.iter().any(|track| existing.contains(&track.value)) {
            return Err(ProviderError(
                "Часть выбранных треков уже есть в плейлисте. Ничего не добавлено.",
            ));
        }
        let names = tracks
            .iter()
            .map(|track| track.value.clone())
            .collect::<Vec<_>>();
        let mut albums = HashMap::new();
        for chunk in names.chunks(PAGE_SIZE) {
            let response = self.client.tracks(chunk).await;
            let rows = self.checked(response, Method::Tracks)?;
            if rows.len() > chunk.len() {
                return self.validated(Err(INVALID));
            }
            for row in rows {
                let parsed_id = row
                    .id
                    .as_ref()
                    .and_then(|id| id.as_number())
                    .filter(|id| *id > 0)
                    .map(|id| id.to_string())
                    .ok_or(INVALID);
                let id = self.validated(parsed_id)?;
                if !chunk.contains(&id) || albums.contains_key(&id) {
                    return self.validated(Err(INVALID));
                }
                let album = row
                    .albums
                    .first()
                    .and_then(|a| a.id)
                    .filter(|id| *id > 0)
                    .ok_or(ProviderError("Не найден альбом трека для добавления."))?;
                albums.insert(id, album);
            }
        }
        let diff_tracks = names
            .iter()
            .map(|id| {
                Ok(yamuse::DiffTrack::new(
                    id.parse::<i64>().map_err(|_| INVALID)?,
                    *albums.get(id).ok_or(ProviderError(
                        "Не все выбранные треки доступны для добавления.",
                    ))?,
                ))
            })
            .collect::<Result<Vec<_>, ProviderError>>()?;
        let diff = yamuse::Difference::new().insert(existing.len(), diff_tracks);
        self.mutation_uncertain = true;
        let response = self.client.change_playlist(kind, &diff, revision).await;
        let updated = response.map_err(|e| self.failure(e))?;
        if updated.kind != Some(kind) || updated.revision.is_none_or(|r| r <= revision) {
            return self.validated(Err(INVALID));
        }
        Ok(())
    }
    fn own_playlist(&self, id: &MediaId) -> Result<i64, ProviderError> {
        noir_domain::validate_playlist_id(id)?;
        let (uid, kind) = playlist_key(id)?;
        if uid != self.uid {
            return Err(ProviderError(
                "Можно изменять только собственные плейлисты.",
            ));
        }
        Ok(kind)
    }

    async fn editable_playlist(
        &mut self,
        id: &MediaId,
    ) -> Result<yamuse::models::Playlist, ProviderError> {
        let kind = self.own_playlist(id)?;
        let result = self
            .client
            .get_raw(
                &format!("/users/{}/playlists/{kind}", self.uid),
                Params::new(),
            )
            .await;
        let raw = self.checked(result, Method::Playlist)?;
        if !raw.get("tracks").is_some_and(serde_json::Value::is_array)
            && raw.get("trackCount").and_then(serde_json::Value::as_u64) != Some(0)
        {
            return self.validated(Err(INVALID));
        }
        let playlist: yamuse::models::Playlist =
            self.validated(serde_json::from_value(raw).map_err(|_| INVALID))?;
        if playlist.revision.is_none_or(|r| r < 0) || playlist.tracks.len() > MAX_REFERENCES {
            return self.validated(Err(INVALID));
        }
        Ok(playlist)
    }

    /// One explicit mutation. The latch survives cancellation/timeouts until Core restarts.
    pub async fn mutate(&mut self, request: Request) -> Result<(), ProviderError> {
        request.validate()?;
        self.ready()?;
        if self.mutation_uncertain {
            return Err(ProviderError(
                "Результат предыдущего изменения не подтверждён. Проверьте библиотеку; автоматический повтор заблокирован до перезапуска Core.",
            ));
        }
        match request {
            Request::SetEntitySaved {
                category,
                id,
                saved,
            } => {
                let kind = match category {
                    noir_domain::SearchCategory::Albums => yamuse::Likeable::Album,
                    noir_domain::SearchCategory::Artists => yamuse::Likeable::Artist,
                    _ => return Err(INVALID),
                };
                self.mutation_uncertain = true;
                let response = self
                    .client
                    .set_liked(kind, [&id.value], saved, Some(self.uid))
                    .await;
                response.map_err(|error| self.failure(error))?;
                self.saved_catalog = None;
                self.saved_album_refs = None;
            }
            Request::SetWaveOptions { choices } => self.save_wave_options(choices).await?,
            Request::SetDisliked { id, disliked } => {
                self.mutation_uncertain = true;
                self.client
                    .set_disliked(
                        yamuse::Dislikeable::Track,
                        [&id.value],
                        disliked,
                        Some(self.uid),
                    )
                    .await
                    .map_err(|e| self.failure(e))?;
                self.disliked_ids = None;
                if disliked {
                    self.collection_ids = None;
                }
            }
            Request::SetLiked { id, liked } => {
                if liked {
                    self.disliked_ids = None;
                }
                self.mutation_uncertain = true;
                let result = self
                    .client
                    .set_liked(yamuse::Likeable::Track, [&id.value], liked, Some(self.uid))
                    .await;
                result.map_err(|e| self.failure(e))?;
                if let Some((_, tracks)) = &mut self.home_cache {
                    for track in tracks.iter_mut().filter(|track| track.id == id) {
                        track.liked = liked;
                    }
                }
                if let Some(ids) = &mut self.collection_ids {
                    ids.retain(|v| v.split(':').next() != Some(id.value.as_str()));
                    if liked {
                        ids.insert(0, id.value);
                    }
                }
            }
            Request::CreatePlaylist { title } => {
                self.mutation_uncertain = true;
                let result = self
                    .client
                    .create_playlist(title.trim(), yamuse::Visibility::Private)
                    .await;
                let playlist = result.map_err(|e| self.failure(e))?;
                if playlist.kind.is_none_or(|kind| kind <= 0) {
                    return self.validated(Err(INVALID));
                }
            }
            Request::DeletePlaylist { id } => {
                let kind = self.own_playlist(&id)?;
                self.mutation_uncertain = true;
                let result = self.client.delete_playlist(kind).await;
                result.map_err(|error| self.failure(error))?;
            }
            Request::RenamePlaylist { id, title } => {
                let kind = self.own_playlist(&id)?;
                self.mutation_uncertain = true;
                let result = self.client.rename_playlist(kind, title.trim()).await;
                let playlist = result.map_err(|e| self.failure(e))?;
                if playlist.kind != Some(kind) {
                    return self.validated(Err(INVALID));
                }
            }
            Request::SetPlaylistDescription { id, description } => {
                let kind = self.own_playlist(&id)?;
                self.mutation_uncertain = true;
                let result = self
                    .client
                    .set_playlist_description(kind, &description)
                    .await;
                let playlist = result.map_err(|e| self.failure(e))?;
                if playlist.kind != Some(kind)
                    || playlist.description.as_deref() != Some(description.as_str())
                {
                    return self.validated(Err(INVALID));
                }
            }
            Request::AddToPlaylist { playlist, track } => {
                self.add_tracks(&playlist, vec![track]).await?;
            }
            Request::AddTracksToPlaylist { playlist, tracks } => {
                self.add_tracks(&playlist, tracks).await?;
            }
            Request::MovePlaylistEntry {
                playlist,
                revision,
                entry,
                to,
            } => {
                let kind = self.own_playlist(&playlist)?;
                let current = self.editable_playlist(&playlist).await?;
                let ids = self.validated(reference_ids(current.tracks.clone()))?;
                if current.revision != Some(revision)
                    || ids.get(entry.index) != Some(&entry.id.value)
                    || to >= ids.len()
                {
                    return Err(ProviderError(
                        "Плейлист изменился. Обновите его перед перемещением.",
                    ));
                }
                let album_id = current.tracks[entry.index]
                    .album_id
                    .as_deref()
                    .and_then(|id| id.parse::<i64>().ok())
                    .filter(|id| *id > 0)
                    .ok_or(ProviderError(
                        "Нет исходного альбома для безопасного перемещения.",
                    ))?;
                let track_id = entry.id.value.parse::<i64>().map_err(|_| INVALID)?;
                let diff = yamuse::Difference::new()
                    .delete(entry.index, entry.index + 1)
                    .insert(to, [yamuse::DiffTrack::new(track_id, album_id)]);
                self.mutation_uncertain = true;
                let response = self.client.change_playlist(kind, &diff, revision).await;
                let updated = response.map_err(|error| self.failure(error))?;
                if updated.kind != Some(kind) || updated.revision.is_none_or(|r| r <= revision) {
                    return self.validated(Err(INVALID));
                }
            }
            Request::RemovePlaylistEntries {
                playlist,
                revision,
                entries,
            } => {
                let kind = self.own_playlist(&playlist)?;
                let current = self.editable_playlist(&playlist).await?;
                if current.revision != Some(revision) {
                    return Err(ProviderError(
                        "Плейлист изменился. Обновите его перед удалением.",
                    ));
                }
                let ids = self.validated(reference_ids(current.tracks))?;
                if entries
                    .iter()
                    .any(|entry| ids.get(entry.index) != Some(&entry.id.value))
                {
                    return Err(ProviderError(
                        "Выбранные позиции изменились. Обновите плейлист.",
                    ));
                }
                let mut indices = entries
                    .into_iter()
                    .map(|entry| entry.index)
                    .collect::<Vec<_>>();
                indices.sort_unstable_by(|a, b| b.cmp(a));
                let mut diff = yamuse::Difference::new();
                let mut start = indices[0];
                let mut end = start + 1;
                for index in indices.into_iter().skip(1) {
                    if index + 1 == start {
                        start = index;
                    } else {
                        diff = diff.delete(start, end);
                        start = index;
                        end = index + 1;
                    }
                }
                diff = diff.delete(start, end);
                self.mutation_uncertain = true;
                let response = self.client.change_playlist(kind, &diff, revision).await;
                let updated = response.map_err(|error| self.failure(error))?;
                if updated.kind != Some(kind) || updated.revision.is_none_or(|r| r <= revision) {
                    return self.validated(Err(INVALID));
                }
            }
            Request::RemoveFromPlaylist { playlist, track } => {
                let kind = self.own_playlist(&playlist)?;
                let current = self.editable_playlist(&playlist).await?;
                let ids = reference_ids(current.tracks)?;
                let at = ids
                    .iter()
                    .position(|id| id == &track.value)
                    .ok_or(ProviderError("Трека уже нет в плейлисте. Обновите список."))?;
                self.mutation_uncertain = true;
                let response = self
                    .client
                    .remove_tracks_from_playlist(kind, at, at + 1, current.revision.unwrap())
                    .await;
                let updated = response.map_err(|e| self.failure(e))?;
                if updated.kind != Some(kind)
                    || updated
                        .revision
                        .is_none_or(|r| r <= current.revision.unwrap())
                {
                    return self.validated(Err(INVALID));
                }
            }
            _ => return Err(ProviderError("Неподдерживаемое изменение библиотеки.")),
        }
        self.playlist_ids = None;
        self.mutation_uncertain = false;
        Ok(())
    }
}

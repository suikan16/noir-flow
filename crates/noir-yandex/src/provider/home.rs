use super::*;
use noir_domain::CatalogPage;
impl YandexProvider {
    pub async fn recommendations(&mut self) -> Result<Vec<Track>, ProviderError> {
        self.ready()?;
        if let Some((at, tracks)) = &self.home_cache
            && at.elapsed() < Duration::from_secs(300)
        {
            return Ok(tracks.clone());
        }
        let mut session = WaveSession::new([0; 3]);
        let mut tracks = session.fetch(&self.client).await?.tracks;
        tracks.extend(session.fetch(&self.client).await?.tracks);
        tracks.truncate(12);
        self.home_cache = Some((Instant::now(), tracks.clone()));
        Ok(tracks)
    }
    pub async fn discovery(&mut self, kind: u8, offset: u32) -> Result<CatalogPage, ProviderError> {
        let method = match kind {
            0 => Method::Home,
            1 => Method::Releases,
            2 => Method::Chart,
            _ => return Err(INVALID),
        };
        if offset > 10000 {
            return Err(INVALID);
        }
        self.enabled(method)?;
        match kind {
            0 => {
                let result = self
                    .client
                    .get_raw(
                        "/landing3",
                        Params::new().add("blocks", "personalplaylists"),
                    )
                    .await;
                let raw = self.checked(result, method)?;
                let blocks = raw
                    .get("blocks")
                    .and_then(|v| v.as_array())
                    .filter(|v| v.len() <= 100)
                    .ok_or(INVALID)?;
                let mut playlists = Vec::new();
                for block in blocks {
                    for entity in block
                        .get("entities")
                        .and_then(|v| v.as_array())
                        .into_iter()
                        .flatten()
                        .take(1000)
                    {
                        if entity.get("type").and_then(|v| v.as_str()) != Some("personal-playlist")
                        {
                            continue;
                        }
                        let data = &entity["data"];
                        if data.get("ready") == Some(&serde_json::Value::Bool(false)) {
                            continue;
                        }
                        let payload = data.get("data").unwrap_or(data);
                        if let Ok(playlist) = serde_json::from_value(payload.clone())
                            && let Ok(mapped) = catalog::map_playlist_artwork(
                                &playlist,
                                None,
                                &mut self.artwork_refs,
                            )
                        {
                            playlists.push(mapped);
                        }
                        if playlists.len() == 100 {
                            break;
                        }
                    }
                    if playlists.len() >= 100 {
                        break;
                    }
                }
                if playlists.is_empty() {
                    return Err(ProviderError(
                        "Яндекс пока не вернул готовые персональные плейлисты.",
                    ));
                }
                let (range, next) = page_range(playlists.len(), offset);
                Ok(CatalogPage {
                    playlists: playlists[range].to_vec(),
                    next_page: next,
                    ..Default::default()
                })
            }
            1 => {
                let result = self.client.new_releases().await;
                let list = self.checked(result, method)?;
                if list.new_releases.len() > 10000 {
                    return Err(INVALID);
                }
                let (range, next) = page_range(list.new_releases.len(), offset);
                let result = self.client.albums(&list.new_releases[range]).await;
                let albums = self
                    .checked(result, method)?
                    .into_iter()
                    .filter_map(|album| {
                        catalog::map_album_artwork(album, &mut self.artwork_refs).ok()
                    })
                    .collect();
                Ok(CatalogPage {
                    albums,
                    next_page: next,
                    ..Default::default()
                })
            }
            _ => {
                let result = self.client.chart().await;
                let info = self.checked(result, method)?;
                let playlist = info.chart.ok_or(INVALID)?;
                let ids = reference_ids(playlist.tracks)?;
                if ids.len() > 10000 {
                    return Err(INVALID);
                }
                let (range, next) = page_range(ids.len(), offset);
                let page = self.hydrate(ids[range].to_vec(), next).await?;
                Ok(CatalogPage {
                    tracks: page.items,
                    next_page: page.next_offset,
                    ..Default::default()
                })
            }
        }
    }
}

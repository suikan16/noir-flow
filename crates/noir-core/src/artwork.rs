use image::ImageEncoder;
use noir_domain::{Artwork, MediaId, ProviderError, SearchCategory};
use std::{collections::HashSet, path::PathBuf};

fn known_key(key: &str) -> bool {
    let key = key.strip_prefix("h384-first-").unwrap_or(key);
    let number = |value: &str| {
        !value.is_empty()
            && value.len() <= 20
            && value.bytes().all(|b| b.is_ascii_digit())
            && value.parse::<u64>().is_ok_and(|n| n > 0)
    };
    if number(key) {
        return true;
    }
    let mut parts = key.split('-');
    match (parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some("album" | "artist"), Some(id), None, None) => number(id),
        (Some("playlist"), Some(owner), Some(kind), None) => number(owner) && number(kind),
        _ => false,
    }
}

pub(crate) fn decode(bytes: Vec<u8>, category: SearchCategory) -> Result<Vec<u8>, ProviderError> {
    const FAILED: ProviderError = ProviderError("Обложка не поддерживается.");
    if bytes.is_empty() || bytes.len() > 1024 * 1024 {
        return Err(FAILED);
    }
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| FAILED)?;
    if !matches!(
        reader.format(),
        Some(image::ImageFormat::Png | image::ImageFormat::Jpeg)
    ) {
        return Err(FAILED);
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(512);
    limits.max_image_height = Some(512);
    limits.max_alloc = Some(4 * 1024 * 1024);
    reader.limits(limits);
    let size = if category == SearchCategory::Playlists {
        384
    } else {
        128
    };
    let image = reader
        .decode()
        .map_err(|_| FAILED)?
        .resize_to_fill(size, size, image::imageops::FilterType::Lanczos3)
        .into_rgba8();
    let mut encoded = Vec::new();
    image::codecs::png::PngEncoder::new_with_quality(
        &mut encoded,
        image::codecs::png::CompressionType::Fast,
        image::codecs::png::FilterType::Adaptive,
    )
    .write_image(image.as_raw(), size, size, image::ExtendedColorType::Rgba8)
    .map_err(|_| FAILED)?;
    Ok(encoded)
}

#[derive(Default)]
pub(crate) struct Cache {
    root: Option<PathBuf>,
    active: HashSet<String>,
    limit: u64,
    usage: Option<(u64, usize)>,
}
impl Cache {
    pub(crate) fn new(root: PathBuf) -> Self {
        Self {
            root: Some(root),
            active: HashSet::new(),
            limit: 512 * 1024 * 1024,
            usage: None,
        }
    }
    pub(crate) fn begin_category(&mut self) {
        self.active.clear();
        self.usage = None;
    }
    fn path(&self, id: &MediaId, category: SearchCategory) -> Result<PathBuf, ProviderError> {
        if category == SearchCategory::Tracks {
            noir_domain::Request::Artwork { id: id.clone() }.validate()?;
        } else {
            noir_domain::Request::ArtworkEntity {
                category,
                id: id.clone(),
            }
            .validate()?;
        }
        let root = self
            .root
            .as_ref()
            .ok_or(ProviderError("Кеш обложек недоступен."))?;
        let root = if root.is_absolute() {
            root.clone()
        } else {
            std::env::current_dir()
                .map_err(|_| ProviderError("Кеш обложек недоступен."))?
                .join(root)
        };
        let key = match category {
            SearchCategory::Tracks => id.value.clone(),
            SearchCategory::Albums => format!("album-{}", id.value),
            SearchCategory::Artists => format!("artist-{}", id.value),
            SearchCategory::Playlists => format!("playlist-{}", id.value.replace(':', "-")),
            _ => return Err(ProviderError("Недопустимый тип обложки.")),
        };
        let key = if category == SearchCategory::Playlists {
            format!("h384-first-{key}")
        } else {
            key
        };
        Ok(root.join(format!("{key}.png")))
    }
    pub(crate) fn get(
        &mut self,
        id: &MediaId,
        category: SearchCategory,
    ) -> Result<Option<Artwork>, ProviderError> {
        let path = self.path(id, category)?;
        self.active
            .insert(path.file_stem().unwrap().to_string_lossy().into_owned());
        match std::fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.file_type().is_file() && metadata.len() <= 1024 * 1024 => {
                Ok(Some(Artwork {
                    path: path.to_string_lossy().into_owned(),
                }))
            }
            Ok(_) => Err(ProviderError("Некорректный файл кеша обложек.")),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(_) => Err(ProviderError("Кеш обложек недоступен.")),
        }
    }
    pub(crate) fn store(
        &mut self,
        id: &MediaId,
        category: SearchCategory,
        png: &[u8],
    ) -> Result<Artwork, ProviderError> {
        let fail = ProviderError("Не удалось сохранить обложку.");
        if png.len() > 1024 * 1024 {
            return Err(fail);
        }
        let path = self.path(id, category)?;
        let root = path.parent().ok_or(fail.clone())?;
        std::fs::create_dir_all(root).map_err(|_| fail.clone())?;
        self.active
            .insert(path.file_stem().unwrap().to_string_lossy().into_owned());
        let mut files = Vec::new();
        let (mut total, mut count) = self.usage.unwrap_or_default();
        // Refresh on category changes or eviction, instead of scanning N files for every new cover.
        if self.usage.is_none()
            || total.saturating_add(png.len() as u64) > self.limit
            || count >= 10_000
        {
            total = 0;
            count = 0;
            for entry in std::fs::read_dir(root).map_err(|_| fail.clone())? {
                let entry = entry.map_err(|_| fail.clone())?;
                let name = entry.file_name();
                let name = name.to_string_lossy();
                let Some(key) = name.strip_suffix(".png") else {
                    continue;
                };
                if !known_key(key) {
                    continue;
                }
                let metadata = std::fs::symlink_metadata(entry.path()).map_err(|_| fail.clone())?;
                if !metadata.file_type().is_file() {
                    continue;
                }
                total = total.saturating_add(metadata.len());
                count += 1;
                if !self.active.contains(key) {
                    files.push((metadata.modified().ok(), entry.path(), metadata.len()));
                }
            }
        }
        files.sort_by_key(|file| file.0);
        for (_, old, size) in files {
            if total.saturating_add(png.len() as u64) <= self.limit && count < 10_000 {
                break;
            }
            std::fs::remove_file(old).map_err(|_| fail.clone())?;
            total = total.saturating_sub(size);
            count -= 1;
        }
        if total.saturating_add(png.len() as u64) > self.limit || count >= 10_000 {
            return Err(ProviderError("Категория превышает лимит кеша обложек."));
        }
        let temporary = path.with_extension(format!("{}.tmp", std::process::id()));
        use std::io::Write;
        let result = (|| {
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temporary)
                .map_err(|_| fail.clone())?;
            file.write_all(png).map_err(|_| fail.clone())?;
            drop(file);
            std::fs::rename(&temporary, &path).map_err(|_| fail.clone())?;
            Ok(Artwork {
                path: path.to_string_lossy().into_owned(),
            })
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(temporary);
            self.usage = None;
        } else {
            self.usage = Some((total.saturating_add(png.len() as u64), count + 1));
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cache_keeps_active_category_and_evicts_only_other_categories() {
        let root = std::env::temp_dir().join(format!(
            "NoirFlow.ArtworkTests.{}.{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut cache = Cache::new(root.clone());
        cache.limit = 150;
        let first = MediaId {
            provider: "yandex".into(),
            value: "1".into(),
        };
        let second = MediaId {
            provider: "yandex".into(),
            value: "2".into(),
        };
        cache
            .store(&first, SearchCategory::Tracks, &[1; 100])
            .unwrap();
        assert!(
            cache
                .store(&second, SearchCategory::Tracks, &[2; 100])
                .is_err()
        );
        assert!(cache.get(&first, SearchCategory::Tracks).unwrap().is_some());
        cache.begin_category();
        cache
            .store(&second, SearchCategory::Tracks, &[2; 100])
            .unwrap();
        assert!(cache.get(&first, SearchCategory::Tracks).unwrap().is_none());
        assert!(
            cache
                .get(&second, SearchCategory::Tracks)
                .unwrap()
                .is_some()
        );
        std::fs::remove_file(root.join("2.png")).unwrap();
        std::fs::remove_dir(root).unwrap();
    }
    #[test]
    fn entity_namespaces_share_the_budget_without_colliding_with_track_ids() {
        use noir_domain::SearchCategory;
        let root = std::env::temp_dir().join(format!(
            "NoirFlow.EntityArtworkTests.{}.{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut cache = Cache::new(root.clone());
        cache.limit = 400;
        let id = MediaId {
            provider: "yandex".into(),
            value: "42".into(),
        };
        let mut paths = std::collections::HashSet::new();
        for category in [
            SearchCategory::Tracks,
            SearchCategory::Albums,
            SearchCategory::Artists,
        ] {
            let art = cache.store(&id, category, &[1; 100]).unwrap();
            assert!(paths.insert(art.path));
            assert!(cache.get(&id, category).unwrap().is_some());
        }
        let playlist = MediaId {
            value: "42:1".into(),
            ..id.clone()
        };
        paths.insert(
            cache
                .store(&playlist, SearchCategory::Playlists, &[1; 100])
                .unwrap()
                .path,
        );
        assert_eq!(paths.len(), 4);
        let other = MediaId {
            value: "43".into(),
            ..id
        };
        assert!(
            cache
                .store(&other, SearchCategory::Tracks, &[1; 100])
                .is_err()
        );
        cache.begin_category();
        cache
            .store(&other, SearchCategory::Tracks, &[1; 100])
            .unwrap();
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 4);
        for entry in std::fs::read_dir(&root).unwrap() {
            std::fs::remove_file(entry.unwrap().path()).unwrap();
        }
        std::fs::remove_dir(root).unwrap();
    }
    #[test]
    fn image_is_decoded_to_bounded_rgba_and_large_headers_are_rejected() {
        let image = image::RgbaImage::from_pixel(2, 2, image::Rgba([255, 0, 0, 255]));
        let mut bytes = std::io::Cursor::new(Vec::new());
        image.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
        let decoded = decode(bytes.into_inner(), SearchCategory::Playlists).unwrap();
        let decoded = image::load_from_memory(&decoded).unwrap().into_rgba8();
        assert_eq!(decoded.dimensions(), (384, 384));
        assert_eq!(decoded.get_pixel(0, 0).0, [255, 0, 0, 255]);
        let mut small = std::io::Cursor::new(Vec::new());
        image.write_to(&mut small, image::ImageFormat::Png).unwrap();
        let thumb = decode(small.into_inner(), SearchCategory::Tracks).unwrap();
        assert_eq!(image::load_from_memory(&thumb).unwrap().width(), 128);
        assert!(known_key("h384-first-playlist-1-2"));
        assert!(!known_key("h384-first-../unsafe"));
        assert!(decode(vec![0; 1024 * 1024 + 1], SearchCategory::Playlists).is_err());
        let large = image::RgbaImage::new(513, 1);
        let mut bytes = std::io::Cursor::new(Vec::new());
        large.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
        assert!(decode(bytes.into_inner(), SearchCategory::Playlists).is_err());
    }
}

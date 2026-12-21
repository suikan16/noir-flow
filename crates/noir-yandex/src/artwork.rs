use noir_domain::ProviderError;

const FAILED: ProviderError = ProviderError("Не удалось загрузить обложку.");
pub(crate) fn checked_url(value: &str) -> Result<reqwest::Url, ProviderError> {
    if value.len() > 1024 || value.chars().any(char::is_control) {
        return Err(FAILED);
    }
    let url = reqwest::Url::parse(value).map_err(|_| FAILED)?;
    if url.scheme() != "https"
        || !matches!(
            url.host_str(),
            Some("avatars.yandex.net" | "avatars.mds.yandex.net")
        )
        || url.port_or_known_default() != Some(443)
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !(url.path().starts_with("/get-music-content/")
            || url.path().starts_with("/get-music-user-playlist/"))
        || !(url.path().ends_with("/200x200") || url.path().ends_with("/400x400"))
        || url.path().contains('%')
        || url.path().contains('\\')
    {
        return Err(FAILED);
    }
    Ok(url)
}

pub(crate) fn client() -> Result<reqwest::Client, ProviderError> {
    let http = reqwest::Client::builder()
        .https_only(true)
        .retry(reqwest::retry::never())
        .redirect(reqwest::redirect::Policy::none())
        .user_agent("NoirFlow/0.1.0")
        .pool_max_idle_per_host(2)
        .connect_timeout(std::time::Duration::from_secs(3))
        .timeout(std::time::Duration::from_secs(8))
        .build()
        .map_err(|_| FAILED)?;
    Ok(http)
}

pub(crate) async fn download(
    http: &reqwest::Client,
    value: &str,
) -> Result<Option<Vec<u8>>, ProviderError> {
    fetch(http, checked_url(value)?).await
}

pub(crate) async fn download_images(
    http: &reqwest::Client,
    urls: &[String],
) -> Result<Option<Vec<u8>>, ProviderError> {
    if urls.is_empty() || urls.len() > 4 {
        return Err(FAILED);
    }
    let checked = urls
        .iter()
        .map(|u| checked_url(u))
        .collect::<Result<Vec<_>, _>>()?;
    if urls.len() == 1 {
        return download(http, &urls[0]).await;
    }
    let mut images = Vec::new();
    for url in checked {
        let Some(bytes) = fetch(http, url).await? else {
            return Ok(None);
        };
        images.push(bytes);
    }
    compose(&images).map(Some)
}
fn compose(images: &[Vec<u8>]) -> Result<Vec<u8>, ProviderError> {
    use image::ImageEncoder;
    if !(2..=4).contains(&images.len()) {
        return Err(FAILED);
    }
    let mut canvas = image::RgbaImage::new(128, 128);
    for slot in 0..4 {
        let bytes = &images[slot % images.len()];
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
        let tile = reader
            .decode()
            .map_err(|_| FAILED)?
            .resize_to_fill(64, 64, image::imageops::FilterType::Triangle)
            .into_rgba8();
        image::imageops::replace(
            &mut canvas,
            &tile,
            (slot % 2) as i64 * 64,
            (slot / 2) as i64 * 64,
        );
    }
    let mut png = Vec::new();
    image::codecs::png::PngEncoder::new_with_quality(
        &mut png,
        image::codecs::png::CompressionType::Fast,
        image::codecs::png::FilterType::Adaptive,
    )
    .write_image(canvas.as_raw(), 128, 128, image::ExtendedColorType::Rgba8)
    .map_err(|_| FAILED)?;
    Ok(png)
}
async fn fetch(
    http: &reqwest::Client,
    url: reqwest::Url,
) -> Result<Option<Vec<u8>>, ProviderError> {
    let mut response = http.get(url).send().await.map_err(|_| FAILED)?;
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if response.status() != reqwest::StatusCode::OK {
        return Err(FAILED);
    }
    const LIMIT: usize = 1024 * 1024;
    if response
        .content_length()
        .is_some_and(|length| length > LIMIT as u64)
    {
        return Err(FAILED);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| FAILED)? {
        if bytes.len().saturating_add(chunk.len()) > LIMIT {
            return Err(FAILED);
        }
        bytes.extend_from_slice(&chunk);
    }
    if bytes.is_empty() {
        return Ok(None);
    }
    Ok(Some(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mosaic_preserves_four_tiles_and_rejects_bad_images() {
        use image::ImageEncoder;
        let colors = [
            [255, 0, 0, 255],
            [0, 255, 0, 255],
            [0, 0, 255, 255],
            [255, 255, 0, 255],
        ];
        let tiles: Vec<_> = colors
            .iter()
            .map(|color| {
                let mut png = Vec::new();
                image::codecs::png::PngEncoder::new(&mut png)
                    .write_image(color, 1, 1, image::ExtendedColorType::Rgba8)
                    .unwrap();
                png
            })
            .collect();
        let result = image::load_from_memory(&compose(&tiles).unwrap())
            .unwrap()
            .into_rgba8();
        for (index, color) in colors.iter().enumerate() {
            assert_eq!(
                result
                    .get_pixel((index % 2) as u32 * 64 + 32, (index / 2) as u32 * 64 + 32)
                    .0,
                *color
            );
        }
        assert!(compose(&[vec![1, 2], vec![3, 4]]).is_err());
        assert!(
            checked_url("https://avatars.yandex.net/get-music-user-playlist/123/pic/400x400")
                .is_ok()
        );
        assert!(
            checked_url("https://avatars.yandex.net/get-music-user-playlist-evil/123/400x400")
                .is_err()
        );
    }
    #[tokio::test]
    async fn anonymous_image_fetch_is_bounded_and_does_not_retry_denials() {
        use wiremock::{
            Mock, MockServer, ResponseTemplate,
            matchers::{header_exists, method, path},
        };
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/small"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(vec![1, 2, 3]))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/big"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(vec![1; 1024 * 1024 + 1]))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/denied"))
            .respond_with(ResponseTemplate::new(403))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(header_exists("authorization"))
            .respond_with(ResponseTemplate::new(500))
            .expect(0)
            .mount(&server)
            .await;
        let http = reqwest::Client::builder()
            .retry(reqwest::retry::never())
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        assert_eq!(
            fetch(&http, format!("{}/small", server.uri()).parse().unwrap())
                .await
                .unwrap(),
            Some(vec![1, 2, 3])
        );
        assert!(
            fetch(&http, format!("{}/big", server.uri()).parse().unwrap())
                .await
                .is_err()
        );
        assert!(
            fetch(&http, format!("{}/denied", server.uri()).parse().unwrap())
                .await
                .is_err()
        );
    }
    #[test]
    fn artwork_accepts_only_anonymous_fixed_size_yandex_images() {
        assert!(
            checked_url("https://avatars.yandex.net/get-music-content/123/album/400x400").is_ok()
        );
        for value in [
            "http://avatars.yandex.net/get-music-content/1/a/400x400",
            "https://evil.example/get-music-content/1/a/400x400",
            "https://u:p@avatars.yandex.net/get-music-content/1/a/400x400",
            "https://avatars.yandex.net:444/get-music-content/1/a/400x400",
            "https://avatars.yandex.net/get-music-content/1/a/400x400?token=bad",
            "https://avatars.yandex.net/get-music-content/1/a/400x400#x",
            "https://avatars.yandex.net/other/400x400",
            "https://avatars.yandex.net/get-music-content/1/a/1000x1000",
        ] {
            assert!(
                checked_url(value).is_err(),
                "accepted invalid artwork address"
            );
        }
    }
}

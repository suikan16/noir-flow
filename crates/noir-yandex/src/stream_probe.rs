use yamuse::{Error, models::DownloadInfo};

fn allowed_url(value: &str) -> bool {
    if value.bytes().any(|b| b.is_ascii_control()) {
        return false;
    }
    let Ok(url) = reqwest::Url::parse(value) else {
        return false;
    };
    url.scheme() == "https"
        && url.port_or_known_default() == Some(443)
        && url.username().is_empty()
        && url.password().is_none()
        && url.host_str().is_some_and(|host| {
            [
                "storage.mds.yandex.net",
                "storage.yandex.net",
                "music.yandex.net",
                "strm.yandex.net",
            ]
            .iter()
            .any(|suffix| host == *suffix || host.ends_with(&format!(".{suffix}")))
        })
}

fn invalid() -> Error {
    Error::InvalidResponse(
        "Поток не подтверждён; небезопасный адрес или некорректный ответ CDN.".into(),
    )
}

fn stage_error(stage: &'static str) -> Error {
    Error::InvalidResponse(format!("noir-stream:{stage}"))
}

pub(crate) fn diagnostic(message: &str) -> &'static str {
    match message {
        "noir-stream:no-format" => "Проверка потока: нет разрешённого non-preview MP3.",
        "noir-stream:info-url" => {
            "Проверка потока: адрес download-info не прошёл проверку HTTPS/CDN."
        }
        "noir-stream:xml" => {
            "Проверка потока: XML download-info не прошёл проверку размера/структуры."
        }
        "noir-stream:resolved-url" => {
            "Проверка потока: вычисленный адрес не прошёл проверку HTTPS/CDN."
        }
        "noir-stream:sample" => "Проверка потока: образец или HTTP Range не прошёл проверку.",
        "noir-stream:decode" => "Проверка потока: полученный образец не удалось декодировать.",
        "noir-stream:codec" => "Проверка потока: фактический кодек отличается от MP3.",
        _ => "Ответ не подтверждён; технические подробности скрыты.",
    }
}

fn at_stage(error: Error, stage: &'static str) -> Error {
    if matches!(error, Error::InvalidResponse(_)) {
        stage_error(stage)
    } else {
        error
    }
}

pub(crate) async fn probe_mp3(formats: &[DownloadInfo]) -> Result<String, Error> {
    let anonymous =
        crate::probe::make_client(None, "https://api.music.yandex.net").map_err(|_| invalid())?;
    let url = resolve_mp3(anonymous.transport().http(), formats).await?;
    let (bytes, ranges) = fetch_sample(anonymous.transport().http(), &url)
        .await
        .map_err(|error| at_stage(error, "sample"))?;
    let size = bytes.len();
    let decoded = noir_audio::decode_sample(bytes, "mp3").map_err(|_| stage_error("decode"))?;
    if decoded.codec != "MP3" {
        return Err(stage_error("codec"));
    }
    Ok(format!(
        "Образец MP3: {size} байт, {} Гц, {} канал(а), {} PCM-кадров; HTTP Range={}. Полное воспроизведение ещё не проверено.",
        decoded.sample_rate,
        decoded.channels,
        decoded.decoded_frames,
        if ranges {
            "подтверждён"
        } else {
            "не подтверждён"
        }
    ))
}

pub(crate) async fn resolve_mp3(
    http: &reqwest::Client,
    formats: &[DownloadInfo],
) -> Result<String, Error> {
    let format = formats
        .iter()
        .filter(|info| info.codec.as_deref() == Some("mp3") && info.preview == Some(false))
        .max_by_key(|info| info.bitrate_in_kbps.unwrap_or(0))
        .ok_or_else(|| stage_error("no-format"))?;
    let info_url = format
        .download_info_url
        .as_deref()
        .filter(|url| allowed_url(url))
        .ok_or_else(|| stage_error("info-url"))?;
    let url = if format.direct == Some(true) {
        info_url.to_owned()
    } else {
        build_mp3_url(
            &fetch_xml(http, info_url)
                .await
                .map_err(|error| at_stage(error, "xml"))?,
        )
        .map_err(|error| at_stage(error, "xml"))?
    };
    if !allowed_url(&url) {
        return Err(stage_error("resolved-url"));
    }
    Ok(url)
}

async fn fetch_sample(http: &reqwest::Client, url: &str) -> Result<(Vec<u8>, bool), Error> {
    let response = http
        .get(url)
        .header(
            reqwest::header::RANGE,
            format!("bytes=0-{}", noir_audio::SAMPLE_LIMIT - 1),
        )
        .send()
        .await?;
    read_sample(response).await
}

async fn read_sample(mut response: reqwest::Response) -> Result<(Vec<u8>, bool), Error> {
    let status = response.status().as_u16();
    if status == 401 || status == 403 {
        return Err(Error::Unauthorized("CDN отклонил запрос.".into()));
    }
    if status != 200 && status != 206 {
        return Err(Error::Http {
            status,
            message: "CDN не вернул аудио.".into(),
        });
    }
    let range_end = if status == 206 {
        let value = response
            .headers()
            .get(reqwest::header::CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .ok_or_else(invalid)?;
        let (end, total) = value
            .strip_prefix("bytes 0-")
            .and_then(|v| v.split_once('/'))
            .ok_or_else(invalid)?;
        let end: usize = end.parse().map_err(|_| invalid())?;
        if end >= noir_audio::SAMPLE_LIMIT
            || (total != "*"
                && total
                    .parse::<u64>()
                    .map_or(true, |length| length <= end as u64))
        {
            return Err(invalid());
        }
        if response
            .content_length()
            .is_some_and(|length| length != end as u64 + 1)
        {
            return Err(invalid());
        }
        Some(end)
    } else {
        None
    };
    let mut bytes = Vec::with_capacity(noir_audio::SAMPLE_LIMIT);
    while bytes.len() < noir_audio::SAMPLE_LIMIT {
        let Some(chunk) = response.chunk().await? else {
            break;
        };
        let remaining = noir_audio::SAMPLE_LIMIT - bytes.len();
        if range_end.is_some_and(|end| bytes.len() + chunk.len() > end + 1) {
            return Err(invalid());
        }
        bytes.extend_from_slice(&chunk[..chunk.len().min(remaining)]);
    }
    if bytes.is_empty() || range_end.is_some_and(|end| bytes.len() != end + 1) {
        return Err(invalid());
    }
    if range_end.is_some() {
        // HTTP/2 may end with empty DATA frames; only nonempty overflow is invalid.
        while let Some(extra) = response.chunk().await? {
            if !extra.is_empty() {
                return Err(invalid());
            }
        }
    }
    Ok((bytes, range_end.is_some()))
}

// Legacy MP3 protocol follows yamuse 0.3.2 (MIT); see docs/THIRD_PARTY.md.
fn build_mp3_url(xml: &str) -> Result<String, Error> {
    use md5::{Digest, Md5};
    if xml.len() > 65536 || xml.contains("<!") || xml.contains('&') {
        return Err(invalid());
    }
    let field = |name: &str| -> Result<&str, Error> {
        let open = format!("<{name}>");
        let close = format!("</{name}>");
        if xml.matches(&open).count() != 1 || xml.matches(&close).count() != 1 {
            return Err(invalid());
        }
        let start = xml.find(&open).ok_or_else(invalid)? + open.len();
        let end = xml[start..].find(&close).ok_or_else(invalid)? + start;
        let value = xml[start..end].trim();
        if value.is_empty()
            || !value
                .bytes()
                .all(|b| b.is_ascii_graphic() && b != b'<' && b != b'>')
        {
            return Err(invalid());
        }
        Ok(value)
    };
    let host = field("host")?;
    let path = field("path")?;
    let timestamp = field("ts")?;
    let nonce = field("s")?;
    if !path.starts_with('/')
        || path.starts_with("//")
        || path.contains(['?', '#', '\\'])
        || timestamp.len() > 32
        || !timestamp.bytes().all(|b| b.is_ascii_hexdigit())
        || nonce.len() > 256
    {
        return Err(invalid());
    }
    let mut hash = Md5::new();
    hash.update(b"XGRlBW9FXlekgbPrRHuSiA");
    hash.update(&path.as_bytes()[1..]);
    hash.update(nonce.as_bytes());
    let signature = format!("{:x}", hash.finalize());
    let url = format!("https://{host}/get-mp3/{signature}/{timestamp}{path}");
    if !allowed_url(&url) {
        return Err(invalid());
    }
    Ok(url)
}

async fn fetch_xml(http: &reqwest::Client, url: &str) -> Result<String, Error> {
    let mut response = http.get(url).send().await?;
    let status = response.status().as_u16();
    if status == 401 || status == 403 {
        return Err(Error::Unauthorized("CDN отклонил XML-запрос.".into()));
    }
    if status != 200 {
        return Err(Error::Http {
            status,
            message: "CDN не вернул XML.".into(),
        });
    }
    if response
        .content_length()
        .is_some_and(|length| length > 65536)
    {
        return Err(invalid());
    }
    let mut xml = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if xml.len() + chunk.len() > 65536 {
            return Err(invalid());
        }
        xml.extend_from_slice(&chunk);
    }
    String::from_utf8(xml).map_err(|_| invalid())
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::path;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[test]
    fn cdn_urls_require_trusted_https_hosts_without_credentials_or_controls() {
        for value in [
            "http://storage.mds.yandex.net/file",
            "https://storage.mds.yandex.net.evil.example/file",
            "https://user:pass@storage.mds.yandex.net/file",
            "https://127.0.0.1/file",
            "https://storage.mds.yandex.net/\nfile",
        ] {
            assert!(!allowed_url(value));
        }
        assert!(allowed_url("https://storage.mds.yandex.net/file"));
        assert!(allowed_url("https://strm12.music.yandex.net/get-mp3/file"));
    }

    #[tokio::test]
    async fn audio_reads_are_bounded_and_do_not_send_oauth() {
        let server = MockServer::start().await;
        Mock::given(path("/audio"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(vec![
                1;
                noir_audio::SAMPLE_LIMIT
                    * 2
            ]))
            .mount(&server)
            .await;
        let client = crate::probe::make_client(None, "https://api.music.yandex.net").unwrap();
        let (bytes, ranges) = fetch_sample(
            client.transport().http(),
            &format!("{}/audio", server.uri()),
        )
        .await
        .unwrap();
        assert_eq!(bytes.len(), noir_audio::SAMPLE_LIMIT);
        assert!(!ranges);
        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 1);
        assert!(!requests[0].headers.contains_key("authorization"));
        assert_eq!(requests[0].headers["range"], "bytes=0-524287");
    }

    #[tokio::test]
    async fn invalid_ranges_empty_bodies_and_redirects_are_not_success() {
        let server = MockServer::start().await;
        for (route, response) in [
            (
                "/oversized-range",
                ResponseTemplate::new(206)
                    .insert_header("content-range", "bytes 0-524287/1048576")
                    .set_body_bytes(vec![1; noir_audio::SAMPLE_LIMIT * 2]),
            ),
            (
                "/bad-range",
                ResponseTemplate::new(206)
                    .insert_header("content-range", "bytes 100-103/200")
                    .set_body_bytes(vec![1; 4]),
            ),
            ("/empty", ResponseTemplate::new(200)),
            (
                "/redirect",
                ResponseTemplate::new(302)
                    .insert_header("location", format!("{}/target", server.uri())),
            ),
        ] {
            Mock::given(path(route))
                .respond_with(response)
                .mount(&server)
                .await;
            let client = crate::probe::make_client(None, "https://api.music.yandex.net").unwrap();
            assert!(
                fetch_sample(
                    client.transport().http(),
                    &format!("{}{route}", server.uri())
                )
                .await
                .is_err()
            );
        }
        assert_eq!(server.received_requests().await.unwrap().len(), 4);
    }

    #[tokio::test]
    async fn download_xml_is_bounded_before_parsing() {
        let server = MockServer::start().await;
        Mock::given(path("/xml"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(vec![b'x'; 65537]))
            .mount(&server)
            .await;
        let client = crate::probe::make_client(None, "https://api.music.yandex.net").unwrap();
        assert!(
            fetch_xml(client.transport().http(), &format!("{}/xml", server.uri()))
                .await
                .is_err()
        );
    }

    #[test]
    fn invalid_download_xml_cannot_produce_a_url() {
        for xml in [
            "not xml",
            "<host>evil.example</host><path>/abc.mp3</path><ts>12</ts><s>deadbeef</s>",
            "<!DOCTYPE test><host>storage.mds.yandex.net</host><path>/abc.mp3</path><ts>12</ts><s>deadbeef</s>",
        ] {
            assert!(build_mp3_url(xml).is_err());
        }
    }

    #[test]
    fn bounded_legacy_xml_uses_the_expected_protocol_signature() {
        let xml = "<download-info><host>storage.mds.yandex.net</host><path>/abc/1.mp3</path><ts>0005f2</ts><s>deadbeef</s></download-info>";
        assert_eq!(
            build_mp3_url(xml).unwrap(),
            "https://storage.mds.yandex.net/get-mp3/1533b5ede4fffca0411ad5ba62048376/0005f2/abc/1.mp3"
        );
    }

    #[tokio::test]
    async fn empty_http2_end_frames_are_not_extra_audio_data() {
        let chunks = futures_util::stream::iter([
            Ok::<_, std::io::Error>(vec![7u8; noir_audio::SAMPLE_LIMIT]),
            Ok(Vec::new()),
        ]);
        let body = reqwest::Body::wrap_stream(chunks);
        let response = http::Response::builder()
            .status(206)
            .header("content-range", "bytes 0-524287/1048576")
            .body(body)
            .unwrap();
        let (bytes, ranges) = read_sample(reqwest::Response::from(response))
            .await
            .unwrap();
        assert_eq!(bytes.len(), noir_audio::SAMPLE_LIMIT);
        assert!(bytes.iter().all(|byte| *byte == 7));
        assert!(ranges);
    }
}

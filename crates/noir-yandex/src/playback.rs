use noir_audio::MediaSource;
use noir_domain::{MediaId, ProviderError, Track};
use std::{
    io::{self, Read, Seek, SeekFrom},
    time::Duration,
};

const CHUNK: u64 = 256 * 1024;
const MAX_LENGTH: u64 = 512 * 1024 * 1024;
const FAILED: ProviderError =
    ProviderError("Не удалось прочитать разрешённый MP3-поток; воспроизведение остановлено.");

pub struct StreamTrack {
    pub source: Box<dyn MediaSource>,
    pub track: Track,
}

/// Dedicated Core/audio thread only. No stream URL or credential leaves this crate.
pub fn open_track(token: &str, id: &MediaId) -> Result<StreamTrack, ProviderError> {
    noir_domain::Request::PlayTrack { id: id.clone() }.validate()?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| FAILED)?;
    let http = reqwest::Client::builder()
        .retry(reqwest::retry::never())
        .https_only(true)
        .http1_only()
        .user_agent("NoirFlow/0.1.0")
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|_| FAILED)?;
    let (track, url, bytes, length) = runtime.block_on(async {
        let mut provider = crate::YandexProvider::connect(token).await?;
        let (track, url) = provider.resolve_audio(id, &http).await?;
        let (bytes, length) = fetch_range(&http, &url, 0, None).await?;
        Ok::<_, ProviderError>((track, url, bytes, length))
    })?;
    Ok(StreamTrack {
        track,
        source: Box::new(RangeSource {
            runtime,
            http,
            url,
            length,
            position: 0,
            start: 0,
            bytes,
            failed: false,
        }),
    })
}

async fn fetch_range(
    http: &reqwest::Client,
    url: &str,
    start: u64,
    total: Option<u64>,
) -> Result<(Vec<u8>, u64), ProviderError> {
    let end = total.map_or(start + CHUNK - 1, |total| (start + CHUNK).min(total) - 1);
    let mut response = http
        .get(url)
        .header(reqwest::header::RANGE, format!("bytes={start}-{end}"))
        .send()
        .await
        .map_err(|_| {
            eprintln!("mp3_range_request_failed");
            FAILED
        })?;
    if response.status().as_u16() != 206 {
        eprintln!("mp3_range_status_failed:{}", response.status().as_u16());
        return Err(FAILED);
    }
    let range = response
        .headers()
        .get(reqwest::header::CONTENT_RANGE)
        .and_then(|value| value.to_str().ok())
        .ok_or(FAILED)?;
    let (range, length) = range
        .strip_prefix("bytes ")
        .and_then(|value| value.split_once('/'))
        .ok_or(FAILED)?;
    let (first, last) = range.split_once('-').ok_or(FAILED)?;
    let first = first.parse::<u64>().map_err(|_| FAILED)?;
    let last = last.parse::<u64>().map_err(|_| FAILED)?;
    let length = length.parse::<u64>().map_err(|_| FAILED)?;
    if first != start
        || last < first
        || last != end.min(length.saturating_sub(1))
        || length <= last
        || length > MAX_LENGTH
        || total.is_some_and(|total| total != length)
    {
        eprintln!("mp3_range_bounds_failed");
        return Err(FAILED);
    }
    let expected = (last - first + 1) as usize;
    if response
        .content_length()
        .is_some_and(|length| length != expected as u64)
    {
        return Err(FAILED);
    }
    let mut bytes = Vec::with_capacity(expected);
    while let Some(chunk) = response.chunk().await.map_err(|_| {
        eprintln!("mp3_range_body_failed");
        FAILED
    })? {
        if bytes.len() + chunk.len() > expected {
            return Err(FAILED);
        }
        bytes.extend_from_slice(&chunk);
    }
    if bytes.len() != expected {
        return Err(FAILED);
    }
    Ok((bytes, length))
}

struct RangeSource {
    runtime: tokio::runtime::Runtime,
    http: reqwest::Client,
    url: String,
    length: u64,
    position: u64,
    start: u64,
    bytes: Vec<u8>,
    failed: bool,
}
impl Read for RangeSource {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        if self.failed {
            return Err(io::Error::other(FAILED));
        }
        if output.is_empty() || self.position == self.length {
            return Ok(0);
        }
        if self.position < self.start || self.position >= self.start + self.bytes.len() as u64 {
            match self.runtime.block_on(fetch_range(
                &self.http,
                &self.url,
                self.position,
                Some(self.length),
            )) {
                Ok((bytes, _)) => {
                    self.bytes = bytes;
                    self.start = self.position;
                }
                Err(_) => {
                    self.failed = true;
                    return Err(io::Error::other(FAILED));
                }
            }
        }
        let offset = (self.position - self.start) as usize;
        let count = output.len().min(self.bytes.len() - offset);
        output[..count].copy_from_slice(&self.bytes[offset..offset + count]);
        self.position += count as u64;
        Ok(count)
    }
}
impl Seek for RangeSource {
    fn seek(&mut self, seek: SeekFrom) -> io::Result<u64> {
        let position = match seek {
            SeekFrom::Start(position) => i128::from(position),
            SeekFrom::Current(delta) => i128::from(self.position) + i128::from(delta),
            SeekFrom::End(delta) => i128::from(self.length) + i128::from(delta),
        };
        if position < 0 || position > i128::from(self.length) {
            return Err(io::Error::other("Перемотка вне диапазона"));
        }
        self.position = position as u64;
        Ok(self.position)
    }
}
impl MediaSource for RangeSource {
    fn is_seekable(&self) -> bool {
        true
    }
    fn byte_len(&self) -> Option<u64> {
        Some(self.length)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{header, path},
    };

    #[tokio::test]
    async fn cached_source_crosses_blocks_seeks_and_stops_at_eof() {
        let server = MockServer::start().await;
        let data = std::sync::Arc::new(
            (0..CHUNK as usize * 2 + 17)
                .map(|index| (index % 251) as u8)
                .collect::<Vec<_>>(),
        );
        let served = data.clone();
        Mock::given(path("/audio"))
            .respond_with(move |request: &wiremock::Request| {
                let value = request
                    .headers
                    .get("range")
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .strip_prefix("bytes=")
                    .unwrap();
                let (start, end) = value.split_once('-').unwrap();
                let start: usize = start.parse().unwrap();
                let end = end.parse::<usize>().unwrap().min(served.len() - 1);
                ResponseTemplate::new(206)
                    .insert_header(
                        "content-range",
                        format!("bytes {start}-{end}/{}", served.len()),
                    )
                    .set_body_bytes(served[start..=end].to_vec())
            })
            .mount(&server)
            .await;
        let url = format!("{}/audio", server.uri());
        tokio::task::spawn_blocking(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            let mut source = RangeSource {
                runtime,
                http: reqwest::Client::new(),
                url,
                length: data.len() as u64,
                position: 0,
                start: 0,
                bytes: Vec::new(),
                failed: false,
            };
            let mut actual = Vec::new();
            source.read_to_end(&mut actual).unwrap();
            assert_eq!(actual, *data);
            assert!(source.bytes.len() <= CHUNK as usize);
            source.seek(SeekFrom::Start(CHUNK - 2)).unwrap();
            let mut boundary = [0; 8];
            source.read_exact(&mut boundary).unwrap();
            assert_eq!(boundary, data[CHUNK as usize - 2..CHUNK as usize + 6]);
            source.seek(SeekFrom::End(-4)).unwrap();
            let mut tail = [0; 4];
            source.read_exact(&mut tail).unwrap();
            assert_eq!(tail, data[data.len() - 4..]);
            assert_eq!(source.read(&mut tail).unwrap(), 0);
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn ranges_are_bounded_exact_and_anonymous() {
        let server = MockServer::start().await;
        Mock::given(path("/audio"))
            .and(header("range", "bytes=0-262143"))
            .respond_with(
                ResponseTemplate::new(206)
                    .insert_header("content-range", "bytes 0-3/4")
                    .set_body_bytes(vec![1, 2, 3, 4]),
            )
            .mount(&server)
            .await;
        let http = reqwest::Client::new();
        let (bytes, total) = fetch_range(&http, &format!("{}/audio", server.uri()), 0, None)
            .await
            .unwrap();
        assert_eq!(bytes, [1, 2, 3, 4]);
        assert_eq!(total, 4);
        assert!(
            !server.received_requests().await.unwrap()[0]
                .headers
                .contains_key("authorization")
        );
    }

    #[tokio::test]
    async fn ignored_or_wrong_range_is_rejected() {
        for (status, range, body) in [
            (200, "bytes 0-3/4", vec![1; 4]),
            (206, "bytes 1-4/5", vec![1; 4]),
            (206, "bytes 0-3/4", vec![1; 5]),
            (206, "bytes 0-0/5", vec![1]),
        ] {
            let server = MockServer::start().await;
            Mock::given(path("/audio"))
                .respond_with(
                    ResponseTemplate::new(status)
                        .insert_header("content-range", range)
                        .set_body_bytes(body),
                )
                .mount(&server)
                .await;
            assert!(
                fetch_range(
                    &reqwest::Client::new(),
                    &format!("{}/audio", server.uri()),
                    0,
                    None
                )
                .await
                .is_err()
            );
        }
    }
}

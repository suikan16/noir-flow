//! Anonymous, bounded LRCLIB lookup. No provider credentials or signed endpoints.
use std::time::Duration;

#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub at_ms: u64,
    pub text: String,
}
#[derive(Clone, Debug)]
pub struct Lyrics {
    pub lines: Vec<Line>,
    pub synced: bool,
}

pub fn parse_lrc(text: &str) -> Vec<Line> {
    let mut lines = Vec::new();
    for raw in text.lines().take(2000) {
        let mut rest = raw.trim();
        let mut times = Vec::new();
        while let Some(tag) = rest.strip_prefix('[') {
            let Some((stamp, tail)) = tag.split_once(']') else {
                break;
            };
            rest = tail;
            if let Some((minutes, seconds)) = stamp.split_once(':')
                && let (Ok(m), Ok(s)) = (minutes.parse::<u64>(), seconds.parse::<f64>())
                && m <= 180
                && s.is_finite()
                && (0.0..60.0).contains(&s)
            {
                times.push(m * 60_000 + (s * 1000.0).round() as u64);
            }
        }
        let text = rest.chars().take(500).collect::<String>();
        for at_ms in times {
            lines.push(Line {
                at_ms,
                text: text.clone(),
            });
        }
    }
    lines.sort_by_key(|line| line.at_ms);
    lines.truncate(2000);
    lines
}

async fn lookup(title: &str, artist: &str, duration: u64) -> Result<Option<Lyrics>, &'static str> {
    let client = reqwest::Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .timeout(Duration::from_secs(8))
        .user_agent(concat!(
            "NoirFlow/",
            env!("CARGO_PKG_VERSION"),
            " (desktop lyrics)"
        ))
        .build()
        .map_err(|_| "Не удалось подключить сервис текста.")?;
    let mut response = client
        .get("https://lrclib.net/api/get")
        .query(&[
            ("track_name", title),
            ("artist_name", artist),
            ("duration", &duration.to_string()),
        ])
        .send()
        .await
        .map_err(|_| "Сервис текста не ответил. Попробуйте позже.")?;
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !response.status().is_success() {
        return Err("Сервис текста временно недоступен. Автоматический повтор отключён.");
    }
    if !response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("application/json"))
    {
        return Err("Сервис текста вернул неизвестный формат.");
    }
    const LIMIT: usize = 256 * 1024;
    if response.content_length().is_some_and(|n| n > LIMIT as u64) {
        return Err("Текст превышает допустимый размер.");
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "Не удалось получить текст.")?
    {
        if bytes.len() + chunk.len() > LIMIT {
            return Err("Текст превышает допустимый размер.");
        }
        bytes.extend_from_slice(&chunk);
    }
    let value: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|_| "Не удалось прочитать текст.")?;
    if value["trackName"]
        .as_str()
        .is_none_or(|name| name.trim().to_lowercase() != title.trim().to_lowercase())
        || value["artistName"]
            .as_str()
            .is_none_or(|name| name.trim().to_lowercase() != artist.trim().to_lowercase())
        || value["duration"]
            .as_f64()
            .is_none_or(|seconds| !seconds.is_finite() || (seconds - duration as f64).abs() > 2.0)
    {
        return Ok(None);
    }
    let lines = value["syncedLyrics"]
        .as_str()
        .map(parse_lrc)
        .unwrap_or_default();
    if !lines.is_empty() {
        return Ok(Some(Lyrics {
            lines,
            synced: true,
        }));
    }
    let lines = value["plainLyrics"]
        .as_str()
        .unwrap_or_default()
        .lines()
        .take(2000)
        .map(|text| Line {
            at_ms: 0,
            text: text.chars().take(500).collect(),
        })
        .collect::<Vec<_>>();
    Ok((!lines.is_empty()).then_some(Lyrics {
        lines,
        synced: false,
    }))
}

/// Runs on the caller's background worker, never on the UI or audio callback.
pub fn load(title: &str, artist: &str, duration: u64) -> Result<Option<Lyrics>, &'static str> {
    if title.is_empty()
        || artist.is_empty()
        || title.len() > 1000
        || artist.len() > 1000
        || !(1..=3600).contains(&duration)
        || title.chars().chain(artist.chars()).any(char::is_control)
    {
        return Ok(None);
    }
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "Не удалось запустить загрузку текста.")?
        .block_on(lookup(title, artist, duration))
}

#[test]
fn lrc_orders_repeated_timestamps_and_preserves_instrumental_gaps() {
    let lines = parse_lrc(
        "[ar:Artist]\n[00:20.50][00:10.01]Second\n[00:15.00]\n[00:99.00]Bad\n[00:00.00]First",
    );
    assert_eq!(
        lines.iter().map(|l| l.at_ms).collect::<Vec<_>>(),
        [0, 10010, 15000, 20500]
    );
    assert_eq!(lines[2].text, "");
    assert_eq!(lines[3].text, "Second");
}

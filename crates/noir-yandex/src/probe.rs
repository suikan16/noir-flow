use std::{fmt, fmt::Write, time::Duration};

use yamuse::{Client, Error, RetryPolicy, SearchQuery, SearchType};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckStatus {
    Works,
    Unavailable,
    NeedsVerification,
}

#[derive(Debug)]
pub struct Check {
    pub name: &'static str,
    pub status: CheckStatus,
    pub detail: String,
}

#[derive(Debug)]
pub struct ProbeReport {
    pub checks: Vec<Check>,
    pub access_confirmed: bool,
    pub stopped: bool,
}

impl ProbeReport {
    pub fn not_run() -> Self {
        let names = [
            "Музыкальный профиль",
            "UID",
            "Подписка",
            "Избранные треки",
            "Плейлисты",
            "Поиск",
            "Информация о треке",
            "Форматы и качество",
            "Тексты (supplement)",
            "Моя волна (dashboard)",
            "Аудиопоток",
            "Device Flow",
            "Lossless / синхронизированные тексты",
        ];
        let mut report = Self {
            checks: names
                .into_iter()
                .map(|name| Check {
                    name,
                    status: CheckStatus::NeedsVerification,
                    detail: "Не проверено в этом запуске.".into(),
                })
                .collect(),
            access_confirmed: false,
            stopped: false,
        };
        report.checks[10].detail =
            "Разрешённый поток и декодирование не проверены; download-info этого не доказывает."
                .into();
        report.checks[11].detail =
            "Не запускался; для согласованной проверки доступен --live --device-auth.".into();
        report.checks[12].detail =
            "Не вызываются: нужны отдельная проверка допуска и метод без чужих ключей.".into();
        report
    }

    pub fn to_markdown(&self) -> String {
        let mut output = String::from("# Noir Flow — результат api-probe\n\n");
        let access = if self.access_confirmed {
            "профиль с UID получен"
        } else {
            "не подтверждён"
        };
        let audio = if self.checks[10].status == CheckStatus::Works {
            "Образец потока получен и декодирован; вывод звука не проверен."
        } else {
            "Поток и воспроизведение не подтверждены."
        };
        writeln!(output, "Музыкальный доступ: {access}. {audio}\n").unwrap();
        if self.stopped {
            output.push_str("Проверка остановлена. Автоматические повторы и смена идентичности не выполняются.\n\n");
        }
        output.push_str("| Проверка | Статус | Результат |\n|---|---|---|\n");
        for check in &self.checks {
            let status = match check.status {
                CheckStatus::Works => "работает",
                CheckStatus::Unavailable => "недоступен",
                CheckStatus::NeedsVerification => "требует дополнительной проверки",
            };
            writeln!(output, "| {} | {status} | {} |", check.name, check.detail).unwrap();
        }
        output
    }

    fn set(&mut self, index: usize, status: CheckStatus, detail: impl Into<String>) {
        self.checks[index].status = status;
        self.checks[index].detail = detail.into();
    }

    fn record(&mut self, index: usize, result: Result<String, Error>) -> bool {
        match result {
            Ok(detail) => self.set(index, CheckStatus::Works, detail),
            Err(error) => {
                // Never format the upstream error: it can contain tokens or server payloads.
                let (status, detail) = match &error {
                    Error::Unauthorized(_) => (
                        CheckStatus::Unavailable,
                        "Отказ доступа (401/403); последующие запросы отменены.",
                    ),
                    Error::NotFound(_) => (
                        CheckStatus::Unavailable,
                        "Метод или ресурс недоступен (404).",
                    ),
                    Error::BadRequest(_) => {
                        (CheckStatus::Unavailable, "Сервис отклонил запрос (400).")
                    }
                    Error::RateLimited { .. } => (
                        CheckStatus::NeedsVerification,
                        "Ограничение частоты (429); повторов нет.",
                    ),
                    Error::TimedOut => (
                        CheckStatus::NeedsVerification,
                        "Превышено время ожидания; повторов нет.",
                    ),
                    Error::Network(_) => (
                        CheckStatus::NeedsVerification,
                        "Сетевая ошибка; подробности скрыты.",
                    ),
                    Error::InvalidResponse(message) => (
                        CheckStatus::NeedsVerification,
                        crate::stream_probe::diagnostic(message),
                    ),
                    _ => (
                        CheckStatus::NeedsVerification,
                        "Ответ не подтверждён; технические подробности скрыты.",
                    ),
                };
                self.set(index, status, detail);
                // yamuse can lose a 401/403 status when reading its body fails.
                self.stopped = matches!(
                    error,
                    Error::Unauthorized(_)
                        | Error::Network(_)
                        | Error::TimedOut
                        | Error::InvalidResponse(_)
                );
            }
        }
        !self.stopped
    }
}

pub struct ProbeOptions {
    pub query: String,
    pub track_id: Option<u64>,
    pub check_stream: bool,
}

impl Default for ProbeOptions {
    fn default() -> Self {
        Self {
            query: "Noir Flow".into(),
            track_id: None,
            check_stream: false,
        }
    }
}

#[derive(Debug)]
pub enum ProbeError {
    MissingToken,
    ClientSetup,
    DeviceAuth(&'static str),
    CredentialStore,
}

impl fmt::Display for ProbeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::MissingToken => {
                "Нужен собственный музыкальный токен: NOIR_YANDEX_TOKEN или --token-stdin."
            }
            Self::ClientSetup => {
                "Не удалось безопасно настроить HTTP-клиент; проверьте формат токена."
            }
            Self::DeviceAuth(message) => message,
            Self::CredentialStore => {
                "Вход проверен, но Windows Credential Manager не смог сохранить токен."
            }
        })
    }
}

impl std::error::Error for ProbeError {}

pub async fn probe(token: &str, options: &ProbeOptions) -> Result<ProbeReport, ProbeError> {
    run_at(token, options, "https://api.music.yandex.net").await
}

async fn run_at(
    token: &str,
    options: &ProbeOptions,
    base: &str,
) -> Result<ProbeReport, ProbeError> {
    if token.trim().is_empty() {
        return Err(ProbeError::MissingToken);
    }
    let client = make_client(Some(token), base)?;
    run_checks(client, options).await
}

pub(crate) fn make_client(token: Option<&str>, base: &str) -> Result<Client, ProbeError> {
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|_| ProbeError::ClientSetup)?;
    let mut builder = Client::builder()
        .base_url(base)
        .user_agent("NoirFlow-api-probe/0.1.0")
        .header("X-Yandex-Music-Client", "NoirFlow/0.1.0")
        .device("os=Windows; manufacturer=NoirFlow; model=api-probe")
        .timeout(Duration::from_secs(15))
        .download_timeout(Duration::from_secs(15))
        .retry(RetryPolicy {
            retries: 0,
            ..Default::default()
        })
        .http_client(http);
    if let Some(token) = token {
        builder = builder.token(token);
    }
    builder.build().map_err(|_| ProbeError::ClientSetup)
}

async fn run_checks(client: Client, options: &ProbeOptions) -> Result<ProbeReport, ProbeError> {
    let mut report = ProbeReport::not_run();
    let account = match client.refresh_account().await {
        Ok(account) => account,
        Err(error) => {
            report.record(0, Err(error));
            report.stopped = true;
            return Ok(report);
        }
    };
    report.set(
        0,
        CheckStatus::Works,
        "Музыкальный API вернул профиль; личные данные скрыты.",
    );
    let Some(uid) = account.uid().filter(|uid| *uid > 0) else {
        report.set(
            1,
            CheckStatus::NeedsVerification,
            "Положительный UID отсутствует; доступ не подтверждён.",
        );
        report.stopped = true;
        return Ok(report);
    };
    report.set(
        1,
        CheckStatus::Works,
        "Положительный UID получен; значение не сохраняется.",
    );
    report.access_confirmed = true;
    if let Some(plus) = account.plus.and_then(|plus| plus.has_plus) {
        report.set(
            2,
            CheckStatus::Works,
            format!("hasPlus={plus}; разрешение на конкретный формат этим не подтверждается."),
        );
    }

    if !report.record(
        3,
        client
            .liked_tracks(Some(uid))
            .await
            .map(|list| format!("Получено записей: {}.", list.tracks.len())),
    ) {
        return Ok(report);
    }
    if !report.record(
        4,
        client
            .user_playlists_list(Some(uid))
            .await
            .map(|list| format!("Получено плейлистов: {}.", list.len())),
    ) {
        return Ok(report);
    }
    let mut track_id = options.track_id.filter(|id| *id > 0);
    let search = client
        .search(
            &options.query,
            SearchQuery::default().of_type(SearchType::Track),
        )
        .await;
    let search_result = search.map(|result| {
        if track_id.is_none() {
            track_id = result.track_results().iter().find_map(|track| {
                track
                    .numeric_id()
                    .ok()
                    .filter(|id| *id > 0)
                    .map(|id| id as u64)
            });
        }
        format!(
            "Треков на первой странице: {}.",
            result.track_results().len()
        )
    });
    if !report.record(5, search_result) {
        return Ok(report);
    }
    if let Some(id) = track_id {
        let track = client.track(id).await;
        let available = track
            .as_ref()
            .ok()
            .and_then(|track| track.as_ref())
            .and_then(|track| track.available);
        let found = matches!(&track, Ok(Some(_)));
        let missing = matches!(&track, Ok(None));
        if !report.record(
            6,
            track.map(|track| {
                if track.is_some() {
                    "Метаданные трека получены.".into()
                } else {
                    "Трек не найден в ответе.".into()
                }
            }),
        ) {
            return Ok(report);
        }
        if missing {
            report.set(6, CheckStatus::Unavailable, "Трек не найден в ответе.");
        }
        if found && available == Some(true) {
            let mut stream_formats = None;
            if !report.record(
                7,
                client.track_download_info(id).await.map(|formats| {
                    let mut summary = Vec::new();
                    for format in &formats {
                        let codec = match format.codec.as_deref() {
                            Some("mp3") => "MP3",
                            Some("aac") => "AAC",
                            Some("flac") => "FLAC",
                            Some("ogg") | Some("vorbis") => "Vorbis",
                            _ => "неизвестный кодек",
                        };
                        let bitrate = format
                            .bitrate_in_kbps
                            .filter(|v| *v > 0)
                            .map_or("неизвестен".into(), |v| v.to_string());
                        let preview = match format.preview {
                            Some(true) => "да",
                            Some(false) => "нет",
                            None => "неизвестно",
                        };
                        summary.push(format!("{codec}, {bitrate} кбит/с, preview={preview}"));
                    }
                    let text = if summary.is_empty() {
                        "Список форматов пуст; доступность потока неизвестна.".into()
                    } else {
                        summary.join("; ")
                    };
                    if options.check_stream {
                        stream_formats = Some(formats);
                    }
                    text
                }),
            ) {
                return Ok(report);
            }
            if let Some(formats) = stream_formats
                && !report.record(10, crate::stream_probe::probe_mp3(&formats).await)
            {
                return Ok(report);
            }
        } else {
            report.set(
                7,
                CheckStatus::NeedsVerification,
                "Доступность трека не подтверждена; download-info не запрашивался.",
            );
        }
        if found {
            let supplement = client.track_supplement(id).await;
            let has_lyrics = supplement
                .as_ref()
                .ok()
                .and_then(|s| s.lyrics.as_ref())
                .is_some_and(|lyrics| {
                    lyrics.has_rights == Some(true)
                        && [lyrics.full_lyrics.as_deref(), lyrics.lyrics.as_deref()]
                            .into_iter()
                            .flatten()
                            .any(|text| !text.trim().is_empty())
                });
            if !report.record(
                8,
                supplement.map(|_| "Supplement получен; текст в отчёт не записывается.".into()),
            ) {
                return Ok(report);
            }
            if !has_lyrics && report.checks[8].status == CheckStatus::Works {
                report.set(
                    8,
                    CheckStatus::NeedsVerification,
                    "Supplement получен, но непустой текст с hasRights=true не подтверждён.",
                );
            }
        }
    }
    report.record(
        9,
        client
            .rotor_dashboard()
            .await
            .map(|_| "Dashboard получен; очередь, настройки и feedback не проверялись.".into()),
    );
    Ok(report)
}

#[cfg(test)]
mod tests;

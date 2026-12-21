use super::*;
use noir_domain::{Request, WaveOptions};

pub enum WaveEvent {
    Radio,
    Start {
        id: i64,
        batch: Option<String>,
    },
    End {
        id: i64,
        batch: Option<String>,
        played: u64,
        finished: bool,
    },
}
impl WaveEvent {
    pub(super) async fn post(self, client: &Client) -> Result<(), ProviderError> {
        use yamuse::{RotorFeedback as Event, RotorFeedbackReport};
        let mut report = RotorFeedbackReport::default();
        let kind = match self {
            Self::Radio => {
                report.from = Some("NoirFlow".into());
                Event::RadioStarted
            }
            Self::Start { id, batch } => {
                report.track_id = Some(id);
                report.batch_id = batch;
                Event::TrackStarted
            }
            Self::End {
                id,
                batch,
                played,
                finished,
            } => {
                report.track_id = Some(id);
                report.batch_id = batch;
                report.total_played_seconds = Some(played as f64 / 1000.);
                if finished {
                    Event::TrackFinished
                } else {
                    Event::Skip
                }
            }
        };
        client
            .rotor_feedback("user:onyourwave", kind, &report)
            .await
            .map_err(|_| UNAVAILABLE)?;
        Ok(())
    }
    pub fn send(self, token: &str) -> Result<(), ProviderError> {
        self.send_for_session(token, None)
    }
    pub fn send_for_session(self, token: &str, session: Option<&str>) -> Result<(), ProviderError> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| UNAVAILABLE)?;
        rt.block_on(async {
            let client = YandexProvider::music_client(token)?;
            if let Some(session) = session {
                self.post_session(&client, session).await
            } else {
                self.post(&client).await
            }
        })
    }
    pub(super) async fn post_session(
        self,
        client: &Client,
        session: &str,
    ) -> Result<(), ProviderError> {
        if session.is_empty()
            || session.len() > 256
            || !session
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.:".contains(&b))
            || matches!(session, "." | "..")
        {
            return Err(INVALID);
        }
        let (kind, id, batch, played) = match self {
            Self::Radio => ("radioStarted", None, None, None),
            Self::Start { id, batch } => ("trackStarted", Some(id), batch, None),
            Self::End {
                id,
                batch,
                played,
                finished,
            } => (
                if finished { "trackFinished" } else { "skip" },
                Some(id),
                batch,
                Some(played as f64 / 1000.),
            ),
        };
        let mut event = serde_json::json!({"type":kind,"timestamp":chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs,true)});
        if let Some(id) = id {
            event["trackId"] = id.to_string().into();
        }
        if let Some(played) = played {
            event["totalPlayedSeconds"] = played.into();
        }
        let mut body = serde_json::json!({"event":event,"from":"NoirFlow"});
        if let Some(batch) = batch {
            body["batchId"] = batch.into();
        }
        let response = wave_post(client, &format!("/rotor/session/{session}/feedback"), body)?
            .send()
            .await
            .map_err(|_| UNAVAILABLE)?;
        if !response.status().is_success() {
            return Err(UNAVAILABLE);
        }
        let result = read_result(response, 65536).await.ok_or(UNAVAILABLE)?;
        if result == "ok"
            || (result.is_object()
                && result.get("error").is_none()
                && result.get("status").is_none_or(|s| s == "ok"))
        {
            Ok(())
        } else {
            Err(UNAVAILABLE)
        }
    }
}
const KEYS: [&[&str]; 3] = [
    &["all", "fun", "active", "calm", "sad"],
    &["default", "favorite", "popular", "discover"],
    &["any", "russian", "not-russian"],
];

fn wave_post(
    client: &Client,
    path: &str,
    body: serde_json::Value,
) -> Result<reqwest::RequestBuilder, ProviderError> {
    let base = client.base_url();
    #[cfg(not(test))]
    if base != yamuse::DEFAULT_BASE_URL {
        return Err(INVALID);
    }
    let mut auth = reqwest::header::HeaderValue::from_str(&format!(
        "OAuth {}",
        client.token().ok_or(INVALID)?
    ))
    .map_err(|_| INVALID)?;
    auth.set_sensitive(true);
    Ok(client
        .transport()
        .http()
        .post(format!("{base}{path}"))
        .header("authorization", auth)
        .header("user-agent", MUSIC_CLIENT)
        .header("X-Yandex-Music-Client", MUSIC_CLIENT)
        .header("accept-language", client.language().as_str())
        .header("content-type", "application/json")
        .body(body.to_string()))
}

async fn read_result(mut response: reqwest::Response, limit: usize) -> Option<serde_json::Value> {
    if !response.status().is_success() {
        return None;
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if chunk.len() > limit - bytes.len() {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    let mut body: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    if !body["error"].is_null() {
        return None;
    }
    Some(body.get_mut("result")?.take())
}

/// Held only by the audio owner. Neither the session ID nor the request URLs cross IPC.
pub struct WaveSession {
    choices: [u8; 3],
    id: Option<String>,
    recent: Vec<String>,
}

impl WaveSession {
    pub fn session_id(&self) -> Option<&str> {
        self.id.as_deref()
    }
    pub fn with_recent(choices: [u8; 3], recent: Vec<String>) -> Self {
        let mut session = Self::new(choices);
        session.recent = recent.into_iter().rev().take(200).collect();
        session.recent.reverse();
        session
    }
    pub fn new(choices: [u8; 3]) -> Self {
        Self {
            choices,
            id: None,
            recent: Vec::new(),
        }
    }

    pub(super) async fn fetch(&mut self, client: &Client) -> Result<WaveBatch, ProviderError> {
        use serde_json::json;
        let request = if let Some(id) = &self.id {
            let recent = &self.recent[self.recent.len().saturating_sub(30)..];
            wave_post(
                client,
                &format!("/rotor/session/{id}/tracks"),
                json!({"queue":recent}),
            )?
        } else {
            Request::PlayTunedWave {
                choices: self.choices,
            }
            .validate()?;
            let mut seeds = vec!["user:onyourwave".to_owned()];
            for (i, key) in ["settingMoodEnergy", "settingDiversity", "settingLanguage"]
                .iter()
                .enumerate()
            {
                let choice = usize::from(self.choices[i]);
                if choice != 0 {
                    seeds.push(format!("{key}:{}", KEYS[i][choice]));
                }
            }
            wave_post(
                client,
                "/rotor/session/new",
                json!({
                    "seeds": seeds, "queue": self.recent, "includeTracksInResponse":true, "interactive":true
                }),
            )?
        };
        let response = request
            .send()
            .await
            .map_err(|_| ProviderError("Нет ответа от сервиса волны."))?;
        match response.status().as_u16() {
            401 => return Err(ProviderError("HTTP 401 · Войдите в Яндекс заново.")),
            403 => return Err(ProviderError("HTTP 403 · Яндекс отклонил доступ к волне.")),
            429 => {
                return Err(ProviderError(
                    "HTTP 429 · Слишком много запросов. Подождите перед запуском волны.",
                ));
            }
            500..=599 => {
                return Err(ProviderError(
                    "HTTP 5xx · Сервис волны временно недоступен.",
                ));
            }
            _ => {}
        }
        let data = read_result(response, 4 * 1024 * 1024)
            .await
            .ok_or(ProviderError("Яндекс не подтвердил сеанс волны."))?;
        if ["terminated", "unknownSession"]
            .iter()
            .any(|k| data.get(*k).is_some_and(|v| v != false))
        {
            return Err(ProviderError("Яндекс завершил сеанс волны."));
        }
        if self.id.is_none() {
            let id = data["radioSessionId"]
                .as_str()
                .filter(|s| {
                    !s.is_empty()
                        && s.len() <= 256
                        && !matches!(*s, "." | "..")
                        && s.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"-_.:".contains(&b))
                })
                .ok_or(INVALID)?;
            self.id = Some(id.to_owned());
        }
        let mut batch = YandexProvider::decode_batch(&data)?;
        batch.tracks.retain(|t| {
            if self.recent.contains(&t.id.value) {
                return false;
            }
            self.recent.push(t.id.value.clone());
            true
        });
        if batch.tracks.is_empty() {
            return Err(ProviderError("В этой подборке нет новых треков."));
        }
        self.recent.drain(..self.recent.len().saturating_sub(200));
        Ok(batch)
    }
}

impl YandexProvider {
    pub async fn track_rating(&mut self, id: &MediaId) -> Result<(bool, bool), ProviderError> {
        Request::TrackRating { id: id.clone() }.validate()?;
        self.ready()?;
        if self.collection_ids.is_none() {
            self.collection_ids = Some(self.rating_ids("likes", Method::Collection).await?);
        }
        if self.disliked_ids.is_none() {
            self.disliked_ids = Some(self.rating_ids("dislikes", Method::Dislikes).await?);
        }
        Ok((
            self.collection_ids
                .as_ref()
                .is_some_and(|ids| ids.contains(&id.value)),
            self.disliked_ids
                .as_ref()
                .is_some_and(|ids| ids.contains(&id.value)),
        ))
    }
    pub async fn wave_options(&mut self) -> Result<WaveOptions, ProviderError> {
        self.enabled(Method::WaveInfo)?;
        self.wave_options = None;
        let result = self.client.rotor_station_info("user:onyourwave").await;
        let info = self.checked(result, Method::WaveInfo)?;
        let [info] = info.as_slice() else {
            return self.validated(Err(INVALID));
        };
        let station = info.station.as_ref().ok_or(INVALID);
        let station = self.validated(station)?;
        if !matches!(
            station.id.as_ref().and_then(|id| id.as_string()).as_deref(),
            Some("user:onyourwave" | "my:station")
        ) {
            return self.validated(Err(INVALID));
        }
        let restrictions = station.restrictions2.as_ref().ok_or(UNAVAILABLE)?;
        let settings = info.settings2.as_ref().ok_or(UNAVAILABLE)?;
        let mut options = WaveOptions {
            choices: [0; 3],
            allowed: [0; 3],
        };
        for (i, (field, current)) in [
            (&restrictions.mood_energy, &settings.mood_energy),
            (&restrictions.diversity, &settings.diversity),
            (&restrictions.language, &settings.language),
        ]
        .into_iter()
        .enumerate()
        {
            let field = field.as_ref().ok_or(UNAVAILABLE)?;
            for (index, key) in KEYS[i].iter().enumerate() {
                if field
                    .possible_values
                    .iter()
                    .any(|v| v.value.as_deref() == Some(*key))
                {
                    options.allowed[i] |= 1 << index;
                }
            }
            let index = KEYS[i]
                .iter()
                .position(|key| current.as_deref() == Some(*key))
                .ok_or(UNAVAILABLE)?;
            if options.allowed[i] & (1 << index) == 0 {
                return Err(UNAVAILABLE);
            }
            options.choices[i] = index as u8;
        }
        self.wave_options = Some(options);
        Ok(options)
    }
    pub(super) async fn save_wave_options(
        &mut self,
        choices: [u8; 3],
    ) -> Result<(), ProviderError> {
        if self.wave_save_disabled {
            return Err(ProviderError(
                "Сохранение недоступно. Можно включить волну на один раз.",
            ));
        }
        let options = self.wave_options.ok_or(UNAVAILABLE)?;
        if choices == options.choices
            || choices
                .iter()
                .enumerate()
                .any(|(i, c)| options.allowed[i] & (1 << c) == 0)
        {
            return Err(UNAVAILABLE);
        }
        let [m, d, l] = choices.map(usize::from);
        // yamuse 0.3.2 encodes settings3 as form data. This route expects JSON.
        let request = wave_post(
            &self.client,
            "/rotor/station/user:onyourwave/settings3",
            serde_json::json!({
                "moodEnergy": KEYS[0][m], "diversity": KEYS[1][d], "language": KEYS[2][l], "type":"rotor"
            }),
        )?;
        self.mutation_uncertain = true;
        self.wave_options = None;
        let failure = match request.send().await {
            Ok(response) if response.status().is_success() => {
                match read_result(response, 65536).await {
                    Some(value)
                        if value == "ok" || value.get("status").is_some_and(|s| s == "ok") =>
                    {
                        None
                    }
                    _ => Some(ProviderError(
                        "Яндекс не подтвердил сохранение. Перезапустите Core и проверьте настройки волны.",
                    )),
                }
            }
            Ok(response) if matches!(response.status().as_u16(), 400 | 404 | 405 | 415 | 422) => {
                self.mutation_uncertain = false;
                self.wave_save_disabled = true;
                return Err(ProviderError(
                    "Яндекс отклонил настройки волны. Изменения не сохранены.",
                ));
            }
            Ok(response) if matches!(response.status().as_u16(), 401 | 403) => Some(ProviderError(
                "Яндекс отклонил доступ. Перезапустите Core и проверьте вход.",
            )),
            Ok(_) => Some(ProviderError(
                "Сохранение не подтверждено. Перезапустите Core и проверьте настройки волны.",
            )),
            Err(_) => Some(ProviderError(
                "Нет ответа от Яндекса. Перезапустите Core и проверьте настройки волны.",
            )),
        };
        if let Some(error) = failure {
            self.halted = Some(error.clone());
            return Err(error);
        }
        self.wave_options = Some(WaveOptions { choices, ..options });
        Ok(())
    }
}

use crate::{CheckStatus, ProbeError, ProbeOptions, ProbeReport, probe};
use std::time::Duration;
use yamuse::{DeviceAuthOptions, Error, models::DeviceCode};

pub async fn probe_with_device_auth(
    options: &ProbeOptions,
    on_code: impl FnOnce(&str, &str, u64),
    on_authenticated: impl FnOnce(&str) -> Result<(), ProbeError>,
) -> Result<ProbeReport, ProbeError> {
    let token = device_token(on_code).await?;
    let mut report = probe(&token, options).await?;
    if report.access_confirmed && !report.stopped {
        on_authenticated(&token)?;
    }
    report.checks[11].status = CheckStatus::Works;
    report.checks[11].detail = "Device Flow завершён; токен не включён в отчёт.".into();
    Ok(report)
}

async fn device_token(on_code: impl FnOnce(&str, &str, u64)) -> Result<String, ProbeError> {
    let client = crate::probe::make_client(None, "https://api.music.yandex.net")?;
    // User explicitly authorized yamuse's standard OAuth client for this test.
    let auth = DeviceAuthOptions {
        device_name: "Noir Flow".into(),
        ..Default::default()
    };
    let code = client
        .request_device_code(&auth)
        .await
        .map_err(auth_error)?;
    let (url, user_code, lifetime) = prompt(&code)?;
    let interval = Duration::from_secs(code.interval.unwrap_or(5).max(3));
    on_code(url, user_code, lifetime);
    let token = tokio::time::timeout(Duration::from_secs(lifetime), async {
        loop {
            tokio::time::sleep(interval).await;
            if let Some(token) = client
                .poll_device_token(code.device_code.as_deref().unwrap(), &auth)
                .await
                .map_err(auth_error)?
            {
                return token
                    .access_token
                    .filter(|value| !value.trim().is_empty())
                    .ok_or(ProbeError::DeviceAuth("Яндекс не вернул токен доступа."));
            }
        }
    })
    .await
    .map_err(|_| ProbeError::DeviceAuth("Истёк срок ожидания подтверждения входа."))??;
    Ok(token)
}

pub async fn verified_login(on_code: impl FnOnce(&str, &str, u64)) -> Result<String, ProbeError> {
    let token = device_token(on_code).await?;
    crate::YandexProvider::connect(&token)
        .await
        .map_err(|error| ProbeError::DeviceAuth(error.0))?;
    Ok(token)
}

fn auth_error(error: Error) -> ProbeError {
    ProbeError::DeviceAuth(match error {
        Error::Unauthorized(_) => "Яндекс отклонил вход (401/403); проверка остановлена.",
        Error::BadRequest(_) | Error::DeviceAuth(_) => {
            "Яндекс отклонил запрос Device Flow; проверка остановлена."
        }
        Error::RateLimited { .. } => {
            "Яндекс ограничил частоту запросов (429); проверка остановлена."
        }
        Error::TimedOut => "Время ожидания ответа Яндекса истекло; проверка остановлена.",
        Error::Network(_) => "Сетевая ошибка при Device Flow; проверка остановлена.",
        _ => "Не удалось подтвердить ответ Device Flow; подробности скрыты.",
    })
}

fn prompt(code: &DeviceCode) -> Result<(&str, &str, u64), ProbeError> {
    let invalid = || {
        ProbeError::DeviceAuth(
            "Яндекс вернул неполные или неподходящие данные подтверждения входа.",
        )
    };
    code.device_code
        .as_deref()
        .filter(|value| !value.is_empty())
        .ok_or_else(invalid)?;
    let user_code = code
        .user_code
        .as_deref()
        .filter(|value| {
            !value.is_empty()
                && value.len() <= 64
                && value
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
        .ok_or_else(invalid)?;
    let url = code.verification_url.as_deref().ok_or_else(invalid)?;
    if url.bytes().any(|b| b.is_ascii_control()) {
        return Err(invalid());
    }
    let parsed = reqwest::Url::parse(url).map_err(|_| invalid())?;
    if parsed.port().is_some()
        || parsed.scheme() != "https"
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || !matches!(
            parsed.host_str(),
            Some(
                "ya.ru"
                    | "yandex.ru"
                    | "oauth.yandex.ru"
                    | "oauth.yandex.com"
                    | "passport.yandex.ru"
                    | "passport.yandex.com"
            )
        )
    {
        return Err(invalid());
    }
    let lifetime = code.expires_in.unwrap_or(300).min(600);
    if lifetime == 0 {
        return Err(invalid());
    }
    Ok((url, user_code, lifetime))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn invalid_device_prompts_are_rejected_before_polling() {
        for value in [
            json!({"device_code":"private", "user_code":"ABCD-EFGH"}),
            json!({"device_code":"private", "verification_url":"https://ya.ru/device"}),
            json!({"user_code":"ABCD-EFGH", "verification_url":"https://ya.ru/device"}),
            json!({"device_code":"private", "user_code":"ABCD-EFGH", "verification_url":"https://example.com"}),
            json!({"device_code":"private", "user_code":"ABCD-EFGH", "verification_url":"http://ya.ru/device"}),
            json!({"device_code":"private", "user_code":"ABCD-EFGH", "verification_url":"https://ya.ru/\ndevice"}),
            json!({"device_code":"private", "user_code":"ABCD-EFGH", "verification_url":"https://ya.ru/device", "expires_in":0}),
        ] {
            let code = serde_json::from_value(value).unwrap();
            assert!(prompt(&code).is_err());
        }
    }

    #[test]
    fn prompt_exposes_only_the_public_code_and_a_bounded_lifetime() {
        let code = serde_json::from_value(json!({
            "device_code":"private-device-secret", "user_code":"ABCD-EFGH",
            "verification_url":"https://ya.ru/device", "expires_in":900
        }))
        .unwrap();
        let (url, user_code, lifetime) = prompt(&code).unwrap();
        assert_eq!(url, "https://ya.ru/device");
        assert_eq!(user_code, "ABCD-EFGH");
        assert_eq!(lifetime, 600);
    }
}

use noir_windows::TokenStore;
use noir_yandex::{ProbeOptions, ProbeReport, probe, probe_with_device_auth};
use std::{
    env,
    io::{self, Read},
    process::ExitCode,
};

const HELP: &str = r#"Noir Flow api-probe

Без аргументов: отчёт без сетевых запросов, код выхода 2.
--live          Разрешить сетевую проверку
--device-auth   Вход по коду устройства; проверенный вход сохраняется в Credential Manager
--saved-auth    Использовать сохранённый вход, без браузера
--token-stdin   Читать токен из перенаправленного stdin (максимум 16 КиБ)
--logout        Удалить только сохранённый вход Noir Flow
--check-stream  Получить до 512 КиБ MP3 и проверить декодирование
--query TEXT    Поиск треков
--track-id ID   Проверка конкретного положительного ID
--help          Эта справка

Режимы входа и --check-stream требуют --live. Источники токена не совмещаются.
Device Flow использует стандартный OAuth-клиент yamuse.
Отчёт печатается в stdout. Токены и подписанные ссылки не выводятся.
Код 0: профиль с UID получен; 2: доступ не подтверждён/остановка/ошибка ввода.
Успешный sample decode не означает готовность полного аудиоплеера.
"#;

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    match run().await {
        Ok(code) => code,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::from(2)
        }
    }
}

async fn run() -> Result<ExitCode, String> {
    let mut live = false;
    let mut device_auth = false;
    let mut token_stdin = false;
    let mut saved_auth = false;
    let mut logout = false;
    let mut options = ProbeOptions::default();
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--help" | "-h" => {
                print!("{HELP}");
                return Ok(ExitCode::SUCCESS);
            }
            "--live" => live = true,
            "--device-auth" => device_auth = true,
            "--token-stdin" => token_stdin = true,
            "--saved-auth" => saved_auth = true,
            "--logout" => logout = true,
            "--check-stream" => options.check_stream = true,
            "--query" => {
                options.query = args
                    .next()
                    .filter(|q| !q.trim().is_empty() && q.len() <= 512 && !q.starts_with('-'))
                    .ok_or("После --query нужен непустой текст до 512 байт.")?;
            }
            "--track-id" => {
                options.track_id = Some(
                    args.next()
                        .and_then(|id| id.parse::<u64>().ok())
                        .filter(|id| *id > 0 && *id <= i64::MAX as u64)
                        .ok_or(
                            "После --track-id нужен положительный числовой ID в диапазоне i64.",
                        )?,
                );
            }
            _ => {
                return Err(
                    "Неизвестный аргумент; используйте --help. Токен аргументом не принимается."
                        .into(),
                );
            }
        }
    }
    if [device_auth, token_stdin, saved_auth, logout]
        .into_iter()
        .filter(|selected| *selected)
        .count()
        > 1
    {
        return Err("Режимы входа и --logout нельзя использовать вместе.".into());
    }
    if (device_auth || saved_auth || options.check_stream) && !live {
        return Err("Режим входа требует --live.".into());
    }
    if logout {
        TokenStore::yandex()
            .and_then(|store| store.delete())
            .map_err(|error| error.to_string())?;
        println!("Сохранённый вход Noir Flow удалён.");
        return Ok(ExitCode::SUCCESS);
    }
    if !live {
        println!(
            "{}\nСеть не использовалась. Для проверки своего токена нужен --live.",
            ProbeReport::not_run().to_markdown()
        );
        return Ok(ExitCode::from(2));
    }
    let report = if device_auth {
        let store = TokenStore::yandex().map_err(|error| error.to_string())?;
        probe_with_device_auth(&options, |url, code, lifetime| {
            eprintln!("Откройте: {url}\nКод: {code}\nОжидание подтверждения: до {lifetime} секунд. Проверенный токен будет сохранён в Windows Credential Manager.");
        }, |token| {
            store.save(token).map_err(|_| noir_yandex::ProbeError::CredentialStore)?;
            eprintln!("Вход сохранён в Windows Credential Manager.");
            Ok(())
        }).await.map_err(|error| error.to_string())?
    } else {
        let token = if saved_auth {
            TokenStore::yandex()
                .and_then(|store| store.load())
                .map_err(|error| error.to_string())?
                .ok_or("Сохранённого входа нет; используйте --live --device-auth.")?
        } else if token_stdin {
            let mut token = String::new();
            io::stdin()
                .take(16385)
                .read_to_string(&mut token)
                .map_err(|_| "Не удалось прочитать токен из stdin.")?;
            if token.len() > 16384 {
                return Err("Слишком длинный токен в stdin.".into());
            }
            token.trim().to_owned()
        } else {
            env::var("NOIR_YANDEX_TOKEN")
                .map_err(|_| "Нужен NOIR_YANDEX_TOKEN или --token-stdin.")?
        };
        probe(&token, &options)
            .await
            .map_err(|error| error.to_string())?
    };
    print!("{}", report.to_markdown());
    Ok(if report.access_confirmed && !report.stopped {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(2)
    })
}

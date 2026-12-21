//! Manual self-update: signed portable EXE from GitHub Releases, staged and
//! swapped after the old process exits. No provider credentials are involved.
use crate::AppWindow;
use reqwest::blocking::Client;
use reqwest::header::{ACCEPT, CONTENT_TYPE, LOCATION};
use ring::signature::{ED25519, UnparsedPublicKey};
use slint::{ComponentHandle, Timer, TimerMode};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const RELEASES_API: &str = "https://api.github.com/repos/suikan16/noir-flow/releases/latest";
const DOWNLOAD_BASE: &str = "https://github.com/suikan16/noir-flow/releases/download";
// Release executables are signed offline with tools/update-sign; this key only verifies.
const UPDATE_PUBLIC_KEY_HEX: &str =
    "8a42617f2fe9d8cfb6902a4a78dddc7e0ba13d2542b90b1ba6b1d974854dd9eb";
const GITHUB_HOSTS: &[&str] = &[
    "github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
];
const MAX_METADATA: usize = 512 * 1024;
const MAX_DOWNLOAD: u64 = 128 * 1024 * 1024;
const MAX_REDIRECTS: usize = 3;
const MAX_NOTES_CHARS: usize = 2000;
const READY_TIMEOUT: Duration = Duration::from_secs(30);
const READY_DELAY_MS: u64 = 1200;
const OLD_CLEANUP_DELAY: Duration = Duration::from_secs(3);

const ERR_NETWORK: &str = "Не удалось проверить обновления. Проверьте подключение к интернету.";
const ERR_GITHUB: &str =
    "GitHub временно недоступен или ограничил частоту проверок. Попробуйте позже.";
const ERR_RESPONSE: &str = "Не удалось прочитать ответ GitHub.";
const ERR_VERSION: &str = "Последний релиз имеет неподдерживаемый номер версии.";
const ERR_PRERELEASE: &str = "Предварительные релизы не устанавливаются автоматически.";
const ERR_ASSET: &str = "В релизе не найден подписанный файл обновления для Windows x64.";
const ERR_SIGNATURE: &str = "Обновление не прошло проверку подлинности.";
const ERR_DOWNLOAD: &str =
    "Не удалось скачать обновление. Проверьте подключение и попробуйте ещё раз.";
const ERR_SIZE: &str = "Размер загруженного файла не совпадает с заявленным.";
const ERR_SAVE: &str = "Не удалось сохранить обновление на диск.";
const ERR_FOLDER: &str = "Не удалось определить папку обновлений.";

#[derive(Clone, Debug, PartialEq)]
struct Offer {
    version: String,
    notes: String,
    size: u64,
    exe_url: String,
    sig_url: String,
}

#[derive(Clone, Debug, PartialEq)]
enum Checked {
    UpToDate,
    Available(Offer),
}

#[derive(Clone, Debug)]
struct Staged {
    version: String,
    exe: PathBuf,
    sig: PathBuf,
}

static OFFER: Mutex<Option<Offer>> = Mutex::new(None);
static STAGED: Mutex<Option<Staged>> = Mutex::new(None);
static HELPER_CHILD: Mutex<Option<Child>> = Mutex::new(None);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Version {
    major: u64,
    minor: u64,
    patch: u64,
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

fn version_part(text: &str) -> Option<u64> {
    if text.is_empty() || text.len() > 6 || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

fn parse_numeric(text: &str) -> Option<Version> {
    let mut parts = text.split('.');
    let major = version_part(parts.next()?)?;
    let minor = version_part(parts.next()?)?;
    let patch = version_part(parts.next()?)?;
    parts.next().is_none().then_some(Version {
        major,
        minor,
        patch,
    })
}

/// Stable release tags only: `vX.Y.Z` without leading zeroes or suffixes.
fn parse_tag(tag: &str) -> Option<Version> {
    let version = parse_numeric(tag.strip_prefix('v')?)?;
    (tag == format!("v{version}")).then_some(version)
}

fn parse_current(text: &str) -> Option<Version> {
    parse_numeric(text.split(['-', '+']).next()?)
}

fn decode_hex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) || !text.is_ascii() {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&text[index..index + 2], 16).ok())
        .collect()
}

fn verify_signature(message: &[u8], signature: &[u8], public_hex: &str) -> bool {
    let Some(key) = decode_hex(public_hex) else {
        return false;
    };
    key.len() == 32
        && signature.len() == 64
        && UnparsedPublicKey::new(&ED25519, key)
            .verify(message, signature)
            .is_ok()
}

fn sanitize_notes(raw: &str) -> String {
    let mut out = String::new();
    let mut chars = raw.chars().peekable();
    let mut count = 0usize;
    let mut truncated = false;
    while let Some(ch) = chars.next() {
        if count >= MAX_NOTES_CHARS {
            truncated = true;
            break;
        }
        let ch = match ch {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    continue;
                }
                '\n'
            }
            '\n' | '\t' => ch,
            ch if ch.is_control() => ' ',
            ch => ch,
        };
        out.push(ch);
        count += 1;
    }
    let mut text = out.trim().to_string();
    if truncated {
        text.push_str("\n…");
    }
    if text.is_empty() {
        text = "Изменения в релизе не описаны.".into();
    }
    text
}

fn unique_asset_size(assets: &[serde_json::Value], wanted: &str) -> Option<u64> {
    let mut found = assets
        .iter()
        .filter(|asset| asset.get("name").and_then(serde_json::Value::as_str) == Some(wanted));
    let asset = found.next()?;
    if found.next().is_some() {
        return None;
    }
    asset.get("size").and_then(serde_json::Value::as_u64)
}

fn parse_release(raw: &[u8], current_version: &str) -> Result<Checked, &'static str> {
    let current = parse_current(current_version).ok_or(ERR_VERSION)?;
    let value: serde_json::Value = serde_json::from_slice(raw).map_err(|_| ERR_RESPONSE)?;
    if value.get("draft").and_then(serde_json::Value::as_bool) == Some(true)
        || value.get("prerelease").and_then(serde_json::Value::as_bool) == Some(true)
    {
        return Err(ERR_PRERELEASE);
    }
    let tag = value
        .get("tag_name")
        .and_then(serde_json::Value::as_str)
        .ok_or(ERR_RESPONSE)?;
    let latest = parse_tag(tag).ok_or(ERR_VERSION)?;
    if latest <= current {
        return Ok(Checked::UpToDate);
    }
    let assets = value
        .get("assets")
        .and_then(serde_json::Value::as_array)
        .ok_or(ERR_RESPONSE)?;
    let exe_name = format!("Noir-Flow-{latest}-win64.exe");
    let sig_name = format!("{exe_name}.sig");
    let size = unique_asset_size(assets, &exe_name).ok_or(ERR_ASSET)?;
    let sig_size = unique_asset_size(assets, &sig_name).ok_or(ERR_ASSET)?;
    if size == 0 || size > MAX_DOWNLOAD || sig_size != 64 {
        return Err(ERR_ASSET);
    }
    let notes = sanitize_notes(
        value
            .get("body")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default(),
    );
    Ok(Checked::Available(Offer {
        version: latest.to_string(),
        notes,
        size,
        exe_url: format!("{DOWNLOAD_BASE}/v{latest}/{exe_name}"),
        sig_url: format!("{DOWNLOAD_BASE}/v{latest}/{sig_name}"),
    }))
}

fn user_agent() -> String {
    format!("NoirFlow/{} (desktop updater)", env!("CARGO_PKG_VERSION"))
}

fn api_client() -> Result<Client, &'static str> {
    Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(20))
        .user_agent(user_agent())
        .build()
        .map_err(|_| ERR_NETWORK)
}

fn download_client() -> Result<Client, &'static str> {
    Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(300))
        .user_agent(user_agent())
        .build()
        .map_err(|_| ERR_DOWNLOAD)
}

fn fetch_metadata(client: &Client, url: &str) -> Result<Vec<u8>, &'static str> {
    let mut response = client
        .get(url)
        .header(ACCEPT, "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .send()
        .map_err(|_| ERR_NETWORK)?;
    let status = response.status();
    if status == reqwest::StatusCode::NOT_FOUND {
        return Err("Релизы ещё не опубликованы.");
    }
    if !status.is_success() {
        return Err(ERR_GITHUB);
    }
    let json = response
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.to_ascii_lowercase().starts_with("application/json"));
    if !json
        || response
            .content_length()
            .is_some_and(|n| n > MAX_METADATA as u64)
    {
        return Err(ERR_RESPONSE);
    }
    let mut bytes = Vec::new();
    let mut buffer = [0u8; 8192];
    loop {
        let read = response.read(&mut buffer).map_err(|_| ERR_NETWORK)?;
        if read == 0 {
            break;
        }
        if bytes.len() + read > MAX_METADATA {
            return Err(ERR_RESPONSE);
        }
        bytes.extend_from_slice(&buffer[..read]);
    }
    Ok(bytes)
}

fn check_latest(current_version: &str) -> Result<Checked, &'static str> {
    let client = api_client()?;
    let raw = fetch_metadata(&client, RELEASES_API)?;
    parse_release(&raw, current_version)
}

fn valid_download_url(url: &reqwest::Url, https_only: bool, hosts: &[&str]) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    let scheme_ok = if https_only {
        url.scheme() == "https"
    } else {
        matches!(url.scheme(), "https" | "http")
    };
    let port_ok =
        url.port_or_known_default() == Some(if url.scheme() == "https" { 443 } else { 80 });
    scheme_ok
        && port_ok
        && hosts
            .iter()
            .any(|allowed| host.eq_ignore_ascii_case(allowed))
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
        && url.path().starts_with('/')
        && url.as_str().len() <= 4096
        && !url.as_str().chars().any(char::is_control)
}

fn read_limited<R: Read, F: FnMut(u64)>(
    mut reader: R,
    expected: u64,
    mut progress: F,
) -> Result<Vec<u8>, &'static str> {
    if expected == 0 || expected > MAX_DOWNLOAD {
        return Err(ERR_SIZE);
    }
    let mut bytes = Vec::with_capacity(expected.min(1024 * 1024) as usize);
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = reader.read(&mut buffer).map_err(|_| ERR_DOWNLOAD)?;
        if read == 0 {
            break;
        }
        if bytes.len() as u64 + read as u64 > expected {
            return Err(ERR_SIZE);
        }
        bytes.extend_from_slice(&buffer[..read]);
        progress(bytes.len() as u64);
    }
    if bytes.len() as u64 != expected {
        return Err(ERR_SIZE);
    }
    Ok(bytes)
}

fn download_bounded<F: FnMut(u64)>(
    client: &Client,
    url: &str,
    expected: u64,
    https_only: bool,
    hosts: &[&str],
    progress: F,
) -> Result<Vec<u8>, &'static str> {
    if expected == 0 || expected > MAX_DOWNLOAD {
        return Err(ERR_SIZE);
    }
    let mut current = reqwest::Url::parse(url).map_err(|_| ERR_DOWNLOAD)?;
    for _ in 0..=MAX_REDIRECTS {
        if !valid_download_url(&current, https_only, hosts) {
            return Err(ERR_DOWNLOAD);
        }
        let response = client
            .get(current.clone())
            .header(ACCEPT, "application/octet-stream")
            .send()
            .map_err(|_| ERR_DOWNLOAD)?;
        if response.status().is_redirection() {
            let location = response
                .headers()
                .get(LOCATION)
                .and_then(|value| value.to_str().ok())
                .ok_or(ERR_DOWNLOAD)?;
            current = current.join(location).map_err(|_| ERR_DOWNLOAD)?;
            continue;
        }
        if response.status() != reqwest::StatusCode::OK {
            return Err(ERR_DOWNLOAD);
        }
        if response
            .content_length()
            .is_some_and(|length| length != expected)
        {
            return Err(ERR_SIZE);
        }
        return read_limited(response, expected, progress);
    }
    Err(ERR_DOWNLOAD)
}

fn updates_dir() -> Option<PathBuf> {
    let base = PathBuf::from(std::env::var_os("LOCALAPPDATA")?);
    base.is_absolute()
        .then(|| base.join("NoirFlow").join("updates"))
}

fn staged_paths(dir: &Path, version: &str) -> (PathBuf, PathBuf) {
    let exe = dir.join(format!("Noir-Flow-{version}-win64.exe"));
    let sig = dir.join(format!("Noir-Flow-{version}-win64.exe.sig"));
    (exe, sig)
}

fn write_staged(path: &Path, bytes: &[u8]) -> Result<(), &'static str> {
    let mut part = path.as_os_str().to_os_string();
    part.push(".part");
    let part = PathBuf::from(part);
    let _ = std::fs::remove_file(path);
    let written = std::fs::write(&part, bytes).and_then(|_| std::fs::rename(&part, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&part);
        return Err(ERR_SAVE);
    }
    Ok(())
}

fn stage_offer<F: FnMut(u64)>(
    offer: &Offer,
    dir: &Path,
    mut progress: F,
) -> Result<Staged, &'static str> {
    let client = download_client()?;
    let bytes = download_bounded(
        &client,
        &offer.exe_url,
        offer.size,
        true,
        GITHUB_HOSTS,
        &mut progress,
    )?;
    let signature = download_bounded(&client, &offer.sig_url, 64, true, GITHUB_HOSTS, |_| {})?;
    if !verify_signature(&bytes, &signature, UPDATE_PUBLIC_KEY_HEX) {
        return Err(ERR_SIGNATURE);
    }
    std::fs::create_dir_all(dir).map_err(|_| ERR_SAVE)?;
    let (exe, sig) = staged_paths(dir, &offer.version);
    write_staged(&exe, &bytes)?;
    write_staged(&sig, &signature)?;
    Ok(Staged {
        version: offer.version.clone(),
        exe,
        sig,
    })
}

fn append_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut value = path.as_os_str().to_os_string();
    value.push(suffix);
    PathBuf::from(value)
}

fn backup_path(target: &Path) -> PathBuf {
    append_suffix(target, ".old")
}

fn restore_old(target: &Path, backup: &Path) -> bool {
    let _ = std::fs::remove_file(target);
    if std::fs::copy(backup, target).is_ok() {
        return true;
    }
    std::fs::rename(backup, target).is_ok()
}

fn read_bounded_file(path: &Path, max: u64) -> Result<Vec<u8>, ()> {
    let metadata = std::fs::metadata(path).map_err(|_| ())?;
    if !metadata.is_file() || metadata.len() == 0 || metadata.len() > max {
        return Err(());
    }
    std::fs::read(path).map_err(|_| ())
}

fn wait_for_parent<R: Read>(input: &mut R) {
    let mut buffer = [0u8; 16];
    loop {
        match input.read(&mut buffer) {
            Ok(0) => break,
            Ok(_) => continue,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
}

fn valid_ready_path(path: &Path) -> bool {
    let Some(dir) = updates_dir() else {
        return false;
    };
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    let Some(parent) = path.parent() else {
        return false;
    };
    name.starts_with("ready-")
        && name.ends_with(".txt")
        && std::fs::canonicalize(parent).ok() == std::fs::canonicalize(dir).ok()
}

fn apply_after_exit(target: &Path, args: &[String]) -> i32 {
    if args.len() != 2 {
        return 1;
    }
    let staged = PathBuf::from(&args[0]);
    let sig_path = PathBuf::from(&args[1]);
    let Ok(bytes) = read_bounded_file(&staged, MAX_DOWNLOAD) else {
        return 1;
    };
    let Ok(signature) = read_bounded_file(&sig_path, 64) else {
        return 1;
    };
    if signature.len() != 64 || !verify_signature(&bytes, &signature, UPDATE_PUBLIC_KEY_HEX) {
        return 1;
    }
    let backup = backup_path(target);
    let _ = std::fs::remove_file(&backup);
    if std::fs::rename(target, &backup).is_err() {
        return 1;
    }
    let temp = append_suffix(target, ".new");
    let _ = std::fs::remove_file(&temp);
    let replaced = std::fs::write(&temp, &bytes).and_then(|_| std::fs::rename(&temp, target));
    if replaced.is_err() {
        let _ = std::fs::remove_file(&temp);
        restore_old(target, &backup);
        return 1;
    }
    let Some(dir) = updates_dir() else {
        restore_old(target, &backup);
        return 1;
    };
    let ready = dir.join(format!("ready-{}.txt", std::process::id()));
    let _ = std::fs::remove_file(&ready);
    let Ok(mut child) = Command::new(target)
        .arg("--update-ready")
        .arg(&ready)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        restore_old(target, &backup);
        return 1;
    };
    let deadline = Instant::now() + READY_TIMEOUT;
    let mut started = false;
    loop {
        if ready.is_file() {
            started = true;
            break;
        }
        match child.try_wait() {
            Ok(Some(_)) | Err(_) => break,
            Ok(None) => {}
        }
        if Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    if started {
        let _ = std::fs::remove_file(&ready);
        let _ = std::fs::remove_file(&staged);
        let _ = std::fs::remove_file(&sig_path);
        return 0;
    }
    let _ = child.kill();
    let _ = child.wait();
    let _ = std::fs::remove_file(&ready);
    restore_old(target, &backup);
    1
}

fn relaunch(target: &Path) {
    let backup = backup_path(target);
    for path in [target, backup.as_path()] {
        let spawned = Command::new(path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        if spawned.is_ok() {
            break;
        }
    }
}

/// Runs in the helper mode of the old EXE after the UI process has exited.
pub fn apply_update(args: &[String]) -> i32 {
    let Ok(target) = std::env::current_exe() else {
        return 1;
    };
    let mut stdin = std::io::stdin().lock();
    wait_for_parent(&mut stdin);
    let code = apply_after_exit(&target, args);
    if code != 0 {
        relaunch(&target);
    }
    code
}

/// Timer in a freshly launched EXE that tells the old helper the window is up.
pub fn ready_timer(args: &[String]) -> Option<Timer> {
    let position = args.iter().position(|arg| arg == "--update-ready")?;
    let path = PathBuf::from(args.get(position + 1)?);
    if !valid_ready_path(&path) {
        return None;
    }
    let timer = Timer::default();
    timer.start(
        TimerMode::SingleShot,
        Duration::from_millis(READY_DELAY_MS),
        move || {
            let _ = std::fs::write(&path, b"ready");
        },
    );
    Some(timer)
}

/// The old helper exits after the handshake; its `.old` image is removed later.
pub fn schedule_old_cleanup() {
    let Ok(current) = std::env::current_exe() else {
        return;
    };
    let old = backup_path(&current);
    if !old.is_file() {
        return;
    }
    std::thread::spawn(move || {
        std::thread::sleep(OLD_CLEANUP_DELAY);
        let _ = std::fs::remove_file(old);
    });
}

fn set_error(ui: &AppWindow, message: &'static str) {
    ui.set_update_state("error".into());
    ui.set_update_message(message.into());
    ui.set_update_progress(0);
}

pub fn attach(ui: &AppWindow) {
    ui.set_update_state("idle".into());
    ui.set_update_message("Проверьте наличие новой версии на GitHub.".into());
    ui.set_update_notes("".into());
    ui.set_update_progress(0);

    let weak = ui.as_weak();
    ui.on_update_check(move || {
        let Some(window) = weak.upgrade() else {
            return;
        };
        if !matches!(
            window.get_update_state().as_str(),
            "idle" | "uptodate" | "error"
        ) {
            return;
        }
        window.set_update_state("checking".into());
        window.set_update_message("Проверяем обновления…".into());
        window.set_update_notes("".into());
        window.set_update_progress(0);
        let weak = weak.clone();
        std::thread::spawn(move || {
            let result = check_latest(env!("CARGO_PKG_VERSION"));
            let _ = weak.upgrade_in_event_loop(move |ui| {
                if ui.get_update_state().as_str() != "checking" {
                    return;
                }
                match result {
                    Ok(Checked::UpToDate) => {
                        ui.set_update_state("uptodate".into());
                        ui.set_update_message("Установлена последняя версия.".into());
                    }
                    Ok(Checked::Available(offer)) => {
                        let message = format!("Доступна версия {}.", offer.version);
                        *OFFER.lock().unwrap() = Some(offer.clone());
                        ui.set_update_notes(offer.notes.as_str().into());
                        ui.set_update_message(message.into());
                        ui.set_update_state("available".into());
                    }
                    Err(message) => set_error(&ui, message),
                }
            });
        });
    });

    let weak = ui.as_weak();
    ui.on_update_download(move || {
        let Some(window) = weak.upgrade() else {
            return;
        };
        if window.get_update_state().as_str() != "available" {
            return;
        }
        let Some(offer) = OFFER.lock().unwrap().clone() else {
            set_error(&window, ERR_RESPONSE);
            return;
        };
        let Some(dir) = updates_dir() else {
            set_error(&window, ERR_FOLDER);
            return;
        };
        window.set_update_state("downloading".into());
        window.set_update_message("Скачиваем обновление…".into());
        window.set_update_progress(0);
        let weak = weak.clone();
        std::thread::spawn(move || {
            let mut last = -1i32;
            let result = {
                let weak = weak.clone();
                let offer_ref = &offer;
                stage_offer(offer_ref, &dir, move |downloaded| {
                    let percent = (downloaded.min(offer_ref.size) * 100 / offer_ref.size.max(1)) as i32;
                    if percent != last {
                        last = percent;
                        let weak = weak.clone();
                        let _ = weak.upgrade_in_event_loop(move |ui| {
                            if ui.get_update_state().as_str() == "downloading" {
                                ui.set_update_progress(percent);
                            }
                        });
                    }
                })
            };
            let _ = weak.upgrade_in_event_loop(move |ui| {
                if ui.get_update_state().as_str() != "downloading" {
                    return;
                }
                match result {
                    Ok(staged) => {
                        let message = format!(
                            "Обновление {} готово к установке. Перезапуск остановит воспроизведение.",
                            staged.version
                        );
                        *STAGED.lock().unwrap() = Some(staged);
                        ui.set_update_progress(100);
                        ui.set_update_message(message.into());
                        ui.set_update_state("ready".into());
                    }
                    Err(message) => set_error(&ui, message),
                }
            });
        });
    });

    let weak = ui.as_weak();
    ui.on_update_install(move || {
        let Some(window) = weak.upgrade() else {
            return;
        };
        if window.get_update_state().as_str() != "ready" {
            return;
        }
        if cfg!(debug_assertions) {
            set_error(
                &window,
                "Установка обновлений недоступна в отладочной сборке.",
            );
            return;
        }
        let Some(staged) = STAGED.lock().unwrap().clone() else {
            set_error(&window, ERR_RESPONSE);
            return;
        };
        let Ok(exe) = std::env::current_exe() else {
            set_error(&window, ERR_FOLDER);
            return;
        };
        let mut command = Command::new(&exe);
        command
            .arg("--apply-update")
            .arg(&staged.exe)
            .arg(&staged.sig)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000);
        }
        match command.spawn() {
            Ok(child) => {
                window.set_update_state("installing".into());
                window.set_update_message("Перезапуск для установки…".into());
                *HELPER_CHILD.lock().unwrap() = Some(child);
                std::process::exit(0);
            }
            Err(_) => {
                window.set_update_message(
                    "Не удалось запустить установку обновления. Попробуйте ещё раз.".into(),
                );
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{Ed25519KeyPair, KeyPair};
    use serde_json::json;

    fn release(tag: &str, notes: &str, extra: impl FnOnce(&mut serde_json::Value)) -> Vec<u8> {
        let version = tag.trim_start_matches('v');
        let mut value = json!({
            "tag_name": tag,
            "draft": false,
            "prerelease": false,
            "body": notes,
            "assets": [
                {"name": format!("Noir-Flow-{version}-win64.exe"), "size": 123_456},
                {"name": format!("Noir-Flow-{version}-win64.exe.sig"), "size": 64}
            ]
        });
        extra(&mut value);
        serde_json::to_vec(&value).unwrap()
    }

    #[test]
    fn release_check_offers_only_newer_signed_windows_assets() {
        let same = release("v0.3.2", "notes", |_| {});
        assert_eq!(parse_release(&same, "0.3.2"), Ok(Checked::UpToDate));
        let older = release("v0.3.1", "notes", |_| {});
        assert_eq!(parse_release(&older, "0.3.2"), Ok(Checked::UpToDate));
        let raw = release("v0.4.0", "Changes\r\n- fixed\u{7}\r\n", |_| {});
        let Ok(Checked::Available(offer)) = parse_release(&raw, "0.3.2") else {
            panic!("newer release not offered");
        };
        assert_eq!(offer.version, "0.4.0");
        assert_eq!(offer.size, 123_456);
        assert_eq!(
            offer.exe_url,
            "https://github.com/suikan16/noir-flow/releases/download/v0.4.0/Noir-Flow-0.4.0-win64.exe"
        );
        assert!(offer.sig_url.ends_with("/Noir-Flow-0.4.0-win64.exe.sig"));
        assert_eq!(offer.notes, "Changes\n- fixed");
        assert!(parse_release(&release("v0.4.0", "", |_| {}), "0.3.2").is_ok());
        assert_eq!(
            parse_release(
                &release("v0.4.0", "", |v| v["prerelease"] = true.into()),
                "0.3.2"
            ),
            Err(ERR_PRERELEASE)
        );
        assert_eq!(
            parse_release(&release("v0.4.0-rc.1", "", |_| {}), "0.3.2"),
            Err(ERR_VERSION)
        );
        assert_eq!(
            parse_release(
                &release("v0.4.1", "", |v| v["assets"][1]["name"] = "other".into()),
                "0.3.2"
            ),
            Err(ERR_ASSET)
        );
        assert_eq!(
            parse_release(
                &release("v0.4.1", "", |v| v["assets"][0]["size"] =
                    (MAX_DOWNLOAD + 1).into()),
                "0.3.2"
            ),
            Err(ERR_ASSET)
        );
        assert_eq!(parse_release(b"not json", "0.3.2"), Err(ERR_RESPONSE));
    }

    #[test]
    fn notes_are_sanitized_and_bounded_on_char_boundaries() {
        assert_eq!(sanitize_notes(" \r\n\t "), "Изменения в релизе не описаны.");
        assert_eq!(sanitize_notes("a\r\nb\rc\u{0}d"), "a\nb\nc d");
        let long = "я".repeat(MAX_NOTES_CHARS + 50);
        let clean = sanitize_notes(&long);
        assert!(clean.ends_with('…'));
        assert!(clean.chars().count() <= MAX_NOTES_CHARS + 2);
        assert!(clean.starts_with("яяя"));
    }

    #[test]
    fn detached_signature_accepts_only_exact_message_and_key() {
        let pair = Ed25519KeyPair::from_seed_unchecked(&[7u8; 32]).unwrap();
        let public = pair.public_key().as_ref().to_vec();
        let public_hex: String = public.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(public.len(), 32);
        let message = b"signed executable bytes";
        let signature = pair.sign(message);
        assert!(verify_signature(message, signature.as_ref(), &public_hex));
        assert!(!verify_signature(
            b"tampered",
            signature.as_ref(),
            &public_hex
        ));
        assert!(!verify_signature(
            message,
            &signature.as_ref()[..63],
            &public_hex
        ));
        assert!(decode_hex(UPDATE_PUBLIC_KEY_HEX).is_some_and(|key| key.len() == 32));
        assert!(!verify_signature(message, signature.as_ref(), "zz"));
    }

    #[test]
    fn download_urls_stay_on_https_github_hosts() {
        let url = |text: &str| reqwest::Url::parse(text).unwrap();
        assert!(valid_download_url(
            &url("https://github.com/suikan16/noir-flow/releases/download/v0.4.0/file.exe"),
            true,
            GITHUB_HOSTS
        ));
        assert!(valid_download_url(
            &url("https://release-assets.githubusercontent.com/x?sig=abc"),
            true,
            GITHUB_HOSTS
        ));
        for bad in [
            "http://github.com/suikan16/noir-flow/releases/download/v0.4.0/file.exe",
            "https://evil.example/file.exe",
            "https://github.com.evil.example/file.exe",
            "https://user:pass@github.com/file.exe",
            "https://github.com:444/file.exe",
            "https://github.com/file.exe#fragment",
        ] {
            assert!(!valid_download_url(&url(bad), true, GITHUB_HOSTS), "{bad}");
        }
    }

    #[test]
    fn limited_reader_requires_exact_size_and_rejects_overflow() {
        let mut seen = 0;
        let bytes = read_limited(std::io::Cursor::new(vec![1u8; 10]), 10, |n| seen = n).unwrap();
        assert_eq!(bytes.len(), 10);
        assert_eq!(seen, 10);
        let mut cursor = std::io::Cursor::new(vec![1u8; 11]);
        assert_eq!(read_limited(&mut cursor, 10, |_| {}), Err(ERR_SIZE));
        let mut cursor = std::io::Cursor::new(vec![1u8; 9]);
        assert_eq!(read_limited(&mut cursor, 10, |_| {}), Err(ERR_SIZE));
        assert!(read_limited(std::io::empty(), MAX_DOWNLOAD + 1, |_| {}).is_err());
    }

    #[test]
    fn staging_verifies_and_restores_old_executable() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target")
            .join(format!("updater-test-{}", std::process::id()));
        let target_dir = root.join("app");
        let updates = root.join("updates");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&target_dir).unwrap();
        std::fs::create_dir_all(&updates).unwrap();
        let target = target_dir.join("Noir Flow.exe");
        std::fs::write(&target, b"old").unwrap();
        let pair = Ed25519KeyPair::from_seed_unchecked(&[9u8; 32]).unwrap();
        let public = pair.public_key().as_ref().to_vec();
        let public_hex: String = public.iter().map(|b| format!("{b:02x}")).collect();
        let new = b"new executable";
        let signature = pair.sign(new);
        assert!(verify_signature(new, signature.as_ref(), &public_hex));

        let (exe, sig) = staged_paths(&updates, "0.4.0");
        write_staged(&exe, new).unwrap();
        write_staged(&sig, signature.as_ref()).unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), new);

        let backup = backup_path(&target);
        std::fs::rename(&target, &backup).unwrap();
        let temp = append_suffix(&target, ".new");
        std::fs::write(&temp, new).unwrap();
        std::fs::rename(&temp, &target).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), new);
        assert!(restore_old(&target, &backup));
        assert_eq!(std::fs::read(&target).unwrap(), b"old");
        let _ = std::fs::remove_dir_all(&root);
    }
}

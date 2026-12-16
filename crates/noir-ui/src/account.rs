use crate::{AppWindow, Arc, Command, Duration, Request};
use slint::ComponentHandle;
use std::sync::atomic::{AtomicBool, Ordering};

fn exchange(req: Request) -> Result<noir_domain::Snapshot, String> {
    let reply = noir_ipc::request(&req)
        .map_err(|_| "Связь прервана. Перезапустите плеер, чтобы проверить вход.".to_string())?;
    if reply.failed != Some(false) {
        return Err(reply.status);
    }
    Ok(reply)
}

fn change(ui: &slint::Weak<AppWindow>, logout: bool, cancel: &AtomicBool) -> Result<(), String> {
    let reply = if logout {
        exchange(Request::Logout)?
    } else {
        let start = exchange(Request::BeginLogin)?;
        let attempt = start.login_attempt.ok_or("Код не получен.")?;
        let (url, code) = start.login_prompt.ok_or("Код недоступен.")?;
        if ui
            .upgrade_in_event_loop(move |ui| {
                ui.set_login_url(url.into());
                ui.set_login_code(code.into());
                ui.invoke_open_login_site();
            })
            .is_err()
        {
            let _ = exchange(Request::CancelLogin { attempt });
            return Ok(());
        }
        loop {
            std::thread::sleep(Duration::from_secs(1));
            if cancel.load(Ordering::Acquire) {
                exchange(Request::CancelLogin { attempt })?;
                return Err("Вход отменён.".into());
            }
            let status = exchange(Request::CheckLogin { attempt })?;
            if status.account_changed {
                break status;
            }
            if status.login_attempt != Some(attempt) {
                return Err("Сеанс входа завершён.".into());
            }
        }
    };
    if !reply.account_changed {
        return Err("Изменение не подтверждено.".into());
    }
    // The old Core exits after acknowledging. Start with a new UI and empty models.
    for _ in 0..50 {
        std::thread::sleep(Duration::from_millis(100));
        if matches!(noir_ipc::request_with_stage(&Request::Snapshot),Err(noir_ipc::RequestError::Connect(e)) if crate::should_start_core(e.kind()))
        {
            Command::new(std::env::current_exe().map_err(|_| "Запустите плеер заново.")?)
                .spawn()
                .map_err(|_| "Запустите плеер заново.")?;
            let _ = ui.upgrade_in_event_loop(|_| {
                let _ = slint::quit_event_loop();
            });
            return Ok(());
        }
    }
    Err("Вход изменён. Закройте все окна плеера и откройте его снова.".into())
}

pub fn attach(ui: &AppWindow) {
    let weak = ui.as_weak();
    ui.on_open_login_site(move || {
        if let Some(ui) = weak.upgrade() {
            // This address was validated by the authentication owner before it reached the UI.
            let url = ui.get_login_url().to_string();
            if url.starts_with("https://") && !url.chars().any(char::is_control) {
                let _ = Command::new("explorer.exe").arg(url).spawn();
            }
        }
    });
    let cancel = Arc::new(AtomicBool::new(false));
    let pending = cancel.clone();
    ui.on_cancel_login(move || pending.store(true, Ordering::Release));
    let weak = ui.as_weak();
    ui.on_account_action(move |logout| {
        let Some(window) = weak.upgrade() else { return };
        if window.get_account_busy() || !window.get_account_enabled() {
            return;
        }
        window.set_account_busy(true);
        window.set_account_error("".into());
        cancel.store(false, Ordering::Release);
        let cancel = cancel.clone();
        let weak = weak.clone();
        std::thread::spawn(move || {
            if let Err(message) = change(&weak, logout, &cancel) {
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    ui.set_account_busy(false);
                    ui.set_login_code("".into());
                    ui.set_login_url("".into());
                    ui.set_account_error(message.into());
                });
            }
        });
    });
}

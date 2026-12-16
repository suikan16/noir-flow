use noir_domain::{Request, Snapshot};
use noir_windows::TokenStore;
use std::time::{Duration, Instant};
use tokio::{sync::oneshot, task::JoinHandle};

pub struct Login {
    id: u64,
    task: JoinHandle<Result<String, noir_yandex::ProbeError>>,
    expires: Instant,
}

impl Drop for Login {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn fail(message: &str) -> Snapshot {
    Snapshot {
        failed: Some(true),
        status: message.into(),
        ..Default::default()
    }
}
fn changed() -> Snapshot {
    Snapshot {
        failed: Some(false),
        account_changed: true,
        ..Default::default()
    }
}

pub async fn handle(slot: &mut Option<Login>, request: Request, demo: bool) -> Snapshot {
    if demo {
        return fail("В деморежиме вход закрыт.");
    }
    if slot.as_ref().is_some_and(|s| Instant::now() >= s.expires) {
        *slot = None;
    }
    match request {
        Request::BeginLogin => {
            if slot.is_some() {
                return fail("Уже ожидается подтверждение входа.");
            }
            let (send, recv) = oneshot::channel();
            let id = fastrand::u64(1..);
            let task = tokio::spawn(noir_yandex::verified_login(move |url, code, lifetime| {
                let _ = send.send((url.to_owned(), code.to_owned(), lifetime));
            }));
            let mut login = Login {
                id,
                task,
                expires: Instant::now() + Duration::from_secs(620),
            };
            match recv.await {
                Ok((url, code, lifetime)) => {
                    login.expires = Instant::now() + Duration::from_secs(lifetime + 20);
                    *slot = Some(login);
                    Snapshot {
                        login_attempt: Some(id),
                        login_prompt: Some((url, code)),
                        failed: Some(false),
                        ..Default::default()
                    }
                }
                Err(_) => match (&mut login.task).await {
                    Ok(Err(e)) => fail(&e.to_string()),
                    _ => fail("Не удалось получить код входа."),
                },
            }
        }
        Request::CancelLogin { attempt } if slot.as_ref().is_some_and(|s| s.id == attempt) => {
            *slot = None;
            Snapshot {
                failed: Some(false),
                ..Default::default()
            }
        }
        Request::CheckLogin { attempt } if slot.as_ref().is_some_and(|s| s.id == attempt) => {
            if !slot.as_ref().unwrap().task.is_finished() {
                return Snapshot {
                    failed: Some(false),
                    login_attempt: Some(attempt),
                    ..Default::default()
                };
            }
            let mut login = slot.take().unwrap();
            match (&mut login.task).await {
                Ok(Ok(token)) => match TokenStore::yandex().and_then(|store| store.save(&token)) {
                    Ok(()) => changed(),
                    Err(_) => fail("Windows не сохранила новый вход."),
                },
                Ok(Err(error)) => fail(&error.to_string()),
                Err(_) => fail("Вход прерван."),
            }
        }
        Request::Logout => {
            *slot = None;
            match TokenStore::yandex().and_then(|store| store.delete()) {
                Ok(()) => changed(),
                Err(_) => fail("Не удалось завершить вход в Windows."),
            }
        }
        _ => fail("Запрос входа истёк или был отменён."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn demo_stale_and_cancel_do_not_access_credentials() {
        let mut slot = None;
        for req in [Request::BeginLogin, Request::Logout] {
            assert_eq!(handle(&mut slot, req, true).await.failed, Some(true));
        }
        slot = Some(Login {
            id: 7,
            task: tokio::spawn(std::future::pending()),
            expires: Instant::now() + Duration::from_secs(1),
        });
        assert_eq!(
            handle(&mut slot, Request::CheckLogin { attempt: 8 }, false)
                .await
                .failed,
            Some(true)
        );
        assert!(slot.is_some());
        assert_eq!(
            handle(&mut slot, Request::CancelLogin { attempt: 7 }, false)
                .await
                .failed,
            Some(false)
        );
        assert!(slot.is_none());
    }
}

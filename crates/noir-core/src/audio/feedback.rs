use noir_domain::{PlaybackState, PlaybackStatus, Track};
use noir_yandex::WaveEvent;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};

#[derive(Default)]
pub(super) struct Reporter {
    sender: Option<mpsc::SyncSender<WaveEvent>>,
    failed: Arc<AtomicBool>,
    radio: bool,
    ended: Option<u64>,
    current: Option<(i64, Option<String>)>,
    session: Option<String>,
}
impl Reporter {
    pub fn new_session(&mut self, session: Option<&str>) {
        self.sender = None;
        self.failed = Arc::new(AtomicBool::new(false));
        self.current = None;
        self.ended = None;
        self.session = session.map(str::to_owned);
        self.new_station();
    }
    pub fn new_station(&mut self) {
        self.radio = true;
        if self.sender.is_some() {
            return;
        }
        let (sender, receiver) = mpsc::sync_channel::<WaveEvent>(8);
        self.sender = Some(sender);
        let stopped = self.failed.clone();
        let session = self.session.clone();
        let _ = std::thread::Builder::new()
            .name("noir-wave-events".into())
            .spawn(move || {
                for event in receiver {
                    if stopped.load(Ordering::Acquire)
                        || super::saved_token()
                            .and_then(|token| {
                                event
                                    .send_for_session(&token, session.as_deref())
                                    .map_err(|e| e.0)
                            })
                            .is_err()
                    {
                        stopped.store(true, Ordering::Release);
                        break;
                    }
                }
            });
    }
    pub fn failed(&self) -> bool {
        self.failed.load(Ordering::Acquire)
    }
    fn send(&self, event: WaveEvent) {
        if !self.failed()
            && self
                .sender
                .as_ref()
                .is_none_or(|tx| tx.try_send(event).is_err())
        {
            self.failed.store(true, Ordering::Release);
        }
    }
    pub fn observe(
        &mut self,
        state: &PlaybackState,
        metadata: &[(Track, Option<String>)],
        played: u64,
    ) {
        if state.status != PlaybackStatus::Ended {
            self.ended = None;
        }
        if self.ended == Some(state.generation) {
            return;
        }
        if played > 0
            && self.current.is_none()
            && let Some((track, batch)) = state
                .queue_index
                .and_then(|i| state.queue.get(i))
                .and_then(|id| metadata.iter().find(|(track, _)| track.id == *id))
            && let Ok(id) = track.id.value.parse::<i64>()
        {
            if self.radio {
                self.send(WaveEvent::Radio);
                self.radio = false;
            }
            self.current = Some((id, batch.clone()));
            self.send(WaveEvent::Start {
                id,
                batch: batch.clone(),
            });
        }
        if state.status == PlaybackStatus::Ended {
            self.end(played, true);
            self.ended = Some(state.generation);
        }
    }
    pub fn end(&mut self, played: u64, finished: bool) {
        if let Some((id, batch)) = self.current.take() {
            self.send(WaveEvent::End {
                id,
                batch,
                played,
                finished,
            });
        }
    }
}
#[test]
fn actual_output_starts_once_and_a_skip_closes_the_pair() {
    let (sender, receiver) = mpsc::sync_channel(4);
    let mut r = Reporter {
        sender: Some(sender),
        ..Default::default()
    };
    r.new_station();
    let state = PlaybackState {
        queue: vec![noir_domain::MediaId {
            provider: "yandex".into(),
            value: "8".into(),
        }],
        queue_index: Some(0),
        ..Default::default()
    };
    let rows = [(
        Track {
            id: noir_domain::MediaId {
                provider: "yandex".into(),
                value: "8".into(),
            },
            ..Default::default()
        },
        None,
    )];
    r.observe(&state, &rows, 0);
    assert!(receiver.try_recv().is_err());
    r.observe(&state, &rows, 3);
    r.observe(&state, &rows, 300);
    r.end(920, false);
    r.end(920, false);
    assert!(matches!(receiver.try_recv(), Ok(WaveEvent::Radio)));
    assert!(matches!(
        receiver.try_recv(),
        Ok(WaveEvent::Start { id: 8, .. })
    ));
    assert!(matches!(
        receiver.try_recv(),
        Ok(WaveEvent::End {
            played: 920,
            finished: false,
            ..
        })
    ));
    let ended = PlaybackState {
        status: PlaybackStatus::Ended,
        ..state
    };
    for _ in 0..3 {
        r.observe(&ended, &rows, 2000);
    }
    assert!(matches!(
        receiver.try_recv(),
        Ok(WaveEvent::Start { id: 8, .. })
    ));
    assert!(matches!(
        receiver.try_recv(),
        Ok(WaveEvent::End {
            played: 2000,
            finished: true,
            ..
        })
    ));
    assert!(receiver.try_recv().is_err());
}

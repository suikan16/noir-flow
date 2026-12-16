use noir_domain::Request;
use std::{
    collections::VecDeque,
    sync::{Condvar, Mutex},
    time::{Duration, Instant},
};

#[derive(Clone, Copy)]
pub(crate) enum Kind {
    Seek,
    Volume,
}
pub(crate) struct Work {
    pub(crate) request: Request,
    pub(crate) ack: Option<(Kind, u64)>,
}
#[derive(Default)]
struct Slot {
    pending: Option<(Request, u64, bool)>,
    serial: u64,
    in_flight: Option<u64>,
    last_sent: Option<Instant>,
}
impl Slot {
    fn set(&mut self, request: Request, final_value: bool) {
        self.serial += 1;
        self.pending = Some((request, self.serial, final_value));
    }
    fn busy(&self) -> bool {
        self.pending.is_some() || self.in_flight.is_some()
    }
    fn delay(&self, now: Instant, interval: Duration) -> Option<Duration> {
        let (_, _, final_value) = self.pending.as_ref()?;
        Some(if *final_value {
            Duration::ZERO
        } else {
            self.last_sent.map_or(Duration::ZERO, |last| {
                interval.saturating_sub(now.saturating_duration_since(last))
            })
        })
    }
    fn take(&mut self, now: Instant, interval: Duration, kind: Kind) -> Option<Work> {
        if self.in_flight.is_some() || self.delay(now, interval)? > Duration::ZERO {
            return None;
        }
        let (request, serial, _) = self.pending.take()?;
        self.in_flight = Some(serial);
        self.last_sent = Some(now);
        Some(Work {
            request,
            ack: Some((kind, serial)),
        })
    }
    fn ack(&mut self, serial: u64) {
        if self.in_flight == Some(serial) {
            self.in_flight = None;
        }
    }
}
#[derive(Default)]
struct Pending {
    requests: VecDeque<Request>,
    subscribed: bool,
    refresh: bool,
    seek: Slot,
    volume: Slot,
}
#[derive(Default)]
pub(crate) struct Mailbox {
    state: Mutex<Pending>,
    ready: Condvar,
}
impl Mailbox {
    pub(crate) fn request(&self, request: Request) -> bool {
        let mut state = self.state.lock().unwrap();
        if state.requests.len() == 4 {
            return false;
        }
        if matches!(
            request,
            Request::Next
                | Request::Previous
                | Request::PlayTrack { .. }
                | Request::PlayTunedWave { .. }
                | Request::PlayWaveWithFeedback
                | Request::PlayWave
                | Request::PlayQueue { .. }
        ) {
            state.seek = Slot::default();
        }
        state.requests.push_back(request);
        self.ready.notify_one();
        true
    }
    pub(crate) fn live(&self, request: Request, kind: Kind, final_value: bool) {
        let mut state = self.state.lock().unwrap();
        match kind {
            Kind::Seek => state.seek.set(request, final_value),
            Kind::Volume => state.volume.set(request, final_value),
        }
        self.ready.notify_one();
    }
    pub(crate) fn busy(&self) -> (bool, bool) {
        let state = self.state.lock().unwrap();
        (state.seek.busy(), state.volume.busy())
    }
    pub(crate) fn ack(&self, kind: Kind, serial: u64) {
        let mut state = self.state.lock().unwrap();
        match kind {
            Kind::Seek => state.seek.ack(serial),
            Kind::Volume => state.volume.ack(serial),
        }
    }
    pub(crate) fn cancel_seek(&self) {
        self.state.lock().unwrap().seek = Slot::default();
    }
    pub(crate) fn cancel_live(&self) {
        let mut state = self.state.lock().unwrap();
        state.seek = Slot::default();
        state.volume = Slot::default();
    }
    pub(crate) fn playback_event(&self, connected: bool) {
        let mut state = self.state.lock().unwrap();
        state.subscribed = connected;
        state.refresh = true;
        self.ready.notify_one();
    }
    pub(crate) fn take(&self, poll_at: Instant) -> Work {
        let mut state = self.state.lock().unwrap();
        loop {
            let now = Instant::now();
            if let Some(request) = state.requests.pop_front() {
                return Work { request, ack: None };
            }
            // Final seek is committed before another optional volume preview.
            if let Some(work) = state.seek.take(now, Duration::from_millis(150), Kind::Seek) {
                return work;
            }
            if let Some(work) = state
                .volume
                .take(now, Duration::from_millis(80), Kind::Volume)
            {
                return work;
            }
            if state.refresh || (!state.subscribed && now >= poll_at) {
                state.refresh = false;
                return Work {
                    request: Request::PlaybackSnapshot,
                    ack: None,
                };
            }
            let delay = [
                (!state.subscribed).then(|| poll_at.saturating_duration_since(now)),
                state.seek.delay(now, Duration::from_millis(150)),
                state.volume.delay(now, Duration::from_millis(80)),
            ]
            .into_iter()
            .flatten()
            .min();
            state = if let Some(delay) = delay {
                self.ready.wait_timeout(state, delay).unwrap().0
            } else {
                self.ready.wait(state).unwrap()
            };
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn playback_events_coalesce_behind_commands_and_resume_polling_on_disconnect() {
        let mailbox = Mailbox::default();
        let later = Instant::now() + Duration::from_secs(30);
        mailbox.playback_event(true);
        mailbox.playback_event(true);
        assert!(mailbox.request(Request::Pause));
        assert!(matches!(mailbox.take(later).request, Request::Pause));
        assert!(matches!(
            mailbox.take(later).request,
            Request::PlaybackSnapshot
        ));
        assert!(!mailbox.state.lock().unwrap().refresh);
        mailbox.playback_event(false);
        assert!(matches!(
            mailbox.take(later).request,
            Request::PlaybackSnapshot
        ));
        assert!(matches!(
            mailbox.take(Instant::now()).request,
            Request::PlaybackSnapshot
        ));
    }
    #[test]
    fn eq_and_poll_share_order_so_older_poll_precedes_eq_ack() {
        let mailbox = Mailbox::default();
        let poll_at = Instant::now();
        assert!(matches!(
            mailbox.take(poll_at).request,
            Request::PlaybackSnapshot
        ));
        let settings = noir_domain::EqualizerSettings {
            enabled: true,
            gains_db: [3; 10],
            preamp_db: -2,
        };
        assert!(mailbox.request(Request::SetEqualizer {
            settings: settings.clone()
        }));
        assert!(
            matches!(mailbox.take(poll_at).request, Request::SetEqualizer { settings: applied } if applied == settings)
        );
        assert!(matches!(
            mailbox.take(poll_at).request,
            Request::PlaybackSnapshot
        ));
    }
    #[test]
    fn changing_track_discards_pending_seek_and_discrete_queue_is_bounded() {
        let mailbox = Mailbox::default();
        mailbox.live(Request::Seek { position_ms: 90000 }, Kind::Seek, true);
        assert!(mailbox.request(Request::Next));
        assert!(!mailbox.busy().0);
        assert!(matches!(
            mailbox.take(Instant::now()).request,
            Request::Next
        ));
        assert!(matches!(
            mailbox.take(Instant::now()).request,
            Request::PlaybackSnapshot
        ));
        for _ in 0..4 {
            assert!(mailbox.request(Request::Pause));
        }
        assert!(!mailbox.request(Request::Resume));
    }
    #[test]
    fn previews_coalesce_and_final_value_bypasses_interval_without_losing_newer_ack() {
        let now = Instant::now();
        let interval = Duration::from_millis(150);
        let mut slot = Slot::default();
        slot.set(Request::Seek { position_ms: 1000 }, false);
        assert!(slot.take(now, interval, Kind::Seek).is_some());
        slot.set(Request::Seek { position_ms: 2000 }, false);
        slot.set(Request::Seek { position_ms: 3000 }, false);
        assert!(
            slot.take(now + Duration::from_millis(50), interval, Kind::Seek)
                .is_none()
        );
        slot.ack(1);
        assert!(slot.busy());
        slot.set(Request::Seek { position_ms: 4000 }, true);
        let work = slot
            .take(now + Duration::from_millis(51), interval, Kind::Seek)
            .unwrap();
        assert!(matches!(work.request, Request::Seek { position_ms: 4000 }));
        slot.ack(1);
        assert!(slot.busy());
        slot.ack(4);
        assert!(!slot.busy());
    }
}

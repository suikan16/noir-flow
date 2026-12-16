//! Offline smoke probe. Refuse any Core outside the empty demo profile.
use noir_domain::{PlaybackStatus, Request};
use std::sync::mpsc;
use std::time::Duration;

fn check_session() {
    let snapshot = noir_ipc::request(&Request::PlaybackSnapshot).expect("demo offline");
    let state = snapshot.playback.expect("no demo playback snapshot");
    assert_eq!(snapshot.failed, Some(false));
    assert!(state.playback_events_supported && !state.wave_supported);
    assert!(state.queue.is_empty() && state.status == PlaybackStatus::Stopped);
    assert!(state.wave_meter_supported);
    let mut frames = 0;
    noir_ipc::watch_wave_meter(|levels| {
        assert_eq!(levels, [0; 4]);
        frames += 1;
        frames < 4
    })
    .expect("demo wave meter failed");
    assert_eq!(frames, 4);
    let (tx, rx) = mpsc::sync_channel(2);
    let reader = std::thread::spawn(move || {
        let mut count = 0;
        noir_ipc::watch_playback(|refresh, level| {
            assert_eq!(level, 0);
            if refresh {
                count += 1;
                tx.send(count).unwrap();
            }
            count < 2
        })
        .expect("demo event connection failed");
    });
    let timeout = Duration::from_secs(4);
    assert_eq!(rx.recv_timeout(timeout).expect("no Ready"), 1);
    // Re-apply the same demo volume. No device opens and no music plays.
    let response = noir_ipc::request(&Request::SetVolume {
        percent: state.volume_percent,
    })
    .expect("demo command failed");
    assert_eq!(response.failed, Some(false));
    assert_eq!(rx.recv_timeout(timeout).expect("no change notification"), 2);
    reader.join().unwrap();
}

fn main() {
    noir_ipc::use_demo_pipe();
    check_session();
    check_session();
    println!("OK demo snapshot, silent meter, subscription, command notification and reconnect");
}

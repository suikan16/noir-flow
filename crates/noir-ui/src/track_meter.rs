use crate::AppWindow;
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::sync::{
    Arc, Condvar, Mutex,
    atomic::{AtomicBool, AtomicU64, Ordering},
};

#[derive(Default)]
struct Shared {
    state: Mutex<(bool, u64)>,
    changed: Condvar,
    latest: AtomicU64,
    queued: AtomicBool,
}
fn bars(values: [u8; 8]) -> [i32; 5] {
    let [_, bass, mid, high, beat, ..] = values;
    [high, mid, bass.max(beat), mid, high].map(|v| i32::from(v.min(100)))
}
fn present(ui: &AppWindow, values: [i32; 5]) {
    let model = ui.get_track_levels();
    if model.row_count() != 5 {
        ui.set_track_levels(ModelRc::new(VecModel::from(values.to_vec())));
        return;
    }
    for (index, value) in values.into_iter().enumerate() {
        if model.row_data(index) != Some(value) {
            model.set_row_data(index, value);
        }
    }
}
pub fn attach(ui: &AppWindow) {
    ui.set_track_levels(ModelRc::new(VecModel::from(vec![0; 5])));
    let shared = Arc::new(Shared::default());
    let signal = shared.clone();
    ui.on_track_meter_toggle(move |active| {
        let mut state = signal.state.lock().unwrap();
        *state = (active, state.1.wrapping_add(1));
        signal.changed.notify_one();
    });
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        loop {
            let generation = {
                let mut state = shared.state.lock().unwrap();
                while !state.0 {
                    state = shared.changed.wait(state).unwrap();
                }
                state.1
            };
            let _ = noir_ipc::watch_wave_spectrum(|values| {
                if *shared.state.lock().unwrap() != (true, generation) {
                    return false;
                }
                shared
                    .latest
                    .store(u64::from_le_bytes(values), Ordering::Relaxed);
                // At most one UI update can be queued while the UI thread is busy.
                if !shared.queued.swap(true, Ordering::AcqRel) {
                    let frame = shared.clone();
                    if weak
                        .upgrade_in_event_loop(move |ui| {
                            frame.queued.store(false, Ordering::Release);
                            if *frame.state.lock().unwrap() == (true, generation) {
                                present(
                                    &ui,
                                    bars(frame.latest.load(Ordering::Relaxed).to_le_bytes()),
                                );
                            }
                        })
                        .is_err()
                    {
                        return false;
                    }
                }
                true
            });
            let _ = weak.upgrade_in_event_loop(|ui| present(&ui, [0; 5]));
            let mut state = shared.state.lock().unwrap();
            // A failed optional stream is restarted only after visibility/playback changes.
            while state.0 && state.1 == generation {
                state = shared.changed.wait(state).unwrap();
            }
        }
    });
}
#[test]
fn bars_follow_bass_and_frequency_bands_without_synthetic_motion() {
    assert_eq!(bars([0; 8]), [0; 5]);
    assert_eq!(bars([90, 80, 40, 15, 20, 0, 0, 0]), [15, 40, 80, 40, 15]);
    assert_eq!(bars([90, 20, 40, 15, 90, 0, 0, 0]), [15, 40, 90, 40, 15]);
    assert_eq!(bars([255; 8]), [100; 5]);
}

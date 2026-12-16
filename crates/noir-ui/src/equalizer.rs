use crate::AppWindow;
use noir_domain::{EqualizerPreset, EqualizerSettings, Request};
use slint::{ComponentHandle, Model, VecModel};
use std::{cell::RefCell, rc::Rc};

thread_local! { static PRESETS: RefCell<Vec<EqualizerPreset>> = RefCell::new(builtins()); }
fn builtins() -> Vec<EqualizerPreset> {
    [
        ("Нейтральный", [0; 10]),
        ("Бас", [6, 5, 3, 1, 0, 0, 0, 0, 0, 0]),
        ("Вокал", [-2, -1, 0, 1, 3, 4, 3, 1, 0, -1]),
        ("Рок", [4, 3, 1, -1, -2, 0, 2, 3, 4, 3]),
    ]
    .into_iter()
    .map(|(name, gains_db)| EqualizerPreset {
        name: name.into(),
        settings: EqualizerSettings {
            enabled: true,
            gains_db,
            preamp_db: 0,
        },
    })
    .collect()
}
fn shown(ui: &AppWindow) -> EqualizerSettings {
    EqualizerSettings {
        enabled: ui.get_eq_enabled(),
        preamp_db: ui.get_eq_preamp() as i8,
        gains_db: std::array::from_fn(|i| ui.get_eq_gains().row_data(i).unwrap_or(0) as i8),
    }
}
pub(super) fn sync(ui: &AppWindow, settings: &EqualizerSettings) {
    if ui.get_eq_busy() {
        return;
    }
    ui.set_eq_enabled(settings.enabled);
    ui.set_eq_preamp(i32::from(settings.preamp_db));
    let values: Vec<_> = settings.gains_db.iter().map(|g| i32::from(*g)).collect();
    if ui.get_eq_gains().iter().collect::<Vec<_>>() != values {
        ui.set_eq_gains(Rc::new(VecModel::from(values)).into());
    }
}
fn request(ui: &AppWindow, request: Request) {
    if ui.get_eq_busy() {
        return;
    }
    if let Err(e) = request.validate() {
        ui.set_eq_message(e.to_string().into());
        return;
    }
    if let Request::SetEqualizer { settings } = request {
        ui.invoke_apply_equalizer(
            settings.enabled,
            Rc::new(VecModel::from(
                settings
                    .gains_db
                    .iter()
                    .map(|g| i32::from(*g))
                    .collect::<Vec<_>>(),
            ))
            .into(),
            i32::from(settings.preamp_db),
        );
        return;
    }
    ui.set_eq_busy(true);
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let result = noir_ipc::request(&request);
        let _ = weak.upgrade_in_event_loop(move |ui| {
            ui.set_eq_busy(false);
            match result {
                Ok(s) if s.failed == Some(false) => {
                    if let Some(p) = s.playback {
                        sync(&ui, &p.equalizer);
                    } else {
                        let mut presets = builtins();
                        presets.extend(s.equalizer_presets);
                        ui.set_eq_presets(
                            Rc::new(VecModel::from(
                                presets
                                    .iter()
                                    .map(|p| p.name.clone().into())
                                    .collect::<Vec<_>>(),
                            ))
                            .into(),
                        );
                        PRESETS.with(|p| *p.borrow_mut() = presets);
                    }
                    ui.set_eq_message("".into());
                }
                result => ui.set_eq_message(
                    result
                        .ok()
                        .map(|s| s.status)
                        .unwrap_or_else(|| {
                            "Подтверждение EQ не получено; повтор не отправлен.".into()
                        })
                        .into(),
                ),
            }
        });
    });
}
pub(super) fn attach(ui: &AppWindow) {
    sync(ui, &EqualizerSettings::default());
    let weak = ui.as_weak();
    ui.on_eq_band(move |index, value| {
        if let Some(ui) = weak.upgrade() {
            let mut settings = shown(&ui);
            if !(0..=10).contains(&index) || !(-12..=12).contains(&value) {
                return;
            }
            if index == 10 {
                settings.preamp_db = value as i8;
            } else {
                settings.gains_db[index as usize] = value as i8;
            }
            request(&ui, Request::SetEqualizer { settings });
        }
    });
    let weak = ui.as_weak();
    ui.on_eq_toggle(move || {
        if let Some(ui) = weak.upgrade() {
            let mut settings = shown(&ui);
            settings.enabled = !settings.enabled;
            request(&ui, Request::SetEqualizer { settings });
        }
    });
    let weak = ui.as_weak();
    ui.on_eq_preset(move |index| {
        if let Some(ui) = weak.upgrade() {
            let preset = PRESETS.with(|p| p.borrow().get(index as usize).cloned());
            if let Some(preset) = preset {
                request(
                    &ui,
                    Request::SetEqualizer {
                        settings: preset.settings,
                    },
                );
            }
        }
    });
    let weak = ui.as_weak();
    ui.on_eq_save(move |name| {
        if let Some(ui) = weak.upgrade() {
            request(
                &ui,
                Request::SaveEqualizerPreset {
                    name: name.into(),
                    settings: shown(&ui),
                },
            );
        }
    });
    let weak = ui.as_weak();
    ui.on_eq_load_presets(move || {
        if let Some(ui) = weak.upgrade() {
            request(&ui, Request::EqualizerPresets);
        }
    });
}

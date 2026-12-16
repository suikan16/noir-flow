use crate::{AppWindow, FilterChip, library::mutate};
use noir_domain::{Request, WaveOptions};
use slint::{ComponentHandle, VecModel};
use std::{rc::Rc, sync::Mutex};

const LABELS: [&[&str]; 3] = [
    &["Любое", "Весело", "Энергично", "Спокойно", "Грустно"],
    &["Микс", "Любимые", "Популярное", "Открытия"],
    &["Любой", "На русском", "Иностранные"],
];

#[derive(Clone, Copy)]
struct Editor {
    options: WaveOptions,
    draft: [u8; 3],
}

static EDITOR: Mutex<Option<Editor>> = Mutex::new(None);

fn valid_options(options: &WaveOptions) -> bool {
    options
        .choices
        .iter()
        .enumerate()
        .all(|(i, c)| (*c as usize) < LABELS[i].len() && options.allowed[i] & (1 << c) != 0)
}

fn choices(group: usize, mask: u8, selected: u8) -> Vec<FilterChip> {
    LABELS[group]
        .iter()
        .enumerate()
        .filter(|(index, _)| mask & (1 << index) != 0)
        .map(|(index, text)| FilterChip {
            text: (*text).into(),
            code: index as i32,
            active: index == usize::from(selected),
        })
        .collect()
}

fn show(ui: &AppWindow, options: WaveOptions, draft: [u8; 3]) {
    let groups = ["Настроение", "Подборка", "Язык"]
        .into_iter()
        .enumerate()
        .map(|(i, title)| crate::FilterGroup {
            title: title.into(),
            items: Rc::new(VecModel::from(choices(i, options.allowed[i], draft[i]))).into(),
        })
        .collect::<Vec<_>>();
    ui.set_filters(Rc::new(VecModel::from(groups)).into());
    ui.set_filter_dirty(draft != options.choices);
}

/// Called after Core confirms `SetWaveOptions`: the current draft becomes the new baseline.
pub(crate) fn saved(ui: &AppWindow) {
    let mut state = EDITOR.lock().unwrap();
    let Some(editor) = state.as_mut() else {
        return;
    };
    editor.options.choices = editor.draft;
    let options = editor.options;
    let draft = editor.draft;
    drop(state);
    show(ui, options, draft);
    ui.set_filter_dirty(false);
}

pub(super) fn attach(ui: &AppWindow) {
    let weak = ui.as_weak();
    ui.on_configure_wave(move || {
        let Some(ui) = weak.upgrade() else { return };
        if ui.get_filter_loading() {
            return;
        }
        if let Some(editor) = *EDITOR.lock().unwrap() {
            show(&ui, editor.options, editor.draft);
            return;
        }
        ui.set_filter_loading(true);
        ui.set_wave_notice("".into());
        let weak = ui.as_weak();
        std::thread::spawn(move || {
            let result = noir_ipc::request(&Request::WaveOptions);
            let _ = weak.upgrade_in_event_loop(move |ui| {
                ui.set_filter_loading(false);
                let Some(options) = result
                    .ok()
                    .and_then(|s| s.wave_options)
                    .filter(valid_options)
                else {
                    ui.set_wave_notice("Сервис не подтвердил доступные настройки волны.".into());
                    return;
                };
                *EDITOR.lock().unwrap() = Some(Editor {
                    options,
                    draft: options.choices,
                });
                show(&ui, options, options.choices);
            });
        });
    });
    let weak = ui.as_weak();
    ui.on_edit_filter(move |group, value| {
        let Some(ui) = weak.upgrade() else { return };
        if ui.get_mutation_busy() {
            return;
        }
        let Some(editor) = *EDITOR.lock().unwrap() else {
            return;
        };
        match group {
            0..=2 => {
                let i = group as usize;
                if (value as usize) < LABELS[i].len()
                    && editor.options.allowed[i] & (1 << value) != 0
                {
                    if let Some(current) = EDITOR.lock().unwrap().as_mut() {
                        current.draft[i] = value as u8;
                    }
                    let Some(current) = *EDITOR.lock().unwrap() else {
                        return;
                    };
                    show(&ui, current.options, current.draft);
                }
            }
            3 if editor.draft != editor.options.choices => {
                mutate(
                    &ui,
                    Request::SetWaveOptions {
                        choices: editor.draft,
                    },
                );
            }
            4 if ui.get_wave_session_supported() => {
                let [m, d, l] = editor.draft.map(i32::from);
                ui.invoke_start_tuned_wave(m, d, l);
            }
            5 => {
                if let Some(current) = EDITOR.lock().unwrap().as_mut() {
                    current.draft = current.options.choices;
                }
                let Some(current) = *EDITOR.lock().unwrap() else {
                    return;
                };
                show(&ui, current.options, current.draft);
            }
            _ => {}
        }
    });
    let weak = ui.as_weak();
    let mut revision = 0u64;
    ui.on_load_rating(move || {
        let Some(ui) = weak.upgrade() else { return };
        revision += 1;
        ui.set_rating_revision(revision.to_string().into());
        ui.set_rating_known(false);
        let key = ui.get_rating_key();
        if key.is_empty() {
            return;
        }
        let id = noir_domain::MediaId {
            provider: ui.get_current_provider().into(),
            value: ui.get_current_id().into(),
        };
        let weak = ui.as_weak();
        let rev = revision;
        std::thread::spawn(move || {
            let rating = noir_ipc::request(&Request::TrackRating { id })
                .ok()
                .and_then(|s| s.track_rating);
            let _ = weak.upgrade_in_event_loop(move |ui| {
                if ui.get_rating_revision() != rev.to_string() || ui.get_rating_key() != key {
                    return;
                }
                if let Some((like, dislike)) = rating {
                    ui.set_now_liked(like);
                    ui.set_now_disliked(dislike);
                    ui.set_rating_known(true);
                } else {
                    ui.set_wave_notice("Оценки трека недоступны.".into());
                }
            });
        });
    });
    let weak = ui.as_weak();
    ui.on_dislike(move || {
        if let Some(ui) = weak.upgrade()
            && ui.get_rating_known()
        {
            let id = noir_domain::MediaId {
                provider: ui.get_current_provider().into(),
                value: ui.get_current_id().into(),
            };
            mutate(
                &ui,
                Request::SetDisliked {
                    id,
                    disliked: !ui.get_now_disliked(),
                },
            );
        }
    });
}
#[test]
fn filters_hide_unsupported_choices_without_renumbering() {
    let items = choices(0, 0b01001, 3);
    assert_eq!(items.len(), 2);
    assert_eq!(items[1].code, 3);
    assert!(items[1].active);
    assert_eq!(items[1].text, "Спокойно");
    assert_eq!(choices(1, 3, 1)[1].text, "Любимые");
    assert_eq!(choices(2, 3, 1)[1].text, "На русском");
}

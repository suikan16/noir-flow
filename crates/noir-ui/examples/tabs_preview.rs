//! Offline visual fixture. Never connects to Core, credentials, or music services.
use slint::{ComponentHandle, Image, Model, ModelRc, Timer, TimerMode, VecModel};
use std::time::Duration;
slint::include_modules!();

fn cover(id: &str) -> Image {
    let index = (id.parse::<usize>().unwrap_or(3) + 2) % 5;
    Image::load_from_path(std::path::Path::new(&format!(
        "{}/../../.research/wave-preview/cover{index}.png",
        env!("CARGO_MANIFEST_DIR")
    )))
    .unwrap_or_default()
}
fn layout(ui: &AppWindow) {
    let columns = ui.get_catalog_columns().max(1);
    ui.set_catalog_grid_slots(ModelRc::new(VecModel::from(
        (0..columns).collect::<Vec<_>>(),
    )));
    ui.set_catalog_grid_starts(ModelRc::new(VecModel::from(
        (0..ui.get_catalog_items().row_count())
            .step_by(columns as usize)
            .map(|i| i as i32)
            .collect::<Vec<_>>(),
    )));
}
fn show(ui: &AppWindow, view: i32) {
    ui.set_view(view);
    ui.set_playlist_editable(view == 4);
    ui.set_playlist_move_available(view == 4);
    ui.set_wave_active(view == 9);
    ui.set_entity_artwork(Default::default());
    ui.set_catalog_items(Default::default());
    ui.set_heading(
        match view {
            0 => "Любимые треки",
            2 => "Мои плейлисты",
            4 => "В машине",
            3 => "Настройки",
            7 => "Альбомы",
            8 => "Исполнители",
            9 => "Моя волна",
            10 => "Ваша музыка",
            11 => "История",
            _ => "Поиск музыки",
        }
        .into(),
    );
    let titles = [
        "Blinding Lights",
        "Nightcall",
        "Space Song",
        "After Hours",
        "A Real Hero",
        "Midnight City",
        "The Perfect Girl",
    ];
    let rows = titles
        .iter()
        .enumerate()
        .map(|(i, title)| TrackData {
            provider: "yandex".into(),
            id: (i + 3).to_string().into(),
            title: (*title).into(),
            artists: if i == 0 {
                "The Weeknd"
            } else {
                "Исполнитель"
            }
            .into(),
            album: if i == 0 { "After Hours" } else { *title }.into(),
            duration: "3:20".into(),
            liked: true,
            added: "17.12.2026, 22:33".into(),
            ..Default::default()
        })
        .collect::<Vec<_>>();
    ui.set_tracks(ModelRc::new(VecModel::from(rows.clone())));
    ui.set_home_recommendations(ModelRc::new(VecModel::from(rows.clone())));
    ui.set_track_total(rows.len() as i32);
    if matches!(view, 2 | 7 | 8) {
        let names = if view == 2 {
            vec![
                "Избранное",
                "В машине",
                "Учёба",
                "Игры",
                "Ночь",
                "Кодинг",
                "Спорт",
                "Атмосфера",
            ]
        } else if view == 7 {
            vec![
                "After Hours",
                "OutRun",
                "Depression Cherry",
                "Hurry Up",
                "Долгое название альбома для проверки обрезки",
                "Ночной альбом",
                "Избранные песни",
                "Live",
            ]
        } else {
            vec![
                "The Weeknd",
                "Kavinsky",
                "Beach House",
                "M83",
                "Длинное имя исполнителя для проверки",
                "Исполнитель 6",
                "Исполнитель 7",
                "Исполнитель 8",
            ]
        };
        let kind = if view == 2 {
            4
        } else if view == 7 {
            2
        } else {
            3
        };
        let items = names
            .iter()
            .enumerate()
            .map(|(i, title)| CatalogData {
                kind,
                provider: "yandex".into(),
                id: (i + 3).to_string().into(),
                title: (*title).into(),
                subtitle: if view == 2 {
                    format!("{} треков", 40 + i * 7)
                } else {
                    "Исполнитель · 2026".into()
                }
                .into(),
                label: if kind == 2 {
                    "Альбом"
                } else if kind == 3 {
                    "Исполнитель"
                } else {
                    "Плейлист"
                }
                .into(),
                pinned: i < 2,
                available: true,
                ..Default::default()
            })
            .collect::<Vec<_>>();
        ui.set_catalog_items(ModelRc::new(VecModel::from(items)));
    }
    ui.set_carousel_items(ModelRc::new(VecModel::from(
        [-2, 2, -1, 1, 0]
            .into_iter()
            .map(|offset| CarouselItem {
                offset,
                track: rows[(offset + 2) as usize].clone(),
            })
            .collect::<Vec<_>>(),
    )));
    layout(ui);
}
fn snapshot(path: &str, buffer: slint::SharedPixelBuffer<slint::Rgba8Pixel>) {
    let mut bytes = Vec::new();
    for pixel in buffer.as_slice() {
        bytes.extend_from_slice(&[pixel.r, pixel.g, pixel.b, pixel.a]);
    }
    let mut encoder = png::Encoder::new(
        std::fs::File::create(path).unwrap(),
        buffer.width(),
        buffer.height(),
    );
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .write_header()
        .unwrap()
        .write_image_data(&bytes)
        .unwrap();
}
fn main() -> Result<(), slint::PlatformError> {
    let mode = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "playlists".into());
    let ui = AppWindow::new()?;
    ui.set_app_version(env!("CARGO_PKG_VERSION").into());
    ui.set_signed_in(true);
    ui.set_loading(false);
    ui.set_connected(true);
    ui.set_audio_available(true);
    ui.set_audio_ready(true);
    ui.set_audio_playing(true);
    ui.set_track_levels(ModelRc::new(VecModel::from(vec![16, 38, 86, 38, 16])));
    ui.set_audio_animate(true);
    ui.set_account_enabled(true);
    ui.set_listening_supported(true);
    ui.set_listening_enabled(true);
    ui.set_catalog_artwork_supported(true);
    ui.set_local_pins_supported(true);
    ui.set_audio_title("Blinding Lights".into());
    ui.set_audio_artist("The Weeknd".into());
    ui.set_current_provider("yandex".into());
    ui.set_current_id("3".into());
    ui.set_audio_duration(200.);
    ui.set_audio_position(103.);
    ui.set_elapsed_time("1:43".into());
    ui.set_duration_time("3:20".into());
    ui.set_audio_volume(65);

    ui.set_queue_controls(true);
    ui.set_queue_previous(true);
    ui.set_queue_next(true);
    ui.set_can_shuffle(true);
    ui.set_rating_known(true);
    ui.set_now_liked(true);
    ui.set_output_names(ModelRc::new(VecModel::from(vec![
        "Системное устройство".into(),
        "Наушники".into(),
    ])));
    ui.set_eq_presets(ModelRc::new(VecModel::from(vec![
        "Плоский".into(),
        "Вокал".into(),
    ])));
    ui.set_eq_gains(ModelRc::new(VecModel::from(vec![0; 10])));
    ui.set_sleep_supported(true);
    ui.on_catalog_artwork_needed(|_, _, id| cover(id.as_str()));
    ui.on_artwork_needed(|_, id| cover(id.as_str()));
    let weak = ui.as_weak();
    ui.on_navigate(move |view| {
        if let Some(ui) = weak.upgrade() {
            show(&ui, view);
        }
    });
    let weak = ui.as_weak();
    ui.on_catalog_layout_changed(move || {
        if let Some(ui) = weak.upgrade() {
            layout(&ui);
        }
    });
    let view = if mode.starts_with("playlist-tracks") {
        4
    } else if mode.starts_with("settings") {
        3
    } else if mode.starts_with("albums") {
        7
    } else if mode.starts_with("artists") {
        8
    } else if mode.starts_with("liked") {
        0
    } else if mode.starts_with("home") {
        10
    } else if mode.starts_with("history") {
        11
    } else if mode.starts_with("search") {
        1
    } else {
        2
    };
    show(&ui, view);
    ui.set_settings_section(if mode.contains("audio") {
        2
    } else if mode.contains("appearance") {
        3
    } else if mode.contains("account") {
        4
    } else if mode.contains("playback") {
        1
    } else {
        0
    });
    if mode.contains("small") {
        ui.window().set_size(slint::LogicalSize::new(900., 560.));
    } else if mode.contains("medium") {
        ui.window().set_size(slint::LogicalSize::new(1280., 800.));
    }
    ui.show()?;
    let timer = Timer::default();
    if let Some(path) = std::env::args().nth(2) {
        let weak = ui.as_weak();
        timer.start(
            TimerMode::SingleShot,
            Duration::from_millis(900),
            move || {
                if let Some(ui) = weak.upgrade()
                    && let Ok(buffer) = ui.window().take_snapshot()
                {
                    assert_eq!(
                        ui.get_catalog_grid_slots().row_count(),
                        ui.get_catalog_columns() as usize
                    );
                    snapshot(&path, buffer);
                }
                let _ = slint::quit_event_loop();
            },
        );
    } else {
        timer.start(TimerMode::SingleShot, Duration::from_secs(180), || {
            let _ = slint::quit_event_loop();
        });
    }
    ui.run()
}

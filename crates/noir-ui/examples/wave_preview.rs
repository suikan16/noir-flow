use slint::winit_030::WinitWindowAccessor;
use slint::{ComponentHandle, Image, ModelRc, Timer, TimerMode, VecModel};
use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

slint::include_modules!();
#[path = "../src/player_mode.rs"]
mod player_mode;

fn track(index: i32, title: &str) -> TrackData {
    TrackData {
        provider: "yandex".into(),
        id: index.to_string().into(),
        title: title.into(),
        artists: "The Weeknd".into(),
        duration: "3:20".into(),
        ..Default::default()
    }
}

fn write_snapshot(path: &str, buffer: slint::SharedPixelBuffer<slint::Rgba8Pixel>) {
    let mut bytes = Vec::with_capacity(buffer.as_slice().len() * 4);
    for pixel in buffer.as_slice() {
        bytes.extend_from_slice(&[pixel.r, pixel.g, pixel.b, pixel.a]);
    }
    let file = std::fs::File::create(path).expect("snapshot output");
    let mut encoder = png::Encoder::new(file, buffer.width(), buffer.height());
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().expect("png header");
    writer.write_image_data(&bytes).expect("png data");
}

fn main() -> Result<(), slint::PlatformError> {
    let mode = std::env::args().nth(1).unwrap_or_else(|| "active".into());
    let ui = AppWindow::new()?;
    player_mode::attach(&ui);
    let active = mode != "idle" && mode != "auto";
    let current = if mode == "first" { 3i32 } else { 5i32 };
    let titles = [
        (3, "After Hours"),
        (4, "Starboy"),
        (5, "Blinding Lights"),
        (6, "Nightcall"),
        (7, "Space Song"),
        (8, "Save Your Tears"),
        (9, "Die For You"),
        (10, "Take My Breath"),
    ];
    let mut cards: Vec<WaveCard> = (0..8)
        .map(|_| WaveCard {
            position: -1000,
            track: Default::default(),
        })
        .collect();
    for (position, title) in titles {
        cards[(position % 8) as usize] = WaveCard {
            position,
            track: track(position, title),
        };
    }
    ui.set_wave_cards(ModelRc::from(Rc::new(VecModel::from(cards))));
    ui.set_wave_position(current as f32);
    ui.set_wave_active(active);
    ui.set_wave_settings_open(mode == "settings" || mode == "small-settings");
    ui.set_wave_volume_open(mode == "volume");
    ui.set_wave_supported(true);
    ui.set_wave_options_supported(true);
    ui.set_wave_session_supported(true);
    ui.set_signed_in(true);
    ui.set_connected(true);
    ui.set_audio_available(true);
    ui.set_audio_ready(true);
    ui.set_audio_playing(active);
    ui.set_audio_animate(true);
    ui.set_audio_title(if active {
        "Blinding Lights".into()
    } else {
        "В твоём ритме".into()
    });
    ui.set_audio_artist(if active {
        "The Weeknd".into()
    } else {
        "".into()
    });
    ui.set_audio_status(if active {
        "Воспроизведение".into()
    } else {
        "Выберите трек".into()
    });
    ui.set_audio_duration(200.0);
    ui.set_audio_position(103.0);
    ui.set_elapsed_time("1:43".into());
    ui.set_duration_time("3:20".into());
    ui.set_queue_previous(current > 3);
    ui.set_queue_next(true);
    ui.set_queue_controls(true);
    ui.set_rating_known(active);
    ui.set_now_liked(active);
    let filter_groups: Vec<FilterGroup> = vec![
        (
            "Настроение",
            vec![
                ("Любое", 0, true),
                ("Весело", 1, false),
                ("Энергично", 2, false),
                ("Спокойно", 3, false),
                ("Грустно", 4, false),
            ],
        ),
        (
            "Подборка",
            vec![
                ("Микс", 0, true),
                ("Любимые", 1, false),
                ("Популярное", 2, false),
                ("Открытия", 3, false),
            ],
        ),
        (
            "Язык",
            vec![
                ("Любой", 0, true),
                ("На русском", 1, false),
                ("Иностранные", 2, false),
            ],
        ),
    ]
    .into_iter()
    .map(|(title, choices)| FilterGroup {
        title: title.into(),
        items: ModelRc::from(Rc::new(VecModel::from(
            choices
                .into_iter()
                .map(|(text, code, active)| FilterChip {
                    text: text.into(),
                    code,
                    active,
                })
                .collect::<Vec<_>>(),
        ))),
    })
    .collect();
    ui.set_filters(ModelRc::from(Rc::new(VecModel::from(filter_groups))));
    ui.set_filter_dirty(mode == "dirty");
    ui.on_catalog_artwork_needed(|_, _, id| {
        let index = match id.parse::<i32>().unwrap_or(0) {
            3 | 8 => 0,
            4 | 9 => 1,
            5 => 2,
            6 => 3,
            7 | 10 => 4,
            _ => 2,
        };
        let path = format!(r"D:\noir flow\.research\wave-preview\cover{index}.png");
        Image::load_from_path(std::path::Path::new(&path)).unwrap_or_default()
    });
    if mode == "auto" {
        ui.on_start_wave(|| println!("AUTO_STARTED"));
    }
    ui.set_view(9);
    if mode == "error" {
        ui.invoke_show_error("Сервис не подтвердил запрос. Повторные изменения заблокированы до проверки результата. Проверьте подключение и фактическое состояние библиотеки.".into());
    }
    if matches!(
        mode.as_str(),
        "rich" | "lyrics" | "lyric-mid" | "playlist" | "favorites"
    ) {
        ui.set_player_mode(3);
        ui.set_lyrics_open(matches!(mode.as_str(), "lyrics" | "lyric-mid"));
        if matches!(mode.as_str(), "playlist" | "favorites") {
            ui.set_wave_active(false);
        }
        ui.set_lyrics_synced(true);
        ui.set_lyric_index(3);
        ui.set_lyric_lines(ModelRc::new(VecModel::from(
            (0..10)
                .map(|i| LyricData {
                    text: format!("Строка {} — проверка синхронного текста", i + 1).into(),
                    position: i,
                })
                .collect::<Vec<_>>(),
        )));
    }
    ui.set_heading("Моя волна".into());
    let ticks = Rc::new(Cell::new(0u64));
    let tick_first = Rc::new(Cell::new(None::<Instant>));
    let tick_last = Rc::new(Cell::new(None::<Instant>));
    let tick_max_gap = Rc::new(Cell::new(0.0f32));
    if mode == "measure" {
        let position = Rc::new(Cell::new(103.0f32));
        let weak = ui.as_weak();
        let (ticks, tick_first, tick_last, tick_max_gap) = (
            ticks.clone(),
            tick_first.clone(),
            tick_last.clone(),
            tick_max_gap.clone(),
        );
        ui.on_progress_tick(move || {
            if let Some(ui) = weak.upgrade() {
                let value = (position.get() + 0.017).min(200.0);
                position.set(value);
                ui.set_audio_position(value);
                let seconds = value as u32;
                ui.set_elapsed_time(format!("{}:{:02}", seconds / 60, seconds % 60).into());
                let now = Instant::now();
                if let Some(previous) = tick_last.get() {
                    let gap = now.duration_since(previous).as_secs_f32() * 1000.0;
                    tick_max_gap.set(tick_max_gap.get().max(gap));
                } else {
                    tick_first.set(Some(now));
                }
                tick_last.set(Some(now));
                ticks.set(ticks.get() + 1);
            }
        });
    }
    if mode == "small" || mode == "small-settings" {
        ui.window().set_size(slint::LogicalSize::new(900.0, 560.0));
    } else if mode == "medium" {
        ui.window().set_size(slint::LogicalSize::new(1280.0, 800.0));
    }
    if matches!(
        mode.as_str(),
        "rich" | "lyrics" | "lyric-mid" | "playlist" | "favorites"
    ) {
        ui.window().set_size(slint::LogicalSize::new(1240.0, 740.0));
    }
    ui.show()?;
    let timer = Timer::default();
    let transition = Timer::default();
    let report = Timer::default();
    if mode == "chrome" {
        let weak = ui.as_weak();
        let mut initial_size = None;
        let mut step = 0;
        timer.start(TimerMode::Repeated, Duration::from_millis(500), move || {
            let Some(ui) = weak.upgrade() else { return };
            match step {
                0 => {
                    initial_size = Some(ui.window().size());
                    ui.invoke_change_player(3);
                }
                1 => {
                    assert_eq!(ui.get_player_mode(), 3);
                    let size = ui.window().size();
                    let scale = ui.window().scale_factor();
                    assert!((size.width as f32 / scale - 1240.).abs() <= 1.);
                    assert!((size.height as f32 / scale - 740.).abs() <= 1.);
                    ui.window()
                        .with_winit_window(|window| assert!(!window.is_resizable()));
                    ui.invoke_change_player(2);
                }
                2 => {
                    assert_eq!(ui.get_player_mode(), 3);
                    ui.invoke_change_player(0);
                }
                3 => {
                    assert_eq!(ui.get_player_mode(), 0);
                    assert_eq!(ui.window().size(), initial_size.unwrap());
                    println!("PLAYER_MODE_RESTORE_OK");
                    ui.window()
                        .with_winit_window(|window| assert!(window.is_resizable()));
                    ui.invoke_minimize_window();
                }
                5 => ui.invoke_minimize_window(),
                4 | 6 => {
                    assert!(ui.window().is_minimized());
                    ui.window().set_minimized(false);
                }
                _ => {
                    assert!(!ui.window().is_minimized());
                    println!("MINIMIZE_TWICE_OK");
                    let _ = slint::quit_event_loop();
                }
            }
            step += 1;
        });
    } else if let Some(path) = std::env::args().nth(2) {
        if mode == "mid" {
            let weak = ui.as_weak();
            timer.start(
                TimerMode::SingleShot,
                Duration::from_millis(700),
                move || {
                    if let Some(ui) = weak.upgrade() {
                        ui.set_wave_position((current + 1) as f32);
                    }
                },
            );
            let weak = ui.as_weak();
            transition.start(
                TimerMode::SingleShot,
                Duration::from_millis(870),
                move || {
                    if let Some(ui) = weak.upgrade()
                        && let Ok(buffer) = ui.window().take_snapshot()
                    {
                        write_snapshot(&path, buffer);
                    }
                    let _ = slint::quit_event_loop();
                },
            );
        } else {
            let weak = ui.as_weak();
            timer.start(
                TimerMode::SingleShot,
                Duration::from_millis(700),
                move || {
                    if let Some(ui) = weak.upgrade()
                        && let Ok(buffer) = ui.window().take_snapshot()
                    {
                        write_snapshot(&path, buffer);
                    }
                    let _ = slint::quit_event_loop();
                },
            );
        }
    } else if mode == "measure" {
        let (ticks, tick_first, tick_last, tick_max_gap) = (
            ticks.clone(),
            tick_first.clone(),
            tick_last.clone(),
            tick_max_gap.clone(),
        );
        report.start(TimerMode::SingleShot, Duration::from_secs(18), move || {
            let count = ticks.get();
            let hz = match (tick_first.get(), tick_last.get(), count) {
                (Some(first), Some(last), 2..) => {
                    (count - 1) as f32 / last.duration_since(first).as_secs_f32()
                }
                _ => 0.0,
            };
            println!(
                "MEASURE ticks={count} tick_hz={hz:.1} max_tick_gap_ms={:.1}",
                tick_max_gap.get()
            );
            let _ = slint::quit_event_loop();
        });
    } else if mode == "auto" {
        timer.start(TimerMode::SingleShot, Duration::from_millis(500), || {
            let _ = slint::quit_event_loop();
        });
    } else {
        timer.start(TimerMode::SingleShot, Duration::from_secs(30), || {
            let _ = slint::quit_event_loop();
        });
    }
    ui.run()?;
    Ok(())
}

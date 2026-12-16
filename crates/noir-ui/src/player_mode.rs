use crate::AppWindow;
use slint::{ComponentHandle, winit_030::WinitWindowAccessor};
use std::{cell::RefCell, rc::Rc, time::Duration};
pub fn attach(ui: &AppWindow) {
    let weak = ui.as_weak();
    ui.on_minimize_window(move || {
        if let Some(ui) = weak.upgrade() {
            ui.window().set_minimized(true);
        }
    });
    let weak = ui.as_weak();
    ui.on_maximize_window(move || {
        if let Some(ui) = weak.upgrade()
            && ui.get_player_mode() == 0
        {
            ui.window().set_maximized(!ui.window().is_maximized());
        }
    });
    let previous = Rc::new(RefCell::new(None));
    let weak = ui.as_weak();
    ui.on_change_player(move |requested| {
        let Some(ui) = weak.upgrade() else { return };
        let mode = if requested == 0 { 0 } else { 3 };
        if ui.get_player_transitioning() || ui.get_player_mode() == mode {
            return;
        }
        ui.set_player_transitioning(true);
        ui.set_player_opacity(0.);
        let previous = previous.clone();
        let delay = if ui.get_reduced_motion() { 0 } else { 140 };
        slint::Timer::single_shot(Duration::from_millis(delay), move || {
            let window = ui.window();
            window.set_fullscreen(false);
            window.with_winit_window(|native| native.set_resizable(mode == 0));
            if mode == 0 {
                ui.set_player_mode(0);
                if let Some((size, position, maximized)) = previous.borrow_mut().take() {
                    window.set_size(size);
                    window.set_position(position);
                    window.set_maximized(maximized);
                }
            } else {
                *previous.borrow_mut() =
                    Some((window.size(), window.position(), window.is_maximized()));
                window.set_maximized(false);
                ui.set_player_mode(3);
                window.set_size(slint::LogicalSize::new(1240., 740.));
            }
            slint::Timer::single_shot(Duration::from_millis(40), move || {
                ui.set_player_opacity(1.);
                ui.set_player_transitioning(false);
            });
        });
    });
}

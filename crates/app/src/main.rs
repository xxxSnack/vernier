//! Vernier（微尔）— Rust + GPUI 0.3 + GPUI Component native A-share research terminal.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod app;
mod chart;
mod dsh_team;
mod dsh_ui;
mod icons;
mod markdown;
mod pages;
mod state;
mod theme;
mod widgets;

use gpui::{prelude::*, px, size, App, Bounds, KeyBinding, TitlebarOptions, WindowBounds, WindowOptions};
use state::VernierApp;
use std::borrow::Cow;

fn main() {
    gpui_platform::application()
        .with_assets(gpui_kit_assets::AllAssets)
        .run(|cx: &mut App| {
            gpui_component::init(cx);
            let fonts: Vec<Cow<'static, [u8]>> = vec![
                Cow::Borrowed(&include_bytes!("../assets/Manrope.ttf")[..]),
                Cow::Borrowed(&include_bytes!("../assets/JetBrainsMono.ttf")[..]),
            ];
            if let Err(e) = cx.text_system().add_fonts(fonts) {
                eprintln!("failed to load bundled open-source fonts: {e}");
            }
            cx.bind_keys([
                KeyBinding::new("backspace", state::vernier_input::InputBackspace, Some("TextInput")),
                KeyBinding::new("delete", state::vernier_input::InputDelete, Some("TextInput")),
                KeyBinding::new("left", state::vernier_input::InputLeft, Some("TextInput")),
                KeyBinding::new("right", state::vernier_input::InputRight, Some("TextInput")),
                KeyBinding::new("home", state::vernier_input::InputHome, Some("TextInput")),
                KeyBinding::new("end", state::vernier_input::InputEnd, Some("TextInput")),
                KeyBinding::new("enter", state::vernier_input::InputSubmit, Some("TextInput")),
                KeyBinding::new("ctrl-a", state::vernier_input::InputSelectAll, Some("TextInput")),
                KeyBinding::new("ctrl-v", state::vernier_input::InputPaste, Some("TextInput")),
                KeyBinding::new("ctrl-c", state::vernier_input::InputCopy, Some("TextInput")),
                KeyBinding::new("ctrl-x", state::vernier_input::InputCut, Some("TextInput")),
                KeyBinding::new("ctrl-k", state::vernier_app::FocusSearch, None),
            ]);
            // macOS 习惯用 ⌘：与 ctrl 双绑，Windows/Linux 不受影响。
            #[cfg(target_os = "macos")]
            cx.bind_keys([
                KeyBinding::new("cmd-a", state::vernier_input::InputSelectAll, Some("TextInput")),
                KeyBinding::new("cmd-v", state::vernier_input::InputPaste, Some("TextInput")),
                KeyBinding::new("cmd-c", state::vernier_input::InputCopy, Some("TextInput")),
                KeyBinding::new("cmd-x", state::vernier_input::InputCut, Some("TextInput")),
                KeyBinding::new("cmd-k", state::vernier_app::FocusSearch, None),
            ]);
            let (w, h) = (1180.0f32, 760.0f32);
            let bounds = Bounds::centered(None, size(px(w), px(h)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Maximized(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("Vernier·微尔 — 量出零头看清市场".into()),
                    ..Default::default()
                }),
                window_min_size: Some(size(px(1000.0), px(620.0))),
                ..Default::default()
            };
            cx.open_window(options, |window, cx| {
                let app = cx.new(VernierApp::new);
                app.update(cx, |app, cx| {
                    app.observe_appearance(window, cx);
                    app.bootstrap(cx);
                });
                cx.new(|cx| gpui_component::Root::new(app, window, cx))
            })
            .detach_and_log_err(cx);
            cx.activate(true);
        });
}

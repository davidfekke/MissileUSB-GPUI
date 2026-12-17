#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod content_view;
mod usb;
use content_view::ContentView;
use gpui::{
    App, Bounds, KeyBinding, Menu, MenuItem, QuitMode, TitlebarOptions, WindowBounds,
    WindowOptions, actions, prelude::*, px, size,
};

actions!(
    missileusb,
    [Quit, ToggleAppearance, SystemAppearance, Next, Previous]
);

fn main() {
    gpui_platform::application()
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(|cx: &mut App| {
            cx.on_action(|_: &Quit, cx| cx.quit());
            cx.bind_keys(shortcuts());
            cx.set_menus([Menu::new("Missile USB").items([
                MenuItem::action("Toggle Light and Dark", ToggleAppearance),
                MenuItem::action("Use System Appearance", SystemAppearance),
                MenuItem::separator(),
                MenuItem::action("Quit Missile USB", Quit),
            ])]);

            // ContentView's 320-point minimum is inside 32 points of padding on each side.
            let bounds = Bounds::centered(None, size(px(384.), px(640.)), cx);
            let options = WindowOptions {
                titlebar: Some(TitlebarOptions {
                    title: Some("Missile USB".into()),
                    ..Default::default()
                }),
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(384.), px(506.))),
                ..Default::default()
            };
            cx.open_window(options, |window, cx| {
                cx.new(|cx| ContentView::new(window, cx))
            })
            .detach_and_log_err(cx);
            cx.activate(true);
        });
}

// KeyBinding::new requires explicit modifiers in GPUI 0.3.
fn shortcuts() -> [KeyBinding; 6] {
    let mac = cfg!(target_os = "macos");
    [
        KeyBinding::new(if mac { "cmd-q" } else { "ctrl-q" }, Quit, None),
        KeyBinding::new(if mac { "cmd-w" } else { "ctrl-w" }, Quit, None),
        KeyBinding::new(if mac { "cmd-t" } else { "ctrl-t" }, ToggleAppearance, None),
        KeyBinding::new(
            if mac { "cmd-shift-t" } else { "ctrl-shift-t" },
            SystemAppearance,
            None,
        ),
        KeyBinding::new("tab", Next, None),
        KeyBinding::new("shift-tab", Previous, None),
    ]
}

#[cfg(test)]
mod tests {
    #[test]
    fn shortcuts_parse_at_startup() {
        assert_eq!(super::shortcuts().len(), 6);
    }
}

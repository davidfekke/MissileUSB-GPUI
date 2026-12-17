//! GPUI input and appearance. Only the worker owns the HID handle.
use crate::usb::{Command, Direction, Event, Monitor, Request};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use gpui::{
    BoxShadow, Context, CursorStyle, FocusHandle, FontWeight, KeyDownEvent, KeyUpEvent,
    MouseButton, Rgba, Role, Transformation, Window, WindowAppearance, div, prelude::*, px,
    radians, rgb, svg,
};

use crate::{Next, Previous, SystemAppearance, ToggleAppearance};

const TILE_WIDTH: f32 = 82.;
const TILE_HEIGHT: f32 = 68.;
const BUTTON_HEIGHT: f32 = 48.;
const GAP: f32 = 10.;
const ANIMATION: Duration = Duration::from_millis(120);
const LABELS: [&str; 6] = ["Up", "Left", "Stop", "Right", "Down", "Fire"];
const COMMANDS: [Command; 6] = [
    Command::Move(Direction::Up),
    Command::Move(Direction::Left),
    Command::Stop,
    Command::Move(Direction::Right),
    Command::Move(Direction::Down),
    Command::Fire,
];
const CENTER: usize = 2;
const DEFAULT: usize = 5;

struct Palette {
    background: Rgba,
    primary: Rgba,
    secondary: Rgba,
    red: Rgba,
}

impl Palette {
    fn new(dark: bool) -> Self {
        if dark {
            Self {
                background: rgb(0x1e1e1e),
                primary: rgb(0xdddddd),
                secondary: rgb(0x999999),
                red: rgb(0xff4545),
            }
        } else {
            Self {
                background: rgb(0xffffff),
                primary: rgb(0x252525),
                secondary: rgb(0x808080),
                red: rgb(0xff383c),
            }
        }
    }
}

// An outer cell keeps the grid fixed as the visible face contracts on press.
#[derive(Default, Clone, Copy)]
struct Press {
    start: f32,
    down: bool,
    changed: Option<Instant>,
}

impl Press {
    fn amount(self, now: Instant) -> f32 {
        let end = if self.down { 1. } else { 0. };
        let Some(started) = self.changed else {
            return end;
        };
        let t = (now.saturating_duration_since(started).as_secs_f32() / ANIMATION.as_secs_f32())
            .min(1.);
        self.start + (end - self.start) * (1. - (1. - t).powi(3))
    }

    fn set(&mut self, down: bool, now: Instant, reduced_motion: bool) {
        if self.down != down {
            self.start = self.amount(now);
            self.down = down;
            self.changed = (!reduced_motion).then_some(now);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Input {
    Mouse,
    Return,
    Space,
}

impl Input {
    fn key(name: &str) -> Option<Self> {
        match name {
            "enter" => Some(Self::Return),
            "space" => Some(Self::Space),
            _ => None,
        }
    }
}

// Keep the last error separate from the title, which changes as USB events arrive.
#[derive(Default)]
struct Feedback {
    preview: bool,
    last_error: Option<&'static str>,
}

impl Feedback {
    fn record_error(&mut self, message: &str) {
        let lower = message.to_ascii_lowercase();
        self.last_error = Some(
            if lower.contains("timeout") || lower.contains("timed out") {
                "I/O timeout"
            } else if lower.contains("write failed") {
                "Write failed"
            } else if lower.contains("read failed") {
                "Read failed"
            } else {
                "Connection failed"
            },
        );
    }

    fn interactive(&self, connected: bool) -> bool {
        self.preview || connected
    }

    fn subtitle(&self, connected: bool) -> String {
        match (self.preview, connected, self.last_error) {
            (true, _, _) => "Preview · USB off".into(),
            (_, false, None) => "USB unavailable".into(),
            (_, false, Some(error)) => format!("USB unavailable · {error}"),
            (_, true, Some(error)) => format!("Last USB error · {error}"),
            (_, true, None) => "Launcher Control".into(),
        }
    }
}

pub struct ContentView {
    feedback: Feedback,
    monitor: Option<Monitor>,
    commands: Option<mpsc::Sender<Request>>,
    held: Option<(Input, usize)>,
    root: FocusHandle,
    tabs: [FocusHandle; 6],
    press: [Press; 6],
    dark_override: Option<bool>,
}

impl ContentView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let root = cx.focus_handle();
        window.focus(&root, cx);
        cx.observe_window_activation(window, |view, window, cx| {
            if !window.is_window_active() {
                view.cancel(cx);
            }
        })
        .detach();
        cx.observe_window_appearance(window, |_, _, cx| cx.notify())
            .detach();

        let preview = std::env::args().any(|arg| arg == "--preview");
        let mut feedback = Feedback {
            preview,
            ..Default::default()
        };
        let monitor = if preview {
            window.set_window_title("Missile USB — Preview");
            None
        } else {
            match Monitor::start() {
                Ok((monitor, events)) => {
                    window.set_window_title("Missile USB — Searching");
                    cx.spawn_in(window, async move |this, cx| {
                        while let Ok(event) = events.recv().await {
                            if this
                                .update_in(cx, |view, window, cx| {
                                    view.usb_event(event, window, cx);
                                })
                                .is_err()
                            {
                                break;
                            }
                        }
                    })
                    .detach();
                    Some(monitor)
                }
                Err(e) => {
                    feedback.record_error(&e.to_string());
                    window.set_window_title(&format!("Missile USB — {e}"));
                    None
                }
            }
        };
        cx.on_app_quit(|view, _| {
            view.monitor.take();
            std::future::ready(())
        })
        .detach();
        Self {
            feedback,
            monitor,
            commands: None,
            held: None,
            root,
            tabs: std::array::from_fn(|i| {
                cx.focus_handle().tab_index(i as isize + 1).tab_stop(true)
            }),
            press: [Press::default(); 6],
            dark_override: match std::env::args()
                .find(|arg| arg == "--dark" || arg == "--light")
                .as_deref()
            {
                Some("--dark") => Some(true),
                Some("--light") => Some(false),
                _ => None,
            },
        }
    }

    fn usb_event(&mut self, event: Event, window: &mut Window, cx: &mut Context<Self>) {
        let status = match event {
            Event::Status(label) => {
                window.set_window_title(&format!("Missile USB — {label}"));
                return;
            }
            Event::Connected(tx) => {
                self.commands = Some(tx);
                "Connected".to_owned()
            }
            Event::Disconnected => {
                self.commands = None;
                "Disconnected".to_owned()
            }
            Event::Error(message) => {
                self.commands = None;
                self.feedback.record_error(&message);
                eprintln!("{message}");
                message
            }
        };
        // A release that belongs to the previous device must have no effect.
        self.held = None;
        self.highlight(None, cx);
        window.set_window_title(&format!("Missile USB — {status}"));
    }

    fn send(&self, command: Request) {
        if let Some(tx) = &self.commands {
            // If the session has ended its receiver is gone. Never replay the command.
            let _ = tx.send(command);
        }
    }

    fn key_target(&self, input: Input, window: &Window) -> Option<usize> {
        self.tabs
            .iter()
            .position(|tab| tab.is_focused(window))
            .or_else(|| (input == Input::Return).then_some(DEFAULT))
    }

    fn begin(&mut self, input: Input, index: usize, cx: &mut Context<Self>) {
        if !self.feedback.interactive(self.commands.is_some()) {
            return;
        }
        if self.held.is_some() && index != CENTER {
            return;
        }
        self.held = Some((input, index));
        self.highlight(Some(index), cx);
        match COMMANDS[index] {
            Command::Fire => {} // A click is committed only on release inside the button.
            command => self.send(Request::Press(command)),
        }
    }

    fn release(&mut self, input: Input, over: Option<usize>, cx: &mut Context<Self>) {
        let Some((owner, index)) = self.held else {
            return;
        };
        if owner != input {
            return;
        }
        self.held = None;
        self.highlight(None, cx);
        match COMMANDS[index] {
            Command::Move(direction) => self.send(Request::Release(direction)),
            Command::Fire if over == Some(index) => self.send(Request::Press(Command::Fire)),
            _ => {}
        }
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        self.held = None;
        self.highlight(None, cx);
        self.send(Request::Cancel);
    }

    fn dark(&self, window: &Window) -> bool {
        self.dark_override.unwrap_or(matches!(
            window.appearance(),
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        ))
    }

    fn highlight(&mut self, index: Option<usize>, cx: &mut Context<Self>) {
        let now = Instant::now();
        for (i, press) in self.press.iter_mut().enumerate() {
            press.set(index == Some(i), now, cx.reduce_motion());
        }
        cx.notify();
    }

    fn header(&self, colors: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let connected = self.commands.is_some();
        let subtitle = self.feedback.subtitle(connected);
        div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(8.))
            .child(
                div().h(px(58.)).flex().items_center().child(
                    svg()
                        .data(include_bytes!("../icons/scope.svg"))
                        .size(px(52.))
                        .text_color(colors.secondary),
                ),
            )
            .child(
                div()
                    .id("title")
                    .role(Role::Heading)
                    .aria_level(1)
                    .aria_label("Missile USB")
                    .text_size(px(22.))
                    .line_height(px(26.))
                    .font_weight(FontWeight::BOLD)
                    .child("Missile USB"),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .text_size(px(11.))
                    .line_height(px(14.))
                    .text_color(colors.secondary)
                    .child(
                        div()
                            .id("usb-status")
                            .role(Role::Status)
                            .aria_label(subtitle.clone())
                            .child(subtitle),
                    )
                    .when(connected && self.feedback.last_error.is_some(), |row| {
                        row.child(
                            div()
                                .id("dismiss-error")
                                .role(Role::Button)
                                .aria_label("Dismiss previous USB error")
                                .cursor_pointer()
                                .text_color(colors.primary)
                                .underline()
                                .on_click(cx.listener(|view, _, _, cx| {
                                    view.feedback.last_error = None;
                                    cx.notify();
                                }))
                                .child("Dismiss"),
                        )
                    }),
            )
    }

    fn tile(
        &self,
        i: usize,
        colors: &Palette,
        amount: f32,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let interactive = self.feedback.interactive(self.commands.is_some());
        let wide = i == DEFAULT;
        let label = LABELS[i];
        let (width, height) = if wide {
            (246., BUTTON_HEIGHT)
        } else {
            (TILE_WIDTH, TILE_HEIGHT)
        };
        let (fg, bg, tint, weight) = match i {
            DEFAULT => (rgb(0xffffff), colors.red, 1., FontWeight::BOLD),
            CENTER => (colors.red, colors.red, 0.14, FontWeight::SEMIBOLD),
            _ => (colors.primary, colors.secondary, 0.1, FontWeight::SEMIBOLD),
        };
        let scale = 1. - 0.03 * amount;
        let icon = match i {
            CENTER => svg().data(include_bytes!("../icons/stop.svg")),
            DEFAULT => svg().data(include_bytes!("../icons/flame.svg")),
            _ => {
                let turns = [0., -1., 0., 1., 2.][i];
                svg()
                    .data(include_bytes!("../icons/arrow.svg"))
                    .with_transformation(Transformation::rotate(radians(
                        turns * std::f32::consts::FRAC_PI_2,
                    )))
            }
        };

        let face = div()
            .w(px(width * scale))
            .h(px(height * scale))
            .flex()
            .items_center()
            .justify_center()
            .when(!wide, |d| d.flex_col())
            .gap(px(if wide { 8. } else { 6. }))
            .rounded(px(8.))
            .border_1()
            .border_color(bg.alpha(0.18 + 0.17 * amount))
            .bg(bg.alpha((tint * (1. + 0.5 * amount)).min(1.)))
            .text_color(fg)
            .font_weight(weight)
            .text_size(px(if wide { 15. } else { 10. }))
            .line_height(px(if wide { 20. } else { 13. }))
            .child(icon.size(px(if wide { 18. } else { 16. })).text_color(fg))
            .child(label);

        div()
            .id(label)
            .role(Role::Button)
            .aria_label(label)
            .when(interactive, |button| {
                button.track_focus(&self.tabs[i]).cursor_pointer()
            })
            .when(!interactive, |button| {
                button
                    .aria_description("USB unavailable")
                    .opacity(0.5)
                    .cursor(CursorStyle::OperationNotAllowed)
            })
            .flex()
            .items_center()
            .justify_center()
            .w(px(width))
            .h(px(height))
            .flex_none()
            .rounded(px(8.))
            .focus_visible(|style| {
                style.bg(colors.background).shadow(vec![
                    BoxShadow::new(px(0.), px(0.), rgb(0x3686fa).into()).spread_radius(px(2.5)),
                ])
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, _, _, cx| {
                    view.begin(Input::Mouse, i, cx);
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |view, _, _, cx| {
                    view.release(Input::Mouse, Some(i), cx);
                }),
            )
            .child(face)
    }
}

impl Render for ContentView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::new(self.dark(window));
        let now = Instant::now();
        if self.press.iter().any(|p| {
            p.changed
                .is_some_and(|at| now.duration_since(at) < ANIMATION)
        }) {
            window.request_animation_frame();
        }
        let [up, left, stop, right, down, bottom] =
            std::array::from_fn(|i| self.tile(i, &palette, self.press[i].amount(now), cx));
        let pad = div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(GAP))
            .child(up)
            .child(
                div()
                    .flex()
                    .gap(px(GAP))
                    .child(left)
                    .child(stop)
                    .child(right),
            )
            .child(down);
        div()
            .id("content")
            .track_focus(&self.root)
            .on_action(|_: &Next, window, cx| window.focus_next(cx))
            .on_action(|_: &Previous, window, cx| window.focus_prev(cx))
            .on_action(cx.listener(|view, _: &ToggleAppearance, window, cx| {
                view.dark_override = Some(!view.dark(window));
                cx.notify();
            }))
            .on_action(cx.listener(|view, _: &SystemAppearance, _, cx| {
                view.dark_override = None;
                cx.notify();
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|view, _, _, cx| view.release(Input::Mouse, None, cx)),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|view, _, _, cx| view.release(Input::Mouse, None, cx)),
            )
            .on_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                if event.is_held || event.keystroke.modifiers != Default::default() {
                    return;
                }
                if event.keystroke.key == "escape" {
                    view.cancel(cx);
                    return;
                }
                if let Some(input) = Input::key(&event.keystroke.key)
                    && let Some(index) = view.key_target(input, window)
                {
                    view.begin(input, index, cx);
                }
            }))
            .on_key_up(cx.listener(|view, event: &KeyUpEvent, window, cx| {
                if let Some(input) = Input::key(&event.keystroke.key) {
                    view.release(input, view.key_target(input, window), cx);
                }
            }))
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .p(px(32.))
            .text_color(palette.primary)
            .bg(palette.background)
            .gap(px(28.))
            .child(self.header(&palette, cx))
            .child(pad)
            .child(bottom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unavailable_controls_only_animate_in_preview() {
        let mut feedback = Feedback::default();
        assert!(!feedback.interactive(false));
        assert!(feedback.interactive(true));
        feedback.preview = true;
        assert!(feedback.interactive(false));
        assert_eq!(feedback.subtitle(false), "Preview · USB off");
    }

    #[test]
    fn reconnect_keeps_the_timeout_visible_until_dismissed() {
        let mut feedback = Feedback::default();
        feedback.record_error("USB write failed: hidapi error: IOHIDDeviceSetReport failed: (0xE00002D6) (iokit/common) I/O Timeout");
        assert_eq!(feedback.subtitle(false), "USB unavailable · I/O timeout");
        assert_eq!(feedback.subtitle(true), "Last USB error · I/O timeout");
        feedback.last_error = None;
        assert_eq!(feedback.subtitle(true), "Launcher Control");
    }

    #[test]
    fn a_quick_release_reverses_the_animation_without_a_jump() {
        let mut p = Press::default();
        let start = Instant::now();
        p.set(true, start, false);
        let middle = start + ANIMATION / 2;
        let before = p.amount(middle);
        assert!(before > 0. && before < 1.);
        p.set(false, middle, false);
        assert_eq!(before, p.amount(middle));
        assert_eq!(p.amount(middle + ANIMATION), 0.);
    }

    #[test]
    fn reduced_motion_updates_without_an_animation() {
        let now = Instant::now();
        let mut p = Press::default();
        p.set(true, now, true);
        assert_eq!(p.amount(now), 1.);
        p.set(false, now, true);
        assert_eq!(p.amount(now), 0.);
    }
}

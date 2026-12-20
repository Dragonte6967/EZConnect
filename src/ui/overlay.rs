use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use gpui_kit::{
    base::animation::cubic_bezier,
    component::{
        button::{Button, ButtonCustomVariant, ButtonVariants},
        v_flex,
    },
    prelude::*,
    *,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetWindowLongW, SetWindowLongW, SetWindowPos, GWL_EXSTYLE, GWL_STYLE, HWND_TOPMOST,
    SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_SHOWWINDOW, WS_CAPTION, WS_EX_NOACTIVATE, WS_POPUP,
};

use crate::reminder::Mode;

const LIFETIME: Duration = Duration::from_secs(5);
const ENTER: Duration = Duration::from_millis(560);
const LEAVE: Duration = Duration::from_millis(440);
const CAPSULE_WIDTH: f32 = 150.;
const TOP: f32 = 14.;
const SHADOW_MARGIN: f32 = 16.;

struct Overlay {
    mode: Mode,
    icon: Arc<Image>,
    started: Instant,
    animated: bool,
}

pub(super) fn show(mode: Mode, cx: &mut App) -> bool {
    let Some(display) = cx.primary_display() else {
        return false;
    };
    let screen = display.bounds();
    let work = display.visible_bounds();
    let bounds = match mode {
        Mode::Fullscreen => screen,
        Mode::Capsule => {
            // GPUI reports logical pixels. Auto-hidden and vertical taskbars reserve no height.
            let reserved = screen.size.height - work.size.height;
            let height = if reserved < px(32.) {
                px(44.)
            } else {
                reserved.min(px(52.))
            };
            // Keep the native popup stationary while the pill moves inside it.
            let width = px(CAPSULE_WIDTH + 8. + 2. * SHADOW_MARGIN);
            Bounds::new(
                point(screen.center().x - width / 2., work.top()),
                size(width, height + px(TOP + SHADOW_MARGIN)),
            )
        }
    };
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        display_id: Some(display.id()),
        kind: WindowKind::PopUp,
        titlebar: None,
        focus: false,
        is_minimizable: false,
        is_movable: false,
        is_resizable: false,
        inactive_frame_interval: None,
        window_background: WindowBackgroundAppearance::Transparent,
        ..Default::default()
    };
    let previous = cx
        .windows()
        .into_iter()
        .find_map(|window| window.downcast::<Overlay>());
    let animated = mode == Mode::Capsule && !cx.reduce_motion();
    let Ok(handle) = cx.open_window(options, |window, cx| {
        window.set_window_title("EZConnect · 断电提醒");
        position_popup(window, bounds);
        cx.new(|_| Overlay {
            mode,
            icon: Arc::new(Image::from_bytes(
                ImageFormat::Svg,
                include_bytes!("../../icons/power-off.svg").to_vec(),
            )),
            started: Instant::now(),
            animated,
        })
    }) else {
        return false;
    };
    // A repeated preview or a scheduled alert replaces the current overlay.
    if let Some(previous) = previous {
        let _ = previous.update(cx, |_, window, _| window.remove_window());
    }
    let Ok(view) = handle.read(cx) else {
        return false;
    };
    let started = view.started;
    cx.spawn(async move |cx| {
        // No frame requests during the five-second hold. Wake once to start closing.
        let mut duration = LIFETIME;
        if animated {
            duration += ENTER;
            cx.background_executor()
                .timer(duration.saturating_sub(started.elapsed()))
                .await;
            if handle.update(cx, |_, _, cx| cx.notify()).is_err() {
                return;
            }
            duration += LEAVE;
        } else if mode == Mode::Fullscreen {
            for second in 1..LIFETIME.as_secs() {
                let tick = Duration::from_secs(second);
                cx.background_executor()
                    .timer(tick.saturating_sub(started.elapsed()))
                    .await;
                if handle.update(cx, |_, _, cx| cx.notify()).is_err() {
                    return;
                }
            }
        }
        cx.background_executor()
            .timer(duration.saturating_sub(started.elapsed()))
            .await;
        let _ = handle.update(cx, |_, window, _| window.remove_window());
    })
    .detach();
    true
}

fn position_popup(window: &Window, bounds: Bounds<Pixels>) {
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return;
    };
    let hwnd = handle.hwnd.get() as _;
    let rect = bounds.to_device_pixels(window.scale_factor());
    // Keep the active work application focused. Use the full monitor rectangle even when
    // Windows initially constrains a new window to the work area above the taskbar.
    unsafe {
        let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
        SetWindowLongW(hwnd, GWL_STYLE, ((style & !WS_CAPTION) | WS_POPUP) as i32);
        let extended = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        SetWindowLongW(hwnd, GWL_EXSTYLE, (extended | WS_EX_NOACTIVATE) as i32);
        SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            rect.origin.x.0,
            rect.origin.y.0,
            rect.size.width.0,
            rect.size.height.0,
            SWP_FRAMECHANGED | SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
    }
}

impl Overlay {
    fn capsule(&self, window: &Window) -> Div {
        let elapsed = if self.animated {
            self.started.elapsed()
        } else {
            ENTER
        };
        let closing = ENTER + LIFETIME;
        if elapsed < ENTER || (closing..closing + LEAVE).contains(&elapsed) {
            window.request_animation_frame();
        }
        // Milliseconds relative to entry and exit, using the preview's CSS curves.
        let t = elapsed.as_secs_f32() * 1000.;
        let exit = elapsed.saturating_sub(closing).as_secs_f32() * 1000.;
        let ease_out = cubic_bezier(0.23, 0.8, 0.28, 1.);
        let ease_in = cubic_bezier(0.58, 0., 0.84, 0.48);
        let smooth = cubic_bezier(0.42, 0., 0.22, 1.);
        let expand = cubic_bezier(0.28, 0.05, 0.2, 1.);

        // A small dot drops in, stretches past the resting width, then settles.
        let visible = ease_out(t / 155.) - ease_in((exit - 275.) / 165.);
        let stretch = expand((t - 155.) / 235.);
        let settle = ease_out((t - 390.) / 170.);
        let recoil = smooth(exit / 70.);
        let shrink = smooth((exit - 70.) / 205.);
        let open = stretch - shrink;
        let viewport = window.viewport_size();
        let resting_height = viewport.height.as_f32() - TOP - SHADOW_MARGIN;
        let width = 22.
            + 24. * visible
            + (CAPSULE_WIDTH - 46.) * open
            + 8. * (stretch - settle)
            + 4. * (recoil - shrink);
        let height = 8. + (resting_height - 13.) * visible + 6. * open - settle + shrink;
        let top = TOP - 24. + 25. * visible - settle + shrink;

        // Move the icon independently so the glyph and text never stretch with the pill.
        let icon_alpha = ease_out((t - 60.) / 95.) - ease_in((exit - 275.) / 100.);
        let icon_size = (resting_height - 10.).min(28.) * (0.55 + 0.45 * icon_alpha);
        let icon_x = -42. * smooth((t - 155.) / 235.) + 4. * smooth((t - 390.) / 170.)
            - 2. * recoil
            + 40. * shrink;
        let label_alpha = ease_out((t - 222.) / 223.) - smooth(exit / 145.);
        let font_size = 14.4 + 1.6 * label_alpha;
        let label_x = 20. + 8. * (1. - label_alpha);

        div().size_full().relative().child(
            div()
                .absolute()
                .left((viewport.width - px(width)) / 2.)
                .top(px(top))
                .w(px(width))
                .h(px(height))
                .rounded_full()
                .overflow_hidden()
                .bg(rgb(0x000000))
                .shadow_md()
                .opacity(visible)
                .child(
                    img(self.icon.clone())
                        .absolute()
                        .left(px((width - icon_size) / 2. + icon_x))
                        .top(px((height - icon_size) / 2.))
                        .size(px(icon_size))
                        .opacity(icon_alpha),
                )
                .child(
                    div()
                        .absolute()
                        .left(px(width / 2. + label_x - 2. * font_size))
                        .top(px((height - 24.) / 2.))
                        .whitespace_nowrap()
                        .font_family("Microsoft YaHei UI")
                        .text_color(rgb(0xffffff))
                        .text_size(px(font_size))
                        .line_height(px(24.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .opacity(label_alpha)
                        .child("即将断电"),
                ),
        )
    }
}

impl Render for Overlay {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.mode == Mode::Capsule {
            return self.capsule(window);
        }
        let seconds = LIFETIME
            .saturating_sub(self.started.elapsed())
            .as_secs_f32()
            .ceil() as u32;
        let base = div()
            .size_full()
            .font_family("Microsoft YaHei UI")
            .bg(rgb(0x000000))
            .text_color(rgb(0xffffff))
            .flex()
            .items_center()
            .justify_center();
        let width = window.viewport_size().width.as_f32();
        let font_size = (width / 46.).clamp(22., 36.);
        base.child(
            v_flex()
                .items_center()
                .gap_3()
                .child(img(self.icon.clone()).size(px(font_size * 3.1)))
                .child(
                    div()
                        .text_size(px(font_size))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("即将断电，请及时保存工作"),
                )
                .child(
                    div()
                        .text_size(px(18.))
                        .text_color(rgb(0xc4c4c4))
                        .child(format!("{seconds} 秒后自动关闭")),
                )
                .child(
                    Button::new("close-reminder")
                        .mt_2()
                        .w(px(144.))
                        .h(px(42.))
                        .bg(rgb(0x202020))
                        .border_1()
                        .border_color(rgb(0x666666))
                        .custom(
                            ButtonCustomVariant::new(cx)
                                .color(rgb(0x202020).into())
                                .foreground(rgb(0xffffff).into())
                                .hover(rgb(0x363636).into())
                                .active(rgb(0x494949).into()),
                        )
                        .label("立即关闭")
                        .on_click(|_, window, _| window.remove_window()),
                ),
        )
    }
}

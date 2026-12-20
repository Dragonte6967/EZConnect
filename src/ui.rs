mod overlay;

use std::sync::Arc;

use chrono::Timelike;
use gpui_kit::{
    assets::Assets,
    component::{
        self,
        button::{Button, ButtonCustomVariant, ButtonGroup, ButtonVariants},
        h_flex,
        input::{Input, InputContentType, InputEvent, InputState},
        popover::Popover,
        radio::{Radio, RadioGroup},
        switch::Switch,
        time_field::{TimeField, TimeFieldState},
        v_flex, Disableable, Icon, IconName, Selectable, Sizable, Theme, ThemeMode, TitleBar,
    },
    prelude::*,
    *,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use tauri::{AppHandle, Manager};
use tokio::sync::mpsc::UnboundedReceiver;
use windows_sys::Win32::UI::WindowsAndMessaging::{ShowWindow, SW_HIDE, SW_SHOW};

use crate::{
    connect, platform,
    reminder::{Mode, Reminder},
    set_carrier, set_reminder, set_setting, AppState, Carrier, Credentials, Setting, Status,
};

const BLUE: u32 = 0x265ec9;
const INK: u32 = 0x16253e;
const MUTED: u32 = 0x60708a;
const LINE: u32 = 0xdfe6f0;

pub(super) enum Event {
    Show,
    Status(Status),
    MonitoringStopped,
    Reminder(Reminder),
}

pub(super) fn run(app: AppHandle, mut events: UnboundedReceiver<Event>, load_error: bool) {
    gpui_kit::application().with_assets(Assets).run(move |cx| {
        gpui_kit::init(cx);
        component::set_locale("zh-CN");
        Theme::change(ThemeMode::Light, None, cx);
        Theme::update(cx, |theme| {
            theme.radius = px(9.);
            theme.font_family = "Microsoft YaHei UI".into();
            theme.colors.primary = rgb(BLUE).into();
            theme.colors.primary_hover = rgb(0x1d50b6).into();
            theme.colors.primary_active = rgb(0x19459d).into();
            theme.colors.primary_foreground = rgb(0xffffff).into();
            theme.colors.button_primary = theme.colors.primary;
            theme.colors.button_primary_hover = theme.colors.primary_hover;
            theme.colors.button_primary_active = theme.colors.primary_active;
            theme.colors.button_primary_foreground = theme.colors.primary_foreground;
            theme.colors.ring = theme.colors.primary;
        });
        let mut bounds = Bounds::centered(None, size(px(400.), px(680.)), cx);
        if let Some(display) = cx.primary_display() {
            let area = display.visible_bounds();
            bounds.size = bounds.size.min(&area.size);
            bounds.origin = area.center() - point(bounds.size.width, bounds.size.height) / 2.;
        }
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(320.), px(420.))),
            ..TitleBar::window_options()
        };
        let (handle, view) = gpui_kit::open_window(options, cx, |window, cx| {
            window.set_window_title("EZConnect");
            let view = cx.new(|cx| Connection::new(app, load_error, window, cx));
            let password = view.read(cx).password.clone();
            window.on_window_should_close(cx, move |window, cx| {
                hide(&password, window, cx);
                false
            });
            view
        })
        .expect("无法创建 EZConnect 主窗口");

        cx.spawn(async move |cx| {
            while let Some(event) = events.recv().await {
                if handle
                    .update(cx, |_, window, cx| match event {
                        Event::Reminder(reminder) => {
                            let state = view.read(cx).app.state::<AppState>();
                            let current = *state.reminder.borrow();
                            if current == reminder && !overlay::show(reminder.mode, cx) {
                                view.update(cx, |view, cx| {
                                    view.notice = Some("断电提醒窗口打开失败");
                                    cx.notify();
                                });
                            }
                        }
                        Event::Show => {
                            set_visible(window, true);
                            window.activate_window();
                        }
                        Event::Status(status) => view.update(cx, |view, cx| {
                            view.status = status;
                            cx.notify();
                        }),
                        Event::MonitoringStopped => view.update(cx, |view, cx| {
                            view.status.detail = "在线检测已关闭，可手动连接".into();
                            cx.notify();
                        }),
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    });
}

// GPUI's application-wide hide is a no-op on Windows. Keep the native window
// alive so tray activation restores the current form, including unsaved edits.
fn set_visible(window: &Window, visible: bool) {
    let handle = HasWindowHandle::window_handle(window).expect("无法获取窗口句柄");
    if let RawWindowHandle::Win32(handle) = handle.as_raw() {
        // The borrowed HWND belongs to this GPUI thread for the whole call.
        unsafe {
            ShowWindow(
                handle.hwnd.get() as _,
                if visible { SW_SHOW } else { SW_HIDE },
            )
        };
    }
}

fn hide(password: &Entity<InputState>, window: &mut Window, cx: &mut App) {
    password.update(cx, |input, cx| input.set_masked(true, window, cx));
    set_visible(window, false);
}

struct Connection {
    app: AppHandle,
    logo: Arc<Image>,
    username: Entity<InputState>,
    password: Entity<InputState>,
    time_editor: Entity<TimeFieldState>,
    editing_time: bool,
    autostart: bool,
    status: Status,
    notice: Option<&'static str>,
}

impl Connection {
    fn new(app: AppHandle, load_error: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (user, pass) = {
            let state = app.state::<AppState>();
            let settings = state.settings.lock().unwrap();
            settings
                .preferences
                .credentials
                .as_ref()
                .map(|saved| (saved.username.clone(), saved.password.clone()))
                .unwrap_or_default()
        };
        let username = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("校园网账号")
                .default_value(user)
                .validate(|text, _| text.encode_utf16().count() <= 256)
        });
        let password = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("密码")
                .masked(true)
                .default_value(pass)
                .validate(|text, _| text.encode_utf16().count() <= 1024)
        });
        for field in [&username, &password] {
            cx.subscribe_in(field, window, |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.submit(window, cx);
                }
            })
            .detach();
        }
        let autostart = platform::autostart_enabled();
        let notice = if load_error {
            Some("读取本机设置失败，请重新输入账号和密码。")
        } else if autostart.is_err() {
            Some("无法读取开机启动设置。")
        } else {
            None
        };
        Self {
            app,
            time_editor: cx.new(|cx| TimeFieldState::new(window, cx)),
            editing_time: false,
            logo: Arc::new(Image::from_bytes(
                ImageFormat::Png,
                include_bytes!("../icons/icon.png").to_vec(),
            )),
            username,
            password,
            autostart: autostart.unwrap_or(false),
            status: Status {
                tone: "idle",
                title: "等待连接",
                detail: "连接校园网后即可进行认证".into(),
                busy: false,
            },
            notice,
        }
    }

    fn credentials(&self, cx: &App) -> Credentials {
        Credentials {
            username: self.username.read(cx).value().trim().into(),
            password: self.password.read(cx).text().to_string(),
        }
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.status.busy {
            return;
        }
        let credentials = self.credentials(cx);
        if !credentials.is_complete() {
            let field = if credentials.username.is_empty() {
                &self.username
            } else {
                &self.password
            };
            field.update(cx, |input, cx| input.focus(window, cx));
        }
        self.notice = connect(&self.app.state::<AppState>(), credentials).err();
        self.status.busy = self.notice.is_none();
        cx.notify();
    }

    fn option(
        &self,
        setting: Setting,
        label: &'static str,
        checked: bool,
        height: Pixels,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        h_flex()
            .w_full()
            .h(height)
            .gap_2()
            .child(label)
            .when(matches!(setting, Setting::Monitor), |row| {
                row.child(div().text_xs().text_color(rgb(MUTED)).child("每 120 秒"))
            })
            .child(div().flex_1())
            .child(
                Switch::new(label)
                    .accessibility_label(label)
                    .checked(checked)
                    .on_change(cx.listener(move |this, enabled: &bool, _, cx| {
                        let credentials = (matches!(setting, Setting::Remember) && *enabled)
                            .then(|| this.credentials(cx));
                        this.notice = set_setting(
                            &this.app.state::<AppState>(),
                            setting,
                            *enabled,
                            credentials,
                        )
                        .err();
                        if this.notice.is_none() && matches!(setting, Setting::Autostart) {
                            this.autostart = *enabled;
                        }
                        cx.notify();
                    })),
            )
    }

    fn save_reminder(&mut self, reminder: Reminder, cx: &mut Context<Self>) {
        self.notice = set_reminder(&self.app.state::<AppState>(), reminder).err();
        cx.notify();
    }

    fn time_picker(&self, reminder: Reminder, cx: &Context<Self>) -> impl IntoElement {
        let step = |id, hour: bool, up: bool, tooltip| {
            let editor = self.time_editor.clone();
            Button::new(id)
                .ghost()
                .small()
                .w(px(42.))
                .icon(if up {
                    IconName::ChevronUp
                } else {
                    IconName::ChevronDown
                })
                .tooltip(tooltip)
                .on_click(move |_, window, cx| {
                    editor.update(cx, |field, cx| {
                        let time = field.time();
                        let shift = |value: u32, limit: u32| {
                            (value + if up { 1 } else { limit - 1 }) % limit
                        };
                        let next = if hour {
                            time.with_hour(shift(time.hour(), 24))
                        } else {
                            time.with_minute(shift(time.minute(), 60))
                        };
                        if let Some(next) = next {
                            field.set_time(next, window, cx);
                        }
                    });
                })
        };
        let picker = v_flex()
            .items_center()
            .gap_1()
            .child(
                h_flex()
                    .child(step("hour-up", true, true, "增加小时"))
                    .child(step("minute-up", false, true, "增加分钟")),
            )
            .child(
                TimeField::new(&self.time_editor)
                    .large()
                    .w(px(84.))
                    .pl(px(8.))
                    .text_size(px(18.)),
            )
            .child(
                h_flex()
                    .child(step("hour-down", true, false, "减少小时"))
                    .child(step("minute-down", false, false, "减少分钟")),
            )
            .child(
                h_flex()
                    .gap_2()
                    .mt_1()
                    .child(
                        Button::new("dismiss-time")
                            .small()
                            .ghost()
                            .label("取消")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.editing_time = false;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("save-time")
                            .small()
                            .primary()
                            .label("确定")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let time = this.time_editor.read(cx).time();
                                this.editing_time = false;
                                this.save_reminder(Reminder { time, ..reminder }, cx);
                            })),
                    ),
            );
        Popover::new("reminder-time")
            .anchor(Anchor::BottomCenter)
            .open(self.editing_time)
            .on_open_change(cx.listener(move |this, open: &bool, window, cx| {
                if *open {
                    this.time_editor.update(cx, |field, cx| {
                        field.set_time(reminder.time, window, cx);
                    });
                }
                this.editing_time = *open;
                cx.notify();
            }))
            .trigger(
                Button::new("edit-time")
                    .custom(blue_tint(cx))
                    .bg(rgb(0xe7efff))
                    .compact()
                    .icon(Icon::default().data(include_bytes!("../icons/clock.svg")))
                    .label(reminder.time.format("%H:%M").to_string())
                    .dropdown_caret(true),
            )
            .child(picker)
    }

    fn reminder_panel(
        &self,
        reminder: Reminder,
        row_height: Pixels,
        narrow: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let mode_button = |id, label, mode| {
            let selected = reminder.mode == mode;
            Button::new(id)
                .label(label)
                .compact()
                .w(px(if narrow { 65. } else { 76. }))
                .selected(selected)
                .when(selected, |button| {
                    button.custom(blue_tint(cx)).icon(IconName::Check)
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.save_reminder(Reminder { mode, ..reminder }, cx);
                }))
        };
        let height = row_height + px(8.);
        v_flex()
            .w_full()
            .rounded_xl()
            .border_1()
            .border_color(rgb(LINE))
            .bg(rgb(0xffffff))
            .px_4()
            .child(
                h_flex()
                    .w_full()
                    .h(height)
                    .gap_2()
                    .child("断电提醒")
                    .child(self.time_picker(reminder, cx))
                    .child(div().flex_1())
                    .child(
                        Switch::new("power-reminder")
                            .accessibility_label("断电提醒")
                            .checked(reminder.enabled)
                            .on_change(cx.listener(move |this, enabled: &bool, _, cx| {
                                this.save_reminder(
                                    Reminder {
                                        enabled: *enabled,
                                        ..reminder
                                    },
                                    cx,
                                );
                            })),
                    ),
            )
            .child(div().h_px().w_full().bg(rgb(LINE)))
            .child(
                h_flex()
                    .w_full()
                    .h(height)
                    .justify_between()
                    .child(
                        h_flex().gap_1().child("提醒形式").child(
                            Button::new("preview-reminder")
                                .small()
                                .compact()
                                .custom(blue_tint(cx))
                                .label("预览")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if !overlay::show(reminder.mode, cx) {
                                        this.notice = Some("断电提醒窗口打开失败");
                                        cx.notify();
                                    }
                                })),
                        ),
                    )
                    .child(
                        ButtonGroup::new("reminder-mode")
                            .child(mode_button("fullscreen", "全屏", Mode::Fullscreen))
                            .child(mode_button("capsule", "胶囊", Mode::Capsule)),
                    ),
            )
    }

    fn status_panel(&self, compact: bool) -> impl IntoElement {
        let (icon, fg, bg) = match self.status.tone {
            "online" => (IconName::CircleCheck, 0x087557, 0xe0f5ed),
            "warning" => (IconName::TriangleAlert, 0x99530b, 0xfff2d9),
            "error" => (IconName::CircleAlert, 0xb42336, 0xffe9ec),
            "working" => (IconName::RefreshCw, BLUE, 0xe5eeff),
            _ => (IconName::Globe, BLUE, 0xe5eeff),
        };
        h_flex()
            .w_full()
            .gap_3()
            .px_4()
            .py(px(if compact { 8. } else { 16. }))
            .rounded_xl()
            .bg(rgb(bg))
            .child(
                h_flex()
                    .justify_center()
                    .flex_shrink_0()
                    .size(px(40.))
                    .rounded_full()
                    .bg(rgb(fg))
                    .child(Icon::new(icon).size(px(23.)).text_color(rgb(0xffffff))),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(fg))
                            .child(self.status.title),
                    )
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(rgb(0x455672))
                            .child(self.status.detail.clone()),
                    ),
            )
    }
}

fn blue_tint(cx: &App) -> ButtonCustomVariant {
    ButtonCustomVariant::new(cx)
        .color(rgb(0xe7efff).into())
        .foreground(rgb(0x184da9).into())
        .hover(rgb(0xdbe8ff).into())
        .active(rgb(0xdce9ff).into())
}

impl Render for Connection {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (carrier, remember, monitor, reminder) = {
            let state = self.app.state::<AppState>();
            let settings = state.settings.lock().unwrap();
            let prefs = &settings.preferences;
            (prefs.carrier, prefs.remember, prefs.monitor, prefs.reminder)
        };
        let compact = window.viewport_size().height < px(650.);
        let narrow = window.viewport_size().width < px(350.);
        let row_height = px(if compact { 36. } else { 44. });
        let header = h_flex()
            .w_full()
            .h(px(if compact { 44. } else { 54. }))
            .flex_shrink_0()
            .px_5()
            .child(
                h_flex()
                    .h_full()
                    .flex_1()
                    .gap_2()
                    .window_control_area(WindowControlArea::Drag)
                    .child(img(self.logo.clone()).size(px(26.)))
                    .child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::BOLD)
                            .child("EZConnect"),
                    )
                    .child(div().text_xs().text_color(rgb(MUTED)).child("校园网认证")),
            )
            .child(
                Button::new("hide")
                    .ghost()
                    .icon(IconName::Minus)
                    .tooltip("隐藏到托盘")
                    .on_click(cx.listener(|this, _, window, cx| hide(&this.password, window, cx))),
            );
        let carrier_row = h_flex()
            .justify_between()
            .w_full()
            .h(px(if compact { 28. } else { 32. }))
            .child(div().flex_1().child("运营商"))
            .child(
                div().w(px(126.)).flex_shrink_0().child(
                    RadioGroup::horizontal("carrier")
                        .child(Radio::new("liantong").label("联通"))
                        .child(Radio::new("cmcc").label("移动"))
                        .selected_index(Some(usize::from(carrier == Carrier::Cmcc)))
                        .on_change(cx.listener(|this, index: &usize, _, cx| {
                            let carrier = if *index == 0 {
                                Carrier::Liantong
                            } else {
                                Carrier::Cmcc
                            };
                            this.notice = set_carrier(&this.app.state::<AppState>(), carrier).err();
                            cx.notify();
                        })),
                ),
            );
        let divider = || div().h_px().w_full().bg(rgb(LINE));
        let options = v_flex()
            .w_full()
            .rounded_xl()
            .border_1()
            .border_color(rgb(LINE))
            .bg(rgb(0xffffff))
            .px_4()
            .child(self.option(Setting::Remember, "记住账号密码", remember, row_height, cx))
            .child(divider())
            .child(self.option(
                Setting::Autostart,
                "开机启动",
                self.autostart,
                row_height,
                cx,
            ))
            .child(divider())
            .child(self.option(Setting::Monitor, "在线检测", monitor, row_height, cx));
        let form = v_flex()
            .w_full()
            .max_w(px(460.))
            .flex_shrink_0()
            .gap(px(if compact { 8. } else { 14. }))
            .child(self.status_panel(compact))
            .child(carrier_row)
            .child(
                Input::new(&self.username)
                    .large()
                    .h(row_height)
                    .aria_label("校园网账号")
                    .content_type(InputContentType::Username)
                    .prefix(Icon::new(IconName::User).text_color(rgb(MUTED))),
            )
            .child(
                Input::new(&self.password)
                    .large()
                    .h(row_height)
                    .aria_label("密码")
                    .content_type(InputContentType::Password)
                    .prefix(Icon::new(IconName::Asterisk).text_color(rgb(MUTED)))
                    .mask_toggle(),
            )
            .child(options)
            .child(self.reminder_panel(reminder, row_height, narrow, cx));
        let busy = self.status.busy;
        v_flex()
            .size_full()
            .items_center()
            .bg(rgb(0xf7f9fd))
            .text_color(rgb(INK))
            .text_sm()
            .capture_any_mouse_down(|event, window, cx| {
                if event.button == MouseButton::Right {
                    window.prevent_default();
                    cx.stop_propagation();
                }
            })
            .child(header)
            .child(
                v_flex()
                    .id("form")
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .items_center()
                    .overflow_y_scroll()
                    .px_5()
                    .py_2()
                    .child(form),
            )
            .child(
                v_flex()
                    .w_full()
                    .max_w(px(500.))
                    .flex_shrink_0()
                    .px_5()
                    .pt_2()
                    .pb(px(if compact { 10. } else { 20. }))
                    .gap_2()
                    .when_some(self.notice, |footer, message| {
                        footer.child(div().text_xs().text_color(rgb(0xb42336)).child(message))
                    })
                    .child(
                        Button::new("connect")
                            .primary()
                            .large()
                            .w_full()
                            .h(px(if compact { 40. } else { 46. }))
                            .loading(busy)
                            .disabled(busy)
                            .icon(IconName::ArrowRight)
                            .label(if busy { "处理中…" } else { "连接" })
                            .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
                    ),
            )
    }
}

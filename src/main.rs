#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod platform;
mod portal;
mod reminder;
mod ui;

use std::{io, path::PathBuf, sync::Mutex, time::Duration};

use platform::{Carrier, Credentials, Network, Preferences};
use portal::Portal;
use tauri::{
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    AppHandle, Manager, RunEvent,
};
use tokio::{
    sync::{mpsc, watch},
    time::{sleep_until, Instant},
};

const RETRY_INTERVAL: Duration = Duration::from_secs(30);
const POLL_INTERVAL: Duration = Duration::from_secs(120);
const RETRY_COUNT: u8 = 3;

struct AppState {
    path: Option<PathBuf>,
    settings: Mutex<UserSettings>,
    ui: mpsc::UnboundedSender<ui::Event>,
    monitor: watch::Sender<bool>,
    reminder: watch::Sender<reminder::Reminder>,
    check: mpsc::Sender<()>,
}

struct UserSettings {
    preferences: Preferences,
    session: Option<Credentials>,
}

struct Status {
    tone: &'static str,
    title: &'static str,
    detail: String,
    busy: bool,
}

#[derive(Clone, Copy)]
enum Setting {
    Remember,
    Autostart,
    Monitor,
}

fn set_setting(
    state: &AppState,
    setting: Setting,
    enabled: bool,
    credentials: Option<Credentials>,
) -> Result<(), &'static str> {
    if matches!(setting, Setting::Autostart) {
        return platform::set_autostart(enabled).map_err(|_| "无法修改开机启动设置");
    }

    let mut settings = state.settings.lock().unwrap();
    let mut next = settings.preferences.clone();
    match setting {
        Setting::Remember => {
            next.remember = enabled;
            next.credentials = if enabled {
                credentials
                    .filter(Credentials::is_complete)
                    .or_else(|| settings.session.clone())
            } else {
                None
            };
        }
        Setting::Monitor => next.monitor = enabled,
        Setting::Autostart => unreachable!(),
    };
    save(state, &next)?;
    if let (Setting::Remember, Some(credentials)) = (&setting, &next.credentials) {
        settings.session = Some(credentials.clone());
    }
    if matches!(setting, Setting::Monitor) {
        state.monitor.send_if_modified(|monitor| {
            let changed = *monitor != enabled;
            *monitor = enabled;
            changed
        });
    }
    settings.preferences = next;
    Ok(())
}

fn connect(state: &AppState, credentials: Credentials) -> Result<(), &'static str> {
    if !credentials.is_complete() {
        return Err("请输入用户名和密码");
    }
    let mut settings = state.settings.lock().unwrap();
    let slot = state
        .check
        .try_reserve()
        .map_err(|_| "已有连接请求，请稍候")?;
    if settings.preferences.remember {
        let mut next = settings.preferences.clone();
        next.credentials = Some(credentials.clone());
        save(state, &next)?;
        settings.preferences = next;
    }
    settings.session = Some(credentials);
    slot.send(());
    Ok(())
}

fn set_carrier(state: &AppState, carrier: Carrier) -> Result<(), &'static str> {
    let mut settings = state.settings.lock().unwrap();
    let preferences = &settings.preferences;
    if preferences.carrier == carrier {
        return Ok(());
    }
    let mut next = preferences.clone();
    next.carrier = carrier;
    save(state, &next)?;
    settings.preferences = next;
    Ok(())
}

fn set_reminder(state: &AppState, reminder: reminder::Reminder) -> Result<(), &'static str> {
    let mut settings = state.settings.lock().unwrap();
    if settings.preferences.reminder == reminder {
        return Ok(());
    }
    let mut next = settings.preferences.clone();
    next.reminder = reminder;
    save(state, &next)?;
    settings.preferences = next;
    state.reminder.send_replace(reminder);
    Ok(())
}

fn save(state: &AppState, preferences: &Preferences) -> Result<(), &'static str> {
    let path = state
        .path
        .as_deref()
        .ok_or("找不到当前用户的 AppData 目录")?;
    platform::save(path, preferences).map_err(|_| "无法保存本机设置，请检查 AppData 的写入权限")
}

fn show_window(app: &AppHandle) {
    if let Some(state) = app.try_state::<AppState>() {
        let _ = state.ui.send(ui::Event::Show);
    }
}

fn set_status(
    app: &AppHandle,
    tone: &'static str,
    title: &'static str,
    detail: impl Into<String>,
    busy: bool,
) {
    let _ = app.state::<AppState>().ui.send(ui::Event::Status(Status {
        tone,
        title,
        detail: detail.into(),
        busy,
    }));
}

async fn check_network(app: &AppHandle, portal: &Portal, retries: u8) -> bool {
    set_status(
        app,
        "working",
        "正在检测网络",
        "检查 Wi-Fi、有线网络与互联网连通性",
        true,
    );
    match platform::network() {
        Ok(Network::Ready) => {}
        result => {
            let title = match result {
                Ok(Network::WaitingForIp) => "正在等待 IP 地址",
                Ok(Network::Disconnected) => "没有网络接入",
                _ => "无法读取网卡状态",
            };
            let detail = if retries > 0 {
                format!("30 秒后重试，还可重试 {retries} 次")
            } else {
                "请连接 Wi-Fi 或插入网线，并确认网卡已获取 IP 地址".into()
            };
            set_status(app, "warning", title, detail, false);
            return retries > 0;
        }
    }

    if portal.online().await {
        set_status(app, "online", "已联网", "互联网连接正常", false);
        return false;
    }

    let state = app.state::<AppState>();
    let (credentials, carrier) = {
        let settings = state.settings.lock().unwrap();
        (settings.session.clone(), settings.preferences.carrier)
    };
    let Some(credentials) = credentials else {
        set_status(
            app,
            "warning",
            "需要校园网认证",
            "输入用户名和密码后连接",
            false,
        );
        return false;
    };
    set_status(app, "working", "正在认证", "正在连接校园网认证网关", true);
    match portal.authenticate(app, &credentials, carrier).await {
        Ok(()) => {
            set_status(app, "working", "认证成功", "正在确认互联网连通性", true);
            if portal.online().await {
                set_status(
                    app,
                    "online",
                    "已联网",
                    "校园网认证成功，互联网连接正常",
                    false,
                );
            } else {
                set_status(app, "warning", "认证成功", "暂未检测到互联网连通", false);
            }
        }
        Err(error) => set_status(app, "error", "认证失败", error, false),
    }
    false
}

struct ScheduledCheck {
    at: Instant,
    retries: u8,
    manual: bool,
}

async fn run_checks(
    app: AppHandle,
    portal: Portal,
    mut monitor: watch::Receiver<bool>,
    mut checks: mpsc::Receiver<()>,
) {
    let mut scheduled = (*monitor.borrow_and_update()).then(|| ScheduledCheck {
        at: Instant::now(),
        retries: RETRY_COUNT,
        manual: false,
    });
    loop {
        let next = tokio::select! {
            biased;
            changed = monitor.changed() => {
                if changed.is_err() {
                    return;
                }
                if *monitor.borrow_and_update() {
                    scheduled = Some(ScheduledCheck { at: Instant::now(), retries: RETRY_COUNT, manual: false });
                } else if scheduled.as_ref().is_some_and(|check| !check.manual) {
                    if scheduled.as_ref().is_some_and(|check| check.retries < RETRY_COUNT) {
                         let _ = app.state::<AppState>().ui.send(ui::Event::MonitoringStopped);
                    }
                    scheduled = None;
                }
                continue;
            }
            request = checks.recv() => {
                if request.is_none() {
                    return;
                }
                ScheduledCheck { at: Instant::now(), retries: RETRY_COUNT, manual: true }
            }
            () = async {
                if let Some(check) = &scheduled {
                    sleep_until(check.at).await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => scheduled.take().expect("scheduled check"),
        };

        let retry = check_network(&app, &portal, next.retries).await;
        scheduled = if retry {
            Some(ScheduledCheck {
                at: Instant::now() + RETRY_INTERVAL,
                retries: next.retries - 1,
                manual: next.manual,
            })
        } else {
            (*monitor.borrow()).then(|| ScheduledCheck {
                at: Instant::now() + POLL_INTERVAL,
                retries: RETRY_COUNT,
                manual: false,
            })
        };
    }
}

fn setup(app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    let path = platform::preferences_path();
    let stored = path
        .as_ref()
        .map_err(|_| io::Error::other("APPDATA"))
        .and_then(|path| platform::load(path));
    let load_error = stored.is_err();
    let preferences = stored.unwrap_or_default();
    let session = preferences.credentials.clone();
    let (monitor, watch) = watch::channel(preferences.monitor);
    let (reminder, reminder_rx) = watch::channel(preferences.reminder);
    let (check, checks) = mpsc::channel(1);
    let portal = Portal::new()?;
    let (ui, events) = mpsc::unbounded_channel();
    app.manage(AppState {
        path: path.ok(),
        settings: Mutex::new(UserSettings {
            preferences,
            session,
        }),
        ui: ui.clone(),
        monitor,
        reminder,
        check,
    });

    let open = MenuItem::with_id(app, "open", "打开 EZConnect", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "退出", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open, &quit])?;
    let icon = app
        .default_window_icon()
        .ok_or_else(|| io::Error::other("缺少应用图标"))?;
    TrayIconBuilder::new()
        .icon(icon.clone())
        .tooltip("EZConnect 校园网认证")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "open" => show_window(app),
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if matches!(
                event,
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                }
            ) {
                show_window(tray.app_handle());
            }
        })
        .build(app)?;
    tauri::async_runtime::spawn(run_checks(app.handle().clone(), portal, watch, checks));
    tauri::async_runtime::spawn(reminder::run(reminder_rx, ui));
    // Tauri owns the message loop for the tray and hidden authentication WebView.
    let handle = app.handle().clone();
    std::thread::Builder::new()
        .name("gpui".into())
        .spawn(move || ui::run(handle, events, load_error))?;
    Ok(())
}

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, args, _| {
            if !args.iter().any(|arg| arg == "--autostart") {
                show_window(app);
            }
        }))
        .setup(setup)
        .build(tauri::generate_context!())
        .expect("启动 EZConnect 失败")
        .run(|_, event| {
            // Destroying the temporary portal must not quit the GPUI app.
            if let RunEvent::ExitRequested {
                code: None, api, ..
            } = event
            {
                api.prevent_exit();
            }
        });
}

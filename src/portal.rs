use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use reqwest::{header, redirect::Policy, Client, StatusCode};
use tauri::{
    webview::PageLoadEvent, AppHandle, Manager, WebviewUrl, WebviewWindowBuilder,
};

use crate::platform::{Carrier, Credentials};

const PROBE_URL: &str = "http://connect.rom.miui.com/generate_204";
const PORTAL_HOME: &str = "http://202.198.8.232/";
const PORTAL_WINDOW: &str = "portal";
const AUTH_TIMEOUT: Duration = Duration::from_secs(30);
const POLL_INTERVAL: Duration = Duration::from_millis(400);
const ERROR_PREFIX: &str = "EZCONNECT_ERR:";

// Keep wry's default arguments (Tauri's `additional_browser_args` replaces
// them) and force a direct connection so a system proxy never intercepts
// campus portal traffic.
const PORTAL_BROWSER_ARGS: &str =
    "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection --no-proxy-server";

// Mirrors what a user does on the portal login page: fill the account fields
// and press the login button, letting the portal's own scripts encode the
// password (salted cipher) and talk to login.php/ack_auth.php. The page's
// error message is surfaced through the window title while the Rust side
// watches for actual connectivity.
const LOGIN_SCRIPT: &str = r#"(function () {
  if (window.__ezconnect) return;
  window.__ezconnect = true;
  var user = USER_PLACEHOLDER;
  var pass = PASS_PLACEHOLDER;
  var poolHint = POOL_HINT_PLACEHOLDER;
  var poolLabel = POOL_LABEL_PLACEHOLDER;
  var formDeadline = Date.now() + 15000;
  var findForm = setInterval(function () {
    var userField = document.querySelector('#user, .account [name="user"]');
    var passField = document.querySelector('#pass, .account [name="pass"]');
    var button = document.querySelector('.account .submit .btn');
    if (!userField || !passField || !button) {
      if (Date.now() > formDeadline) {
        clearInterval(findForm);
        document.title = 'EZCONNECT_ERR:未找到门户登录表单';
      }
      return;
    }
    clearInterval(findForm);
    withPoolSelection(function () {
      userField.value = user;
      passField.value = pass;
      button.click();
      watchMessages();
      watchProxyList();
    });
  }, 200);

  // Selecting the ISP directly makes the page post pool/isp/pxyacct exactly
  // like a user who picked their carrier, skipping the account lookup step.
  function withPoolSelection(done) {
    var select = document.querySelector('#pool');
    if (!select) { done(); return; }
    var deadline = Date.now() + 3000;
    var timer = setInterval(function () {
      if (select.options.length || Date.now() > deadline) {
        clearInterval(timer);
        for (var i = 0; i < select.options.length; i++) {
          var option = select.options[i];
          if (option.value.toLowerCase().indexOf(poolHint) >= 0 || option.text.indexOf(poolLabel) >= 0) {
            select.value = option.value;
            break;
          }
        }
        done();
      }
    }, 100);
  }

  // The page shows a proxy-account list for some accounts and needs one more
  // click ("跳过直接登陆"/"接入此网") before login.php is called.
  function watchProxyList() {
    var deadline = Date.now() + 8000;
    var timer = setInterval(function () {
      var button = document.querySelector('.pxyacct .submit .btn');
      if (!button || button.offsetParent === null) {
        if (Date.now() > deadline) clearInterval(timer);
        return;
      }
      clearInterval(timer);
      setTimeout(function () { button.click(); }, 3200);
    }, 300);
  }

  function watchMessages() {
    var deadline = Date.now() + 20000;
    var timer = setInterval(function () {
      var box = document.querySelector('.msgbox-content');
      var text = box ? box.textContent.trim() : '';
      if (text && /不正确|失败|错误|太长/.test(text)) {
        clearInterval(timer);
        document.title = 'EZCONNECT_ERR:' + text;
      } else if (Date.now() > deadline) {
        clearInterval(timer);
      }
    }, 300);
  }
})();"#;

pub struct Portal {
    client: Client,
}

impl Portal {
    pub fn new() -> reqwest::Result<Self> {
        let client = Client::builder()
            .no_proxy()
            .redirect(Policy::none())
            .connect_timeout(Duration::from_secs(4))
            .timeout(Duration::from_secs(6))
            .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/153.0.0.0 Safari/537.36 Edg/153.0.0.0")
            .build()?;
        Ok(Self { client })
    }

    pub async fn online(&self) -> bool {
        self.client
            .get(PROBE_URL)
            .header(header::CACHE_CONTROL, "no-cache, no-store")
            .send()
            .await
            .is_ok_and(|response| response.status() == StatusCode::NO_CONTENT)
    }

    pub async fn authenticate(
        &self,
        app: &AppHandle,
        credentials: &Credentials,
        carrier: Carrier,
    ) -> Result<(), String> {
        if let Some(existing) = app.get_webview_window(PORTAL_WINDOW) {
            let _ = existing.destroy();
        }

        // The login page restores remembered values on load, so the script
        // overwrites both fields before pressing the button. It is injected
        // once; later navigations (e.g. the success redirect) skip it.
        let script = Arc::new(Mutex::new(Some(login_script(credentials, carrier))));
        let inject = Arc::clone(&script);
        // WebView2 requires its own user data directory when the browser
        // arguments differ from other webviews.
        let data_directory = app
            .path()
            .app_local_data_dir()
            .map_err(|_| "无法定位应用数据目录".to_string())?
            .join("portal-webview");
        let window = WebviewWindowBuilder::new(
            app,
            PORTAL_WINDOW,
            WebviewUrl::External(
                PORTAL_HOME
                    .parse()
                    .map_err(|_| "无法解析校园网门户地址".to_string())?,
            ),
        )
        .title("EZConnect 校园网认证")
        .visible(false)
        .additional_browser_args(PORTAL_BROWSER_ARGS)
        .data_directory(data_directory)
        .on_document_title_changed(|window, title| {
            // Tauri does not mirror document.title onto the OS window title,
            // so the login script's status is only readable once synced here.
            let _ = window.set_title(&title);
        })
        .on_page_load(move |window, payload| {
            if payload.event() == PageLoadEvent::Finished {
                if let Some(script) = inject.lock().unwrap().take() {
                    let _ = window.eval(script);
                }
            }
        })
        .build()
        .map_err(|_| "无法打开校园网认证页面".to_string())?;

        let deadline = tokio::time::Instant::now() + AUTH_TIMEOUT;
        let mut failure = None;
        loop {
            tokio::time::sleep(POLL_INTERVAL).await;
            if self.online().await {
                break;
            }
            if let Ok(title) = window.title() {
                if let Some(message) = title.strip_prefix(ERROR_PREFIX) {
                    failure = Some(message.trim().to_string());
                    break;
                }
            }
            if tokio::time::Instant::now() >= deadline {
                failure = Some("认证超时，请检查账号和密码后重试".to_string());
                break;
            }
        }
        let _ = window.destroy();
        match failure {
            Some(message) => Err(message),
            None => Ok(()),
        }
    }
}

fn login_script(credentials: &Credentials, carrier: Carrier) -> String {
    // JSON string literals are valid JavaScript literals and escape every
    // character that could break out of the script.
    let user = serde_json::to_string(&credentials.username).expect("username serializes");
    let pass = serde_json::to_string(&credentials.password).expect("password serializes");
    let (hint, label) = match carrier {
        Carrier::Liantong => ("liantong", "联通"),
        Carrier::Cmcc => ("cmcc", "移动"),
    };
    let hint = serde_json::to_string(hint).expect("carrier hint serializes");
    let label = serde_json::to_string(label).expect("carrier label serializes");
    LOGIN_SCRIPT
        .replacen("USER_PLACEHOLDER", &user, 1)
        .replacen("PASS_PLACEHOLDER", &pass, 1)
        .replacen("POOL_HINT_PLACEHOLDER", &hint, 1)
        .replacen("POOL_LABEL_PLACEHOLDER", &label, 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn login_script_embeds_escaped_credentials_and_carrier() {
        let script = login_script(
            &Credentials {
                username: "user\"name".into(),
                password: "p\\a'ss".into(),
            },
            Carrier::Cmcc,
        );
        for placeholder in [
            "USER_PLACEHOLDER",
            "PASS_PLACEHOLDER",
            "POOL_HINT_PLACEHOLDER",
            "POOL_LABEL_PLACEHOLDER",
        ] {
            assert!(!script.contains(placeholder), "{placeholder} leftover");
        }
        assert!(script.contains(r#""user\"name""#));
        assert!(script.contains(r#""p\\a'ss""#));
        assert!(script.contains(r#""cmcc""#));
        assert!(script.contains("\"移动\""));
    }
}

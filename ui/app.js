const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const form = document.querySelector("#connection");
const options = document.querySelector(".options");
const username = document.querySelector("#username");
const password = document.querySelector("#password");
const carrier = document.querySelector("#carrier");
const showPassword = document.querySelector("#show-password");
const notice = document.querySelector("#notice");
const connect = document.querySelector("#connect");
const status = document.querySelector("#status");
const statusTitle = document.querySelector("#status-title");
const statusDetail = document.querySelector("#status-detail");
const settings = ["remember", "autostart", "monitor"];

document.addEventListener("contextmenu", (event) => event.preventDefault());

let initialized = false;
let saving = false;
let submitting = false;
let currentCarrier = "liantong";
let currentStatus = { busy: false, revision: -1 };

function showNotice(message = "") {
  notice.textContent = message;
  notice.hidden = !message;
  fitWindow();
}

let fittedHeight = 0;

function fitWindow() {
  const height = Math.ceil(document.body.getBoundingClientRect().height);
  if (height <= 0 || Math.abs(height - fittedHeight) < 2) return;
  fittedHeight = height;
  invoke("fit_window", { height }).catch(() => {
    fittedHeight = 0;
  });
}

function refreshControls() {
  options.disabled = !initialized || saving;
  carrier.disabled = !initialized || saving;
  connect.disabled = !initialized || saving || submitting || currentStatus.busy;
  connect.querySelector("span").textContent = submitting || currentStatus.busy ? "处理中…" : "连接";
  fitWindow();
}

function renderStatus(next) {
  if (next.revision <= currentStatus.revision) return;
  currentStatus = next;
  status.dataset.tone = next.tone;
  statusTitle.textContent = next.title;
  statusDetail.textContent = next.detail;
  refreshControls();
}

function readCredentials() {
  return { username: username.value.trim(), password: password.value };
}

showPassword.addEventListener("click", () => {
  const show = password.type === "password";
  password.type = show ? "text" : "password";
  const label = show ? "隐藏密码" : "显示密码";
  showPassword.setAttribute("aria-label", label);
  showPassword.title = label;
});

document.querySelector("#hide").addEventListener("click", async () => {
  password.type = "password";
  showPassword.setAttribute("aria-label", "显示密码");
  showPassword.title = "显示密码";
  try {
    await invoke("hide_to_tray");
  } catch (error) {
    showNotice(String(error));
  }
});

for (const setting of settings) {
  const checkbox = document.getElementById(setting);
  checkbox.addEventListener("change", async () => {
    const enabled = checkbox.checked;
    saving = true;
    refreshControls();
    showNotice();
    try {
      await invoke("set_setting", {
        setting,
        enabled,
        credentials: setting === "remember" && enabled ? readCredentials() : null,
      });
    } catch (error) {
      checkbox.checked = !enabled;
      showNotice(String(error));
    } finally {
      saving = false;
      refreshControls();
    }
  });
}

carrier.addEventListener("change", async () => {
  const value = carrier.value;
  saving = true;
  refreshControls();
  showNotice();
  try {
    await invoke("set_carrier", { carrier: value });
    currentCarrier = value;
  } catch (error) {
    carrier.value = currentCarrier;
    showNotice(String(error));
  } finally {
    saving = false;
    refreshControls();
  }
});

form.addEventListener("submit", async (event) => {
  event.preventDefault();
  if (connect.disabled) return;
  const credentials = readCredentials();
  if (!credentials.username) {
    showNotice("请输入用户名");
    username.focus();
    return;
  }
  submitting = true;
  refreshControls();
  showNotice();
  try {
    await invoke("connect", { credentials });
  } catch (error) {
    showNotice(String(error));
  } finally {
    submitting = false;
    refreshControls();
  }
});

async function initialize() {
  try {
    await listen("network-status", ({ payload }) => renderStatus(payload));
    const initial = await invoke("startup_state");
    for (const setting of settings) {
      document.getElementById(setting).checked = initial[setting];
    }
    carrier.value = initial.carrier;
    currentCarrier = initial.carrier;
    if (initial.credentials) {
      username.value = initial.credentials.username;
      password.value = initial.credentials.password;
    }
    renderStatus(initial.status);
    if (initial.warning) showNotice(initial.warning);
    initialized = true;
  } catch (error) {
    showNotice(`无法读取应用状态：${error}`);
  }
  refreshControls();
}

initialize();

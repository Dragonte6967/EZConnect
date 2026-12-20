<div align="center">

<img src="icons/icon.png" width="96" height="96" alt="EZConnect 图标">

# EZConnect

**Windows 校园网认证助手 · 托盘常驻 · 断线自动重连**

[![Rust](https://img.shields.io/badge/Rust-2021-orange?logo=rust)](https://www.rust-lang.org/)
[![GPUI](https://img.shields.io/badge/UI-GPUI-265EC9)](https://www.gpui.rs/)
[![Platform](https://img.shields.io/badge/Windows-10%20%2F%2011-0078D6?logo=windows)](https://www.microsoft.com/windows/)

</div>

---

## 简介

EZConnect 是一个常驻系统托盘的 Windows 校园网认证工具。主界面使用 Rust 和 GPUI 原生绘制，只有认证时才通过隐藏的 WebView2 打开学校门户，填写账号密码并完成登录。

## ✨ 功能特性

- **模拟用户登录**：隐藏浏览器窗口打开学校认证页，自动填写账号密码、选择运营商并点击登录，完全复用门户自身的加密与提交流程，协议变化时无需跟着逆向
- **托盘常驻**：关闭窗口即最小化到托盘，右键菜单可打开或退出
- **在线检测**：每 120 秒探测一次连通性，掉线后自动重新认证（30 秒间隔重试，最多 3 次）
- **记住账号**：使用 Windows DPAPI 加密保存凭据，文件仅当前系统用户可解密
- **运营商选择**：联通 / 移动
- **断电提醒**：默认关闭，预设时间为每天 23:25。点击时间可用键盘或上下箭头调整，点「确定」保存。选好全屏或胶囊后，点「预览」即可体验提醒效果，开关关闭时也可预览。胶囊从屏幕顶部展开，只显示图标和「即将断电」，停留 5 秒后自动收回。全屏提醒显示 5 秒关闭倒计时，也可点「立即关闭」。程序在托盘运行时也会按本机时间提醒，独立于在线检测。
- **开机自启**：写入当前用户注册表 `Run` 项
- **单实例**：重复启动只唤醒已有窗口

## 🚀 快速开始

1. 从 Release 下载 `EZConnect.exe`；
2. 双击运行，输入校园网账号与密码，按实际运营商选择「联通 / 移动」；
3. 点击「连接」，状态卡片依次显示「正在检测网络 → 正在认证 → 已联网」；
4. 需要自动重连时勾选「在线检测」；需要开机可用时勾选「开机启动」。

## 🧠 工作原理

```mermaid
flowchart LR
    T[定时 / 手动触发] --> N{网卡就绪?}
    N -- 否 --> R[提示并稍后重试]
    N -- 是 --> P{generate_204 探测}
    P -- 204 --> O[已联网]
    P -- 不通 --> W[隐藏 WebView 打开认证页]
    W --> F[填表 · 选运营商 · 点登录]
    F --> V{再次探测连通性}
    V -- 通 --> O
    V -- 不通 --> E[显示门户返回的错误信息]
```

- 认证页面的账号密码由门户自己的脚本加密后提交，`login.php` 的返回值决定成败；
- 错误提示（如「账号或密码不正确」）从页面消息框读取并回传到状态卡片；
- 所有设置（记住的凭据、运营商、开关项）保存在 `%APPDATA%\EzConnect\settings.dat`，DPAPI 加密。

## 🔧 从源码构建

环境要求：

- Windows 10 / 11，WebView2 运行时（用于校园网认证）
- Rust stable 工具链
- MSVC 生成工具（Visual Studio Build Tools）和 Windows SDK（包含 `fxc.exe`）

```bash
cargo build --release
# 产物：target/release/EZConnect.exe
```

项目未启用安装包打包（`tauri.conf.json` 中 `bundle.active = false`），直接分发 exe 即可。

## 📁 项目结构

| 路径 | 说明 |
| --- | --- |
| `src/main.rs` | 应用入口：托盘、设置、状态机与自动重连 |
| `src/ui.rs` | GPUI 主窗口、认证表单和连接状态 |
| `src/portal.rs` | 隐藏 WebView 模拟登录、连通性探测 |
| `src/platform.rs` | DPAPI 凭据存储、注册表自启、网卡状态、运营商枚举 |
| `tauri.conf.json` | 应用标识、图标和打包配置 |

## ❓ 常见问题

- **认证失败？** 先确认账号密码正确、运营商选择与实际宽带一致；状态卡片第二行会显示门户返回的原始错误文案。
- **换一所学校能用吗？** 需要修改 `src/portal.rs` 中的门户地址（`PORTAL_HOME`）、页面元素选择器与运营商映射，并按需调整 `PROBE_URL`。
- **设置存在哪里？** `%APPDATA%\EzConnect\settings.dat`，由 DPAPI 绑定当前 Windows 用户加密；删除该文件即可重置。
- **安全吗？** 密码不会离开本机，认证请求由学校门户页面自身在隐藏浏览器窗口中发出。

## ⚠️ 适用范围与使用限制

- 当前版本仅适用于**东北电力大学**的校园网门户（`http://202.198.8.232/`）；其他学校移植时，请修改 `src/portal.rs` 中的网关地址（`PORTAL_HOME`、`PROBE_URL`）以及页面选择器、运营商映射。
- **本软件禁止用于任何盈利目的**（包括但不限于售卖、捆绑收费、代认证收费等）。

## 🙏 致谢

- 代码编写由 **Codex** 和 **Oh-my-pi** 强力驱动。
- 基于 [GPUI Kit](https://gpui-kit.com/)、[Tauri](https://tauri.app/)、[Rust](https://www.rust-lang.org/) 与 WebView2 构建。

---

> 本项目仅用于个人校园网自动认证，请遵守所在学校的网络使用规定。

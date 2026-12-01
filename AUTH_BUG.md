# EZConnect 认证 Bug 分析报告

> 状态：已按「模拟用户」方案落地（`src/portal.rs::Portal::authenticate`，隐藏 WebView 填表登录）；`portal_password`/手搓协议已删除，`cookie`、`flate2` 依赖已移除。端到端验证需在未认证网络下人工执行（见文末）。

## 结论（TL;DR）

APP 的登录流程复刻自 c.js，但**门户网页端提交的 `pass` 并不是"MD5(密码)"**，而是门户页面 JS 自己加盐加密后的密文。APP 在 `src/platform.rs::portal_password` 里用 MD5 处理用户输入的明文密码，门户服务端把 `pass` 当密文解密后得到的是一串无意义的 MD5 字节，与真实密码比对失败，于是登录被拒 —— 用户看到的状态就是「认证网关未确认成功，请检查账号和密码」。

**修复方向（已和用户确认）：不在 Rust 里复刻加密算法，改为"模拟用户"——用隐藏 WebView 打开门户登录页，程序填入账号密码并点击登录，让门户自己的页面脚本（crypto.js / raas.js）完成加密、提交、ack 确认；成败用连通性探测 + 页面错误消息判断。**

---

## 排查过程与证据

### 1. 先排除了"移植不走样"的嫌疑（都没问题）

逐行对照 c.js 与 `src/portal.rs` 后确认以下部分与 c.js 行为**字节级一致**，不是 bug：

- 请求地址/表单字段/顺序：`user, pass, authmode=0, pool=liantong, isp_id=0, pxyacct=`；
- cookie 流转：login.php 返回 `Set-Cookie: RAASSESSID=…; path=/`，cookie crate 的 `Cookie::parse` 能正确解析带属性的 Set-Cookie（已核对 cookie 0.18.2 源码），stat 请求会带上；
- HTTP 头（UA / X-Requested-With / Origin / Referer 等）与 c.js 相同；
- `Cargo check` / `clippy` 零告警，现有 2 个测试通过。

用 PowerShell 按同样报文格式实测门户（**注意：在已认证的 IP 上反复发 login 请求可能踢断当前会话，后续不要再做**）：

```
POST /api/stat.php （不带 cookie、乱账号） → 200 {"ret":0,"msg":"认证成功！"}
POST /api/login.php（乱账号+32位hex）     → 200 {"ret":4,"msg":"您的手机号或宽带帐号不正确！请检查后再试！"}
POST /api/login.php（空 user）            → 200 {"ret":3,"msg":"正在认证..."}
```

两个重要推论：

1. **`stat.php` 恒返回 `ret:0 / 认证成功`（至少对已在线 IP），不能作为认证成败依据**；c.js 用 stat 判成败其实是"碰巧能用"。
2. 认证成败应以 **`login.php` 自己的返回值**为准（门户前端 raas.js 就是这么做的），且 `ret==0` 后页面还会补发一个 `api/ack_auth.php`（`aff_ack_auth`）。

### 2. 门户页面 JS 的真实加密逻辑（根因）

抓取门户登录页 `http://202.198.8.232/` 及其脚本，分析 `tp/school/js/index.js`（主题脚本）：

```js
function encode(str) {
  if (str && /^[0-9A-Za-z]{32}$/.test(str)) return str;   // 已是32位字母数字 → 原样透传
  if (str.length >= 24) { /* 报"密码太长"并中止 */ }
  var p = '';
  for (var i = 0; i < 4; i++)
    p += _0x345c[78][Math.floor(Math.random() * 61)];      // 4位随机盐，字母表前61位 = A-Za-z0-8（注意不含'9'）
  return _0x5e74e9(p + str);                               // 加密(盐+密码)
}
```

`_0x5e74e9` 定义在 `assets/js/crypto.js`（CryptoJS 的混淆版）：

```js
_0x5e74e9 = function (text) {
  var key  = CryptoJS.enc.Utf8.parse('5a3b9f207411a8ed');   // 固定密钥
  var iv   = CryptoJS.enc.Utf8.parse('');                   // 空 IV（对象仍为真值 → IV 分支会执行，相当于 8 次预热迭代）
  var cfg  = { iv: iv, mode: CryptoJS.mode.ECB, padding: CryptoJS.pad.ZeroPadding };
  return CryptoJS.VDX.encrypt(text, key, cfg).ciphertext.toString();  // VDX = Rabbit 流密码（改名），hex 输出
};
```

- 密码学身份：`_X/_C` 状态、`g()` 平方混淆、常量 `0x4d34d34d…`、`blockSize=16字节` —— 就是 **CryptoJS 的 Rabbit**（被改名为 VDX）。
- 服务端用同一固定密钥**解密** `pass` 得到 `盐+明文密码` 再比对，所以盐是随机的也能验证。
- c.js 里的 `basePass` 就是作者用该算法**预先生成好的 32 位密文**（已脱敏，不入库），命中"32位透传"分支，所以 c.js 一直能用。
- APP 的错误：用户输入明文密码后走 `BCryptHash(MD5)`，产生的是 32 位小写 hex，也会命中"透传"分支原样发出 —— 但那不是密文，服务端解不开 → 认证失败。

用门户原版 crypto.js 跑出的参考向量（Node 里直接执行原文件，零转写误差）：

| 盐 | 输入 | 输出（hex） |
|----|------|-------------|
| Wxyz | abc | c4e0681071498e64cb0cf52cbff7bd0a |
| AbCd | 123456 | 681934acf38f62380f05cfa2b2e2e771 |
| Wxyz | abcd测试 | 68dea07f8750f16ba0a300dd59bf6a15 |
| AbCd | abcd测试123 | 4ee8c0c48f4f1495dde83001ea433becc98e2e6fb88c6b884d951191d144d958 |
| Wxyz | abcd测试12345678 | 84d99c2fd819ef61cd8c1763d42ff03ca8410548d0a7537471e993416131aecf |
| Zz9+ | a | fbd31191bab3014d442577ea1ec43186 |
| QQQQ | p@ss w0rd!# | 574d622262a814440a5d5b347113321d |
| Wxyz | 0000000000000000 | 1d74339b13b11dacc13efa199efd238327efab431080a49fa0e34c0085bb5a45 |
| Wxyz | （空） | c7804a2d42381765585ce90aaae01058 |

> 若将来有人坚持在 Rust 侧实现（不推荐），可以用上表做确定性测试：Rabbit(key=5a3b9f207411a8ed, ECB, ZeroPadding)，空 IV 等效于**共 8 次**预热迭代（先 4 次 → `C[i]^=X[(i+4)&7]` → 再 4 次）；填充规则 `pad = 16 - (len % 16)`（整块时补整块，len=0 补 16）。

### 3. 门户页面元素（模拟用户所需）

来自 `tp/school/js/index.js`：

- 用户名输入框：`#user` / `.account [name="user"]`
- 密码输入框：`#pass` / `.account [name="pass"]`（页面会自己回填 localStorage 里的旧值，模拟时直接覆盖 `value` 即可，jQuery 读取不依赖 input 事件）
- 登录按钮：`.account .submit .btn`（第 909 行绑定的 click 读取两个输入框并调 `portal_login`）
- 错误/提示消息容器：`.msgbox-content`（`showmsg()` 写入）
- 运营商/路由选择由页面配置默认值决定，点击默认按钮即可（比 c.js 硬编码 `pool=liantong` 更符合页面行为）
- `ret` 语义：`0`=成功（需补发 ack_auth）；`3/121/122` 页面按成功处理；`4`=账号或密码不正确

---

## 推荐实现方案（模拟用户，已确认）

不重写协议、不重写加密。`authenticate()` 改为：

1. 销毁旧的隐藏窗口（label 如 `"portal"`），用 `WebviewWindowBuilder::new(app, "portal", WebviewUrl::External(PORTAL_HOME))` + `visible(false)` 创建；
2. `on_page_load(Finished)` 时 `window.eval()` 注入脚本（凭据经 `serde_json::to_string` 生成安全的 JS 字符串字面量嵌入）：

```js
(function () {
  if (window.__ezconnect) return;
  window.__ezconnect = true;
  var user = /* JSON 字符串 */ "…", pass = "…";
  var deadline = Date.now() + 15000;
  var timer = setInterval(function () {
    var u = document.querySelector('#user, .account [name="user"]');
    var p = document.querySelector('#pass, .account [name="pass"]');
    var b = document.querySelector('.account .submit .btn');
    if (!u || !p || !b) {
      if (Date.now() > deadline) { clearInterval(timer); document.title = 'EZCONNECT_ERR:未找到门户登录表单'; }
      return;
    }
    clearInterval(timer);
    u.value = user; p.value = pass; b.click();
    deadline = Date.now() + 20000;
    var poll = setInterval(function () {
      var box = document.querySelector('.msgbox-content');
      var text = box ? box.textContent.trim() : '';
      if (text && /不正确|失败|错误|太长/.test(text)) {
        clearInterval(poll); document.title = 'EZCONNECT_ERR:' + text;
      } else if (Date.now() > deadline) { clearInterval(poll); }
    }, 300);
  }, 200);
})();
```

3. Rust 侧循环（每 400ms）：先看 `window.title()` 是否带 `EZCONNECT_ERR:` 前缀（拿到门户的原始错误文案），再跑 `Portal::online()`（generate_204 探测，现有逻辑）确认联网；总超时 ~25s；
4. 结束后 `window.destroy()`；错误信息直接透传给状态卡片（`set_status(app, "error", "认证失败", message)`，需要把 `authenticate` 返回类型改为 `Result<(), String>`）。

要点/坑位：

- 隐藏窗口（`visible(false)`）不影响 WebView2 执行页面 JS；
- **页面标题不会自动成为窗口标题**：必须用 builder 的 `.on_document_title_changed(|w, t| w.set_title(&t))` 同步，否则 `document.title` 错误回传通道读不到（已落地在 `src/portal.rs`）；
- `eval` 注入脚本要幂等（`window.__ezconnect` 标记），因为登录成功跳转 succ_url 会再次触发 `Finished`；
- 注入脚本只注入一次（`Arc<Mutex<Option<String>>>` + `take()`），防止二次导航后重复点击登录；
- 成功后页面可能跳转，`title()` 不会再有错误前缀 → 判定以 `online()` 204 为准；
- 该窗口不需要 capabilities 权限（外部页面不调 Tauri API，Rust 侧 `eval` 不受 ACL 约束）；
- **ISP 选择**：学校配置启用了 `isplogin`，登录页有 `#pool` 下拉（选项由 `api/pool.php` 异步加载）。脚本按应用里的运营商设置（联通 `liantong` / 移动 `cmcc`）等待选项就绪、选中匹配项（值或文本匹配）再点登录 —— 页面此时会直接带 `pool/isp_id/pxyacct` 提交，与 c.js 的请求一致，并跳过 `getacct` 查询；
- **代拨账号兜底**：若账号配置了代拨账号，页面会显示 `.pxyacct` 列表、需要第二次点击。脚本在它可见（`offsetParent !== null`）时等待 3.2 秒（页面 `isallow()` 有 3 秒防抖）后点击「跳过直接登陆/接入此网」；
- monitor 每 120s 的自动重连同样走这条路，每次创建/销毁窗口的代价可接受。

## 顺带的代码清理（实现时一并做）

- `src/platform.rs`：删除 `portal_password`（连同 `BCryptHash`、`BCRYPT_MD5_ALG_HANDLE` 导入）及其测试 —— 密码以明文填进页面表单，与手动登录一致；
- `src/portal.rs`：删除手搓协议部分（LOGIN_URL/STATUS_URL/post/cookie 拼接/`response_body`/`PortalStatus`），只保留 `online()` 探测；新增窗口注入逻辑；
- `Cargo.toml`：删除 `cookie`、`flate2`（不再解析 JSON/解压响应）；reqwest 仅为探测保留；
- `main.rs::check_network`：`portal.authenticate(&app, &credentials)`，错误文案用门户返回的消息。

## 已知但未改的小问题（备忘）

- 开机自启（`--autostart`）时 `setup()` 仍会无条件 `show_window()`，只有"二次启动"分支尊重该参数 → 冷启动会弹窗，如需"自启后静默到托盘"要在 `setup()` 里跳过 `show_window`；
- `check_network` 里"30 秒后重试，还可重试 N 次"与 `run_checks` 的重试计数语义核对过，无差一错误；
- UI（app.js/index.html/style.css）状态同步、忙态按钮禁用、事件 revision 去重均核对无误。

## 验证限制

按用户要求，认证流程**不能再用真实网关发包验证**（在已认证 IP 上试登录会踢断网络）。落地后的验证方式：

1. `cargo check / clippy / cargo test`（可把上表向量做成纯函数测试，若保留 Rust 端加密的话）；
2. 人工验证：断开校园网（或切换到未认证状态）后点「连接」，观察状态卡片走 完 检测网络 → 正在认证 → 已联网；
3. 输错密码验证错误文案透传（"您的手机号或宽带帐号不正确！请检查后再试！"）。

调查期间新增的临时文件（ui/crypto.js、ui/encode.js，属于"前端带 crypto.js"的备选方案）已删除，当前仓库除本文档外无其他改动。

# AIStatus+ 运维手册

一份把四个组件的部署/配置/使用/排错都串起来的参考。

## 架构

```
每台电脑: AIStatus+ 桌面端 ──push(HTTPS,推送token)──▶ 云中转 relay ──┬─▶ 网页看板(域名首页)
  抓本机 Claude/Codex/Cursor 状态                (你的VPS/宝塔)        └─▶ ESP32 外接屏幕(读token)
```

- **桌面端**：每台电脑装一个，抓本机 AI 状态，推给中转。
- **中转 relay**：跑在 VPS(宝塔)，域名 `aistatusplus.whereismytoken.com`。汇聚所有电脑，供看板/屏幕读。
- **网页看板**：中转直接托管在域名首页，浏览器登录看。
- **ESP32 固件**：读中转，硬件屏显示。

## 密钥（两类）

- **access_token**：管理/查看密钥。看板登录、读聚合、管理设备令牌、ESP32 读取，都用它。设在 relay 的 `config.local.php`。
- **每台电脑的推送 token**：在看板「管理」里为每台电脑生成，填进那台桌面端的「令牌」。可单独吊销。

---

## 全流程（从零到看到所有电脑）

1. **部署中转**（一次性，见下「中转部署」）→ 设 access_token → `curl 域名/api/ping` 通。
2. **打开看板**：浏览器开域名 → 输 access_token 登录 → 看到空引导卡。
3. **每台电脑**：装桌面端 → 看板「管理」生成一个令牌 → 桌面端设置「云聚合」填：中转地址=域名、令牌=刚生成的、本机名随意。
4. 几秒后该电脑出现在看板。重复 3 加更多电脑。
5. **ESP32**：`user_config.h` 填域名 summary 地址 + access_token → 烧录 → 屏幕显示所有电脑。

---

## 组件：中转 relay（宝塔部署）

代码在 `relay/php/`（`index.php` + `config.php` + `board.html`）。

1. DNS：子域 A 记录 → VPS IP。
2. 宝塔 → 网站 → 添加站点（域名、PHP≥7.4）。
3. 上传 `index.php`/`config.php`/`board.html` 到**站点根目录**（改了 board.html 记得重传）。
4. 复制 `config.local.php.example` → `config.local.php`，设 `access_token` 为长随机串。
5. **伪静态**（站点→设置→伪静态，两条都要）：
   ```nginx
   location ~ ^/data/ { deny all; return 404; }
   location / { try_files $uri $uri/ /index.php?$query_string; }
   ```
6. SSL：Let's Encrypt 一键 + 强制 HTTPS。
7. 验证：`curl https://域名/api/ping` → `{"ok":true,...,"secure":true}`。

数据存站点内 `data/`（nodes.json/tokens.json），靠上面 deny 规则挡住不被下载。

## 组件：桌面端 AIStatus+

- 安装包在 `desktop/src-tauri/target/release/bundle/nsis/`。装前托盘退出旧实例。
- 本地服务端口 **7811**（被占自动退让）。hook 用 `--hook *-plus` 子命令，与开源版共存。
- 设置「云聚合」：中转地址 / 令牌 / 本机名。留空=不推送。
- 抓取：Claude(hook)、Cursor(进程+hook)、Codex(rollout 日志)。

## 组件：网页看板

- 中转在域名首页 serve。登录后：主界面（设备卡）/ 管理（生成·复制·删令牌、删节点）/ 折叠·完整 / 退出。
- 令牌走 `X-Token` 头，接口全 `no-store` 不缓存。

## 组件：ESP32 固件

- 源码 `firmware/aistatus_plus_display/`。复制 `user_config.example.h`→`user_config.h`，填 WiFi + RELAY_URL(域名/api/nodes/summary) + RELAY_TOKEN(access_token)。
- Arduino IDE：ESP32S3 Dev Module / Flash 16MB / 分区≥3MB APP / OPI PSRAM；库 LovyanGFX + ArduinoJson≥7。
- 按键：K1/K2 滚 · K3 回顶 · K4 折叠/完整。rotation=0。

---

## 排错（我们踩过的坑）

| 症状 | 原因 / 解决 |
|---|---|
| 桌面端"检测不到工具" | 端口被占且静默失败。已改端口自愈(7811→备用)。别用 PromLight 的 7800/47800 |
| 域名 `/api/*` 404 | 伪静态没配。加上面两条 location |
| 登录后"Unexpected token '<'" | PHP warning 混进 JSON。已修：数据目录挪进站点内(open_basedir) + display_errors off + no-store |
| 换了代码浏览器还旧 | API 已发 `Cache-Control: no-store` + 看板 URL 带时间戳。仍旧就 Ctrl+F5 一次 |
| Cursor 显示在线但无任务 | Cursor 升级改了 hook 载荷。用 `AISP_HOOK_LOG` 抓真实载荷再修，见 `docs/cursor-hook-capture.md` |

---

## 已知待办 / 未来增强

- **Cursor 解析**：等抓到真实 hook 载荷后改 `build_cursor_event`。
- **ESP32 只读令牌**：现在设备用 access_token（含管理权限）。将来加一个 view-only token 给设备更安全。
- **固件局域网兜底**：现为云优先-only；断网只显示离线。可加 UDP 发现桌面端直连（degraded 单机视图）。
- **Web 看板部署**：改了 `web/board.html` 后需重新拷进 `relay/php/board.html` 再上传。

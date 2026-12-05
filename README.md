# AIStatus+

**当前版本 1.1.41**

AIStatus+ 是一个 AI 编程工具状态板。桌面悬浮窗可以同时显示 Claude Code、ChatGPT（Work / Codex）和 Grok Build 的任务进度、等待确认、错误和配额。几台电脑同时跑任务时，可以用网页看板或 ESP32 外接屏一起看。

1.1.41 将 Cursor 项更新为 Grok Build，接入新版终端的任务事件和账单日志，沿用已有的 Cursor 用量历史。

## 界面预览

| 桌面完整视图 | 网页看板 |
| --- | --- |
| ![AIStatus+ 1.1.41 桌面完整视图](docs/screenshots/desktop-full-1.1.41.png) | ![AIStatus+ 1.1.41 网页看板](docs/screenshots/web-board-1.1.41.png) |

截图使用演示数据。

## 能看到什么

- **任务状态**。按工具显示正在运行、等待确认、失败和刚完成的任务。有可用数据时会显示活动、用时与 Token。
- **配额和重置时间**。展示账户实际返回的用量窗口、剩余比例和重置时间。账户提供余额或重置卡时，完整视图也会显示。
- **日/月用量**。桌面端保存按工具统计的用量，网页看板可查看同步后的用量趋势和模型拆分。
- **桌面显示**。支持普通、简洁和完整三种视图，也可以在设置中切换 HUD。语言、主题、透明度和开机自启可在托盘或菜单栏设置。

## 安装与启动

GitHub 当前提供源码。Windows x64 安装包已完成构建和安装验证，可以按下方命令在本机生成。

构建需要 Git、Node.js 22.12 或更新版本、Rust 和本机的 Tauri 2 构建环境。Windows 需要 MSVC C++ 构建工具与 WebView2，macOS 需要 Xcode 命令行工具。[Tauri 2 环境要求](https://v2.tauri.app/start/prerequisites/)

在终端获取源码并安装项目依赖。

```sh
git clone https://github.com/teman2050/aistatusplus.git
cd aistatusplus/desktop
npm ci
```

| 系统 | 在 `desktop/` 中执行 | 构建产物 |
| --- | --- | --- |
| Windows x64 | `npm run tauri -- build --bundles nsis` | `src-tauri/target/release/bundle/nsis/` 中的安装程序 |
| macOS | `npm run tauri -- build --bundles dmg` | `src-tauri/target/release/bundle/dmg/` 中的 DMG |

安装并打开 AIStatus+，再启动平时使用的 AI 工具。通过 Windows 托盘或 macOS 菜单栏进入设置，检查对应工具的自动接入开关。点击经典悬浮窗标题或双击悬浮窗，可轮换普通、简洁和完整视图。

## 工具接入和用量来源

| 工具 | 任务状态 | 用量与配额 |
| --- | --- | --- |
| Claude Code | 本机 hooks 和会话日志 | Status Line 可提供会话与周配额，也可通过浏览器同步已登录账号的用量。[Claude 额度同步](desktop/adapters/claude-code/Claude额度同步-安装说明.md) |
| ChatGPT（Work / Codex） | 本机 Codex 会话日志和通知 | 从已登录的 ChatGPT 页面补充账户配额和余额。本机已安装且登录 Codex 时，也可读取接口返回的重置卡。[ChatGPT 用量同步](desktop/adapters/chatgpt/ChatGPT用量同步-安装说明.md) |
| Grok Build（原 Cursor） | Agents Window 和 Terminal UI 兼容的 hooks | 读取 Terminal UI 写入 `~/.grok/logs/unified.jsonl` 的账期和预付余额。登录后可用 `/usage` 查看官方读数。旧 Cursor 月配额仍可通过对应脚本同步。[存量 Cursor 用量同步](desktop/adapters/cursor/Cursor用量同步-安装说明.md) |

配额取决于所用套餐及采集来源。尚无读数或已到期的窗口按未知处理。Token 台账用于看消耗，套餐剩余额度按账户采样显示。[配额来源与验证记录](docs/provider-plans-and-limits.md)

## 多电脑、网页和外接屏

只看本机时，中转令牌留空即可。桌面端的本机接口使用回环地址，默认从 7811 端口开始选择可用端口。

1. 在要汇总的电脑上运行 AIStatus+。使用与中转服务匹配的令牌，在设置的「云聚合（中转）」中填写本机名和令牌。
2. 打开桌面的完整视图，或登录中转服务的网页看板查看各台电脑。桌面发布版使用内置中转地址。自建中转时，可按部署文档配置服务，再从源码构建指向该服务的桌面端。[PHP 中转部署](relay/php/README.md)
3. 外接屏使用独立的 ESP32 读取汇总。为设备填写 Wi-Fi、汇总地址和令牌后再编译烧录。[4 英寸屏接线与烧录](firmware/aistatus_large_screen/README.md) · [小屏固件](firmware/aistatus_screen/)

桌面端在本机保存设置、Token 台账和最近的配额样本。配置云聚合后，桌面端通过 HTTPS 向所用中转发送设备名称、工具和任务摘要、用量及配额。浏览器脚本在已登录的页面读取用量，登录 Cookie 留在浏览器内。

## 开发与目录

在 `desktop/` 中运行 `npm run tauri -- dev` 可启动开发版。前端检查使用 `npm test` 和 `npm run build`，其中日期样例按 `TZ=Asia/Shanghai` 运行。Rust 测试使用 `cargo test --locked --manifest-path src-tauri/Cargo.toml`。

| 目录 | 内容 |
| --- | --- |
| [desktop/](desktop/) | Tauri 2、React 和 Rust 桌面端，以及各工具的适配器 |
| [relay/php/](relay/php/) | PHP 中转、网页看板和设备管理 |
| [firmware/](firmware/) | ESP32 外接屏固件、接线与配置样例 |
| [docs/](docs/) | 配额核对与发布验收记录 |

桌面端从原 AI STATUS 项目演进，许可文本保存在桌面目录。[AI STATUS](https://github.com/teman2050/ai-status) · [桌面端许可证](desktop/LICENSE)

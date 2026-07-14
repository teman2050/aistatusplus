# aistatusplus 闭源产品线 — 总体规划（草案 v0.2，2026-07-12）

> 本目录 `P:\AI\coding2026\aistatusplus` = **闭源产品完整体** = 闭源桌面端 + ESP32 硬件显示 + 云中转。
> **只做闭源，不再考虑开源 ai-status 的情况。**

## 进度快照（2026-07-14）
| 端 | 状态 |
|---|---|
| 桌面端 AIStatus+ | ✅ 打包成安装包（端口 7811 自愈、hook `-plus` 共存、设置里可填中转、加了 Cursor hook 抓取日志开关）。103 测试绿 |
| 云中转 relay | ✅ 强化版部署到 `aistatusplus.whereismytoken.com`（PHP+JSON，两类密钥鉴权、每台独立推送 token、设备管理、serve 看板）。修了 open_basedir/no-store/数据目录 |
| 网页看板 board.html | ✅ 重做：状态机（登录↔主界面不卡）、高对比字、空状态引导卡、令牌一键复制、退出。本地端到端验证 |
| 外接屏幕端固件 | ✅ 重写：读 `/api/nodes/summary`（HTTPS+token）、节点→工具→任务 faithful 渲染、折叠/完整、自动滚。**未编译，待烧录** |
| ⚠️ Cursor 抓取 | 升级后活动抓不到（显示在线但无任务）。诊断=hook 载荷格式变；已加 `AISP_HOOK_LOG` 抓取开关，待抓真实载荷再精确修。见 memory [[cursor-hook-capture]] |
| 待用户 | 部署新 board.html + 装新桌面端 + 抓 Cursor 载荷 + 烧固件 |


## 0. 决策记录（已拍板）

- **定位**：闭源产品完整体（桌面端 + 固件 + 硬件 + 云）。
- **桌面端起点**：**已从开源 ai-status 拷贝到 `desktop/`**（去掉 .git/node_modules/target/dist，干净起点）。从此独立演进，不再与开源同步。
- **对接演进路线**：**先局域网 → 之后经"我的域名"中转 → 汇聚我所有电脑的状态一起显示**。LAN 与云共用同一套数据模型，切换只是换部署位置，不重写。
- **固件现状**：用户贴的单文件 sketch 只是**测试代码，仅供参考技术路线**（LovyanGFX/轮询/JSON形态/按键），不是基线。正式固件待定。
- **硬件朝向**：硬件已物理 180° 翻转，屏幕 `setRotation(0)`（原为 2），今后默认此朝向。

## 1. 现实约束（必读）

1. **隔离硬约束**：绝不触碰 PromLight（`D:/PromLight`，端口 47800）的任何 hook 条目。
2. **凭据脱敏**：Wi-Fi 密码、云端 token 等放本地忽略文件（`user_config.h` 等，已 gitignore）。
3. **隐私提示（云阶段）**：状态文本含任务标题/workspace/文件名等，一旦经域名中转即离开本机上互联网。必须 TLS + 鉴权；是你自己的服务器/域名，属可接受，但心里有数。
4. **桌面端协作约定失效**：`desktop/AGENTS.md` 是开源双人协作约定，本闭源库不再适用（可后续清理/改写）。

## 2. 目录结构

```
P:\AI\coding2026\aistatusplus\
├─ PLAN.md
├─ desktop\        # 闭源桌面端（Tauri2 + React + Rust）✅ 已从开源拷入
├─ firmware\       # ESP32-S3 固件（当前仅参考测试代码）
├─ relay\          # 【待建】中转/聚合服务：LAN 本地跑 → 域名部署，同一套
├─ protocol\       # 【待建】正式对接协议（节点上报 + 聚合读取）
├─ hardware\       # BOM / 外壳 / 背光 / RGB / 蜂鸣器（后续）
├─ scripts\        # 防火墙、烧录、部署脚本
└─ docs\           # 内部文档、联调记录、发布 SOP
```

## 3. 桌面端现有 LAN 设备 API（地基，`desktop/src-tauri/src/device.rs`）

**真实桌面端已具备**（比测试固件的 mock 完整）：
- `GET /api/device/summary`（token 门控）→ `{ok, v, rev, net, tools:[{id,name,st,quota,tasks:[{st,txt,sub,ws,min,tok}]}]}`
- `GET /api/ping`；UDP `7789` 发现应答（设备从应答源地址学到电脑 IP，免写死）
- 状态映射：running→RUN, paused→PAUSE, error→ERR, done_event→DONE, 其余→WAIT；工具级 ERR>WAIT>PAUSE>RUN>DONE，无任务 IDLE
- `rev`：FNV 签名只含稳定字段 → 设备"rev 不变不刷屏"
- 服务端截断（txt≤40/ws≤16/quota≤12，≤6工具×6任务），固件保持 dumb
- 监听 `0.0.0.0:<port>`，默认关闭，配置项 `device_api` / `device_api_port` / `device_api_token`

> 正式对接以此 `/api/device/summary` 为准，**不是**测试固件那份 `/api/device-state`。

## 4. 目标架构：LAN → 域名中转，多电脑聚合

核心思路：引入**节点(node)=一台电脑**的概念。每台电脑的 `build_summary()` 就是一个节点的负载。**汇聚放在薄云端，不放设备端**；设备只做"云优先、本地兜底"的 failover（不做汇聚）。理由：设备端汇聚要维护节点清单、N 次串行 HTTP 阻塞 loop（会重现按键延迟）、小内存合并 N 份 JSON —— 都是坑。云端汇聚则设备永远只发一个请求。

```
             ┌────────── 每台电脑：闭源桌面端 desktop（node agent）──────────┐
   PC-A ─────┤ 本地聚合 AI 工具状态 → build_summary()                        │
   PC-B ─────┤ ①上报：PUT/POST 本节点 summary 到 你的域名/api/node/report   │
   PC-C ─────┤ ②保留直连：本机仍开 /api/device/summary（供设备本地兜底）     │
             └───────────────────────────────┬──────────────────────────────┘
                                              │ push (node_id/name/token)
                                              ▼
                        ┌──────── 薄云端 relay（你的域名, TLS）────────┐
                        │ 逻辑极少：按节点存最新一份 + TTL 判离线        │
                        │ GET /api/nodes/summary → {nodes:[...]} 拼好返回│
                        │ 可用小 serverless / 小二进制托管              │
                        └───────────────────┬──────────────────────────┘
                                            │ poll
                                   ┌────────┴─────────┐
                    主路(云优先)    │                  │  兜底(云失败→本地无线)
              GET 域名/api/nodes/summary          UDP 发现局域网电脑
              一次拿到所有电脑                     GET http://<电脑>/api/device/summary
                                   └────────┬─────────┘
                                            ▼
                                   ESP32 硬件显示 / Web 看板(可选)
```

**设备 failover（设备端唯一的"聪明"，非汇聚）：** 主路请求云端聚合；超时/断网/域名不可达则回落到局域网直连。断网兜底能看到几台见 §6-分叉。

**聚合数据模型（LAN/云一致）：**
```json
{
  "ok": true, "v": 2,
  "nodes": [
    {
      "id": "pc-a-uuid", "name": "PC-A", "online": true, "ts": 1752300000,
      "rev": "1a2b3c4d",
      "tools": [ /* 复用现有 build_summary 的 tools 数组，一字不改 */ ]
    }
  ]
}
```
- 单机 LAN = `nodes` 里只有一个节点，多机/云 = N 个 → **不用重写，只是节点数变化**
- `online` 由 relay 按上报 TTL 判定（超时即离线）
- 每节点保留自己的 `rev` → 设备可按节点做局部刷新

**身份与鉴权：**
- 节点：持久 `node_id`（uuid）+ 友好 `name`（默认 COMPUTERNAME，可改）+ token
- 云阶段：TLS + bearer token；节点注册/配对流程

## 5. 分阶段计划

### Phase A — 局域网单机（先做，验证闭源 fork）
- [x] A0 闭源 `desktop/` 在 Windows 可编译可测：cargo check 干净、cargo test 103 passed、tsc 干净、vite build 出 dist（2026-07-12）
- [x] A0.5 **改成独立产品 AIStatus+**（与开源版可共存同跑）：产品名/bundle id/cargo 包名、本地端口 7799→7800、hook 独立子命令 `--hook *-plus`（is_ours 只认自己那种，两者互不删除、事件都收）；cargo test 102 + tsc + vitest 17 全绿（2026-07-12）。见 §8
- [ ] A1 用现有 `/api/device/summary` 打通**单机** LAN 设备链路（验证闭源 fork 端到端 OK）
      - 因和开源版撞 7799 的问题已由 A0.5 解决，现在两者可同时跑
      - 桌面端设置里开"硬件显示端"（device_api）→ 记下实时局域网地址
      - 跑防火墙脚本 `desktop/scripts/add-device-firewall.ps1`（放行 TCP 7788 + UDP 7789）
      - 手机/浏览器访问 `http://<电脑LAN_IP>:7788/api/ping` 验证可达
      - 访问 `/api/device/summary?token=...` 看到真实状态 JSON
> 注：多电脑聚合发生在云阶段。LAN 直连在成品里主要作**断网兜底**路径。

### Phase B — 域名中转 + 多电脑聚合（"所有电脑一起看"在这里实现）
- [x] B3 **薄云端 relay**：接口设计/TTL 逻辑用 Rust 版（`relay/` Cargo）验证过（6 单测 + HTTP 冒烟）。**因 VPS 是宝塔 → 正式实现改 PHP+JSON 文件**（`relay/php/`：`index.php` 前端控制器 + flock JSON 存储 + token 门控 + TTL 判离线 + 剪枝；数据文件默认站点根之外防泄露；含宝塔部署 README + 伪静态规则）。**本机无 PHP/Docker，未执行验证，待部署时验**（2026-07-12）。Rust 版留作参考
- [x] B1 节点身份：`config.rs` 加 `node_id`（首次运行生成并持久化，基于 time+pid+hostname，无需 RNG 依赖）+ `node_name`（默认电脑名，可改）
- [x] B2 桌面端「上报客户端」`relay_client.rs`：后台线程每 5s POST 到 `<relay_url>/api/node/report`（ureq/rustls HTTPS，`X-Token`）。默认关。**推送的是原始快照 `{id,name,network,tools,tasks}`（= 前端消费的 ToolView/TaskView），不是 build_summary 压缩版** → 看板/固件套用桌面同一套渲染逻辑
- [x] B2b relay 透传：`build_nodes` 原样透传 body + 注入 id/online/ts；看板/设备拿到与前端一致的数据
- [x] B6 **Web 看板** `web/board.html`：轮询 `/api/nodes/summary`，渲染 节点→工具→任务 三层，状态配色+在线判定。本地 relay 在 `/` 直接 serve 它（同源无跨域）。**本机模拟 3 台电脑跑通、浏览器可见**（2026-07-12）
- [~] B2.5 本地端到端：已用**模拟节点**（curl POST）跑通 relay+看板；**真桌面端 app 推送**尚未 live（需运行 app，会写 -plus hook，需你授权）
- [ ] B2.6 桌面端设置 UI：设置面板加 relay 地址/token/节点名（否则只能手改 config.json）
- [ ] B4 设备/Web **云优先**读 `/api/nodes/summary`；失败**回落**局域网直连（§4 failover）— 属外挂屏幕端(Phase C)
- [ ] B5 部署到 `aistatusplus.whereismytoken.com`（宝塔，最后做）

### 桌面端打包
- [x] `npm run tauri build` 产出安装包：`AIStatus+_1.0.20_x64-setup.exe`(NSIS) + `.msi`，在 `desktop/src-tauri/target/release/bundle/`
- [x] **修端口踩坑**：7800 与 PromLight 冲突 → 改 7811（三处：lib.rs/hook_client/datasource）
- [x] **端口自愈**：`server::start` 改成在候选列表 `[7811,7813,7817,7825,7838]` 里取第一个空闲端口并返回；写进 `<config_dir>/api_port`；前端 `get_api_port` 命令查、hook client 读文件 → 端口被占也不再静默变"空板"
- [x] **设置 UI**：设置面板加「云聚合」区（本机名/中转地址/令牌 文本框 → 写 config），装完即可在 app 内指向 relay。relay_client 实时读 config 生效
- [ ] 待用户装新版验证：状态检测正常 + 设置里填中转地址后能推送

### Phase C — 外挂屏幕端（正式固件）
- [x] **功能已确认**（纯展示）：**三级缩进树** = 设备 → AI 工具(如 Claude/Codex，自己一行) → 该工具的任务们（逐条，缩进）。设备以下（工具+任务）与桌面 AI status(ToolSection/TaskRow) 一致。滚动式一屏连续。
  - **完整**模式：设备/工具/任务(带 workspace·活动·tokens·用时)；**折叠**模式：设备/工具(任务收起，显示"N 任务"+聚合状态)，工具仍独立一行不与任务合并
  - **K4 切折叠/完整**；默认自动轮滚，K1/K2 手动、闲置6s 恢复自动，K3 回顶
- [x] 固件 `firmware/aistatus_plus_display/`（单文件，LGFX/按键基座 + rotation 0 + efontCN_16 中文）：扁平项列表渲染、两模式、自动/手动滚；读 relay `/api/nodes/summary` 云优先 → 失败 UDP 发现回落 `/api/device/summary`；RELAY_URL 支持 http/https；变化才刷屏。**未编译，待你烧录报错回来修**（2026-07-12）
- [x] Web 看板 `web/board.html` 已对齐同一扁平/双模式设计（可测预览，浏览器已验证两模式）
- [ ] 实机联调：填 user_config.h（RELAY_URL 指本地 relay `http://<PC_IP>:7810/...`）→ 烧录 → 看界面
- [ ] 后续：桌面端设置 UI、RGB 灯/蜂鸣器、外壳、发布许可

## 6. 待你拍板的开放项

1. **relay 部署位置【已定】**：用户自有 VPS + 域名 **`aistatusplus.whereismytoken.com`**。
   拟定实现：Rust 小二进制（tiny_http，与桌面端同栈）+ Caddy 自动 TLS 反代到本地端口。
   待补（部署时）：VPS 的 OS、是否已有反代、DNS 控制权。
2. **【已定 = A】断网兜底只显示 ESP32 能直连到的那台/几台，设备零汇聚**（B 完整版随时可加，云/本地同一份 relay 代码）。
3. **传输**：桌面端→云端定时 push（采纳）；设备→云端先 poll 保持固件 dumb，将来再看 SSE/WebSocket。
4. **起步顺序确认**：先做 A0（让闭源 fork 跑起来）对吗？

## 7. 验收基线

- 桌面端：`cargo test` + `npx vitest run` + `npx tsc --noEmit` + `npm run build` 全绿
- relay：单元测试 + 本地端到端（多节点上报 → 聚合读取 → 离线判定）
- 不跑真实 AI 会话烧 API，用样例 JSON / 模拟数据

## 8. 独立产品身份（AIStatus+，已改造）

与开源 AI STATUS 的区别，让两者可**同机共存同跑**：

| 项 | 开源 AI STATUS | 闭源 AIStatus+ |
|---|---|---|
| 产品名 / 窗口 | AI STATUS | **AIStatus+** |
| bundle id | com.aistatus.app | **com.aistatusplus.app** |
| cargo 包 / lib | agent-status-board / agent_status_board_lib | **aistatusplus / aistatusplus_lib** |
| npm name | agent-status-board | **aistatusplus** |
| 本地回环服务 | 127.0.0.1:**7799** | 127.0.0.1:**7811**（原选 7800 与 PromLight 撞，已改）|
| hook 子命令 | `--hook claude/codex/cursor` | `--hook claude-plus/codex-plus/cursor-plus` |
| 设备 API 端口 | 7788 + UDP 7789 | 暂同（默认关，一般不同时开；将来再分化） |

**hook 共存机制**：各 hook 管理器的 `is_ours` 只认自己的 `-plus` 子命令，`retain(!is_ours)` 不会删对方条目；`main.rs` 把 `-plus` 后缀剥掉再分发。Claude/Cursor 是追加列表→两条并存、事件都触发。Codex 单槽位→闭源把开源的 `--hook codex` 当外部 notifier **chain** 进去（两者都收）。已加共存单测覆盖三者。

**Codex 边缘情况**（记录）：两 exe 都在时稳定；若闭源 exe 被删而开源仍在，开源侧 `is_ours` 会把闭源留下的 `--hook codex-plus --chain ... --hook codex` 误判为自己并可能自链一次——非致命、卸载期边缘，开源侧代码我们不改。

**PromLight 隔离**：命令完全不同（`python3 D:/PromLight/agent_hook.py`），三处 `is_ours` 都不会碰它；cursor_hooks 测试已含 PromLight 条目存活断言。

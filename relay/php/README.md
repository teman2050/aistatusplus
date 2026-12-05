# AIStatus+ Relay (PHP) — 宝塔部署

云中转 + 网页看板 + 设备管理。纯 PHP + JSON 文件（flock），无需数据库。逻辑与已验证的 Rust 版一致。

升级顺序：先覆盖服务端 `index.php`，确认 `/api/ping` 正常后，再升级桌面端。旧版中转不支持同一个令牌同时上报和读取。

## 文件

- `index.php` 前端控制器（所有路由）
- `config.php` 默认配置；`config.local.php`（你建，填 access_token，已 gitignore）
- `board.html` 网页看板（域名首页）
- `data/quota-facts-YYYY-MM.json` 服务端配额事实历史（自动生成，按月分片）

## 服务端配额记录

桌面端上报的额度窗口、独立模型限制、用量余额、当前可用重置次数、累计获得重置次数及其变化，以及当前额度阻断提示，会保存到 `data/quota-facts-YYYY-MM.json`。

- 只记录客户端实际上报的白名单字段；缺失窗口不补零。
- 服务商原始 `total_earned_count` 保存为 `reset_credits_total_earned`，这是累计获得重置次数的主要事实，不从到期时间或当前余额反推。
- 服务商返回的 `0` 次可用重置是有效事实，会如实保留；首次看到标为 `observed`。
- 可用数上升记录为 `increased`，下降记录为 `decreased`，同时保存前值、后值和差值；下降不擅自解释为“已使用”。
- 重置卡只保存服务商到期时间；未返回获得时间时显示未知，历史倒推值不再展示。
- 额度到期时间变化时记录“窗口变化”，保存旧窗口最高已用、新窗口首次已用、新旧到期时间、服务端观测时间和来源电脑；准确重置时刻未知。例如先后观测到 40% 和 0%，网页显示 `40% → 0%`，不把观测时间当作实际重置时间。
- 独立限制保存为 `additional_limits`；网页只展示一小时内的最新采样。各池不求和，也不由 Token 和使用率反推套餐总额度。
- 到期时间没有变化、但已用量一次下降至少 5 个百分点时只生成“疑似重置”，不会冒充确认事件。
- ChatGPT 正常和 Spark 窗口分别保存、分别显示；协议继续使用 `h5 / week` 兼容字段，单次上报缺少其中一个窗口时不会清空另一个窗口。
- 事实内容没有变化时不重复追加；发生变化时保留新的带服务器接收时间的快照。
- 该历史独立于 `nodes.json`，不会因为节点离线或节点快照过期清理而丢失。
- 不记录 cookie、对话、提示词、任务正文或其他未知字段。数据目录仍必须禁止公网直接访问。

## 鉴权

- **中转令牌**：就是 `config.local.php` 里的 `access_token`。桌面上报、读取汇总、网页看板都使用这一项。
- 旧版生成的设备 token 仍兼容节点上报和汇总读取；同一个设备 token 再次上报时会替换旧节点、沿用历史台账，并以最新设备名显示。
- 公共 `access_token` 可以供多台电脑共用，因此不会把它本身当作单台设备的身份。

## 端点

| 方法 | 路径 | 鉴权 |
|---|---|---|
| GET | `/` | 无（看板页面本身；数据仍需 token）|
| GET | `/api/ping` | 无 |
| POST | `/api/node/report` | 中转令牌 |
| GET | `/api/nodes/summary` | 中转令牌 |
| GET | `/api/quota/reset-history` | access_token |
| GET/POST | `/api/admin/tokens` | access_token（列/建）|
| POST | `/api/admin/tokens/delete` | access_token |
| POST | `/api/node/delete` | access_token |

## 宝塔部署步骤

1. **DNS**：`aistatusplus.whereismytoken.com` A 记录 → VPS 公网 IP。
2. **建站点**：宝塔 → 网站 → 添加站点，域名填该子域，PHP ≥ 7.4。
3. **上传**：把本目录的 `index.php`、`config.php`、`board.html` 传到站点根目录。
4. **配置**：复制 `config.local.php.example` → `config.local.php`，把 `access_token` 设成一个只有你知道的长随机串。
5. **数据目录**：默认在站点内 `data/`（因为宝塔 open_basedir 只允许站点目录+/tmp）。首次上报自动创建，属主已是 www 一般可写。**必须靠下面伪静态的 deny 规则挡住它，否则 tokens.json 会被公网下载。**
6. **伪静态**（关键，两条都要）：宝塔 → 站点 → 设置 → 伪静态，粘贴：
   ```nginx
   location ~ ^/data/ { deny all; return 404; }
   location / {
       try_files $uri $uri/ /index.php?$query_string;
   }
   ```
7. **HTTPS**：宝塔 → 站点 → SSL → Let's Encrypt 一键签发 + 强制 HTTPS。
8. **验证**：
   ```
   curl https://aistatusplus.whereismytoken.com/api/ping
   # {"ok":true,"app":"aistatusplus-relay","v":2,"secure":true}
   curl "https://aistatusplus.whereismytoken.com/api/nodes/summary"
   # {"ok":false,"error":"unauthorized"}   ← 没带 access token，正常
   ```

## 部署后怎么用

1. 浏览器打开 `https://aistatusplus.whereismytoken.com`，使用 `access_token` 登录。
2. 每台电脑的 AIStatus+ 设置「云聚合」区只填：
   - 本机名
   - 中转令牌（同一个 `access_token`）
3. 中转地址已经内置，不需要填写。看板会汇总所有电脑。

## 安全须知

- 中转令牌可以读写所有节点状态，不能泄露；数据目录别放进 web 可访问目录（默认已在站点根外）。
- 若把数据目录改到站点内，务必在伪静态加 `location ~ ^/aisp-relay-data/ { return 404; }`。
- 更新看板：改了 `web/board.html` 后重新把它拷成 `relay/php/board.html` 再上传。

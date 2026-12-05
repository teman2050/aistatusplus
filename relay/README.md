# relay/

AIStatus+ 云中转（聚合各电脑状态供设备/网页读取）。

升级顺序：先部署新的 `php/index.php`，确认服务正常后，再升级桌面端。旧中转不支持同一令牌同时上报和读取。

- **`php/`** — **部署目标**。PHP + JSON 文件实现，宝塔友好。见 `php/README.md`。
- **`Cargo.toml` / `src/`** — Rust 版（tiny_http），仅作**本地参考/备用**。当初用它验证接口设计与 TTL 逻辑；因 VPS 是宝塔（PHP 栈），正式部署走 `php/`，不部署 Rust 版。

两者接口与数据模型一致：
- `GET /api/ping`
- `POST /api/node/report`（统一中转令牌，body = 本节点 summary + `id`/`name`）
- `GET /api/nodes/summary`（同一个中转令牌）→ `{ok, v, nodes:[{id,name,online,ts,rev,net,tools}]}`

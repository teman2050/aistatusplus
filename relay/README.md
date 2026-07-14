# relay/

AIStatus+ 云中转（聚合各电脑状态供设备/网页读取）。

- **`php/`** — **部署目标**。PHP + JSON 文件实现，宝塔友好。见 `php/README.md`。
- **`Cargo.toml` / `src/`** — Rust 版（tiny_http），仅作**本地参考/备用**。当初用它验证接口设计与 TTL 逻辑；因 VPS 是宝塔（PHP 栈），正式部署走 `php/`，不部署 Rust 版。

两者接口与数据模型一致：
- `GET /api/ping`
- `POST /api/node/report`（token 门控，body = 本节点 summary + `id`/`name`）
- `GET /api/nodes/summary` → `{ok, v, nodes:[{id,name,online,ts,rev,net,tools}]}`

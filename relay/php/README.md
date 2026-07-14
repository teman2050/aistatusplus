# AIStatus+ Relay (PHP) — 宝塔部署

云中转 + 网页看板 + 设备管理。纯 PHP + JSON 文件（flock），无需数据库。逻辑与已验证的 Rust 版一致。

## 文件

- `index.php` 前端控制器（所有路由）
- `config.php` 默认配置；`config.local.php`（你建，填 access_token，已 gitignore）
- `board.html` 网页看板（域名首页）

## 鉴权

- **access_token**：管理/查看密钥。打开看板、读聚合、管理设备令牌都要它。在 `config.local.php` 设。
- **每台电脑的推送 token**：登录看板 →「管理」→ 生成，填进那台电脑 AIStatus+ 的「令牌」。可单独吊销。

## 端点

| 方法 | 路径 | 鉴权 |
|---|---|---|
| GET | `/` | 无（看板页面本身；数据仍需 token）|
| GET | `/api/ping` | 无 |
| POST | `/api/node/report` | 推送 token |
| GET | `/api/nodes/summary` | access_token |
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

1. 浏览器打开 `https://aistatusplus.whereismytoken.com` → 输入 access_token 登录。
2. 右上「管理」→ 输设备名（如"书房台式机"）→ 生成令牌 → 复制。
3. 那台电脑的 AIStatus+ 设置「云聚合」区：
   - 中转地址：`https://aistatusplus.whereismytoken.com`
   - 令牌：刚复制的推送 token
   - 本机名：随意
4. 每台电脑重复 2-3（各自一个令牌）。看板上就会出现所有电脑。

## 安全须知

- `access_token` 和每台推送 token 都别泄露；数据目录别放进 web 可访问目录（默认已在站点根外）。
- 若把数据目录改到站点内，务必在伪静态加 `location ~ ^/aisp-relay-data/ { return 404; }`。
- 更新看板：改了 `web/board.html` 后重新把它拷成 `relay/php/board.html` 再上传。

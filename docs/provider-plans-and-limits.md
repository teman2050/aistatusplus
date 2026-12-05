# Claude Code、ChatGPT 与 Grok Build 套餐和配额核对

本轮于 2026-12-05（Asia/Tokyo）复核官方公开资料。价格为官网标价，地区税费、移动端价格、合同条款及分批上线状态以账户结算和用量页为准。文中的既往采样和发布记录保留各自的验收日期。

## Claude / Claude Code

| 套餐 | 标价 | Claude Code 与限制 |
| --- | --- | --- |
| Free | $0 | 免费 Claude 聊天，Claude Code 属于付费订阅功能 |
| Pro | $20/月，年付 $200 | 含 Claude Code、5 小时窗口和全模型周窗口 |
| Max | $100/月 | 5 小时和每周容量均为 Pro 的 5 倍 |
| Ultra | $200/月 | 每周容量为 Pro 的 10 倍，已验证账户无 5 小时窗口 |
| Team Standard | 月付 $25/人，年付折合 $20/人/月 | 5 小时容量为 Pro 的 1.25 倍，另有全模型周窗口 |
| Team Premium | 月付 $125/人，年付折合 $100/人/月 | 5 小时容量为 Pro 的 6.25 倍，另有全模型周窗口 |
| Enterprise | 官网自助方案年付折合 $20/席位/月，20 席起，另按用量计费 | 管理员可设消费限制，实际计费遵循合同 |
| Education | 联系销售 | 不推定统一公开额度 |

旧 Max 20x 自动迁移至同价的 Ultra，容量和窗口按 Ultra 新规则计算。Team 支持 2–150 席，可混合 Standard 和 Premium。[Claude 价格](https://claude.com/pricing) · [Max](https://support.claude.com/en/articles/11049741-what-is-the-max-plan) · [Ultra](https://support.claude.com/en/articles/17728952-what-is-the-ultra-plan) · [Team](https://support.claude.com/en/articles/9266767-what-is-the-team-plan)

Pro、Max 和 Ultra 的 Claude 与 Claude Code（含 IDE 扩展）共享订阅额度。在 Grok Build 中使用 Claude Code 扩展时，耗用及计费取决于 Claude Code 登录的订阅或 Console/API 账户。[Claude Code 订阅用量](https://support.claude.com/en/articles/11145838-use-claude-code-with-your-pro-max-or-ultra-plan)

周重置时刻由账户指定。全模型周窗口及模型专用窗口各以账户返回的量和重置时间为准。Max、Ultra 和适用的团队高级席位可以将全模型周用量的至多 50% 用于 Fable。Pro 和 Team Standard 常规使用 Fable 走 usage credits。[使用限制](https://support.claude.com/en/articles/11647753-how-do-usage-and-length-limits-work) · [Fable 用量](https://support.claude.com/en/articles/15424964-claude-fable-models-on-your-plan)

启用 usage credits 且有余额时，达到套餐限制后可按 API 费率继续。账户可能同时有订阅额度、买入或赠送的 usage credits，以及 Max、Ultra 和适用 Team 方案另附的每月 API credits。三者分别查看。[Usage credits](https://support.claude.com/en/articles/12429409-manage-usage-credits-for-paid-claude-plans)

Claude Code 的 status line 可返回 `rate_limits.five_hour` 和 `rate_limits.seven_day` 的已用百分比与重置时间。官方文档说明该字段在首个 API 响应以后才出现，各窗口都可能独立缺席。账户缺少 5 小时窗口时，仅展示取得的其他窗口。[Status line 字段](https://code.claude.com/docs/en/statusline#available-data)

## ChatGPT / Work / Codex

| 套餐 | 公开标价 | Work/Codex 使用口径 |
| --- | --- | --- |
| Free | $0/月 | 包含有限使用；不能推定固定 token 总额 |
| Go | 美国 $8/月 | 使用量和可用模型按账户显示 |
| Plus | $20/月 | 适用 5 小时和周窗口，消耗受模型和任务影响 |
| Pro 100 | $100/月 | Work/Codex 当前无 5 小时窗口 |
| Pro 200 | $200/月 | Work/Codex 当前无 5 小时窗口，含 Codex 中 GPT-6.2 Sol Ultrafast |
| Pro 500 | $500/月 | Work/Codex 当前无 5 小时窗口，三档中包含用量最高，含适用模型的 Ultrafast |
| Business Standard | 月付 $25/人，年付折合 $20/人/月 | 基础 Work/Codex 用量含 5 小时窗口 |
| Business Premium | 月付 $125/人，年付折合 $100/人/月 | Work/Codex 用量高于 Standard，当前无 5 小时窗口 |
| Enterprise / Edu | 联系销售 | 可用模型、用量及超额计费随工作区和合同而定 |
| API Key | 独立按量收费 | 不包含在 ChatGPT 月费额度中 |

Business 最新计费说明允许从一个付费 Standard 或 Premium 席位开始。OpenAI 已提高部分 Pro 档的 Work/Codex 容量，9 月记录中的 Plus 倍数和历史消息区间仅供了解当时规则。官方当前消息区间是估算，采集器使用账户返回的窗口和用量。[ChatGPT Go](https://openai.com/index/introducing-chatgpt-go/) · [ChatGPT Plus](https://help.openai.com/en/articles/6950777-what-is-chatgpt-plus) · [Pro 套餐](https://help.openai.com/en/articles/9793128-about-chatgpt-pro-tiers) · [Business 计费](https://help.openai.com/en/articles/8792536-managing-billing-and-seats-in-chatgpt-business) · [Work/Codex 用量](https://help.openai.com/en/articles/20001516-managing-usage-with-gpt-6-astra-in-work-and-codex)

Work 与 Codex 原先共用纳入方案的智能体用量。OpenAI 公告从 2026 年 12 月起，Plus、Pro、Business 分批将 ChatGPT 中适用的用量与 Codex 合并，按 token 计量，Instant 聊天无需扣减该额度。采集仍依据 WHAM/Codex 返回的实际窗口，账户是否迁移及其他功能的限制以该账户的 **设置 → 用量** 为准。GPT-5.3-Codex-Spark 已于 2026-09-14 退役，已有 Spark 历史读数仍可按原桶解释。[共享用量公告](https://help.openai.com/en/articles/20001625-understanding-chatgpt-and-codex-usage-limits) · [Codex 模型与退役记录](https://learn.chatgpt.com/docs/models)

可保存后兑换的赠送重置卡、自动应用的赠送重置、符合条件账户购买的即时重置和付费 usage credits 各有其账户口径。可用重置卡数以账户接口报告的已存卡片为准。其他重置记录或 credit 余额不能用于反算可用卡数。[Codex 重置](https://help.openai.com/en/articles/20001498-how-resets-work-in-codex)

**当次账号只读证据（2026-09-08，已脱敏）：** Codex 应用 `get_usage_limits` 返回普通 `codex.primary` 为 6% 已用、10080 分钟窗口，重置 epoch 秒为 1789408761；`codex_bengalfox` 为独立 Spark 桶，300/10080 分钟两个窗口均为 0% 已用；可用重置卡为 3。三张卡均返回各自 `grantedAt`/`expiresAt`，本次样本有效期相差 30 天，证明不能统一按 7 天倒推。网页采集器未获得这些卡的逐张获得时间时仍保持未知。`planType=prolite` 是接口标识，不据此推定付款价格。读数仅代表本次采样。

`primary` / `secondary` 是同一额度桶中的两个窗口，**secondary 不等于 Spark**。优先使用 `rateLimitsByLimitId`；兼容网页 `rate_limit` 和明确标识 Spark 的 `additional_rate_limits`。`usedPercent` 是已用，剩余为 `100 - usedPercent`。重置卡可用数、累计获得数、credits 余额是不同量，不能互相推算。

## Grok Build（原 Cursor）

| The X Subscription | 标价 | Grok Build 用量 |
| --- | --- | --- |
| Free | $0 | 有限使用 |
| Plus | $8/月 | 基础周池，仅限自家模型 |
| Premium | $30/月 | Plus 周池的 4 倍，可用预付余额使用第三方模型 |
| Super | $100/月 | Plus 周池的 15 倍，可用预付余额使用第三方模型 |
| Ultra | $200/月 | Plus 周池的 50 倍，可用预付余额使用第三方模型 |
| Teams | $30、$100 或 $200/席位/月 | 席位容量对应 Premium、Super 或 Ultra，适用的第三方模型计费含额外费率 |
| Enterprise | 合同报价 | 合同约定的池化用量和费率 |

新套餐的周池由 Grok Build、Grok Bot 和适用的 Grok 产品共同使用，仅纳入可计入的自家模型用量。Premium 起，第三方模型从首次使用起按 API 价格从预付余额扣款。周池用完后的自家模型消耗也可使用预付余额。适用的 Teams/Enterprise 第三方模型另计每百万 token $0.25 的 Grok Build 费率。[Grok 定价](https://grok.com/pricing) · [Grok Build 模型与计费](https://docs.grok.com/build/agents-window/models-and-pricing) · [预付款规则](https://docs.grok.com/build/agents-window/help/account-and-billing/overages) · [Grok Build 费率](https://docs.grok.com/x-subscription/cursor-token-rate)

存量 Cursor 订阅仍按原方案续订，合并至 The X Subscription 由账户选择。Pro（$20/月）、Pro+（$60/月）、旧 Ultra（$200/月）及 Teams Standard/Premium（$40/$120 每席位每月）继续使用按账期重置的自家模型池与 Other Models 池，超出部分按旧方案的按需计费处理；印度 Start（₹649/月，含税）仅有自家模型月池。旧版按请求数计量的套餐仍有单独规则。账户的重置日、用量和余额来自实际账期，即使旧、新 Ultra 同价也须按账户方案识别。[存量方案](https://docs.grok.com/build/agents-window/account/pricing/legacy-cursor-plans) · [印度 Start 方案](https://docs.grok.com/build/agents-window/help/account-and-billing/cursor-start)

The X Subscription 用量、下次重置时间见 [Grok Dashboard 用量](https://grok.com/dashboard/usage)，预付余额及主要存量方案的月池见 [Grok Dashboard 账单](https://grok.com/dashboard/billing)。原 Cursor 模型计费文档和定价页已跳转到 Grok 官方页面。官方说明应用与 API 主机继续使用 `cursor.com` 和 `api*.cursor.com`；应用主机继续可用与个人用量采集响应是否兼容需要分别核验。企业公开的 Admin/Analytics API 有各自的鉴权和适用范围。此次公开页面核验未读到登录后的个人用量响应。[用量指引](https://docs.grok.com/build/agents-window/help/models-and-usage/usage-limits) · [登录域名变更](https://docs.grok.com/x-subscription/sign-in-domains) · [API 范围](https://docs.grok.com/build/agents-window/api)

Grok Build 编辑器继续读取 `~/.cursor/hooks.json` 和项目 `.cursor/hooks.json`。Grok Build Terminal UI 使用 `grok` 命令，官方列出旧 `cursor-agent` 的升级入口，并说明 Terminal UI 也读取 Cursor 的 hooks 配置，兼容 camelCase 事件名。原生 Terminal UI 配置在 `~/.grok/hooks/`。自动检测和任务关联仍需本机运行证据。[编辑器 hooks](https://docs.grok.com/build/agents-window/hooks) · [Terminal UI hooks](https://docs.grok.com/build/features/hooks) · [新版 CLI](https://docs.grok.com/build/whats-new)

AIStatus+ 1.1.41 将同一项显示为 Grok Build，通过原 `cursor` 内部 ID 继续读取已保存的设置、用量和旧节点。任务采集兼容 Agents Window 和 Terminal UI 的事件格式。配置中的 Grok Build 自动接入开关继续控制 `~/.cursor/hooks.json` 里的 AIStatus+ 条目。[Terminal UI 消息格式](https://github.com/xai-org/grok-build/blob/main/crates/codegen/xai-grok-pager/docs/user-guide/10-hooks.md)

新账期通过 Terminal UI 写入 `~/.grok/logs/unified.jsonl` 的账单快照读取。客户端记录账期类型、实际百分比、重置时间和能获得的预付余额。AIStatus+ 同步这些字段，过期账期在看板隐藏；预付余额以账单采样为准。现有 Cursor 脚本继续用于能返回旧用量接口的账户。[Grok Build 账单实现](https://github.com/xai-org/grok-build/blob/main/crates/codegen/xai-grok-shell/src/extensions/billing.rs)

## 1.1.37 采集回顾与验收记录

| 来源 | 1.1.37 更新后的行为 | 验收边界 |
| --- | --- | --- |
| Claude 脚本 1.8 | 严格数值校验；5h/全模型周保持独立；识别的模型或功能窗口单列；组织之间不合并 | 登录页内部接口；陌生字段保持未知 |
| ChatGPT 脚本 1.8 | 按额度桶区分 Normal/Spark；每桶主窗口用于摘要，并存的第二窗口独立保留；支持秒、毫秒、ISO 时间 | 监控 WHAM/Codex 额度，不代表所有 ChatGPT 聊天功能 |
| Cursor 脚本 1.8 | 明确 Total 才显示总池；Cursor Models/Other Models 独立上传；缺页/异常事件不覆盖历史；真实周期起点才用于周期 Token | 子池不求和、不冒充 Total；响应别名仍需真实登录态对照 |
| 桌面接口与存储 | 校验 additionalLimits；拒绝重复 ID、非法百分比；重启保留新鲜独立限制；/api/tools 返回常驻 quota_usage | 缺失字段不伪造为 0；保留旧值不代表本轮采集成功 |
| 完整桌面看板、PHP 网页 | 额外窗口和子池独立展示，取最新节点采样，不跨设备相加；过期窗口或超过一小时未采样的独立限制隐藏 | 简洁视图与旧固件继续显示原有摘要；详细限制须打开完整视图/网页 |
| PHP 历史与周报 | 保存独立限制白名单；不反推套餐 Token 总额；重置卡获得时间、窗口实际重置时刻未返回即未知 | 窗口到期时间变化仅证明窗口发生变化；观测时间不是实际重置时间 |

当时三家浏览器脚本均使用登录网页接口，Cookie 由浏览器同源请求携带，脚本只向本地发送用量。Claude/Cursor 当时为 09:00–次日 03:00 每 30 分钟同步，ChatGPT 为每 30 分钟及前台触发。标签关闭、睡眠时段或会话失效会导致旧读数滞留。

看板按账户实际返回的窗口展示独立限制。官网套餐说明用于解释额度口径，百分比、重置时间及实际是否包含某一窗口仍取决于采集结果。

1.1.37 当时完成官方文档复核、OpenAI 账户只读结构核验、模拟网页 fetch→解析→本地 POST 回归、HTTP 接口与保存恢复测试、PHP 事实转发测试，以及 Chrome 无头浏览器中的模拟数据布局检查。**当时待验收的项目包括 Claude/Cursor 真实登录态逐项抓取、生产中转部署、Windows 安装运行及硬件现场显示。**

安装后的真实验收：同一时刻比较官方 Usage、脚本本地 POST 与 /api/tools 中的桶名、百分比和重置时刻。Cursor 还需比较完整分页及真实账期；不要记录 Cookie、Authorization、账号标识。完整视图中的附加限制需桌面和脚本同时升级。遇到未识别字段保持未知。

## 发布与验证

版本：1.1.37。交付 Windows x64 NSIS、三家浏览器脚本、PHP 中转/网页更新 ZIP；附可复现源码和 Mac 构建说明。Mac 安装包未构建；固件无需因本次协议增量更新重刷。Rust 中转仅为仓库备用实现，生产部署采用 PHP，见 relay/README.md。

调度审查：本次差异限于配额采集、校验、保存与展示、准确性文案、回归测试及版本元数据。隔离 HEAD 副本叠加这些路径后构建；已审查的 Claude 同窗口防回滚改动属于配额范围并包含。原有固件工作区改动与其测试断言未纳入发布源码。未暂存、提交、推送或修改生产配置。

执行验证：148 项前端测试、203 项 Rust 测试；TypeScript 与 Vite 生产构建、NSIS 构建；PHP 两项脚本测试及语法检查；git diff --check。前端测试按既定 UTC+8 测试样例设置 TZ=Asia/Shanghai。Vite 存在既有动态/静态导入警告；Tauri 存在既有 bundle identifier 以 .app 结尾警告；构建成功，未改变标识符。

浏览器验证使用模拟数据：完整桌面 304px/1440px，PHP 网页 390px/1440px；五个独立限制、最新窗口清零、过期数据隐藏及无页面异常均通过。截图与 verification.json 随包提供，不能替代真实账户及安装后验收。

本次未提交文件的完整清单随发布包附上；工作区另外保留原有 firmware/aistatus_large_screen/README.md 与 aistatus_large_screen.ino 改动。

## 1.1.38：可折叠卡片区

桌面完整视图与 PHP 网页新增可折叠的 ChatGPT 重置卡区（对应本次所说的“充值卡”）。折叠时显示可用数，展开显示累计获得数、已采集卡片中最近的到期时间。累计获得数不等于已使用数，未知字段不补零。使用浏览器脚本已采集的账户字段，不新增购买或兑卡操作。

卡片默认折叠；桌面在本次视图存续期间保留展开状态，网页保留轮询及页面重新加载前的展开偏好。点击卡片不会触发桌面窗口拖动或双击切换视图。支持 Enter/空格键操作。

本版需更新 Windows 安装包与 PHP 的 board.html；相对 1.1.37，三家浏览器脚本、PHP index.php、固件均无需再次更新。Mac 共用展示代码需重建，附源码，未构建 DMG。新增版本元数据及卡片展示代码保持未提交。

验证：149 项前端测试、TypeScript/Vite/NSIS 构建；Chrome 模拟数据真实点击与键盘交互、React 刷新、网页轮询及重新加载、304/390/1440px 布局检查通过。卡片的 0 可用数和未知可用数分别处理，不跨设备相加。

## 1.1.39：卡片字号与真实采集修复

修复 1.1.38 完整视图中卡片标题及内容字号偏大问题，Windows 卡片文字与配额名称统一为 7px，随窗口原有缩放显示。保留点击、键盘展开/折叠和刷新后的展开状态。

旧版仅等待浏览器脚本提供卡片，导致已登录 Codex 的桌面仍显示未知。新版启动时及每 5 分钟调用本机已安装 Codex 的只读 `account/rateLimits/read`，读取 `rateLimitResetCredits.availableCount` 和可用卡片的 `grantedAt`、`expiresAt`。协议依据：[OpenAI App Server 文档](https://learn.chatgpt.com/docs/app-server)。仅执行初始化和账户读取，不创建任务、不购买或兑换卡片，不记录账户标识及卡片 ID。

可用数量采用账户返回值，不以明细条数替代；官方可省略或截断明细。逐张显示已返回的获得和到期时间。未返回累计获得数时隐藏该行，不从可用数推算。尚无读数时提示确认 Codex 已登录；读取失败保留历史读数。需要本机已安装并登录 Codex。

真实只读验收：本机账户返回 3 张可用卡及 3 条日期明细；通过原生采集器 → 内存 Store → `/api/tools` 验证，并用该脱敏样本完成浏览器交互和布局检查。真实采样没有返回累计获得数。该结果仅证明此账户、此时刻的 OpenAI 卡片采集，不代表 Claude/Cursor 登录态验收或安装后的桌面验收。

隔离发布源码验证：150 项前端测试、205 项 Rust 测试通过；另行显式执行的真实账户只读测试通过。TypeScript/Vite/Windows NSIS 构建通过；Chrome 中的 304/390/1440px 布局、点击/键盘操作、刷新、零张卡片及字号对齐检查通过，无页面异常。

更新 Windows 安装包与 PHP `board.html`，附 Mac 共用源码（未生成 DMG）。相对 1.1.38，浏览器脚本、PHP `index.php` 和固件无需更新。源码与差异已审查，未提交或推送，未部署生产服务，未覆盖当前安装。

## 1.1.41 Grok Build

本机 Windows 已从 1.1.40 升级到 1.1.41。安装后核对了可执行文件与构建产物的哈希，保留了安装前的配置文件，应用启动后的 `/api/tools` 返回 200。

验收包含 151 项前端测试、209 项 Rust 测试、PHP 语法及两项测试、TypeScript/Vite 和 NSIS 构建。用 Laya + localdecide 和 Chrome 验证了桌面 304px/1440px、网页 390px/1440px 下的 Grok Build 名称、周池、旧月池、预付余额和过期窗口。账期样本来自官方客户端字段格式。真实账号采样需要安装并登录 Grok Build Terminal UI，本机尚无该日志。

PHP 看板的更新文件随包提供，公网仍在提供旧版页面。屏幕固件源码已同步名称与 4 寸主配额的账期选择，当前 Arduino IDE 缺 ESP32 平台，待编译与真机验证。

# Claude 额度同步 —— 安装说明

让屏幕上 Claude Code 下面显示「会话/周额度用了多少 %」和 Usage credits 的
**Promotional credit**，方便你判断周期额度、避免被限流。
Claude Code 用的就是你 Claude 订阅的额度，所以这条水位 = 你 Code 的周期额度水位。

AIStatus+ 开启“自动集成”后，会直接读取 Claude Code 2.1.80 及更新版提供给
status line 的 `rate_limits`，运行 Claude Code 时不再要求打开 Chrome 或 claude.ai。
下面的浏览器脚本只用于补充 Promotional credit，以及兼容不提供 `rate_limits` 的旧版。
它使用浏览器现有登录态，cookie 不出浏览器，不需要复制粘贴。

## 浏览器补充脚本（可选）

和 Cursor 脚本完全一样的装法（如果你已经装过 Cursor 脚本，Tampermonkey 都现成的）：

1. 浏览器装 **Tampermonkey（油猴）** 扩展（Chrome/Edge 应用商店），并在
   `chrome://extensions` → 开发者模式 → Tampermonkey 详情 → **允许用户脚本** 打开。
2. 点 Tampermonkey 图标 → **添加新脚本** → 清空默认内容 →
   粘贴 `aistatusplus-claude-quota.user.js` 全部内容 → **Ctrl+S**。
3. 确认 AIStatus+ 桌面端在运行（1.0.23 或更新版）。

如果这台 Windows 上有两个 Chrome（两个快捷方式、用户数据目录或独立 Profile），扩展和脚本
**不会自动共享**。Claude 登录在哪一个 Chrome，就在那个 Chrome 里安装；若两个都需要抓取，
两个 Chrome 都要分别安装 Tampermonkey、打开“允许用户脚本”，并分别保存此脚本。

## 浏览器脚本怎么用

开着一个 **claude.ai** 的标签页（登录状态）即可。按电脑本地时间：

- **09:00 至次日 03:00**：页面加载时立即同步，之后每 30 分钟自动同步。
- **03:00 至 09:00**：睡眠时段，脚本不读取 Claude 接口，也不向 AIStatus+ 上报；标签页保持打开时，会在 09:00 自动恢复，无需刷新。

屏幕上 Claude Code 名字下就会出现两条：

- **5h 30%** · 恢复倒计时（如「还剩 1h49m」）
- **周 60%** · 恢复倒计时（如「还剩 3d08h」）
- **促销额度 $102.30**（各笔 Promotional credit 的可用金额合计）

所有窗口统一显示“月/日 · 剩余时间”，不显示周一/周六或绝对钟点。

条会随满度变色：绿(<70) → 黄(70-89) → 红(≥90)。

## 说明

- **Claude 没有「月度」额度**：计划周期就是会话(5h)和每周，所以显示的是这两个。
  「一个月烧了多少 token」是另一回事——那个在屏幕最下方的用量条「本月」里。
- **ChatGPT 需要单独脚本**：请同时安装发布包里的 ChatGPT 用量同步脚本；本机 rollout
  只作为首次网页同步前的兜底。
- **Promotional credit**：Claude 的 Usage credits 页面把各笔 Promotional credit
  汇总显示在 “Current balance”处；AIStatus+ 按它的真实来源标为“促销额度”，不再称为余额。
  脚本优先读取 usage JSON 中的对应字段，并在打开
  `https://claude.ai/settings/usage` 时读取页面上的合计金额作为兜底。
  需要刷新促销额度时，打开该页面或切回该标签一次。
- **确认生效**：claude.ai 页面 F12 → Console，看到
  `[AIStatus+] Claude 额度已同步（会话 70% · 周 40% · 促销额度 $102.30 → 端口 78xx）`
  就是通了。
- **Claude Code 自动更新**：Code 每次完成响应后都会把最新 5h/周额度交给 AIStatus+；
  不需要保持 claude.ai 标签页打开。首次安装或升级后需重启 Claude Code 会话，让新的
  status line 配置生效。
- **额度条是常驻数据**：Claude Code 没在运行时也会保留上一次成功同步的读数。

## 诊断日志

脚本 1.7 会输出安全诊断日志，逐个检查账号下的可用组织，并兼容
`five_hour/seven_day`、仅返回 `seven_day_sonnet/seven_day_opus` 的周窗口、
`utilization_pct`、常见包装层与 `limits[]` 额度响应，以及
`organizations/data` 组织列表包装、`id/organization_id` 组织标识、浅层
`rate_limits` 包装和 epoch 重置时间。切回或重新显示 Claude 标签页时也会主动刷新，
避免后台计时器被浏览器长期节流后配额不更新。
多组织账号始终优先当前 `chat` 组织；不会把另一个 API 组织的数据当成当前账号，
也不会跨组织拼接 5h 与周配额。
打开 `claude.ai`，按 **F12** → **Console**，在筛选框输入
`[AIStatus+]`，然后刷新页面。日志会依次说明：

- 脚本是否启动、当前处于同步还是睡眠时段，以及下一次运行安排；
- organizations 请求的 HTTP 状态和组织数量；
- 各组织 usage 请求的 HTTP 状态、字段名和窗口名；
- 是否解析到会话/每周额度，以及 percent/reset 字段是否存在；
- 各本地候选端口的 HTTP 失败、网络错误或超时，以及最终是否全部失败。

成功时仍会看到：

`[AIStatus+] Claude 额度已同步（会话 70% · 周 40% · 促销额度 $102.30 → 端口 78xx）`

诊断日志不会输出 Cookie、组织 ID/名称、组织 URL、接口响应正文或聊天内容。请截图时保留完整的
`[AIStatus+]` 日志；其他网站和扩展产生的 Console 信息通常与本脚本无关。

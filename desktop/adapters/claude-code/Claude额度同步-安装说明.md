# Claude 额度同步 —— 安装说明

让屏幕上 Claude Code 下面显示「会话/周额度用了多少 %」，方便你判断周期额度、避免被限流。
Claude Code 用的就是你 Claude 订阅的额度，所以这条水位 = 你 Code 的周期额度水位。
跟 Cursor 那个脚本一样：用你已登录的浏览器抓，cookie 不出浏览器，不复制粘贴。

## 一次性安装

和 Cursor 脚本完全一样的装法（如果你已经装过 Cursor 脚本，Tampermonkey 都现成的）：

1. 浏览器装 **Tampermonkey（油猴）** 扩展（Chrome/Edge 应用商店），并在
   `chrome://extensions` → 开发者模式 → Tampermonkey 详情 → **允许用户脚本** 打开。
2. 点 Tampermonkey 图标 → **添加新脚本** → 清空默认内容 →
   粘贴 `aistatusplus-claude-quota.user.js` 全部内容 → **Ctrl+S**。
3. 确认 AIStatus+ 桌面端在运行（1.0.23 或更新版）。

## 怎么用

开着一个 **claude.ai** 的标签页（登录状态）即可，脚本每 5 分钟自动同步。
屏幕上 Claude Code 名字下就会出现两条：

- **周 40%** · 到期时间（如「周六 00:59」）
- **会话 70%** · 到期时间（如「01:49」）

条会随满度变色：绿(<70) → 黄(70-89) → 红(≥90)。

## 说明

- **Claude 没有「月度」额度**：计划周期就是会话(5h)和每周，所以显示的是这两个。
  「一个月烧了多少 token」是另一回事——那个在屏幕最下方的用量条「本月」里。
- **Codex 不用装脚本**：它的周额度本地 rollout 日志里就有，桌面端直接读，自动显示。
- **确认生效**：claude.ai 页面 F12 → Console，看到
  `[AIStatus+] Claude 额度已同步（会话 70% · 周 40% → 端口 78xx）` 就是通了。
- **额度条只在 Claude Code 在线时显示**（正在用它的时候）。

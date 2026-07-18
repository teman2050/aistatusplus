# Cursor 用量同步 —— 安装说明

Cursor 个人版的 token 用量只在 cursor.com 网页上有（v3 起本地读不到、也没有官方 API）。
这个油猴脚本用你**已登录的浏览器**把用量自动同步给 AIStatus+，装一次以后零操作。
你的 Cursor 登录 cookie 全程留在浏览器里，不复制、不粘贴、不会过期重配。

## 一次性安装（约 2 分钟）

1. **装 Tampermonkey（油猴）扩展**
   - Chrome / Edge：应用商店搜 “Tampermonkey”，安装。
   - 已经装过就跳过。

2. **添加脚本**
   - 点浏览器右上角 Tampermonkey 图标 → **添加新脚本**（Create a new script）。
   - 把编辑器里默认内容全选删掉，粘贴 `aistatusplus-cursor-usage.user.js` 的全部内容。
   - 按 **Ctrl+S** 保存。

3. **确认 AIStatus+ 在运行**（1.0.22 或更新版，桌面端要开着）。

装完就行。

如果这台 Windows 上有两个 Chrome（两个快捷方式、用户数据目录或独立 Profile），扩展和脚本
**不会自动共享**。Cursor 登录在哪一个 Chrome，就在那个 Chrome 里安装；若两个都需要抓取，
两个 Chrome 都要分别安装 Tampermonkey、打开“允许用户脚本”，并分别保存此脚本。

## 怎么用

什么都不用做。只要浏览器里**开着一个 cursor.com 的标签页**（登录状态），
脚本会在本地时间 **09:00 至次日 03:00** 于页面加载时立即同步，之后每 30 分钟自动把本月
用量同步给 AIStatus+；**03:00 至 09:00** 为睡眠时段，不读取 Cursor 接口，也不上报。
标签页保持打开时，脚本会在 09:00 自动恢复。Cursor 就会和 Claude Code / Codex
一起出现在屏幕下方的用量条和网页看板的折线图里，显示真实 token 数。

## 怎么确认生效

- 在 cursor.com 页面按 **F12 → Console**，能看到类似
  `[AIStatus+] Cursor 月配额读取成功（已用 43.5%，重置时间有）` 和
  `[AIStatus+] Cursor 用量已同步（60 条，月配额已用 44% → 端口 7811）` 的日志。
- 稍等一两分钟，AIStatus+ 屏幕/看板上 Cursor 那行会从 `-` 变成真实数字。

脚本 1.5 会用 Cursor 当前网页相同的 `POST {}` 请求读取月配额，优先采用响应根级
`used/limit`（与网页 Total 一致），旧响应回退到明确命名的 `totalPercentUsed`；不会把
First-party / API 等嵌套子项冒充页面 Total。脚本会分别报告 token 接口、
月配额接口和本地端口的结果：其中一段失败时只更新成功的
部分并保留旧数据；两段都失败时不会上报 0 或空数组冒充真实读数。

## 说明与边界

- **要开着 cursor.com 标签**：脚本只在该页面运行。你平时用 Cursor 编辑器时顺手在浏览器
  留一个 cursor.com 标签即可（放后台也行）。
- **只读用量、不改任何东西**：脚本只调用量查询接口，不做别的。
- **口径**：每次请求的 token = input + output + cacheRead + cacheWrite，与网页 Tokens 列一致。
- **历史**：同步的是「本月至今」。装脚本之前的历史月份不会补录（本月内的会全量算上）。
- **多台电脑**：每台装了 AIStatus+ 的电脑各自装一次即可；用量按 Cursor 账号，不重复。

# AIStatus+ ChatGPT 用量同步

这个油猴脚本从当前已登录的 `chatgpt.com` 读取账号级周配额、可用重置卡数量和
最早有效期，并发送到本机
AIStatus+。账号级配额包含本机、云端任务和其他电脑的消耗，所以不会只停留在本机
rollout 最后一次记录的旧值。

## 安装

1. 在登录 `chatgpt.com` 的 Chrome 环境中打开油猴扩展。
2. 新建脚本，完整粘贴 `aistatusplus-chatgpt-usage.user.js`，保存并启用。
3. 保持任意一个 `chatgpt.com` 标签页打开，同时运行 AIStatus+。
4. 打开浏览器开发者工具 Console；看到
   `[AIStatus+] ChatGPT 数据已同步` 即表示成功。

脚本启动时立即同步，之后每 10 分钟刷新一次；重新切回 ChatGPT 标签页或浏览器窗口时
也会立即刷新，避免后台计时器被浏览器节流后仍显示旧次数。周额度来自
`/backend-api/wham/usage`，重置卡来自
`/backend-api/wham/rate-limit-reset-credits`。它只把百分比、重置时刻、可用数量和
有效期发送到 `127.0.0.1`，不会读取或上传 cookie、对话、提示词和任务正文。

重置卡数量只采用接口明确给出的 `available_count`；`credits[]` 仅用于读取最早有效期，
不会再根据数组长度自行增加数量。如果本轮缺少 `available_count`，脚本会保留上次有效
读数，不用明细数组猜测。

如果 ChatGPT 接口字段发生变化，脚本会保留 AIStatus+ 中最后一次有效数据并在
Console 提示，不会用 0 或空值覆盖。

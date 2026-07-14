# 抓取 Cursor hook 载荷（诊断"Cursor 抓不到"）

Cursor 升级后活动抓不到（显示在线但没任务），原因是它 hook 发的 JSON 载荷格式变了、我们解析认不出。
需要**抓到 Cursor 实际发的那段 JSON**，才能照着精确改。新版 AIStatus+ 已内置一个"抓取开关"，按下面走。

---

## 前提

- 先装**新版 AIStatus+**（这次发的安装包，里面才有抓取开关）。装前在托盘退出旧的，再装、再打开。

## 步骤

### 1. 设一个环境变量 `AISP_HOOK_LOG`

**图形界面法（推荐）**
1. Win 键搜"环境变量" → 打开「编辑账户的环境变量」
2. 上半部分「用户变量」→「新建」
3. 变量名：`AISP_HOOK_LOG`
   变量值：`C:\Users\Admin\hooklog.txt`
4. 确定

**或命令行法**（PowerShell / CMD 里执行一次）：
```
setx AISP_HOOK_LOG "C:\Users\Admin\hooklog.txt"
```

> 作用：设了这个变量后，AIStatus+ 的 hook 客户端每次被 AI 工具调用，就会把收到的**原始载荷**追加写到这个文件。没设就不写，正常运行。

### 2. 重启 Cursor

**必须完全退出 Cursor 再重新打开**（连托盘/后台一起退）。
原因：hook 是 Cursor 启动的子进程，只继承 Cursor 启动时的环境变量。不重启 Cursor，它看不到你刚设的变量。

### 3. 在 Cursor 里正常用一会

- 随便编辑几下文件、发一两个提示、跑个命令
- 这些动作会触发 `afterFileEdit` / `beforeSubmitPrompt` / `afterShellExecution` 等 hook

### 4. 打开日志，把 cursor 那几行发我

打开 `C:\Users\Admin\hooklog.txt`，里面每行长这样：
```
1783950000 [cursor] {"hook_event_name":"afterFileEdit", ...真实字段... }
1783950012 [cursor] {...}
```
（可能也有 `[claude]`、`[codex]` 的行，不用管，**只要 `[cursor]` 那几条**）

把 `[cursor]` 的 2~3 条贴回来即可。我照真实字段改 `build_cursor_event` 的解析，Cursor 就能重新抓到。

### 5. 抓完关掉记录（可选）

不想再写日志，删掉环境变量即可：
```
setx AISP_HOOK_LOG ""
```
或在「用户变量」里删掉 `AISP_HOOK_LOG`，然后再重启一次 Cursor。

---

## 小提示

- 如果 `hooklog.txt` 一直没出现：说明 hook 根本没被调用 → 可能 Cursor 升级后连 hooks.json 都不走了，那是另一种情况，也告诉我（我再换思路，比如从 Cursor 的 `ai-tracking` 库或进程侧抓）。
- 文件路径可换成任何你有写权限的地方，比如桌面 `C:\Users\Admin\Desktop\hooklog.txt`。

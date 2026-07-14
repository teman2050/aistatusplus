# AI STATUS 协作约定（两台机器，一份代码）

本仓库在两台机器上开发：一台 **Mac**、一台 **Windows**（各自跑着自己的 Claude）。这份约定给任何一方（包括各自使用的 AI 工具）：动手前先读。

## 核心原则：只有"平台专属"是分开的，其余不分家

- 抓取逻辑（transcript / rollout 日志解析、HTTP 事件、状态机）**与操作系统无关**：Claude Code / Codex 在两端写的日志格式一模一样，只有路径前缀不同。展示逻辑（status.ts、组件、共用样式）同理。
- 这些代码**不按平台复制**。复制一份出来的代价是每个 bug 修两遍——真实教训：`store.rs` 的配额重置锚点错误（拿文件 mtime 当锚点，导致跨过重置点的会话永远卡在"配额耗尽"）是纯逻辑 bug，在哪台机器上修都对两端生效；如果当初拆成两份，另一端至今还带着它。
- 平台差异只允许存在于下面列出的"平台专属"文件里。

## 平台专属（唯一按平台分开的部分）

| 区域 | 归属 |
|---|---|
| `src/styles.win.css`（全部 `.board.win` / `.panel.win` 覆写） | Windows |
| `scripts/*.ps1`、Windows 安装/验证脚本 | Windows |
| `src-tauri` 里 `#[cfg(windows)]` 分支（watcher 进程枚举、lib.rs 窗口行为） | Windows |
| macOS 专属分支、`.github/workflows/`（CI 只出 Mac dmg） | Mac |

**计划中**：把 `watcher.rs` / `lib.rs` 里的 `#[cfg(windows)]` 代码抽成独立 `win_*.rs` 模块，在 Windows 机器上做（Mac 无法编译验证 windows-sys 代码）。抽完之后"哪些文件是平台的"一眼可见，剩下的默认就是共用逻辑。

## 共用代码：不设所有权，谁发现谁修

之前的约定是"共用层归 Mac 侧，Windows 侧只做适配"。**作废**——它制造的摩擦大于它防止的冲突：在 Windows 上发现一个平台无关的 bug、修好、测试全绿，却要停下来请示能不能碰。而且它也防不住冲突（两边的会话照样会同时改同一个文件）。

新规矩只有三条：

1. **谁发现谁修**，不管你在哪台机器上。共用代码没有主人。
2. **改完立刻 commit + push**，不要攒。同一份文件被两边同时改的窗口越短越好。
3. **保证另一个平台能编译**。改不动、验不了对方平台的代码（比如 windows-sys），就别改，写清楚留给对方。

同一台机器上开了多个 Claude 会话时也一样：提交前 `git status` 看一眼，只提交自己的改动，别把别人写到一半的功能扫进自己的 commit。

## 版本与发布

- 版本号 `a.b.c`：`a.b` 由用户指定；`c`（patch）谁发版谁 +1。
- **打 tag 前必须** `git fetch` 并用 `git ls-remote --tags origin` 确认远端最大版本号，在其上 +1——两侧都发过版，本地认知会过期。
- 版本号同步 4 处：`package.json`、`src-tauri/tauri.conf.json`、`src-tauri/Cargo.toml`、`Cargo.lock`（跑一次 cargo 即更新）。
- CI（tag `v*` 触发）只构建 **Mac universal dmg** 并建 draft release；Windows exe/msi 由 Windows 侧手动构建后传到**同一个** release；draft 由用户点 Publish。

## 推送纪律

- 开工前 `git fetch` 看远端；改完**尽快** commit + push，不要攒几个小时再推。
- 推送被拒 = 对方刚推过：老实 merge/rebase，共用代码以**先推者为准**，自己未推的重复实现让位，只叠加对方没有的修复。
- 提交信息说明改动属于共用逻辑还是平台专属，方便对方决定要不要跟进适配。

## 验收

- 推之前：`cargo test`（src-tauri）+ `npx vitest run` + `npx tsc --noEmit` + `npm run build` 全绿。两台机器同样的标准。
- 不跑真实 AI 会话烧 API 验收；用样例 JSON / 模拟数据验证。

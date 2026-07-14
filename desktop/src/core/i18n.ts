export type Lang = "zh" | "en";
export type LangSetting = "auto" | "zh" | "en";

type Dict = Record<string, { zh: string; en: string }>;

const T: Dict = {
  idle: { zh: "空闲", en: "Idle" },
  online: { zh: "在线", en: "Online" },
  lost: { zh: "失联，等待恢复", en: "Lost, reconnecting" },
  no_tools: { zh: "还没检测到 AI 工具", en: "No AI tools detected yet" },
  onboard_hint: {
    zh: "打开 Claude Code / ChatGPT / Cursor 就会自动出现；状态板会自动接入（可在下方开关中关闭）。",
    en: "Open Claude Code / ChatGPT / Cursor and they'll show up here. Hooks are connected automatically (see the toggles below).",
  },
  sec_status: { zh: "状态", en: "Status" },
  sec_floating: { zh: "悬浮窗", en: "Floating window" },
  sec_appearance: { zh: "外观", en: "Appearance" },
  sec_tools: { zh: "工具", en: "Tools" },
  sec_general: { zh: "通用", en: "General" },
  show_floating: { zh: "显示悬浮窗", en: "Show floating window" },
  compact_floating: { zh: "紧凑悬浮窗", en: "Compact floating window" },
  opacity: { zh: "透明度", en: "Opacity" },
  always_on_top: { zh: "窗口置顶", en: "Always on top" },
  theme: { zh: "主题", en: "Theme" },
  dark: { zh: "深色", en: "Dark" },
  light: { zh: "浅色", en: "Light" },
  language: { zh: "语言", en: "Language" },
  menubar_progress: { zh: "菜单栏显示进度（最多 4）", en: "Menu-bar progress (max 4)" },
  launch_at_login: { zh: "开机自启", en: "Launch at login" },
  claude_hooks: { zh: "自动接入 Claude Code", en: "Auto-connect Claude Code" },
  codex_notify: { zh: "自动接入 ChatGPT（Codex）", en: "Auto-connect ChatGPT (Codex)" },
  cursor_hooks: { zh: "自动接入 Cursor", en: "Auto-connect Cursor" },
  network_probe: { zh: "网络探测", en: "Network probe" },
  sec_device: { zh: "硬件显示端", en: "Hardware display" },
  device_api: { zh: "局域网设备 API（ESP32 等）", en: "LAN device API (ESP32 etc.)" },
  device_addr: { zh: "设备地址", en: "Device address" },
  device_hint: {
    zh: "设备通过 UDP 广播自动发现本机，无需填 IP。",
    en: "Devices auto-discover this PC via UDP broadcast.",
  },
  sec_relay: { zh: "云聚合（中转）", en: "Cloud relay" },
  relay_url: { zh: "中转地址", en: "Relay URL" },
  relay_token: { zh: "令牌", en: "Token" },
  node_name: { zh: "本机名", en: "This machine" },
  relay_hint: {
    zh: "填了中转地址才会把本机状态推送上去，供所有电脑汇聚到硬件屏/网页看板。留空 = 不推送。",
    en: "Set the relay URL to push this machine's status for aggregation across all your computers. Empty = off.",
  },
  local_note: { zh: "本地运行 · 不联网", en: "Local only · offline" },
  quit: { zh: "退出", en: "Quit" },
  net_down: { zh: "断网", en: "Offline" },
  net_flaky: { zh: "网络抖动", en: "Unstable" },
  q_5h: { zh: "5h配额", en: "5h quota" },
  q_weekly: { zh: "周配额", en: "Weekly quota" },
  q_generic: { zh: "配额", en: "Quota" },
  q_reached: { zh: "用完", en: "reached" },
  q_left: { zh: "还剩", en: "resets in" },
  q_remaining: { zh: "剩余", en: "remaining" },
  q_low_title: { zh: "配额即将用尽", en: "Quota running low" },
  q_throttled: { zh: "服务限流，重试中", en: "Rate limited, retrying" },
  working: { zh: "处理中", en: "Working" },
  waiting_input: { zh: "等待输入", en: "Waiting for input" },
  failed: { zh: "执行失败", en: "Failed" },
};

let currentLang: Lang = "zh";

export function resolveLang(setting: LangSetting): Lang {
  if (setting === "zh" || setting === "en") return setting;
  const nav = typeof navigator !== "undefined" ? navigator.language : "en";
  return nav.toLowerCase().startsWith("zh") ? "zh" : "en";
}

export function setLang(setting: LangSetting) {
  currentLang = resolveLang(setting);
}

export function t(key: keyof typeof T): string {
  return T[key]?.[currentLang] ?? String(key);
}

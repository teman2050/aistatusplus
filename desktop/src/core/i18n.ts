export type Lang = "zh" | "en";
export type LangSetting = "auto" | "zh" | "en";

type Dict = Record<string, { zh: string; en: string }>;

const T: Dict = {
  idle: { zh: "空闲", en: "Idle" },
  online: { zh: "在线", en: "Online" },
  lost: { zh: "失联，等待恢复", en: "Lost, reconnecting" },
  no_tools: { zh: "还没检测到 AI 工具", en: "No AI tools detected yet" },
  onboard_hint: {
    zh: "打开 Claude Code / ChatGPT / Grok Build 就会自动出现；状态板会自动接入（可在下方开关中关闭）。",
    en: "Open Claude Code / ChatGPT / Grok Build and they'll show up here. Hooks are connected automatically (see the toggles below).",
  },
  sec_status: { zh: "状态", en: "Status" },
  sec_floating: { zh: "悬浮窗", en: "Floating window" },
  sec_appearance: { zh: "外观", en: "Appearance" },
  sec_tools: { zh: "工具", en: "Tools" },
  sec_general: { zh: "通用", en: "General" },
  show_floating: { zh: "显示悬浮窗", en: "Show floating window" },
  floating_ui: { zh: "桌面界面", en: "Desktop UI" },
  floating_classic: { zh: "经典", en: "Classic" },
  floating_hud: { zh: "仪表", en: "HUD" },
  view_mode: { zh: "显示模式", en: "View" },
  mode_normal: { zh: "正常", en: "Normal" },
  mode_compact: { zh: "折叠", en: "Compact" },
  mode_full: { zh: "完整", en: "Full" },
  mode_hint: {
    zh: "点标题 AIStatus+ 依次切换：正常 → 折叠 → 完整。完整模式显示所有电脑的进度、配额和 token 用量。",
    en: "Click the AIStatus+ title to cycle: normal → compact → full. Full shows every computer's progress, quota, and token usage.",
  },
  sec_quota_left: { zh: "配额剩余", en: "Quota left" },
  // 自然月标注：配额行右侧那个数是「本配额窗口期内」的 token，这里是自然日/自然月的台账，两者口径不同
  sec_tokens: { zh: "Token 用量", en: "Token usage" },
  usage_today: { zh: "今日", en: "Today" },
  usage_month: { zh: "本月", en: "Month" },
  node_offline: { zh: "离线", en: "Offline" },
  no_nodes: { zh: "还没有电脑上报", en: "No machines reporting yet" },
  machines: { zh: "台", en: "machines" },
  no_data: { zh: "暂无数据", en: "No data yet" },
  opacity: { zh: "透明度", en: "Opacity" },
  always_on_top: { zh: "窗口置顶", en: "Always on top" },
  theme: { zh: "主题", en: "Theme" },
  dark: { zh: "深色", en: "Dark" },
  light: { zh: "浅色", en: "Light" },
  language: { zh: "语言", en: "Language" },
  menubar_progress: { zh: "菜单栏显示进度（最多 4）", en: "Menu-bar progress (max 4)" },
  launch_at_login: { zh: "开机自启", en: "Launch at login" },
  claude_hooks: { zh: "自动接入 Claude Code", en: "Auto-connect Claude Code" },
  codex_notify: { zh: "自动接入 ChatGPT", en: "Auto-connect ChatGPT" },
  cursor_hooks: { zh: "自动接入 Grok Build", en: "Auto-connect Grok Build" },
  network_probe: { zh: "网络探测", en: "Network probe" },
  sec_device: { zh: "硬件显示端", en: "Hardware display" },
  device_api: { zh: "局域网设备 API（ESP32 等）", en: "LAN device API (ESP32 etc.)" },
  device_addr: { zh: "设备地址", en: "Device address" },
  device_hint: {
    zh: "设备通过 UDP 广播自动发现本机，无需填 IP。",
    en: "Devices auto-discover this PC via UDP broadcast.",
  },
  sec_relay: { zh: "云聚合（中转）", en: "Cloud relay" },
  relay_token: { zh: "中转令牌", en: "Relay token" },
  relay_denied: {
    zh: "中转令牌不对，只显示本机",
    en: "Relay token rejected — this machine only",
  },
  relay_unreachable: { zh: "连不上中转，只显示本机", en: "Relay unreachable — this machine only" },
  node_name: { zh: "本机名", en: "This machine" },
  relay_hint: {
    zh: "使用默认中转地址；一个令牌同时用于上传本机状态和读取所有电脑的汇总。令牌留空 = 只显示本机。",
    en: "Uses the default relay. One token reports this computer and reads the combined status. Empty token = this machine only.",
  },
  local_note: { zh: "本地运行 · 不联网", en: "Local only · offline" },
  quit: { zh: "退出", en: "Quit" },
  net_down: { zh: "断网", en: "Offline" },
  net_flaky: { zh: "网络抖动", en: "Unstable" },
  q_5h: { zh: "会话配额", en: "Session quota" },
  q_weekly: { zh: "周配额", en: "Weekly quota" },
  q_generic: { zh: "配额", en: "Quota" },
  q_reached: { zh: "用完", en: "reached" },
  q_left: { zh: "还剩", en: "resets in" },
  q_remaining: { zh: "剩余", en: "remaining" },
  q_low_title: { zh: "配额即将用尽", en: "Quota running low" },
  q_restored: { zh: "配额已恢复", en: "Quota restored" },
  q_exhausted: { zh: "配额耗尽", en: "Quota exhausted" },
  q_win_h5: { zh: "5h", en: "5h" },
  q_win_normal: { zh: "正常", en: "Normal" },
  q_win_weekly: { zh: "周", en: "Week" },
  q_win_spark: { zh: "Spark", en: "Spark" },
  q_win_month: { zh: "月", en: "Month" },
  q_promotional_credit: { zh: "用量余额", en: "Usage balance" },
  q_prepaid_credit: { zh: "预付余额", en: "Prepaid credit" },
  q_reset_credits: { zh: "重置卡", en: "Reset cards" },
  q_cards_available: { zh: "可用", en: "Available" },
  q_cards_earned: { zh: "累计获得", en: "Total earned" },
  q_cards_expiry: { zh: "最近到期", en: "Next expiry" },
  q_cards_unknown: { zh: "未知", en: "Unknown" },
  q_cards_granted: { zh: "获得", en: "Granted" },
  q_cards_expires: { zh: "到期", en: "Expires" },
  q_cards_waiting: { zh: "等待账户同步，请确认 Codex 已登录", en: "Waiting for sync. Check that Codex is signed in." },
  q_valid_until: { zh: "有效期", en: "Valid until" },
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

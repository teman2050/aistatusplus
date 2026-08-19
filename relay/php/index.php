<?php
// AIStatus+ 云中转 relay（PHP + JSON 文件，宝塔友好）。桌面端用一个中转令牌完成上报与汇总读取。
// 逻辑与已验证的 Rust 版（relay/src/main.rs）一致。
//
// 端点：GET / -> 看板 | GET /api/ping | POST /api/node/report | GET /api/nodes/summary
//       GET/POST /api/admin/tokens | POST /api/admin/tokens/delete | POST /api/node/delete
// 路由靠前端控制器 + 宝塔"伪静态"把请求转发到 index.php（见 README）。

// API 绝不能把 PHP warning/notice 输出到响应体（否则会把 HTML 混进 JSON，破坏解析）。
@ini_set('display_errors', '0');
error_reporting(E_ALL & ~E_DEPRECATED & ~E_STRICT);

$cfg = require __DIR__ . '/config.php';

header('Content-Type: application/json; charset=utf-8');
header('Access-Control-Allow-Origin: *');
header('Access-Control-Allow-Methods: GET, POST, OPTIONS');
header('Access-Control-Allow-Headers: Content-Type, X-Token');
// 接口/页面一律禁止缓存 —— 从服务端堵死，浏览器和 Cloudflare 都不会缓存任何响应。
header('Cache-Control: no-store, no-cache, must-revalidate, max-age=0');
header('Pragma: no-cache');

$method = $_SERVER['REQUEST_METHOD'] ?? 'GET';
if ($method === 'OPTIONS') { http_response_code(204); exit; }

$path = rtrim(parse_url($_SERVER['REQUEST_URI'] ?? '/', PHP_URL_PATH) ?: '/', '/');
if ($path === '') $path = '/';

$V = (int)$cfg['protocol_v'];
$secure = ($cfg['access_token'] !== '');
$now = time();
$dataDir = rtrim((string)$cfg['data_dir'], '/');
$nodesFile = $dataDir . '/nodes.json';
$tokensFile = $dataDir . '/tokens.json';

function out(int $code, array $arr): void {
    http_response_code($code);
    header('Content-Type: application/json; charset=utf-8');
    echo json_encode($arr, JSON_UNESCAPED_UNICODE | JSON_UNESCAPED_SLASHES);
    exit;
}
function req_token() {
    if (isset($_GET['token'])) return (string)$_GET['token'];
    $h = $_SERVER['HTTP_X_TOKEN'] ?? null;
    return is_string($h) ? $h : null;
}
function access_ok(array $cfg, $token): bool {
    return $cfg['access_token'] === '' || (is_string($token) && hash_equals((string)$cfg['access_token'], $token));
}
// 节点状态读写使用同一个令牌。access token 可读写；旧设备 token 也只兼容 report/summary，
// 不能通过 access_ok，因此不会获得管理、删除或用量接口权限。
function report_or_summary_ok(array $cfg, array $tokens, $token): bool {
    return access_ok($cfg, $token) || (is_string($token) && isset($tokens[$token]));
}
function compare_tools(array $a, array $b): int {
    static $order = ['claude_code' => 0, 'codex' => 1, 'cursor' => 2];
    $aId = (string)($a['id'] ?? $a['tool_id'] ?? '');
    $bId = (string)($b['id'] ?? $b['tool_id'] ?? '');
    $aOrder = $order[$aId] ?? count($order);
    $bOrder = $order[$bId] ?? count($order);
    return ($aOrder <=> $bOrder) ?: strcmp($aId, $bId);
}

function normalize_tool_names(array $body): array {
    if (!is_array($body['tools'] ?? null)) return $body;
    foreach ($body['tools'] as &$tool) {
        if (is_array($tool) && ($tool['tool_id'] ?? '') === 'codex') {
            $tool['tool_name'] = 'ChatGPT';
        }
    }
    unset($tool);
    return $body;
}
function body_json() {
    $raw = file_get_contents('php://input');
    $raw = ltrim((string)$raw, "\xEF\xBB\xBF \t\r\n");
    $b = json_decode($raw, true);
    return is_array($b) ? $b : null;
}
function load_json(string $file): array {
    if (!is_file($file)) return [];
    $fp = @fopen($file, 'r');
    if (!$fp) return [];
    @flock($fp, LOCK_SH);
    $raw = stream_get_contents($fp);
    @flock($fp, LOCK_UN);
    fclose($fp);
    $d = json_decode((string)$raw, true);
    return is_array($d) ? $d : [];
}
function update_json(string $file, callable $fn): bool {
    $dir = dirname($file);
    if (!is_dir($dir) && !@mkdir($dir, 0775, true) && !is_dir($dir)) return false;
    $fp = @fopen($file, 'c+');
    if (!$fp) return false;
    @flock($fp, LOCK_EX);
    $raw = stream_get_contents($fp);
    $d = json_decode((string)$raw, true);
    if (!is_array($d)) $d = [];
    $d = $fn($d);
    rewind($fp);
    ftruncate($fp, 0);
    fwrite($fp, json_encode($d, JSON_UNESCAPED_UNICODE | JSON_UNESCAPED_SLASHES));
    fflush($fp);
    @flock($fp, LOCK_UN);
    fclose($fp);
    return true;
}

/// Same locked JSON update, but the callback returns null when the current document already
/// contains the fact. This keeps unchanged 5-second reports from rewriting the monthly ledger.
function update_json_if_changed(string $file, callable $fn): bool {
    $dir = dirname($file);
    if (!is_dir($dir) && !@mkdir($dir, 0775, true) && !is_dir($dir)) return false;
    $fp = @fopen($file, 'c+');
    if (!$fp) return false;
    if (!@flock($fp, LOCK_EX)) { fclose($fp); return false; }
    $raw = stream_get_contents($fp);
    if ($raw === false) {
        @flock($fp, LOCK_UN);
        fclose($fp);
        return false;
    }
    $current = json_decode((string)$raw, true);
    if (!is_array($current)) {
        if (trim((string)$raw) !== '') {
            // Never turn a damaged history file into an empty valid one; preserve it for recovery.
            @flock($fp, LOCK_UN);
            fclose($fp);
            return false;
        }
        $current = [];
    }
    $next = $fn($current);
    if ($next === null) {
        @flock($fp, LOCK_UN);
        fclose($fp);
        return true;
    }
    if (!is_array($next)) {
        @flock($fp, LOCK_UN);
        fclose($fp);
        return false;
    }
    $json = json_encode($next, JSON_UNESCAPED_UNICODE | JSON_UNESCAPED_SLASHES);
    $ok = is_string($json) && rewind($fp) && ftruncate($fp, 0);
    $written = $ok ? fwrite($fp, $json) : false;
    $ok = $written !== false && $written === strlen($json) && fflush($fp);
    @flock($fp, LOCK_UN);
    fclose($fp);
    return $ok;
}

/// Display names are not identities. This compact form only exists to repair old records that
/// predate token-bound identity (for example `Win Home` and `winhome`). New arbitrary renames are
/// matched through the registered device token's last node_id instead.
function canonical_machine_name(string $name): string {
    $trimmed = trim($name);
    $compact = preg_replace('/\s+/u', '', $trimmed);
    return strtolower(is_string($compact) ? $compact : $trimmed);
}

// ================= token 用量台账 =================
// 按月分片：data/usage-YYYY-MM.json，形如
//   { "2026-07-15": { "<node_id>": { "claude_code": 1240000, "codex": 470000 } } }
// 数据量极小（6 台 × 6 个 AI × 31 天 ≈ 1100 个数字/月），不需要数据库。
//
// 写入规则是【取最大值】，不是累加 —— 节点报的 d 是「今天到目前为止累计」，一个只增不减、
// 本地午夜归零的计数器。累加的话，中转重启 / 节点重发 / 报文乱序 任何一种都会让当天翻倍；
// 取 max 是幂等的，怎么重放都不会错。（桌面端那边反过来：它拿到的是会话累计值，必须算增量。）

/// 月份/日期直接拼进文件名 —— 必须严格校验，否则 "../../x" 就是路径穿越。
function usage_valid_month(string $m): bool { return (bool)preg_match('/^\d{4}-\d{2}$/', $m); }
function usage_valid_day(string $d): bool { return (bool)preg_match('/^\d{4}-\d{2}-\d{2}$/', $d); }
function usage_valid_id(string $s): bool { return (bool)preg_match('/^[A-Za-z0-9_.\-]{1,64}$/', $s); }
function usage_valid_model_id(string $s): bool { return (bool)preg_match('/^[A-Za-z0-9_.\-]{1,128}$/', $s); }
function usage_file(string $dir, string $month): string { return $dir . '/usage-' . $month . '.json'; }
function usage_models_file(string $dir, string $month): string { return $dir . '/usage-models-' . $month . '.json'; }

/// Return the part of an authoritative legacy tool total not covered by valid model buckets.
/// An existing `unknown` bucket participates in the known sum, so callers add only this residual.
function usage_unknown_residual(int $toolTotal, array $models): int {
    $known = 0;
    foreach ($models as $modelId => $v) {
        if (!usage_valid_model_id((string)$modelId)) continue;
        $tokens = max(0, (int)$v);
        $known += $tokens;
    }
    return max(0, $toolTotal - $known);
}

/// 把一次上报的 usage 折进台账。返回 false 表示载荷没有可用的 usage（老版本桌面端）。
function usage_fold(string $dir, string $nodeId, array $body): bool {
    $u = $body['usage'] ?? null;
    if (!is_array($u)) return false;
    $day = (string)($u['day'] ?? '');
    $month = (string)($u['month'] ?? '');
    $tools = $u['tools'] ?? null;
    if (!usage_valid_day($day) || !usage_valid_month($month) || !is_array($tools)) return false;
    // 日期必须落在它自己声明的月份里，别让人拿 day 往别的月份的文件里塞数
    if (strpos($day, $month) !== 0) return false;

    $incoming = [];
    foreach ($tools as $t) {
        if (!is_array($t)) continue;
        $id = (string)($t['id'] ?? '');
        if (!usage_valid_id($id)) continue;
        $d = (int)($t['d'] ?? 0);
        if ($d > 0) $incoming[$id] = $d;
    }
    if (!$incoming) return false;

    // 先读一眼：没有任何值会变大就不写盘（每台每 5s 上报一次，别把磁盘当打字机）。
    // 就算这里和并发写撞车丢了一次更新也无所谓 —— max 语义下，5 秒后的下一次上报会自愈。
    $file = usage_file($dir, $month);
    $cur = load_json($file);
    $need = false;
    foreach ($incoming as $id => $d) {
        if ((int)($cur[$day][$nodeId][$id] ?? 0) < $d) { $need = true; break; }
    }
    if (!$need) return true;

    update_json($file, function (array $led) use ($day, $nodeId, $incoming): array {
        foreach ($incoming as $id => $d) {
            $prev = (int)($led[$day][$nodeId][$id] ?? 0);
            if ($d > $prev) $led[$day][$nodeId][$id] = $d;   // 取最大值，只增不减
        }
        return $led;
    });
    return true;
}

/// Fold optional per-model daily watermarks into a separate ledger, preserving the legacy tool ledger.
/// Shape: day -> node -> tool -> model -> daily cumulative tokens.
function usage_models_fold(string $dir, string $nodeId, array $body): bool {
    $u = $body['usage'] ?? null;
    if (!is_array($u)) return false;
    $day = (string)($u['day'] ?? '');
    $month = (string)($u['month'] ?? '');
    $tools = $u['tools'] ?? null;
    if (!usage_valid_day($day) || !usage_valid_month($month) || !is_array($tools)) return false;
    if (strpos($day, $month) !== 0) return false;

    $incoming = [];
    foreach ($tools as $t) {
        if (!is_array($t)) continue;
        $toolId = (string)($t['id'] ?? '');
        $models = $t['models'] ?? null;
        if (!usage_valid_id($toolId) || !is_array($models)) continue;
        foreach ($models as $m) {
            if (!is_array($m)) continue;
            $modelId = (string)($m['id'] ?? '');
            $d = (int)($m['d'] ?? 0);
            if (usage_valid_model_id($modelId) && $d > 0) $incoming[$toolId][$modelId] = $d;
        }
    }
    if (!$incoming) return false; // old desktop payloads have no models and remain valid

    $file = usage_models_file($dir, $month);
    $cur = load_json($file);
    $need = false;
    foreach ($incoming as $toolId => $models) {
        foreach ($models as $modelId => $d) {
            if ((int)($cur[$day][$nodeId][$toolId][$modelId] ?? 0) < $d) { $need = true; break 2; }
        }
    }
    if (!$need) return true;

    update_json($file, function (array $led) use ($day, $nodeId, $incoming): array {
        foreach ($incoming as $toolId => $models) {
            foreach ($models as $modelId => $d) {
                $prev = (int)($led[$day][$nodeId][$toolId][$modelId] ?? 0);
                if ($d > $prev) $led[$day][$nodeId][$toolId][$modelId] = $d;
            }
        }
        return $led;
    });
    return true;
}

/// 记住 id → 显示名（节点下线、令牌删除之后，历史曲线的图例还得叫得出名字）。
function usage_names(string $dir, string $nodeId, array $body): void {
    $file = $dir . '/usage-names.json';
    $cur = load_json($file);
    $nodeName = (string)($body['name'] ?? '');
    $want = [];
    if ($nodeName !== '' && ($cur['nodes'][$nodeId] ?? '') !== $nodeName) $want['nodes'][$nodeId] = $nodeName;
    $tools = $body['tools'] ?? null;
    if (!is_array($tools)) $tools = [];   // 脏载荷不能让 foreach 抛 warning（会把 HTML 混进 JSON 响应）
    foreach ($tools as $t) {
        if (!is_array($t)) continue;
        $id = (string)($t['tool_id'] ?? '');
        $nm = (string)($t['tool_name'] ?? '');
        if ($id === '' || $nm === '' || !usage_valid_id($id)) continue;
        if (($cur['tools'][$id] ?? '') !== $nm) $want['tools'][$id] = $nm;
    }
    if (!$want) return;   // 没变就不写
    update_json($file, function (array $m) use ($want): array {
        foreach ($want as $kind => $pairs) {
            foreach ($pairs as $k => $v) $m[$kind][$k] = $v;
        }
        return $m;
    });
}

/// Merge two copies of one physical device's cumulative watermarks. Token/model ledgers contain
/// numbers, while quota ledgers contain nested {p,r} objects; recursively taking the maximum is
/// idempotent and prevents a rename from doubling the same device's usage.
function usage_merge_watermarks($current, $incoming) {
    if (is_array($current) && is_array($incoming)) {
        foreach ($incoming as $key => $value) {
            $current[$key] = array_key_exists($key, $current)
                ? usage_merge_watermarks($current[$key], $value)
                : $value;
        }
        return $current;
    }
    if (is_numeric($current) && is_numeric($incoming)) return max((int)$current, (int)$incoming);
    return $incoming;
}

/// Move every historical ledger bucket from replaced node ids to the latest node id. This runs
/// only when a registered device token or the legacy compact-name repair identifies one machine.
function usage_rekey_nodes(string $dir, array $oldIds, string $newId, string $newName): void {
    $oldIds = array_values(array_unique(array_filter($oldIds, fn($id) => is_string($id) && $id !== '' && $id !== $newId)));
    if (!$oldIds) return;

    $files = glob($dir . '/usage-*.json') ?: [];
    foreach ($files as $file) {
        $base = basename($file);
        if (!preg_match('/^usage-(?:(?:models|quota)-)?\d{4}-\d{2}\.json$/', $base)) continue;
        $probe = load_json($file);
        $hasOld = false;
        foreach ($probe as $byNode) {
            if (!is_array($byNode)) continue;
            foreach ($oldIds as $oldId) {
                if (array_key_exists($oldId, $byNode)) { $hasOld = true; break 2; }
            }
        }
        if (!$hasOld) continue;
        update_json($file, function (array $ledger) use ($oldIds, $newId): array {
            foreach ($ledger as $day => $byNode) {
                if (!is_array($byNode)) continue;
                foreach ($oldIds as $oldId) {
                    if (!array_key_exists($oldId, $byNode)) continue;
                    $byNode[$newId] = usage_merge_watermarks($byNode[$newId] ?? [], $byNode[$oldId]);
                    unset($byNode[$oldId]);
                }
                $ledger[$day] = $byNode;
            }
            return $ledger;
        });
    }

    $namesFile = $dir . '/usage-names.json';
    update_json($namesFile, function (array $names) use ($oldIds, $newId, $newName): array {
        foreach ($oldIds as $oldId) unset($names['nodes'][$oldId]);
        if ($newName !== '') $names['nodes'][$newId] = $newName;
        return $names;
    });
}

/// 记录每个工具的「周额度已用 %」到按月分片 data/usage-quota-YYYY-MM.json：
///   { "2026-07-15": { "<node>": { "claude_code": {"p":40,"r":1784...}, "codex": {"p":78,...} } } }
/// 和 token 一样【取当天最大值】——周 % 在一周内基本单调上升，取 max 抗乱序/重启。
/// 数据来自上报载荷里 tools[].quota_usage.week_used（Claude 由油猴脚本注入，Codex 本地读到）。
function usage_quota_fold(string $dir, string $nodeId, array $body): void {
    $tools = $body['tools'] ?? null;
    if (!is_array($tools)) return;
    $day = date('Y-m-d');
    $month = substr($day, 0, 7);
    if (!usage_valid_month($month)) return;
    $incoming = [];
    foreach ($tools as $t) {
        if (!is_array($t)) continue;
        $id = (string)($t['tool_id'] ?? '');
        if (!usage_valid_id($id)) continue;
        $qu = $t['quota_usage'] ?? null;
        if (!is_array($qu)) continue;
        $p = (float)($qu['week_used'] ?? 0);
        if ($p <= 0) continue;                 // 没有周额度数据的工具（如 Cursor）不记
        $incoming[$id] = ['p' => (int)round($p), 'r' => (int)($qu['week_reset'] ?? 0)];
    }
    if (!$incoming) return;
    $file = $dir . '/usage-quota-' . $month . '.json';
    update_json($file, function (array $led) use ($day, $nodeId, $incoming): array {
        foreach ($incoming as $id => $v) {
            $prev = (int)($led[$day][$nodeId][$id]['p'] ?? 0);
            if ($v['p'] >= $prev) $led[$day][$nodeId][$id] = $v;   // 取最大 %
        }
        return $led;
    });
}

// ================= 配额事实台账 =================
// nodes.json 只是最新节点快照，会按 prune_ttl 清理；额度重置、促销额度、重置卡等
// 服务商事实不能随节点离线一起消失。按月保存“发生变化时的真实快照”：
//   quota-facts-YYYY-MM.json
//   { "2026-07-28": { "<node>": { "<tool>": [
//       {"observed_at":1785...,"node_name":"Win","facts":{"week_used":27.5,...}}
//   ] } } }
//
// 只接受明确的白名单字段：不保存 cookie、请求正文、任务内容或未知扩展字段。
// 缺失字段不补零；0% + reset=0 是客户端的“没有这个窗口”，也不写成真实额度。
const RESET_CREDIT_VALIDITY_SECONDS = 7 * 24 * 60 * 60;

function quota_facts_file(string $dir, string $month): string {
    return $dir . '/quota-facts-' . $month . '.json';
}

function quota_fact_percent($value): ?float {
    if (!is_int($value) && !is_float($value)) return null;
    $number = (float)$value;
    return is_finite($number) && $number >= 0.0 && $number <= 100.0 ? $number : null;
}

function quota_fact_int($value, int $max = PHP_INT_MAX): ?int {
    if (!is_int($value) && !is_float($value)) return null;
    $number = (float)$value;
    if (!is_finite($number) || $number < 0 || $number > $max || floor($number) !== $number) return null;
    return (int)$number;
}

function quota_fact_credit($value): ?string {
    if (!is_string($value)) return null;
    $credit = trim(preg_replace('/\s+/u', ' ', $value) ?? $value);
    if ($credit === '' || strlen($credit) > 64) return null;
    return $credit;
}

function quota_fact_blocked_hint($value): ?string {
    if (!is_string($value)) return null;
    $hint = trim($value);
    if ($hint === '' || strlen($hint) > 96) return null;
    return $hint;
}

/// Reduce one quota_usage object to provider facts only. A real freshly reset 0% window is kept
/// because it has a positive reset epoch; the all-zero compatibility sentinel is omitted.
function quota_fact_payload(array $quota): array {
    $facts = [];
    foreach (['h5', 'week', 'month'] as $window) {
        $usedKey = $window . '_used';
        $resetKey = $window . '_reset';
        if (!array_key_exists($usedKey, $quota) || !array_key_exists($resetKey, $quota)) continue;
        $used = quota_fact_percent($quota[$usedKey]);
        $reset = quota_fact_int($quota[$resetKey]);
        if ($used === null || $reset === null || $reset <= 0) continue;
        $facts[$usedKey] = $used;
        $facts[$resetKey] = $reset;
    }

    $credit = array_key_exists('promotional_credit', $quota)
        ? quota_fact_credit($quota['promotional_credit'])
        : quota_fact_credit($quota['current_balance'] ?? null);
    if ($credit !== null) $facts['promotional_credit'] = $credit;

    if (array_key_exists('reset_credits', $quota)) {
        $cards = quota_fact_int($quota['reset_credits'], 10000);
        if ($cards !== null) {
            $facts['reset_credits'] = $cards; // 0 is a real provider reading and must survive.
            if (array_key_exists('reset_credits_expire_at', $quota)) {
                $expiry = quota_fact_int($quota['reset_credits_expire_at']);
                if ($expiry !== null) {
                    $facts['reset_credits_expire_at'] = $expiry;
                    // Reset credits are valid for seven days. Keep the inferred grant/reset
                    // moment beside the provider expiry so the historical meaning survives even
                    // after the live card disappears. The field name remains explicit about the
                    // inference; this is not presented as a provider-supplied timestamp.
                    if ($cards > 0 && $expiry >= RESET_CREDIT_VALIDITY_SECONDS) {
                        $facts['reset_credits_inferred_at'] =
                            $expiry - RESET_CREDIT_VALIDITY_SECONDS;
                    }
                }
            }
        }
    }
    if (array_key_exists('reset_credits_total_earned', $quota)) {
        $totalEarned = quota_fact_int($quota['reset_credits_total_earned']);
        if ($totalEarned !== null) $facts['reset_credits_total_earned'] = $totalEarned;
    }

    if ($facts && array_key_exists('authoritative', $quota) && is_bool($quota['authoritative'])) {
        $facts['authoritative'] = $quota['authoritative'];
    }
    return $facts;
}

/// Read both report shapes. New desktops send resident quota_usage at the node root; older builds
/// only attach it to tools[]. Resident fields win, while a live quota block is kept from tools[].
function quota_fact_reports(array $body): array {
    $reports = [];
    $blockedById = [];
    $tools = is_array($body['tools'] ?? null) ? $body['tools'] : [];
    foreach ($tools as $tool) {
        if (!is_array($tool)) continue;
        $id = (string)($tool['tool_id'] ?? '');
        if (!usage_valid_id($id)) continue;
        if (is_array($tool['quota_usage'] ?? null)) $reports[$id] = $tool['quota_usage'];
        $blocked = quota_fact_blocked_hint($tool['quota'] ?? null);
        if ($blocked !== null) $blockedById[$id] = $blocked;
    }
    $resident = is_array($body['quota_usage'] ?? null) ? $body['quota_usage'] : [];
    foreach ($resident as $id => $quota) {
        $id = (string)$id;
        if (!usage_valid_id($id) || !is_array($quota)) continue;
        $reports[$id] = array_replace($reports[$id] ?? [], $quota);
    }

    $facts = [];
    foreach ($reports as $id => $quota) {
        $payload = quota_fact_payload($quota);
        if (isset($blockedById[$id])) $payload['blocked_quota'] = $blockedById[$id];
        if ($payload) $facts[$id] = $payload;
    }
    // A blocked tool may have no numeric quota_usage yet; the raw reset hint is still a fact.
    foreach ($blockedById as $id => $blocked) {
        if (!isset($facts[$id])) $facts[$id] = ['blocked_quota' => $blocked];
    }
    return $facts;
}

function quota_latest_facts(array $ledger, string $nodeId, string $toolId): ?array {
    $days = array_keys($ledger);
    rsort($days, SORT_STRING);
    foreach ($days as $day) {
        $events = $ledger[$day][$nodeId][$toolId] ?? [];
        if (!is_array($events)) continue;
        for ($index = count($events) - 1; $index >= 0; $index--) {
            $facts = is_array($events[$index] ?? null) ? ($events[$index]['facts'] ?? null) : null;
            if (is_array($facts)) return $facts;
        }
    }
    return null;
}

/// Describe only what the provider count proves. An increase means the available count went up;
/// a decrease is not labeled "used" because it could also have been withdrawn or expired.
function quota_counter_change(string $key, ?array $previous, array $current): ?array {
    if (!array_key_exists($key, $current)) return null;
    $currentCount = (int)$current[$key];
    if ($previous === null || !array_key_exists($key, $previous)) {
        return [
            'kind' => 'observed',
            'previous' => null,
            'current' => $currentCount,
            'delta' => null,
        ];
    }
    $previousCount = (int)$previous[$key];
    if ($previousCount === $currentCount) return null;
    $delta = $currentCount - $previousCount;
    return [
        'kind' => $delta > 0 ? 'increased' : 'decreased',
        'previous' => $previousCount,
        'current' => $currentCount,
        'delta' => $delta,
    ];
}

/// Append at most one observation per changed fact set. The equality check happens under the same
/// file lock as the write, so concurrent reports cannot duplicate an unchanged snapshot.
function quota_facts_fold(
    string $dir,
    string $nodeId,
    array $body,
    ?int $observedAt = null
): bool {
    $incoming = quota_fact_reports($body);
    if (!$incoming) return true;
    $observedAt = $observedAt ?? time();
    $day = date('Y-m-d', $observedAt);
    $month = substr($day, 0, 7);
    if (!usage_valid_day($day) || !usage_valid_month($month)) return false;
    $nodeName = trim((string)($body['name'] ?? ''));

    return update_json_if_changed(
        quota_facts_file($dir, $month),
        function (array $ledger) use ($day, $nodeId, $nodeName, $observedAt, $incoming) {
            $changed = false;
            foreach ($incoming as $toolId => $facts) {
                $events = $ledger[$day][$nodeId][$toolId] ?? [];
                if (!is_array($events)) $events = [];
                $previousFacts = quota_latest_facts($ledger, $nodeId, $toolId);
                if ($previousFacts == $facts) continue;
                $event = [
                    'observed_at' => $observedAt,
                    'node_name' => $nodeName,
                    'facts' => $facts,
                ];
                $creditsChange = quota_counter_change('reset_credits', $previousFacts, $facts);
                if ($creditsChange !== null) $event['reset_credits_change'] = $creditsChange;
                $earnedChange = quota_counter_change(
                    'reset_credits_total_earned',
                    $previousFacts,
                    $facts
                );
                if ($earnedChange !== null) {
                    $event['reset_credits_total_earned_change'] = $earnedChange;
                }
                $events[] = $event;
                $ledger[$day][$nodeId][$toolId] = $events;
                $changed = true;
            }
            return $changed ? $ledger : null;
        }
    );
}

/// Build a chronological history of quota-window resets from immutable provider snapshots.
/// A changed expiry is confirmation that the provider opened a new window. For 5h/week windows,
/// the reset moment is derived from the new expiry and the provider-defined duration; the previous
/// window's highest observed usage is retained so a reset can be shown as e.g. "40% → 0%".
/// A large usage drop with the same expiry is retained separately as suspected, never confirmed.
function quota_window_reset_history(string $dir): array {
    $durations = ['h5' => 5 * 60 * 60, 'week' => 7 * 24 * 60 * 60, 'month' => 0];
    $samples = [];
    $files = glob($dir . '/quota-facts-*.json') ?: [];
    sort($files, SORT_STRING);

    foreach ($files as $file) {
        if (!preg_match('/quota-facts-\d{4}-\d{2}\.json$/', basename($file))) continue;
        foreach (load_json($file) as $day => $byNode) {
            if (!usage_valid_day((string)$day) || !is_array($byNode)) continue;
            foreach ($byNode as $nodeId => $byTool) {
                if (!is_array($byTool)) continue;
                foreach ($byTool as $toolId => $events) {
                    $toolId = (string)$toolId;
                    if (!usage_valid_id($toolId) || !is_array($events)) continue;
                    foreach ($events as $event) {
                        if (!is_array($event) || !is_array($event['facts'] ?? null)) continue;
                        $facts = $event['facts'];
                        $observedAt = quota_fact_int($event['observed_at'] ?? null);
                        if ($observedAt === null || $observedAt <= 0) continue;
                        foreach ($durations as $window => $duration) {
                            $used = quota_fact_percent($facts[$window . '_used'] ?? null);
                            $expiry = quota_fact_int($facts[$window . '_reset'] ?? null);
                            if ($used === null || $expiry === null || $expiry <= 0) continue;
                            $nodeName = trim((string)($event['node_name'] ?? ''));
                            $samples[] = [
                                'stream' => (string)$nodeId . '|' . $toolId . '|' . $window,
                                'node' => $nodeName !== '' ? $nodeName : (string)$nodeId,
                                'tool_id' => $toolId,
                                'window' => $window,
                                'duration' => $duration,
                                'used' => $used,
                                'expires_at' => $expiry,
                                'observed_at' => $observedAt,
                                'reset_credits' =>
                                    quota_fact_int($facts['reset_credits'] ?? null, 10000),
                                'reset_credits_total_earned' =>
                                    quota_fact_int($facts['reset_credits_total_earned'] ?? null),
                            ];
                        }
                    }
                }
            }
        }
    }
    usort($samples, fn($a, $b) =>
        ($a['observed_at'] <=> $b['observed_at'])
        ?: strcmp($a['stream'], $b['stream'])
        ?: ($a['expires_at'] <=> $b['expires_at'])
    );

    $states = [];
    $rows = [];
    foreach ($samples as $sample) {
        $stream = $sample['stream'];
        if (!isset($states[$stream])) {
            $states[$stream] = [
                'expires_at' => $sample['expires_at'],
                'peak_used' => $sample['used'],
                'peak_observed_at' => $sample['observed_at'],
                'last_used' => $sample['used'],
                'last_observed_at' => $sample['observed_at'],
                'reset_credits' => $sample['reset_credits'],
                'reset_credits_total_earned' => $sample['reset_credits_total_earned'],
            ];
            continue;
        }
        $state = $states[$stream];
        // Ignore a stale response that moves a stream back to an already superseded expiry.
        if ($sample['expires_at'] < $state['expires_at']) continue;
        $expiryChanged = $sample['expires_at'] > $state['expires_at'];
        $largeDrop = !$expiryChanged && $sample['used'] <= $state['last_used'] - 5.0;
        if ($expiryChanged || $largeDrop) {
            $confirmed = $expiryChanged;
            $resetAt = $confirmed
                ? ($sample['duration'] > 0
                    ? $sample['expires_at'] - $sample['duration']
                    : $state['expires_at'])
                : $sample['observed_at'];
            $key = $confirmed
                ? 'confirmed|' . $sample['tool_id'] . '|' . $sample['window'] . '|' . $sample['expires_at']
                : 'suspected|' . $sample['tool_id'] . '|' . $sample['window'] . '|'
                    . $sample['expires_at'] . '|' . $sample['observed_at'];
            if (!isset($rows[$key])) {
                $rows[$key] = [
                    'tool_id' => $sample['tool_id'],
                    'window' => $sample['window'],
                    'confirmed' => $confirmed,
                    'reset_at' => $resetAt,
                    'observed_at' => $sample['observed_at'],
                    'used_before' => $state['peak_used'],
                    'used_after' => $sample['used'],
                    'recovered_pct' => max(0.0, $state['peak_used'] - $sample['used']),
                    'before_observed_at' => $state['peak_observed_at'],
                    'previous_expires_at' => $state['expires_at'],
                    'expires_at' => $sample['expires_at'],
                    'reset_credits_before' => $state['reset_credits'],
                    'reset_credits_after' => $sample['reset_credits'],
                    'total_earned_before' => $state['reset_credits_total_earned'],
                    'total_earned_after' => $sample['reset_credits_total_earned'],
                    'basis' => $confirmed
                        ? ($sample['duration'] > 0
                            ? 'new_expiry_minus_window'
                            : 'previous_expiry')
                        : 'usage_drop_same_expiry',
                    'nodes' => [],
                ];
            } else {
                $rows[$key]['used_before'] = max(
                    $rows[$key]['used_before'],
                    $state['peak_used']
                );
                $rows[$key]['used_after'] = min(
                    $rows[$key]['used_after'],
                    $sample['used']
                );
                $rows[$key]['recovered_pct'] = max(
                    0.0,
                    $rows[$key]['used_before'] - $rows[$key]['used_after']
                );
                $rows[$key]['observed_at'] = min(
                    $rows[$key]['observed_at'],
                    $sample['observed_at']
                );
            }
            if ($sample['node'] !== '') $rows[$key]['nodes'][$sample['node']] = true;
        }

        if ($expiryChanged || $largeDrop) {
            $state['expires_at'] = $sample['expires_at'];
            $state['peak_used'] = $sample['used'];
            $state['peak_observed_at'] = $sample['observed_at'];
        } elseif ($sample['used'] >= $state['peak_used']) {
            $state['peak_used'] = $sample['used'];
            $state['peak_observed_at'] = $sample['observed_at'];
        }
        $state['last_used'] = $sample['used'];
        $state['last_observed_at'] = $sample['observed_at'];
        $state['reset_credits'] = $sample['reset_credits'];
        $state['reset_credits_total_earned'] = $sample['reset_credits_total_earned'];
        $states[$stream] = $state;
    }

    $out = [];
    foreach ($rows as $row) {
        $row['nodes'] = array_keys($row['nodes']);
        sort($row['nodes'], SORT_NATURAL | SORT_FLAG_CASE);
        $out[] = $row;
    }
    usort($out, fn($a, $b) =>
        ($b['reset_at'] <=> $a['reset_at'])
        ?: ((int)$b['confirmed'] <=> (int)$a['confirmed'])
        ?: strcmp((string)$a['tool_id'], (string)$b['tool_id'])
    );
    return $out;
}

/// Return one row per distinct reset-credit expiry. Multiple computers can report the same account,
/// and every percentage movement can append another facts snapshot, so tool + expiry is the stable
/// dedupe key. Older ledgers predate reset_credits_inferred_at; derive the same value from expiry.
function quota_reset_history(string $dir): array {
    $files = glob($dir . '/quota-facts-*.json') ?: [];
    sort($files, SORT_STRING);
    $rows = [];

    foreach ($files as $file) {
        if (!preg_match('/quota-facts-\d{4}-\d{2}\.json$/', basename($file))) continue;
        foreach (load_json($file) as $day => $byNode) {
            if (!usage_valid_day((string)$day) || !is_array($byNode)) continue;
            foreach ($byNode as $nodeId => $byTool) {
                if (!is_array($byTool)) continue;
                foreach ($byTool as $toolId => $events) {
                    $toolId = (string)$toolId;
                    if (!usage_valid_id($toolId) || !is_array($events)) continue;
                    foreach ($events as $event) {
                        if (!is_array($event) || !is_array($event['facts'] ?? null)) continue;
                        $facts = $event['facts'];
                        $expiry = quota_fact_int($facts['reset_credits_expire_at'] ?? null);
                        $available = quota_fact_int($facts['reset_credits'] ?? null, 10000);
                        if ($expiry === null || $expiry < RESET_CREDIT_VALIDITY_SECONDS
                            || $available === null || $available <= 0) {
                            continue;
                        }
                        $inferred = quota_fact_int($facts['reset_credits_inferred_at'] ?? null);
                        $resetAt = $inferred !== null
                            ? $inferred
                            : $expiry - RESET_CREDIT_VALIDITY_SECONDS;
                        $observedAt = quota_fact_int($event['observed_at'] ?? null) ?? 0;
                        $key = $toolId . '|' . $expiry;
                        if (!isset($rows[$key])) {
                            $rows[$key] = [
                                'tool_id' => $toolId,
                                'reset_at' => $resetAt,
                                'expires_at' => $expiry,
                                'first_observed_at' => $observedAt,
                                'available' => $available,
                                'total_earned' => null,
                                'nodes' => [],
                                'inferred' => true,
                                'validity_days' => 7,
                            ];
                        } else {
                            if ($observedAt > 0
                                && ($rows[$key]['first_observed_at'] <= 0
                                    || $observedAt < $rows[$key]['first_observed_at'])) {
                                $rows[$key]['first_observed_at'] = $observedAt;
                            }
                            $rows[$key]['available'] = max($rows[$key]['available'], $available);
                        }
                        $totalEarned =
                            quota_fact_int($facts['reset_credits_total_earned'] ?? null);
                        if ($totalEarned !== null) {
                            $rows[$key]['total_earned'] = max(
                                (int)($rows[$key]['total_earned'] ?? 0),
                                $totalEarned
                            );
                        }
                        $nodeName = trim((string)($event['node_name'] ?? ''));
                        $nodeLabel = $nodeName !== '' ? $nodeName : (string)$nodeId;
                        if ($nodeLabel !== '') $rows[$key]['nodes'][$nodeLabel] = true;
                    }
                }
            }
        }
    }

    $out = [];
    foreach ($rows as $row) {
        $row['nodes'] = array_keys($row['nodes']);
        sort($row['nodes'], SORT_NATURAL | SORT_FLAG_CASE);
        $out[] = $row;
    }
    usort($out, fn($a, $b) =>
        ($b['reset_at'] <=> $a['reset_at'])
        ?: strcmp((string)$a['tool_id'], (string)$b['tool_id'])
    );
    return $out;
}

// Allow the CLI regression test to load the real helper functions without entering HTTP routing.
if (PHP_SAPI === 'cli' && getenv('AISP_RELAY_HELPER_TEST') === '1') return;

$token = req_token();

// ---- 看板首页 ----
if ($method === 'GET' && ($path === '/' || $path === '/board')) {
    header('Content-Type: text/html; charset=utf-8');
    $html = @file_get_contents(__DIR__ . '/board.html');
    echo $html !== false ? $html : '<!doctype html><meta charset="utf-8"><p>board.html 未上传</p>';
    exit;
}

if ($method === 'GET' && $path === '/api/ping') {
    out(200, ['ok' => true, 'app' => 'aistatusplus-relay', 'v' => $V, 'secure' => $secure]);
}

// ---- 上报（统一中转令牌）----
if ($method === 'POST' && $path === '/api/node/report') {
    $tokens = $secure ? load_json($tokensFile) : [];
    if (!report_or_summary_ok($cfg, $tokens, $token)) out(401, ['ok' => false, 'error' => 'unauthorized']);
    $body = body_json();
    if ($body === null) out(400, ['ok' => false, 'error' => 'bad json']);
    $id = (isset($body['id']) && is_string($body['id']) && $body['id'] !== '') ? $body['id'] : null;
    if ($id === null) out(400, ['ok' => false, 'error' => 'missing id']);
    // A registered device token owns one physical-device identity. If a reinstall/OS rename
    // changes the generated node id, replace its previous id and carry the history forward.
    // The shared access token is deliberately excluded because many computers may use it.
    $boundNodeId = ($secure && is_string($token) && isset($tokens[$token]))
        ? (string)($tokens[$token]['node_id'] ?? '')
        : '';
    $incomingName = (string)($body['name'] ?? '');
    $incomingNameKey = canonical_machine_name($incomingName);
    $replacedIds = [];
    if ($boundNodeId !== '' && $boundNodeId !== $id) $replacedIds[] = $boundNodeId;
    // One-time repair for history already split before token-bound replacement existed.
    if ($incomingNameKey !== '') {
        $knownNames = load_json($dataDir . '/usage-names.json');
        foreach (($knownNames['nodes'] ?? []) as $oldId => $oldName) {
            if ((string)$oldId !== $id && canonical_machine_name((string)$oldName) === $incomingNameKey) {
                $replacedIds[] = (string)$oldId;
            }
        }
    }
    $nodesSaved = update_json($nodesFile, function (array $nodes) use ($id, $body, $now, $cfg, $boundNodeId, $incomingNameKey, &$replacedIds): array {
        foreach ($nodes as $k => $n) {
            if (($now - (int)($n['ts'] ?? 0)) > (int)$cfg['prune_ttl']) { unset($nodes[$k]); continue; }
            if ((string)$k !== $id) {
                $oldBody = is_array($n['body'] ?? null) ? $n['body'] : [];
                $sameTokenDevice = $boundNodeId !== '' && (string)$k === $boundNodeId;
                $sameLegacyName = $incomingNameKey !== ''
                    && canonical_machine_name((string)($oldBody['name'] ?? '')) === $incomingNameKey;
                if ($sameTokenDevice || $sameLegacyName) {
                    $replacedIds[] = (string)$k;
                    unset($nodes[$k]);
                }
            }
        }
        $nodes[$id] = ['ts' => $now, 'body' => $body];
        return $nodes;
    });
    if (!$nodesSaved) out(500, ['ok' => false, 'error' => 'node store unavailable']);
    usage_rekey_nodes($dataDir, $replacedIds, $id, $incomingName);
    if ($secure && is_string($token) && isset($tokens[$token])) {
        update_json($tokensFile, function (array $tk) use ($token, $now, $id): array {
            if (isset($tk[$token])) { $tk[$token]['last_seen'] = $now; $tk[$token]['node_id'] = $id; }
            return $tk;
        });
    }
    // token 用量入台账（老版本桌面端不带 usage，静默跳过）
    usage_fold($dataDir, $id, $body);
    usage_models_fold($dataDir, $id, $body);
    usage_quota_fold($dataDir, $id, $body);  // 周额度 % 入历史
    if (!quota_facts_fold($dataDir, $id, $body, $now)) {
        out(500, ['ok' => false, 'error' => 'quota fact store unavailable']);
    }
    usage_names($dataDir, $id, $body);
    out(200, ['ok' => true, 'id' => $id]);
}

// ---- 重置时间历史（校验 access）----
// GET /api/quota/reset-history?limit=100
// reset_at is explicitly inferred from the provider expiry minus its seven-day validity.
if ($method === 'GET' && $path === '/api/quota/reset-history') {
    if (!access_ok($cfg, $token)) out(401, ['ok' => false, 'error' => 'unauthorized']);
    $limit = (int)($_GET['limit'] ?? 100);
    if ($limit < 1) $limit = 1;
    if ($limit > 500) $limit = 500;
    $windowEvents = quota_window_reset_history($dataDir);
    $creditEvents = quota_reset_history($dataDir);
    $total = count($windowEvents) + count($creditEvents);
    out(200, [
        'ok' => true,
        'v' => $V,
        'total' => $total,
        'window_total' => count($windowEvents),
        'credit_total' => count($creditEvents),
        'window_events' => array_slice($windowEvents, 0, $limit),
        'credit_events' => array_slice($creditEvents, 0, $limit),
        // Compatibility for older boards that only know the reset-credit event list.
        'events' => array_slice($creditEvents, 0, $limit),
    ]);
}

// ---- token 用量日序列（校验 access）----
// GET /api/usage/series?days=30
// 返回：按 AI 合并所有电脑的日序列（画折线），外加每个 AI 的各电脑来源拆分（同一条线上区分来源）。
if ($method === 'GET' && $path === '/api/usage/series') {
    if (!access_ok($cfg, $token)) out(401, ['ok' => false, 'error' => 'unauthorized']);
    $days = (int)($_GET['days'] ?? 30);
    if ($days < 1) $days = 1;
    if ($days > 366) $days = 366;

    // 台账里的「天」是【节点上报的本地日期】，而这里的时钟是【中转服务器的】—— 两者不是一回事。
    // 宝塔/VPS 的 PHP 常常没配 date.timezone、默认走 UTC；用户在 UTC+8 的话，每天有 8 小时
    // 「节点的今天」比「服务器的今天」快一天，那一天的用量就会掉出窗口，图上看不到今天。
    // 所以窗口的结束日取【服务器今天】和【台账里最新一天】的较大者；同时最多只容忍快 1 天，
    // 免得某台机器时钟乱飞（比如设成 2030 年）把整个窗口拖到没有数据的未来去。
    $loadMonths = function (array $months) use ($dataDir): array {
        $led = [];
        foreach (array_keys($months) as $m) {
            if (!usage_valid_month($m)) continue;
            foreach (load_json(usage_file($dataDir, $m)) as $day => $byNode) {
                if (is_array($byNode) && usage_valid_day((string)$day)) $led[$day] = $byNode;
            }
        }
        return $led;
    };
    // 先把可能相关的月份都读进来（含「明天」所在月，以覆盖跨月的时区超前）
    $probe = [];
    foreach ([$now - $days * 86400, $now, $now + 86400] as $t) $probe[date('Y-m', $t)] = true;
    $ledger = $loadMonths($probe);

    $serverToday = date('Y-m-d', $now);
    $maxAhead = date('Y-m-d', $now + 86400);
    $end = $serverToday;
    foreach (array_keys($ledger) as $day) {          // ISO 日期，字符串比较即可
        if ($day > $end && $day <= $maxAhead) $end = $day;
    }
    $endTs = strtotime($end . ' 00:00:00 UTC');
    $dates = [];
    $months = [];
    for ($i = $days - 1; $i >= 0; $i--) {
        $d = gmdate('Y-m-d', $endTs - $i * 86400);
        $dates[] = $d;
        $months[substr($d, 0, 7)] = true;
    }
    // 最终窗口可能跨到还没读的月份（比如 90 天），补读
    foreach (array_keys($months) as $m) {
        if (!isset($probe[$m])) { $ledger += $loadMonths([$m => true]); }
    }

    $modelLedger = [];
    foreach (array_keys($months) as $m) {
        if (!usage_valid_month($m)) continue;
        foreach (load_json(usage_models_file($dataDir, $m)) as $day => $byNode) {
            if (is_array($byNode) && usage_valid_day((string)$day)) $modelLedger[$day] = $byNode;
        }
    }

    // tool -> node -> day -> tokens
    $series = [];
    $modelSeries = []; // tool -> model -> node -> day -> tokens
    $nodeIds = [];
    foreach ($dates as $di => $day) {
        foreach (($ledger[$day] ?? []) as $nodeId => $tools) {
            if (!is_array($tools)) continue;
            $nodeIds[$nodeId] = true;
            foreach ($tools as $toolId => $v) {
                $series[$toolId][$nodeId][$di] = (int)$v;
            }
        }
        foreach (($modelLedger[$day] ?? []) as $nodeId => $tools) {
            if (!is_array($tools)) continue;
            foreach ($tools as $toolId => $models) {
                if (!is_array($models)) continue;
                foreach ($models as $modelId => $v) {
                    if (usage_valid_id((string)$toolId) && usage_valid_model_id((string)$modelId)) {
                        $modelSeries[$toolId][$modelId][$nodeId][$di] = max(0, (int)$v);
                    }
                }
            }
        }
        // Old relay days have only authoritative tool totals. Newer/partial days may have some
        // model buckets. Fill just the positive per-node/day residual into unknown at read time;
        // do not rewrite history and do not double-count an existing unknown bucket.
        foreach (($ledger[$day] ?? []) as $nodeId => $tools) {
            if (!is_array($tools)) continue;
            foreach ($tools as $toolId => $toolTotal) {
                if (!usage_valid_id((string)$toolId)) continue;
                $models = $modelLedger[$day][$nodeId][$toolId] ?? [];
                if (!is_array($models)) $models = [];
                $residual = usage_unknown_residual((int)$toolTotal, $models);
                if ($residual > 0) {
                    $prev = (int)($modelSeries[$toolId]['unknown'][$nodeId][$di] ?? 0);
                    $modelSeries[$toolId]['unknown'][$nodeId][$di] = $prev + $residual;
                }
            }
        }
    }
    $names = load_json($dataDir . '/usage-names.json');

    $toolsOut = [];
    foreach ($series as $toolId => $byNode) {
        // 跨电脑合并 = 这个 AI 的主折线
        $merged = array_fill(0, count($dates), 0);
        $srcOut = [];
        foreach ($byNode as $nodeId => $pts) {
            $line = array_fill(0, count($dates), 0);
            foreach ($pts as $di => $v) { $line[$di] = $v; $merged[$di] += $v; }
            $srcOut[] = [
                'node' => $nodeId,
                'name' => (string)($names['nodes'][$nodeId] ?? $nodeId),
                'points' => $line,
            ];
        }
        $modelsOut = [];
        foreach (($modelSeries[$toolId] ?? []) as $modelId => $modelByNode) {
            $modelMerged = array_fill(0, count($dates), 0);
            $modelSources = [];
            foreach ($modelByNode as $nodeId => $pts) {
                $line = array_fill(0, count($dates), 0);
                foreach ($pts as $di => $v) { $line[$di] = $v; $modelMerged[$di] += $v; }
                $modelSources[] = [
                    'node' => $nodeId,
                    'name' => (string)($names['nodes'][$nodeId] ?? $nodeId),
                    'points' => $line,
                ];
            }
            $modelsOut[] = [
                'id' => $modelId,
                'name' => $modelId,
                'points' => $modelMerged,
                'total' => array_sum($modelMerged),
                'sources' => $modelSources,
            ];
        }
        usort($modelsOut, fn($a, $b) => $b['total'] <=> $a['total']);
        $toolsOut[] = [
            'id' => $toolId,
            'name' => (string)($names['tools'][$toolId] ?? $toolId),
            'points' => $merged,              // 折线：所有电脑合并
            'total' => array_sum($merged),
            'sources' => $srcOut,             // 来源拆分：这条线里各电脑各贡献了多少
            'models' => $modelsOut,           // optional compatible dimension; tool total remains authoritative
        ];
    }
    // 与桌面悬浮窗、配额区保持同一套 AI 工具顺序。
    usort($toolsOut, 'compare_tools');

    $totals = array_fill(0, count($dates), 0);
    foreach ($toolsOut as $t) {
        foreach ($t['points'] as $i => $v) $totals[$i] += $v;
    }
    out(200, [
        'ok' => true,
        'v' => $V,
        'days' => $dates,
        'tools' => $toolsOut,
        'totals' => $totals,
        'sum' => array_sum($totals),
    ]);
}

// ---- 周额度对比（校验 access）----
// GET /api/usage/weekly —— 每个模型：本周已用 token（精确）+ 周额度 %（Claude/Codex）
//   + 反推的 ≈周额度上限（used7d ÷ %）。外加每天的「滚动7日已用」序列供折线图。
// 反推是估算：% 只有 ≥10 才敢除（分母太小会炸），前端标 ≈，不假装精确。
if ($method === 'GET' && $path === '/api/usage/weekly') {
    if (!access_ok($cfg, $token)) out(401, ['ok' => false, 'error' => 'unauthorized']);
    $days = (int)($_GET['days'] ?? 30);
    if ($days < 8) $days = 8;
    if ($days > 120) $days = 120;

    // 需要往前多读 6 天，才能给窗口最左那天也算出滚动 7 日
    $span = $days + 6;
    $dates = [];
    for ($i = $span - 1; $i >= 0; $i--) $dates[] = date('Y-m-d', $now - $i * 86400);
    $months = [];
    foreach ($dates as $d) $months[substr($d, 0, 7)] = true;

    // 读 token 日账 + 周额度 % 日账（可能跨月）
    $tok = [];   // day => tool => tokens（跨节点合并）
    $qpct = [];  // day => tool => 最大 %
    $qreset = []; // tool => 最新 reset
    foreach (array_keys($months) as $m) {
        if (!usage_valid_month($m)) continue;
        foreach (load_json(usage_file($dataDir, $m)) as $day => $byNode) {
            if (!is_array($byNode)) continue;
            foreach ($byNode as $tools) {
                if (!is_array($tools)) continue;
                foreach ($tools as $id => $v) $tok[$day][$id] = ($tok[$day][$id] ?? 0) + (int)$v;
            }
        }
        foreach (load_json($dataDir . '/usage-quota-' . $m . '.json') as $day => $byNode) {
            if (!is_array($byNode)) continue;
            foreach ($byNode as $tools) {
                if (!is_array($tools)) continue;
                foreach ($tools as $id => $q) {
                    $p = (int)($q['p'] ?? 0);
                    if ($p > (int)($qpct[$day][$id] ?? 0)) $qpct[$day][$id] = $p;
                    if ((int)($q['r'] ?? 0) > 0) $qreset[$id] = (int)$q['r'];
                }
            }
        }
    }

    // 涉及的所有工具
    $ids = [];
    foreach ($tok as $day => $t) foreach ($t as $id => $_) $ids[$id] = true;
    foreach ($qpct as $day => $t) foreach ($t as $id => $_) $ids[$id] = true;
    $names = load_json($dataDir . '/usage-names.json');

    // 图表窗口（去掉前面多读的 6 天）
    $chartDays = array_slice($dates, 6);
    $roll7 = function (string $day, string $id) use ($tok): int {
        $sum = 0;
        $t = strtotime($day . ' 00:00:00 UTC');
        for ($k = 0; $k < 7; $k++) {
            $d = gmdate('Y-m-d', $t - $k * 86400);
            $sum += (int)($tok[$d][$id] ?? 0);
        }
        return $sum;
    };

    $toolsOut = [];
    foreach (array_keys($ids) as $id) {
        // 本周已用 = 最新一天的滚动 7 日
        $used7d = $roll7(end($chartDays), $id);
        // 最新的周 %（往回找最近有值的一天）
        $wkPct = 0;
        for ($i = count($dates) - 1; $i >= 0; $i--) {
            $p = (int)($qpct[$dates[$i]][$id] ?? 0);
            if ($p > 0) { $wkPct = $p; break; }
        }
        $ceiling = ($wkPct >= 10) ? (int)round($used7d / ($wkPct / 100.0)) : null;
        // 折线：每天的滚动 7 日已用
        $series = [];
        foreach ($chartDays as $d) $series[] = $roll7($d, $id);
        if ($used7d <= 0 && $wkPct <= 0) continue; // 这一周完全没这家的数据就不列
        $toolsOut[] = [
            'id' => $id,
            'name' => (string)($names['tools'][$id] ?? $id),
            'used7d' => $used7d,
            'wkPct' => $wkPct,
            'ceiling' => $ceiling,       // 反推的 ≈周额度，null=无法反推
            'resetAt' => $qreset[$id] ?? 0,
            'series' => $series,         // 滚动7日已用，随 chartDays
        ];
    }
    usort($toolsOut, 'compare_tools');

    out(200, ['ok' => true, 'v' => $V, 'days' => $chartDays, 'tools' => $toolsOut]);
}

// ---- 聚合读取（统一中转令牌）----
if ($method === 'GET' && $path === '/api/nodes/summary') {
    $tokens = $secure ? load_json($tokensFile) : [];
    if (!report_or_summary_ok($cfg, $tokens, $token)) out(401, ['ok' => false, 'error' => 'unauthorized']);
    $nodes = load_json($nodesFile);
    $arr = [];
    foreach ($nodes as $id => $n) {
        $body = normalize_tool_names(is_array($n['body'] ?? null) ? $n['body'] : []);
        $ts = (int)($n['ts'] ?? 0);
        $body['id'] = (string)$id;
        $body['online'] = ($now - $ts) < (int)$cfg['online_ttl'];
        $body['ts'] = $ts;
        $arr[] = $body;
    }
    usort($arr, fn($a, $b) => [$a['name'] ?? '', $a['id'] ?? ''] <=> [$b['name'] ?? '', $b['id'] ?? '']);
    out(200, ['ok' => true, 'v' => $V, 'nodes' => $arr]);
}

// ---- 管理：旧设备 token（仅兼容旧客户端，校验 access）----
if ($method === 'GET' && $path === '/api/admin/tokens') {
    if (!access_ok($cfg, $token)) out(401, ['ok' => false, 'error' => 'unauthorized']);
    $tokens = load_json($tokensFile);
    $arr = [];
    foreach ($tokens as $tok => $e) {
        $ls = (int)($e['last_seen'] ?? 0);
        $arr[] = [
            'token' => $tok,
            'label' => $e['label'] ?? '',
            'created' => (int)($e['created'] ?? 0),
            'last_seen' => $ls,
            'node_id' => $e['node_id'] ?? '',
            'online' => $ls > 0 && ($now - $ls) < (int)$cfg['online_ttl'],
        ];
    }
    usort($arr, fn($a, $b) => strcmp((string)$a['label'], (string)$b['label']));
    out(200, ['ok' => true, 'tokens' => $arr]);
}
if ($method === 'POST' && $path === '/api/admin/tokens') {
    if (!access_ok($cfg, $token)) out(401, ['ok' => false, 'error' => 'unauthorized']);
    $label = '';
    $b = body_json();
    if (is_array($b) && isset($b['label']) && is_string($b['label'])) $label = $b['label'];
    $newtok = bin2hex(random_bytes(16));
    update_json($tokensFile, function (array $tk) use ($newtok, $label, $now): array {
        $tk[$newtok] = ['label' => $label, 'created' => $now, 'last_seen' => 0, 'node_id' => ''];
        return $tk;
    });
    out(200, ['ok' => true, 'token' => $newtok]);
}
// 改令牌标签（管理面板里那个名字）
if ($method === 'POST' && $path === '/api/admin/tokens/label') {
    if (!access_ok($cfg, $token)) out(401, ['ok' => false, 'error' => 'unauthorized']);
    $b = body_json();
    $t = (is_array($b) && isset($b['token']) && is_string($b['token'])) ? $b['token'] : null;
    if ($t === null) out(400, ['ok' => false, 'error' => 'missing token']);
    $label = (is_array($b) && isset($b['label']) && is_string($b['label'])) ? trim($b['label']) : '';
    // 截到 40 个「字」（不是字节，否则中文会被从中间切断变乱码）。
    // 用 PCRE 的 /u 而不是 mb_substr —— 这份中转别处一概没用 mbstring，不给它新增扩展依赖。
    if (preg_match_all('/./us', $label, $m) > 40) $label = implode('', array_slice($m[0], 0, 40));
    $found = false;
    update_json($tokensFile, function (array $tk) use ($t, $label, &$found): array {
        if (isset($tk[$t])) { $tk[$t]['label'] = $label; $found = true; }
        return $tk;
    });
    if (!$found) out(404, ['ok' => false, 'error' => 'no such token']);
    out(200, ['ok' => true, 'label' => $label]);
}
if ($method === 'POST' && $path === '/api/admin/tokens/delete') {
    if (!access_ok($cfg, $token)) out(401, ['ok' => false, 'error' => 'unauthorized']);
    $b = body_json();
    $t = (is_array($b) && isset($b['token']) && is_string($b['token'])) ? $b['token'] : null;
    if ($t !== null) update_json($tokensFile, function (array $tk) use ($t): array { unset($tk[$t]); return $tk; });
    out(200, ['ok' => true]);
}
if ($method === 'POST' && $path === '/api/node/delete') {
    if (!access_ok($cfg, $token)) out(401, ['ok' => false, 'error' => 'unauthorized']);
    $b = body_json();
    $id = (is_array($b) && isset($b['id']) && is_string($b['id'])) ? $b['id'] : null;
    if ($id !== null) update_json($nodesFile, function (array $nodes) use ($id): array { unset($nodes[$id]); return $nodes; });
    out(200, ['ok' => true]);
}

out(404, ['ok' => false, 'error' => 'not_found']);

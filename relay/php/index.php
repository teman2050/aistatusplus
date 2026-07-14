<?php
// AIStatus+ 云中转 relay（PHP + JSON 文件，宝塔友好）。强化版：读端鉴权 + 每台独立推送 token + 设备管理。
// 逻辑与已验证的 Rust 版（relay/src/main.rs）一致。
//
// 端点：GET / -> 看板 | GET /api/ping | POST /api/node/report（校验推送 token）
//       GET /api/nodes/summary（校验 access）| GET/POST /api/admin/tokens | POST /api/admin/tokens/delete | POST /api/node/delete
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

// ---- 上报（校验推送 token）----
if ($method === 'POST' && $path === '/api/node/report') {
    if ($secure) {
        $tokens = load_json($tokensFile);
        if (!is_string($token) || !isset($tokens[$token])) out(401, ['ok' => false, 'error' => 'unauthorized']);
    }
    $body = body_json();
    if ($body === null) out(400, ['ok' => false, 'error' => 'bad json']);
    $id = (isset($body['id']) && is_string($body['id']) && $body['id'] !== '') ? $body['id'] : null;
    if ($id === null) out(400, ['ok' => false, 'error' => 'missing id']);
    update_json($nodesFile, function (array $nodes) use ($id, $body, $now, $cfg): array {
        foreach ($nodes as $k => $n) {
            if (($now - (int)($n['ts'] ?? 0)) > (int)$cfg['prune_ttl']) unset($nodes[$k]);
        }
        $nodes[$id] = ['ts' => $now, 'body' => $body];
        return $nodes;
    });
    if ($secure && is_string($token)) {
        update_json($tokensFile, function (array $tk) use ($token, $now, $id): array {
            if (isset($tk[$token])) { $tk[$token]['last_seen'] = $now; $tk[$token]['node_id'] = $id; }
            return $tk;
        });
    }
    out(200, ['ok' => true, 'id' => $id]);
}

// ---- 聚合读取（校验 access）----
if ($method === 'GET' && $path === '/api/nodes/summary') {
    if (!access_ok($cfg, $token)) out(401, ['ok' => false, 'error' => 'unauthorized']);
    $nodes = load_json($nodesFile);
    $arr = [];
    foreach ($nodes as $id => $n) {
        $body = is_array($n['body'] ?? null) ? $n['body'] : [];
        $ts = (int)($n['ts'] ?? 0);
        $body['id'] = (string)$id;
        $body['online'] = ($now - $ts) < (int)$cfg['online_ttl'];
        $body['ts'] = $ts;
        $arr[] = $body;
    }
    usort($arr, fn($a, $b) => [$a['name'] ?? '', $a['id'] ?? ''] <=> [$b['name'] ?? '', $b['id'] ?? '']);
    out(200, ['ok' => true, 'v' => $V, 'nodes' => $arr]);
}

// ---- 管理：设备推送 token（校验 access）----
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

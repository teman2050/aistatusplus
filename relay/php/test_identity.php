<?php
putenv('AISP_RELAY_HELPER_TEST=1');
require __DIR__ . '/index.php';

function expect_true(bool $condition, string $message): void {
    if (!$condition) throw new RuntimeException($message);
}

$dir = sys_get_temp_dir() . '/aisp-relay-identity-' . getmypid() . '-' . bin2hex(random_bytes(4));
if (!mkdir($dir, 0775, true) && !is_dir($dir)) throw new RuntimeException('cannot create temp dir');

try {
    expect_true(canonical_machine_name(' Win Home ') === canonical_machine_name('winhome'), 'compact names differ');

    file_put_contents($dir . '/usage-2026-07.json', json_encode([
        '2026-07-18' => [
            'old' => ['claude_code' => 50900],
            'new' => ['claude_code' => 50900, 'codex' => 99800000],
        ],
    ]));
    file_put_contents($dir . '/usage-models-2026-07.json', json_encode([
        '2026-07-18' => [
            'old' => ['claude_code' => ['claude-opus' => 50900]],
            'new' => ['claude_code' => ['claude-opus' => 50900]],
        ],
    ]));
    file_put_contents($dir . '/usage-quota-2026-07.json', json_encode([
        '2026-07-18' => [
            'old' => ['claude_code' => ['p' => 92, 'r' => 100]],
            'new' => ['claude_code' => ['p' => 90, 'r' => 200]],
        ],
    ]));
    file_put_contents($dir . '/usage-names.json', json_encode([
        'nodes' => ['old' => 'Win Home', 'new' => 'winhome'],
        'tools' => ['claude_code' => 'Claude Code'],
    ]));

    usage_rekey_nodes($dir, ['old'], 'new', 'Study PC');

    $usage = load_json($dir . '/usage-2026-07.json');
    expect_true(!isset($usage['2026-07-18']['old']), 'old token node remains');
    expect_true($usage['2026-07-18']['new']['claude_code'] === 50900, 'same watermark was doubled');
    expect_true($usage['2026-07-18']['new']['codex'] === 99800000, 'new-only tool was lost');

    $models = load_json($dir . '/usage-models-2026-07.json');
    expect_true(!isset($models['2026-07-18']['old']), 'old model node remains');
    expect_true($models['2026-07-18']['new']['claude_code']['claude-opus'] === 50900, 'model watermark was doubled');

    $quota = load_json($dir . '/usage-quota-2026-07.json');
    expect_true(!isset($quota['2026-07-18']['old']), 'old quota node remains');
    expect_true($quota['2026-07-18']['new']['claude_code']['p'] === 92, 'higher quota watermark was lost');
    expect_true($quota['2026-07-18']['new']['claude_code']['r'] === 200, 'newer quota reset was lost');

    $names = load_json($dir . '/usage-names.json');
    expect_true(!isset($names['nodes']['old']), 'old display name remains');
    expect_true($names['nodes']['new'] === 'Study PC', 'latest display name did not win');
    expect_true($names['tools']['claude_code'] === 'Claude Code', 'tool names were damaged');

    echo "relay identity helpers OK\n";
} finally {
    foreach (glob($dir . '/*') ?: [] as $file) unlink($file);
    rmdir($dir);
}

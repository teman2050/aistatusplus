<?php
putenv('AISP_RELAY_HELPER_TEST=1');
require __DIR__ . '/index.php';

function quota_expect(bool $condition, string $message): void {
    if (!$condition) throw new RuntimeException($message);
}

$dir = sys_get_temp_dir() . '/aisp-relay-quota-' . getmypid() . '-' . bin2hex(random_bytes(4));
if (!mkdir($dir, 0775, true) && !is_dir($dir)) throw new RuntimeException('cannot create temp dir');

try {
    $observedAt = 1785206400;
    $body = [
        'name' => 'Win home',
        'tools' => [[
            'tool_id' => 'codex',
            'quota' => 'weekly|2026-08-02 03:28',
            // Top-level resident data below must win over this older attached copy.
            'quota_usage' => ['week_used' => 91.0, 'week_reset' => 1785680000],
        ]],
        'quota_usage' => [
            'codex' => [
                'h5_used' => 0,
                'h5_reset' => 0,
                'week_used' => 27.5,
                'week_reset' => 1785681234,
                'authoritative' => true,
                'reset_credits' => 0,
                'reset_credits_total_earned' => 1,
                'reset_credits_expire_at' => 1786286034,
                'extras_updated_at' => 1785206300,
                'cookie' => 'must-not-be-saved',
            ],
            'claude_code' => [
                'h5_used' => 64.25,
                'h5_reset' => 1785220000,
                'week_used' => 42,
                'week_reset' => 1785740000,
                'promotional_credit' => '  $102.30  ',
                'extras_updated_at' => 1785206200,
                'conversation' => 'must-not-be-saved',
            ],
        ],
    ];

    quota_expect(quota_facts_fold($dir, 'win', $body, $observedAt), 'initial fold failed');
    $file = quota_facts_file($dir, date('Y-m', $observedAt));
    $ledger = load_json($file);
    $day = date('Y-m-d', $observedAt);
    $codexEvents = $ledger[$day]['win']['codex'] ?? [];
    quota_expect(count($codexEvents) === 1, 'initial codex observation missing');
    $codex = $codexEvents[0]['facts'];
    quota_expect($codex['week_used'] === 27.5, 'resident quota did not win');
    quota_expect($codex['week_reset'] === 1785681234, 'exact weekly reset was not recorded');
    quota_expect(!isset($codex['h5_used']) && !isset($codex['h5_reset']), '0/0 sentinel was invented as a window');
    quota_expect($codex['reset_credits'] === 0, 'a real zero reset-card count was dropped');
    quota_expect($codex['reset_credits_total_earned'] === 1, 'cumulative earned resets were dropped');
    quota_expect($codex['reset_credits_expire_at'] === 1786286034, 'reset-card expiry was lost');
    quota_expect($codex['blocked_quota'] === 'weekly|2026-08-02 03:28', 'blocked reset hint was lost');
    quota_expect(!isset($codex['cookie']), 'unknown sensitive field was persisted');
    quota_expect(
        $codexEvents[0]['reset_credits_change'] === [
            'kind' => 'observed',
            'previous' => null,
            'current' => 0,
            'delta' => null,
        ],
        'initial reset-card observation was not labeled truthfully'
    );
    quota_expect(
        $codexEvents[0]['reset_credits_total_earned_change'] === [
            'kind' => 'observed',
            'previous' => null,
            'current' => 1,
            'delta' => null,
        ],
        'initial cumulative earned count was not recorded'
    );

    $claude = $ledger[$day]['win']['claude_code'][0]['facts'] ?? [];
    quota_expect($claude['promotional_credit'] === '$102.30', 'promotional credit was not normalized');
    quota_expect(
        (float)$claude['h5_used'] === 64.25 && (float)$claude['week_used'] === 42.0,
        'real windows were not recorded'
    );
    quota_expect(!isset($claude['conversation']), 'unknown conversation field was persisted');

    // An identical 5-second report must not create another disk-history event.
    quota_expect(quota_facts_fold($dir, 'win', $body, $observedAt + 5), 'dedupe fold failed');
    $ledger = load_json($file);
    quota_expect(count($ledger[$day]['win']['codex']) === 1, 'unchanged report was duplicated');
    quota_expect(count($ledger[$day]['win']['claude_code']) === 1, 'unchanged Claude report was duplicated');

    // A newer client-side sampling time is not itself a new quota fact.
    $body['quota_usage']['codex']['extras_updated_at'] += 600;
    quota_expect(quota_facts_fold($dir, 'win', $body, $observedAt + 600), 'resampled fold failed');
    $ledger = load_json($file);
    quota_expect(count($ledger[$day]['win']['codex']) === 1, 'sampling time defeated fact deduplication');

    // A real provider change creates one new immutable observation.
    $body['quota_usage']['codex']['reset_credits'] = 2;
    $body['quota_usage']['codex']['reset_credits_total_earned'] = 3;
    quota_expect(quota_facts_fold($dir, 'win', $body, $observedAt + 10), 'changed fold failed');
    $ledger = load_json($file);
    $codexEvents = $ledger[$day]['win']['codex'];
    quota_expect(count($codexEvents) === 2, 'changed reset-card count was not appended');
    quota_expect($codexEvents[1]['facts']['reset_credits'] === 2, 'new reset-card count is inaccurate');
    quota_expect(
        $codexEvents[1]['reset_credits_change'] === [
            'kind' => 'increased',
            'previous' => 0,
            'current' => 2,
            'delta' => 2,
        ],
        'newly available reset cards were not recorded as an increase'
    );
    quota_expect(
        $codexEvents[1]['reset_credits_total_earned_change'] === [
            'kind' => 'increased',
            'previous' => 1,
            'current' => 3,
            'delta' => 2,
        ],
        'provider cumulative earned resets were not recorded as an increase'
    );

    // A decrease is recorded without guessing whether a card was used, withdrawn, or expired.
    $body['quota_usage']['codex']['reset_credits'] = 1;
    quota_expect(quota_facts_fold($dir, 'win', $body, $observedAt + 15), 'decreased fold failed');
    $ledger = load_json($file);
    $codexEvents = $ledger[$day]['win']['codex'];
    quota_expect(count($codexEvents) === 3, 'decreased reset-card count was not appended');
    quota_expect(
        $codexEvents[2]['reset_credits_change'] === [
            'kind' => 'decreased',
            'previous' => 2,
            'current' => 1,
            'delta' => -1,
        ],
        'reset-card decrease was inferred incorrectly'
    );

    // Legacy reports with only tools[].quota_usage remain recordable.
    $legacy = [
        'name' => 'Old Mac',
        'tools' => [[
            'tool_id' => 'cursor',
            'quota_usage' => ['month_used' => 43.5, 'month_reset' => 1787777777],
        ]],
    ];
    quota_expect(quota_facts_fold($dir, 'mac', $legacy, $observedAt), 'legacy fold failed');
    $ledger = load_json($file);
    quota_expect(
        ($ledger[$day]['mac']['cursor'][0]['facts']['month_reset'] ?? 0) === 1787777777,
        'legacy monthly reset was not recorded'
    );

    // A damaged existing ledger must fail closed instead of being overwritten with fresh JSON.
    $brokenAt = $observedAt + 40 * 86400;
    $brokenFile = quota_facts_file($dir, date('Y-m', $brokenAt));
    file_put_contents($brokenFile, '{damaged');
    quota_expect(!quota_facts_fold($dir, 'win', $body, $brokenAt), 'damaged ledger was accepted');
    quota_expect(file_get_contents($brokenFile) === '{damaged', 'damaged ledger was overwritten');

    echo "relay quota facts helpers OK\n";
} finally {
    foreach (glob($dir . '/*') ?: [] as $file) unlink($file);
    rmdir($dir);
}

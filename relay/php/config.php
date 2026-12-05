<?php
// AIStatus+ relay 配置（默认值）。机密写到 config.local.php（已 gitignore）。
//
// 鉴权两类密钥：
//   access_token —— 一个中转令牌：桌面上报、聚合读取、看板和管理都可使用。空=开放(仅测试)，生产必须设。
//   旧版每台电脑 token 仍兼容节点上报/读取，存 tokens.json，可单独吊销；新桌面端无需区分。
//
// 数据目录放在【站点目录内】的 data/ —— 宝塔 open_basedir 只允许站点目录+/tmp，放外面 PHP 读不到。
// 用伪静态 deny 掉 /data/ 防止 tokens.json 被公网直接下载（见 README）。

$CONFIG = [
    'access_token' => '',   // 生产必须在 config.local.php 里设成一个只有你知道的长串
    'online_ttl'   => 30,   // 秒：超过则节点/令牌标记离线
    'prune_ttl'    => 3600, // 秒：超过则彻底删除该节点
    'protocol_v'   => 2,
    'data_dir'     => __DIR__ . '/data', // 站点目录内，存 nodes.json / tokens.json（伪静态 deny 掉 /data/）
];

$local = __DIR__ . '/config.local.php';
if (is_file($local)) {
    $CONFIG = array_merge($CONFIG, require $local);
}
return $CONFIG;

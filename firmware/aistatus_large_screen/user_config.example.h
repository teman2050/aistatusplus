// 复制本文件为 user_config.h 并填入真实值。user_config.h 已被 .gitignore 忽略，不会进仓库。
#pragma once

#define WIFI_SSID  "YOUR_WIFI_SSID"
#define WIFI_PASS  "YOUR_WIFI_PASSWORD"

// 中转聚合端点（读所有电脑）。填完整路径。
// 正式（域名, HTTPS）：
#define RELAY_URL   "https://aistatusplus.whereismytoken.com/api/nodes/summary"
// 本地联调（你电脑的局域网 IP + 本地 relay 端口，HTTP）：
//   #define RELAY_URL "http://192.168.1.120:7810/api/nodes/summary"

// 默认 HTTPS 地址使用固件内置的 Let's Encrypt ISRG Root X1 根证书校验服务器身份。
// 若换成其他证书机构签发的自定义 HTTPS 中转，请在本文件定义 RELAY_ROOT_CA，指向对应 PEM 根证书；
// 不要用空字符串或 setInsecure() 绕过校验。本地纯 HTTP 联调不读取该配置。
//   static const char MY_RELAY_ROOT_CA[] PROGMEM = R"EOF(
//   -----BEGIN CERTIFICATE-----
//   ...
//   -----END CERTIFICATE-----
//   )EOF";
//   #define RELAY_ROOT_CA MY_RELAY_ROOT_CA

// 访问令牌（access token）—— 和网页看板登录用的同一个。读聚合需要它。
#define RELAY_TOKEN "YOUR_ACCESS_TOKEN"

// 时区（POSIX TZ 串）。配额倒计时要靠 NTP 对时才能算，且必须和上报电脑同一时区
// ——恢复时刻（如 "9:30pm"）是那台电脑的本地时间。中国：CST-8。
#define TZ_INFO "CST-8"

// 中文字体（efontCN_16）。若你的 LovyanGFX 没有该字体、编译报错，改成 0 先用默认字体验证布局。
#define USE_CJK_FONT 1

// 4.0 寸 ST7796 SPI 屏参数。正常保持默认值；出现白屏或花屏时先把写入频率降到 27000000。
#define LCD_SPI_FREQ_WRITE 40000000
// 画面明暗反相时切换 true / false。
#define LCD_INVERT true
// 红蓝颜色颠倒时切换 true / false。
#define LCD_RGB_ORDER false

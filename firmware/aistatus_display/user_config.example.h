// 复制本文件为 user_config.h 并填入你的真实值。
// user_config.h 已被 .gitignore 忽略，不会提交（含 Wi-Fi 密码）。
#pragma once

#define WIFI_SSID  "YOUR_WIFI_SSID"
#define WIFI_PASS  "YOUR_WIFI_PASSWORD"

// 桌面端 Device API 地址（ESP32 不能访问 127.0.0.1，必须用电脑局域网 IP）
#define API_URL    "http://192.168.1.120:7788/api/device-state"

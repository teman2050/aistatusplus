# AIStatus+ 4.0 寸大屏固件

这是 4.0 寸竖屏版本，适用于鸿讯电子 **40002 SPI 接口模块**：ST7796、320×480、4-line SPI、3.3V。界面和 2.8 寸小屏的功能一致：上方显示设备与当前任务，中间统一显示 Claude、Codex 等 AI 的配额剩余与恢复倒计时，下方显示 Token 用量。四个按键用于上下滚动、回到顶部和切换折叠模式。

> 仅支持 40002 SPI 模块，不要把 40001 I8080 并口模块接到这套固件和接线。

## 接线

屏幕与 ESP32-S3 的接线如下。屏幕所有信号均按 **3.3V** 使用，不要接 5V。

| 40002 屏幕引脚 | ESP32-S3 | 说明 |
|---|---:|---|
| VCC | 3.3V | 仅 3.3V |
| GND | GND | 共地 |
| CS | GPIO10 | SPI 片选 |
| RESET | GPIO8 | 屏幕复位 |
| DC | GPIO9 | 数据/命令 |
| SDI (MOSI) | GPIO11 | SPI 数据 |
| SCK | GPIO12 | SPI 时钟 |
| LED | 3.3V | 高电平常亮 |
| SDO (MISO) | 不接 | 本固件不读取屏幕 |

购买的显示屏不带触摸，触摸和 SD 卡相关引脚全部不接。

四个按键均为一端接 GPIO、另一端接 GND，固件使用内部上拉：

| 按键 | ESP32-S3 | 功能 |
|---|---:|---|
| K1 | GPIO4 | 向上滚动 |
| K2 | GPIO5 | 向下滚动 |
| K3 | GPIO6 | 回到顶部 |
| K4 | GPIO7 | 折叠/完整切换 |

## 配置与烧录

1. 将 `user_config.example.h` 复制为同目录的 `user_config.h`。
2. 填写 Wi-Fi、`RELAY_URL`、`RELAY_TOKEN` 和时区。不要提交包含真实密码或令牌的 `user_config.h`。
3. Arduino IDE 选择 **ESP32S3 Dev Module**。
4. 安装并启用 `LovyanGFX`、`ArduinoJson`（7 或更高版本），打开 `aistatus_large_screen.ino` 编译并烧录。

大屏和 2.8 寸小屏可以同时运行，但应各自使用一块 ESP32。两者可以共用同一个 `RELAY_URL`、`RELAY_TOKEN` 和 Wi-Fi；它们只读取聚合状态，不会重复累计 Token，也不会互相覆盖。

## 屏幕异常排查

- 白屏、花屏或信号不稳定：先把 `LCD_SPI_FREQ_WRITE` 从 `40000000` 降到 `27000000`，必要时再尝试 `20000000`，并检查 CS、RESET、DC、MOSI、SCK 和共地。
- 明暗反相：切换 `LCD_INVERT` 的 `false` / `true`。
- 红蓝颜色颠倒：切换 `LCD_RGB_ORDER` 的 `false` / `true`。
- 仍无显示：确认模块是 **40002 SPI**、控制器为 ST7796、供电和逻辑电平为 3.3V，并确认没有误用 40001 I8080 模块。

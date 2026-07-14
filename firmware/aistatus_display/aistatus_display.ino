#include <LovyanGFX.hpp>
#include <WiFi.h>
#include <HTTPClient.h>
#include <ArduinoJson.h>

// Wi-Fi 与 API 地址在 user_config.h（.gitignore 忽略）。
// 首次使用：复制 user_config.example.h -> user_config.h 并填写。
#include "user_config.h"

// =========================
// ESP32-S3 + ST7789
// =========================

class LGFX : public lgfx::LGFX_Device {
  lgfx::Panel_ST7789 _panel;
  lgfx::Bus_SPI _bus;

public:
  LGFX(void) {
    {
      auto cfg = _bus.config();

      cfg.spi_host = SPI2_HOST;
      cfg.spi_mode = 0;
      cfg.freq_write = 40000000;
      cfg.freq_read = 16000000;
      cfg.spi_3wire = false;
      cfg.use_lock = true;
      cfg.dma_channel = SPI_DMA_CH_AUTO;

      cfg.pin_sclk = 12;
      cfg.pin_mosi = 11;
      cfg.pin_miso = -1;
      cfg.pin_dc   = 9;

      _bus.config(cfg);
      _panel.setBus(&_bus);
    }

    {
      auto cfg = _panel.config();

      cfg.pin_cs   = 10;
      cfg.pin_rst  = 8;
      cfg.pin_busy = -1;

      cfg.panel_width  = 240;
      cfg.panel_height = 320;

      cfg.offset_x = 0;
      cfg.offset_y = 0;
      cfg.offset_rotation = 0;

      cfg.dummy_read_pixel = 8;
      cfg.dummy_read_bits  = 1;

      cfg.readable = false;
      cfg.invert = false;
      cfg.rgb_order = false;

      cfg.dlen_16bit = false;
      cfg.bus_shared = false;

      _panel.config(cfg);
    }

    setPanel(&_panel);
  }
};

LGFX lcd;

// =========================
// 按键
// =========================

#define KEY1 4
#define KEY2 5
#define KEY3 6
#define KEY4 7

bool key1Last = HIGH;
bool key2Last = HIGH;
bool key3Last = HIGH;
bool key4Last = HIGH;

unsigned long lastKeyTime = 0;
const unsigned long KEY_DEBOUNCE_MS = 120;

// =========================
// 颜色
// =========================

uint16_t C_BLACK;
uint16_t C_WHITE;
uint16_t C_BLUE;
uint16_t C_CYAN;
uint16_t C_GREEN;
uint16_t C_YELLOW;
uint16_t C_RED;
uint16_t C_DARK;
uint16_t C_MID;
uint16_t C_IDLE;

// =========================
// 数据结构
// =========================

struct DisplayTask {
  String tool;
  String text;
  String status;
  String detail;
};

const int MAX_TASKS = 16;
DisplayTask tasks[MAX_TASKS];
int taskCount = 0;

int selectedIndex = 0;
int listTop = 0;

// 0 = 列表页
// 1 = 详情页
int viewMode = 0;

String lastDataSignature = "";
String lastScreenState = "";
String lastKeyText = "None";

// =========================
// 基础 UI
// =========================

uint16_t statusColor(const String& status) {
  if (status == "RUN") return C_GREEN;
  if (status == "WAIT") return C_YELLOW;
  if (status == "ERR") return C_RED;
  return C_IDLE;
}

void drawHeader(const char* title, const char* subtitle) {
  lcd.fillRect(0, 0, 240, 44, C_BLUE);

  lcd.setTextColor(C_WHITE, C_BLUE);
  lcd.setTextSize(2);
  lcd.setCursor(10, 7);
  lcd.print(title);

  lcd.setTextSize(1);
  lcd.setCursor(12, 30);
  lcd.print(subtitle);
}

void drawFooter() {
  lcd.fillRect(0, 298, 240, 22, C_DARK);

  lcd.setTextColor(C_WHITE, C_DARK);
  lcd.setTextSize(1);
  lcd.setCursor(8, 305);

  if (viewMode == 0) {
    lcd.print("K1 Up K2 Down K3 Detail K4 Refresh");
  } else {
    lcd.print("K1 Prev K2 Next K3 Back K4 Refresh");
  }
}

void drawKeyDebug() {
  // 顶部下面一条小状态，不影响主要列表
  lcd.fillRect(0, 44, 240, 14, C_DARK);
  lcd.setTextSize(1);
  lcd.setTextColor(C_YELLOW, C_DARK);
  lcd.setCursor(8, 47);
  lcd.print("Last: ");
  lcd.print(lastKeyText);
}

int visibleRows() {
  return taskCount < 5 ? taskCount : 5;
}

int calcListTop() {
  int rows = visibleRows();
  int top = selectedIndex - 2;

  if (top < 0) top = 0;
  if (top > taskCount - rows) top = taskCount - rows;
  if (top < 0) top = 0;

  return top;
}

void drawEmptyList() {
  lcd.fillRect(0, 60, 240, 236, C_BLACK);

  lcd.setTextSize(2);
  lcd.setTextColor(C_YELLOW, C_BLACK);
  lcd.setCursor(20, 100);
  lcd.print("No Tasks");

  lcd.setTextSize(1);
  lcd.setTextColor(C_WHITE, C_BLACK);
  lcd.setCursor(20, 140);
  lcd.print("Waiting for API data...");
}

void drawRowAt(int screenRow, int itemIndex) {
  int y = 64 + screenRow * 44;

  if (itemIndex < 0 || itemIndex >= taskCount) {
    lcd.fillRect(0, y, 240, 40, C_BLACK);
    return;
  }

  DisplayTask item = tasks[itemIndex];

  bool selected = itemIndex == selectedIndex;
  uint16_t bg = selected ? C_MID : C_BLACK;
  uint16_t c = statusColor(item.status);

  lcd.fillRect(0, y, 240, 40, bg);

  lcd.fillCircle(17, y + 20, 8, c);

  lcd.setTextSize(2);
  lcd.setTextColor(C_WHITE, bg);
  lcd.setCursor(34, y + 5);
  lcd.print(item.tool);

  lcd.setTextSize(1);
  lcd.setTextColor(c, bg);
  lcd.setCursor(184, y + 7);
  lcd.print(item.status);

  lcd.setTextColor(C_CYAN, bg);
  lcd.setCursor(34, y + 27);

  String line = item.text;
  if (line.length() > 22) {
    line = line.substring(0, 22);
  }
  lcd.print(line);

  if (selected) {
    lcd.setTextColor(C_YELLOW, bg);
    lcd.setCursor(222, y + 16);
    lcd.print(">");
  }

  lcd.drawLine(10, y + 41, 230, y + 41, C_DARK);
}

void drawListRowsOnly() {
  lcd.fillRect(0, 60, 240, 236, C_BLACK);

  if (taskCount <= 0) {
    drawEmptyList();
    return;
  }

  listTop = calcListTop();

  int rows = visibleRows();

  for (int i = 0; i < rows; i++) {
    drawRowAt(i, listTop + i);
  }
}

void drawListFull() {
  lcd.fillScreen(C_BLACK);

  drawHeader("AI Status", "Live API + Buttons");
  drawKeyDebug();
  drawFooter();

  drawListRowsOnly();

  lastScreenState = "LIST";
}

void updateSelection(int oldIndex, int newIndex) {
  if (taskCount <= 0) return;

  int oldTop = listTop;
  int newTop = calcListTop();

  if (newTop != oldTop) {
    listTop = newTop;
    drawListRowsOnly();
    return;
  }

  int oldRow = oldIndex - listTop;
  int newRow = newIndex - listTop;

  if (oldRow >= 0 && oldRow < visibleRows()) {
    drawRowAt(oldRow, oldIndex);
  }

  if (newRow >= 0 && newRow < visibleRows()) {
    drawRowAt(newRow, newIndex);
  }
}

void drawDetailFull() {
  lcd.fillScreen(C_BLACK);

  drawHeader("Detail", "Selected API Task");
  drawKeyDebug();

  if (taskCount <= 0) {
    lcd.setTextSize(2);
    lcd.setTextColor(C_YELLOW, C_BLACK);
    lcd.setCursor(20, 100);
    lcd.print("No Task");

    drawFooter();
    lastScreenState = "DETAIL";
    return;
  }

  if (selectedIndex < 0) selectedIndex = 0;
  if (selectedIndex >= taskCount) selectedIndex = taskCount - 1;

  DisplayTask item = tasks[selectedIndex];
  uint16_t c = statusColor(item.status);

  lcd.setTextSize(2);
  lcd.setTextColor(C_WHITE, C_BLACK);
  lcd.setCursor(16, 70);
  lcd.print(item.tool);

  lcd.setTextSize(1);
  lcd.setTextColor(C_CYAN, C_BLACK);
  lcd.setCursor(18, 100);
  lcd.print(item.text);

  lcd.fillCircle(32, 140, 14, c);

  lcd.setTextSize(3);
  lcd.setTextColor(c, C_BLACK);
  lcd.setCursor(58, 128);
  lcd.print(item.status);

  lcd.drawRect(14, 178, 212, 72, C_MID);

  lcd.setTextSize(1);
  lcd.setTextColor(C_WHITE, C_BLACK);
  lcd.setCursor(22, 192);

  String d = item.detail;
  if (d.length() > 120) {
    d = d.substring(0, 120);
  }
  lcd.print(d);

  lcd.setTextColor(C_YELLOW, C_BLACK);
  lcd.setCursor(22, 262);
  lcd.print("Item ");
  lcd.print(selectedIndex + 1);
  lcd.print(" / ");
  lcd.print(taskCount);

  drawFooter();

  lastScreenState = "DETAIL";
}

void drawMessage(const char* title, String msg, uint16_t color) {
  lcd.fillScreen(C_BLACK);

  drawHeader(title, "ESP32 API Client");

  lcd.setTextSize(1);
  lcd.setTextColor(color, C_BLACK);
  lcd.setCursor(16, 80);
  lcd.print(msg);

  drawFooter();
}

// =========================
// Wi-Fi
// =========================

void connectWiFi() {
  lastScreenState = "WIFI";

  drawMessage("WiFi", "Connecting...", C_YELLOW);

  WiFi.mode(WIFI_STA);
  WiFi.begin(WIFI_SSID, WIFI_PASS);

  unsigned long start = millis();

  while (WiFi.status() != WL_CONNECTED && millis() - start < 15000) {
    delay(500);
    Serial.print(".");
  }

  Serial.println();

  if (WiFi.status() == WL_CONNECTED) {
    Serial.print("WiFi OK. ESP32 IP: ");
    Serial.println(WiFi.localIP());

    drawMessage("WiFi OK", WiFi.localIP().toString(), C_GREEN);
    delay(800);
  } else {
    drawMessage("WiFi Fail", "Check SSID / password", C_RED);
  }
}

// =========================
// API 解析
// =========================

String buildSignature(JsonDocument& doc) {
  String sig = "";

  JsonArray tools = doc["tools"].as<JsonArray>();

  for (JsonObject tool : tools) {
    const char* toolName = tool["name"] | "Tool";
    sig += toolName;
    sig += "|";

    JsonArray toolTasks = tool["tasks"].as<JsonArray>();

    if (toolTasks.size() == 0) {
      sig += "IDLE:connected;";
    } else {
      for (JsonObject task : toolTasks) {
        const char* status = task["status"] | "IDLE";
        const char* text = task["text"] | "";

        sig += status;
        sig += ":";
        sig += text;
        sig += ";";
      }
    }

    sig += "#";
  }

  return sig;
}

void parseTasks(JsonDocument& doc) {
  taskCount = 0;

  JsonArray tools = doc["tools"].as<JsonArray>();

  for (JsonObject tool : tools) {
    if (taskCount >= MAX_TASKS) break;

    const char* toolName = tool["name"] | "Tool";
    JsonArray toolTasks = tool["tasks"].as<JsonArray>();

    if (toolTasks.size() == 0) {
      tasks[taskCount].tool = toolName;
      tasks[taskCount].text = "connected";
      tasks[taskCount].status = "IDLE";
      tasks[taskCount].detail = String(toolName) + " is online and ready.";
      taskCount++;
    } else {
      for (JsonObject task : toolTasks) {
        if (taskCount >= MAX_TASKS) break;

        const char* status = task["status"] | "IDLE";
        const char* text = task["text"] | "";
        const char* shortText = task["short"] | "";

        tasks[taskCount].tool = toolName;
        tasks[taskCount].text = text;
        tasks[taskCount].status = status;
        tasks[taskCount].detail = String(toolName) + " / " + String(status) + " / " + String(text);

        if (strlen(shortText) > 0) {
          tasks[taskCount].detail += " / ";
          tasks[taskCount].detail += shortText;
        }

        taskCount++;
      }
    }
  }

  if (selectedIndex >= taskCount) {
    selectedIndex = taskCount - 1;
  }

  if (selectedIndex < 0) {
    selectedIndex = 0;
  }

  listTop = calcListTop();
}

// =========================
// 错误页
// =========================

void drawApiFail(int code) {
  String state = "FAIL:";
  state += code;

  if (lastScreenState == state) {
    return;
  }

  lastScreenState = state;

  lcd.fillScreen(C_BLACK);
  drawHeader("API Fail", "Cannot reach Windows API");

  lcd.setTextSize(1);
  lcd.setTextColor(C_RED, C_BLACK);
  lcd.setCursor(16, 80);
  lcd.print("HTTP code: ");
  lcd.print(code);

  lcd.setTextColor(C_WHITE, C_BLACK);
  lcd.setCursor(16, 120);
  lcd.print("Check Windows IP / Firewall / Python API");

  drawFooter();
}

void drawJsonFail(const char* errorText) {
  String state = "JSON:";
  state += errorText;

  if (lastScreenState == state) {
    return;
  }

  lastScreenState = state;

  lcd.fillScreen(C_BLACK);
  drawHeader("JSON Fail", "Parse error");

  lcd.setTextSize(1);
  lcd.setTextColor(C_RED, C_BLACK);
  lcd.setCursor(16, 80);
  lcd.print(errorText);

  drawFooter();
}

// =========================
// 拉 API + 更新 UI
// =========================

void redrawCurrentView() {
  if (viewMode == 0) {
    if (lastScreenState != "LIST") {
      drawListFull();
    } else {
      drawListRowsOnly();
    }
  } else {
    drawDetailFull();
  }
}

void fetchAndUpdate(bool forceRedraw = false) {
  if (WiFi.status() != WL_CONNECTED) {
    connectWiFi();
    return;
  }

  HTTPClient http;
  http.setTimeout(1500);

  Serial.print("GET ");
  Serial.println(API_URL);

  http.begin(API_URL);
  int code = http.GET();

  if (code != 200) {
    Serial.print("HTTP fail: ");
    Serial.println(code);

    drawApiFail(code);
    http.end();
    return;
  }

  String payload = http.getString();
  http.end();

  JsonDocument doc;
  DeserializationError err = deserializeJson(doc, payload);

  if (err) {
    Serial.print("JSON fail: ");
    Serial.println(err.c_str());

    drawJsonFail(err.c_str());
    return;
  }

  bool ok = doc["ok"] | false;

  if (!ok) {
    lastScreenState = "API_NOT_OK";

    lcd.fillScreen(C_BLACK);
    drawHeader("API Not OK", "Server returned ok:false");

    lcd.setTextSize(1);
    lcd.setTextColor(C_RED, C_BLACK);
    lcd.setCursor(16, 80);
    lcd.print(payload.substring(0, 180));

    drawFooter();
    return;
  }

  String sig = buildSignature(doc);

  if (!forceRedraw && sig == lastDataSignature && (lastScreenState == "LIST" || lastScreenState == "DETAIL")) {
    Serial.println("API OK, no data change");
    return;
  }

  lastDataSignature = sig;

  parseTasks(doc);

  Serial.print("API data updated. taskCount=");
  Serial.println(taskCount);

  redrawCurrentView();
}

// =========================
// 按键处理：按下立即触发
// =========================

void markKey(const char* keyName) {
  lastKeyText = keyName;
  Serial.print("KEY: ");
  Serial.println(keyName);
  drawKeyDebug();
}

void handleK1() {
  markKey("K1");

  if (taskCount <= 0) return;

  int oldIndex = selectedIndex;

  selectedIndex--;
  if (selectedIndex < 0) selectedIndex = taskCount - 1;

  if (viewMode == 0) {
    updateSelection(oldIndex, selectedIndex);
  } else {
    drawDetailFull();
  }
}

void handleK2() {
  markKey("K2");

  if (taskCount <= 0) return;

  int oldIndex = selectedIndex;

  selectedIndex++;
  if (selectedIndex >= taskCount) selectedIndex = 0;

  if (viewMode == 0) {
    updateSelection(oldIndex, selectedIndex);
  } else {
    drawDetailFull();
  }
}

void handleK3() {
  markKey("K3");

  if (viewMode == 0) {
    viewMode = 1;
    drawDetailFull();
  } else {
    viewMode = 0;
    drawListFull();
  }
}

void handleK4() {
  markKey("K4");

  lastDataSignature = "";
  fetchAndUpdate(true);
}

void readButtons() {
  bool k1 = digitalRead(KEY1);
  bool k2 = digitalRead(KEY2);
  bool k3 = digitalRead(KEY3);
  bool k4 = digitalRead(KEY4);

  unsigned long now = millis();

  if (now - lastKeyTime < KEY_DEBOUNCE_MS) {
    key1Last = k1;
    key2Last = k2;
    key3Last = k3;
    key4Last = k4;
    return;
  }

  // HIGH -> LOW：按下瞬间触发
  if (key1Last == HIGH && k1 == LOW) {
    lastKeyTime = now;
    handleK1();
  }

  if (key2Last == HIGH && k2 == LOW) {
    lastKeyTime = now;
    handleK2();
  }

  if (key3Last == HIGH && k3 == LOW) {
    lastKeyTime = now;
    handleK3();
  }

  if (key4Last == HIGH && k4 == LOW) {
    lastKeyTime = now;
    handleK4();
  }

  key1Last = k1;
  key2Last = k2;
  key3Last = k3;
  key4Last = k4;
}

// =========================
// 初始化
// =========================

void setup() {
  Serial.begin(115200);
  delay(500);

  pinMode(KEY1, INPUT_PULLUP);
  pinMode(KEY2, INPUT_PULLUP);
  pinMode(KEY3, INPUT_PULLUP);
  pinMode(KEY4, INPUT_PULLUP);

  key1Last = digitalRead(KEY1);
  key2Last = digitalRead(KEY2);
  key3Last = digitalRead(KEY3);
  key4Last = digitalRead(KEY4);

  lcd.init();

  // 硬件已 180° 翻转：原 rotation=2，翻转后正确朝向为 rotation=0。
  lcd.setRotation(0);

  lcd.invertDisplay(false);

  C_BLACK  = lcd.color565(0, 0, 0);
  C_WHITE  = lcd.color565(255, 255, 255);
  C_BLUE   = lcd.color565(0, 75, 180);
  C_CYAN   = lcd.color565(0, 220, 255);
  C_GREEN  = lcd.color565(0, 220, 80);
  C_YELLOW = lcd.color565(255, 220, 0);
  C_RED    = lcd.color565(255, 40, 40);
  C_DARK   = lcd.color565(32, 32, 32);
  C_MID    = lcd.color565(55, 55, 55);
  C_IDLE   = lcd.color565(0, 150, 70);

  connectWiFi();
  fetchAndUpdate(true);
}

// =========================
// 主循环
// =========================

void loop() {
  // 按键优先
  readButtons();

  static unsigned long lastFetch = 0;
  unsigned long now = millis();

  // API 自动刷新放慢到 2 秒，避免影响按键手感
  if (now - lastFetch >= 2000) {
    lastFetch = now;
    fetchAndUpdate(false);
  }
}

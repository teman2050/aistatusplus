// AIStatus+ 外接屏幕端固件（读中转聚合，节点→工具→任务，与网页看板同一套渲染）
// 数据源：RELAY_URL = 中转 /api/nodes/summary（HTTPS + X-Token 访问令牌）。读到所有电脑。
// 画面：设备组头 → 该设备各 AI（工具名 + 任务行：状态色·workspace·活动文本·用时/tokens）→ 下一台。
// K4 切 折叠/完整；默认自动轮滚，K1/K2 手动、闲置6s 恢复自动、K3 回顶。纯展示。
// 硬件：ESP32-S3 + ST7789 240x320，rotation=0，efontCN_16 中文。
// 依赖：LovyanGFX、ArduinoJson(>=7)。首次复制 user_config.example.h -> user_config.h。

#include <LovyanGFX.hpp>
#include <WiFi.h>
#include <WiFiClientSecure.h>
#include <HTTPClient.h>
#include <ArduinoJson.h>
#include "user_config.h"
#ifndef USE_CJK_FONT
#define USE_CJK_FONT 1
#endif

// ===== 屏幕（已验证配置）=====
class LGFX : public lgfx::LGFX_Device {
  lgfx::Panel_ST7789 _panel; lgfx::Bus_SPI _bus;
public:
  LGFX(void){
    { auto c=_bus.config(); c.spi_host=SPI2_HOST; c.spi_mode=0; c.freq_write=40000000; c.freq_read=16000000;
      c.spi_3wire=false; c.use_lock=true; c.dma_channel=SPI_DMA_CH_AUTO; c.pin_sclk=12; c.pin_mosi=11; c.pin_miso=-1; c.pin_dc=9;
      _bus.config(c); _panel.setBus(&_bus); }
    { auto c=_panel.config(); c.pin_cs=10; c.pin_rst=8; c.pin_busy=-1; c.panel_width=240; c.panel_height=320;
      c.offset_x=0; c.offset_y=0; c.offset_rotation=0; c.dummy_read_pixel=8; c.dummy_read_bits=1;
      c.readable=false; c.invert=false; c.rgb_order=false; c.dlen_16bit=false; c.bus_shared=false; _panel.config(c); }
    setPanel(&_panel);
  }
};
LGFX lcd;

// ===== 按键 =====
#define KEY1 4
#define KEY2 5
#define KEY3 6
#define KEY4 7
bool k1L=HIGH,k2L=HIGH,k3L=HIGH,k4L=HIGH; unsigned long lastKey=0; const unsigned long DEBOUNCE=120;

// ===== 颜色 =====
uint16_t C_BLACK,C_WHITE,C_GREY,C_BLUE,C_CYAN,C_GREEN,C_YELLOW,C_RED,C_PURPLE,C_DARK,C_MID,C_DEVBAR,C_IDLE;
uint16_t statusColor(const String& vs){
  if(vs=="running")return C_GREEN; if(vs=="waiting")return C_YELLOW; if(vs=="error")return C_RED;
  if(vs=="done_event")return C_CYAN; if(vs=="paused")return C_PURPLE; if(vs=="stale")return C_YELLOW; return C_IDLE;
}
// 状态派生文案（与桌面 TaskRow.taskText 一致）
String taskText(const String& vs,const String& summary){
  if(vs=="stale")return "失联，等待恢复"; if(vs=="paused")return "服务限流，重试中";
  if(summary.length())return summary;
  if(vs=="running")return "处理中"; if(vs=="waiting")return "等待输入"; if(vs=="error")return "执行失败"; return "";
}
int stPriority(const String& vs){ // 越小越优先（error 最优先）
  if(vs=="error")return 0; if(vs=="waiting")return 1; if(vs=="paused")return 2; if(vs=="running")return 3; if(vs=="stale")return 4; if(vs=="done_event")return 5; return 6;
}

// ===== 数据模型 =====
#define MAX_NODES 6
#define MAX_TOOLS 6
#define MAX_TASKS 6
struct Task { String vs, ws, txt; long sec; long tok; };
struct Tool { String name, quota; Task tasks[MAX_TASKS]; int taskCount; };
struct Node { String name; bool online; String net; Tool tools[MAX_TOOLS]; int toolCount; };
Node g_nodes[MAX_NODES]; int g_nodeCount=0;

String worstNodeStatus(const Node& nd){
  String best=""; int bp=99;
  for(int t=0;t<nd.toolCount;t++) for(int k=0;k<nd.tools[t].taskCount;k++){ int p=stPriority(nd.tools[t].tasks[k].vs); if(p<bp){bp=p; best=nd.tools[t].tasks[k].vs;} }
  return best.length()?best:String("idle");
}

// ===== 渲染项（扁平列表）=====
enum { K_DEV, K_TOOL, K_TASK, K_IDLE, K_QUOTA, K_COMPACT, K_NET };
#define MAX_ITEMS 130
struct Item { uint8_t kind; String a,b,c; uint16_t color; bool online; };
Item g_items[MAX_ITEMS]; int g_itemCount=0;
void addItem(uint8_t k,const String&a,const String&b,const String&c,uint16_t col,bool on){ if(g_itemCount>=MAX_ITEMS)return; Item&it=g_items[g_itemCount++]; it.kind=k; it.a=a; it.b=b; it.c=c; it.color=col; it.online=on; }

String fmtTokens(long tok){ if(tok<=0)return ""; if(tok>=1000000){char b[16];snprintf(b,sizeof(b),"%.1fm",tok/1000000.0);return String(b);} if(tok>=1000){char b[16];snprintf(b,sizeof(b),"%.1fk",tok/1000.0);return String(b);} return String(tok); }
String fmtElapsed(long s){ long h=s/3600,m=(s%3600)/60,ss=s%60; char b[16]; if(h>0)snprintf(b,sizeof(b),"%ld:%02ld:%02ld",h,m,ss); else snprintf(b,sizeof(b),"%02ld:%02ld",m,ss); return String(b); }
String fmtMeta(const Task& tk){ String r; String tt=fmtTokens(tk.tok); if(tt.length())r+=tt+" "; r+=fmtElapsed(tk.sec); return r; }
String quotaShort(const String& q){ int i=q.indexOf('|'); return i>=0? q.substring(i+1) : q; } // "session|9:30pm" -> "9:30pm"

bool g_collapsed=false;
void buildItems(){
  g_itemCount=0;
  for(int i=0;i<g_nodeCount;i++){
    Node& nd=g_nodes[i];
    addItem(K_DEV, nd.name, "", "", 0, nd.online);
    if(nd.net=="down") addItem(K_NET,"断网","","",C_RED,true);
    else if(nd.net=="flaky") addItem(K_NET,"网络抖动","","",C_YELLOW,true);
    for(int t=0;t<nd.toolCount;t++){
      Tool& tl=nd.tools[t];
      if(g_collapsed){
        String cnt = tl.taskCount>0 ? String(tl.taskCount)+" 任务" : String("");
        // 折叠：工具聚合状态
        String ws=""; int bp=99; for(int k=0;k<tl.taskCount;k++){int p=stPriority(tl.tasks[k].vs); if(p<bp){bp=p; ws=tl.tasks[k].vs;}}
        addItem(K_COMPACT, tl.name, cnt, "", statusColor(ws.length()?ws:"idle"), true);
      } else if(tl.quota.length()>0){
        addItem(K_QUOTA, tl.name, quotaShort(tl.quota), "", C_RED, true);
      } else {
        addItem(K_TOOL, tl.name, "", "", C_WHITE, true);
        if(tl.taskCount==0){ addItem(K_IDLE, "", "在线", "", C_GREEN, true); }
        else for(int k=0;k<tl.taskCount;k++){ Task& tk=tl.tasks[k]; addItem(K_TASK, tk.ws, tk.txt, fmtMeta(tk), statusColor(tk.vs), true); }
      }
    }
  }
}

// ===== 布局 =====
const int HEAD_H=36, FOOT_Y=298, BODY_TOP=38, LINE_H=22; const int BODY_H=FOOT_Y-BODY_TOP; const int VIS=BODY_H/LINE_H;
int g_scroll=0; String lastSig="", lastSource="", lastScreen="";
int maxScroll(){ int m=g_itemCount-VIS; return m>0?m:0; }
String clipW(const String& s,int px){ int w=0,i=0; while(i<(int)s.length()){ unsigned char c=s[i]; int cw=(c<0x80)?8:16; int step=(c<0x80)?1:((c>>5)==0x6?2:((c>>4)==0xE?3:4)); if(w+cw>px)break; w+=cw; i+=step; } return s.substring(0,i); }

void drawHeader(){
  lcd.fillRect(0,0,240,HEAD_H,C_BLUE); lcd.setTextColor(C_WHITE,C_BLUE);
  lcd.setCursor(8,10); lcd.print("AIStatus+");
  String meta=lastSource+" "+String(g_nodeCount)+(g_collapsed?" 折叠":" 完整");
  lcd.setCursor(240-meta.length()*9,10); lcd.print(clipW(meta,150));
}
void drawFooter(){ lcd.fillRect(0,FOOT_Y,240,320-FOOT_Y,C_DARK); lcd.setTextColor(C_WHITE,C_DARK); lcd.setCursor(6,FOOT_Y+4); lcd.print("K1/K2 滚 K3 顶 K4 折叠/完整"); }

void drawRow(const Item& it,int y){
  switch(it.kind){
    case K_DEV:{ lcd.fillRect(0,y,240,LINE_H,C_DEVBAR); lcd.fillCircle(12,y+11,5, it.online?C_GREEN:C_IDLE);
      lcd.setTextColor(C_WHITE,C_DEVBAR); lcd.setCursor(26,y+3); lcd.print(clipW(it.a,170));
      if(!it.online){ lcd.setTextColor(C_GREY,C_DEVBAR); lcd.setCursor(196,y+3); lcd.print("离线"); } break; }
    case K_NET:{ lcd.fillCircle(30,y+11,4,it.color); lcd.setTextColor(it.color,C_BLACK); lcd.setCursor(46,y+3); lcd.print(it.a); break; }
    case K_COMPACT:{ lcd.fillCircle(16,y+11,5,it.color); lcd.setTextColor(C_WHITE,C_BLACK); lcd.setCursor(28,y+3); lcd.print(clipW(it.a,110));
      lcd.setTextColor(C_GREY,C_BLACK); lcd.setCursor(200,y+3); lcd.print(it.b); break; }
    case K_TOOL:{ lcd.setTextColor(C_WHITE,C_BLACK); lcd.setCursor(18,y+3); lcd.print(clipW(it.a,210)); lcd.drawLine(18,y+LINE_H-2,222,y+LINE_H-2,C_MID); break; }
    case K_TASK:{ lcd.fillCircle(34,y+11,4,it.color); lcd.setTextColor(C_CYAN,C_BLACK); String ws=clipW(it.a,64); lcd.setCursor(46,y+3); lcd.print(ws);
      lcd.setTextColor(C_WHITE,C_BLACK); lcd.setCursor(46+ws.length()*8+4,y+3); lcd.print(clipW(it.b,120-ws.length()*4));
      if(it.c.length()){ lcd.setTextColor(C_GREY,C_BLACK); lcd.setCursor(240-it.c.length()*9,y+3); lcd.print(it.c); } break; }
    case K_IDLE:{ lcd.fillCircle(34,y+11,4,C_GREEN); lcd.setTextColor(C_IDLE,C_BLACK); lcd.setCursor(46,y+3); lcd.print(it.b); break; }
    case K_QUOTA:{ lcd.setTextColor(C_RED,C_BLACK); lcd.setCursor(18,y+3); lcd.print(clipW(it.a,90)); lcd.setCursor(118,y+3); lcd.print("配额 "); lcd.print(clipW(it.b,90)); break; }
  }
}
void drawBody(){
  lcd.fillRect(0,BODY_TOP,240,BODY_H,C_BLACK);
  if(g_itemCount==0){ lcd.setTextColor(C_YELLOW,C_BLACK); lcd.setCursor(20,120); lcd.print("还没有电脑上报"); return; }
  for(int r=0;r<VIS;r++){ int idx=g_scroll+r; if(idx>=g_itemCount)break; drawRow(g_items[idx],BODY_TOP+r*LINE_H); }
}
void drawAll(){ lcd.fillScreen(C_BLACK); drawHeader(); drawFooter(); drawBody(); lastScreen="VIEW"; }
void drawMsg(const String& title,const String& msg,uint16_t col){ lcd.fillScreen(C_BLACK); lcd.fillRect(0,0,240,HEAD_H,C_BLUE); lcd.setTextColor(C_WHITE,C_BLUE); lcd.setCursor(8,10); lcd.print(title); lcd.setTextColor(col,C_BLACK); lcd.setCursor(12,90); lcd.print(msg); }

// ===== WiFi =====
void connectWiFi(){
  drawMsg("WiFi","Connecting...",C_YELLOW); WiFi.mode(WIFI_STA); WiFi.begin(WIFI_SSID,WIFI_PASS);
  unsigned long s=millis(); while(WiFi.status()!=WL_CONNECTED && millis()-s<15000){ delay(400); Serial.print("."); } Serial.println();
  if(WiFi.status()==WL_CONNECTED){ drawMsg("WiFi OK",WiFi.localIP().toString(),C_GREEN); delay(600); } else drawMsg("WiFi Fail","check SSID / password",C_RED);
}

// ===== 解析 /api/nodes/summary =====
bool parseNodes(const String& payload){
  JsonDocument doc; if(deserializeJson(doc,payload)) return false;
  if(!(doc["ok"]|false)) return false;
  g_nodeCount=0;
  for(JsonObject n : doc["nodes"].as<JsonArray>()){
    if(g_nodeCount>=MAX_NODES) break;
    Node& nd=g_nodes[g_nodeCount];
    nd.name=(const char*)(n["name"]|"?"); nd.online=n["online"]|false; nd.net=(const char*)(n["network"]|"ok"); nd.toolCount=0;
    JsonArray tasksArr=n["tasks"].as<JsonArray>();
    for(JsonObject t : n["tools"].as<JsonArray>()){
      if(nd.toolCount>=MAX_TOOLS) break;
      Tool& tl=nd.tools[nd.toolCount]; tl.name=(const char*)(t["tool_name"]|"tool"); tl.quota=(const char*)(t["quota"]|""); tl.taskCount=0;
      String tid=(const char*)(t["tool_id"]|"");
      for(JsonObject tk : tasksArr){
        if(tl.taskCount>=MAX_TASKS) break;
        if(String((const char*)(tk["tool_id"]|""))!=tid) continue;
        Task& ts=tl.tasks[tl.taskCount]; ts.vs=(const char*)(tk["visible_status"]|""); ts.ws=(const char*)(tk["workspace"]|"");
        ts.txt=taskText(ts.vs,(const char*)(tk["summary"]|"")); ts.sec=tk["elapsed_seconds"]|0; ts.tok=tk["tokens"]|0;
        tl.taskCount++;
      }
      nd.toolCount++;
    }
    g_nodeCount++;
  }
  return true;
}

// ===== 取数（HTTPS + X-Token）=====
bool fetchAndParse(int& httpCode){
  String url=RELAY_URL; if(url.length()==0){httpCode=0;return false;}
  bool https=url.startsWith("https");
  HTTPClient http; WiFiClient plain; WiFiClientSecure secure;
  if(https){ secure.setInsecure(); if(!http.begin(secure,url)){httpCode=-1;return false;} }
  else { if(!http.begin(plain,url)){httpCode=-1;return false;} }
  if(strlen(RELAY_TOKEN)>0) http.addHeader("X-Token",RELAY_TOKEN);
  http.setTimeout(4000);
  httpCode=http.GET();
  if(httpCode!=200){ http.end(); return false; }
  String payload=http.getString(); http.end();
  return parseNodes(payload);
}

String buildSig(){ String s; for(int i=0;i<g_nodeCount;i++){ Node&nd=g_nodes[i]; s+=nd.name; s+=nd.online?"1":"0"; s+=nd.net; s+="|"; for(int t=0;t<nd.toolCount;t++){ Tool&tl=nd.tools[t]; s+=tl.name; s+=tl.quota; s+=":"; for(int k=0;k<tl.taskCount;k++){ s+=tl.tasks[k].vs; s+=tl.tasks[k].ws; s+=tl.tasks[k].txt; s+=";"; } s+="#"; } } return s; }

void refreshItems(){ buildItems(); if(g_scroll>maxScroll())g_scroll=maxScroll(); if(g_scroll<0)g_scroll=0; }

void update(bool force){
  if(WiFi.status()!=WL_CONNECTED){ connectWiFi(); return; }
  int code=0; bool ok=fetchAndParse(code);
  if(!ok){
    String scr = "ERR:"+String(code);
    if(lastScreen!=scr){ lastScreen=scr;
      if(code==401) drawMsg("令牌不对","检查 user_config.h 的 RELAY_TOKEN",C_RED);
      else drawMsg("连不上中转","code "+String(code)+" · 检查 RELAY_URL/网络",C_RED);
    }
    return;
  }
  lastSource="CLOUD";
  String sig=buildSig();
  if(!force && sig==lastSig && lastScreen=="VIEW") return;
  lastSig=sig; refreshItems(); drawAll();
}

// ===== 滚动 + 按键 =====
unsigned long lastManual=0,lastAuto=0; const unsigned long MANUAL_HOLD=6000,AUTO_STEP=2500;
void scrollTo(int s,bool manual){ int m=maxScroll(); if(s<0)s=0; if(s>m)s=m; if(s!=g_scroll){ g_scroll=s; drawBody(); } if(manual)lastManual=millis(); }
void readButtons(){
  bool k1=digitalRead(KEY1),k2=digitalRead(KEY2),k3=digitalRead(KEY3),k4=digitalRead(KEY4); unsigned long now=millis();
  if(now-lastKey>=DEBOUNCE){
    if(k1L==HIGH&&k1==LOW){lastKey=now; scrollTo(g_scroll-1,true);}
    if(k2L==HIGH&&k2==LOW){lastKey=now; scrollTo(g_scroll+1,true);}
    if(k3L==HIGH&&k3==LOW){lastKey=now; scrollTo(0,true);}
    if(k4L==HIGH&&k4==LOW){lastKey=now; g_collapsed=!g_collapsed; g_scroll=0; refreshItems(); drawAll(); lastManual=now;}
  }
  k1L=k1;k2L=k2;k3L=k3;k4L=k4;
}

// ===== 初始化 / 主循环 =====
void setup(){
  Serial.begin(115200); delay(400);
  pinMode(KEY1,INPUT_PULLUP); pinMode(KEY2,INPUT_PULLUP); pinMode(KEY3,INPUT_PULLUP); pinMode(KEY4,INPUT_PULLUP);
  k1L=digitalRead(KEY1); k2L=digitalRead(KEY2); k3L=digitalRead(KEY3); k4L=digitalRead(KEY4);
  lcd.init(); lcd.setRotation(0); lcd.invertDisplay(false);
#if USE_CJK_FONT
  lcd.setFont(&fonts::efontCN_16);
#endif
  lcd.setTextSize(1);
  C_BLACK=lcd.color565(0,0,0); C_WHITE=lcd.color565(255,255,255); C_GREY=lcd.color565(150,150,150); C_BLUE=lcd.color565(0,75,180);
  C_CYAN=lcd.color565(0,210,255); C_GREEN=lcd.color565(0,220,80); C_YELLOW=lcd.color565(255,210,0); C_RED=lcd.color565(255,60,60);
  C_PURPLE=lcd.color565(150,110,255); C_DARK=lcd.color565(28,28,28); C_MID=lcd.color565(60,60,60); C_DEVBAR=lcd.color565(18,40,78); C_IDLE=lcd.color565(0,150,70);
  connectWiFi(); update(true);
}
void loop(){
  readButtons(); unsigned long now=millis();
  static unsigned long lastFetch=0; if(now-lastFetch>=3000){ lastFetch=now; update(false); }
  if(g_itemCount>VIS && now-lastManual>MANUAL_HOLD && now-lastAuto>AUTO_STEP){ lastAuto=now; int nx=g_scroll+1; if(nx>maxScroll())nx=0; g_scroll=nx; drawBody(); }
}

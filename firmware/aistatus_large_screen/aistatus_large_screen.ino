// AIStatus+ 外接屏幕端固件（读中转聚合，节点→工具→任务）
// 数据源：RELAY_URL = 中转 /api/nodes/summary（HTTPS + X-Token 访问令牌）。读到所有电脑。
// 画面三段：上=设备与当前任务（可滚动），中=所有 AI 的统一配额剩余，下=token 用量。
//
// 配色只做一件事：让你一眼看出哪台需要你。
//   绿环 = 闲置，没事           （空心，最安静）
//   黄点 = 运行中               （实心，正在忙）
//   红点 = 需要你：等待输入 / 出错 / 配额耗尽
//   灰环 = 失联
// 除状态点外不用彩色：设备名、工具名、活动文本一律灰阶。
//
// 配额：显示到恢复时刻的倒计时（如「剩 2h29m · 15:10」），倒计时归零即转绿显示「配额已恢复」，
//       并继续 3s 轮询等中转把 paused 放掉。倒计时靠 NTP 对时（TZ_INFO），未对上时只显示恢复时刻。
//
// K4 切 折叠/完整；默认自动轮滚，K1/K2 手动、闲置6s 恢复自动、K3 回顶。纯展示。
// 硬件：ESP32-S3 + ST7796 320x480（4.0 寸 SPI 模块 40002），rotation=0，efontCN_16 中文。
// 依赖：LovyanGFX、ArduinoJson(>=7)。首次复制 user_config.example.h -> user_config.h 填 WiFi/令牌。

#include <LovyanGFX.hpp>
#include <WiFi.h>
#include <WiFiClientSecure.h>
#include <HTTPClient.h>
#include <ArduinoJson.h>
#include <time.h>
#include "user_config.h"
#ifndef USE_CJK_FONT
#define USE_CJK_FONT 1
#endif
#ifndef TZ_INFO
#define TZ_INFO "CST-8"
#endif
#ifndef LCD_SPI_FREQ_WRITE
#define LCD_SPI_FREQ_WRITE 40000000
#endif
#ifndef LCD_INVERT
#define LCD_INVERT false
#endif
#ifndef LCD_RGB_ORDER
#define LCD_RGB_ORDER false
#endif

constexpr int SCREEN_W = 320;
constexpr int SCREEN_H = 480;

// 前置声明：Arduino 会把自动生成的函数原型插到「第一个函数」之前，
// 而下面有函数以 const Node&/Task&/Item& 为参数，原型会跑到 struct 定义之前。
// 先声明这些类型即可（引用参数用不完整类型合法），否则报 'Node does not name a type'。
struct Task; struct Tool; struct Node; struct Item; struct QuotaTool;

// ===== 屏幕配置 =====
class LGFX : public lgfx::LGFX_Device {
  lgfx::Panel_ST7796 _panel; lgfx::Bus_SPI _bus;
public:
  LGFX(void){
    { auto c=_bus.config(); c.spi_host=SPI2_HOST; c.spi_mode=0; c.freq_write=LCD_SPI_FREQ_WRITE; c.freq_read=16000000;
      c.spi_3wire=false; c.use_lock=true; c.dma_channel=SPI_DMA_CH_AUTO; c.pin_sclk=12; c.pin_mosi=11; c.pin_miso=-1; c.pin_dc=9;
      _bus.config(c); _panel.setBus(&_bus); }
    { auto c=_panel.config(); c.pin_cs=10; c.pin_rst=8; c.pin_busy=-1; c.panel_width=SCREEN_W; c.panel_height=SCREEN_H;
      c.offset_x=0; c.offset_y=0; c.offset_rotation=0; c.dummy_read_pixel=8; c.dummy_read_bits=1;
      c.readable=false; c.invert=LCD_INVERT; c.rgb_order=LCD_RGB_ORDER; c.dlen_16bit=false; c.bus_shared=false; _panel.config(c); }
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

// ===== 颜色（对齐桌面端 styles.css：近黑底 + 灰阶文字层次）=====
uint16_t C_BG,C_FG,C_DIM,C_DIM2,C_HAIR,C_DEVBG,C_GREEN,C_YELLOW,C_RED;
uint16_t C_ACC_CLA,C_ACC_COD,C_ACC_CUR,C_ACC_DEF;   // 各 AI 品牌强调色（工具左侧色轨）
uint16_t accentFor(const String& tid){
  if(tid=="claude_code")return C_ACC_CLA; if(tid=="codex")return C_ACC_COD; if(tid=="cursor")return C_ACC_CUR; return C_ACC_DEF;
}

// 状态 → 颜色 / 点形（1=实心点 需要注意，2=空心环 安静）
// running 是黄的、绿环只在闲置出现，所以扫一眼「有没有绿」就知道有没有事。
uint16_t statusColor(const String& vs){
  if(vs=="error"||vs=="waiting"||vs=="paused")return C_RED;   // 需要你介入
  if(vs=="running")return C_YELLOW;                            // 正在忙
  if(vs=="stale")return C_DIM2;                                // 失联
  return C_GREEN;                                              // idle / done_event
}
uint8_t statusDot(const String& vs){
  if(vs=="error"||vs=="waiting"||vs=="paused"||vs=="running")return 1;
  return 2;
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
struct Task { String vs, ws, txt; long sec; long long tok; };
// wkPct/sesPct：周 / 会话额度已用百分比（0-100）；保留小数，<0 = 没这个数。wkReset/sesReset = 重置 epoch 秒。
struct Tool { String id, name, quota; uint16_t accent; double wkPct, sesPct; long wkReset, sesReset; Task tasks[MAX_TASKS]; int taskCount; };
struct Node { String name; bool online; String net; Tool tools[MAX_TOOLS]; int toolCount; };
Node g_nodes[MAX_NODES]; int g_nodeCount=0;

// ===== 全局 AI 配额（中区）=====
// 所有节点最近上报的数据按 tool_id 聚合：同一个 AI 只显示一份；used 保留小数，最终剩余量按 floor(100-used) 显示。
#define MAX_QTOOLS 6
struct QuotaTool {
  String id, name, blocked;
  uint16_t accent;
  double wkUsed, sesUsed;
  long wkReset, sesReset, blockedReset;
  bool blockedWeekly;
};
QuotaTool g_quota[MAX_QTOOLS]; int g_quotaCount=0;

int findQuota(const String& id){ for(int i=0;i<g_quotaCount;i++) if(g_quota[i].id==id) return i; return -1; }
int addQuota(const String& id,const String& name,uint16_t accent){
  if(g_quotaCount>=MAX_QTOOLS) return -1;
  QuotaTool& q=g_quota[g_quotaCount]; q.id=id; q.name=name; q.blocked=""; q.accent=accent;
  q.wkUsed=-1; q.sesUsed=-1; q.wkReset=0; q.sesReset=0; q.blockedReset=0; q.blockedWeekly=false;
  return g_quotaCount++;
}

// ===== token 用量（下半屏）=====
// 桌面端按自然日/自然月累计后上报；这里把所有电脑的同一个 AI 加在一起 —— 要的是「我一共烧了多少」。
// known=false：这个 AI 报不出 token 数（Cursor 会话存在 SQLite 里，拿不到），显示 — 而不是编个 0。
#define MAX_UTOOLS 6
struct UseTool { String id, name; long long d, m; bool known; };
UseTool g_use[MAX_UTOOLS]; int g_useCount=0;
long long g_dayTotal=0, g_monTotal=0;

int findUse(const String& id){ for(int i=0;i<g_useCount;i++) if(g_use[i].id==id) return i; return -1; }
int addUse(const String& id){
  if(g_useCount>=MAX_UTOOLS) return -1;
  UseTool& u=g_use[g_useCount]; u.id=id; u.name=id; u.d=0; u.m=0; u.known=false; return g_useCount++;
}

// ===== 文本宽度（efontCN_16：ASCII 8px，CJK 16px）=====
int textW(const String& s){ int w=0,i=0; while(i<(int)s.length()){ unsigned char c=s[i]; w+=(c<0x80)?8:16; i+=(c<0x80)?1:((c>>5)==0x6?2:((c>>4)==0xE?3:4)); } return w; }
String clipW(const String& s,int px){ if(px<=0)return ""; int w=0,i=0; while(i<(int)s.length()){ unsigned char c=s[i]; int cw=(c<0x80)?8:16; int step=(c<0x80)?1:((c>>5)==0x6?2:((c>>4)==0xE?3:4)); if(w+cw>px)break; w+=cw; i+=step; } return s.substring(0,i); }

// ===== 配额倒计时 =====
// quota = "session|9:30pm" / "weekly|Monday 9am" / "quota|"，取 '|' 之后的恢复时刻。
String quotaReset(const String& q){ int i=q.indexOf('|'); return i>=0? q.substring(i+1) : q; }
bool hasQuotaResetHint(const String& q){ int i=q.indexOf('|'); if(i<0)return false; String r=q.substring(i+1); r.trim(); return r.length()>0; }

// "9:30pm" / "3pm" / "15:40" -> 时/分；"Monday 9am" 这类无法定位到今天的返回 false。
bool parseClock(const String& s0,int& h,int& m){
  String s=s0; s.trim(); s.toLowerCase();
  bool pm=false,am=false;
  if(s.endsWith("pm")){pm=true; s=s.substring(0,s.length()-2);}
  else if(s.endsWith("am")){am=true; s=s.substring(0,s.length()-2);}
  s.trim();
  int c=s.indexOf(':');
  String hs = c>=0? s.substring(0,c) : s;
  String ms = c>=0? s.substring(c+1) : String("0");
  if(hs.length()==0||ms.length()==0) return false;
  for(int i=0;i<(int)hs.length();i++) if(!isdigit((unsigned char)hs[i])) return false;
  for(int i=0;i<(int)ms.length();i++) if(!isdigit((unsigned char)ms[i])) return false;
  h=hs.toInt(); m=ms.toInt();
  if(pm&&h<12)h+=12; if(am&&h==12)h=0;
  return h<24&&m<60;
}
bool clockReady(){ return time(nullptr) > 1700000000; }  // NTP 对上了吗

// 到恢复时刻还剩几分钟。返回 -1 = 算不了（没对上时、或恢复时刻不是个钟点）。
// 恢复时刻只有「时:分」没有日期：今天的该时刻若还没到，就是它（周配额可以远到 8h 开外，别乱冻）。
// 只有当它今天已经过去、不得不滚到明天时才要小心：5h 窗口的恢复不可能在 6h 开外，
// 那说明这个时刻其实是刚刚过去的（中转稍后会放掉 paused），倒计时冻在 0，不要滚到明天去。
// 与桌面 status.ts parseResetToMs 同一套规则。
long quotaRemainMin(const String& reset,int& th,int& tmn){
  int h,m; if(!parseClock(reset,h,m)) return -1;
  if(!clockReady()) return -1;
  time_t now=time(nullptr);
  struct tm lt; localtime_r(&now,&lt);
  struct tm t=lt; t.tm_hour=h; t.tm_min=m; t.tm_sec=0;
  time_t target=mktime(&t);
  bool passed=false;
  if(target<=now){ target+=86400; passed = (target-now) > 6*3600; }
  long diff = passed ? 0 : (long)(target-now);
  th=h; tmn=m;
  return diff>0 ? (diff+59)/60 : 0;  // 不足 1 分钟仍显示 1m，不能提前宣告恢复
}

long epochRemainMin(long reset){
  if(reset<=0 || !clockReady()) return -1;
  long diff=reset-(long)time(nullptr);
  return diff>0 ? (diff+59)/60 : 0;
}

bool quotaIsWeekly(const String& quota){
  int i=quota.indexOf('|'); String k=i>=0?quota.substring(0,i):quota; k.trim(); k.toLowerCase();
  return k.startsWith("week");
}

// 同一额度窗口内取更高 used；不同窗口优先有效且更新的 reset，并始终把 used/reset 成对替换。
void mergeQuotaUsage(double used,long reset,double& best,long& bestReset){
  if(used<0) return;
  bool take=best<0;
  if(!take && reset>0 && bestReset<=0) take=true;
  else if(!take && reset>0 && bestReset>0 && reset!=bestReset) take=reset>bestReset;
  else if(!take && ((reset==bestReset) || (reset<=0 && bestReset<=0))) take=used>best;
  if(take){ best=used; bestReset=reset; }
}

void mergeBlockedQuota(QuotaTool& q,const String& quota,long wkReset,long sesReset){
  if(!quota.length()) return;
  bool weekly=quotaIsWeekly(quota);
  long reset=weekly?wkReset:sesReset;
  bool hint=hasQuotaResetHint(quota), oldHint=hasQuotaResetHint(q.blocked);
  if(!q.blocked.length() || (hint&&!oldHint) || (hint==oldHint && reset>q.blockedReset)){
    q.blocked=quota; q.blockedReset=reset; q.blockedWeekly=weekly;
  }
}

// ===== 渲染项（扁平列表）=====
enum { K_DEV, K_TOOL, K_TASK, K_IDLE, K_COMPACT, K_NET, K_GAP };
#define MAX_ITEMS 140
struct Item { uint8_t kind; String a,b,c; uint16_t color; uint16_t accent; uint8_t dot; bool online; };
Item g_items[MAX_ITEMS]; int g_itemCount=0;
void addItem(uint8_t k,const String&a,const String&b,const String&c,uint16_t col,bool on,uint8_t dot=0,uint16_t acc=0){
  if(g_itemCount>=MAX_ITEMS)return; Item&it=g_items[g_itemCount++]; it.kind=k; it.a=a; it.b=b; it.c=c; it.color=col; it.accent=acc; it.dot=dot; it.online=on;
}

// 月用量能上到十亿级，所以要 b 这一档，且全程 long long（32 位 long 会溢出）
String fmtTokens(long long tok){
  if(tok<=0)return "";
  char b[16];
  if(tok>=1000000000LL){ snprintf(b,sizeof(b),"%.1fb",tok/1000000000.0); return String(b); }
  if(tok>=1000000LL){ snprintf(b,sizeof(b),"%.1fm",tok/1000000.0); return String(b); }
  if(tok>=1000LL){ snprintf(b,sizeof(b),"%.1fk",tok/1000.0); return String(b); }
  snprintf(b,sizeof(b),"%lld",tok); return String(b);
}
String fmtElapsed(long s){ long h=s/3600,m=(s%3600)/60,ss=s%60; char b[16]; if(h>0)snprintf(b,sizeof(b),"%ld:%02ld:%02ld",h,m,ss); else snprintf(b,sizeof(b),"%02ld:%02ld",m,ss); return String(b); }
String fmtMeta(const Task& tk){ String r; String tt=fmtTokens(tk.tok); if(tt.length())r+=tt+" "; r+=fmtElapsed(tk.sec); return r; }

// 额度重置时刻 → 短文本。会话显示 HH:MM；周行已有「周」标签，只保留「XHH:MM」。需 NTP 对上。
String fmtReset(long epoch, bool weekly){
  if(epoch<=0 || time(nullptr)<=1700000000) return "";
  time_t t=(time_t)epoch; struct tm lt; localtime_r(&t,&lt);
  char b[24];
  if(weekly){ static const char* wd[]={"日","一","二","三","四","五","六"}; snprintf(b,sizeof(b),"%s%02d:%02d",wd[lt.tm_wday%7],lt.tm_hour,lt.tm_min); }
  else snprintf(b,sizeof(b),"%02d:%02d",lt.tm_hour,lt.tm_min);
  return String(b);
}
int quotaRemaining(double used){
  if(used<0) return -1;
  double remain=100.0-used; if(remain<0)remain=0; if(remain>100)remain=100;
  return (int)remain;  // 非负数直接截断即 floor；94.2 used => 5% 剩余
}
bool quotaWindowVisible(double used,long reset){
  return used>=0 && !(reset>0 && clockReady() && reset<=(long)time(nullptr));
}
uint16_t quotaColor(int remain){ if(remain<=10)return C_RED; if(remain<=30)return C_YELLOW; return C_GREEN; }

String blockedQuotaText(const QuotaTool& q,uint16_t& color,uint8_t& dot){
  String rs=quotaReset(q.blocked), at="";
  long reset=q.blockedReset;
  if(reset<=0) reset=q.blockedWeekly?q.wkReset:q.sesReset;
  long rem=-1;
  // epoch 包含日期，必须优先；文本 clock 只在没有 epoch 或尚未完成 NTP 对时时回退。
  if(reset>0 && clockReady()){
    rem=epochRemainMin(reset); at=fmtReset(reset,q.blockedWeekly);
  } else {
    int th=0,tmn=0; rem=quotaRemainMin(rs,th,tmn);
    if(rem>=0){ char ab[8]; snprintf(ab,sizeof(ab),"%02d:%02d",th,tmn); at=String(ab); }
  }
  if(rem<0){ color=C_RED; dot=1; return rs.length()?rs:String("配额耗尽"); }
  if(rem==0){ color=C_GREEN; dot=2; return "配额已恢复"; }
  char cd[24];
  if(rem>=1440) snprintf(cd,sizeof(cd),"%ldd%02ldh",rem/1440,(rem%1440)/60);
  else if(rem>=60) snprintf(cd,sizeof(cd),"%ldh%02ldm",rem/60,rem%60);
  else snprintf(cd,sizeof(cd),"%ldm",rem);
  color=C_RED; dot=1;
  return at.length()?String("剩 ")+cd+" · "+at:String("剩 ")+cd;
}

bool g_collapsed=false;
bool g_hasQuotaClock=false;
void buildItems(){
  g_itemCount=0;
  for(int i=0;i<g_nodeCount;i++){
    Node& nd=g_nodes[i];
    if(i>0) addItem(K_GAP,"","","",0,true);   // 设备之间留白，别糊成一坨
    addItem(K_DEV, nd.name, "", "", 0, nd.online);
    if(nd.net=="down") addItem(K_NET,"断网","","",C_RED,true,1);
    else if(nd.net=="flaky") addItem(K_NET,"网络抖动","","",C_RED,true,1);
    for(int t=0;t<nd.toolCount;t++){
      Tool& tl=nd.tools[t];
      uint16_t acc=tl.accent;            // 该 AI 的品牌色，贯穿它名下的每一行
      bool blocked=tl.quota.length()>0;
      int visibleTasks=0;
      for(int k=0;k<tl.taskCount;k++) if(!blocked || tl.tasks[k].vs!="paused") visibleTasks++;
      // blocked/paused 已统一提升到中区；设备内只留下同一工具仍在正常进行的任务。
      if(blocked && visibleTasks==0) continue;
      if(g_collapsed){
        String cnt = visibleTasks>0 ? String(visibleTasks)+" 任务" : String("");
        String ws=""; int bp=99; for(int k=0;k<tl.taskCount;k++){
          if(blocked && tl.tasks[k].vs=="paused") continue;
          int p=stPriority(tl.tasks[k].vs); if(p<bp){bp=p; ws=tl.tasks[k].vs;}
        }
        if(!ws.length()) ws="idle";
        addItem(K_COMPACT, tl.name, cnt, "", statusColor(ws), true, statusDot(ws), acc);
      } else {
        addItem(K_TOOL, tl.name, "", "", acc, true, 0, acc);
        if(tl.taskCount==0){ addItem(K_IDLE, "", "空闲", "", C_GREEN, true, 2, acc); }
        else for(int k=0;k<tl.taskCount;k++){
          Task& tk=tl.tasks[k]; if(blocked && tk.vs=="paused") continue;
          addItem(K_TASK, tk.ws, tk.txt, fmtMeta(tk), statusColor(tk.vs), true, statusDot(tk.vs), acc);
        }
      }
    }
  }
}

// ===== 布局：上任务 / 中配额剩余 / 下 token 用量 =====
const int HEAD_H=34, LINE_H=22, GAP_H=12;
const int BODY_TOP=HEAD_H;
const int TOK_ROW_H=20, TOK_MAX_ROWS=3;
const int QUOTA_TITLE_H=22, QUOTA_ROW_H=16;

// 按【本月】用量出行：这个月用过的 AI 都显示，哪怕今天没碰（否则今天没用的那家整月用量就看不见了）。
// 报不出 token 的 AI（本月也没数）不占行。
int tokRows(){ int n=0; for(int i=0;i<g_useCount && n<TOK_MAX_ROWS;i++) if(g_use[i].known && g_use[i].m>0) n++; return n; }
// 面板高度 = 分隔线 + 标题行 + 实际行数；一个都没有时只留标题（还没记到用量的头几天）
int tokH(){ return 24 + tokRows()*TOK_ROW_H + 6; }
int tokTop(){ return SCREEN_H - tokH(); }
int quotaRows(){ int n=0; for(int i=0;i<g_quotaCount;i++){ QuotaTool&q=g_quota[i]; if(quotaWindowVisible(q.wkUsed,q.wkReset))n++; if(quotaWindowVisible(q.sesUsed,q.sesReset))n++; if(q.blocked.length())n++; } return n; }
int quotaH(){
  int h=QUOTA_TITLE_H+quotaRows()*QUOTA_ROW_H, maxH=tokTop()-BODY_TOP;
  return h<maxH?h:maxH;  // 极端数据量下守住中/下区边界；正常 Claude+Codex 可完整显示
}
int quotaTop(){ return tokTop() - quotaH(); }
int bodyH(){ int h=quotaTop()-BODY_TOP; return h>0?h:0; }

int rowH(uint8_t kind){ return kind==K_GAP?GAP_H:LINE_H; }
int g_scroll=0; String lastSig="", lastScreen="";

// 最大滚动位置 = 从末尾往回塞、刚好还能装满一屏的那个起始项
int maxScroll(){ int H=bodyH(); int used=0,i=g_itemCount-1; for(; i>=0; i--){ int h=rowH(g_items[i].kind); if(used+h>H) break; used+=h; } int m=i+1; return m<0?0:m; }

// 状态点：实心 = 需要注意，空心环 = 安静
void marker(int cx,int cy,uint16_t col,uint8_t d){
  if(d==1) lcd.fillCircle(cx,cy,4,col);
  else if(d==2){ lcd.drawCircle(cx,cy,5,col); lcd.drawCircle(cx,cy,4,col); }
}
// 工具左侧的品牌色轨：贯穿该 AI 名下每一行，一眼看出这几行属于谁
void rail(int y,uint16_t acc){ if(acc) lcd.fillRect(3,y,3,LINE_H,acc); }

String clockNow(){ if(!clockReady())return ""; time_t n=time(nullptr); struct tm lt; localtime_r(&n,&lt); char b[8]; snprintf(b,sizeof(b),"%02d:%02d",lt.tm_hour,lt.tm_min); return String(b); }

void drawHeader(){
  lcd.fillRect(0,0,SCREEN_W,HEAD_H,C_BG);
  lcd.setTextColor(C_DIM2,C_BG); lcd.setCursor(8,9); lcd.print("AISTATUS+");
  String meta=String(g_nodeCount)+" 台"; if(g_collapsed) meta+=" · 折叠";
  String ck=clockNow(); if(ck.length()) meta+=" · "+ck;
  lcd.setCursor(SCREEN_W-8-textW(meta),9); lcd.print(meta);
  lcd.drawFastHLine(0,HEAD_H-1,SCREEN_W,C_HAIR);
}

void drawRow(const Item& it,int y){
  switch(it.kind){
    case K_GAP: break;   // 纯留白
    // 设备组头：淡底分组 + 设备名。在线不画点（没消息就是好消息），只在离线时说一声。
    case K_DEV:{ lcd.fillRect(0,y,SCREEN_W,LINE_H,C_DEVBG);
      lcd.setTextColor(C_FG,C_DEVBG); lcd.setCursor(10,y+3); lcd.print(clipW(it.a,SCREEN_W-70));
      if(!it.online){ lcd.setTextColor(C_DIM2,C_DEVBG); lcd.setCursor(SCREEN_W-8-textW("离线"),y+3); lcd.print("离线"); } break; }
    case K_NET:{ marker(30,y+11,it.color,it.dot); lcd.setTextColor(C_DIM,C_BG); lcd.setCursor(44,y+3); lcd.print(it.a); break; }
    case K_COMPACT:{ rail(y,it.accent); marker(22,y+11,it.color,it.dot); lcd.setTextColor(C_FG,C_BG); lcd.setCursor(34,y+3); lcd.print(clipW(it.a,190));
      lcd.setTextColor(C_DIM2,C_BG); lcd.setCursor(SCREEN_W-8-textW(it.b),y+3); lcd.print(it.b); break; }
    // 工具名：品牌色轨 + 主文字色标题（靠色轨与缩进分组，不用底色也不用下划线）
    case K_TOOL:{ rail(y,it.accent); lcd.setTextColor(C_FG,C_BG); lcd.setCursor(14,y+3); lcd.print(clipW(it.a,SCREEN_W-24)); break; }
    // 任务行：状态点 · workspace(暗) · 活动文本(亮) · 用时/tokens(暗，右对齐)
    case K_TASK:{ rail(y,it.accent); marker(34,y+11,it.color,it.dot);
      int x=46; String ws=clipW(it.a,88);
      if(ws.length()){ lcd.setTextColor(C_DIM2,C_BG); lcd.setCursor(x,y+3); lcd.print(ws); x+=textW(ws)+6; }
      int metaX=SCREEN_W; if(it.c.length()){ metaX=SCREEN_W-8-textW(it.c); lcd.setTextColor(C_DIM2,C_BG); lcd.setCursor(metaX,y+3); lcd.print(it.c); }
      lcd.setTextColor(C_DIM,C_BG); lcd.setCursor(x,y+3); lcd.print(clipW(it.b,metaX-6-x)); break; }
    case K_IDLE:{ rail(y,it.accent); marker(34,y+11,C_GREEN,2); lcd.setTextColor(C_DIM2,C_BG); lcd.setCursor(46,y+3); lcd.print(it.b); break; }
  }
}
void drawBody(){
  int top=quotaTop();
  lcd.fillRect(0,BODY_TOP,SCREEN_W,top-BODY_TOP,C_BG);
  if(g_itemCount==0){ lcd.setTextColor(C_DIM,C_BG); lcd.setCursor(20,BODY_TOP+60); lcd.print("还没有电脑上报"); return; }
  int y=BODY_TOP;
  for(int i=g_scroll;i<g_itemCount;i++){ int h=rowH(g_items[i].kind); if(y+h>top) break; drawRow(g_items[i],y); y+=h; }
}

void drawQuotaGauge(const QuotaTool& q,bool weekly,int y){
  double used=weekly?q.wkUsed:q.sesUsed; long reset=weekly?q.wkReset:q.sesReset;
  int remain=quotaRemaining(used); uint16_t col=quotaColor(remain);
  lcd.fillRect(3,y,3,QUOTA_ROW_H,q.accent);
  lcd.setTextColor(C_DIM,C_BG); lcd.setCursor(10,y+1); lcd.print(clipW(q.name,96));
  lcd.setTextColor(C_DIM2,C_BG); lcd.setCursor(112,y+1); lcd.print(weekly?"周":"5h");
  const int bx=152,bw=64,by=y+5;
  lcd.drawRect(bx,by,bw,6,C_HAIR);
  int w=(bw-2)*remain/100; if(remain>0&&w<1)w=1; if(w>bw-2)w=bw-2;
  if(w>0) lcd.fillRect(bx+1,by+1,w,4,col);
  String pct=String(remain)+"%"; int px=222;
  lcd.setTextColor(col,C_BG); lcd.setCursor(px,y+1); lcd.print(pct);
  String rs=fmtReset(reset,weekly); int pctEnd=px+textW(pct);
  if(rs.length()){ int rx=SCREEN_W-6-textW(rs); if(rx>pctEnd+3){ lcd.setTextColor(C_DIM2,C_BG); lcd.setCursor(rx,y+1); lcd.print(rs); } }
}

void drawQuotaBlocked(const QuotaTool& q,int y){
  const int msgLeft=116;
  uint16_t col; uint8_t dot; String msg=clipW(blockedQuotaText(q,col,dot),SCREEN_W-6-msgLeft);
  lcd.fillRect(3,y,3,QUOTA_ROW_H,q.accent); marker(14,y+8,col,dot);
  lcd.setTextColor(C_DIM,C_BG); lcd.setCursor(24,y+1); lcd.print(clipW(q.name,80));
  int msgX=SCREEN_W-6-textW(msg); if(msgX<msgLeft) msgX=msgLeft;
  lcd.setTextColor(col,C_BG); lcd.setCursor(msgX,y+1); lcd.print(msg);
}

void drawQuotaPanel(){
  int top=quotaTop(), bottom=tokTop();
  lcd.fillRect(0,top,SCREEN_W,bottom-top,C_BG); lcd.drawFastHLine(0,top,SCREEN_W,C_HAIR);
  lcd.setTextColor(C_DIM2,C_BG); lcd.setCursor(8,top+3); lcd.print(quotaRows()>0?"配额剩余":"配额剩余 -");
  int y=top+QUOTA_TITLE_H;
  for(int i=0;i<g_quotaCount;i++){
    QuotaTool& q=g_quota[i];
    if(quotaWindowVisible(q.sesUsed,q.sesReset) && y+QUOTA_ROW_H<=bottom){ drawQuotaGauge(q,false,y); y+=QUOTA_ROW_H; }
    if(quotaWindowVisible(q.wkUsed,q.wkReset) && y+QUOTA_ROW_H<=bottom){ drawQuotaGauge(q,true,y); y+=QUOTA_ROW_H; }
    if(q.blocked.length() && y+QUOTA_ROW_H<=bottom){ drawQuotaBlocked(q,y); y+=QUOTA_ROW_H; }
  }
}

// ===== 下半屏：token 用量 =====
// 最下面一条，不跟任务抢地方，高度按行数收缩。
// 标题行给今日/本月两个总数；每个 AI 一行：名字 + 占比条 + 本月用量。
// 按【本月】出行与排序：一个 AI 今天没碰，它整月的用量也不该消失（这正是之前只剩一行的原因）。
// 占比条用该 AI 的品牌色（和上面的色轨呼应），不用状态色 —— 用量不是状态。
void drawTokens(){
  int top=tokTop();
  lcd.fillRect(0,top,SCREEN_W,SCREEN_H-top,C_BG);
  lcd.drawFastHLine(0,top,SCREEN_W,C_HAIR);

  int y=top+5;
  lcd.setTextColor(C_DIM2,C_BG); lcd.setCursor(8,y); lcd.print("今日");
  // 用 ASCII 的 '-' 而不是长破折号 —— efontCN_16 未必有 U+2014，缺字形会显示成方块
  String today = g_dayTotal>0 ? fmtTokens(g_dayTotal) : String("-");
  lcd.setTextColor(C_FG,C_BG); lcd.setCursor(8+textW("今日")+6,y); lcd.print(today);
  String mon = "本月 " + (g_monTotal>0 ? fmtTokens(g_monTotal) : String("-"));
  lcd.setTextColor(C_DIM2,C_BG); lcd.setCursor(SCREEN_W-8-textW(mon),y); lcd.print(mon);

  const int BAR_X=136, BAR_W=92, BAR_H=5;
  int r=0;
  for(int i=0;i<g_useCount && r<TOK_MAX_ROWS;i++){
    UseTool& u=g_use[i];
    if(!u.known || u.m<=0) continue;    // 本月没用过 / 报不出数的，不占行
    int ry=top+24+r*TOK_ROW_H;
    uint16_t acc=accentFor(u.id);
    lcd.fillRect(3,ry+3,3,TOK_ROW_H-6,acc);                   // 品牌色小标
    lcd.setTextColor(C_DIM,C_BG); lcd.setCursor(12,ry+2); lcd.print(clipW(u.name,112));
    int by=ry+7;
    lcd.drawRect(BAR_X,by,BAR_W,BAR_H,C_HAIR);
    if(g_monTotal>0){
      int w=(int)((BAR_W-2)*(double)u.m/(double)g_monTotal);
      if(w<1)w=1;                       // 有用量就至少留一格，别让小户看着像 0
      lcd.fillRect(BAR_X+1,by+1,w,BAR_H-2,acc);
    }
    String n=fmtTokens(u.m);
    lcd.setTextColor(C_FG,C_BG); lcd.setCursor(SCREEN_W-8-textW(n),ry+2); lcd.print(n);
    r++;
  }
}
void drawAll(){ lcd.fillScreen(C_BG); drawHeader(); drawBody(); drawQuotaPanel(); drawTokens(); lastScreen="VIEW"; }
void drawMsg(const String& title,const String& msg,uint16_t col){ lcd.fillScreen(C_BG);
  lcd.setTextColor(C_DIM2,C_BG); lcd.setCursor(8,9); lcd.print("AISTATUS+"); lcd.drawFastHLine(0,HEAD_H-1,SCREEN_W,C_HAIR);
  lcd.setTextColor(C_FG,C_BG); lcd.setCursor(12,120); lcd.print(title); lcd.setTextColor(col,C_BG); lcd.setCursor(12,144); lcd.print(clipW(msg,SCREEN_W-24)); }

// ===== WiFi + 对时 =====
void connectWiFi(){
  drawMsg("WiFi","Connecting...",C_YELLOW); WiFi.mode(WIFI_STA); WiFi.begin(WIFI_SSID,WIFI_PASS);
  unsigned long s=millis(); while(WiFi.status()!=WL_CONNECTED && millis()-s<15000){ delay(400); Serial.print("."); } Serial.println();
  if(WiFi.status()==WL_CONNECTED){
    configTzTime(TZ_INFO,"pool.ntp.org","ntp.aliyun.com","time.cloudflare.com");  // 配额倒计时要靠它
    drawMsg("WiFi OK",WiFi.localIP().toString(),C_GREEN); delay(600);
  } else drawMsg("WiFi Fail","check SSID / password",C_RED);
}

// ===== 解析 /api/nodes/summary =====
bool parseNodes(const String& payload){
  JsonDocument doc; if(deserializeJson(doc,payload)) return false;
  if(!(doc["ok"]|false)) return false;
  g_nodeCount=0; g_useCount=0; g_dayTotal=0; g_monTotal=0; g_quotaCount=0; g_hasQuotaClock=false;
  for(JsonObject n : doc["nodes"].as<JsonArray>()){
    if(g_nodeCount>=MAX_NODES) break;
    Node& nd=g_nodes[g_nodeCount];
    nd.name=(const char*)(n["name"]|"?"); nd.online=n["online"]|false; nd.net=(const char*)(n["network"]|"ok"); nd.toolCount=0;
    JsonArray tasksArr=n["tasks"].as<JsonArray>();
    for(JsonObject t : n["tools"].as<JsonArray>()){
      if(nd.toolCount>=MAX_TOOLS) break;
      Tool& tl=nd.tools[nd.toolCount]; tl.id=(const char*)(t["tool_id"]|""); tl.name=(const char*)(t["tool_name"]|"tool"); tl.quota=(const char*)(t["quota"]|""); tl.taskCount=0;
      String tid=tl.id; tl.accent=accentFor(tid);
      // 额度水位（周 / 会话已用 %）：Codex 来自本地 rollout，Claude 来自油猴脚本推的 claude.ai usage
      tl.wkPct=-1; tl.sesPct=-1; tl.wkReset=0; tl.sesReset=0;
      JsonObject qu=t["quota_usage"];
      if(!qu.isNull()){
        if((double)(qu["week_used"]|(-1.0)) >= 0){ tl.wkPct=(double)(qu["week_used"]|0.0); tl.wkReset=qu["week_reset"]|0; }
        if((double)(qu["h5_used"]|(-1.0)) >= 0){ tl.sesPct=(double)(qu["h5_used"]|0.0); tl.sesReset=qu["h5_reset"]|0; }
        // 全 0 视作「没这个数」，别画一条空条
        if(tl.wkPct==0 && tl.wkReset==0) tl.wkPct=-1;
        if(tl.sesPct==0 && tl.sesReset==0) tl.sesPct=-1;
      }
      // 离线节点仍保留最近一次上报的额度；完全没有 quota/quota_usage 的工具不创建空额度行。
      if(tl.quota.length() || tl.wkPct>=0 || tl.sesPct>=0){
        if(tl.quota.length() || tl.wkReset>0 || tl.sesReset>0) g_hasQuotaClock=true;
        int qi=findQuota(tid); if(qi<0) qi=addQuota(tid,tl.name,tl.accent);
        if(qi>=0){
          QuotaTool& q=g_quota[qi]; q.name=tl.name;
          mergeQuotaUsage(tl.wkPct,tl.wkReset,q.wkUsed,q.wkReset);
          mergeQuotaUsage(tl.sesPct,tl.sesReset,q.sesUsed,q.sesReset);
          mergeBlockedQuota(q,tl.quota,tl.wkReset,tl.sesReset);
        }
      }
      // 先按 tool_id 占个位，好让下面的 usage 有个像样的显示名（报不出 token 的会停在 known=false）
      int ui=findUse(tid); if(ui<0) ui=addUse(tid);
      if(ui>=0) g_use[ui].name=tl.name;
      for(JsonObject tk : tasksArr){
        if(tl.taskCount>=MAX_TASKS) break;
        if(String((const char*)(tk["tool_id"]|""))!=tid) continue;
        Task& ts=tl.tasks[tl.taskCount]; ts.vs=(const char*)(tk["visible_status"]|""); ts.ws=(const char*)(tk["workspace"]|"");
        ts.txt=taskText(ts.vs,(const char*)(tk["summary"]|"")); ts.sec=tk["elapsed_seconds"]|0; ts.tok=tk["tokens"]|0LL;
        tl.taskCount++;
      }
      nd.toolCount++;
    }
    // 这台电脑的日/月用量，按 AI 累加到全局（同一个 AI 在多台电脑上的用量要合并）
    for(JsonObject ut : n["usage"]["tools"].as<JsonArray>()){
      String id=(const char*)(ut["id"]|""); if(!id.length()) continue;
      int ui=findUse(id); if(ui<0) ui=addUse(id); if(ui<0) continue;
      long long d=ut["d"]|0LL, m=ut["m"]|0LL;
      g_use[ui].d+=d; g_use[ui].m+=m; g_use[ui].known=true;
      g_dayTotal+=d; g_monTotal+=m;
    }
    g_nodeCount++;
  }
  // 按本月用量从大到小（报不出数的排最后）——最费的那个应该在第一行
  for(int i=1;i<g_useCount;i++){
    UseTool key=g_use[i]; int j=i-1;
    while(j>=0 && ((!g_use[j].known && key.known) || (g_use[j].known==key.known && g_use[j].m<key.m))){ g_use[j+1]=g_use[j]; j--; }
    g_use[j+1]=key;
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

String buildSig(){
  String s;
  for(int i=0;i<g_nodeCount;i++){ Node&nd=g_nodes[i]; s+=nd.name; s+=nd.online?"1":"0"; s+=nd.net; s+="|"; for(int t=0;t<nd.toolCount;t++){ Tool&tl=nd.tools[t]; s+=tl.name; s+=tl.quota; s+="w"; s+=String(tl.wkPct,2); s+="s"; s+=String(tl.sesPct,2); s+=":"; for(int k=0;k<tl.taskCount;k++){ s+=tl.tasks[k].vs; s+=tl.tasks[k].ws; s+=tl.tasks[k].txt; s+=";"; } s+="#"; } }
  // 用量变了也要重画下半屏。只比显示出来的精度（fmtTokens），不然每几个 token 就整屏重绘一次。
  s+="U"; s+=fmtTokens(g_dayTotal); s+="/"; s+=fmtTokens(g_monTotal);
  for(int i=0;i<g_useCount;i++){ s+=g_use[i].id; s+=fmtTokens(g_use[i].m); s+=","; }
  s+="Q"; for(int i=0;i<g_quotaCount;i++){ QuotaTool&q=g_quota[i]; s+=q.id; s+=q.blocked; s+="w"; s+=String(q.wkUsed,2); s+="@"; s+=q.wkReset; s+="s"; s+=String(q.sesUsed,2); s+="@"; s+=q.sesReset; s+=";"; }
  return s;
}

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
  String sig=buildSig();
  if(!force && sig==lastSig && lastScreen=="VIEW") return;
  lastSig=sig; refreshItems(); drawAll();
}

// ===== 滚动 + 按键 =====
// 按键留着（装不下时能翻），但屏幕不会自己动 —— 只有内容真的变了才重画。
void scrollTo(int s){ int m=maxScroll(); if(s<0)s=0; if(s>m)s=m; if(s!=g_scroll){ g_scroll=s; drawBody(); } }
void readButtons(){
  bool k1=digitalRead(KEY1),k2=digitalRead(KEY2),k3=digitalRead(KEY3),k4=digitalRead(KEY4); unsigned long now=millis();
  if(now-lastKey>=DEBOUNCE){
    if(k1L==HIGH&&k1==LOW){lastKey=now; scrollTo(g_scroll-1);}
    if(k2L==HIGH&&k2==LOW){lastKey=now; scrollTo(g_scroll+1);}
    if(k3L==HIGH&&k3==LOW){lastKey=now; scrollTo(0);}
    if(k4L==HIGH&&k4==LOW){lastKey=now; g_collapsed=!g_collapsed; g_scroll=0; refreshItems(); drawAll();}
  }
  k1L=k1;k2L=k2;k3L=k3;k4L=k4;
}

// ===== 初始化 / 主循环 =====
void setup(){
  Serial.begin(115200); delay(400);
  pinMode(KEY1,INPUT_PULLUP); pinMode(KEY2,INPUT_PULLUP); pinMode(KEY3,INPUT_PULLUP); pinMode(KEY4,INPUT_PULLUP);
  k1L=digitalRead(KEY1); k2L=digitalRead(KEY2); k3L=digitalRead(KEY3); k4L=digitalRead(KEY4);
  lcd.init(); lcd.setRotation(0);  // LCD_INVERT 已由 panel config 在初始化时应用，不再运行时覆盖
#if USE_CJK_FONT
  lcd.setFont(&fonts::efontCN_16);
#endif
  lcd.setTextSize(1);
  C_BG=lcd.color565(0,0,0); C_FG=lcd.color565(232,232,234); C_DIM=lcd.color565(162,165,172); C_DIM2=lcd.color565(120,124,132);
  C_HAIR=lcd.color565(48,50,56); C_DEVBG=lcd.color565(32,35,42);
  C_GREEN=lcd.color565(34,224,122); C_YELLOW=lcd.color565(255,192,46); C_RED=lcd.color565(255,77,77);
  // 各 AI 的品牌色（与桌面端 toolAccent 一致）
  C_ACC_CLA=lcd.color565(217,119,87); C_ACC_COD=lcd.color565(114,123,247); C_ACC_CUR=lcd.color565(155,158,166); C_ACC_DEF=lcd.color565(107,110,117);
  connectWiFi(); update(true);
}
void loop(){
  readButtons(); unsigned long now=millis();
  static unsigned long lastFetch=0; if(now-lastFetch>=3000){ lastFetch=now; update(false); }
  // 配额倒计时要自己走字（服务端载荷不变，签名不会变），到点自动转绿。
  // 30s 更新中区时同步重算上区边界；保持当前 K1/K2 滚动位置，不重画 token 区。
  static unsigned long lastCd=0;
  if(g_hasQuotaClock && now-lastCd>=30000){ lastCd=now; refreshItems(); drawBody(); drawQuotaPanel(); }
  // 不做自动轮滚：画面自己往下挪 = 乱跳。装不下时用 K1/K2 手动翻。
}

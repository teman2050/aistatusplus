// AIStatus+ 外接屏幕端固件（读中转聚合，节点→工具→任务）
// 数据源：RELAY_URL = 中转 /api/nodes/summary（HTTPS + X-Token 访问令牌）。读到所有电脑。
// 画面三段：上=设备与当前任务（可滚动），中=所有 AI 的统一配额剩余，下=token 用量。
//
// 配色只做一件事：让你一眼看出哪台需要你。
//   绿环 = 闲置，没事           （空心，最安静）
//   闪烁绿环 = 运行中           （与桌面端旋转圆环同语义）
//   红点 = 需要你：等待输入 / 出错 / 配额耗尽
//   灰环 = 失联
// 除状态点外不用彩色：设备名、工具名、活动文本一律灰阶。
//
// 配额：显示到恢复时刻的倒计时（如「剩 2h29m · 15:10」），倒计时归零即转绿显示「配额已恢复」，
//       并继续 3s 轮询等中转把 paused 放掉。倒计时靠 NTP 对时（TZ_INFO），未对上时只显示恢复时刻。
//
// K4 切换 Token 今日/本月明细；任务超过一页时每 3s 自动翻页。
// K1/K2 手动翻任务页、闲置 6s 恢复自动，K3 回顶。纯展示。
// 硬件：ESP32-S3 + ST7796 320x480（4.0 寸 SPI 模块 40002），rotation=0，efontCN_16 中文。
// 依赖：LovyanGFX、ArduinoJson(>=7)。首次复制 user_config.example.h -> user_config.h 填 WiFi/令牌。

#include <LovyanGFX.hpp>
#include <WiFi.h>
#include <WiFiClientSecure.h>
#include <HTTPClient.h>
#include <ArduinoJson.h>
#include <freertos/FreeRTOS.h>
#include <freertos/semphr.h>
#include <freertos/task.h>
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
#define LCD_INVERT true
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

// 状态 → 颜色 / 点形（1=实心点 需要注意，2=空心环 安静，3=闪烁空心环 正在运行）
uint16_t statusColor(const String& vs){
  if(vs=="error"||vs=="waiting"||vs=="paused")return C_RED;   // 需要你介入
  if(vs=="running")return C_GREEN;                             // 正在忙：与桌面端绿色旋转环一致
  if(vs=="stale")return C_DIM2;                                // 失联
  return C_GREEN;                                              // idle / done_event
}
uint8_t statusDot(const String& vs){
  if(vs=="running")return 3;
  if(vs=="error"||vs=="waiting"||vs=="paused")return 1;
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
// wkPct/sesPct/monPct：周 / 会话(5h) / 月额度已用百分比(0-100)；保留小数，<0 = 没这个数。*Reset = 重置 epoch 秒。
// *Tok：本配额窗口期内烧掉的 token（本机计的，跨机相加）；老节点没这字段，默认 0 → 显示 '-'。
struct Tool { String id, name, quota; uint16_t accent; double wkPct, sesPct, monPct; long wkReset, sesReset, monReset; long long sesTok, wkTok, monTok; Task tasks[MAX_TASKS]; int taskCount; };
struct Node { String name; bool online; String net; Tool tools[MAX_TOOLS]; int toolCount; };
Node g_nodes[MAX_NODES]; int g_nodeCount=0;

// ===== 全局 AI 配额（中区）=====
// 所有节点最近上报的数据按 tool_id 聚合：同一个 AI 只显示一份；used 保留小数，最终剩余量按 floor(100-used) 显示。
#define MAX_QTOOLS 6
struct QuotaTool {
  String id, name, blocked;
  uint16_t accent;
  double wkUsed, sesUsed, monUsed;
  long wkReset, sesReset, monReset, blockedReset;
  long long sesTok, wkTok, monTok;   // 各窗口本期已用 token（跨机相加）
  bool blockedWeekly;
};
QuotaTool g_quota[MAX_QTOOLS]; int g_quotaCount=0;

int findQuota(const String& id){ for(int i=0;i<g_quotaCount;i++) if(g_quota[i].id==id) return i; return -1; }
int addQuota(const String& id,const String& name,uint16_t accent){
  if(g_quotaCount>=MAX_QTOOLS) return -1;
  QuotaTool& q=g_quota[g_quotaCount]; q.id=id; q.name=name; q.blocked=""; q.accent=accent;
  q.wkUsed=-1; q.sesUsed=-1; q.monUsed=-1; q.wkReset=0; q.sesReset=0; q.monReset=0; q.blockedReset=0;
  q.sesTok=0; q.wkTok=0; q.monTok=0; q.blockedWeekly=false;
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

// 把一台机器对某窗口的读数并进当前最优（与桌面端 aggregate.ts mergeWindow 同一套规则）：
//   used/reset 成对替换；token 各机各计各的，同一窗口(相同 reset)【相加】，换了新窗口则整体取代。
//   - used<0：这机器没这个数，连 token 也不并（token 必与窗口相伴）。
//   - 己方无 reset、对方有：补上对方窗口，token 相加（同一账号两台机器的本期消耗）。
//   - 两个不同的有效 reset：更新的窗口整体胜出，旧窗口的 token 作废。
//   - 相同窗口 / 两边都无 reset：used 取高，token 相加。
void mergeQuotaUsage(double used,long reset,long long tok,double& best,long& bestReset,long long& bestTok){
  if(used<0) return;
  if(best<0){ best=used; bestReset=reset; bestTok=tok; return; }
  if(reset>0 && bestReset<=0){ best=used; bestReset=reset; bestTok+=tok; return; }
  if(reset>0 && bestReset>0 && reset!=bestReset){ if(reset>bestReset){ best=used; bestReset=reset; bestTok=tok; } return; }
  if(reset==bestReset || (reset<=0 && bestReset<=0)){ if(used>best) best=used; bestTok+=tok; }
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
String fmtMeta(const Task& tk){ String r=fmtElapsed(tk.sec); String tt=fmtTokens(tk.tok); if(tt.length())r+=" · "+tt; return r; }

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
// 配额行与桌面端同序：倒计时在左，准确重置时刻在右；如 1h32m · 20:45。
// NTP 尚未对上时无法算倒计时，但仍显示 epoch 自带的到期日期和时刻。
String fmtWindowCountdown(long reset){
  if(reset<=0) return "";
  long rem=epochRemainMin(reset);
  time_t target=(time_t)reset, current=time(nullptr); struct tm tt,tn;
  localtime_r(&target,&tt); localtime_r(&current,&tn);
  char moment[20];
  if(tt.tm_year==tn.tm_year && tt.tm_yday==tn.tm_yday) snprintf(moment,sizeof(moment),"%02d:%02d",tt.tm_hour,tt.tm_min);
  else snprintf(moment,sizeof(moment),"%d/%d %02d:%02d",tt.tm_mon+1,tt.tm_mday,tt.tm_hour,tt.tm_min);
  if(rem<0) return String(moment);
  if(rem==0) return "配额已恢复";
  char cd[16];
  if(rem>=1440) snprintf(cd,sizeof(cd),"%ldd%02ldh",rem/1440,(rem%1440)/60);
  else if(rem>=60) snprintf(cd,sizeof(cd),"%ldh%02ldm",rem/60,rem%60);
  else snprintf(cd,sizeof(cd),"%ldm",rem);
  return String(cd)+" · "+moment;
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
bool g_hasRunning=false, g_blinkOn=true, g_showMonthTokens=false;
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
  g_hasRunning=false;
  for(int i=0;i<g_itemCount;i++) if(g_items[i].dot==3){ g_hasRunning=true; break; }
}

// ===== 布局：上任务 / 中配额剩余 / 下 token 用量 =====
const int HEAD_H=34, LINE_H=22, GAP_H=12;
const int BODY_TOP=HEAD_H;
const int TOK_ROW_H=20, TOK_MAX_ROWS=3;
const int QUOTA_TITLE_H=22, QUOTA_ROW_H=18, QUOTA_GROUP_GAP=4;
const unsigned long AUTO_PAGE_MS=3000, MANUAL_HOLD_MS=6000;
const unsigned long RUN_BLINK_MS=1000, WIFI_RETRY_MS=5000;
const int FETCH_FAIL_GRACE=3;  // 约 9 秒：短暂网络抖动只保留旧画面，不误报整屏断线

// 按【本月】用量出行：这个月用过的 AI 都显示，哪怕今天没碰（否则今天没用的那家整月用量就看不见了）。
// 报不出 token 的 AI（本月也没数）不占行。
int tokRows(){ int n=0; for(int i=0;i<g_useCount && n<TOK_MAX_ROWS;i++) if(g_use[i].known && g_use[i].m>0) n++; return n; }
// 面板高度 = 分隔线 +「Token 用量」标题 + 今日/本月汇总 + 实际行数。
int tokH(){ return 44 + tokRows()*TOK_ROW_H + 6; }
int tokTop(){ return SCREEN_H - tokH(); }
bool quotaHasSes(const QuotaTool& q){ return q.id=="claude_code" || quotaWindowVisible(q.sesUsed,q.sesReset); }
bool quotaHasWeek(const QuotaTool& q){ return q.id=="claude_code" || q.id=="codex" || quotaWindowVisible(q.wkUsed,q.wkReset); }
bool quotaHasMonth(const QuotaTool& q){ return q.id=="cursor" || quotaWindowVisible(q.monUsed,q.monReset); }
int quotaMetricRows(const QuotaTool& q){
  bool hs=quotaHasSes(q), hw=quotaHasWeek(q), hm=quotaHasMonth(q);
  int n=(hs?1:0)+(hw?1:0)+(hm?1:0);
  if(q.blocked.length() && !(q.blockedWeekly?hw:hs))n++;
  return n;
}
int quotaRows(){
  int n=0;
  for(int i=0;i<g_quotaCount;i++){
    int metrics=quotaMetricRows(g_quota[i]);
    if(metrics>0)n+=1+metrics;  // 工具名独占一行，窗口指标从同一列开始
  }
  return n;
}
int quotaGroups(){
  int n=0; for(int i=0;i<g_quotaCount;i++) if(quotaMetricRows(g_quota[i])>0)n++;
  return n;
}
int quotaH(){
  int gaps=max(0,quotaGroups()-1)*QUOTA_GROUP_GAP;
  int h=QUOTA_TITLE_H+quotaRows()*QUOTA_ROW_H+gaps, maxH=tokTop()-BODY_TOP;
  return h<maxH?h:maxH;  // 极端数据量下守住中/下区边界；正常 Claude+Codex 可完整显示
}
int quotaTop(){ return tokTop() - quotaH(); }
int bodyH(){ int h=quotaTop()-BODY_TOP; return h>0?h:0; }

int rowH(uint8_t kind){ return kind==K_GAP?GAP_H:LINE_H; }
int g_scroll=0;
String lastBodySig="", lastQuotaSig="", lastTokenSig="", lastScreen="", g_syncState="";
int lastQuotaRows=-1, lastTokenRows=-1, lastNodeCount=-1, g_fetchFailures=0;
bool g_hasSnapshot=false;
unsigned long lastPageSwitch=0, lastManualPage=0, lastWifiRetry=0;
SemaphoreHandle_t g_fetchMutex=nullptr;
String g_pendingPayload="";
int g_pendingHttpCode=0;
bool g_pendingFetchOk=false, g_pendingFetchReady=false, g_fetchBusy=false;

// 最大滚动位置 = 从末尾往回塞、刚好还能装满一屏的那个起始项
int maxScroll(){ int H=bodyH(); int used=0,i=g_itemCount-1; for(; i>=0; i--){ int h=rowH(g_items[i].kind); if(used+h>H) break; used+=h; } int m=i+1; return m<0?0:m; }
int nextPageStart(int start){
  int H=bodyH(), used=0, i=start;
  for(;i<g_itemCount;i++){ int h=rowH(g_items[i].kind); if(used+h>H)break; used+=h; }
  if(i>=g_itemCount)return 0;
  return i==start ? min(start+1,g_itemCount-1) : i;
}

// 状态点：实心 = 需要注意，空心环 = 安静，闪烁空心环 = 正在运行
void marker(int cx,int cy,uint16_t col,uint8_t d){
  if(d==1) lcd.fillCircle(cx,cy,4,col);
  else if(d==2){ lcd.drawCircle(cx,cy,5,col); lcd.drawCircle(cx,cy,4,col); }
  else if(d==3 && g_blinkOn){ lcd.drawCircle(cx,cy,5,col); lcd.drawCircle(cx,cy,4,col); }
}
// 工具左侧的品牌色轨：贯穿该 AI 名下每一行，一眼看出这几行属于谁
void rail(int y,uint16_t acc){ if(acc) lcd.fillRect(3,y,3,LINE_H,acc); }

String clockNow(){ if(!clockReady())return ""; time_t n=time(nullptr); struct tm lt; localtime_r(&n,&lt); char b[8]; snprintf(b,sizeof(b),"%02d:%02d",lt.tm_hour,lt.tm_min); return String(b); }

void drawHeader(){
  lcd.fillRect(0,0,SCREEN_W,HEAD_H,C_BG);
  lcd.setTextColor(C_DIM2,C_BG); lcd.setCursor(8,9); lcd.print("AISTATUS+");
  String meta;
  if(g_syncState.length()) meta=g_syncState;
  else {
    meta=String(g_nodeCount)+" 台"; if(g_collapsed) meta+=" · 折叠";
    String ck=clockNow(); if(ck.length()) meta+=" · "+ck;
  }
  lcd.setTextColor(g_syncState=="令牌错误"?C_RED:(g_syncState.length()?C_YELLOW:C_DIM2),C_BG);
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

// 只重画当前页的运行圆环，不清整屏。亮 1 秒、暗 1 秒，严格使用相同的时间间隔。
void redrawRunningMarkers(){
  if(!g_hasRunning || lastScreen!="VIEW")return;
  int top=quotaTop(), y=BODY_TOP;
  for(int i=g_scroll;i<g_itemCount;i++){
    int h=rowH(g_items[i].kind); if(y+h>top)break;
    if(g_items[i].dot==3 && (g_items[i].kind==K_TASK || g_items[i].kind==K_COMPACT)){
      int cx=g_items[i].kind==K_TASK?34:22;
      lcd.fillRect(cx-6,y+5,13,13,C_BG);
      marker(cx,y+11,g_items[i].color,3);
    }
    y+=h;
  }
}

// 与桌面端完整视图一样：工具名独占一行，下面每个窗口统一为 标签 · 剩余量条 · 剩余% · 倒计时 · 本期 token。
// 最右的 token 是【本配额窗口期内】烧掉的量，与下半屏「本月」自然月台账口径不同。
void drawQuotaName(const QuotaTool& q,int y){
  lcd.fillRect(3,y,3,QUOTA_ROW_H,q.accent);
  lcd.setTextColor(C_DIM,C_BG); lcd.setCursor(10,y+1); lcd.print(clipW(q.name,SCREEN_W-20));
}

void drawQuotaGauge(const QuotaTool& q,const char* label,double used,long reset,long long tok,int y){
  int remain=quotaRemaining(used); uint16_t col=quotaColor(remain);
  lcd.fillRect(3,y,3,QUOTA_ROW_H,q.accent);
  lcd.setTextColor(C_DIM2,C_BG); lcd.setCursor(18,y+1); lcd.print(label);
  const int bx=42,bw=46,by=y+6;
  lcd.drawRect(bx,by,bw,6,C_HAIR);
  int w=(bw-2)*remain/100; if(remain>0&&w<1)w=1; if(w>bw-2)w=bw-2;
  if(w>0) lcd.fillRect(bx+1,by+1,w,4,col);
  String pct=String(remain)+"%"; const int px=94;
  lcd.setTextColor(col,C_BG); lcd.setCursor(px,y+1); lcd.print(pct);
  int pctEnd=px+textW(pct);
  // 右侧优先完整显示「倒计时 · 到期时刻」。窗口 token 只有空间足够时才跟在最右，不能挤掉时间。
  String tk = tok>0 ? fmtTokens(tok) : String("-");
  int tx=SCREEN_W-6-textW(tk);
  String cd=fmtWindowCountdown(reset);
  // 非当天的文本较长；必要时只收掉分隔点两侧空格，信息本身不截断。
  if(textW(cd)>SCREEN_W-10-(pctEnd+4)) cd.replace(" · ","·");
  int cx=cd.length()?tx-6-textW(cd):tx;
  bool both=!cd.length() || cx>pctEnd+4;
  if(both){ lcd.setTextColor(C_FG,C_BG); lcd.setCursor(tx,y+1); lcd.print(tk); }
  if(cd.length()){
    if(!both) cx=SCREEN_W-6-textW(cd);
    if(cx<pctEnd+4) cx=pctEnd+4;
    lcd.setTextColor(C_DIM2,C_BG); lcd.setCursor(cx,y+1); lcd.print(cd);
  }
}

void drawQuotaEmpty(const QuotaTool& q,const char* label,int y){
  lcd.fillRect(3,y,3,QUOTA_ROW_H,q.accent);
  lcd.setTextColor(C_DIM2,C_BG); lcd.setCursor(18,y+1); lcd.print(label);
  String msg="暂无数据"; lcd.setCursor(SCREEN_W-6-textW(msg),y+1); lcd.print(msg);
}

void drawQuotaBlocked(const QuotaTool& q,const char* label,int y){
  const int msgLeft=64;
  uint16_t col; uint8_t dot; String msg=clipW(blockedQuotaText(q,col,dot),SCREEN_W-6-msgLeft);
  lcd.fillRect(3,y,3,QUOTA_ROW_H,q.accent);
  lcd.setTextColor(C_DIM2,C_BG); lcd.setCursor(18,y+1); lcd.print(label);
  marker(52,y+9,col,dot);
  int msgX=SCREEN_W-6-textW(msg); if(msgX<msgLeft) msgX=msgLeft;
  lcd.setTextColor(col,C_BG); lcd.setCursor(msgX,y+1); lcd.print(msg);
}

void drawQuotaPanel(){
  int top=quotaTop(), bottom=tokTop();
  lcd.fillRect(0,top,SCREEN_W,bottom-top,C_BG); lcd.drawFastHLine(0,top,SCREEN_W,C_HAIR);
  lcd.setTextColor(C_DIM2,C_BG); lcd.setCursor(8,top+3); lcd.print(quotaRows()>0?"配额剩余":"配额剩余 -");
  int y=top+QUOTA_TITLE_H;
  bool firstGroup=true;
  for(int i=0;i<g_quotaCount;i++){
    QuotaTool& q=g_quota[i];
    if(quotaMetricRows(q)<=0)continue;
    if(!firstGroup){ if(y+QUOTA_GROUP_GAP>bottom)break; y+=QUOTA_GROUP_GAP; }
    if(y+QUOTA_ROW_H>bottom)break;
    drawQuotaName(q,y); y+=QUOTA_ROW_H; firstGroup=false;
    bool blockedPlaced=false;
    if(quotaHasSes(q) && y+QUOTA_ROW_H<=bottom){
      if(q.blocked.length()&&!q.blockedWeekly){ drawQuotaBlocked(q,"5h",y); blockedPlaced=true; }
      else if(quotaWindowVisible(q.sesUsed,q.sesReset)) drawQuotaGauge(q,"5h",q.sesUsed,q.sesReset,q.sesTok,y);
      else drawQuotaEmpty(q,"5h",y);
      y+=QUOTA_ROW_H;
    }
    if(quotaHasWeek(q) && y+QUOTA_ROW_H<=bottom){
      if(q.blocked.length()&&q.blockedWeekly){ drawQuotaBlocked(q,"周",y); blockedPlaced=true; }
      else if(quotaWindowVisible(q.wkUsed,q.wkReset)) drawQuotaGauge(q,"周",q.wkUsed,q.wkReset,q.wkTok,y);
      else drawQuotaEmpty(q,"周",y);
      y+=QUOTA_ROW_H;
    }
    if(quotaHasMonth(q) && y+QUOTA_ROW_H<=bottom){
      if(quotaWindowVisible(q.monUsed,q.monReset)) drawQuotaGauge(q,"月",q.monUsed,q.monReset,q.monTok,y);
      else drawQuotaEmpty(q,"月",y);
      y+=QUOTA_ROW_H;
    }
    if(q.blocked.length()&&!blockedPlaced && y+QUOTA_ROW_H<=bottom){ drawQuotaBlocked(q,q.blockedWeekly?"周":"5h",y); y+=QUOTA_ROW_H; }
  }
}

// ===== 下半屏：token 用量 =====
// 最下面一条，不跟任务抢地方，高度按行数收缩。
// 标题下方同时固定显示今日与本月总数；每个 AI 一行：名字 + 占比条 + 当前明细周期用量。
// 工具明细由 K4 手动切换今日/本月。行数按【本月】固定，切换时中区和上区不会上下跳动；
// 一个 AI 今天没碰，今日页显示 '-'，但仍保留它的整月工具行。
// 占比条用该 AI 的品牌色（和上面的色轨呼应），不用状态色 —— 用量不是状态。
void drawTokens(){
  int top=tokTop();
  lcd.fillRect(0,top,SCREEN_W,SCREEN_H-top,C_BG);
  lcd.drawFastHLine(0,top,SCREEN_W,C_HAIR);

  int y=top+3;
  lcd.setTextColor(C_DIM2,C_BG); lcd.setCursor(8,y); lcd.print("Token 用量");
  String detail = g_showMonthTokens ? String("本月明细") : String("今日明细");
  lcd.setCursor(SCREEN_W-8-textW(detail),y); lcd.print(detail);
  y=top+21;
  long long total = g_showMonthTokens ? g_monTotal : g_dayTotal;
  // 用 ASCII 的 '-' 而不是长破折号 —— efontCN_16 未必有 U+2014，缺字形会显示成方块
  String dayText = g_dayTotal>0 ? fmtTokens(g_dayTotal) : String("-");
  String monthText = g_monTotal>0 ? fmtTokens(g_monTotal) : String("-");
  int x=8;
  lcd.setTextColor(C_DIM2,C_BG); lcd.setCursor(x,y); lcd.print("今日"); x+=textW("今日")+4;
  lcd.setTextColor(C_FG,C_BG); lcd.setCursor(x,y); lcd.print(dayText); x+=textW(dayText)+8;
  lcd.setTextColor(C_DIM2,C_BG); lcd.setCursor(x,y); lcd.print("· 本月"); x+=textW("· 本月")+4;
  lcd.setTextColor(C_FG,C_BG); lcd.setCursor(x,y); lcd.print(monthText);

  const int BAR_X=136, BAR_W=92, BAR_H=5;
  int r=0;
  for(int i=0;i<g_useCount && r<TOK_MAX_ROWS;i++){
    UseTool& u=g_use[i];
    if(!u.known || u.m<=0) continue;    // 本月没用过 / 报不出数的，不占行
    long long value = g_showMonthTokens ? u.m : u.d;
    int ry=top+40+r*TOK_ROW_H;
    uint16_t acc=accentFor(u.id);
    lcd.fillRect(3,ry+3,3,TOK_ROW_H-6,acc);                   // 品牌色小标
    lcd.setTextColor(C_DIM,C_BG); lcd.setCursor(12,ry+2); lcd.print(clipW(u.name,112));
    int by=ry+7;
    lcd.drawRect(BAR_X,by,BAR_W,BAR_H,C_HAIR);
    if(total>0 && value>0){
      int w=(int)((BAR_W-2)*(double)value/(double)total);
      if(w<1)w=1;                       // 有用量就至少留一格，别让小户看着像 0
      lcd.fillRect(BAR_X+1,by+1,w,BAR_H-2,acc);
    }
    String n=value>0 ? fmtTokens(value) : String("-");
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
String knownToolName(const String& id){
  if(id=="claude_code")return "Claude Code";
  if(id=="codex")return "Codex";
  if(id=="cursor")return "Cursor";
  return id;
}

void mergeQuotaJson(QuotaTool& q,JsonObject qu){
  if(qu.isNull())return;
  double wk=(double)(qu["week_used"]|(-1.0)), ses=(double)(qu["h5_used"]|(-1.0)), mon=(double)(qu["month_used"]|(-1.0));
  long wr=qu["week_reset"]|0, sr=qu["h5_reset"]|0, mr=qu["month_reset"]|0;
  long long st=qu["h5_tokens"]|0LL, wt=qu["week_tokens"]|0LL, mt=qu["month_tokens"]|0LL;
  if(wk==0&&wr==0)wk=-1; if(ses==0&&sr==0)ses=-1; if(mon==0&&mr==0)mon=-1;
  mergeQuotaUsage(wk,wr,wt,q.wkUsed,q.wkReset,q.wkTok);
  mergeQuotaUsage(ses,sr,st,q.sesUsed,q.sesReset,q.sesTok);
  mergeQuotaUsage(mon,mr,mt,q.monUsed,q.monReset,q.monTok);
  if(wr>0||sr>0||mr>0)g_hasQuotaClock=true;
}

bool parseNodes(const String& payload){
  JsonDocument doc; if(deserializeJson(doc,payload)) return false;
  if(!(doc["ok"]|false)) return false;
  g_nodeCount=0; g_useCount=0; g_dayTotal=0; g_monTotal=0; g_quotaCount=0; g_hasQuotaClock=false;
  // 与桌面完整视图一致：三种常驻配额始终保留固定位置；缺数时诚实显示「暂无数据」。
  addQuota("claude_code","Claude Code",C_ACC_CLA);
  addQuota("codex","Codex",C_ACC_COD);
  addQuota("cursor","Cursor",C_ACC_CUR);
  for(JsonObject n : doc["nodes"].as<JsonArray>()){
    if(g_nodeCount>=MAX_NODES) break;
    Node& nd=g_nodes[g_nodeCount];
    nd.name=(const char*)(n["name"]|"?"); nd.online=n["online"]|false; nd.net=(const char*)(n["network"]|"ok"); nd.toolCount=0;
    JsonArray tasksArr=n["tasks"].as<JsonArray>();
    JsonObject residentQuota=n["quota_usage"].as<JsonObject>();
    for(JsonObject t : n["tools"].as<JsonArray>()){
      if(nd.toolCount>=MAX_TOOLS) break;
      Tool& tl=nd.tools[nd.toolCount]; tl.id=(const char*)(t["tool_id"]|""); tl.name=(const char*)(t["tool_name"]|"tool"); tl.quota=(const char*)(t["quota"]|""); tl.taskCount=0;
      String tid=tl.id; tl.accent=accentFor(tid);
      // 额度水位（会话/周/月已用 %）：Codex 来自本地 rollout，Claude 来自油猴脚本推的 claude.ai usage，
      // Cursor 是按月计费所以只有月窗口。*_tokens = 本窗口期内烧掉的 token（本机计的，老节点没有）。
      tl.wkPct=-1; tl.sesPct=-1; tl.monPct=-1; tl.wkReset=0; tl.sesReset=0; tl.monReset=0;
      tl.sesTok=0; tl.wkTok=0; tl.monTok=0;
      JsonObject qu=t["quota_usage"];
      if(!qu.isNull()){
        if((double)(qu["week_used"]|(-1.0)) >= 0){ tl.wkPct=(double)(qu["week_used"]|0.0); tl.wkReset=qu["week_reset"]|0; }
        if((double)(qu["h5_used"]|(-1.0)) >= 0){ tl.sesPct=(double)(qu["h5_used"]|0.0); tl.sesReset=qu["h5_reset"]|0; }
        if((double)(qu["month_used"]|(-1.0)) >= 0){ tl.monPct=(double)(qu["month_used"]|0.0); tl.monReset=qu["month_reset"]|0; }
        tl.sesTok=qu["h5_tokens"]|0LL; tl.wkTok=qu["week_tokens"]|0LL; tl.monTok=qu["month_tokens"]|0LL;
        // 全 0 视作「没这个窗口」，别画一条空条
        if(tl.wkPct==0 && tl.wkReset==0) tl.wkPct=-1;
        if(tl.sesPct==0 && tl.sesReset==0) tl.sesPct=-1;
        if(tl.monPct==0 && tl.monReset==0) tl.monPct=-1;
      }
      // 离线节点仍保留最近一次上报的额度；完全没有 quota/quota_usage 的工具不创建空额度行。
      bool hasResident=!residentQuota[tid.c_str()].isNull();
      if(tl.quota.length() || (!hasResident&&(tl.wkPct>=0 || tl.sesPct>=0 || tl.monPct>=0))){
        if(tl.quota.length() || tl.wkReset>0 || tl.sesReset>0 || tl.monReset>0) g_hasQuotaClock=true;
        int qi=findQuota(tid); if(qi<0) qi=addQuota(tid,tl.name,tl.accent);
        if(qi>=0){
          QuotaTool& q=g_quota[qi]; q.name=tl.name;
          if(!hasResident){
            mergeQuotaUsage(tl.wkPct,tl.wkReset,tl.wkTok,q.wkUsed,q.wkReset,q.wkTok);
            mergeQuotaUsage(tl.sesPct,tl.sesReset,tl.sesTok,q.sesUsed,q.sesReset,q.sesTok);
            mergeQuotaUsage(tl.monPct,tl.monReset,tl.monTok,q.monUsed,q.monReset,q.monTok);
          }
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
    // 新版桌面把配额作为常驻顶层映射上报；工具没在运行时也必须读到（特别是 Cursor 月配额）。
    // 老节点没有这个字段时，上面的 tools[].quota_usage 仍作为兼容回退，且不会重复累计 token。
    for(JsonPair kv : residentQuota){
      String id=kv.key().c_str(); if(!id.length())continue;
      String name=knownToolName(id); uint16_t acc=accentFor(id);
      for(int t=0;t<nd.toolCount;t++) if(nd.tools[t].id==id){ name=nd.tools[t].name; break; }
      int qi=findQuota(id); if(qi<0)qi=addQuota(id,name,acc); if(qi<0)continue;
      g_quota[qi].name=name; mergeQuotaJson(g_quota[qi],kv.value().as<JsonObject>());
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
// 网络阶段和 JSON/界面阶段分开：运行时 HTTPS 在后台任务等待，主循环才能稳定驱动 1 秒亮/暗动画。
bool fetchPayload(int& httpCode,String& payload){
  String url=RELAY_URL; if(url.length()==0){httpCode=0;return false;}
  bool https=url.startsWith("https");
  HTTPClient http; WiFiClient plain; WiFiClientSecure secure;
  if(https){ secure.setInsecure(); if(!http.begin(secure,url)){httpCode=-1;return false;} }
  else { if(!http.begin(plain,url)){httpCode=-1;return false;} }
  if(strlen(RELAY_TOKEN)>0) http.addHeader("X-Token",RELAY_TOKEN);
  http.setTimeout(4000);
  httpCode=http.GET();
  if(httpCode!=200){ http.end(); return false; }
  payload=http.getString(); http.end();
  return true;
}
bool fetchAndParse(int& httpCode){
  String payload;
  if(!fetchPayload(httpCode,payload))return false;
  return parseNodes(payload);
}

String buildBodySig(){
  String s;
  for(int i=0;i<g_nodeCount;i++){ Node&nd=g_nodes[i]; s+=nd.name; s+=nd.online?"1":"0"; s+=nd.net; s+="|"; for(int t=0;t<nd.toolCount;t++){ Tool&tl=nd.tools[t]; s+=tl.id; s+=tl.name; s+=tl.quota; s+=":"; for(int k=0;k<tl.taskCount;k++){ s+=tl.tasks[k].vs; s+=tl.tasks[k].ws; s+=tl.tasks[k].txt; s+=fmtTokens(tl.tasks[k].tok); s+=String(tl.tasks[k].sec/60); s+=";"; } s+="#"; } }
  return s;
}

String buildTokenSig(){
  String s=fmtTokens(g_dayTotal)+"/"+fmtTokens(g_monTotal)+"|";
  // 只比较屏幕实际显示的精度，避免每几个 token 就重画；今日和本月都要进签名。
  for(int i=0;i<g_useCount;i++){ UseTool&u=g_use[i]; s+=u.id; s+=u.known?"1":"0"; s+=fmtTokens(u.d); s+="/"; s+=fmtTokens(u.m); s+=","; }
  return s;
}

String buildQuotaSig(){
  String s;
  // 三个窗口的 used/reset + 本窗口 token；变化时只重画中间配额区。
  for(int i=0;i<g_quotaCount;i++){ QuotaTool&q=g_quota[i]; s+=q.id; s+=q.blocked; s+="s"; s+=String(q.sesUsed,2); s+="@"; s+=q.sesReset; s+="w"; s+=String(q.wkUsed,2); s+="@"; s+=q.wkReset; s+="m"; s+=String(q.monUsed,2); s+="@"; s+=q.monReset; s+="t"; s+=fmtTokens(q.sesTok); s+="/"; s+=fmtTokens(q.wkTok); s+="/"; s+=fmtTokens(q.monTok); s+=";"; }
  return s;
}

void refreshItems(){ buildItems(); if(g_scroll>=g_itemCount)g_scroll=0; if(g_scroll<0)g_scroll=0; }

void noteFetchFailure(int code){
  g_fetchFailures++;
  if(!g_hasSnapshot){
    // 首次启动没有旧画面可保留：401 立即说明；普通网络抖动给三次重试机会。
    if(code!=401 && g_fetchFailures<FETCH_FAIL_GRACE)return;
    String scr="ERR:"+String(code); if(lastScreen==scr)return; lastScreen=scr;
    if(code==401) drawMsg("令牌不对","检查 user_config.h 的 RELAY_TOKEN",C_RED);
    else drawMsg("连不上中转","正在自动重试 · code "+String(code),C_YELLOW);
    return;
  }
  // 已有有效数据时永远保留旧画面。短抖动完全静默，连续失败才在顶栏局部提示。
  String next=g_syncState;  // 失败状态一旦出现就保留到真正成功，不能被下一次不同错误清掉
  if(code==401) next="令牌错误";
  else if(g_fetchFailures>=FETCH_FAIL_GRACE && next!="令牌错误") next="重连中";
  if(next!=g_syncState){ g_syncState=next; if(lastScreen=="VIEW")drawHeader(); }
}

void applyParsedUpdate(bool force){
  String bodySig=buildBodySig(), quotaSig=buildQuotaSig(), tokenSig=buildTokenSig();
  int qRows=quotaRows(), tRows=tokRows();
  bool bodyChanged=bodySig!=lastBodySig, quotaChanged=quotaSig!=lastQuotaSig, tokenChanged=tokenSig!=lastTokenSig;
  bool nodeCountChanged=g_nodeCount!=lastNodeCount;
  bool layoutChanged=qRows!=lastQuotaRows || tRows!=lastTokenRows;
  bool hadSyncIssue=g_syncState.length()>0;
  g_fetchFailures=0; g_syncState=""; g_hasSnapshot=true;

  if(force || lastScreen!="VIEW" || layoutChanged){
    refreshItems(); drawAll();
  } else {
    // 三段各自清自己的矩形并重画；没有变化的区域完全不碰，避免全屏闪白/闪黑。
    if(bodyChanged){ refreshItems(); drawBody(); }
    if(quotaChanged) drawQuotaPanel();
    if(tokenChanged) drawTokens();
    if(nodeCountChanged || hadSyncIssue) drawHeader();
  }
  lastBodySig=bodySig; lastQuotaSig=quotaSig; lastTokenSig=tokenSig;
  lastQuotaRows=qRows; lastTokenRows=tRows; lastNodeCount=g_nodeCount;
}

void update(bool force){
  if(WiFi.status()!=WL_CONNECTED){
    unsigned long now=millis();
    if(now-lastWifiRetry>=WIFI_RETRY_MS){ lastWifiRetry=now; WiFi.reconnect(); }
    noteFetchFailure(-100); return;
  }
  int code=0; bool ok=fetchAndParse(code);
  if(!ok){ noteFetchFailure(code); return; }
  applyParsedUpdate(force);
}

void fetchWorker(void*){
  int code=0; String payload; bool ok=fetchPayload(code,payload);
  if(g_fetchMutex && xSemaphoreTake(g_fetchMutex,portMAX_DELAY)==pdTRUE){
    g_pendingPayload=payload; g_pendingHttpCode=code; g_pendingFetchOk=ok;
    g_pendingFetchReady=true; g_fetchBusy=false;
    xSemaphoreGive(g_fetchMutex);
  }
  vTaskDelete(nullptr);
}

void requestFetchAsync(){
  if(!g_fetchMutex){ noteFetchFailure(-101); return; }
  bool start=false;
  if(xSemaphoreTake(g_fetchMutex,portMAX_DELAY)==pdTRUE){
    if(!g_fetchBusy&&!g_pendingFetchReady){ g_fetchBusy=true; start=true; }
    xSemaphoreGive(g_fetchMutex);
  }
  if(!start)return;
  if(xTaskCreatePinnedToCore(fetchWorker,"aisp-fetch",12288,nullptr,1,nullptr,0)!=pdPASS){
    if(xSemaphoreTake(g_fetchMutex,portMAX_DELAY)==pdTRUE){ g_fetchBusy=false; xSemaphoreGive(g_fetchMutex); }
    noteFetchFailure(-102);
  }
}

bool fetchIsBusy(){
  if(!g_fetchMutex)return false;
  bool busy=false;
  if(xSemaphoreTake(g_fetchMutex,portMAX_DELAY)==pdTRUE){ busy=g_fetchBusy; xSemaphoreGive(g_fetchMutex); }
  return busy;
}

void consumeFetchResult(){
  if(!g_fetchMutex)return;
  bool ready=false,ok=false; int code=0; String payload;
  if(xSemaphoreTake(g_fetchMutex,portMAX_DELAY)==pdTRUE){
    if(g_pendingFetchReady){
      ready=true; ok=g_pendingFetchOk; code=g_pendingHttpCode; payload=g_pendingPayload;
      g_pendingPayload=""; g_pendingFetchReady=false;
    }
    xSemaphoreGive(g_fetchMutex);
  }
  if(!ready)return;
  if(!ok){ noteFetchFailure(code); return; }
  if(!parseNodes(payload)){ noteFetchFailure(-2); return; }
  applyParsedUpdate(false);
}

// ===== 自动分页 + 按键 =====
// 内容超过一页时每 3 秒翻到下一页；手动翻页后停 6 秒，再恢复自动。
void scrollTo(int s){ int m=maxScroll(); if(s<0)s=0; if(s>m)s=m; if(s!=g_scroll){ g_scroll=s; drawBody(); } }
void readButtons(){
  bool k1=digitalRead(KEY1),k2=digitalRead(KEY2),k3=digitalRead(KEY3),k4=digitalRead(KEY4); unsigned long now=millis();
  if(now-lastKey>=DEBOUNCE){
    if(k1L==HIGH&&k1==LOW){lastKey=now; lastManualPage=now; lastPageSwitch=now; scrollTo(g_scroll-1);}
    if(k2L==HIGH&&k2==LOW){lastKey=now; lastManualPage=now; lastPageSwitch=now; scrollTo(g_scroll+1);}
    if(k3L==HIGH&&k3==LOW){lastKey=now; lastManualPage=now; lastPageSwitch=now; scrollTo(0);}
    if(k4L==HIGH&&k4==LOW){lastKey=now; g_showMonthTokens=!g_showMonthTokens; if(lastScreen=="VIEW")drawTokens();}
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
  g_fetchMutex=xSemaphoreCreateMutex();
  connectWiFi(); update(true);
}
void loop(){
  readButtons(); unsigned long now=millis();
  // 运行环先于数据消费刷新：亮、暗各保持 1000ms；后台 HTTPS 不再阻塞这个节拍。
  static unsigned long lastBlink=0; static bool wasRunning=false;
  if(g_hasRunning){
    if(!wasRunning){ wasRunning=true; g_blinkOn=true; lastBlink=now; }
    else if(now-lastBlink>=RUN_BLINK_MS){
      // 不追赶错过的节拍：每次实际切换后重新计满 1 秒，避免出现补偿性的“一快一慢”。
      lastBlink=now; g_blinkOn=!g_blinkOn; redrawRunningMarkers();
    }
  } else { wasRunning=false; g_blinkOn=true; lastBlink=now; }
  if(now-lastManualPage>=MANUAL_HOLD_MS && now-lastPageSwitch>=AUTO_PAGE_MS){
    lastPageSwitch=now; int next=nextPageStart(g_scroll); if(next!=g_scroll){ g_scroll=next; drawBody(); }
  }
  // 顶栏时钟独立局部刷新；不再依赖数据变化触发整屏重画。
  static unsigned long lastClock=0;
  if(lastScreen=="VIEW" && !g_syncState.length() && now-lastClock>=60000){ lastClock=now; drawHeader(); }
  // 配额倒计时要自己走字（服务端载荷不变，签名不会变），到点自动转绿。
  // 30s 更新中区时同步重算上区边界；保持当前 K1/K2 滚动位置，不重画 token 区。
  static unsigned long lastCd=0;
  if(g_hasQuotaClock && now-lastCd>=30000){ lastCd=now; refreshItems(); drawBody(); drawQuotaPanel(); }
  // 网络请求放到低优先级后台任务；主循环只消费完成后的字符串并局部更新界面。
  consumeFetchResult();
  static unsigned long lastFetch=0;
  if(now-lastFetch>=3000){
    lastFetch=now;
    if(WiFi.status()!=WL_CONNECTED){
      // 正在结束的 HTTPS 任务会自行回报失败；避免同时 reconnect() 争用 Wi-Fi 客户端。
      if(!fetchIsBusy()){
        if(now-lastWifiRetry>=WIFI_RETRY_MS){ lastWifiRetry=now; WiFi.reconnect(); }
        noteFetchFailure(-100);
      }
    } else requestFetchAsync();
  }
}

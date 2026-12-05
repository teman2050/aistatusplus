// AIStatus+ 外接屏幕端固件（读中转聚合，节点→工具→任务）
// 数据源：RELAY_URL = 中转 /api/nodes/summary（HTTPS + X-Token 访问令牌）。读到所有电脑。
// 画面三页：常驻总览 + 配额 / 任务 / Token 详情。K1/K2 翻页，K3 执行当前页动作。
//
// 状态色只表达配额程度与任务状态；AI 标识色只用于 3px 色条、代号和 Token 柱图。
//   绿 = 充足 / 运行中，黄 = 配额偏低，红 = 告急 / 等待输入 / 出错，灰 = 失联或弱信息。
//
// 配额：显示到恢复时刻的倒计时（如「剩 2h29m · 15:10」），倒计时归零即转绿显示「配额已恢复」，
//       并继续 3s 轮询等中转把 paused 放掉。倒计时靠 NTP 对时（TZ_INFO），未对上时只显示恢复时刻。
//
// K1 上一页，K2 下一页，K3=刷新/任务翻页/Token 范围，K4 长按息屏。
// 硬件：ESP32-S3 + ST7796 320x480（4.0 寸 SPI 模块 40002），rotation=0，efontCN_16 中文。
// 依赖：LovyanGFX、ArduinoJson(>=7)。首次复制 user_config.example.h -> user_config.h 填 WiFi/令牌。

#include <LovyanGFX.hpp>
#include <WiFi.h>
#include <WiFiClientSecure.h>
#include <HTTPClient.h>
#include <ArduinoJson.h>
#include <Preferences.h>
#include <freertos/FreeRTOS.h>
#include <freertos/semphr.h>
#include <freertos/task.h>
#include <esp_system.h>
#include <esp_heap_caps.h>
#include <sys/time.h>
#include <time.h>
#include <utility>
#include "user_config.h"
#include "relay_root_ca.h"
#ifndef RELAY_ROOT_CA
#define RELAY_ROOT_CA AISTATUS_ISRG_ROOT_X1
#endif
#define AISTATUS_VERSION "1.1.41"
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
struct Task; struct Tool; struct Node; struct Item; struct QuotaTool; struct UseTool;
// 自定义返回值/参数类型必须在 Arduino 自动生成函数原型之前完整定义。
enum FailureKind : uint8_t { FAIL_NONE, FAIL_AUTH, FAIL_DATA, FAIL_HTTP, FAIL_TRANSPORT, FAIL_WIFI, FAIL_TLS, FAIL_INTERNAL };

// HTTPClient::getString() has no response-size ceiling. Stream into this sink instead so a bad
// or unexpectedly large aggregate cannot consume the entire ESP32 heap before validation runs.
class LimitedStringStream : public Stream {
  String& out;
  size_t maxBytes;
  bool overflow=false, allocFailed=false;
public:
  LimitedStringStream(String& target,size_t limit):out(target),maxBytes(limit){}
  int available() override { return 0; }
  int read() override { return -1; }
  int peek() override { return -1; }
  void flush() override {}
  size_t write(uint8_t value) override { return write(&value,1); }
  size_t write(const uint8_t* buffer,size_t size) override {
    size_t remaining=out.length()<maxBytes?maxBytes-out.length():0;
    size_t accepted=size<remaining?size:remaining;
    if(accepted && !out.concat((const char*)buffer,accepted)){
      allocFailed=true; setWriteError(); return 0;
    }
    if(accepted<size){ overflow=true; setWriteError(); }
    return accepted;
  }
  bool overflowed() const { return overflow; }
  bool allocationFailed() const { return allocFailed; }
};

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
struct ButtonState {
  uint8_t pin;
  bool rawState, stableState, armed;
  unsigned long rawChangedAt, lastPressAt;
};
ButtonState k1Button={KEY1,HIGH,HIGH,true,0,0}, k2Button={KEY2,HIGH,HIGH,true,0,0};
ButtonState k3Button={KEY3,HIGH,HIGH,true,0,0}, k4Button={KEY4,HIGH,HIGH,true,0,0};
const unsigned long BUTTON_DEBOUNCE_MS=45, BUTTON_RETRIGGER_GUARD_MS=350;

// ===== 颜色（对齐桌面端 styles.css：近黑底 + 灰阶文字层次）=====
uint16_t C_BG,C_PANEL,C_CARD,C_FG,C_DIM,C_DIM2,C_MUTED,C_HAIR,C_DEVBG,C_TRACK,C_GREEN,C_YELLOW,C_RED;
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
// wkPct/sesPct/monPct：周 / 会话(5h) / 月额度已用百分比(0-100)；Codex 兼容槽位分别表示 Spark / 正常额度。
// 保留小数，<0 = 没这个数。*Reset = 重置 epoch 秒。
// *Tok：本配额窗口期内烧掉的 token（本机计的，跨机相加）；老节点没这字段，默认 0 → 显示 '-'。
struct Tool { String id, name, quota; uint16_t accent; double wkPct, sesPct, monPct; long wkReset, sesReset, monReset; long long sesTok, wkTok, monTok; Task tasks[MAX_TASKS]; int taskCount; };
struct Node { String name; bool online; String net; Tool tools[MAX_TOOLS]; int toolCount; };
Node g_nodes[MAX_NODES]; int g_nodeCount=0;

// ===== 全局 AI 配额（总览 / 配额页）=====
// 所有节点最近上报的数据按 tool_id 聚合：同一个 AI 只显示一份；used 保留小数，最终剩余量按 floor(100-used) 显示。
#define MAX_QTOOLS 6
struct QuotaTool {
  String id, name, blocked;
  String promotionalCredit;
  uint16_t accent;
  double wkUsed, sesUsed, monUsed;
  long wkReset, sesReset, monReset, blockedReset, resetCreditsExpireAt, extrasUpdatedAt;
  long long sesTok, wkTok, monTok;   // 各窗口本期已用 token（跨机相加）
  int resetCredits;                  // <0 = 没有读数；0 = 真实的 0 张
  bool blockedWeekly;
};
QuotaTool g_quota[MAX_QTOOLS]; int g_quotaCount=0;
struct QuotaStable {
  bool valid;
  double used, candidateUsed;
  long reset, candidateReset;
  long long tok, candidateTok;
  uint8_t candidateCount, missingCount;
};
QuotaStable g_primaryStable[3]={};

int findQuota(const String& id){ for(int i=0;i<g_quotaCount;i++) if(g_quota[i].id==id) return i; return -1; }
int addQuota(const String& id,const String& name,uint16_t accent){
  if(g_quotaCount>=MAX_QTOOLS) return -1;
  QuotaTool& q=g_quota[g_quotaCount]; q.id=id; q.name=name; q.blocked=""; q.accent=accent;
  q.wkUsed=-1; q.sesUsed=-1; q.monUsed=-1; q.wkReset=0; q.sesReset=0; q.monReset=0; q.blockedReset=0;
  q.sesTok=0; q.wkTok=0; q.monTok=0; q.promotionalCredit=""; q.resetCredits=-1;
  q.resetCreditsExpireAt=0; q.extrasUpdatedAt=0; q.blockedWeekly=false;
  return g_quotaCount++;
}

// ===== token 用量（总览 / TOKEN 页）=====
// 桌面端按自然日/自然月累计后上报；这里把所有电脑的同一个 AI 加在一起 —— 要的是「我一共烧了多少」。
// known=false：这个 AI 报不出 token 数（Cursor 会话存在 SQLite 里，拿不到），显示 — 而不是编个 0。
#define MAX_UTOOLS 6
struct UseTool {
  String id, name;
  long long d, m;
  long long hourly[24], daily[31];
  uint8_t hourlyCount, dailyCount;
  bool known;
};
UseTool g_use[MAX_UTOOLS]; int g_useCount=0;
long long g_dayTotal=0, g_monTotal=0;

int findUse(const String& id){ for(int i=0;i<g_useCount;i++) if(g_use[i].id==id) return i; return -1; }
int addUse(const String& id){
  if(g_useCount>=MAX_UTOOLS) return -1;
  UseTool& u=g_use[g_useCount]; u.id=id; u.name=id=="codex"?"ChatGPT":id; u.d=0; u.m=0;
  u.hourlyCount=0; u.dailyCount=0; u.known=false;
  for(int i=0;i<24;i++)u.hourly[i]=0;
  for(int i=0;i<31;i++)u.daily[i]=0;
  return g_useCount++;
}

// ===== 文本宽度（efontCN_16：ASCII 8/CJK 16；efontCN_12：ASCII 6/CJK 12）=====
int textWWith(const String& s,int asciiW,int cjkW){ int w=0,i=0; while(i<(int)s.length()){ unsigned char c=s[i]; w+=(c<0x80)?asciiW:cjkW; i+=(c<0x80)?1:((c>>5)==0x6?2:((c>>4)==0xE?3:4)); } return w; }
String clipWWith(const String& s,int px,int asciiW,int cjkW){ if(px<=0)return ""; int w=0,i=0; while(i<(int)s.length()){ unsigned char c=s[i]; int cw=(c<0x80)?asciiW:cjkW; int step=(c<0x80)?1:((c>>5)==0x6?2:((c>>4)==0xE?3:4)); if(w+cw>px)break; w+=cw; i+=step; } return s.substring(0,i); }
int textW(const String& s){ return textWWith(s,8,16); }
String clipW(const String& s,int px){ return clipWWith(s,px,8,16); }
int textW12(const String& s){ return textWWith(s,6,12); }
String clipW12(const String& s,int px){ return clipWWith(s,px,6,12); }
String clipCurrentFont(const String& s,int px){
  if(px<=0)return "";
  int end=s.length();
  while(end>0 && lcd.textWidth(s.substring(0,end))>px){
    end--;
    while(end>0 && (((uint8_t)s[end]&0xC0)==0x80))end--;
  }
  return s.substring(0,end);
}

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

// TLS 证书校验需要一个大致可信的系统时间。很多代理/访客网络会拦截 UDP 123，
// 因此不能把首次 HTTPS 完全绑死在 NTP 上：先用编译时间或上次经过 HTTPS 验证的
// Date 响应头引导时钟，联网后仍由 SNTP 和 HTTPS Date 持续校准。
const time_t CLOCK_READY_EPOCH=1700000000;
const time_t CLOCK_PERSIST_INTERVAL=12*3600;
bool g_sntpStarted=false;
time_t g_persistedClock=0;

int clockMonth(const char* month){
  static const char* names="JanFebMarAprMayJunJulAugSepOctNovDec";
  const char* found=strstr(names,month);
  return found?(int)((found-names)/3)+1:0;
}

// Gregorian UTC date -> Unix epoch days. This avoids changing TZ_INFO while parsing HTTP GMT.
int64_t clockDaysFromCivil(int year,unsigned month,unsigned day){
  year-=month<=2;
  const int era=(year>=0?year:year-399)/400;
  const unsigned yoe=(unsigned)(year-era*400);
  const unsigned doy=(153*(month+(month>2?-3:9))+2)/5+day-1;
  const unsigned doe=yoe*365+yoe/4-yoe/100+doy;
  return (int64_t)era*146097+(int64_t)doe-719468;
}

bool makeUtcEpoch(int year,int month,int day,int hour,int minute,int second,time_t& epoch){
  if(year<2023 || month<1 || month>12 || day<1 || day>31 || hour<0 || hour>23 || minute<0 || minute>59 || second<0 || second>60)return false;
  epoch=(time_t)(clockDaysFromCivil(year,(unsigned)month,(unsigned)day)*86400LL+hour*3600LL+minute*60LL+second);
  return epoch>CLOCK_READY_EPOCH;
}

time_t firmwareBuildEpoch(){
  char monthName[4]={0}; int day=0,year=0,hour=0,minute=0,second=0;
  if(sscanf(__DATE__,"%3s %d %d",monthName,&day,&year)!=3 || sscanf(__TIME__,"%d:%d:%d",&hour,&minute,&second)!=3)return 0;
  time_t epoch=0;
  return makeUtcEpoch(year,clockMonth(monthName),day,hour,minute,second,epoch)?epoch:0;
}

bool parseHttpDate(const String& value,time_t& epoch){
  char weekday[4]={0},monthName[4]={0},zone[4]={0};
  int day=0,year=0,hour=0,minute=0,second=0;
  if(sscanf(value.c_str(),"%3[^,], %d %3s %d %d:%d:%d %3s",weekday,&day,monthName,&year,&hour,&minute,&second,zone)!=8)return false;
  if(strcmp(zone,"GMT")!=0)return false;
  return makeUtcEpoch(year,clockMonth(monthName),day,hour,minute,second,epoch);
}

void setTrustedClock(time_t epoch,const char* source){
  if(epoch<=CLOCK_READY_EPOCH)return;
  struct timeval tv={(long)epoch,0};
  settimeofday(&tv,nullptr);
  Serial.printf("[AISP][%lu][CLOCK] action=set source=%s epoch=%lld\n",millis(),source,(long long)epoch);
}

void loadClockSeed(){
  Preferences prefs;
  if(prefs.begin("aisp-clock",true)){
    g_persistedClock=(time_t)prefs.getULong64("verified",0);
    prefs.end();
  }
  time_t build=firmwareBuildEpoch();
  time_t seed=g_persistedClock>build?g_persistedClock:build;
  setTrustedClock(seed,g_persistedClock>=build&&g_persistedClock>CLOCK_READY_EPOCH?"persisted_https":"firmware_build");
}

void persistTrustedClock(time_t epoch){
  if(epoch<=CLOCK_READY_EPOCH || (g_persistedClock>0 && epoch-g_persistedClock<CLOCK_PERSIST_INTERVAL))return;
  Preferences prefs;
  if(!prefs.begin("aisp-clock",false))return;
  size_t written=prefs.putULong64("verified",(uint64_t)epoch);
  prefs.end();
  if(written){
    g_persistedClock=epoch;
    Serial.printf("[AISP][%lu][CLOCK] action=persist source=verified_https epoch=%lld\n",millis(),(long long)epoch);
  }
}

void applyVerifiedHttpDate(const String& value){
  time_t epoch=0;
  if(!parseHttpDate(value,epoch)){
    Serial.printf("[AISP][%lu][CLOCK] action=https_date_invalid value=%s\n",millis(),value.c_str());
    return;
  }
  time_t before=time(nullptr);
  if(before<=CLOCK_READY_EPOCH || llabs((long long)before-(long long)epoch)>2)setTrustedClock(epoch,"verified_https");
  persistTrustedClock(epoch);
}

void startSntp(const char* reason){
  if(g_sntpStarted || WiFi.status()!=WL_CONNECTED)return;
  // 优先使用在中国网络通常可直连的服务；一次配置三个服务器，让 lwIP 自己退避和切换。
  configTzTime(TZ_INFO,"ntp.aliyun.com","time.cloudflare.com","pool.ntp.org");
  g_sntpStarted=true;
  Serial.printf("[AISP][%lu][CLOCK] action=sntp_start reason=%s\n",millis(),reason);
}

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
uint16_t quotaColor(int remain){ if(remain<15)return C_RED; if(remain<40)return C_YELLOW; return C_GREEN; }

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

bool g_hasQuotaClock=false;
bool g_hasRunning=false, g_blinkOn=true, g_showMonthTokens=false;
enum ScreenPage : uint8_t { PAGE_QUOTA, PAGE_TASKS, PAGE_TOKEN, PAGE_COUNT };
ScreenPage g_page=PAGE_QUOTA;
bool g_screenSleeping=false;
unsigned long g_k4HeldAt=0;
bool g_k4LongHandled=false;

String shortToolName(const String& id){
  if(id=="claude_code")return "CC";
  if(id=="codex")return "GPT";
  if(id=="cursor")return "GRK";
  String s=id; s.toUpperCase(); return clipW(s,24);
}

int g_runningTasks=0, g_taskCount=0;
String g_idleDevices="";
void buildItems(){
  g_itemCount=0; g_runningTasks=0; g_taskCount=0; g_idleDevices="";
  for(int i=0;i<g_nodeCount;i++){
    Node& nd=g_nodes[i];
    int taskCount=0;
    for(int t=0;t<nd.toolCount;t++){
      Tool& tl=nd.tools[t];
      bool blocked=tl.quota.length()>0;
      for(int k=0;k<tl.taskCount;k++) if(!blocked || tl.tasks[k].vs!="paused")taskCount++;
    }
    if(taskCount==0 && nd.net=="ok" && nd.online){
      if(g_idleDevices.length())g_idleDevices+=" · ";
      g_idleDevices+=nd.name;
      continue;
    }
    addItem(K_DEV,nd.name,String(taskCount)+" 个",nd.online?"":"离线",nd.online?C_GREEN:C_DIM2,nd.online,1);
    if(nd.net=="down")addItem(K_NET,"网络","断网","",C_RED,true,1);
    else if(nd.net=="flaky")addItem(K_NET,"网络","网络抖动","",C_RED,true,1);
    for(int t=0;t<nd.toolCount;t++){
      Tool& tl=nd.tools[t];
      bool blocked=tl.quota.length()>0;
      for(int k=0;k<tl.taskCount;k++){
        Task& tk=tl.tasks[k]; if(blocked && tk.vs=="paused")continue;
        addItem(K_TASK,shortToolName(tl.id),tk.ws.length()?tk.ws:tl.name,fmtMeta(tk),statusColor(tk.vs),true,statusDot(tk.vs),tl.accent);
        g_taskCount++;
        if(tk.vs=="running")g_runningTasks++;
      }
    }
  }
  g_hasRunning=false;
  for(int i=0;i<g_itemCount;i++) if(g_items[i].dot==3){ g_hasRunning=true; break; }
}

// ===== 布局：常驻总览 + 三页详情 =====
const int HEAD_H=34; // 仅供启动/诊断页使用
const int SAFE=4, SUMMARY_TOP=4, SUMMARY_H=154;
const int DETAIL_TOP=162, DETAIL_BOTTOM=462;
const int FOOT_TOP=464, FOOT_H=16;
const int DETAIL_CONTENT_TOP=198, DETAIL_CONTENT_BOTTOM=458;
const int QUOTA_CARD_H=80, QUOTA_CARD_GAP=8;
const int TASK_ROW_H=26, TASK_ROWS_PER_PAGE=9, MAX_TASK_PAGES=20;
const int FONT_SMALL_H=12, FONT_CJK_H=16, FONT_NUMBER_H=16, TEXT_SAFE_GAP=3;
const int SUMMARY_SECTION_LABEL_Y=111, SUMMARY_VALUE_Y=132, SUMMARY_INLINE_LABEL_Y=136;
const int SUMMARY_DAY_LABEL_X=145, SUMMARY_DAY_VALUE_X=175;
const int SUMMARY_MONTH_LABEL_X=224, SUMMARY_MONTH_VALUE_X=254, SUMMARY_MAX_TOKEN_W=45;
const int QUOTA_TEXT_X=18, QUOTA_NAME_MAX_W=132, QUOTA_WINDOW_X=162;
static_assert(SUMMARY_TOP+SUMMARY_H<=DETAIL_TOP,"summary/detail overlap");
static_assert(DETAIL_CONTENT_TOP+3*QUOTA_CARD_H+2*QUOTA_CARD_GAP<=DETAIL_CONTENT_BOTTOM,"quota cards overflow");
static_assert(DETAIL_CONTENT_TOP+TASK_ROW_H*TASK_ROWS_PER_PAGE<=438,"task rows overflow");
static_assert(DETAIL_BOTTOM<FOOT_TOP,"detail/footer overlap");
static_assert(SUMMARY_SECTION_LABEL_Y+FONT_SMALL_H+TEXT_SAFE_GAP<=SUMMARY_VALUE_Y,"summary label/value overlap");
static_assert(SUMMARY_VALUE_Y+FONT_NUMBER_H<=SUMMARY_TOP+SUMMARY_H-6,"summary value overflow");
static_assert(SUMMARY_DAY_VALUE_X+SUMMARY_MAX_TOKEN_W+4<=SUMMARY_MONTH_LABEL_X,"summary token columns overlap");
static_assert(SUMMARY_MONTH_VALUE_X+SUMMARY_MAX_TOKEN_W<=304,"summary month token overflow");
static_assert(QUOTA_TEXT_X+QUOTA_NAME_MAX_W+12<=QUOTA_WINDOW_X,"quota name/window overlap");
static_assert(47+FONT_SMALL_H+4<=63,"quota metadata rows overlap");
int g_taskPage=0, g_taskPageCount=1, g_taskPageStart[MAX_TASK_PAGES]={0};
const unsigned long RUN_BLINK_MS=1000, WIFI_RETRY_MS=5000;
const unsigned long SCREEN_HOLD_MS=1200;
const int FETCH_FAIL_GRACE=3;  // 约 9 秒：短暂网络抖动只保留旧画面，不误报整屏断线
const int TRANSPORT_FAIL_RESET=4; // Wi-Fi 仍在线但 DNS/TLS/HTTP 传输连续失败时也要真正恢复网络栈
const unsigned long RADIO_RECOVERY_COOLDOWN_MS=30000, FETCH_HARD_TIMEOUT_MS=15000, MANUAL_RESTART_DELAY_MS=180;
const unsigned long FETCH_BODY_RETRY_DELAY_MS=150;
const unsigned long TLS_CLOCK_WAIT_MS=5000;
const size_t FETCH_MAX_PAYLOAD_BYTES=64*1024, ERROR_LOG_BODY_MAX_BYTES=2048;
// HTTPClient 自己使用 -1、-2… 作为传输错误。内部错误必须放到独立区间，尤其不能再把
// HTTPClient 的 -2（发送请求头失败）误判成“数据异常”。
const int FETCH_ERR_PARSE=-1001, FETCH_ERR_CONFIG=-1002, FETCH_ERR_WIFI=-1003;
const int FETCH_ERR_MUTEX=-1004, FETCH_ERR_TASK=-1005;
const int FETCH_ERR_EMPTY=-1006, FETCH_ERR_TRUNCATED=-1007, FETCH_ERR_NOT_JSON=-1008;
const int FETCH_ERR_TOO_LARGE=-1009, FETCH_ERR_MEMORY=-1010;
const int FETCH_ERR_TLS_CLOCK=-1011, FETCH_ERR_TLS_CA=-1012;

String lastBodySig="", lastQuotaSig="", lastTokenSig="", lastScreen="", g_syncState="";
int lastNodeCount=-1, g_fetchFailures=0;
unsigned long lastWifiRetry=0;
SemaphoreHandle_t g_fetchMutex=nullptr;
TaskHandle_t g_fetchWorkerTask=nullptr;
String g_pendingPayload="";
int g_pendingHttpCode=0;
bool g_pendingFetchOk=false, g_pendingFetchReady=false, g_fetchBusy=false;
bool g_transportRecoveryPending=false, g_manualRestartPending=false;
uint8_t g_wifiReconnectAttempts=0, g_transportFailures=0;
unsigned long g_fetchStartedAt=0, g_lastRadioRestart=0, g_manualRestartAt=0;
FailureKind g_lastFailureKind=FAIL_NONE;
uint8_t g_failureKindStreak=0;
uint32_t g_fetchSequence=0, g_lastFetchElapsedMs=0, g_lastPayloadBytes=0;
int g_lastHttpExpectedBytes=-1;
String g_lastParseError="", g_lastParseCode="";
String g_lastHttpContentType="", g_lastHttpContentEncoding="", g_lastHttpTransferEncoding="";

int primaryStableIndex(const String& id){
  if(id=="claude_code")return 0;
  if(id=="codex")return 1;
  if(id=="cursor")return 2;
  return -1;
}

void stabilizePrimaryQuota(QuotaTool& q){
  int idx=primaryStableIndex(q.id); if(idx<0)return;
  double* used=q.id=="claude_code"?&q.sesUsed:(q.id=="codex"?&q.wkUsed:&q.monUsed);
  long* reset=q.id=="claude_code"?&q.sesReset:(q.id=="codex"?&q.wkReset:&q.monReset);
  long long* tok=q.id=="claude_code"?&q.sesTok:(q.id=="codex"?&q.wkTok:&q.monTok);
  QuotaStable& s=g_primaryStable[idx];
  if(*used<0){
    if(!s.valid)return;
    if(s.missingCount<255)s.missingCount++;
    if(s.missingCount<=4){
      *used=s.used; *reset=s.reset; *tok=s.tok;
      if(*reset>0)g_hasQuotaClock=true;
      if(s.missingCount==1)Serial.printf("[AISP][%lu][QUOTA_FILTER] fetch=%u tool=%s action=keep_missing stable_remaining=%d grace=%u\n",
        millis(),g_fetchSequence,q.id.c_str(),quotaRemaining(s.used),s.missingCount);
    } else {
      Serial.printf("[AISP][%lu][QUOTA_FILTER] fetch=%u tool=%s action=expire_missing missing_count=%u\n",
        millis(),g_fetchSequence,q.id.c_str(),s.missingCount);
      s.valid=false; s.candidateCount=0;
    }
    return;
  }

  double rawUsed=*used; long rawReset=*reset; long long rawTok=*tok;
  s.missingCount=0;
  if(!s.valid){
    s.valid=true; s.used=rawUsed; s.reset=rawReset; s.tok=rawTok; s.candidateCount=0;
    Serial.printf("[AISP][%lu][QUOTA_FILTER] fetch=%u tool=%s action=init remaining=%d reset=%ld\n",
      millis(),g_fetchSequence,q.id.c_str(),quotaRemaining(rawUsed),rawReset);
    return;
  }

  bool sameWindow=rawReset==s.reset;
  bool smallMove=sameWindow && fabs(rawUsed-s.used)<=3.0;
  if(smallMove){
    s.used=rawUsed; s.reset=rawReset; s.tok=rawTok; s.candidateCount=0;
    return;
  }

  bool sameCandidate=s.candidateCount>0 && rawReset==s.candidateReset && fabs(rawUsed-s.candidateUsed)<=1.0;
  if(sameCandidate){
    if(s.candidateCount<255)s.candidateCount++;
  } else {
    s.candidateUsed=rawUsed; s.candidateReset=rawReset; s.candidateTok=rawTok; s.candidateCount=1;
  }
  if(s.candidateCount>=2){
    Serial.printf("[AISP][%lu][QUOTA_FILTER] fetch=%u tool=%s action=accept_confirmed old_remaining=%d new_remaining=%d reset=%ld\n",
      millis(),g_fetchSequence,q.id.c_str(),quotaRemaining(s.used),quotaRemaining(rawUsed),rawReset);
    s.used=rawUsed; s.reset=rawReset; s.tok=rawTok; s.candidateCount=0;
  } else {
    Serial.printf("[AISP][%lu][QUOTA_FILTER] fetch=%u tool=%s action=hold_candidate stable_remaining=%d raw_remaining=%d reset=%ld\n",
      millis(),g_fetchSequence,q.id.c_str(),quotaRemaining(s.used),quotaRemaining(rawUsed),rawReset);
  }
  *used=s.used; *reset=s.reset; *tok=s.tok;
  if(*reset>0)g_hasQuotaClock=true;
}

FailureKind classifyFailure(int code){
  if(code==401)return FAIL_AUTH;
  if(code==FETCH_ERR_PARSE || code==FETCH_ERR_EMPTY || code==FETCH_ERR_TRUNCATED || code==FETCH_ERR_NOT_JSON || code==FETCH_ERR_TOO_LARGE)return FAIL_DATA;
  if(code==FETCH_ERR_WIFI)return FAIL_WIFI;
  if(code==FETCH_ERR_TLS_CLOCK || code==FETCH_ERR_TLS_CA)return FAIL_TLS;
  if(code>0)return FAIL_HTTP;
  if(code<0 && code>-1000)return FAIL_TRANSPORT; // HTTPClient 的原生负错误码
  return FAIL_INTERNAL;
}
const char* failureKindName(FailureKind kind){
  switch(kind){
    case FAIL_AUTH:return "auth"; case FAIL_DATA:return "data"; case FAIL_HTTP:return "http";
    case FAIL_TRANSPORT:return "transport"; case FAIL_WIFI:return "wifi";
    case FAIL_TLS:return "tls";
    case FAIL_INTERNAL:return "internal"; default:return "none";
  }
}

uint32_t payloadHash(const String& payload){
  uint32_t hash=2166136261UL;
  for(size_t i=0;i<payload.length();i++){ hash^=(uint8_t)payload[i]; hash*=16777619UL; }
  return hash;
}
void logErrorPayload(const char* stage,const String& detail,int httpCode,const String& payload){
  uint32_t actualBytes=payload.length(), largestBlock=heap_caps_get_largest_free_block(MALLOC_CAP_8BIT);
  uint32_t loggedBytes=min((size_t)actualBytes,ERROR_LOG_BODY_MAX_BYTES);
  bool lengthKnown=g_lastHttpExpectedBytes>=0;
  bool lengthMatch=!lengthKnown || (uint32_t)g_lastHttpExpectedBytes==actualBytes;
  Serial.printf("[AISP][%lu][ERROR_BEGIN] fetch=%u stage=%s http=%d detail=%s elapsed_ms=%u expected_bytes=%d actual_bytes=%u logged_bytes=%u body_truncated=%d length_match=%d fnv1a=%08lx content_type=%s content_encoding=%s transfer_encoding=%s wifi=%d rssi=%d heap=%u min_heap=%u largest_block=%u\n",
    millis(),g_fetchSequence,stage,httpCode,detail.c_str(),g_lastFetchElapsedMs,g_lastHttpExpectedBytes,actualBytes,
    loggedBytes,loggedBytes<actualBytes?1:0,lengthMatch?1:0,
    (unsigned long)payloadHash(payload),g_lastHttpContentType.c_str(),g_lastHttpContentEncoding.c_str(),g_lastHttpTransferEncoding.c_str(),
    (int)WiFi.status(),WiFi.status()==WL_CONNECTED?WiFi.RSSI():0,ESP.getFreeHeap(),ESP.getMinFreeHeap(),largestBlock);
  Serial.printf("[AISP][%lu][ERROR_BODY_BEGIN] fetch=%u bytes=%u total_bytes=%u\n",millis(),g_fetchSequence,loggedBytes,actualBytes);
  if(loggedBytes)Serial.write((const uint8_t*)payload.c_str(),loggedBytes);
  if(!loggedBytes || payload[loggedBytes-1]!='\n')Serial.println();
  Serial.printf("[AISP][%lu][ERROR_BODY_END] fetch=%u bytes=%u total_bytes=%u\n",millis(),g_fetchSequence,loggedBytes,actualBytes);
  Serial.printf("[AISP][%lu][ERROR_END] fetch=%u stage=%s\n",millis(),g_fetchSequence,stage);
}
bool failParse(const char* code,const String& detail,const String& payload){
  g_lastParseCode=code;
  g_lastParseError=String(code)+":"+detail;
  Serial.printf("[AISP][%lu][PARSE] fetch=%u code=%s detail=%s payload_bytes=%u heap=%u min_heap=%u largest_block=%u\n",
    millis(),g_fetchSequence,code,detail.c_str(),payload.length(),ESP.getFreeHeap(),ESP.getMinFreeHeap(),
    heap_caps_get_largest_free_block(MALLOC_CAP_8BIT));
  logErrorPayload("parse",g_lastParseError,200,payload);
  return false;
}

int parseFailureFetchCode(){
  if(g_lastParseCode=="B01")return FETCH_ERR_EMPTY;
  if(g_lastParseCode=="B02")return FETCH_ERR_TRUNCATED;
  if(g_lastParseCode=="B03")return FETCH_ERR_NOT_JSON;
  return FETCH_ERR_PARSE;
}

bool isJsonWhitespace(char c){ return c==' ' || c=='\t' || c=='\r' || c=='\n'; }

bool failResponseBody(int& resultCode,int errorCode,const char* parseCode,const String& detail,int httpStatus,const String& payload){
  g_lastParseCode=parseCode;
  g_lastParseError=String(parseCode)+":"+detail;
  Serial.printf("[AISP][%lu][BODY] fetch=%u code=%s detail=%s http=%d payload_bytes=%u heap=%u min_heap=%u largest_block=%u\n",
    millis(),g_fetchSequence,parseCode,detail.c_str(),httpStatus,payload.length(),ESP.getFreeHeap(),ESP.getMinFreeHeap(),
    heap_caps_get_largest_free_block(MALLOC_CAP_8BIT));
  logErrorPayload("body",g_lastParseError,httpStatus,payload);
  resultCode=errorCode;
  return false;
}

bool validateResponseBody(int& resultCode,int httpStatus,const String& payload){
  int first=0, last=(int)payload.length()-1;
  while(first<(int)payload.length() && isJsonWhitespace(payload[first]))first++;
  while(last>=first && isJsonWhitespace(payload[last]))last--;
  if(first>(int)payload.length()-1)
    return failResponseBody(resultCode,FETCH_ERR_EMPTY,"B01","empty_body",httpStatus,payload);
  if(g_lastHttpExpectedBytes>=0 && (uint32_t)g_lastHttpExpectedBytes!=payload.length()){
    String detail=String("length_mismatch expected=")+g_lastHttpExpectedBytes+" actual="+payload.length();
    return failResponseBody(resultCode,FETCH_ERR_TRUNCATED,"B02",detail,httpStatus,payload);
  }
  if(payload[first]!='{' && payload[first]!='['){
    String detail=String("non_json_prefix byte=")+(int)(uint8_t)payload[first];
    return failResponseBody(resultCode,FETCH_ERR_NOT_JSON,"B03",detail,httpStatus,payload);
  }
  // /api/nodes/summary is always an object. A missing closing brace is an inexpensive truncation
  // check that runs before ArduinoJson and lets the worker retry the HTTP request once.
  if(payload[first]=='{' && payload[last]!='}'){
    String detail=String("incomplete_json_suffix byte=")+(int)(uint8_t)payload[last];
    return failResponseBody(resultCode,FETCH_ERR_TRUNCATED,"B02",detail,httpStatus,payload);
  }
  return true;
}

bool retryableResponseBodyError(int code){
  return code==FETCH_ERR_EMPTY || code==FETCH_ERR_TRUNCATED || code==FETCH_ERR_NOT_JSON;
}

void useCjkFont(){
#if USE_CJK_FONT
  lcd.setFont(&fonts::efontCN_16);
#else
  lcd.setFont(&fonts::Font0);
#endif
  lcd.setTextSize(1);
}
void useSmallCjkFont(){
#if USE_CJK_FONT
  lcd.setFont(&fonts::efontCN_12);
#else
  lcd.setFont(&fonts::Font0);
#endif
  lcd.setTextSize(1);
}
void useTinyFont(){ lcd.setFont(&fonts::Font0); lcd.setTextSize(1); }
void useNumberFont(){ lcd.setFont(&fonts::Font2); lcd.setTextSize(1); }

// 状态点：实心 = 需要注意，空心环 = 安静，闪烁空心环 = 正在运行。
void markerOn(int cx,int cy,uint16_t col,uint8_t d,uint16_t bg){
  lcd.fillRect(cx-6,cy-6,13,13,bg);
  if(d==1)lcd.fillCircle(cx,cy,4,col);
  else if(d==2){ lcd.drawCircle(cx,cy,5,col); lcd.drawCircle(cx,cy,4,col); }
  else if(d==3 && g_blinkOn){ lcd.drawCircle(cx,cy,5,col); lcd.drawCircle(cx,cy,4,col); }
}

bool primaryQuota(const QuotaTool& q,double& used,long& reset,long long& tok,String& window){
  if(q.id=="claude_code"){ used=q.sesUsed; reset=q.sesReset; tok=q.sesTok; window="5h"; }
  else if(q.id=="codex"){ used=q.sesUsed; reset=q.sesReset; tok=q.sesTok; window="正常"; }
  else if(q.id=="cursor"){
    if(quotaWindowVisible(q.wkUsed,q.wkReset)){ used=q.wkUsed; reset=q.wkReset; tok=q.wkTok; window="周"; }
    else { used=q.monUsed; reset=q.monReset; tok=q.monTok; window="月"; }
  }
  else if(q.sesUsed>=0){ used=q.sesUsed; reset=q.sesReset; tok=q.sesTok; window="5h"; }
  else if(q.wkUsed>=0){ used=q.wkUsed; reset=q.wkReset; tok=q.wkTok; window="周"; }
  else { used=q.monUsed; reset=q.monReset; tok=q.monTok; window="月"; }
  return q.id=="cursor"?quotaWindowVisible(used,reset):used>=0;
}

void drawArcStroke(int cx,int cy,int radius,float startDeg,float endDeg,uint16_t color){
  const float k=0.01745329252f;
  for(int rr=radius-2;rr<=radius+2;rr++){
    int px=cx+(int)roundf(cosf(startDeg*k)*rr), py=cy+(int)roundf(sinf(startDeg*k)*rr);
    for(float a=startDeg+3;a<=endDeg+0.1f;a+=3){
      int x=cx+(int)roundf(cosf(a*k)*rr), y=cy+(int)roundf(sinf(a*k)*rr);
      lcd.drawLine(px,py,x,y,color); px=x; py=y;
    }
  }
}

void drawSummaryGauge(int cx,const QuotaTool& q,double used,const String& window){
  bool known=used>=0;
  int remain=known?quotaRemaining(used):-1;
  uint16_t col=known?quotaColor(remain):C_MUTED;
  const float start=205.0f, span=130.0f, k=0.01745329252f;
  for(int i=0;i<=13;i++){
    float a=(start+i*10.0f)*k;
    lcd.fillCircle(cx+(int)roundf(cosf(a)*27),59+(int)roundf(sinf(a)*27),1,C_HAIR);
  }
  drawArcStroke(cx,59,22,start,start+span,C_TRACK);
  if(known && remain>0){
    float end=start+span*remain/100.0f;
    drawArcStroke(cx,59,22,start,end,col);
    float a=end*k;
    lcd.fillCircle(cx+(int)roundf(cosf(a)*22),59+(int)roundf(sinf(a)*22),2,col);
  }
  String pct=known?String(remain):String("--");
  useNumberFont(); lcd.setTextColor(col,C_PANEL);
  int tw=lcd.textWidth(pct); lcd.setCursor(cx-tw/2,48); lcd.print(pct);
  if(known){ useSmallCjkFont(); lcd.setTextColor(col,C_PANEL); lcd.setCursor(cx+tw/2+1,55); lcd.print("%"); }
  useSmallCjkFont();
  String tag=shortToolName(q.id)+" "+window;
  lcd.setTextColor(q.accent,C_PANEL); lcd.setCursor(cx-lcd.textWidth(tag)/2,89); lcd.print(tag);
}

void drawSummaryStatus(){
  lcd.fillRect(184,8,120,18,C_PANEL);
  if(g_syncState.length()){
    useSmallCjkFont();
    String sync=clipCurrentFont(g_syncState,112);
    lcd.setTextColor(g_syncState=="令牌错误"?C_RED:C_YELLOW,C_PANEL);
    lcd.setCursor(304-lcd.textWidth(sync),10); lcd.print(sync);
  }
}

void drawSummaryQuota(){
  lcd.fillRect(12,28,296,77,C_PANEL);
  int claude=findQuota("claude_code"), codex=findQuota("codex"), cursor=findQuota("cursor");
  if(claude>=0)drawSummaryGauge(49,g_quota[claude],g_quota[claude].sesUsed,"5h");
  if(codex>=0){
    drawSummaryGauge(123,g_quota[codex],g_quota[codex].sesUsed,"正常");
    drawSummaryGauge(197,g_quota[codex],g_quota[codex].wkUsed,"Spark");
  }
  if(cursor>=0){
    const QuotaTool& q=g_quota[cursor];
    const bool weekly=quotaWindowVisible(q.wkUsed,q.wkReset);
    const double used=weekly?q.wkUsed:quotaWindowVisible(q.monUsed,q.monReset)?q.monUsed:-1;
    drawSummaryGauge(271,q,used,weekly?"周":"月");
  }
}

void drawSummaryTasks(){
  lcd.fillRect(16,108,116,46,C_PANEL);
  useSmallCjkFont(); lcd.setTextColor(C_DIM2,C_PANEL); lcd.setCursor(20,SUMMARY_SECTION_LABEL_Y); lcd.print("任务");
  markerOn(31,140,C_GREEN,2,C_PANEL);
  useNumberFont(); String tasks=String(g_runningTasks); lcd.setTextColor(C_FG,C_PANEL); lcd.setCursor(48,SUMMARY_VALUE_Y); lcd.print(tasks);
  int tasksW=lcd.textWidth(tasks);
  useSmallCjkFont(); String devices=String(g_nodeCount)+" 台";
  lcd.setTextColor(C_DIM2,C_PANEL); lcd.setCursor(48+tasksW+7,SUMMARY_INLINE_LABEL_Y); lcd.print(devices);
}

void drawSummaryTokens(){
  lcd.fillRect(138,108,166,46,C_PANEL);
  useSmallCjkFont(); lcd.setTextColor(C_DIM2,C_PANEL); lcd.setCursor(145,SUMMARY_SECTION_LABEL_Y); lcd.print("TOKEN");
  String day=g_dayTotal>0?fmtTokens(g_dayTotal):String("-");
  String mon=g_monTotal>0?fmtTokens(g_monTotal):String("-");
  useSmallCjkFont(); lcd.setTextColor(C_DIM2,C_PANEL); lcd.setCursor(SUMMARY_DAY_LABEL_X,SUMMARY_INLINE_LABEL_Y); lcd.print("今日");
  lcd.setCursor(SUMMARY_MONTH_LABEL_X,SUMMARY_INLINE_LABEL_Y); lcd.print("本月");
  useNumberFont(); lcd.setTextColor(C_FG,C_PANEL); lcd.setCursor(SUMMARY_DAY_VALUE_X,SUMMARY_VALUE_Y); lcd.print(day);
  lcd.setCursor(SUMMARY_MONTH_VALUE_X,SUMMARY_VALUE_Y); lcd.print(mon);
}

void drawSummary(){
  lcd.fillRoundRect(SAFE,SUMMARY_TOP,SCREEN_W-SAFE*2,SUMMARY_H,5,C_PANEL);
  useSmallCjkFont(); lcd.setTextColor(C_DIM2,C_PANEL); lcd.setCursor(20,10); lcd.print("配额");
  drawSummaryStatus();
  drawSummaryQuota();
  lcd.drawFastHLine(16,105,288,C_HAIR);
  drawSummaryTasks();
  drawSummaryTokens();
  useCjkFont();
}

void drawDetailBase(const String& title){
  lcd.fillRoundRect(SAFE,DETAIL_TOP,SCREEN_W-SAFE*2,DETAIL_BOTTOM-DETAIL_TOP,5,C_PANEL);
  useSmallCjkFont(); lcd.setTextColor(C_DIM,C_PANEL); lcd.setCursor(14,171); lcd.print(title);
  for(int i=0;i<3;i++)lcd.fillCircle(285+i*10,178,3,i==(int)g_page?C_DIM:C_HAIR);
  lcd.drawFastHLine(12,190,296,C_HAIR);
}

String fmtResetMoment(long reset){
  if(reset<=0 || !clockReady())return "-";
  time_t tt=(time_t)reset, now=time(nullptr); struct tm a,b; localtime_r(&tt,&a); localtime_r(&now,&b);
  char out[16];
  if(a.tm_year==b.tm_year && a.tm_yday==b.tm_yday)snprintf(out,sizeof(out),"%02d:%02d",a.tm_hour,a.tm_min);
  else snprintf(out,sizeof(out),"%d/%d %02d:%02d",a.tm_mon+1,a.tm_mday,a.tm_hour,a.tm_min);
  return String(out);
}

String fmtRemainOnly(long reset){
  long rem=epochRemainMin(reset); if(rem<0)return "-"; if(rem==0)return "已恢复";
  char out[16];
  if(rem>=1440)snprintf(out,sizeof(out),"%ldd%02ldh",rem/1440,(rem%1440)/60);
  else if(rem>=60)snprintf(out,sizeof(out),"%ldh%02ldm",rem/60,rem%60);
  else snprintf(out,sizeof(out),"%ldm",rem);
  return String(out);
}

String fmtQuotaRate(long long tok,long reset,const String& window){
  if(tok<=0 || reset<=0 || !clockReady())return "-";
  long duration=window=="5h"?5*3600L:(window=="周"?7*86400L:31*86400L);
  long remain=max(0L,reset-(long)time(nullptr)), elapsed=duration-remain;
  if(elapsed<=0)return "-";
  double rate;
  String suffix;
  if(window=="5h"){ rate=tok/(elapsed/3600.0); suffix="/h"; }
  else { rate=tok/(elapsed/86400.0); suffix="/日"; }
  return fmtTokens((long long)rate)+suffix;
}

void drawChatGPTQuotaMetric(const QuotaTool& q,int x,int y,const String& label,double used,long reset,bool weekly){
  const int labelW=42,barW=78,pctW=35;
  bool blocked=q.blocked.length() && q.blockedWeekly==weekly;
  bool known=used>=0 || blocked;
  int remain=blocked?0:(known?quotaRemaining(used):-1);
  uint16_t col=known?quotaColor(remain):C_MUTED;
  long shownReset=blocked && q.blockedReset>0?q.blockedReset:reset;
  useSmallCjkFont(); lcd.setTextColor(q.accent,C_CARD); lcd.setCursor(x,y); lcd.print(label);
  int barX=x+labelW;
  lcd.fillRoundRect(barX,y+3,barW,6,3,C_TRACK);
  if(known && remain>0){ int fill=max(2,(barW*remain)/100); lcd.fillRoundRect(barX,y+3,fill,6,3,col); }
  String pct=known?String(remain)+"%":String("--");
  lcd.setTextColor(col,C_CARD); lcd.setCursor(barX+barW+pctW-lcd.textWidth(pct),y); lcd.print(pct);
  String timing=known?fmtResetMoment(shownReset)+" "+fmtRemainOnly(shownReset):String("暂无数据");
  int timingX=barX+barW+pctW+7, timingW=x+260-timingX;
  lcd.setTextColor(blocked?C_RED:C_DIM2,C_CARD); lcd.setCursor(timingX,y); lcd.print(clipCurrentFont(timing,timingW));
}

void drawQuotaCard(const QuotaTool& q,int y){
  const int x=12,w=296,h=QUOTA_CARD_H;
  lcd.fillRoundRect(x,y,w,h,4,C_CARD); lcd.drawRoundRect(x,y,w,h,4,C_HAIR);
  lcd.fillRoundRect(x+8,y+14,3,30,2,q.accent);
  if(q.id=="codex"){
    useCjkFont(); lcd.setTextColor(C_FG,C_CARD); lcd.setCursor(x+QUOTA_TEXT_X,y+5); lcd.print("ChatGPT");
    useSmallCjkFont(); lcd.setTextColor(C_DIM2,C_CARD);
    // ChatGPT has two fixed quota rows, so account balance belongs in the title strip rather
    // than a third metric row. Keep the provider string intact and clip only to this strip.
    String header=q.promotionalCredit.length()?String("余额 ")+q.promotionalCredit:String("双配额");
    if(q.resetCredits>=0)header+=" · 卡 "+String(q.resetCredits);
    const int headerX=x+116,headerW=x+w-10-headerX;
    lcd.setCursor(headerX,y+8); lcd.print(clipCurrentFont(header,headerW));
    drawChatGPTQuotaMetric(q,x+18,y+29,"正常",q.sesUsed,q.sesReset,false);
    drawChatGPTQuotaMetric(q,x+18,y+54,"Spark",q.wkUsed,q.wkReset,true);
    useCjkFont();
    return;
  }
  double used=-1; long reset=0; long long tok=0; String window;
  bool known=primaryQuota(q,used,reset,tok,window);
  int remain=known?quotaRemaining(used):-1; uint16_t col=known?quotaColor(remain):C_MUTED;
  useCjkFont(); String shownName=clipCurrentFont(q.name,QUOTA_NAME_MAX_W);
  lcd.setTextColor(C_FG,C_CARD); lcd.setCursor(x+QUOTA_TEXT_X,y+7); lcd.print(shownName);
  useSmallCjkFont(); lcd.setTextColor(C_DIM2,C_CARD); lcd.setCursor(x+QUOTA_WINDOW_X,y+10); lcd.print(window);
  String pct=known?String(remain)+"%":String("--");
  useNumberFont(); lcd.setTextColor(col,C_CARD); lcd.setCursor(x+w-10-lcd.textWidth(pct),y+7); lcd.print(pct);
  const int bx=x+18,by=y+35,bw=w-36;
  lcd.fillRoundRect(bx,by,bw,6,3,C_TRACK);
  if(known && remain>0){ int fill=max(2,(bw*remain)/100); lcd.fillRoundRect(bx,by,fill,6,3,col); }
  useSmallCjkFont();
  String resetLine=known?String("重置 ")+fmtResetMoment(reset)+" · "+fmtRemainOnly(reset):String("暂无配额数据");
  lcd.setTextColor(C_DIM2,C_CARD); lcd.setCursor(bx,y+47); lcd.print(clipCurrentFont(resetLine,bw));
  String usage=known?String("已用 ")+(tok>0?fmtTokens(tok):String("-"))+" · "+fmtQuotaRate(tok,reset,window):String("");
  String extra;
  uint16_t extraColor=C_DIM2;
  bool blockedForWindow=q.blocked.length() && ((window=="周" && q.blockedWeekly) || (window=="5h" && !q.blockedWeekly));
  if(blockedForWindow){
    uint16_t blockedColor; uint8_t blockedDot;
    extra="限额 · "+blockedQuotaText(q,blockedColor,blockedDot);
    extraColor=blockedColor;
  } else {
    if(q.promotionalCredit.length())extra="余额 "+q.promotionalCredit;
    if(q.resetCredits>=0){ if(extra.length())extra+=" · "; extra+="重置卡 "+String(q.resetCredits); }
  }
  String bottom=usage;
  if(extra.length()){ if(bottom.length())bottom+=" · "; bottom+=extra; }
  if(bottom.length()){
    lcd.setTextColor(extra.length()?extraColor:C_DIM2,C_CARD);
    lcd.setCursor(bx,y+63); lcd.print(clipCurrentFont(bottom,bw));
  }
  useCjkFont();
}

void drawQuotaContent(){
  for(int i=0;i<3 && i<g_quotaCount;i++)drawQuotaCard(g_quota[i],DETAIL_CONTENT_TOP+i*(QUOTA_CARD_H+QUOTA_CARD_GAP));
}

void drawQuotaPage(){
  drawDetailBase("配额剩余 · 全部窗口");
  drawQuotaContent();
}

void rebuildTaskPages(){
  g_taskPageCount=1; g_taskPageStart[0]=0;
  int start=0;
  while(start<g_itemCount && g_taskPageCount<MAX_TASK_PAGES){
    int capacity=TASK_ROWS_PER_PAGE;
    if(start>0 && g_items[start].kind!=K_DEV)capacity--;
    int next=min(g_itemCount,start+capacity);
    if(next>=g_itemCount)break;
    start=next; g_taskPageStart[g_taskPageCount++]=start;
  }
  if(g_taskPage>=g_taskPageCount)g_taskPage=0;
}

int taskOwnerIndex(int itemIndex){
  for(int i=itemIndex;i>=0;i--)if(g_items[i].kind==K_DEV)return i;
  return -1;
}

void drawTaskDevice(const Item& it,int y,bool continued){
  markerOn(20,y+13,it.color,it.dot,C_PANEL);
  useCjkFont(); String name=clipCurrentFont(it.a,178); int nameW=lcd.textWidth(name);
  lcd.setTextColor(C_FG,C_PANEL); lcd.setCursor(32,y+5); lcd.print(name);
  if(continued){ useSmallCjkFont(); lcd.setTextColor(C_DIM2,C_PANEL); lcd.setCursor(32+nameW+6,y+7); lcd.print("续"); }
  useSmallCjkFont(); lcd.setTextColor(C_DIM2,C_PANEL); lcd.setCursor(304-lcd.textWidth(it.b),y+7); lcd.print(it.b);
}

void drawTaskItem(const Item& it,int y){
  if(it.kind==K_DEV){ drawTaskDevice(it,y,false); return; }
  if(it.kind==K_NET){
    markerOn(48,y+13,it.color,it.dot,C_PANEL);
    useSmallCjkFont(); lcd.setTextColor(C_RED,C_PANEL); lcd.setCursor(62,y+7); lcd.print(it.b); return;
  }
  lcd.fillRoundRect(24,y+5,3,16,2,it.accent);
  markerOn(36,y+13,it.color,it.dot,C_PANEL);
  useSmallCjkFont(); lcd.setTextColor(it.accent,C_PANEL); lcd.setCursor(47,y+7); lcd.print(it.a);
  String meta=it.c; int metaX=304-lcd.textWidth(meta);
  lcd.setTextColor(C_DIM2,C_PANEL); lcd.setCursor(metaX,y+7); lcd.print(meta);
  lcd.setTextColor(C_DIM,C_PANEL); lcd.setCursor(82,y+7); lcd.print(clipCurrentFont(it.b,metaX-88));
}

void clearDetailContent(){
  lcd.fillRect(8,DETAIL_CONTENT_TOP-4,304,DETAIL_CONTENT_BOTTOM-(DETAIL_CONTENT_TOP-4),C_PANEL);
}

void drawTaskContent(){
  clearDetailContent();
  if(g_itemCount==0){
    useCjkFont(); lcd.setTextColor(C_DIM2,C_PANEL); lcd.setCursor(92,298); lcd.print("当前没有运行任务");
  } else {
    int start=g_taskPageStart[g_taskPage], y=DETAIL_CONTENT_TOP, rows=0, i=start;
    if(start>0 && g_items[start].kind!=K_DEV){
      int owner=taskOwnerIndex(start); if(owner>=0){ drawTaskDevice(g_items[owner],y,true); y+=TASK_ROW_H; rows++; }
    }
    while(i<g_itemCount && rows<TASK_ROWS_PER_PAGE){ drawTaskItem(g_items[i],y); y+=TASK_ROW_H; rows++; i++; }
  }
  lcd.drawFastHLine(12,438,296,C_HAIR);
  useSmallCjkFont(); String idle=g_idleDevices.length()?String("空闲 · ")+g_idleDevices:String("空闲 · -");
  lcd.setTextColor(C_MUTED,C_PANEL); lcd.setCursor(12,443); lcd.print(clipCurrentFont(idle,178));
  String page=String(g_taskPage+1)+" / "+String(g_taskPageCount);
  if(g_taskPageCount>1)page+=" · K3 翻页";
  lcd.setTextColor(C_DIM2,C_PANEL); lcd.setCursor(308-lcd.textWidth(page),443); lcd.print(page);
}

void drawTaskPage(){
  drawDetailBase("任务 · "+String(g_nodeCount)+" 台 · "+String(g_taskCount)+" 个");
  drawTaskContent();
}

void drawTokenBars(const UseTool& u,int y){
  const long long* values=g_showMonthTokens?u.daily:u.hourly;
  int count=g_showMonthTokens?u.dailyCount:u.hourlyCount;
  const int x=18,w=284,h=30,base=y+h;
  lcd.drawFastHLine(x,base,w,C_TRACK);
  if(count<=0){
    for(int px=x;px<x+w;px+=8)lcd.drawFastHLine(px,base,4,C_HAIR);
    useSmallCjkFont(); String none="无时序"; lcd.setTextColor(C_MUTED,C_PANEL); lcd.setCursor(x+(w-lcd.textWidth(none))/2,y+9); lcd.print(none);
    useCjkFont(); return;
  }
  long long peak=1; for(int i=0;i<count;i++)if(values[i]>peak)peak=values[i];
  int gap=1,barW=max(2,(w-(count-1)*gap)/count);
  int usedW=count*barW+(count-1)*gap, sx=x+(w-usedW)/2;
  uint16_t acc=accentFor(u.id);
  for(int i=0;i<count;i++){
    int bh=values[i]>0?max(1,(int)(h*(double)values[i]/(double)peak)):1;
    uint16_t c=i==count-1?acc:C_MUTED;
    lcd.fillRect(sx+i*(barW+gap),base-bh,barW,bh,c);
  }
}

void drawTokenContent(){
  clearDetailContent();
  String day=g_dayTotal>0?fmtTokens(g_dayTotal):String("-");
  String mon=g_monTotal>0?fmtTokens(g_monTotal):String("-");
  useCjkFont(); lcd.setTextColor(g_showMonthTokens?C_MUTED:C_DIM,C_PANEL); lcd.setCursor(14,199); lcd.print("今日 "+day);
  lcd.setTextColor(g_showMonthTokens?C_FG:C_MUTED,C_PANEL); lcd.setCursor(174,199); lcd.print("本月 "+mon);
  int row=0;
  for(int i=0;i<g_useCount && row<3;i++){
    UseTool& u=g_use[i]; if(!u.known && u.m<=0)continue;
    int y=228+row*70; uint16_t acc=accentFor(u.id);
    lcd.fillRoundRect(12,y+2,3,20,2,acc);
    useCjkFont(); lcd.setTextColor(C_DIM,C_PANEL); lcd.setCursor(20,y+2); lcd.print(clipCurrentFont(u.name,104));
    String dv=u.d>0?fmtTokens(u.d):String("-");
    String mv=u.m>0?fmtTokens(u.m):String("-");
    lcd.setTextColor(g_showMonthTokens?C_MUTED:C_FG,C_PANEL); lcd.setCursor(214-lcd.textWidth(dv),y+2); lcd.print(dv);
    lcd.setTextColor(g_showMonthTokens?C_FG:C_MUTED,C_PANEL); lcd.setCursor(304-lcd.textWidth(mv),y+2); lcd.print(mv);
    drawTokenBars(u,y+28);
    row++;
  }
  if(row==0){ useCjkFont(); lcd.setTextColor(C_DIM2,C_PANEL); lcd.setCursor(100,310); lcd.print("暂无 Token 数据"); }
}

void drawTokenPage(){
  drawDetailBase(String("TOKEN · ")+(g_showMonthTokens?"本月":"今日")+" · 按 AI");
  drawTokenContent();
}

void drawDetail(){
  if(g_page==PAGE_QUOTA)drawQuotaPage();
  else if(g_page==PAGE_TASKS)drawTaskPage();
  else drawTokenPage();
}

void redrawRunningMarkers(){
  if(!g_hasRunning || lastScreen!="VIEW" || g_page!=PAGE_TASKS || g_screenSleeping)return;
  int start=g_taskPageStart[g_taskPage], y=DETAIL_CONTENT_TOP, rows=0, i=start;
  if(start>0 && g_items[start].kind!=K_DEV){ y+=TASK_ROW_H; rows++; }
  while(i<g_itemCount && rows<TASK_ROWS_PER_PAGE){
    if(g_items[i].kind==K_TASK && g_items[i].dot==3)markerOn(36,y+13,g_items[i].color,3,C_PANEL);
    y+=TASK_ROW_H; rows++; i++;
  }
}

void drawFooter(){
  lcd.fillRect(0,FOOT_TOP,SCREEN_W,FOOT_H,C_BG); lcd.drawFastHLine(0,FOOT_TOP,SCREEN_W,C_HAIR);
  String help;
  if(lastScreen.startsWith("ERR:"))help="K3 RETRY  K4 HOLD";
  else {
    const char* action=g_page==PAGE_QUOTA?"REF":(g_page==PAGE_TASKS?"PAGE":"RANGE");
    help=String("K1 <  K2 >  K3 ")+action+"  K4 HOLD";
  }
  useTinyFont(); lcd.setTextColor(C_DIM2,C_BG); lcd.setCursor(4,FOOT_TOP+4); lcd.print(help);
  String ver="AIS+ " AISTATUS_VERSION; lcd.setTextColor(C_MUTED,C_BG); lcd.setCursor(SCREEN_W-4-lcd.textWidth(ver),FOOT_TOP+4); lcd.print(ver);
  useCjkFont();
}

void drawAll(){
  lcd.startWrite();
  lcd.fillScreen(C_BG); lastScreen="VIEW"; drawSummary(); drawDetail(); drawFooter();
  lcd.endWrite();
}
void drawMsg(const String& title,const String& msg,uint16_t col){ lcd.fillScreen(C_BG);
  lcd.setTextColor(C_DIM2,C_BG); lcd.setCursor(8,9); lcd.print("AISTATUS+"); lcd.drawFastHLine(0,HEAD_H-1,SCREEN_W,C_HAIR);
  lcd.setTextColor(C_FG,C_BG); lcd.setCursor(12,120); lcd.print(title); lcd.setTextColor(col,C_BG); lcd.setCursor(12,144); lcd.print(clipW(msg,SCREEN_W-24)); drawFooter(); }

String failureTitle(FailureKind kind){
  if(kind==FAIL_AUTH)return "令牌错误";
  if(kind==FAIL_DATA)return "数据异常";
  if(kind==FAIL_HTTP)return "中转异常";
  if(kind==FAIL_TRANSPORT)return "传输异常";
  if(kind==FAIL_WIFI)return "WiFi 异常";
  if(kind==FAIL_TLS)return "TLS 异常";
  return "固件异常";
}

void drawFailureScreen(FailureKind kind,int code,const String& detail){
  // 请求序号属于 screenId，确保相同错误码的耗时、字节数、RSSI 和计数持续刷新。
  String screenId="ERR:"+String((int)kind)+":"+String(code)+":"+String(g_fetchSequence);
  lastScreen=screenId;
  lcd.fillScreen(C_BG);
  lcd.setTextColor(C_DIM2,C_BG); lcd.setCursor(8,9); lcd.print("AISTATUS+ v" AISTATUS_VERSION);
  lcd.setTextColor(C_RED,C_BG); String state="错误详情"; lcd.setCursor(SCREEN_W-8-textW(state),9); lcd.print(state);
  lcd.drawFastHLine(0,HEAD_H-1,SCREEN_W,C_HAIR);

  int y=58;
  lcd.setTextColor(C_RED,C_BG); lcd.setCursor(12,y); lcd.print(failureTitle(kind)); y+=34;
  lcd.setTextColor(C_DIM2,C_BG); lcd.setCursor(12,y); lcd.print("类型");
  lcd.setTextColor(C_FG,C_BG); lcd.setCursor(92,y); lcd.print(failureKindName(kind)); y+=26;
  lcd.setTextColor(C_DIM2,C_BG); lcd.setCursor(12,y); lcd.print("错误码");
  lcd.setTextColor(C_YELLOW,C_BG); lcd.setCursor(92,y); lcd.print(code); y+=26;
  lcd.setTextColor(C_DIM2,C_BG); lcd.setCursor(12,y); lcd.print("详情");
  lcd.setTextColor(C_FG,C_BG); lcd.setCursor(92,y); lcd.print(clipW(detail,SCREEN_W-104)); y+=26;
  lcd.setTextColor(C_DIM2,C_BG); lcd.setCursor(12,y); lcd.print("同类 / 总计");
  lcd.setTextColor(C_FG,C_BG); lcd.setCursor(112,y); lcd.print(String(g_failureKindStreak)+" / "+String(g_fetchFailures)); y+=26;
  lcd.setTextColor(C_DIM2,C_BG); lcd.setCursor(12,y); lcd.print("请求序号");
  lcd.setTextColor(C_FG,C_BG); lcd.setCursor(92,y); lcd.print(g_fetchSequence); y+=26;
  lcd.setTextColor(C_DIM2,C_BG); lcd.setCursor(12,y); lcd.print("耗时 / 字节");
  lcd.setTextColor(C_FG,C_BG); lcd.setCursor(112,y); lcd.print(String(g_lastFetchElapsedMs)+"ms / "+String(g_lastPayloadBytes)+"B"); y+=26;
  lcd.setTextColor(C_DIM2,C_BG); lcd.setCursor(12,y); lcd.print("WiFi / RSSI");
  lcd.setTextColor(C_FG,C_BG); lcd.setCursor(112,y);
  lcd.print(String((int)WiFi.status())+" / "+String(WiFi.status()==WL_CONNECTED?WiFi.RSSI():0)+"dBm");

  lcd.drawFastHLine(8,342,SCREEN_W-16,C_HAIR);
  lcd.setTextColor(C_DIM2,C_BG); lcd.setCursor(12,360); lcd.print("完整日志: USB 串口 115200");
  lcd.setCursor(12,386); lcd.print("成功后自动恢复原界面");
  drawFooter();
}

// ===== WiFi + 对时 =====
void connectWiFi(){
  unsigned long started=millis();
  Serial.printf("[AISP][%lu][WIFI] action=connect_start status=%d heap=%u\n",started,(int)WiFi.status(),ESP.getFreeHeap());
  drawMsg("WiFi","Connecting...",C_YELLOW); WiFi.persistent(false); WiFi.mode(WIFI_STA); WiFi.setAutoReconnect(true); WiFi.begin(WIFI_SSID,WIFI_PASS);
  unsigned long s=millis(); while(WiFi.status()!=WL_CONNECTED && millis()-s<15000){ delay(400); Serial.print("."); } Serial.println();
  if(WiFi.status()==WL_CONNECTED){
    g_wifiReconnectAttempts=0;
    startSntp("wifi_connected");  // 配额倒计时和 TLS 精确时间继续由后台 SNTP 校准
    Serial.printf("[AISP][%lu][WIFI] action=connected elapsed_ms=%lu ip=%s rssi=%d heap=%u\n",millis(),millis()-started,WiFi.localIP().toString().c_str(),WiFi.RSSI(),ESP.getFreeHeap());
    drawMsg("WiFi OK",WiFi.localIP().toString(),C_GREEN); delay(600);
  } else {
    g_wifiReconnectAttempts=0;
    Serial.printf("[AISP][%lu][WIFI] action=connect_timeout elapsed_ms=%lu status=%d heap=%u\n",millis(),millis()-started,(int)WiFi.status(),ESP.getFreeHeap());
    drawMsg("WiFi Fail","K3 retry · check SSID / password",C_RED);
  }
}

// reconnect() 无法恢复某些无线栈卡死；完整关闭 STA 再 begin，但保留已编译的 SSID/密码。
// 只在后台 HTTPS 已结束时由主循环调用，避免重置连接时与 WiFiClientSecure 争用。
void restartWiFiRadio(){
  Serial.printf("[AISP][%lu][RECOVERY] action=wifi_radio_restart transport_streak=%u wifi=%d rssi=%d heap=%u\n",millis(),g_transportFailures,(int)WiFi.status(),WiFi.status()==WL_CONNECTED?WiFi.RSSI():0,ESP.getFreeHeap());
  g_transportRecoveryPending=false; g_wifiReconnectAttempts=0; g_transportFailures=0; g_fetchFailures=0;
  g_lastFailureKind=FAIL_NONE; g_failureKindStreak=0;
  g_syncState="重连中";
  g_sntpStarted=false;
  if(lastScreen=="VIEW"){ lcd.startWrite(); drawSummaryStatus(); lcd.endWrite(); }
  else if(!lastScreen.startsWith("ERR:")) drawMsg("WiFi","正在重新连接",C_YELLOW);
  WiFi.setAutoReconnect(false); WiFi.disconnect(true,false); delay(250);
  WiFi.mode(WIFI_STA); WiFi.setAutoReconnect(true); WiFi.begin(WIFI_SSID,WIFI_PASS);
  lastWifiRetry=millis(); g_lastRadioRestart=lastWifiRetry;
}

void retryWiFi(){
  unsigned long now=millis(); if(now-lastWifiRetry<WIFI_RETRY_MS)return;
  lastWifiRetry=now; g_wifiReconnectAttempts++;
  if(g_wifiReconnectAttempts>3) restartWiFiRadio();
  else {
    Serial.printf("[AISP][%lu][WIFI] action=reconnect attempt=%u status=%d heap=%u\n",now,g_wifiReconnectAttempts,(int)WiFi.status(),ESP.getFreeHeap());
    WiFi.reconnect();
  }
}

void requestManualReconnect(){
  if(g_manualRestartPending)return;
  Serial.printf("[AISP][%lu][RECOVERY] action=manual_restart source=K3_retry wifi=%d heap=%u\n",millis(),(int)WiFi.status(),ESP.getFreeHeap());
  g_manualRestartPending=true; g_manualRestartAt=millis(); g_syncState="重启联网";
  if(lastScreen=="VIEW"){ lcd.startWrite(); drawSummaryStatus(); lcd.endWrite(); }
  else drawMsg("WiFi","正在重启并重新联网",C_YELLOW);
}

// ===== 解析 /api/nodes/summary =====
String knownToolName(const String& id){
  if(id=="claude_code")return "Claude Code";
  if(id=="codex")return "ChatGPT";
  if(id=="cursor")return "Grok Build";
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
  bool hasPromotionalCredit=!qu["promotional_credit"].isNull()||!qu["current_balance"].isNull();
  bool hasResetCredits=!qu["reset_credits"].isNull();
  long extrasAt=qu["extras_updated_at"]|0;
  if((hasPromotionalCredit||hasResetCredits) && extrasAt>=q.extrasUpdatedAt){
    q.extrasUpdatedAt=extrasAt;
    if(hasPromotionalCredit){
      q.promotionalCredit=!qu["promotional_credit"].isNull()
        ? (const char*)(qu["promotional_credit"]|"")
        : (const char*)(qu["current_balance"]|"");
    }
    if(hasResetCredits){
      q.resetCredits=qu["reset_credits"]|0;
      q.resetCreditsExpireAt=qu["reset_credits_expire_at"]|0;
    }
  }
  if(wr>0||sr>0||mr>0)g_hasQuotaClock=true;
}

void readTokenSeries(JsonVariant value,long long* target,int maxCount,uint8_t& count){
  if(!value.is<JsonArray>())return;
  count=0;
  for(JsonVariant v : value.as<JsonArray>()){
    if(count>=maxCount)break;
    target[count++]=v.as<long long>();
  }
}

void mergeOptionalTokenSeries(JsonObject root){
  JsonObject token=root["token"].as<JsonObject>();
  if(token.isNull())return;
  for(JsonObject ai : token["byAI"].as<JsonArray>()){
    String id=(const char*)(ai["ai"]|""); if(id=="cc")id="claude_code"; else if(id=="gpt")id="codex"; else if(id=="cur")id="cursor";
    int ui=findUse(id); if(ui<0)ui=addUse(id); if(ui<0)continue;
    readTokenSeries(ai["hourly"],g_use[ui].hourly,24,g_use[ui].hourlyCount);
    readTokenSeries(ai["daily"],g_use[ui].daily,31,g_use[ui].dailyCount);
  }
  JsonObject series=token["series"].as<JsonObject>();
  JsonObject hourly=series["hourly"].as<JsonObject>(), daily=series["daily"].as<JsonObject>();
  for(int i=0;i<g_useCount;i++){
    readTokenSeries(hourly[g_use[i].id.c_str()],g_use[i].hourly,24,g_use[i].hourlyCount);
    readTokenSeries(daily[g_use[i].id.c_str()],g_use[i].daily,31,g_use[i].dailyCount);
  }
}

bool parseNodes(const String& payload){
  JsonDocument doc;
  DeserializationError jsonError=deserializeJson(doc,payload);
  if(jsonError){
    String detail=String("deserialize code=")+(int)jsonError.code()+" message="+jsonError.c_str();
    const char* code=(int)jsonError.code()==1?"B01":((int)jsonError.code()==2?"B02":"J01");
    return failParse(code,detail,payload);
  }
  if(!doc.is<JsonObject>()){
    String detail=String("root_not_object root_is_array=")+(doc.is<JsonArray>()?1:0);
    return failParse("S01",detail,payload);
  }
  if(doc["ok"].isNull())return failParse("S02","missing_ok",payload);
  if(!(doc["ok"]|false))return failParse("S03","ok_false",payload);
  if(doc["nodes"].isNull())return failParse("S04","missing_nodes",payload);
  if(!doc["nodes"].is<JsonArray>()){
    String detail=String("nodes_not_array is_object=")+(doc["nodes"].is<JsonObject>()?1:0)
      +" is_string="+(doc["nodes"].is<const char*>()?1:0);
    return failParse("S05",detail,payload);
  }
  g_lastParseError=""; g_lastParseCode="";
  g_nodeCount=0; g_useCount=0; g_dayTotal=0; g_monTotal=0; g_quotaCount=0; g_hasQuotaClock=false;
  // 与桌面完整视图一致：三种常驻配额始终保留固定位置；缺数时诚实显示「暂无数据」。
  addQuota("claude_code","Claude Code",C_ACC_CLA);
  addQuota("codex","ChatGPT",C_ACC_COD);
  addQuota("cursor","Grok Build",C_ACC_CUR);
  for(JsonObject n : doc["nodes"].as<JsonArray>()){
    if(g_nodeCount>=MAX_NODES) break;
    Node& nd=g_nodes[g_nodeCount];
    nd.name=(const char*)(n["name"]|"?"); nd.online=n["online"]|false; nd.net=(const char*)(n["network"]|"ok"); nd.toolCount=0;
    JsonArray tasksArr=n["tasks"].as<JsonArray>();
    JsonObject residentQuota=n["quota_usage"].as<JsonObject>();
    for(JsonObject t : n["tools"].as<JsonArray>()){
      if(nd.toolCount>=MAX_TOOLS) break;
      Tool& tl=nd.tools[nd.toolCount]; tl.id=(const char*)(t["tool_id"]|""); tl.name=(const char*)(t["tool_name"]|"tool"); tl.quota=(const char*)(t["quota"]|""); tl.taskCount=0;
      String tid=tl.id; tl.name=knownToolName(tid); tl.accent=accentFor(tid);
      // 额度水位（会话/周/月已用 %）：Codex 来自本地 rollout，Claude 来自油猴脚本推的 claude.ai usage，
      // Cursor 是按月计费所以只有月窗口。*_tokens = 本窗口期内烧掉的 token（本机计的，老节点没有）。
      tl.wkPct=-1; tl.sesPct=-1; tl.monPct=-1; tl.wkReset=0; tl.sesReset=0; tl.monReset=0;
      tl.sesTok=0; tl.wkTok=0; tl.monTok=0;
      JsonObject qu=t["quota_usage"];
      if(nd.online && !qu.isNull()){
        if((double)(qu["week_used"]|(-1.0)) >= 0){ tl.wkPct=(double)(qu["week_used"]|0.0); tl.wkReset=qu["week_reset"]|0; }
        if((double)(qu["h5_used"]|(-1.0)) >= 0){ tl.sesPct=(double)(qu["h5_used"]|0.0); tl.sesReset=qu["h5_reset"]|0; }
        if((double)(qu["month_used"]|(-1.0)) >= 0){ tl.monPct=(double)(qu["month_used"]|0.0); tl.monReset=qu["month_reset"]|0; }
        tl.sesTok=qu["h5_tokens"]|0LL; tl.wkTok=qu["week_tokens"]|0LL; tl.monTok=qu["month_tokens"]|0LL;
        // 全 0 视作「没这个窗口」，别画一条空条
        if(tl.wkPct==0 && tl.wkReset==0) tl.wkPct=-1;
        if(tl.sesPct==0 && tl.sesReset==0) tl.sesPct=-1;
        if(tl.monPct==0 && tl.monReset==0) tl.monPct=-1;
      }
      // 配额变化很快，离线节点的旧快照不能冒充当前值；节点恢复在线后会自动重新合并。
      // 日/月 token 是历史账本，仍在下面独立累计，不受这个在线性过滤影响。
      bool hasResident=nd.online && !residentQuota[tid.c_str()].isNull();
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
          if(nd.online)mergeBlockedQuota(q,tl.quota,tl.wkReset,tl.sesReset);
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
    if(nd.online){
      for(JsonPair kv : residentQuota){
        String id=kv.key().c_str(); if(!id.length())continue;
        String name=knownToolName(id); uint16_t acc=accentFor(id);
        for(int t=0;t<nd.toolCount;t++) if(nd.tools[t].id==id){ name=nd.tools[t].name; break; }
        int qi=findQuota(id); if(qi<0)qi=addQuota(id,name,acc); if(qi<0)continue;
        g_quota[qi].name=name; mergeQuotaJson(g_quota[qi],kv.value().as<JsonObject>());
      }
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
  // 中转偶发把窗口短暂上报成 0/0；先把它视作缺测，保留上一份有效读数。
  // 真正的大幅变化需要连续两帧一致才接纳，避免 49% / 0% 来回闪跳。
  for(int i=0;i<g_quotaCount;i++)stabilizePrimaryQuota(g_quota[i]);
  // 可选时序只影响 TOKEN 柱图；旧中转没有这些字段时保持总量并显示“暂无时序”，不伪造趋势。
  mergeOptionalTokenSeries(doc.as<JsonObject>());
  // 按本月用量从大到小（报不出数的排最后）——最费的那个应该在第一行
  for(int i=1;i<g_useCount;i++){
    UseTool key=g_use[i]; int j=i-1;
    while(j>=0 && ((!g_use[j].known && key.known) || (g_use[j].known==key.known && g_use[j].m<key.m))){ g_use[j+1]=g_use[j]; j--; }
    g_use[j+1]=key;
  }
  Serial.printf("[AISP][%lu][PARSE_OK] fetch=%u nodes=%d quota_tools=%d usage_tools=%d payload_bytes=%u heap=%u min_heap=%u largest_block=%u\n",
    millis(),g_fetchSequence,g_nodeCount,g_quotaCount,g_useCount,payload.length(),ESP.getFreeHeap(),ESP.getMinFreeHeap(),
    heap_caps_get_largest_free_block(MALLOC_CAP_8BIT));
  return true;
}

// ===== 取数（HTTPS + X-Token）=====
// 网络阶段和 JSON/界面阶段分开：运行时 HTTPS 在后台任务等待，主循环才能稳定驱动 1 秒亮/暗动画。
void rememberFetchResult(unsigned long started,const String& payload){
  g_lastFetchElapsedMs=millis()-started;
  g_lastPayloadBytes=payload.length();
}
bool waitForTlsClock(uint8_t attempt){
  startSntp("tls_fetch");
  if(clockReady())return true;
  unsigned long started=millis();
  // 不在每次请求重新 configTzTime：反复重启 SNTP 会清掉退避状态，备用服务器永远没有机会接管。
  // 正常启动已由编译时间/上次可信 HTTPS 时间引导；这里仅为异常种子失败保留短等待。
  Serial.printf("[AISP][%lu][HTTP_STAGE] fetch=%u attempt=%u stage=wait_tls_clock heap=%u\n",
    started,g_fetchSequence,attempt,ESP.getFreeHeap());
  while(!clockReady() && millis()-started<TLS_CLOCK_WAIT_MS)delay(100);
  Serial.printf("[AISP][%lu][HTTP_STAGE] fetch=%u attempt=%u stage=tls_clock_result ready=%d elapsed_ms=%lu\n",
    millis(),g_fetchSequence,attempt,clockReady()?1:0,millis()-started);
  return clockReady();
}
bool fetchPayloadOnce(int& httpCode,String& payload,uint8_t attempt){
  unsigned long started=millis(); payload="";
  g_lastHttpExpectedBytes=-1; g_lastHttpContentType=""; g_lastHttpContentEncoding=""; g_lastHttpTransferEncoding="";
  String url=RELAY_URL;
  if(url.length()==0){
    httpCode=FETCH_ERR_CONFIG; rememberFetchResult(started,payload);
    logErrorPayload("config","relay_url_empty",httpCode,payload); return false;
  }
  bool https=url.startsWith("https://"), httpOnly=url.startsWith("http://");
  if(!https && !httpOnly){
    httpCode=FETCH_ERR_CONFIG; rememberFetchResult(started,payload);
    logErrorPayload("config","relay_url_scheme",httpCode,payload); return false;
  }
  if(https && strlen(RELAY_ROOT_CA)==0){
    httpCode=FETCH_ERR_TLS_CA; rememberFetchResult(started,payload);
    logErrorPayload("tls","root_ca_missing",httpCode,payload); return false;
  }
  if(https && !waitForTlsClock(attempt)){
    httpCode=FETCH_ERR_TLS_CLOCK; rememberFetchResult(started,payload);
    logErrorPayload("tls","clock_not_ready",httpCode,payload); return false;
  }
  HTTPClient http; WiFiClient plain; WiFiClientSecure secure;
  // Cloudflare currently answers HTTP/1.1 with chunked + keep-alive. ESP32 HTTPClient can
  // intermittently finish that path with a 200 status but a zero-byte String. HTTP/1.0 makes
  // the response close-delimited and removes that ambiguous completion path.
  http.useHTTP10(true);
  Serial.printf("[AISP][%lu][HTTP_STAGE] fetch=%u attempt=%u stage=before_begin scheme=%s heap=%u\n",
    millis(),g_fetchSequence,attempt,https?"https":"http",ESP.getFreeHeap());
  if(https){
    secure.setCACert(RELAY_ROOT_CA);
    if(!http.begin(secure,url)){
      httpCode=-1; rememberFetchResult(started,payload);
      logErrorPayload("http_begin","https_begin_failed",httpCode,payload); return false;
    }
  } else if(!http.begin(plain,url)){
    httpCode=-1; rememberFetchResult(started,payload);
    logErrorPayload("http_begin","http_begin_failed",httpCode,payload); return false;
  }
  Serial.printf("[AISP][%lu][HTTP_STAGE] fetch=%u attempt=%u stage=after_begin heap=%u\n",
    millis(),g_fetchSequence,attempt,ESP.getFreeHeap());
  const char* responseHeaders[]={"Content-Type","Content-Length","Content-Encoding","Transfer-Encoding","Date"};
  http.collectHeaders(responseHeaders,5);
  if(strlen(RELAY_TOKEN)>0) http.addHeader("X-Token",RELAY_TOKEN);
  http.addHeader("Accept","application/json");
  http.addHeader("Accept-Encoding","identity");
  http.addHeader("Connection","close");
  http.setReuse(false); http.setConnectTimeout(4000); http.setTimeout(4000);
  Serial.printf("[AISP][%lu][HTTP_STAGE] fetch=%u attempt=%u stage=before_get heap=%u\n",
    millis(),g_fetchSequence,attempt,ESP.getFreeHeap());
  int responseStatus=http.GET();
  httpCode=responseStatus;
  Serial.printf("[AISP][%lu][HTTP_STAGE] fetch=%u attempt=%u stage=after_get status=%d heap=%u\n",
    millis(),g_fetchSequence,attempt,responseStatus,ESP.getFreeHeap());
  g_lastHttpExpectedBytes=http.getSize();
  g_lastHttpContentType=http.header("Content-Type");
  g_lastHttpContentEncoding=http.header("Content-Encoding");
  g_lastHttpTransferEncoding=http.header("Transfer-Encoding");
  // 只有完成 CA/域名验证的 HTTPS 响应才可成为可信时间源；HTTP 响应绝不校时。
  String verifiedDate=http.header("Date");
  if(https && responseStatus>0 && verifiedDate.length())applyVerifiedHttpDate(verifiedDate);
  if(responseStatus>0){
    if(g_lastHttpExpectedBytes>(int)FETCH_MAX_PAYLOAD_BYTES){
      httpCode=FETCH_ERR_TOO_LARGE;
    } else {
      size_t reserveBytes=g_lastHttpExpectedBytes>0?(size_t)g_lastHttpExpectedBytes:(size_t)4096;
      if(reserveBytes>FETCH_MAX_PAYLOAD_BYTES)reserveBytes=FETCH_MAX_PAYLOAD_BYTES;
      if(reserveBytes && !payload.reserve(reserveBytes)){
        httpCode=FETCH_ERR_MEMORY;
      } else {
        LimitedStringStream sink(payload,FETCH_MAX_PAYLOAD_BYTES);
        Serial.printf("[AISP][%lu][HTTP_STAGE] fetch=%u attempt=%u stage=before_body expected_bytes=%d heap=%u\n",
          millis(),g_fetchSequence,attempt,g_lastHttpExpectedBytes,ESP.getFreeHeap());
        int bodyResult=http.writeToStream(&sink);
        Serial.printf("[AISP][%lu][HTTP_STAGE] fetch=%u attempt=%u stage=after_body result=%d actual_bytes=%u overflow=%d alloc_failed=%d heap=%u\n",
          millis(),g_fetchSequence,attempt,bodyResult,payload.length(),sink.overflowed()?1:0,sink.allocationFailed()?1:0,ESP.getFreeHeap());
        if(sink.allocationFailed())httpCode=FETCH_ERR_MEMORY;
        else if(sink.overflowed())httpCode=FETCH_ERR_TOO_LARGE;
        else if(bodyResult<0)httpCode=bodyResult;
      }
    }
  }
  rememberFetchResult(started,payload);
  bool responseLengthMatch=g_lastHttpExpectedBytes<0 || (uint32_t)g_lastHttpExpectedBytes==payload.length();
  Serial.printf("[AISP][%lu][HTTP] fetch=%u attempt=%u status=%d result=%d elapsed_ms=%u expected_bytes=%d actual_bytes=%u length_match=%d content_type=%s content_encoding=%s transfer_encoding=%s heap=%u min_heap=%u largest_block=%u\n",
    millis(),g_fetchSequence,attempt,responseStatus,httpCode,g_lastFetchElapsedMs,g_lastHttpExpectedBytes,payload.length(),responseLengthMatch?1:0,
    g_lastHttpContentType.c_str(),g_lastHttpContentEncoding.c_str(),g_lastHttpTransferEncoding.c_str(),
    ESP.getFreeHeap(),ESP.getMinFreeHeap(),heap_caps_get_largest_free_block(MALLOC_CAP_8BIT));
  if(responseStatus!=200){
    httpCode=responseStatus;
    String detail=responseStatus>0?String("unexpected_status"):String(HTTPClient::errorToString(responseStatus));
    logErrorPayload("http",detail,responseStatus,payload); http.end(); return false;
  }
  if(httpCode!=200){
    String detail=httpCode==FETCH_ERR_TOO_LARGE?String("response_too_large"):
      (httpCode==FETCH_ERR_MEMORY?String("response_allocation_failed"):String(HTTPClient::errorToString(httpCode)));
    logErrorPayload("body",detail,responseStatus,payload); http.end(); return false;
  }
  bool bodyOk=validateResponseBody(httpCode,responseStatus,payload);
  http.end();
  return bodyOk;
}
bool fetchPayload(int& httpCode,String& payload){
  for(uint8_t attempt=1;attempt<=2;attempt++){
    if(fetchPayloadOnce(httpCode,payload,attempt))return true;
    if(attempt==2 || !retryableResponseBodyError(httpCode))return false;
    Serial.printf("[AISP][%lu][RECOVERY] action=response_body_retry fetch=%u next_attempt=2 code=%d payload_bytes=%u heap=%u\n",
      millis(),g_fetchSequence,httpCode,payload.length(),ESP.getFreeHeap());
    delay(FETCH_BODY_RETRY_DELAY_MS);
  }
  return false;
}

String buildBodySig(){
  String s;
  for(int i=0;i<g_nodeCount;i++){ Node&nd=g_nodes[i]; s+=nd.name; s+=nd.online?"1":"0"; s+=nd.net; s+="|"; for(int t=0;t<nd.toolCount;t++){ Tool&tl=nd.tools[t]; s+=tl.id; s+=tl.name; s+=tl.quota; s+=":"; for(int k=0;k<tl.taskCount;k++){ s+=tl.tasks[k].vs; s+=tl.tasks[k].ws; s+=tl.tasks[k].txt; s+=fmtTokens(tl.tasks[k].tok); s+=String(tl.tasks[k].sec/60); s+=";"; } s+="#"; } }
  return s;
}

String buildTokenSig(){
  String s=fmtTokens(g_dayTotal)+"/"+fmtTokens(g_monTotal)+"|";
  // 只比较屏幕实际显示的精度，避免每几个 token 就重画；今日和本月都要进签名。
  for(int i=0;i<g_useCount;i++){
    UseTool&u=g_use[i]; s+=u.id; s+=u.known?"1":"0"; s+=fmtTokens(u.d); s+="/"; s+=fmtTokens(u.m);
    s+="h"; s+=String(u.hourlyCount); for(int j=0;j<u.hourlyCount;j++)s+=fmtTokens(u.hourly[j]);
    s+="d"; s+=String(u.dailyCount); for(int j=0;j<u.dailyCount;j++)s+=fmtTokens(u.daily[j]);
    s+=",";
  }
  return s;
}

String buildQuotaSig(){
  String s;
  // 三个窗口的 used/reset + 本窗口 token；变化时只重画中间配额区。
  for(int i=0;i<g_quotaCount;i++){ QuotaTool&q=g_quota[i]; s+=q.id; s+=q.blocked; s+="s"; s+=String(q.sesUsed,2); s+="@"; s+=q.sesReset; s+="w"; s+=String(q.wkUsed,2); s+="@"; s+=q.wkReset; s+="m"; s+=String(q.monUsed,2); s+="@"; s+=q.monReset; s+="t"; s+=fmtTokens(q.sesTok); s+="/"; s+=fmtTokens(q.wkTok); s+="/"; s+=fmtTokens(q.monTok); s+="p"; s+=q.promotionalCredit; s+="r"; s+=q.resetCredits; s+="@"; s+=q.resetCreditsExpireAt; s+=";"; }
  return s;
}

void refreshItems(){ buildItems(); rebuildTaskPages(); }

void noteFetchFailure(int code){
  g_fetchFailures++;
  FailureKind kind=classifyFailure(code);
  if(kind==g_lastFailureKind){ if(g_failureKindStreak<255)g_failureKindStreak++; }
  else { g_lastFailureKind=kind; g_failureKindStreak=1; }
  bool recoverableNetworkFailure=kind==FAIL_TRANSPORT || code==FETCH_ERR_TLS_CLOCK;
  if(recoverableNetworkFailure){ if(g_transportFailures<255)g_transportFailures++; }
  else g_transportFailures=0; // 传输错误和 NTP 时钟错误连续出现时触发无线栈恢复
  if(g_transportFailures>=TRANSPORT_FAIL_RESET) g_transportRecoveryPending=true;

  String detail="";
  if(code==FETCH_ERR_TOO_LARGE) detail="response_too_large";
  else if(code==FETCH_ERR_MEMORY) detail="response_allocation_failed";
  else if(code==FETCH_ERR_TLS_CLOCK) detail="clock_not_ready";
  else if(code==FETCH_ERR_TLS_CA) detail="root_ca_missing";
  else if(kind==FAIL_DATA) detail=g_lastParseError.length()?g_lastParseError:"parse_unknown";
  else if(kind==FAIL_TRANSPORT) detail=HTTPClient::errorToString(code);
  else if(code==FETCH_ERR_CONFIG) detail="relay_url_empty";
  else if(code==FETCH_ERR_MUTEX) detail="fetch_mutex_missing";
  else if(code==FETCH_ERR_TASK) detail="fetch_task_create_failed";
  else if(kind==FAIL_HTTP) detail="http_status";
  int rssi=WiFi.status()==WL_CONNECTED?WiFi.RSSI():0;
  uint32_t elapsedMs=g_lastFetchElapsedMs, payloadBytes=g_lastPayloadBytes;
  if(code==FETCH_ERR_WIFI || code==FETCH_ERR_MUTEX || code==FETCH_ERR_TASK){ elapsedMs=0; payloadBytes=0; }
  Serial.printf("[AISP][%lu][FAIL] fetch=%u code=%d kind=%s kind_streak=%u total_streak=%d transport_streak=%u wifi=%d rssi=%d elapsed_ms=%u payload_bytes=%u heap=%u min_heap=%u detail=%s\n",
    millis(),g_fetchSequence,code,failureKindName(kind),g_failureKindStreak,g_fetchFailures,g_transportFailures,
    (int)WiFi.status(),rssi,elapsedMs,payloadBytes,ESP.getFreeHeap(),ESP.getMinFreeHeap(),detail.c_str());

  // 401 立即显示；其余错误同类或总计达到三次后显示。交替错误也不能永远把启动页留在屏幕上。
  if(kind!=FAIL_AUTH && g_failureKindStreak<FETCH_FAIL_GRACE && g_fetchFailures<FETCH_FAIL_GRACE)return;
  String next=g_syncState;  // 失败状态一旦出现就保留到真正成功，不能被下一次不同错误清掉
  if(kind==FAIL_AUTH) next="令牌错误";
  else if(next!="令牌错误"){
    if(kind==FAIL_DATA) next="数据异常 "+g_lastParseCode;
    else if(kind==FAIL_HTTP) next="中转异常";
    else if(kind==FAIL_TLS) next="TLS 异常";
    else if(kind==FAIL_INTERNAL) next="固件异常";
    else next="重连中";
  }
  if(next!=g_syncState){
    Serial.printf("[AISP][%lu][STATE] sync=%s previous=%s kind=%s streak=%u\n",millis(),next.c_str(),g_syncState.c_str(),failureKindName(kind),g_failureKindStreak);
    g_syncState=next;
  }
  drawFailureScreen(kind,code,detail);
}

void applyParsedUpdate(bool force){
  String bodySig=buildBodySig(), quotaSig=buildQuotaSig(), tokenSig=buildTokenSig();
  bool bodyChanged=bodySig!=lastBodySig, quotaChanged=quotaSig!=lastQuotaSig, tokenChanged=tokenSig!=lastTokenSig;
  bool nodeCountChanged=g_nodeCount!=lastNodeCount;
  bool hadSyncIssue=g_syncState.length()>0;
  int recoveredFailures=g_fetchFailures; FailureKind recoveredKind=g_lastFailureKind; uint8_t recoveredKindStreak=g_failureKindStreak;
  if(hadSyncIssue || recoveredFailures>0){
    Serial.printf("[AISP][%lu][RECOVERY] action=fetch_ok fetch=%u previous_kind=%s kind_streak=%u total_streak=%d elapsed_ms=%u payload_bytes=%u nodes=%d heap=%u\n",
      millis(),g_fetchSequence,failureKindName(recoveredKind),recoveredKindStreak,recoveredFailures,g_lastFetchElapsedMs,g_lastPayloadBytes,g_nodeCount,ESP.getFreeHeap());
  }
  g_fetchFailures=0; g_transportFailures=0; g_transportRecoveryPending=false;
  g_lastFailureKind=FAIL_NONE; g_failureKindStreak=0; g_syncState="";

  if(force || lastScreen!="VIEW"){
    Serial.printf("[AISP][%lu][UI] redraw=full reason=%s page=%u\n",
      millis(),force?"forced_initial":"screen_restore",(unsigned)g_page);
    refreshItems(); drawAll();
  } else if(bodyChanged || quotaChanged || tokenChanged || nodeCountChanged || hadSyncIssue){
    if(bodyChanged || nodeCountChanged)refreshItems();
    Serial.printf("[AISP][%lu][UI] redraw=regions page=%u body=%d quota=%d token=%d nodes=%d recovery=%d\n",
      millis(),(unsigned)g_page,bodyChanged?1:0,quotaChanged?1:0,tokenChanged?1:0,nodeCountChanged?1:0,hadSyncIssue?1:0);
    lcd.startWrite();
    if(quotaChanged)drawSummaryQuota();
    if(bodyChanged || nodeCountChanged)drawSummaryTasks();
    if(tokenChanged)drawSummaryTokens();
    if(hadSyncIssue)drawSummaryStatus();
    if(g_page==PAGE_QUOTA && quotaChanged)drawQuotaContent();
    else if(g_page==PAGE_TASKS && (bodyChanged || nodeCountChanged))drawTaskContent();
    else if(g_page==PAGE_TOKEN && tokenChanged)drawTokenContent();
    lcd.endWrite();
  }
  lastBodySig=bodySig; lastQuotaSig=quotaSig; lastTokenSig=tokenSig;
  lastNodeCount=g_nodeCount;
}

void fetchWorker(void*){
  for(;;){
    ulTaskNotifyTake(pdTRUE,portMAX_DELAY);
    int code=0; String payload; bool ok=fetchPayload(code,payload);
    if(g_fetchMutex && xSemaphoreTake(g_fetchMutex,portMAX_DELAY)==pdTRUE){
      g_pendingPayload=std::move(payload); g_pendingHttpCode=code; g_pendingFetchOk=ok;
      g_pendingFetchReady=true; g_fetchBusy=false; g_fetchStartedAt=0;
      xSemaphoreGive(g_fetchMutex);
    }
  }
}

bool startFetchWorker(){
  if(!g_fetchMutex)return false;
  return xTaskCreatePinnedToCore(fetchWorker,"aisp-fetch",12288,nullptr,1,&g_fetchWorkerTask,0)==pdPASS;
}

void requestFetchAsync(){
  if(!g_fetchMutex){ noteFetchFailure(FETCH_ERR_MUTEX); return; }
  if(!g_fetchWorkerTask){ noteFetchFailure(FETCH_ERR_TASK); return; }
  bool start=false;
  if(xSemaphoreTake(g_fetchMutex,portMAX_DELAY)==pdTRUE){
    if(!g_fetchBusy&&!g_pendingFetchReady){
      g_fetchBusy=true; g_fetchStartedAt=millis(); g_fetchSequence++; start=true;
    }
    xSemaphoreGive(g_fetchMutex);
  }
  if(!start)return;
  xTaskNotifyGive(g_fetchWorkerTask);
}

bool fetchIsBusy(){
  if(!g_fetchMutex)return false;
  bool busy=false;
  if(xSemaphoreTake(g_fetchMutex,portMAX_DELAY)==pdTRUE){ busy=g_fetchBusy; xSemaphoreGive(g_fetchMutex); }
  return busy;
}

bool fetchIsHung(unsigned long now,uint32_t& fetchSequence,unsigned long& elapsedMs){
  if(!g_fetchMutex)return false;
  bool hung=false;
  if(xSemaphoreTake(g_fetchMutex,portMAX_DELAY)==pdTRUE){
    hung=g_fetchBusy && g_fetchStartedAt>0 && now-g_fetchStartedAt>=FETCH_HARD_TIMEOUT_MS;
    if(hung){ fetchSequence=g_fetchSequence; elapsedMs=now-g_fetchStartedAt; }
    xSemaphoreGive(g_fetchMutex);
  }
  return hung;
}

void consumeFetchResult(){
  if(!g_fetchMutex)return;
  bool ready=false,ok=false; int code=0; String payload;
  if(xSemaphoreTake(g_fetchMutex,portMAX_DELAY)==pdTRUE){
    if(g_pendingFetchReady){
      ready=true; ok=g_pendingFetchOk; code=g_pendingHttpCode; payload=std::move(g_pendingPayload);
      g_pendingFetchReady=false;
    }
    xSemaphoreGive(g_fetchMutex);
  }
  if(!ready)return;
  if(!ok){ noteFetchFailure(code); return; }
  if(!parseNodes(payload)){ noteFetchFailure(parseFailureFetchCode()); return; }
  applyParsedUpdate(false);
}

// ===== 页面 + 按键 =====
void initButton(ButtonState& b){ bool state=digitalRead(b.pin); b.rawState=state; b.stableState=state; b.armed=(state==HIGH); b.rawChangedAt=millis(); b.lastPressAt=0; }
bool buttonPressed(ButtonState& b,unsigned long now){
  bool raw=digitalRead(b.pin);
  if(raw!=b.rawState){ b.rawState=raw; b.rawChangedAt=now; }
  if(raw==b.stableState || now-b.rawChangedAt<BUTTON_DEBOUNCE_MS)return false;
  b.stableState=raw;
  if(raw==HIGH){ b.armed=true; return false; }
  if(!b.armed)return false;
  b.armed=false; // 必须稳定释放后才重新上膛；长按和触点回弹都不能重复触发
  if(b.lastPressAt>0 && now-b.lastPressAt<BUTTON_RETRIGGER_GUARD_MS)return false;
  b.lastPressAt=now; return true;
}
void wakeScreen(){
  if(!g_screenSleeping)return;
  lcd.wakeup(); g_screenSleeping=false; g_k4HeldAt=0; g_k4LongHandled=false;
  Serial.printf("[AISP][%lu][UI] screen=wake page=%u\n",millis(),(unsigned)g_page);
  drawAll();
}
void changePage(int delta){
  int page=((int)g_page+delta+(int)PAGE_COUNT)%(int)PAGE_COUNT;
  g_page=(ScreenPage)page;
  Serial.printf("[AISP][%lu][UI] page=%u\n",millis(),(unsigned)g_page);
  if(lastScreen=="VIEW"){ lcd.startWrite(); drawDetail(); drawFooter(); lcd.endWrite(); }
}
void readButtons(){
  unsigned long now=millis();
  bool p1=buttonPressed(k1Button,now), p2=buttonPressed(k2Button,now);
  bool p3=buttonPressed(k3Button,now), p4=buttonPressed(k4Button,now);
  if(g_screenSleeping){
    if(p1||p2||p3||p4)wakeScreen();
    return;
  }
  if(p1)changePage(-1);
  if(p2)changePage(1);
  if(p3){
    if(lastScreen!="VIEW"){
      if(WiFi.status()==WL_CONNECTED)requestFetchAsync(); else requestManualReconnect();
    } else if(g_page==PAGE_QUOTA){
      requestFetchAsync();
    } else if(g_page==PAGE_TASKS){
      g_taskPage=(g_taskPage+1)%g_taskPageCount; lcd.startWrite(); drawDetail(); drawFooter(); lcd.endWrite();
    } else {
      g_showMonthTokens=!g_showMonthTokens; lcd.startWrite(); drawDetail(); drawFooter(); lcd.endWrite();
    }
  }
  if(p4){ g_k4HeldAt=now; g_k4LongHandled=false; }
  if(k4Button.stableState==HIGH)g_k4HeldAt=0;
  if(lastScreen=="VIEW" && k4Button.stableState==LOW && g_k4HeldAt>0 && !g_k4LongHandled && now-g_k4HeldAt>=SCREEN_HOLD_MS){
    g_k4LongHandled=true; g_screenSleeping=true;
    Serial.printf("[AISP][%lu][UI] screen=sleep page=%u\n",now,(unsigned)g_page);
    lcd.sleep();
  }
}

// ===== 初始化 / 主循环 =====
void setup(){
  Serial.begin(115200); delay(400);
  Serial.printf("\n[AISP][%lu][BOOT] version=%s reset_reason=%d heap=%u min_heap=%u sdk=%s\n",millis(),AISTATUS_VERSION,(int)esp_reset_reason(),ESP.getFreeHeap(),ESP.getMinFreeHeap(),ESP.getSdkVersion());
  loadClockSeed();
  pinMode(KEY1,INPUT_PULLUP); pinMode(KEY2,INPUT_PULLUP); pinMode(KEY3,INPUT_PULLUP); pinMode(KEY4,INPUT_PULLUP);
  initButton(k1Button); initButton(k2Button); initButton(k3Button); initButton(k4Button);
  lcd.init(); lcd.setRotation(0);  // LCD_INVERT 已由 panel config 在初始化时应用，不再运行时覆盖
#if USE_CJK_FONT
  lcd.setFont(&fonts::efontCN_16);
#endif
  lcd.setTextSize(1);
  C_BG=lcd.color565(10,13,16); C_PANEL=lcd.color565(14,18,22); C_CARD=lcd.color565(15,20,25);
  C_FG=lcd.color565(230,237,243); C_DIM=lcd.color565(201,209,217); C_DIM2=lcd.color565(139,148,158);
  C_MUTED=lcd.color565(77,85,96); C_HAIR=lcd.color565(28,33,38); C_DEVBG=C_CARD; C_TRACK=lcd.color565(27,33,41);
  C_GREEN=lcd.color565(63,185,80); C_YELLOW=lcd.color565(210,153,34); C_RED=lcd.color565(248,81,73);
  // 各 AI 的低饱和标识色（只用于色条、代号和图表）
  C_ACC_CLA=lcd.color565(226,115,90); C_ACC_COD=lcd.color565(111,111,240); C_ACC_CUR=lcd.color565(125,133,144); C_ACC_DEF=lcd.color565(107,110,117);
  g_fetchMutex=xSemaphoreCreateMutex();
  bool workerReady=startFetchWorker();
  Serial.printf("[AISP][%lu][WORKER] ready=%d heap=%u\n",millis(),workerReady?1:0,ESP.getFreeHeap());
  connectWiFi();
  if(WiFi.status()==WL_CONNECTED)requestFetchAsync();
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
  // 配额倒计时要自己走字（服务端载荷不变，签名不会变），到点自动转绿。
  static unsigned long lastCd=0;
  if(!g_screenSleeping && g_hasQuotaClock && now-lastCd>=30000){
    lastCd=now;
    lcd.startWrite(); drawSummaryQuota(); if(g_page==PAGE_QUOTA)drawQuotaContent(); lcd.endWrite();
  }
  // 网络请求放到低优先级后台任务；主循环只消费完成后的字符串并局部更新界面。
  consumeFetchResult();
  // 错误页 K3 是确定性的联网复位键：不等待可能卡死的 TLS 任务，短提示后直接重启 MCU。
  if(g_manualRestartPending && now-g_manualRestartAt>=MANUAL_RESTART_DELAY_MS){ ESP.restart(); return; }
  // connect/read 超时之外再加总时限；若底层 DNS/TLS 没返回，只能重启才能安全收掉卡死任务。
  uint32_t hungFetch=0; unsigned long hungElapsed=0;
  if(fetchIsHung(now,hungFetch,hungElapsed)){
    Serial.printf("[AISP][%lu][RECOVERY] action=mcu_restart reason=fetch_hung fetch=%u elapsed_ms=%lu wifi=%d rssi=%d heap=%u min_heap=%u\n",
      now,hungFetch,hungElapsed,(int)WiFi.status(),WiFi.status()==WL_CONNECTED?WiFi.RSSI():0,ESP.getFreeHeap(),ESP.getMinFreeHeap());
    g_syncState="网络重启";
    if(lastScreen=="VIEW" && !g_screenSleeping){ lcd.startWrite(); drawSummaryStatus(); lcd.endWrite(); }
    delay(120); ESP.restart(); return;
  }
  if(g_transportRecoveryPending && !fetchIsBusy() && (g_lastRadioRestart==0 || now-g_lastRadioRestart>=RADIO_RECOVERY_COOLDOWN_MS)) restartWiFiRadio();
  static unsigned long lastFetchPoll=0;
  if(now-lastFetchPoll>=3000){
    lastFetchPoll=now;
    if(WiFi.status()!=WL_CONNECTED){
      // 正在结束的 HTTPS 任务会自行回报失败；避免同时 reconnect() 争用 Wi-Fi 客户端。
      if(!fetchIsBusy()){
        retryWiFi();
        noteFetchFailure(FETCH_ERR_WIFI);
      }
    } else { g_wifiReconnectAttempts=0; requestFetchAsync(); }
  }
  delay(1); // 双核 ESP32 的 Arduino loopTask 默认不会主动让出 CPU，避免主循环空转占满核心。
}

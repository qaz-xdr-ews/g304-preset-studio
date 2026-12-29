#include <IOKit/hid/IOHIDLib.h>
#include <IOKit/IOKitLib.h>
#include <CoreFoundation/CoreFoundation.h>
#include <stdint.h>
#include <string.h>
#include <stdio.h>
static IOHIDManagerRef m; static IOHIDDeviceRef d;
static uint8_t in[1024], packet[64];static int plen;
static uint64_t registry_id;
uint64_t receiver_registry_id(void){return registry_id;}
static void cb(void *c,IOReturn result,void *sender,IOHIDReportType type,uint32_t rid,uint8_t *r,CFIndex n){
 if(result||type!=kIOHIDReportTypeInput||(rid!=0x10&&rid!=0x11)||n<4||n>62||plen)return;
 if(r[0]==rid){memcpy(packet,r,n);plen=n;}else{packet[0]=rid;memcpy(packet+1,r,n);plen=n+1;}
}
static void num(CFMutableDictionaryRef f,CFStringRef k,int v){CFNumberRef n=CFNumberCreate(NULL,kCFNumberIntType,&v);CFDictionarySetValue(f,k,n);CFRelease(n);}
int open_shared(void){
 m=IOHIDManagerCreate(NULL,0); CFMutableDictionaryRef f=CFDictionaryCreateMutable(NULL,0,&kCFTypeDictionaryKeyCallBacks,&kCFTypeDictionaryValueCallBacks);
 num(f,CFSTR(kIOHIDVendorIDKey),0x46d);num(f,CFSTR(kIOHIDProductIDKey),0xc53f);num(f,CFSTR(kIOHIDPrimaryUsagePageKey),0xff00);num(f,CFSTR(kIOHIDPrimaryUsageKey),1);
 IOHIDManagerSetDeviceMatching(m,f); CFRelease(f);
 CFSetRef ds=IOHIDManagerCopyDevices(m);
 if(!ds || CFSetGetCount(ds)!=1){fprintf(stderr,"vendor matches: %ld\n",ds?CFSetGetCount(ds):0L);return 1;}
 CFSetGetValues(ds,(const void **)&d);CFRetain(d); CFRelease(ds);
 if(IORegistryEntryGetRegistryEntryID(IOHIDDeviceGetService(d),&registry_id)!=KERN_SUCCESS || !registry_id)return 3;
 IOReturn ret=IOHIDDeviceOpen(d,kIOHIDOptionsTypeNone);
 if(ret){fprintf(stderr,"shared open failed: 0x%x\n",ret);return 2;}
 IOHIDDeviceRegisterInputReportCallback(d,in,sizeof(in),cb,NULL);
 IOHIDDeviceScheduleWithRunLoop(d,CFRunLoopGetCurrent(),kCFRunLoopDefaultMode); return 0;
}
static uint8_t slot=0;
static uint8_t planned[2][255];
static int has_plan, armed, round_count, step;
int load_plan(const uint8_t *old, const uint8_t *candidate, int n) {
 if(has_plan || n!=255)return -1;
 const uint8_t left[4]={0x80,1,0,1},right[4]={0x80,1,0,2};
 if(memcmp(candidate+32,left,4)||memcmp(candidate+36,right,4))return -2;
 for(int i=0;i<253;i++)if(!((i>=32&&i<56)||(i>=96&&i<120))&&old[i]!=candidate[i])return -3;
 memcpy(planned[0],candidate,255);memcpy(planned[1],old,255);has_plan=1;return 0;
}
int arm_profile(int which) {
 if(!has_plan||armed||which!=round_count||which<0||which>1)return -1;
 armed=1;step=0;return 0;
}
int write_progress(void){return step;}

static uint8_t index_fw,index_name,index_mem,index_bat,pending_index;static uint16_t pending_feature;
int query(const uint8_t *buf,int n) {
 if(n!=20||buf[0]!=0x11||buf[1]!=1||(buf[3]&15)!=11)return -1;
 uint8_t idx=buf[2],fn=buf[3]>>4; if((idx!=0 || fn!=1) && buf[1]!=slot)return -3;int f=buf[4]*256+buf[5];int ok=0;
 if(idx==0 && fn==1 && buf[4]==0 && buf[5]==0 && buf[6]==0x5a)ok=1;
 if(idx==0 && fn==0 && (f==3||f==5||f==0x8100||f==0x1000)){ok=1;pending_index=1;pending_feature=f;}
 if(idx && ((idx==index_fw && fn==0)||(idx==index_name&&(fn==0||fn==1))||(idx==index_bat&&fn==0))) ok=1;
 if(idx && idx==index_mem &&(fn==0||fn==2||fn==4||(fn==5&&(f<=5||f==0x101)))) ok=1;
 if(idx&&idx==index_mem&&armed){
 if(fn==6&&step==0){
   const uint8_t begin[16]={0,1,0,0,0,255}; if(!memcmp(buf+4,begin,16)){ok=1;step++;}
 }else if(fn==7&&step>=1&&step<=16){
   uint8_t expected[16]={0};int off=(step-1)*16,n=255-off;if(n>16)n=16;
   memcpy(expected,planned[round_count]+off,n);
   if(!memcmp(expected,buf+4,16)){ok=1;step++;}
 }else if(fn==8&&step==17){
   const uint8_t end[16]={0}; if(!memcmp(buf+4,end,16)){ok=1;step++;armed=0;round_count++;}
 }
}
if(!ok){fprintf(stderr,"rejected out-of-scope report %x/%x\n",idx,fn);return -2;}
 plen=0; return IOHIDDeviceSetReport(d,kIOHIDReportTypeOutput,0x11,buf,n);
}
int answer(uint8_t *dst,int timeout){
 CFAbsoluteTime end=CFAbsoluteTimeGetCurrent()+timeout/1000.0;
 while(!plen && CFAbsoluteTimeGetCurrent()<end)CFRunLoopRunInMode(kCFRunLoopDefaultMode,0.003,true);
 int n=plen;if(n){
  if(n>=7 && packet[2]==0 && packet[3]==0x1b && packet[6]==0x5a)slot=packet[1];
  if(pending_index && packet[1]==slot && packet[2]==0 && packet[3]==0xb && n>=5){
   switch(pending_feature){case 3:index_fw=packet[4];break;case 5:index_name=packet[4];break;case 0x8100:index_mem=packet[4];break;case 0x1000:index_bat=packet[4];break;} pending_index=0;
  }
  memcpy(dst,packet,n);plen=0;
 }return n;
}
void shut(void){if(d){IOHIDDeviceUnscheduleFromRunLoop(d,CFRunLoopGetCurrent(),kCFRunLoopDefaultMode);IOHIDDeviceClose(d,0);CFRelease(d);d=NULL;}if(m){CFRelease(m);m=NULL;}slot=0;has_plan=armed=round_count=step=0;index_fw=index_name=index_mem=index_bat=pending_index=0;pending_feature=0;plen=0;registry_id=0;memset(planned,0,sizeof(planned));}

/*! Independent, fail-closed G304 board-profile model and transaction engine.
 * Device implementations must return Ok from write_profile only after an acknowledged
 * write-end. Any error is treated as uncertain, and never retried automatically.
 */
use serde::{Deserialize, Serialize, de::{self, MapAccess, Visitor}};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

type R<T> = Result<T, String>;
pub const TARGETS: [&str; 12] = ["left", "right", "middle", "back", "forward", "dpi",
    "g+left", "g+right", "g+middle", "g+back", "g+forward", "g+dpi"];
const UNSET: [u8;4]=[255;4];
const LEFT: [u8;4]=[0x80,1,0,1];
const RIGHT: [u8;4]=[0x80,1,0,2];
const GSHIFT: [u8;4]=[0x90,0x0b,0,0];
const OFF: [u8;4]=[0x80,0,255,255];
const MOUSE: [(&str,u8);5]=[("left",1),("right",2),("middle",4),("back",8),("forward",16)];
const FUNCS: [(&str,u8);14]=[("tilt-left",1),("tilt-right",2),("dpi-up",3),("dpi-down",4),
    ("dpi-cycle",5),("dpi-default",6),("dpi-shift",7),("profile-next",8),
    ("profile-prev",9),("profile-cycle",10),("g-shift",11),("battery",12),
    ("scroll-down",16),("scroll-up",17)];
const MEDIA: [(&str,u16);9]=[("play-pause",0xcd),("next-track",0xb5),("prev-track",0xb6),
    ("mute",0xe2),("volume-up",0xe9),("volume-down",0xea),("stop",0xb7),
    ("brightness-up",0x6f),("brightness-down",0x70)];
const MODS: [(&str,u8);8]=[("ctrl",1),("shift",2),("alt",4),("win",8),
    ("rctrl",16),("rshift",32),("ralt",64),("rwin",128)];
const SPECIAL_KEYS: [(&str,u8);32]=[("0",0x27),("enter",0x28),("esc",0x29),("backspace",0x2a),
    ("tab",0x2b),("space",0x2c),("-",0x2d),("=",0x2e),("[",0x2f),("]",0x30),("\\",0x31),
    (";",0x33),("'",0x34),("`",0x35),(",",0x36),(".",0x37),("/",0x38),("capslock",0x39),
    ("printscreen",0x46),("scrolllock",0x47),("pause",0x48),("insert",0x49),("home",0x4a),
    ("pageup",0x4b),("delete",0x4c),("end",0x4d),("pagedown",0x4e),("right",0x4f),
    ("left",0x50),("down",0x51),("up",0x52),("numlock",0x53)];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub info: Vec<u8>,
    pub directory: Vec<u8>,
    pub profile: Vec<u8>,
    pub macros: BTreeMap<u16, Vec<u8>>,
    pub mode: u8,
    pub current_sector: u16,
    pub identity: String,
    pub battery: Option<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Preset {
    pub name: String,
    #[serde(deserialize_with="unique_map")]
    pub bindings: BTreeMap<String, String>,
    #[serde(deserialize_with="unique_map")]
    pub macro_hashes: BTreeMap<String, String>,
}
fn unique_map<'de,D:serde::Deserializer<'de>>(deserializer:D) -> Result<BTreeMap<String,String>,D::Error>{
    struct V;
    impl<'de> Visitor<'de> for V {
        type Value=BTreeMap<String,String>;
        fn expecting(&self,f:&mut fmt::Formatter<'_>)->fmt::Result {f.write_str("a string map with unique keys")}
        fn visit_map<M:MapAccess<'de>>(self,mut m:M)->Result<Self::Value,M::Error>{
            let mut out=BTreeMap::new();
            while let Some((k,v))=m.next_entry::<String,String>()?{
                if out.insert(k.clone(),v).is_some(){return Err(de::Error::custom(format!("duplicate key {k}")));}
            }
            Ok(out)
        }
    }
    deserializer.deserialize_map(V)
}
#[derive(Clone,Debug)]
pub struct Plan {
    pub before: Snapshot,
    pub candidate: Vec<u8>,
    pub changes: Vec<String>,
    pub preset: Preset,
}

pub trait Device {
    fn snapshot(&mut self)->R<Snapshot>;
    fn write_profile(&mut self,old:&[u8],new:&[u8],rollback:bool)->R<()>;
}

fn require(cond:bool,msg:impl Into<String>)->R<()>{
    if cond {Ok(())} else {Err(msg.into())}
}
fn ioerr(e:std::io::Error)->String { e.to_string() }
pub fn sha(data:&[u8])->String {hex::encode(Sha256::digest(data))}
pub fn crc16(data:&[u8])->u16{
    let mut crc=0xffffu16;
    for b in data {
        crc ^= (*b as u16)<<8;
        for _ in 0..8 {crc=if crc&0x8000!=0 {(crc<<1)^0x1021} else {crc<<1};}
    }
    crc
}
pub fn crc_ok(data:&[u8])->bool{
    data.len()>=2 && crc16(&data[..data.len()-2])==u16::from_be_bytes([data[data.len()-2],data[data.len()-1]])
}
pub fn with_crc(mut data:Vec<u8>)->Vec<u8>{
    if data.len()>=2 {
        let n=data.len()-2;
        let c=crc16(&data[..n]).to_be_bytes();
        data[n..].copy_from_slice(&c);
    }
    data
}
fn canonical_dir()->Vec<u8>{
    let mut d=vec![255;255];
    d[..4].copy_from_slice(&[0,1,1,0]);
    d[6]=0;d[7]=0;
    with_crc(d)
}
fn key_code(s:&str)->Option<u8>{
    let b=s.as_bytes();
    if b.len()==1 {
        if b[0].is_ascii_lowercase(){return Some(b[0]-b'a'+4);}
        if (b'1'..=b'9').contains(&b[0]){return Some(b[0]-b'1'+0x1e);}
    }
    if let Some(n)=s.strip_prefix('f').and_then(|x|x.parse::<u8>().ok()){
        if (1..=12).contains(&n){return Some(0x3a+n-1);}
        if (13..=24).contains(&n){return Some(0x68+n-13);}
    }
    SPECIAL_KEYS.iter().find(|(k,_)|*k==s).map(|(_,v)|*v)
}
fn key_name(c:u8)->Option<String>{
    if (4..=29).contains(&c){return Some(((b'a'+c-4) as char).to_string());}
    if (0x1e..=0x26).contains(&c){return Some(((b'1'+c-0x1e) as char).to_string());}
    if (0x3a..=0x45).contains(&c){return Some(format!("f{}",c-0x3a+1));}
    if (0x68..=0x73).contains(&c){return Some(format!("f{}",c-0x68+13));}
    SPECIAL_KEYS.iter().find(|(_,v)|*v==c).map(|(k,_)|k.to_string())
}
fn aliases(s:&str)->&str{
    match s{
        "control"=>"ctrl","escape"=>"esc","return"=>"enter","del"=>"delete","pgup"=>"pageup",
        "pgdn"=>"pagedown","windows"|"cmd"|"command"|"super"|"meta"=>"win",
        "prtsc"=>"printscreen","option"=>"alt","caps"=>"capslock","bs"=>"backspace",
        _=>s,
    }
}
fn parse_keys(s:&str)->R<[u8;4]>{
    let clean=s.replace(' ',"");
    let mut mods=0u8;let mut key=0u8;
    for part in clean.split('+').filter(|x|!x.is_empty()){
        let p=aliases(part);
        if let Some((_,bit))=MODS.iter().find(|(k,_)|*k==p){mods|=*bit;}
        else if let Some(c)=key_code(p){
            require(key==0,"一个绑定最多允许一个普通键。")?;
            key=c;
        } else {return Err(format!("未识别按键 {p}"));}
    }
    require(mods!=0||key!=0,"没有有效按键。")?;
    Ok([0x80,2,mods,key])
}
fn macro_sector(raw:&[u8])->R<u16>{
    require(raw.len()==4 && raw[0]==0,"无效宏记录")?;
    let s=raw[1] as u16;
    require((2..=5).contains(&s) && u16::from_be_bytes([raw[2],raw[3]])<255,"宏扇区或偏移越界。")?;
    Ok(s)
}
fn lower_hex(s:&str,n:usize)->bool {
    s.len()==n && s.bytes().all(|x|x.is_ascii_digit()||(b'a'..=b'f').contains(&x))
}
pub fn encode_action(text:&str)->R<[u8;4]>{
    let lower=text.trim().to_ascii_lowercase();
    let t=lower.as_str();
    if t=="default"{return Err("不允许隐式写出厂默认值。".into());}
    match t {
        "off"|"disabled"|"none"=>return Ok(OFF),
        "unset"=>return Ok(UNSET),
        "g-shift"|"gshift"=>return Ok(GSHIFT),
        _=>{}
    }
    if let Some((typ,arg))=t.split_once(':'){
        match typ {
            "macro"=>{
                require(lower_hex(arg,8) && text==lower,"宏引用须为八位小写十六进制。")?;
                let raw:[u8;4]=hex::decode(arg).map_err(|e|e.to_string())?.try_into().map_err(|_|"宏记录长度不符")?;
                macro_sector(&raw)?;
                return Ok(raw);
            }
            "mouse"=>if let Some((_,v))=MOUSE.iter().find(|(k,_)|*k==arg){return Ok([0x80,1,0,*v]);},
            "key"=>return parse_keys(arg),
            "media"=>if let Some((_,v))=MEDIA.iter().find(|(k,_)|*k==arg){let [a,b]=v.to_be_bytes();return Ok([0x80,3,a,b]);},
            "func"|"function"=> if let Some((_,v))=FUNCS.iter().find(|(k,_)|*k==arg){return Ok([0x90,*v,0,0]);},
            _=>{}
        }
        return Err(format!("未识别的绑定 {text}"));
    }
    parse_keys(t)
}
fn action(rec:&[u8])->R<String>{
    require(rec.len()==4,"按键记录长度无效。")?;
    if rec==UNSET{return Ok("unset".into());}
    if rec==GSHIFT{return Ok("g-shift".into());}
    if rec==OFF{return Ok("off".into());}
    if rec[0]==0{macro_sector(rec)?;return Ok(format!("macro:{}",hex::encode(rec)));}
    if rec[..2]==[0x80,1] && rec[2]==0 {
        if let Some((k,_))=MOUSE.iter().find(|(_,v)|*v==rec[3]){return Ok(format!("mouse:{k}"));}
    }
    if rec[..2]==[0x80,2] {
        let mut parts=MODS.iter().filter(|(_,v)|rec[2]&*v!=0).map(|(k,_)|k.to_string()).collect::<Vec<_>>();
        if rec[3]!=0 {parts.push(key_name(rec[3]).ok_or("未知键盘键码")?);}
        let s=parts.join("+");
        if encode_action(&s).ok().as_ref().map(|x|x.as_slice())==Some(rec){return Ok(s);}
    }
    if rec[..2]==[0x80,3]{
        let id=u16::from_be_bytes([rec[2],rec[3]]);
        if let Some((k,_))=MEDIA.iter().find(|(_,v)|*v==id){return Ok(format!("media:{k}"));}
    }
    if rec[0]==0x90 && rec[2..]==[0,0]{
        if let Some((k,_))=FUNCS.iter().find(|(_,v)|*v==rec[1]){return Ok(format!("func:{k}"));}
    }
    Err(format!("未知或不可无损识别的记录 {}",hex::encode(rec)))
}
pub fn decode_record(rec:&[u8])->String{
    action(rec).unwrap_or_else(|_|format!("unknown:{}",hex::encode(rec)))
}
fn offset(idx:usize)->usize{
    if idx<6 {0x20+idx*4} else {0x60+(idx-6)*4}
}
fn record(profile:&[u8],idx:usize)->&[u8]{
    let at=offset(idx);&profile[at..at+4]
}
fn validate_preset(p:&Preset)->R<()>{
    require((1..=100).contains(&p.name.chars().count())&&p.name.trim()==p.name
            &&p.name.chars().all(|c|!c.is_control()),"预设名须为1–100字符，不能含控制字符或首尾空白。")?;
    require((1..=12).contains(&p.bindings.len())&&p.macro_hashes.len()<=4,"预设绑定数量或宏摘要数量异常。")?;
    for (k,v) in &p.macro_hashes {
        require(lower_hex(k,4)&&lower_hex(v,64)&&u16::from_str_radix(k,16).ok().is_some_and(|x|(2..=5).contains(&x)),
            "宏摘要格式错误。")?;
    }
    let mut used=BTreeSet::new();
    for (target,val) in &p.bindings{
        require(TARGETS.contains(&target.as_str()) && (1..=128).contains(&val.len())
            &&val.trim()==val && val.bytes().all(|x|(32..127).contains(&x)),format!("非法预设绑定 {target}"))?;
        let raw=encode_action(val)?;
        if raw[0]==0{
            let k=format!("{:04x}",macro_sector(&raw)?);
            require(p.macro_hashes.contains_key(&k),"宏引用缺少匹配摘要。")?;
            used.insert(k);
        }
        require(target.starts_with("g+")||raw!=UNSET,"普通层不允许 unset。")?;
    }
    require(used==p.macro_hashes.keys().cloned().collect(),"宏摘要包含未引用扇区。")
}
pub fn read_preset(path:&Path)->R<Preset>{
    let mut r=File::open(path).map_err(ioerr)?.take(65537);
    let mut data=Vec::new();r.read_to_end(&mut data).map_err(ioerr)?;
    require(data.len()<=65536,"预设文件大于64KiB。")?;
    let p:Preset=serde_json::from_slice(&data).map_err(|e|e.to_string())?;
    validate_preset(&p)?;Ok(p)
}
fn exclusive_file(path:&Path,data:&[u8])->R<()>{
    let mut opts=OpenOptions::new();opts.write(true).create_new(true);
    #[cfg(unix)]{
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f=opts.open(path).map_err(ioerr)?;
    f.write_all(data).map_err(ioerr)?;
    f.sync_all().map_err(ioerr)?;
    drop(f);
    require(fs::read(path).map_err(ioerr)?==data,format!("文件回读不一致 {}",path.display()))
}
pub fn save_preset(path:&Path,p:&Preset)->R<()>{
    validate_preset(p)?;
    if let Some(parent)=path.parent().filter(|x|!x.as_os_str().is_empty()){fs::create_dir_all(parent).map_err(ioerr)?;}
    let mut data=serde_json::to_vec_pretty(p).map_err(|e|e.to_string())?;
    data.push(b'\n');exclusive_file(path,&data)
}
fn validate_snapshot(s:&Snapshot,require_crc:bool)->R<()>{
    require(!s.identity.trim().is_empty(),"设备身份缺失。")?;
    require(s.info.len()>=10,"设备参数截断。")?;
    let i=&s.info;
    require(i[0]==1&&i[1]==3&&i[3]==1&&i[5]==6&&i[6]==6&&u16::from_be_bytes([i[7],i[8]])==255&&(i[9]&3)==2,"设备布局不符 G304 验证范围。")?;
    require(s.mode==1&&s.current_sector==1,"仅操作板载模式当前扇区 0x0001。")?;
    require(s.directory==canonical_dir(),"配置目录不是验证过的单配置标准目录。")?;
    require(s.profile.len()==255 && (!require_crc||crc_ok(&s.profile)),"配置长度或 CRC 无效。")?;
    require(s.macros.iter().all(|(k,v)|(2..=5).contains(k)&&v.len()==255),"宏扇区读取无效。")
}
fn battery(s:&Snapshot)->R<()>{
    require(s.battery.is_some_and(|n|(20..=100).contains(&n)),"写入要求有效电量至少20%。")
}
fn validate_refs(s:&Snapshot,profile:&[u8])->R<()>{
    for i in 0..12 {
        let raw=record(profile,i);action(raw)?;
        if raw[0]==0{
            let sec=macro_sector(raw)?;
            require(s.macros.contains_key(&sec),format!("{} 缺少宏扇区 {:04x}",TARGETS[i],sec))?;
        }
    }
    Ok(())
}
fn simple_macro(raw:&[u8],data:&[u8])->R<()>{
    let mut at=u16::from_be_bytes([raw[2],raw[3]]) as usize;
    let mut held=BTreeSet::new();let mut events=0;
    while at<data.len(){
        let op=data[at];
        if op==0xff {return require(events>0&&held.is_empty(),"宏为空或按键未释放，不允许新增引用。");}
        require(matches!(op,0x40|0x43|0x44)&&at+3<=data.len(),"宏包含未知/未验证指令或截断数据。")?;
        if op!=0x40 {
            let event=(data[at+1],data[at+2]);
            require(event!=(0,0),"空宏按键")?;
            if op==0x43{require(held.insert(event),"宏重复按下")?;}
            else {require(held.remove(&event),"无对应按下的宏释放")?;}
            events+=1;
        }
        at+=3;
    }
    Err("宏缺少结束标记".into())
}
pub fn capture(name:&str,s:&Snapshot)->R<Preset>{
    validate_snapshot(s,true)?;validate_refs(s,&s.profile)?;
    let mut p=Preset{name:name.into(),bindings:BTreeMap::new(),macro_hashes:BTreeMap::new()};
    for i in 0..12 {
        let raw=record(&s.profile,i);
        p.bindings.insert(TARGETS[i].to_string(),action(raw)?);
        if raw[0]==0{
            let sec=macro_sector(raw)?;
            p.macro_hashes.insert(format!("{sec:04x}"),sha(&s.macros[&sec]));
        }
    }
    validate_preset(&p)?;Ok(p)
}
fn safe_candidate(p:&[u8])->R<()>{
    require(record(p,0)==LEFT&&record(p,1)==RIGHT,"必须保留普通层物理左键和右键点击。")?;
    require((0..6).all(|i|record(p,i)!=UNSET),"普通层不能 unset。")?;
    let active=(0..6).filter(|i|record(p,*i)==GSHIFT).collect::<Vec<_>>();
    require(active.len()<=1,"只能有一个 G-Shift 键。")?;
    if let Some(&gi)=active.first(){
        require(record(p,6)==LEFT&&record(p,7)==RIGHT,"G-Shift 层必须保留左右键点击。")?;
        require(record(p,gi+6)==GSHIFT&&(0..6).filter(|i|*i!=gi).all(|i|record(p,i+6)!=GSHIFT&&record(p,i+6)!=UNSET),"G-Shift 组合层异常。")?;
    } else {
        require((6..12).all(|i|record(p,i)!=GSHIFT),"无 G-Shift 键时组合层不能保存 G-Shift。")?;
    }
    Ok(())
}
fn allowed_diff(old:&[u8],new:&[u8])->bool{
    old.len()==255&&new.len()==255&&old.iter().zip(new).enumerate()
        .all(|(i,(a,b))|a==b||(0x20..0x38).contains(&i)||(0x60..0x78).contains(&i)||i>=253)
}
pub fn plan(s:&Snapshot,p:&Preset)->R<Plan>{
    validate_snapshot(s,true)?;validate_refs(s,&s.profile)?;validate_preset(p)?;
    let mut candidate=s.profile.clone();
    for (target,val) in &p.bindings{
        let idx=TARGETS.iter().position(|v|*v==target.as_str()).ok_or("未知目标")?;
        let raw=encode_action(val)?;
        if raw[0]==0{
            let sec=macro_sector(&raw)?;
            let k=format!("{sec:04x}");
            let data=s.macros.get(&sec).ok_or("缺少完整宏扇区")?;
            require(p.macro_hashes.get(&k)==Some(&sha(data)),"宏摘要与设备实际扇区不匹配。")?;
        }
        let at=offset(idx);candidate[at..at+4].copy_from_slice(&raw);
    }
    let active=(0..6).filter(|i|record(&candidate,*i)==GSHIFT).collect::<Vec<_>>();
    require(active.len()<=1,"只能有一个 G-Shift 键。")?;
    if let Some(&gi)=active.first(){
        for i in 0..6{
            let at=offset(i+6);
            if i==gi{candidate[at..at+4].copy_from_slice(&GSHIFT);}
            else if record(&candidate,i+6)==UNSET{
                let mut rec=[0;4];rec.copy_from_slice(record(&candidate,i));
                candidate[at..at+4].copy_from_slice(&rec);
            }
        }
    }
    candidate=with_crc(candidate);
    validate_refs(s,&candidate)?;
    for idx in 0..12{
        let rec=record(&candidate,idx);
        if rec[0]==0 && rec!=record(&s.profile,idx){
            let sec=macro_sector(rec)?;simple_macro(rec,&s.macros[&sec])?;
        }
    }
    safe_candidate(&candidate)?;
    require(allowed_diff(&s.profile,&candidate),"禁止更改按键和CRC之外的字段。")?;
    let changes=(0..12).filter_map(|idx|{
        let old=record(&s.profile,idx);let new=record(&candidate,idx);
        (old!=new).then(||format!("{}: {} → {} [{} → {}]",TARGETS[idx],decode_record(old),decode_record(new),hex::encode(old),hex::encode(new)))
    }).collect();
    Ok(Plan{before:s.clone(),candidate,changes,preset:p.clone()})
}
fn same_metadata(a:&Snapshot,b:&Snapshot)->bool {
    a.identity==b.identity&&a.info==b.info&&a.directory==b.directory&&a.macros==b.macros
        &&a.mode==b.mode&&a.current_sector==b.current_sector
}
fn observe(device:&mut dyn Device,base:&Snapshot,require_crc:bool)->R<Snapshot>{
    let a=device.snapshot()?;
    let b=device.snapshot()?;
    for s in [&a,&b] {
        validate_snapshot(s,require_crc)?;battery(s)?;
        require(same_metadata(base,s),"设备身份/模式/目录/宏已变化，停止。")?;
    }
    require(a.profile==b.profile,"两次独立回读不一致。")?;
    Ok(b)
}
fn sync_dir(p:&Path)->R<()>{
    #[cfg(unix)] {File::open(p).and_then(|f|f.sync_all()).map_err(ioerr)?;}
    #[cfg(not(unix))] {let _=p;}
    Ok(())
}
static COUNTER:AtomicU64=AtomicU64::new(0);
fn backup(root:&Path,s:&Snapshot,candidate:&[u8])->R<PathBuf>{
    fs::create_dir_all(root).map_err(ioerr)?;
    require(!root.symlink_metadata().map_err(ioerr)?.file_type().is_symlink(),"备份根目录不能是符号链接。")?;
    let t=SystemTime::now().duration_since(UNIX_EPOCH).map_err(|e|e.to_string())?.as_nanos();
    let out=root.join(format!("{t}-{}-{}",std::process::id(),COUNTER.fetch_add(1,Ordering::Relaxed)));
    #[cfg(unix)]{
        use std::os::unix::fs::DirBuilderExt;
        let mut d=fs::DirBuilder::new();d.mode(0o700);d.create(&out).map_err(ioerr)?;
    }
    #[cfg(not(unix))] {fs::create_dir(&out).map_err(ioerr)?;}
    let mut payload:BTreeMap<String,&[u8]>=BTreeMap::new();
    payload.insert("directory-0000.bin".into(),&s.directory);
    payload.insert("profile-0001-original.bin".into(),&s.profile);
    payload.insert("profile-0001-candidate.bin".into(),candidate);
    for (sec,data) in &s.macros{payload.insert(format!("macro-{sec:04x}.bin"),data);}
    let mut hashes=BTreeMap::new();
    for (name,data) in payload {
        exclusive_file(&out.join(&name),data)?;
        hashes.insert(name,sha(data));
    }
    let manifest=serde_json::json!({"schema":1,"identity":s.identity,"info":hex::encode(&s.info),
        "mode":s.mode,"current_sector":s.current_sector,"battery":s.battery,"hashes":hashes,
        "directory_crc_ok":true,"profile_crc_ok":true,"write_scope":"profile 0x0001 only"});
    exclusive_file(&out.join("manifest.json"),&serde_json::to_vec_pretty(&manifest).map_err(|e|e.to_string())?)?;
    sync_dir(&out)?;sync_dir(root)?;
    Ok(out)
}
fn report(out:&Path,status:&str,note:&str){
    // Reporting failure cannot cause an additional device write.
    let obj=serde_json::json!({"result":status,"note":note});
    if let Ok(data)=serde_json::to_vec_pretty(&obj){
        let _=exclusive_file(&out.join("result.json"),&data);
        let _=sync_dir(out);
    }
}
pub fn commit(device:&mut dyn Device,p:&Plan,backup_root:&Path)->R<String>{
    let rebuilt=plan(&p.before,&p.preset)?;
    require(rebuilt.candidate==p.candidate&&rebuilt.changes==p.changes,"预览完整性复算失败。")?;
    let first=observe(device,&p.before,true)?;
    require(first.profile==p.before.profile,"设备配置变化，须重新预览。")?;
    if p.candidate==p.before.profile{return Ok("配置一致；没有执行写入。".into());}
    let out=backup(backup_root,&first,&p.candidate)?;
    let final_read=observe(device,&p.before,true)?;
    require(final_read.profile==p.before.profile,format!("备份后配置变化，停止。备份 {}",out.display()))?;
    if let Err(err)=device.write_profile(&p.before.profile,&p.candidate,false){
        report(&out,"UNCERTAIN",&err);
        return Err(format!("写入结束未确认，禁止盲目重试或恢复。{err}；备份 {}",out.display()));
    }
    // Only acknowledged write-end may reach recovery.
    let observed=match observe(device,&p.before,false){
        Ok(s)=>s,
        Err(err)=>{
            report(&out,"UNVERIFIED",&err);
            return Err(format!("写入已确认但无法安全回读，停止。{err}；备份 {}",out.display()));
        }
    };
    if observed.profile==p.candidate&&crc_ok(&observed.profile){
        report(&out,"PASS",&sha(&observed.profile));
        return Ok(format!("写入校验通过，两次完整回读一致，CRC 正常。备份 {}；实际按键效果请自行确认。",out.display()));
    }
    if observed.profile==p.before.profile{
        report(&out,"NOT_APPLIED",&sha(&observed.profile));
        return Err(format!("两次回读为原配置，没有应用；不重试。备份 {}",out.display()));
    }
    let recovered=(||->R<()>{
        device.write_profile(&observed.profile,&p.before.profile,true)?;
        let after=observe(device,&p.before,true)?;
        require(after.profile==p.before.profile,"恢复回读与原配置不一致。")
    })();
    match recovered{
        Ok(())=>{
            report(&out,"ROLLED_BACK",&sha(&p.before.profile));
            Err(format!("写入结果异常，已单次精确恢复并两次回读原配置。备份 {}",out.display()))
        }
        Err(err)=>{
            report(&out,"ROLLBACK_UNVERIFIED",&err);
            Err(format!("单次恢复无法确认，停止。{err}；备份 {}",out.display()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state()->Snapshot{
        let f:serde_json::Value=serde_json::from_str(include_str!("../fixtures/fictional-fixture.json")).unwrap();
        let bytes=|k:&str|hex::decode(f[k].as_str().unwrap()).unwrap();
        let mut profile=bytes("profile");
        let actions=["mouse:left","mouse:right","g-shift","f8","shift+tab","ctrl",
                     "mouse:left","mouse:right","g-shift","f9","f10","ctrl"];
        for (i,a) in actions.iter().enumerate(){
            let at=offset(i);profile[at..at+4].copy_from_slice(&encode_action(a).unwrap());
        }
        let mut mac=hex::decode("4302e140002843002b40002844002b4000284402e1ff").unwrap();
        mac.resize(255,255);
        Snapshot{info:bytes("info"),directory:bytes("directory"),profile:with_crc(profile),
            macros:BTreeMap::from([(2,mac)]),mode:1,current_sector:1,identity:"fixture-device".into(),battery:Some(75)}
    }
    fn preset(action:&str)->Preset{
        Preset{name:"test".into(),bindings:BTreeMap::from([("forward".into(),action.into())]),macro_hashes:BTreeMap::new()}
    }
    fn macro_preset(s:&Snapshot,action:&str)->Preset{
        Preset{macro_hashes:BTreeMap::from([("0002".into(),sha(&s.macros[&2]))]),..preset(action)}
    }
    struct Fake{state:Snapshot,writes:Vec<bool>,reads:usize,fault:&'static str}
    impl Device for Fake {
        fn snapshot(&mut self)->R<Snapshot>{
            self.reads+=1;
            if self.fault=="race"&&self.reads==3 {
                self.state.profile[0]=7;self.state.profile=with_crc(self.state.profile.clone());
            }
            if !self.writes.is_empty(){
                if self.fault=="read_after"{return Err("Disconnected".into());}
                if self.fault=="changed_meta"{self.state.macros.insert(2,vec![0;255]);}
            }
            Ok(self.state.clone())
        }
        fn write_profile(&mut self,old:&[u8],new:&[u8],rollback:bool)->R<()>{
            assert_eq!(self.state.profile,old);
            self.writes.push(rollback);
            if self.fault=="uncertain"{return Err("no end ACK".into());}
            if self.fault=="old"{return Ok(());}
            self.state.profile=new.to_vec();
            if (self.fault=="corrupt"||self.fault=="bad_rollback")&&!rollback{self.state.profile[254]^=1;}
            if self.fault=="bad_rollback"&&rollback{return Err("rollback ACK missing".into());}
            Ok(())
        }
    }
    fn fake(s:Snapshot,fault:&'static str)->Fake{
        Fake{state:s,writes:vec![],reads:0,fault}
    }
    struct Temp(PathBuf);
    impl Temp{
        fn new()->Self {
            let p=std::env::temp_dir().join(format!("g304-engine-test-{}-{}",std::process::id(),COUNTER.fetch_add(1,Ordering::Relaxed)));
            fs::create_dir(&p).unwrap();Self(p)
        }
    }
    impl Drop for Temp{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
    #[test]
    fn encode_and_crc(){
        assert_eq!(encode_action("shift+tab").unwrap(),[0x80,2,2,0x2b]);
        assert_eq!(encode_action("cmd+shift+tab").unwrap(),[0x80,2,10,0x2b]);
        assert_eq!(decode_record(&[0x80,2,128,0]),"rwin");
        assert!(encode_action("a+b").is_err());
        assert_eq!(crc16(b"123456789"),0x29b1);
        assert!(crc_ok(&state().profile));
    }
    #[test]
    fn capture_exact_noop(){
        let s=state();
        let p=capture("captured",&s).unwrap();
        assert_eq!(p.bindings.len(),12);
        let q=plan(&s,&p).unwrap();
        assert_eq!(q.candidate,s.profile);assert!(q.changes.is_empty());
    }
    #[test]
    fn macro_sha_and_finite_check(){
        let s=state();
        let p=macro_preset(&s,"macro:00020000");
        let q=plan(&s,&p).unwrap();
        assert_eq!(record(&q.candidate,4),[0,2,0,0]);assert!(crc_ok(&q.candidate));
        assert_eq!(record(&q.candidate,10),record(&s.profile,10));
        let mut changed=s.clone();changed.macros.insert(2,vec![0;255]);
        assert!(plan(&changed,&p).is_err());
        assert!(plan(&changed,&macro_preset(&changed,"macro:00020000")).is_err());
        assert!(plan(&s,&macro_preset(&s,"macro:00020015")).is_err());
    }
    #[test]
    fn protected_keys_and_gshift(){
        let s=state();
        for name in ["left","right","g+left","g+right"]{
            let p=Preset{name:"unsafe".into(),bindings:BTreeMap::from([(name.into(),"off".into())]),macro_hashes:BTreeMap::new()};
            assert!(plan(&s,&p).is_err(),"{name}");
        }
        let p=Preset{name:"unsafe".into(),bindings:BTreeMap::from([("dpi".into(),"g-shift".into())]),macro_hashes:BTreeMap::new()};
        assert!(plan(&s,&p).is_err());
    }
    #[test]
    fn only_allowed_change(){
        let s=state();let q=plan(&s,&preset("f11")).unwrap();
        assert!(allowed_diff(&s.profile,&q.candidate));
        assert_eq!(&s.profile[..0x20],&q.candidate[..0x20]);
        assert_eq!(&s.profile[0x38..0x60],&q.candidate[0x38..0x60]);
        assert_eq!(&s.profile[0x78..253],&q.candidate[0x78..253]);
        assert!(crc_ok(&q.candidate));
    }
    #[test]
    fn preset_json_exclusive_and_duplicates(){
        let t=Temp::new();let path=t.0.join("p.json");let p=preset("f11");
        save_preset(&path,&p).unwrap();
        assert_eq!(read_preset(&path).unwrap(),p);
        assert!(save_preset(&path,&p).is_err());
        fs::write(&path,br#"{"name":"a","bindings":{"forward":"f11","forward":"tab"},"macro_hashes":{}}"#).unwrap();
        assert!(read_preset(&path).is_err());
        fs::write(&path,br#"{"name":"a","name":"b","bindings":{"forward":"f11"},"macro_hashes":{}}"#).unwrap();
        assert!(read_preset(&path).is_err());
    }
    #[test]
    fn successful_backup_and_write(){
        let t=Temp::new();let s=state();let p=plan(&s,&preset("f11")).unwrap();let mut d=fake(s.clone(),"");
        assert!(commit(&mut d,&p,&t.0).is_ok());
        assert_eq!(d.writes,[false]);assert_eq!(d.state.profile,p.candidate);assert!(d.reads>=6);
        let path=fs::read_dir(&t.0).unwrap().next().unwrap().unwrap().path();
        let m:serde_json::Value=serde_json::from_slice(&fs::read(path.join("manifest.json")).unwrap()).unwrap();
        for (k,v) in m["hashes"].as_object().unwrap(){
            assert_eq!(sha(&fs::read(path.join(k)).unwrap()),v.as_str().unwrap());
        }
        assert_eq!(fs::read(path.join("profile-0001-original.bin")).unwrap(),s.profile);
    }
    #[test]
    fn noop_and_stale_preflight(){
        let t=Temp::new();let s=state();let p=plan(&s,&preset("f11")).unwrap();
        let mut d=fake(s.clone(),"");
        assert!(commit(&mut d,&plan(&s,&capture("same",&s).unwrap()).unwrap(),&t.0).is_ok());
        assert!(d.writes.is_empty());
        let mut changed=s.clone();changed.profile=p.candidate.clone();
        for current in [changed, Snapshot{battery:Some(5),..s.clone()},Snapshot{battery:None,..s.clone()},
                 Snapshot{identity:"other".into(),..s.clone()},Snapshot{mode:2,..s.clone()}]{
            let mut d=fake(current,"");
            assert!(commit(&mut d,&p,&t.0).is_err());assert!(d.writes.is_empty());
        }
    }
    #[test]
    fn uncertain_and_unsafe_read_never_retry(){
        let s=state();let p=plan(&s,&preset("f11")).unwrap();
        for fault in ["uncertain","read_after","changed_meta","old"] {
            let t=Temp::new();let mut d=fake(s.clone(),fault);
            assert!(commit(&mut d,&p,&t.0).is_err(),"{fault}");assert_eq!(d.writes,[false]);
        }
    }
    #[test]
    fn single_recovery(){
        let t=Temp::new();let s=state();let p=plan(&s,&preset("f11")).unwrap();let mut d=fake(s.clone(),"corrupt");
        let msg=commit(&mut d,&p,&t.0).unwrap_err();
        assert!(msg.contains("已单次精确恢复"));assert_eq!(d.writes,[false,true]);assert_eq!(d.state.profile,s.profile);
    }
    #[test]
    fn recovery_failure_stops(){
        let t=Temp::new();let s=state();let p=plan(&s,&preset("f11")).unwrap();let mut d=fake(s,"bad_rollback");
        assert!(commit(&mut d,&p,&t.0).is_err());assert_eq!(d.writes,[false,true]);
    }
    #[test]
    fn no_write_if_plan_tampered_or_post_backup_race(){
        let t=Temp::new();let s=state();let p=plan(&s,&preset("f11")).unwrap();
        let mut d=fake(s.clone(),"");let mut altered=p.clone();altered.candidate=s.profile.clone();
        assert!(commit(&mut d,&altered,&t.0).is_err());assert!(d.writes.is_empty());
        let mut d=fake(s,"race");assert!(commit(&mut d,&p,&t.0).is_err());assert!(d.writes.is_empty());
    }
}

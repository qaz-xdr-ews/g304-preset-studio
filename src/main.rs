mod engine;
mod backend;
mod gui;

fn read_only() -> Result<(),String> {
    let mut d=backend::connect()?;
    let s=d.snapshot()?;
    println!("identity: {}\nmode/current: {}/{} battery: {:?}", s.identity,s.mode,s.current_sector,s.battery);
    println!("directory/profile CRC: {}/{}",engine::crc_ok(&s.directory),engine::crc_ok(&s.profile));
    println!("profile SHA256: {}",engine::sha(&s.profile));
    for (n,bytes) in &s.macros { println!("macro {:04x} SHA256: {}",n,engine::sha(bytes)); }
    for (name,at) in [("normal",32usize),("G-Shift",96usize)] {
        print!("{name}");
        for (i,key) in ["left","right","middle","back","forward","dpi"].iter().enumerate(){
            print!(" {}={}",key,engine::decode_record(&s.profile[at+i*4..at+i*4+4]));
        }
        println!();
    }
    for json in [include_str!("../presets/01-current-shift-tab.json"),include_str!("../presets/02-original-macro.json"),include_str!("../presets/03-example-navigation.json")] {
        let p:engine::Preset=serde_json::from_str(json).map_err(|e|e.to_string())?;
        let plan=engine::plan(&s,&p)?;
        println!("preview {}: {} changes; CRC {}",p.name,plan.changes.len(),engine::crc_ok(&plan.candidate));
    }
    println!("READ_ONLY PASS; no commit or write_profile invoked");
    Ok(())
}

fn offline_check()->Result<(),String>{
    let s=gui::demo_snapshot();
    for (raw,count) in [(include_str!("../presets/01-current-shift-tab.json"),0usize),
                        (include_str!("../presets/02-original-macro.json"),1),
                        (include_str!("../presets/03-example-navigation.json"),8)] {
        let p:engine::Preset=serde_json::from_str(raw).map_err(|e|e.to_string())?;
        let plan=engine::plan(&s,&p)?;
        if plan.changes.len()!=count || !engine::crc_ok(&plan.candidate){return Err(format!("{} unexpected candidate",p.name));}
        println!("{}: {} changed bindings, CRC pass",p.name,count);
    }
    println!("offline model PASS; no GUI/hardware");
    Ok(())
}

fn main() -> Result<(),Box<dyn std::error::Error>> {
    let arg=std::env::args().nth(1);
    match arg.as_deref() {
        Some("--read-only")=>std::thread::spawn(read_only).join().map_err(|_|"read worker panicked")?.map_err(|e|e.into()),
        Some("--check")=>offline_check().map_err(|e|e.into()),
        Some("--render-preview")=>{let p=std::env::args_os().nth(2).ok_or("missing preview output path")?;gui::render_preview(std::path::Path::new(&p)).map_err(|e|e.into())},
        Some("--demo")=>gui::run(true).map_err(|e|e.into()),
        Some("--smoke")=>gui::run_smoke().map_err(|e|e.into()),
        Some("--help")=>{println!("G304 Preset Studio\n--read-only real hardware read and previews only\n--check offline model\n--demo offline window, no hardware\n--smoke unfocused demo window auto-exit");Ok(())}
        Some(other)=>Err(format!("unknown option {other}").into()),
        None=>gui::run(false).map_err(|e|e.into())
    }
}

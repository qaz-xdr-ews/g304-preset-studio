fn main() {
 println!("cargo:rerun-if-changed=native/transport.c");
 if std::env::var("CARGO_CFG_TARGET_OS").as_deref()==Ok("macos") {
  cc::Build::new().file("native/transport.c").compile("g304_transport");
  println!("cargo:rustc-link-lib=framework=IOKit");
  println!("cargo:rustc-link-lib=framework=CoreFoundation");
 }
}

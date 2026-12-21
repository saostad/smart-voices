#[path = "prepare.rs"]
mod prepare;
fn main() {
    prepare::prepare("..");
    println!("cargo::rustc-check-cfg=cfg(dorna_mobile)");
    println!("cargo::rustc-cfg=dorna_mobile");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("android") {
        println!("cargo::rustc-link-arg=-Wl,-z,max-page-size=16384");
    }
}

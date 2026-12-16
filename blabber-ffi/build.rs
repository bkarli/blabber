fn main() {
    println!("cargo::rustc-check-cfg=cfg(ios_voice)");
    let ios = std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("ios");
    if ios || std::env::var_os("CARGO_FEATURE_IOS_VOICE").is_some() {
        println!("cargo::rustc-cfg=ios_voice");
    }
}

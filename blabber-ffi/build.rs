fn main() {
    println!("cargo::rustc-check-cfg=cfg(ios_voice)");
    // the native mobile voice bridge: iOS (AVAudioEngine) and Android (AudioRecord/AudioTrack)
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let mobile = os == "ios" || os == "android";
    if mobile || std::env::var_os("CARGO_FEATURE_IOS_VOICE").is_some() {
        println!("cargo::rustc-cfg=ios_voice");
    }
}

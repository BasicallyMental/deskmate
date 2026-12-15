//! Compiles the Slint UI and embeds the Windows resources (manifest, icon,
//! version info). Does nothing when building for other platforms.

fn main() {
    println!("cargo:rerun-if-changed=ui");
    println!("cargo:rerun-if-changed=res");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let config = slint_build::CompilerConfiguration::new().with_style("fluent".into());
    slint_build::compile_with_config("ui/app.slint", config).expect("Slint UI failed to compile");
    embed_resource::compile("res/deskmate.rc", embed_resource::NONE)
        .manifest_required()
        .expect("Windows resources failed to compile");
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../locales");
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rerun-if-changed=../assets/app.rc");
        println!("cargo:rerun-if-changed=../assets/icon.ico");
        embed_resource::compile(
            "../assets/app.rc",
            embed_resource::ParamsIncludeDirs(["../assets"]),
        )
        .manifest_optional()
        .unwrap();
    }
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // `rust_i18n::i18n!` reads the locale files at compile time in this crate,
    // so tell Cargo to rebuild `switch-hosts-workbench` whenever they change.
    println!("cargo:rerun-if-changed=../../locales");
}

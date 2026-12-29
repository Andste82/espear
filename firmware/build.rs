fn main() {
    println!("cargo:rustc-check-cfg=cfg(esp_idf_spiram)");
    println!("cargo:rerun-if-env-changed=ESPEAR_BOARD_RS");
    if std::env::var_os("ESPEAR_BOARD_RS").is_none() {
        panic!("no board selected, build with `cargo xtask build --board <name>`");
    }
    embuild::espidf::sysenv::output();
}

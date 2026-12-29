use std::{env, fs, io::Write, path::Path};

use flate2::{write::GzEncoder, Compression};

const PAGE: &str = "../web/index.html";

fn main() {
    println!("cargo:rustc-check-cfg=cfg(esp_idf_spiram)");
    println!("cargo:rerun-if-env-changed=ESPEAR_BOARD_RS");
    println!("cargo:rerun-if-changed={PAGE}");
    if env::var_os("ESPEAR_BOARD_RS").is_none() {
        panic!("no board selected, build with `cargo xtask build --board <name>`");
    }
    compress_page();
    embuild::espidf::sysenv::output();
}

/// Browsers unpack the page themselves.
fn compress_page() {
    let page = fs::read(PAGE).expect("cannot read the web page");
    let mut encoder = GzEncoder::new(Vec::new(), Compression::best());
    encoder.write_all(&page).unwrap();
    let target = env::var_os("OUT_DIR").unwrap();
    fs::write(
        Path::new(&target).join("index.html.gz"),
        encoder.finish().unwrap(),
    )
    .unwrap();
}

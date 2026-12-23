// SPDX-License-Identifier: GPL-3.0-only
//
// Compresses the settings page's text files for embedding. The browser
// unpacks them (`Content-Encoding: gzip`), so the binary carries about a
// third of their size and no decompressor.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    #[cfg(feature = "web-settings")]
    gzip_page_assets();
}

#[cfg(feature = "web-settings")]
fn gzip_page_assets() {
    use std::io::Write as _;
    use std::path::Path;

    let out = std::env::var("OUT_DIR").expect("cargo sets OUT_DIR");
    for name in ["index.html", "app.css", "app.js"] {
        let src = Path::new("src/web_settings/assets").join(name);
        println!("cargo:rerun-if-changed={}", src.display());
        let text = std::fs::read(&src).expect("read a page asset");
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
        gz.write_all(&text).expect("compress a page asset");
        let packed = gz.finish().expect("compress a page asset");
        std::fs::write(Path::new(&out).join(format!("{name}.gz")), packed)
            .expect("write a compressed page asset");
    }
}

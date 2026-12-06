use std::env;
use std::fs;
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=src");
    println!("cargo:rerun-if-changed=cbindgen.toml");

    let crate_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR 缺失"));
    let config = cbindgen::Config::from_file(crate_dir.join("cbindgen.toml"))
        .expect("读取 cbindgen.toml 失败");

    let bindings = cbindgen::Builder::new()
        .with_crate(&crate_dir)
        .with_config(config)
        .generate()
        .expect("cbindgen 生成 miaopic_ffi.h 失败");

    let mut buffer = Vec::new();
    bindings.write(&mut buffer);

    let include_dir = crate_dir.join("include");
    fs::create_dir_all(&include_dir).expect("创建 include 目录失败");
    let header_path = include_dir.join("miaopic_ffi.h");

    // 仅在内容发生变化时覆写，避免触发 C++ 无效重编。
    let unchanged = fs::read(&header_path).map(|old| old == buffer).unwrap_or(false);
    if !unchanged {
        fs::write(&header_path, buffer).expect("写入 miaopic_ffi.h 失败");
    }
}

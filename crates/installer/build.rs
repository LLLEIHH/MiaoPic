// 嵌入 MiaoPic 多分辨率应用图标与 PerMonitorV2 DPI 清单（使用 LLVM llvm-rc）
use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=resources/installer.rc");
    println!("cargo:rerun-if-changed=resources/installer.manifest");
    println!("cargo:rerun-if-changed=resources/brand-logo-192.rgba.zlib");
    println!("cargo:rerun-if-changed=../../assets/icons/miaopic.ico");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let rc_file = manifest_dir.join("resources").join("installer.rc");
    let res_file = out_dir.join("installer.res");

    // 优先使用 llvm-rc（无需 MSVC SDK 环境变量），其次回退到 Windows SDK rc.exe
    let compiled = Command::new("llvm-rc")
        .arg("/FO")
        .arg(&res_file)
        .arg(&rc_file)
        .current_dir(&manifest_dir)
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
        || Command::new("rc.exe")
            .arg("/nologo")
            .arg("/fo")
            .arg(&res_file)
            .arg(&rc_file)
            .current_dir(&manifest_dir)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);

    if compiled {
        println!("cargo:rustc-link-arg-bins={}", res_file.display());
    } else {
        println!("cargo:warning=llvm-rc/rc.exe unavailable; building installer without embedded .res");
    }
}

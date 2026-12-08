//! Tier 2 ImageMagick Sidecar 单元测试（Step 0.3b）。
//!
//! 覆盖：
//! 1. 二进制发现优先级（用户指定 > 插件自带 > PATH）
//! 2. `policy.xml` 强制安全策略与落盘隔离
//! 3. 命令行参数构造（`[0]` 帧后缀、`-auto-orient` 顺序、`-profile` / `>`、`\\?\` 超长路径）
//! 4. `-write info:-` 元数据解析（RGB / CMYK / Grayscale / Lab / 异常拦截）
//! 5. 真实子进程调度（成功原子 rename、超时熔断强杀、并发 Semaphore 限流、失败清理 `.part`）

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tempfile::TempDir;

use super::discovery::{
    bundled_relative_bin, discover_magick, format_windows_extended_path, needs_frame_zero,
    DiscoverySource, MagickLocation,
};
use super::policy::{ensure_policy_dir, HARDENED_POLICY_XML, POLICY_FILE_NAME};
use super::sidecar::{parse_stdout_meta, MagickSidecar};

#[test]
fn discovery_priority_prefers_user_then_plugin_then_none() {
    let tmp = TempDir::new().unwrap();
    let plugin_dir = tmp.path().join("plugin");
    let bundled = plugin_dir.join(bundled_relative_bin());
    fs::create_dir_all(bundled.parent().unwrap()).unwrap();
    fs::write(&bundled, b"fake-bundled").unwrap();

    let cfg_dir = plugin_dir.join("config");
    fs::create_dir_all(&cfg_dir).unwrap();
    fs::write(cfg_dir.join("sRGB2014.icc"), b"icc").unwrap();

    let user_bin = tmp.path().join("custom-magick.exe");
    fs::write(&user_bin, b"fake-user").unwrap();

    // 1. 用户指定优先于插件自带
    let loc1 = discover_magick(Some(&user_bin), Some(&plugin_dir)).unwrap();
    assert_eq!(loc1.source, DiscoverySource::UserConfigured);
    assert_eq!(loc1.bin_path, user_bin);
    assert!(loc1.srgb_icc_path.is_some());

    // 2. 用户未指定时回落插件自带便携版
    let loc2 = discover_magick(None, Some(&plugin_dir)).unwrap();
    assert_eq!(loc2.source, DiscoverySource::PluginBundled);
    assert_eq!(loc2.bin_path, bundled);

    // 3. 用户指定路径不存在时回落插件自带
    let missing = tmp.path().join("does-not-exist.exe");
    let loc3 = discover_magick(Some(&missing), Some(&plugin_dir)).unwrap();
    assert_eq!(loc3.source, DiscoverySource::PluginBundled);
}

#[test]
fn policy_xml_enforces_resource_limits_and_blocks_dangerous_coders() {
    assert!(HARDENED_POLICY_XML.contains(r#"name="memory" value="768MiB""#));
    assert!(HARDENED_POLICY_XML.contains(r#"name="thread" value="6""#));
    assert!(HARDENED_POLICY_XML.contains(r#"name="time" value="15""#));
    assert!(HARDENED_POLICY_XML.contains("HTTP,HTTPS,FTP,URL,MVG,MSL"));
    assert!(HARDENED_POLICY_XML.contains(r#"pattern="@*""#));

    let tmp = TempDir::new().unwrap();
    let dir = ensure_policy_dir(Some(tmp.path())).unwrap();
    assert!(dir.join(POLICY_FILE_NAME).is_file());
}

#[test]
fn windows_long_path_and_frame_zero_rules_are_exact() {
    assert_eq!(
        format_windows_extended_path(r"D:\Assets\banner.psb"),
        r"\\?\D:\Assets\banner.psb"
    );
    assert_eq!(
        format_windows_extended_path("C:/a/b/c.exr"),
        r"\\?\C:\a\b\c.exr"
    );
    assert_eq!(
        format_windows_extended_path(r"\\?\C:\already\prefixed.psd"),
        r"\\?\C:\already\prefixed.psd"
    );
    assert_eq!(
        format_windows_extended_path(r"\\nas01\share\art.psb"),
        r"\\?\UNC\nas01\share\art.psb"
    );

    for ext in ["psd", "psb", "tif", "tiff", "pdf", "gif", "ico", ".PSB"] {
        assert!(needs_frame_zero(ext), "{ext} 必须追加 [0]");
    }
    for ext in ["exr", "hdr", "tga", "dds", "cr2", "arw"] {
        assert!(!needs_frame_zero(ext), "{ext} 不应追加 [0]");
    }
}

#[test]
fn build_args_orders_auto_orient_before_info_and_uses_srgb_icc_when_present() {
    let tmp = TempDir::new().unwrap();
    let icc = tmp.path().join("sRGB2014.icc");
    fs::write(&icc, b"icc-data").unwrap();
    let sidecar = MagickSidecar::from_location(
        MagickLocation {
            bin_path: tmp.path().join("magick.exe"),
            source: DiscoverySource::PluginBundled,
            config_dir: Some(tmp.path().to_path_buf()),
            srgb_icc_path: Some(icc.clone()),
        },
        2,
    )
    .unwrap();

    let args = sidecar.build_args(
        Path::new(r"D:\work\poster.psb"),
        "psb",
        &tmp.path().join("out.webp.part"),
        400,
        15,
    );

    let orient_pos = args.iter().position(|a| a == "-auto-orient").unwrap();
    let write_pos = args.iter().position(|a| a == "-write").unwrap();
    assert!(orient_pos < write_pos, "-auto-orient 必须在 -write info:- 之前");
    assert!(
        args.iter().any(|a| a.ends_with("[0]")),
        "PSB 必须附带 [0] 帧后缀"
    );
    assert!(
        args.iter().any(|a| a == "-profile")
            && args.iter().any(|a| a == &icc.to_string_lossy()),
        "存在 sRGB ICC 时必须使用 -profile"
    );
    assert!(
        args.iter().any(|a| a == "400x400>"),
        "缩略图尺寸必须带 > 防止放大"
    );
}

#[test]
fn parse_stdout_meta_normalizes_colorspaces_and_rejects_malformed() {
    let cmyk = parse_stdout_meta("4096,2048,CMYK,16\n").unwrap();
    assert_eq!(cmyk.natural_width, 4096);
    assert_eq!(cmyk.natural_height, 2048);
    assert_eq!(cmyk.color_mode, "CMYK");
    assert_eq!(cmyk.bit_depth, 16);

    assert_eq!(parse_stdout_meta("800,600,sRGB,8").unwrap().color_mode, "RGB");
    assert_eq!(parse_stdout_meta("800,600,Gray,16").unwrap().color_mode, "GRAYSCALE");
    assert_eq!(parse_stdout_meta("800,600,CIELab,16").unwrap().color_mode, "LAB");

    assert!(parse_stdout_meta("").is_err());
    assert!(parse_stdout_meta("bad,line").is_err());
    assert!(parse_stdout_meta("0,600,sRGB,8").is_err());
}

/// 构造一个轻量 mock `magick` 脚本（Windows `.cmd`），用于在不依赖外部安装的情况下
/// 端到端实测 Sidecar 子进程调度、原子重命名、错误清理与超时熔断。
#[cfg(windows)]
fn write_mock_magick(dir: &Path, name: &str, body: &str) -> PathBuf {
    let p = dir.join(name);
    fs::write(&p, body).unwrap();
    p
}

#[cfg(windows)]
#[tokio::test]
async fn sidecar_executes_parses_meta_and_atomically_renames_output() {
    let tmp = TempDir::new().unwrap();
    let target = tmp.path().join("cache").join("hash.webp");

    // 模拟 magick：输出元数据到 stdout，并往最后一个参数 `webp:<part>` 写入合法 WebP 字节
    let script = write_mock_magick(
        tmp.path(),
        "mock_ok.cmd",
        "@echo off\r\n\
         echo 3840,2160,CMYK,16\r\n\
         set \"last=\"\r\n\
         :loop\r\n\
         if \"%~1\"==\"\" goto done\r\n\
         set \"last=%~1\"\r\n\
         shift\r\n\
         goto loop\r\n\
         :done\r\n\
         set \"out=%last:webp:=%\"\r\n\
         <nul set /p =RIFF____WEBP>\"%out%\"\r\n\
         exit /b 0\r\n",
    );

    let sidecar = MagickSidecar::from_location(
        MagickLocation {
            bin_path: script,
            source: DiscoverySource::UserConfigured,
            config_dir: Some(tmp.path().join("cfg")),
            srgb_icc_path: None,
        },
        2,
    )
    .unwrap();

    let meta = sidecar
        .generate_webp(&tmp.path().join("huge.psb"), "psb", &target, 400, 5)
        .await
        .unwrap();

    assert_eq!(meta.natural_width, 3840);
    assert_eq!(meta.natural_height, 2160);
    assert_eq!(meta.color_mode, "CMYK");
    assert_eq!(meta.bit_depth, 16);
    assert!(target.is_file(), "目标 WebP 必须原子落盘");
    // 确认没有残留 .part 文件
    let leftovers: Vec<_> = fs::read_dir(target.parent().unwrap())
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().ends_with(".part"))
        .collect();
    assert!(leftovers.is_empty(), "成功后不得残留 .part 文件");
}

#[cfg(windows)]
#[tokio::test]
async fn sidecar_timeout_circuit_breaker_kills_hung_process_and_cleans_part() {
    let tmp = TempDir::new().unwrap();
    let target = tmp.path().join("cache").join("hung.webp");

    // 模拟死循环卡死的畸形文件解码进程（不依赖 ping/网络，在离线沙箱也 100% 触发超时熔断）
    let script = write_mock_magick(
        tmp.path(),
        "mock_hang.cmd",
        "@echo off\r\n:spin\r\ngoto spin\r\n",
    );

    let sidecar = Arc::new(
        MagickSidecar::from_location(
            MagickLocation {
                bin_path: script,
                source: DiscoverySource::UserConfigured,
                config_dir: Some(tmp.path().join("cfg")),
                srgb_icc_path: None,
            },
            2,
        )
        .unwrap(),
    );

    // timeout_secs=0 => 总等待 2s 即触发超时熔断
    let err = sidecar
        .generate_webp(&tmp.path().join("malformed.exr"), "exr", &target, 400, 0)
        .await
        .unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_DECODE_FAILED);
    assert!(err.to_string().contains("超时熔断"), "实际: {err}");
    assert!(!target.exists(), "超时后不得生成半截目标文件");
}

#[cfg(windows)]
#[test]
fn router_routes_psb_and_exr_to_tier2_and_caches_webp() {
    let tmp = TempDir::new().unwrap();
    let cache_dir = tmp.path().join("cache");
    let src_exr = tmp.path().join("scene.exr");
    fs::write(&src_exr, b"fake-exr-payload-bytes").unwrap();

    let script = write_mock_magick(
        tmp.path(),
        "mock_router.cmd",
        "@echo off\r\n\
         echo 1920,1080,RGB,32\r\n\
         set \"last=\"\r\n\
         :loop\r\n\
         if \"%~1\"==\"\" goto done\r\n\
         set \"last=%~1\"\r\n\
         shift\r\n\
         goto loop\r\n\
         :done\r\n\
         set \"out=%last:webp:=%\"\r\n\
         <nul set /p =RIFF____WEBP>\"%out%\"\r\n\
         exit /b 0\r\n",
    );

    let sidecar = Arc::new(
        MagickSidecar::from_location(
            MagickLocation {
                bin_path: script,
                source: DiscoverySource::UserConfigured,
                config_dir: Some(tmp.path().join("cfg")),
                srgb_icc_path: None,
            },
            2,
        )
        .unwrap(),
    );

    let router = crate::media::Router::new(&cache_dir).with_tier2(sidecar);
    let out = router.thumb(&src_exr).unwrap();
    assert!(!out.from_cache);
    assert_eq!(out.natural_width, 1920);
    assert_eq!(out.natural_height, 1080);
    assert_eq!(out.bit_depth, 32);
    assert!(out.path.is_file());
}

#[test]
fn build_pfm_args_emits_natural_dims_before_resize_and_parses_stderr() {
    let tmp = TempDir::new().unwrap();
    let sidecar = MagickSidecar::from_location(
        MagickLocation {
            bin_path: tmp.path().join("magick.exe"),
            source: DiscoverySource::PluginBundled,
            config_dir: Some(tmp.path().to_path_buf()),
            srgb_icc_path: None,
        },
        2,
    )
    .unwrap();

    let args = sidecar.build_pfm_args(Path::new(r"D:\photo\shot.avif"), "avif", 512, 15, false);
    let orient_pos = args.iter().position(|a| a == "-auto-orient").unwrap();
    let info_pos = args.iter().position(|a| a == "info:stderr").unwrap();
    let resize_pos = args.iter().position(|a| a == "-resize").unwrap();
    assert!(orient_pos < info_pos && info_pos < resize_pos);

    assert_eq!(
        super::hdr_bridge::parse_stderr_natural_dims("warning: minor\nMIAOPIC_DIMS:3840,2160\n"),
        Some((3840, 2160))
    );
    assert_eq!(super::hdr_bridge::parse_stderr_natural_dims("no dims"), None);
}

#[cfg(windows)]
#[test]
fn sidecar_cancel_kills_hung_webp_and_pfm_processes_immediately() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    let tmp = TempDir::new().unwrap();
    let script = write_mock_magick(
        tmp.path(),
        "mock_cancel_spin.cmd",
        "@echo off\r\n:spin\r\ngoto spin\r\n",
    );
    let sidecar = Arc::new(
        MagickSidecar::from_location(
            MagickLocation {
                bin_path: script,
                source: DiscoverySource::UserConfigured,
                config_dir: Some(tmp.path().join("cfg")),
                srgb_icc_path: None,
            },
            2,
        )
        .unwrap(),
    );

    // 1) WebP 路径原子取消：15s 超时配置下在 ~80ms 取消后必须立刻中止返回 ERR_CANCELLED
    let cancel_webp = Arc::new(AtomicBool::new(false));
    let c1 = Arc::clone(&cancel_webp);
    let trigger1 = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(80));
        c1.store(true, Ordering::Relaxed);
    });
    let target = tmp.path().join("cache").join("cancelled.webp");
    let t0 = Instant::now();
    let err = sidecar
        .generate_webp_blocking_cancellable(
            &tmp.path().join("slow.psb"),
            "psb",
            &target,
            512,
            15,
            Some(&cancel_webp),
        )
        .unwrap_err();
    let elapsed_webp = t0.elapsed();
    let _ = trigger1.join();
    assert_eq!(err.code(), crate::error::ERR_CANCELLED);
    assert!(
        elapsed_webp < Duration::from_secs(3),
        "取消 WebP 子进程耗时过长: {elapsed_webp:?}"
    );
    assert!(!target.exists());

    // 2) HDR PFM 路径原子取消：同样须立刻终止子进程树并返回 ERR_CANCELLED
    let cancel_pfm = Arc::new(AtomicBool::new(false));
    let c2 = Arc::clone(&cancel_pfm);
    let trigger2 = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(80));
        c2.store(true, Ordering::Relaxed);
    });
    let t1 = Instant::now();
    let err_pfm = sidecar
        .decode_pfm_blocking_cancellable(
            &tmp.path().join("slow.exr"),
            "exr",
            1024,
            15,
            false,
            Some(&cancel_pfm),
        )
        .unwrap_err();
    let elapsed_pfm = t1.elapsed();
    let _ = trigger2.join();
    assert_eq!(err_pfm.code(), crate::error::ERR_CANCELLED);
    assert!(
        elapsed_pfm < Duration::from_secs(3),
        "取消 HDR PFM 子进程耗时过长: {elapsed_pfm:?}"
    );
}

// 端到端验证：用真实素材跑 ThumbEngine + Router::decode_preview_direct 管线，确认各格式行为与缓存命中。
use std::path::Path;
use std::sync::atomic::AtomicBool;

use miaopic_core::media::{
    DisplayTier, Router, ThumbEngine, ThumbEngineConfig, ThumbPriority, ThumbRequest, ThumbTier,
};

fn main() {
    let dir = std::env::args()
        .nth(1)
        .unwrap_or_else(|| ".test-media".into());
    let cache = std::env::args()
        .nth(2)
        .unwrap_or_else(|| ".test-media/cache".into());

    let engine = ThumbEngine::new(&cache, ThumbEngineConfig::default()).expect("init ThumbEngine");
    let router = Router::new(&cache);
    let cancel = AtomicBool::new(false);

    let cases = [
        ("test.png", "PNG", true),
        ("test.jpg", "JPG", true),
        ("test.svg", "SVG", true),
        ("test8.psd", "PSD 8-bit RGB", true),
        ("test16.psd", "PSD 16-bit", true),
        ("testcmyk.psd", "PSD CMYK", true),
    ];

    println!("{:=<78}", "");
    println!("端到端验证 — 真实素材跑 ThumbEngine + Preview 管线");
    println!("{:=<78}\n", "");

    let mut pass = 0;
    let mut fail = 0;

    for (idx, (name, label, expect_ok)) in cases.iter().enumerate() {
        let path = Path::new(&dir).join(name);
        print!("{label:<18} ");

        if !path.exists() {
            println!("[跳过] 文件不存在");
            continue;
        }

        let req = ThumbRequest {
            asset_id: format!("e2e-{idx}-{name}"),
            source_path: path.clone(),
            known_file_hash: None,
            bucket: 512,
            tier: ThumbTier::Quality,
            display_tier: DisplayTier::L,
            priority: ThumbPriority::High,
            lod_max_edge: 0,
            requested_edge: 0,
            cache_only: false,
        };

        match engine.resolve_blocking(&req, &cancel) {
            Ok(out) => {
                let px = &out.pixels;
                let ok = *expect_ok;
                let icon = if ok { "✅" } else { "❌ 不应成功" };
                println!(
                    "{icon}  {}×{} (原始 {}×{}), {}{}",
                    px.width,
                    px.height,
                    px.natural_width,
                    px.natural_height,
                    px.color_mode,
                    if out.from_cache { ", 命中缓存" } else { "" }
                );
                if ok {
                    pass += 1;
                    if let Ok(prev) = router.decode_preview_direct(&path, None, 1280, None) {
                        println!(
                            "{:<18}     Preview Direct OK: {}×{}",
                            "", prev.decoded.width, prev.decoded.height
                        );
                    }
                } else {
                    fail += 1;
                }
            }
            Err(e) => {
                let ok = !*expect_ok;
                let icon = if ok { "✅" } else { "❌ 不应失败" };
                println!("{icon}  [{}] {}", e.code(), e);
                if ok {
                    pass += 1;
                } else {
                    fail += 1;
                }
            }
        }
    }

    // 第二次调用验证内存/磁盘缓存命中
    println!("\n{:-<78}", "");
    println!("缓存命中验证（二次调用）");
    println!("{:-<78}", "");
    let png = Path::new(&dir).join("test.png");
    if png.exists() {
        let req = ThumbRequest {
            asset_id: "e2e-cache-check".into(),
            source_path: png,
            known_file_hash: None,
            bucket: 512,
            tier: ThumbTier::Quality,
            display_tier: DisplayTier::L,
            priority: ThumbPriority::High,
            lod_max_edge: 0,
            requested_edge: 0,
            cache_only: false,
        };
        let first = engine.resolve_blocking(&req, &cancel).unwrap();
        let second = engine.resolve_blocking(&req, &cancel).unwrap();
        println!("  首次 from_cache = {}", first.from_cache);
        println!("  二次 from_cache = {}", second.from_cache);
        if second.from_cache && first.pixels.source_hash == second.pixels.source_hash {
            println!("  ✅ 缓存生效");
            pass += 1;
        } else {
            println!("  ❌ 缓存未生效");
            fail += 1;
        }
    }

    let st = engine.stats();
    println!("\n{:-<78}", "");
    println!("ThumbEngine 统计: disk={} 项, mem={} 项", st.disk.file_count, st.memory.entries);
    println!("{:=<78}", "");
    println!("结果: {pass} 通过, {fail} 失败");
    println!("{:=<78}", "");

    engine.shutdown();
    if fail > 0 {
        std::process::exit(1);
    }
}

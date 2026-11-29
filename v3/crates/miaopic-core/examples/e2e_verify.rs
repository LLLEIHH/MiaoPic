// 端到端验证：用真实素材跑完整 Router 管线，确认每种格式的实际行为。
use miaopic_core::media::Router;
use std::path::Path;

fn main() {
    let dir = std::env::args()
        .nth(1)
        .unwrap_or_else(|| ".test-media".into());
    let cache = std::env::args()
        .nth(2)
        .unwrap_or_else(|| ".test-media/cache".into());

    let router = Router::new(&cache);
    let cases = [
        ("test.png", "PNG", true),
        ("test.jpg", "JPG", true),
        ("test.svg", "SVG", true),
        ("test8.psd", "PSD 8-bit RGB", true),
        ("test16.psd", "PSD 16-bit", false),
        ("testcmyk.psd", "PSD CMYK", false),
    ];

    println!("{:=<78}", "");
    println!("Step 0.3a 端到端验证 — 真实素材跑 Router 管线");
    println!("{:=<78}\n", "");

    let mut pass = 0;
    let mut fail = 0;

    for (name, label, expect_ok) in cases {
        let path = Path::new(&dir).join(name);
        print!("{label:<18} ");

        if !path.exists() {
            println!("[跳过] 文件不存在");
            continue;
        }

        match router.thumb(&path) {
            Ok(out) => {
                let ok = expect_ok;
                let icon = if ok { "✅" } else { "❌ 不应成功" };
                println!(
                    "{icon}  {}×{} (原始 {}×{}), {}{}",
                    out.width,
                    out.height,
                    out.natural_width,
                    out.natural_height,
                    out.color_mode,
                    if out.from_cache { ", 命中缓存" } else { "" }
                );
                if ok {
                    pass += 1;
                    // 验证缓存文件确实是合法 WebP
                    if let Ok(bytes) = std::fs::read(&out.path) {
                        if bytes.len() > 12 && &bytes[8..12] == b"WEBP" {
                            println!(
                                "{:<18}     缓存文件 OK: {} 字节 → {}",
                                "",
                                bytes.len(),
                                out.path.file_name().unwrap().to_string_lossy()
                            );
                        } else {
                            println!("{:<18}     ⚠️ 缓存文件不是合法 WebP", "");
                        }
                    }
                } else {
                    fail += 1;
                }
            }
            Err(e) => {
                let ok = !expect_ok;
                let icon = if ok { "✅" } else { "❌ 不应失败" };
                println!("{icon}  [{}] {}", e.code(), e);
                // 验证错误信息是否可操作
                let msg = e.to_string();
                if msg.contains("全格式增强插件") {
                    println!("{:<18}     提示可操作 ✅", "");
                }
                if ok {
                    pass += 1;
                } else {
                    fail += 1;
                }
            }
        }
    }

    // 第二次调用验证缓存命中
    println!("\n{:-<78}", "");
    println!("缓存命中验证（二次调用）");
    println!("{:-<78}", "");
    let png = Path::new(&dir).join("test.png");
    if png.exists() {
        let first = router.thumb(&png).unwrap();
        let second = router.thumb(&png).unwrap();
        println!("  首次 from_cache = {}", first.from_cache);
        println!("  二次 from_cache = {}", second.from_cache);
        println!(
            "  路径一致     = {}",
            first.path == second.path
        );
        if second.from_cache && first.path == second.path {
            println!("  ✅ 缓存生效");
            pass += 1;
        } else {
            println!("  ❌ 缓存未生效");
            fail += 1;
        }
    }

    // 缓存统计
    println!("\n{:-<78}", "");
    println!("缓存目录统计");
    println!("{:-<78}", "");
    match router.cache().stats(miaopic_core::media::CacheKind::Thumb) {
        Ok(st) => {
            println!("  文件数: {}", st.file_count);
            println!("  总大小: {:.1} KB", st.total_bytes as f64 / 1024.0);
        }
        Err(e) => println!("  统计失败: {e}"),
    }

    println!("\n{:=<78}", "");
    println!("结果: {pass} 通过, {fail} 失败");
    println!("{:=<78}", "");

    if fail > 0 {
        std::process::exit(1);
    }
}

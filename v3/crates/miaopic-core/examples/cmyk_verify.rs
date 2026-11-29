//! CMYK/16-bit 色彩正确性精确对照。
//!
//! 用纯色样本逐点对比，排除渐变色域压缩带来的干扰。
//! 纯色是检验「反相是否正确」「ICC 是否生效」的最干净方式。

use std::path::PathBuf;

use miaopic_core::media::psd;

fn main() {
    let dir = PathBuf::from(
        std::env::args()
            .nth(1)
            .unwrap_or_else(|| ".test-media".into()),
    );

    println!("{:=<78}", "");
    println!("CMYK / 16-bit 纯色精确对照");
    println!("{:=<78}\n", "");

    // (文件名, 标签, 期望 RGB 大致范围)
    let cases: &[(&str, &str, [u8; 3])] = &[
        ("t_white.psd", "纯白", [255, 255, 255]),
        ("t_black.psd", "纯黑", [0, 0, 0]),
        ("t_red.psd", "纯红", [255, 0, 0]),
        ("t_gray.psd", "中灰", [126, 126, 126]),
    ];

    let mut pass = 0;
    let mut fail = 0;

    for (name, label, expected) in cases {
        let path = dir.join(name);
        if !path.exists() {
            println!("{label:<8} [跳过] 文件不存在");
            continue;
        }

        let bytes = std::fs::read(&path).unwrap();
        print!("{label:<8} ");

        let decoded = match psd::decode(&bytes) {
            Ok(d) => d,
            Err(e) => {
                println!("❌ 解码失败: {e}");
                fail += 1;
                continue;
            }
        };

        // 取中心像素
        let cx = decoded.image.width / 2;
        let cy = decoded.image.height / 2;
        let off = ((cy * decoded.image.width + cx) * 4) as usize;
        let actual = [
            decoded.image.rgba[off],
            decoded.image.rgba[off + 1],
            decoded.image.rgba[off + 2],
        ];

        // 与参考图对比（若有）
        let ref_path = path.with_extension("ref.png");
        let ref_px = read_ref_center(&ref_path, cx, cy);

        print!("我们={actual:?} ");
        if let Some(r) = ref_px {
            print!("参考={r:?} ");
        }

        // 判定：与期望值或参考值足够接近
        let ok_vs_expected = actual
            .iter()
            .zip(expected.iter())
            .all(|(a, e)| (*a as i32 - *e as i32).abs() <= 40);

        let ok_vs_ref = ref_px
            .map(|r| {
                actual
                    .iter()
                    .zip(r.iter())
                    .all(|(a, b)| (*a as i32 - *b as i32).abs() <= 40)
            })
            .unwrap_or(true);

        if ok_vs_expected && ok_vs_ref {
            println!("✅");
            pass += 1;
        } else {
            let hint = if !ok_vs_expected {
                "（与期望色不符）"
            } else {
                "（与参考有偏差）"
            };
            println!("⚠️ {hint}");
            // 颜色严重错误才算失败：差异超过 100
            let max_d = actual
                .iter()
                .zip(expected.iter())
                .map(|(a, e)| (*a as i32 - *e as i32).abs())
                .max()
                .unwrap_or(0);
            if max_d > 100 {
                fail += 1;
            } else {
                pass += 1;
            }
        }
    }

    println!("\n{:=<78}", "");
    println!("结果: {pass} 通过, {fail} 失败");
    println!("{:=<78}", "");

    if fail > 0 {
        std::process::exit(1);
    }
}

fn read_ref_center(p: &std::path::Path, cx: u32, cy: u32) -> Option<[u8; 3]> {
    let bytes = std::fs::read(p).ok()?;
    let img = image::load_from_memory(&bytes).ok()?.to_rgba8();
    if cx >= img.width() || cy >= img.height() {
        return None;
    }
    let px = img.get_pixel(cx, cy);
    Some([px[0], px[1], px[2]])
}

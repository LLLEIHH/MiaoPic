use super::*;

#[test]
fn display_tier_maps_physical_widths_to_three_standard_buckets() {
    assert_eq!(DisplayTier::from_max_physical_width(1920), DisplayTier::S);
    assert_eq!(DisplayTier::from_max_physical_width(2560), DisplayTier::M);
    assert_eq!(DisplayTier::from_max_physical_width(3840), DisplayTier::L);
    assert_eq!(DisplayTier::from_max_physical_width(5120), DisplayTier::XL);
    assert_eq!(DisplayTier::from_max_physical_width(6016), DisplayTier::XL);

    assert_eq!(DisplayTier::S.base_bucket(ThumbTier::Speed, 1.0), 384);
    assert_eq!(DisplayTier::S.base_bucket(ThumbTier::Quality, 1.25), 512);
    // 2K QHD (100%~125%) 默认使用 512 均衡桶，高密 2.5K/2.8K (DPR>=1.5) 升 768
    assert_eq!(DisplayTier::M.base_bucket(ThumbTier::Speed, 1.0), 384);
    assert_eq!(DisplayTier::M.base_bucket(ThumbTier::Quality, 1.25), 512);
    assert_eq!(DisplayTier::M.base_bucket(ThumbTier::Quality, 1.5), 768);
    assert_eq!(DisplayTier::L.base_bucket(ThumbTier::Speed, 1.5), 512);
    assert_eq!(DisplayTier::L.base_bucket(ThumbTier::Quality, 1.5), 768);
    // 4K 与 5K/6K 磁盘落盘桶统一封顶 768，特写大图交由内存静止 LOD 承接
    assert_eq!(DisplayTier::L.base_bucket(ThumbTier::Quality, 2.0), 768);
    assert_eq!(DisplayTier::XL.base_bucket(ThumbTier::Speed, 2.0), 512);
    assert_eq!(DisplayTier::XL.base_bucket(ThumbTier::Quality, 2.0), 768);

    assert_eq!(STANDARD_BUCKETS, [384, 512, 768]);
    assert_eq!(quantize_disk_bucket(240), 384);
    assert_eq!(quantize_disk_bucket(512), 512);
    assert_eq!(quantize_disk_bucket(768), 768);
    assert_eq!(quantize_disk_bucket(1024), 768);
    assert_eq!(quantize_disk_bucket(2048), 768);
    assert_eq!(normalize_storage_bucket(1024), 1024);
    assert_eq!(normalize_storage_bucket(700), 768);
}

#[test]
fn passthrough_skip_only_applies_to_small_basic_sdr_rasters() {
    // 小 JPG < 128KB 且长边 <= 512 (L 档) -> 跳过磁盘缩略图
    assert!(should_skip_disk_thumb(
        ImageFormat::Jpeg,
        480,
        360,
        80 * 1024,
        false,
        DisplayTier::L
    ));
    // 同尺寸但体积 >= 128KB -> 不跳过，确保落盘支持快滚与切目录预热
    assert!(!should_skip_disk_thumb(
        ImageFormat::Png,
        480,
        360,
        128 * 1024,
        false,
        DisplayTier::L
    ));
    // 800×600 超出 L 档阈值 512 -> 不跳过（防止 4K Speed 模式把大图直接塞进 64–96MB 内存 LRU）
    assert!(!should_skip_disk_thumb(
        ImageFormat::Jpeg,
        800,
        600,
        90 * 1024,
        false,
        DisplayTier::L
    ));
    // 长边超过 S 档阈值 384 -> 不跳过
    assert!(!should_skip_disk_thumb(
        ImageFormat::Jpeg,
        420,
        320,
        60 * 1024,
        false,
        DisplayTier::S
    ));
    // HDR 基础格式 -> 强制生成 WebP
    assert!(!should_skip_disk_thumb(
        ImageFormat::Png,
        300,
        300,
        50 * 1024,
        true,
        DisplayTier::XL
    ));
    // 专业格式无论多小都强制生成 WebP
    for pro in [
        ImageFormat::PsdRgb8,
        ImageFormat::Svg,
        ImageFormat::Avif,
        ImageFormat::Heif,
        ImageFormat::Jxl,
        ImageFormat::Exr,
        ImageFormat::CameraRaw,
    ] {
        assert!(
            !should_skip_disk_thumb(pro, 64, 64, 1024, false, DisplayTier::XL),
            "{pro:?} 必须强制生成 WebP 缩略图"
        );
    }
}

#[test]
fn normal_aspect_uses_area_balanced_scaling_without_upscaling_or_cliff() {
    // 1:1 方图按 0.88×bucket 控制像素面积（768 -> 676×676，省 ~22.5% 内存/磁盘）
    let sq = plan_thumb_geometry(2000, 2000, 768, ThumbTier::Quality);
    assert_eq!((sq.target_w, sq.target_h), (676, 676));
    assert!(!sq.is_cropped);

    // 2:1 / 9:16 等非方图平滑衔接 0.72×bucket 短边保护（消除 R=0.4/2.5 跳变断层）
    let wide = plan_thumb_geometry(2000, 1000, 768, ThumbTier::Quality);
    assert_eq!((wide.target_w, wide.target_h), (1106, 553));
    assert!(!wide.is_cropped);
    assert!(wide.crop_src.is_none());

    // 校验 R=0.41 与 R=0.39 两侧完全连续（无历史近 2× 宽度的悬崖跳变）
    let r_above = plan_thumb_geometry(1000, 2439, 768, ThumbTier::Quality);
    let r_below = plan_thumb_geometry(1000, 2564, 768, ThumbTier::Quality);
    assert_eq!(r_above.target_w, r_below.target_w);
    assert!(r_above.target_w >= 550);

    let small = plan_thumb_geometry(200, 150, 512, ThumbTier::Speed);
    assert_eq!((small.target_w, small.target_h), (200, 150));
    assert!(!small.is_cropped);
}

#[test]
fn extreme_tall_poster_scales_short_edge_and_top_crops_over_cap() {
    // 1000×8000 (R = 0.125), bucket=512 -> short=round(512*0.72)=369, scaled_h=2952
    // 性能档上限 1600 -> 顶部裁切；质量档上限 3072 -> 不裁切保留完整清晰度
    let speed = plan_thumb_geometry(1000, 8000, 512, ThumbTier::Speed);
    assert_eq!((speed.target_w, speed.target_h), (369, 1600));
    assert!(speed.is_cropped);
    let crop = speed.crop_src.expect("性能档超长图应顶部裁切");
    assert_eq!((crop.x, crop.y, crop.w), (0, 0, 1000));
    assert!(crop.h < 8000 && crop.h > 4000);

    let quality = plan_thumb_geometry(1000, 8000, 512, ThumbTier::Quality);
    assert_eq!((quality.target_w, quality.target_h), (369, 2952));
    assert!(!quality.is_cropped);
    assert!(quality.crop_src.is_none());

    // 1000×12000 在质量档 bucket=768 (short=553 -> scaled_h=6636 > 3072) -> 顶部裁切
    let ultra_tall = plan_thumb_geometry(1000, 12000, 768, ThumbTier::Quality);
    assert_eq!((ultra_tall.target_w, ultra_tall.target_h), (553, 3072));
    assert!(ultra_tall.is_cropped);
    assert_eq!(ultra_tall.crop_src.unwrap().y, 0);
}

#[test]
fn extreme_wide_panorama_center_crops_over_cap() {
    // 10000×1000 (R = 10), bucket=512 (short=369 -> scaled_w=3690)
    let speed = plan_thumb_geometry(10000, 1000, 512, ThumbTier::Speed);
    assert_eq!((speed.target_w, speed.target_h), (1600, 369));
    assert!(speed.is_cropped);
    let crop = speed.crop_src.expect("宽全景图应居中裁切");
    assert_eq!(crop.y, 0);
    assert_eq!(crop.h, 1000);
    assert!(crop.x > 0, "宽全景图应从中间裁切，crop.x={}", crop.x);
    assert!(crop.x + crop.w <= 10000);
}

#[test]
fn webp_config_and_memory_budgets_match_spec() {
    let sp = ThumbTier::Speed.webp_config();
    assert_eq!(sp.quality, 75.0);
    assert_eq!(sp.method, 1);
    assert!(!sp.use_sharp_yuv);

    let ql = ThumbTier::Quality.webp_config();
    assert_eq!(ql.quality, 85.0);
    assert_eq!(ql.method, 2);
    assert!(ql.use_sharp_yuv);
    assert_eq!(ql.alpha_quality, 90);

    const GIB: u64 = 1024 * 1024 * 1024;
    const MIB: usize = 1024 * 1024;
    assert_eq!(ThumbTier::Speed.memory_budget_bytes(8 * GIB), 32 * MIB);
    assert_eq!(ThumbTier::Speed.memory_budget_bytes(32 * GIB), 48 * MIB);
    assert_eq!(ThumbTier::Quality.memory_budget_bytes(8 * GIB), 48 * MIB);
    assert_eq!(ThumbTier::Quality.memory_budget_bytes(32 * GIB), 64 * MIB);
    // XL 档 1024 质量桶配 64–96 MiB 未压缩热像素池 + 24–32 MiB 压缩 WebP 二级池
    assert_eq!(
        ThumbTier::Quality.memory_budget_bytes_for_display(DisplayTier::XL, 8 * GIB),
        64 * MIB
    );
    assert_eq!(
        ThumbTier::Quality.memory_budget_bytes_for_display(DisplayTier::XL, 32 * GIB),
        96 * MIB
    );
    assert_eq!(
        ThumbTier::Speed.memory_budget_bytes_for_display(DisplayTier::XL, 32 * GIB),
        48 * MIB
    );
    assert_eq!(
        ThumbTier::Speed.compressed_memory_budget_bytes_for_display(DisplayTier::L, 8 * GIB),
        12 * MIB
    );
    assert_eq!(
        ThumbTier::Speed.compressed_memory_budget_bytes_for_display(DisplayTier::L, 32 * GIB),
        16 * MIB
    );
    assert_eq!(
        ThumbTier::Quality.compressed_memory_budget_bytes_for_display(DisplayTier::L, 8 * GIB),
        16 * MIB
    );
    assert_eq!(
        ThumbTier::Quality.compressed_memory_budget_bytes_for_display(DisplayTier::L, 32 * GIB),
        24 * MIB
    );
    assert_eq!(
        ThumbTier::Quality.compressed_memory_budget_bytes_for_display(DisplayTier::XL, 32 * GIB),
        32 * MIB
    );
    let workers = recommended_worker_threads();
    assert!((2..=4).contains(&workers), "前台交互工作线程数应受控于 min(物理核数, 4)，实测 {workers}");
}

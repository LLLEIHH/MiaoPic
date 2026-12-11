use super::*;

#[test]
fn display_tier_maps_physical_widths_to_four_buckets() {
    assert_eq!(DisplayTier::from_max_physical_width(1920), DisplayTier::S);
    assert_eq!(DisplayTier::from_max_physical_width(2560), DisplayTier::M);
    assert_eq!(DisplayTier::from_max_physical_width(3840), DisplayTier::L);
    assert_eq!(DisplayTier::from_max_physical_width(5120), DisplayTier::XL);
    assert_eq!(DisplayTier::from_max_physical_width(6016), DisplayTier::XL);

    assert_eq!(DisplayTier::S.base_bucket(ThumbTier::Speed, 1.0), 384);
    assert_eq!(DisplayTier::S.base_bucket(ThumbTier::Quality, 1.25), 512);
    assert_eq!(DisplayTier::M.base_bucket(ThumbTier::Speed, 1.0), 512);
    assert_eq!(DisplayTier::M.base_bucket(ThumbTier::Quality, 1.25), 768);
    assert_eq!(DisplayTier::L.base_bucket(ThumbTier::Speed, 1.5), 512);
    assert_eq!(DisplayTier::L.base_bucket(ThumbTier::Quality, 1.5), 768);
    assert_eq!(DisplayTier::L.base_bucket(ThumbTier::Quality, 2.0), 1024);
    assert_eq!(DisplayTier::XL.base_bucket(ThumbTier::Speed, 2.0), 768);
    assert_eq!(DisplayTier::XL.base_bucket(ThumbTier::Quality, 2.0), 1024);
}

#[test]
fn passthrough_skip_only_applies_to_small_basic_sdr_rasters() {
    // 小 JPG < 512KB 且长边 <= 1024 (L 档) -> 跳过磁盘缩略图
    assert!(should_skip_disk_thumb(
        ImageFormat::Jpeg,
        800,
        600,
        120 * 1024,
        false,
        DisplayTier::L
    ));
    // 同尺寸但体积 >= 512KB -> 不跳过
    assert!(!should_skip_disk_thumb(
        ImageFormat::Png,
        800,
        600,
        512 * 1024,
        false,
        DisplayTier::L
    ));
    // 长边超过 S 档阈值 512 -> 不跳过
    assert!(!should_skip_disk_thumb(
        ImageFormat::Jpeg,
        600,
        400,
        80 * 1024,
        false,
        DisplayTier::S
    ));
    // HDR 基础格式 -> 强制生成 WebP
    assert!(!should_skip_disk_thumb(
        ImageFormat::Png,
        400,
        400,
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
fn normal_aspect_scales_by_long_edge_without_upscaling() {
    let p = plan_thumb_geometry(2000, 1000, 768, ThumbTier::Quality);
    assert_eq!((p.target_w, p.target_h), (768, 384));
    assert!(!p.is_cropped);
    assert!(p.crop_src.is_none());

    let small = plan_thumb_geometry(200, 150, 512, ThumbTier::Speed);
    assert_eq!((small.target_w, small.target_h), (200, 150));
    assert!(!small.is_cropped);
}

#[test]
fn extreme_tall_poster_scales_short_edge_and_top_crops_over_cap() {
    // 1000×8000 (R = 0.125 < 0.4), bucket=512 -> short=384, scaled_h=3072
    // 性能档上限 1600 -> 顶部裁切；质量档上限 3072 -> 不裁切保留完整清晰度
    let speed = plan_thumb_geometry(1000, 8000, 512, ThumbTier::Speed);
    assert_eq!((speed.target_w, speed.target_h), (384, 1600));
    assert!(speed.is_cropped);
    let crop = speed.crop_src.expect("性能档超长图应顶部裁切");
    assert_eq!((crop.x, crop.y, crop.w), (0, 0, 1000));
    assert!(crop.h < 8000 && crop.h > 4000);

    let quality = plan_thumb_geometry(1000, 8000, 512, ThumbTier::Quality);
    assert_eq!((quality.target_w, quality.target_h), (384, 3072));
    assert!(!quality.is_cropped);
    assert!(quality.crop_src.is_none());

    // 1000×12000 在质量档 bucket=768 (short=576 -> scaled_h=6912 > 3072) -> 顶部裁切
    let ultra_tall = plan_thumb_geometry(1000, 12000, 768, ThumbTier::Quality);
    assert_eq!((ultra_tall.target_w, ultra_tall.target_h), (576, 3072));
    assert!(ultra_tall.is_cropped);
    assert_eq!(ultra_tall.crop_src.unwrap().y, 0);
}

#[test]
fn extreme_wide_panorama_center_crops_over_cap() {
    // 10000×1000 (R = 10 > 2.5), bucket=512 (short=384 -> scaled_w=3840)
    let speed = plan_thumb_geometry(10000, 1000, 512, ThumbTier::Speed);
    assert_eq!((speed.target_w, speed.target_h), (1600, 384));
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
    assert_eq!(ThumbTier::Speed.memory_budget_bytes(8 * GIB), 64 * MIB);
    assert_eq!(ThumbTier::Speed.memory_budget_bytes(32 * GIB), 96 * MIB);
    assert_eq!(ThumbTier::Quality.memory_budget_bytes(8 * GIB), 128 * MIB);
    assert_eq!(ThumbTier::Quality.memory_budget_bytes(32 * GIB), 160 * MIB);
    let workers = recommended_worker_threads();
    assert!((2..=4).contains(&workers), "前台交互工作线程数应受控于 min(物理核数, 4)，实测 {workers}");
}

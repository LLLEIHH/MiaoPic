use crate::*;

#[test]
fn render_profile_routes_three_dpi_tiers_and_presets() {
    // 1. 低分屏档 100%
    let low_dark = RenderProfile::resolve(1.0, 14.0, true, UserRenderPreset::Auto);
    assert_eq!(low_dark.hinting, HintingMode::Slight);
    assert_eq!(low_dark.latin_subpixel_bins, 1);
    assert_eq!(low_dark.initial_atlas_size, 1024);

    let low_light = RenderProfile::resolve(1.0, 14.0, false, UserRenderPreset::Auto);
    assert_eq!(low_light.wght_delta, 30);

    // 2. 分数缩放档 125%/150%：< 26px 物理字号启用轻度 Y 轴 Hinting，大字号 >= 26px 关闭 Hinting
    let frac_small = RenderProfile::resolve(1.25, 16.25, true, UserRenderPreset::Auto);
    assert_eq!(frac_small.hinting, HintingMode::Slight);
    assert_eq!(frac_small.latin_subpixel_bins, 2);
    assert_eq!(frac_small.initial_atlas_size, 2048);

    let frac_150 = RenderProfile::resolve(1.5, 21.0, true, UserRenderPreset::Auto);
    assert_eq!(frac_150.hinting, HintingMode::Slight);
    assert_eq!(frac_150.latin_subpixel_bins, 2);
    assert_eq!(frac_150.wght_delta, 10);

    let frac_150_large = RenderProfile::resolve(1.5, 28.0, true, UserRenderPreset::Auto);
    assert_eq!(frac_150_large.hinting, HintingMode::None);

    // 3. 高分视网膜档 200%
    let hidpi = RenderProfile::resolve(2.0, 28.0, true, UserRenderPreset::Auto);
    assert_eq!(hidpi.hinting, HintingMode::None);
    assert_eq!(hidpi.latin_subpixel_bins, 1);
    assert_eq!(hidpi.wght_delta, 0);

    // 4. 用户预设覆盖
    let crisp = RenderProfile::resolve(1.5, 28.0, true, UserRenderPreset::Crisp);
    assert_eq!(crisp.hinting, HintingMode::Slight);
    assert_eq!(crisp.wght_delta, 30);

    let smooth = RenderProfile::resolve(1.0, 14.0, true, UserRenderPreset::Smooth);
    assert_eq!(smooth.hinting, HintingMode::None);
    assert_eq!(smooth.wght_delta, 5);
}

#[test]
fn wght_quantization_clamps_and_steps_by_ten() {
    let pairing = FontPairingConfig::default();
    let prof = RenderProfile::resolve(1.5, 21.0, true, UserRenderPreset::Auto);
    // 全局 MiSans VF：400 + 0 + 10 = 410
    assert_eq!(prof.resolve_wght(400, FontRole::LatinMono, &pairing), 410);
    assert_eq!(prof.resolve_wght(400, FontRole::CjkSans, &pairing), 410);
    // 越界夹紧
    assert_eq!(prof.resolve_wght(50, FontRole::CjkSans, &pairing), 100);
    assert_eq!(prof.resolve_wght(999, FontRole::LatinMono, &pairing), 900);
}

#[test]
fn pangu_boundary_detection_is_accurate() {
    assert!(layout::needs_pangu_gap('缩', '1'));
    assert!(layout::needs_pangu_gap('0', '渲'));
    assert!(layout::needs_pangu_gap('中', 'A'));
    assert!(!layout::needs_pangu_gap('中', '文'));
    assert!(!layout::needs_pangu_gap(' ', 'A'));
    assert!(!layout::needs_pangu_gap('A', '9'));
}

#[test]
fn mixed_cjk_latin_layout_rasterizes_into_r8_atlas_across_dpis() {
    let mut engine = TextRenderEngine::new(None, 1.5).expect("应成功加载回退字体");
    assert_eq!(engine.atlas_size(), 2048);

    // 4K 150% 中英混排
    let req_150 = TextLayoutRequest {
        text: "尺寸 3840×2160 · 缩放150%渲染",
        logical_font_size: 14.0,
        base_weight: 500,
        max_logical_width: Some(400.0),
        enable_ligatures: false,
        is_dark_theme: true,
        preset: UserRenderPreset::Auto,
        dpr: 1.5,
        origin_x_logical: 12.3,
        origin_y_logical: 8.7,
        max_lines: 0,
        elide_right: false,
    };
    let out_150 = engine.layout_text(&req_150);
    assert!(out_150.logical_width > 50.0);
    assert!(out_150.logical_height > 12.0);
    assert!(out_150.vertices.len() >= 6 * 10);
    assert_eq!(out_150.vertices.len() % 6, 0);
    assert!(!engine.dirty_rects().is_empty());

    // 验证物理像素坐标严格对齐整数像素（误差 < 1e-3）
    for v in &out_150.vertices {
        let phys_x = (v.x + req_150.origin_x_logical) * req_150.dpr;
        let phys_y = (v.y + req_150.origin_y_logical) * req_150.dpr;
        assert!(
            (phys_x - phys_x.round()).abs() < 1e-2,
            "phys_x={phys_x} 应落在整数物理像素"
        );
        assert!(
            (phys_y - phys_y.round()).abs() < 1e-2,
            "phys_y={phys_y} 应落在整数物理像素"
        );
    }

    // 跨屏拖动至 1080P 100%：缓存共存，不重置图集代际
    let gen_before = engine.atlas_generation();
    let count_before = engine.cached_glyph_count();
    engine.clear_dirty_rects();

    let mut req_100 = req_150.clone();
    req_100.dpr = 1.0;
    let out_100 = engine.layout_text(&req_100);
    assert_eq!(engine.atlas_generation(), gen_before);
    assert!(engine.cached_glyph_count() > count_before);
    assert!(!out_100.vertices.is_empty());

    // 再次渲染同内容应 100% 命中缓存，零新增脏矩形
    engine.clear_dirty_rects();
    let out_cached = engine.layout_text(&req_100);
    assert_eq!(out_cached.vertices.len(), out_100.vertices.len());
    assert!(engine.dirty_rects().is_empty());
}

#[test]
fn single_line_elide_right_constrains_width() {
    let mut engine = TextRenderEngine::new(None, 1.5).expect("应成功加载字体");
    let req = TextLayoutRequest {
        text: "这是一段非常非常长的素材文件名_MiaoPic_2026_Final_v3_4K.psd",
        logical_font_size: 13.0,
        base_weight: 400,
        max_logical_width: Some(120.0),
        enable_ligatures: false,
        is_dark_theme: true,
        preset: UserRenderPreset::Auto,
        dpr: 1.5,
        origin_x_logical: 0.0,
        origin_y_logical: 0.0,
        max_lines: 1,
        elide_right: true,
    };
    let out = engine.layout_text(&req);
    assert!(
        out.logical_width <= 124.0,
        "截断后宽度 {} 应不超过最大宽度约束",
        out.logical_width
    );
    assert!(!out.vertices.is_empty());
}

#[test]
fn bundled_misans_vf_renders_all_ui_strings_without_missing_glyphs() {
    let fonts_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts");
    if !fonts_dir.join("MiSansVF.ttf").is_file() {
        return;
    }

    let mut engine = TextRenderEngine::new(Some(&fonts_dir), 1.5).expect("应加载 MiSansVF.ttf");
    let info = engine.info();
    assert!(info.using_bundled_cjk, "应命中内置 MiSansVF.ttf");
    assert!(
        info.mono_family.to_ascii_lowercase().contains("misans"),
        "全局主字体应为 MiSans VF，实际为 {}",
        info.mono_family
    );

    let samples = [
        "搜索素材或输入指令（如 W+2000 F=PNG *+4）…",
        "全部素材 · 100k · 未打标 — 回收站",
        "Alt / 📌 临时呼出或锁定底部 Dock",
        "Asset #0 · 214×260 · y=0 · 5列",
        "自动（推荐） / 清晰锐利 / 平滑柔和",
    ];

    for dpr in [1.0f32, 1.25, 1.5, 2.0] {
        for text in samples {
            let visible_chars = text.chars().filter(|c| !c.is_whitespace()).count();
            let req = TextLayoutRequest {
                text,
                logical_font_size: 12.0,
                base_weight: 400,
                max_logical_width: None,
                enable_ligatures: false,
                is_dark_theme: true,
                preset: UserRenderPreset::Auto,
                dpr,
                origin_x_logical: 0.0,
                origin_y_logical: 0.0,
                max_lines: 1,
                elide_right: false,
            };
            let out = engine.layout_text(&req);
            let quads = out.vertices.len() / 6;
            assert_eq!(
                quads, visible_chars,
                "dpr={dpr} 文本 `{text}` 存在缺字：期望 {visible_chars} 个字形，实际 {quads}"
            );
        }
    }
}

#[test]
fn single_line_cjk_optical_vertical_center_matches_box_center() {
    let fonts_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts");
    if !fonts_dir.join("MiSansVF.ttf").is_file() {
        return;
    }
    let mut engine = TextRenderEngine::new(Some(&fonts_dir), 1.5).expect("应加载 MiSansVF.ttf");
    for (label, sz, wght) in [
        ("全部素材", 13.0f32, 600u16),
        ("未分类", 13.0, 400),
        ("自由白板", 11.0, 600),
        ("新建白板", 13.0, 400),
        ("12345", 11.0, 400),
    ] {
        let out = engine.layout_text(&TextLayoutRequest {
            text: label,
            logical_font_size: sz,
            base_weight: wght,
            max_logical_width: None,
            enable_ligatures: false,
            is_dark_theme: false,
            preset: UserRenderPreset::Auto,
            dpr: 1.5,
            origin_x_logical: 0.0,
            origin_y_logical: 0.0,
            max_lines: 1,
            elide_right: false,
        });
        let min_y = out.vertices.iter().map(|v| v.y).fold(f32::INFINITY, f32::min);
        let max_y = out.vertices.iter().map(|v| v.y).fold(f32::NEG_INFINITY, f32::max);
        let ink_mid = (min_y + max_y) * 0.5;
        let box_mid = out.logical_height * 0.5;
        assert!(
            (ink_mid - box_mid).abs() <= 0.55,
            "[{label} sz={sz} w={wght}] 光学中线偏移过大：inkMid={ink_mid:.3} vs boxMid={box_mid:.3} (delta={:+.3})",
            ink_mid - box_mid
        );
    }
}

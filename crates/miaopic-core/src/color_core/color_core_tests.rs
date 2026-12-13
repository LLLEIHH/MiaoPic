use super::*;
use moxcms::{ColorProfile, RenderingIntent};

#[test]
fn builtin_free_cmyk_icc_is_cc0_micro_and_valid() {
    assert_eq!(BUILTIN_FREE_CMYK_ICC.len(), 8464, "内置自由 ICC 应为 8.3KB CC0 微型配置");
    assert_eq!(&BUILTIN_FREE_CMYK_ICC[16..20], b"CMYK");
    icc_store::validate_cmyk_profile(BUILTIN_FREE_CMYK_ICC).expect("内置 CC0 CMYK ICC 必须有效");
}

#[test]
fn builtin_cmyk_converts_real_printing_colors_physically() {
    let cases = [
        ([0u8, 0, 0, 0], "纸白"),
        ([0, 0, 0, 255], "100% 黑"),
        ([255, 0, 0, 0], "100% 青"),
        ([0, 255, 0, 0], "100% 品红"),
        ([0, 0, 255, 0], "100% 黄"),
    ];
    for (cmyk, label) in cases {
        let rgba = convert_cmyk8_to_srgb8(&cmyk, None, Some(BUILTIN_FREE_CMYK_ICC))
            .expect("CMYK8 转换应成功");
        match label {
            "纸白" => assert!(rgba[0] > 240 && rgba[1] > 240 && rgba[2] > 240, "实际 {rgba:?}"),
            "100% 黑" => assert!(rgba[0] < 60 && rgba[1] < 60 && rgba[2] < 60, "实际 {rgba:?}"),
            "100% 青" => {
                assert!(rgba[0] < 40 && (150..205).contains(&rgba[1]) && rgba[2] > 210, "实际 {rgba:?}");
                assert_ne!(&rgba[..3], &[0, 255, 255], "绝不能退化为裸反相公式");
            }
            "100% 品红" => {
                assert!(rgba[0] > 215 && rgba[1] < 40 && (115..160).contains(&rgba[2]), "实际 {rgba:?}");
            }
            "100% 黄" => {
                assert!(rgba[0] > 240 && rgba[1] > 220 && rgba[2] < 35, "实际 {rgba:?}");
            }
            _ => {}
        }
        assert_eq!(rgba[3], 255);
    }
}

#[test]
fn wide_gamut_display_p3_red_uses_oklch_soft_compression_and_preserves_alpha() {
    let p3_icc = ColorProfile::new_display_p3().encode().expect("应能编码 Display P3 ICC");
    let mut px = vec![255u8, 0, 0, 128, 128, 128, 128, 200];
    let applied = convert_rgba8_icc_to_srgb8_inplace(&mut px, &p3_icc);
    assert!(applied, "Display P3 ICC 应执行色彩变换");
    // 透明度必须无损保留
    assert_eq!(px[3], 128);
    assert_eq!(px[7], 200);
    // 中性灰转换前后仍应接近中性灰
    assert!((i32::from(px[4]) - i32::from(px[5])).abs() <= 2);
    assert!((i32::from(px[5]) - i32::from(px[6])).abs() <= 2);
    // 高饱和 P3 纯红（亮度高于 sRGB 红）经 OkLCh 保亮度保色相软膝收敛后仍为强红色（非硬裁切归零、非偏紫）
    assert!(
        px[0] > 235 && px[1] < 80 && px[2] < 80 && px[0] > px[1] + 150,
        "P3 红输出异常: {:?}",
        &px[..4]
    );
}

#[test]
fn srgb_identity_icc_is_bypassed_without_mutation() {
    let srgb_icc = ColorProfile::new_srgb().encode().expect("应能编码 sRGB ICC");
    assert!(ColorCore::is_identity_srgb_icc(&srgb_icc));
    let mut px = vec![12u8, 34, 56, 78];
    assert!(!convert_rgba8_icc_to_srgb8_inplace(&mut px, &srgb_icc));
    assert_eq!(px, vec![12, 34, 56, 78]);
}

#[test]
fn build_3d_lut_and_strip_for_display_p3_screen() {
    let p3_icc = ColorProfile::new_display_p3().encode().expect("Display P3 ICC");
    let lut = build_3d_lut_33_f32(
        WorkingSpace::Srgb8,
        &p3_icc,
        None,
        RenderingIntent::RelativeColorimetric,
    )
    .expect("sRGB -> Display P3 3D LUT 烘培应成功");
    assert_eq!(lut.len(), 33 * 33 * 33 * 4);

    // sRGB 纯红 (r=32, g=0, b=0) 映射到更广的 Display P3 屏幕时，R 应低于 1.0 且含少量 G 补偿，防止过饱和！
    let red_idx = 32 * 4;
    assert!(lut[red_idx] < 0.96 && lut[red_idx] > 0.85, "P3 屏纯红 R 应收缩防过饱和: {}", lut[red_idx]);
    assert!(lut[red_idx + 1] > 0.15 && lut[red_idx + 1] < 0.30, "P3 屏纯红应带绿色分量补偿: {}", lut[red_idx + 1]);

    // 2D Strip 缓存校验
    let strip = build_srgb_to_screen_strip_rgba8(&p3_icc).expect("2D Strip LUT 应成功");
    assert_eq!(strip.len(), (LUT_STRIP_WIDTH * LUT_STRIP_HEIGHT * 4) as usize);
    // 像素 (x = 0*33 + 32, y = 0) 对应纯红
    let px_off = 32 * 4;
    assert!(strip[px_off] < 245 && strip[px_off + 1] > 35, "Strip 纯红防过饱和值异常: {:?}", &strip[px_off..px_off + 4]);
    assert_eq!(strip[px_off + 3], 255);
}

#[test]
fn soft_proof_3d_lut_chains_bidirectional_profile_and_rejects_one_way_micro() {
    let srgb_icc = ColorProfile::new_srgb().encode().expect("sRGB ICC");
    let p3_icc = ColorProfile::new_display_p3().encode().expect("Display P3 ICC");

    // 1) 双向 Profile（如 sRGB 软打样到 Display P3 屏）应顺利链式烘培
    let lut = build_3d_lut_33_f32(
        WorkingSpace::LinearDisplayP3Fp16,
        &p3_icc,
        Some(&srgb_icc),
        RenderingIntent::RelativeColorimetric,
    )
    .expect("Linear P3 -> sRGB 软打样 -> P3 3D LUT 应成功");
    assert_eq!(lut.len(), 33 * 33 * 33 * 4);
    let white_idx = (32 * 33 * 33 + 32 * 33 + 32) * 4;
    assert!(lut[white_idx] > 0.90 && lut[white_idx + 1] > 0.90 && lut[white_idx + 2] > 0.90);

    // 2) 8KB 精简内置 CMYK 为单向 InputClass (scnr)，软打样时应返回明确中文提示而非崩溃
    let err = build_3d_lut_33_f32(
        WorkingSpace::LinearDisplayP3Fp16,
        &srgb_icc,
        Some(BUILTIN_FREE_CMYK_ICC),
        RenderingIntent::Perceptual,
    )
    .expect_err("单向 scnr 微型 CMYK 缺少 BToA 应给出清晰提示");
    assert!(err.contains("BToA"), "错误提示应说明缺少双向 BToA: {err}");
}

#[test]
fn tpdf_dither_is_deterministic_and_bounded() {
    let a = tpdf_dither_u8(0.5, 12345);
    let b = tpdf_dither_u8(0.5, 12345);
    assert_eq!(a, b);
    assert!((126..=129).contains(&a));
    assert_eq!(tpdf_dither_u8(0.0, 7), 0);
    assert_eq!(tpdf_dither_u8(1.0, 7), 255);
}

#[test]
fn user_icc_import_copies_valid_profile_and_rejects_rgb() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("my_press.icc");
    std::fs::write(&src, BUILTIN_FREE_CMYK_ICC).unwrap();
    let user_dir = dir.path().join("user_icc");

    let (desc, dst) = icc_store::copy_user_icc_into_dir(&src, &user_dir).expect("合法 CMYK ICC 应导入成功");
    assert!(!desc.is_empty());
    assert!(dst.is_file());

    let rgb_src = dir.path().join("srgb.icc");
    std::fs::write(&rgb_src, ColorProfile::new_srgb().encode().unwrap()).unwrap();
    assert!(icc_store::copy_user_icc_into_dir(&rgb_src, &user_dir).is_err());
}

#[test]
fn webp_iccp_chunk_extraction_works() {
    let icc_payload = b"FAKE_ICC_DATA";
    let mut riff = Vec::new();
    riff.extend_from_slice(b"RIFF");
    riff.extend_from_slice(&0u32.to_le_bytes());
    riff.extend_from_slice(b"WEBP");
    riff.extend_from_slice(b"ICCP");
    riff.extend_from_slice(&(icc_payload.len() as u32).to_le_bytes());
    riff.extend_from_slice(icc_payload);
    riff.push(0); // padding byte for odd length
    assert_eq!(extract_webp_icc(&riff).as_deref(), Some(icc_payload.as_slice()));
}

#[test]
fn is_identity_srgb_icc_rejects_monitor_profile_with_srgb_substring() {
    let std_srgb = ColorProfile::new_srgb().encode().expect("encode std sRGB");
    assert!(
        ColorCore::is_identity_srgb_icc(&std_srgb),
        "标准 sRGB ICC 应被判定为恒等 sRGB"
    );

    let p3 = ColorProfile::new_display_p3().encode().expect("encode Display P3");
    assert!(
        !ColorCore::is_identity_srgb_icc(&p3),
        "Display P3 绝不得被判定为恒等 sRGB"
    );

    // 构造 desc 为 "Dell U2723QE sRGB Mode" 的显示器配置文件桩
    let desc_ascii = b"Dell U2723QE sRGB Mode\0";
    let mut monitor_icc = vec![0u8; 200];
    monitor_icc[0..4].copy_from_slice(&200u32.to_be_bytes());
    monitor_icc[36..40].copy_from_slice(b"acsp");
    monitor_icc[128..132].copy_from_slice(&1u32.to_be_bytes());
    monitor_icc[132..136].copy_from_slice(b"desc");
    monitor_icc[136..140].copy_from_slice(&144u32.to_be_bytes());
    monitor_icc[140..144].copy_from_slice(&((12 + desc_ascii.len()) as u32).to_be_bytes());
    monitor_icc[144..148].copy_from_slice(b"desc");
    monitor_icc[152..156].copy_from_slice(&(desc_ascii.len() as u32).to_be_bytes());
    monitor_icc[156..156 + desc_ascii.len()].copy_from_slice(desc_ascii);
    assert!(
        !ColorCore::is_identity_srgb_icc(&monitor_icc),
        "含 'sRGB' 子串的显示器校色配置（如 Dell U2723QE sRGB Mode）不得误判为恒等 sRGB"
    );
}

use super::*;

#[test]
fn builtin_profile_is_present_and_valid() {
    assert!(!BUILTIN_CMYK_ICC.is_empty(), "内置 CMYK profile 不应为空");
    validate_cmyk_profile(BUILTIN_CMYK_ICC).expect("内置 profile 必须是合法 CMYK");
}

#[test]
fn builtin_profile_header_is_cmyk() {
    // ICC 头部第 16..20 字节是色彩空间签名
    assert_eq!(&BUILTIN_CMYK_ICC[16..20], b"CMYK");
    // GRACoL2013 是输出设备类（prtr）
    assert_eq!(
        &BUILTIN_CMYK_ICC[12..16],
        b"prtr",
        "GRACoL2013 应为 OutputClass"
    );
}

/// 校验内置的是 GRACoL2013_CRPC6 而非其它 profile。
///
/// Profile ID 是 ICC 规范定义的 MD5 摘要（头部偏移 84..100），
/// 可与官方注册库页面核对。
#[test]
fn builtin_profile_id_matches_official_gracol() {
    const EXPECTED: [u8; 16] = [
        0x97, 0x8f, 0x11, 0xfd, 0x92, 0x02, 0xf7, 0xde, 0x7a, 0xcf, 0x16, 0xac, 0xc3, 0x55, 0x75,
        0x0a,
    ];
    assert_eq!(
        &BUILTIN_CMYK_ICC[84..100],
        &EXPECTED,
        "Profile ID 必须与 registry.color.org 上的 GRACoL2013_CRPC6 一致"
    );
}

#[test]
fn builtin_profile_is_gracol_not_simplified() {
    // GRACoL2013 完整版约 3.4 MB；精简版 CGATS001 只有 8 KB
    assert!(
        BUILTIN_CMYK_ICC.len() > 1_000_000,
        "内置应为完整版 GRACoL（3.4MB），实际 {} 字节",
        BUILTIN_CMYK_ICC.len()
    );
}

#[test]
fn default_icc_never_returns_none() {
    // 内置兜底保证必定有值
    let icc = default_cmyk_icc();
    assert!(!icc.is_empty());
    validate_cmyk_profile(icc).expect("默认 profile 必须合法");
}

#[test]
fn default_icc_is_cached() {
    let a = default_cmyk_icc();
    let b = default_cmyk_icc();
    assert_eq!(a.len(), b.len());
    assert!(std::ptr::eq(a, b), "两次调用应返回同一份缓存");
}

#[test]
fn pick_prefers_embedded_valid_profile() {
    let embedded = BUILTIN_CMYK_ICC;
    let picked = pick_cmyk_icc(Some(embedded));
    assert_eq!(picked.len(), embedded.len());
}

#[test]
fn pick_skips_invalid_embedded() {
    // 垃圾数据作为内嵌 profile 时必须被跳过，退回默认
    let garbage = b"this is definitely not an ICC profile";
    let picked = pick_cmyk_icc(Some(garbage));
    validate_cmyk_profile(picked).expect("应退回合法的默认 profile");
    assert_ne!(picked.len(), garbage.len());
}

#[test]
fn pick_handles_empty_embedded() {
    let picked = pick_cmyk_icc(Some(&[]));
    validate_cmyk_profile(picked).expect("空内嵌应退回默认");
}

#[test]
fn pick_handles_none_embedded() {
    let picked = pick_cmyk_icc(None);
    validate_cmyk_profile(picked).expect("None 应退回默认");
}

#[test]
fn validate_rejects_garbage() {
    assert!(matches!(
        validate_cmyk_profile(b"garbage"),
        Err(IccError::Invalid(_))
    ));
}

#[test]
fn validate_rejects_empty() {
    assert!(matches!(
        validate_cmyk_profile(&[]),
        Err(IccError::Invalid(_))
    ));
}

#[test]
fn validate_rejects_rgb_profile() {
    // 把 CMYK 签名的 profile 头部改成 RGB，应被色彩空间校验拒绝
    let mut fake = BUILTIN_CMYK_ICC.to_vec();
    fake[16..20].copy_from_slice(b"RGB ");
    match validate_cmyk_profile(&fake) {
        Err(IccError::Invalid(m)) => {
            assert!(
                m.contains("CMYK") || m.contains("RGB"),
                "错误应说明色彩空间: {m}"
            );
        }
        Ok(()) => panic!("RGB 签名的 profile 不应通过 CMYK 校验"),
        Err(e) => panic!("非预期错误: {e}"),
    }
}

#[test]
fn error_messages_are_actionable() {
    let m = IccError::Missing("缺文件".into());
    assert!(m.to_string().contains("CMYK ICC"));

    let i = IccError::Invalid("坏了".into());
    assert!(i.to_string().contains("无效"));
}

/// 验证内置 profile 对典型印刷色的转换结果落在物理合理区间。
///
/// 这是防止「用了错误 profile 却不报错」的关键测试：
/// 印刷色域远小于 sRGB，100% 青不可能变成纯青 `(0,255,255)`。
#[test]
fn converting_real_cmyk_values_gives_physical_results() {
    use lcms2::{Intent, PixelFormat, Profile, Transform};

    let cmyk = Profile::new_icc(BUILTIN_CMYK_ICC).expect("内置 profile 应可解析");
    let srgb = Profile::new_srgb();
    let t = Transform::<u8, u8>::new(
        &cmyk,
        PixelFormat::CMYK_8,
        &srgb,
        PixelFormat::RGB_8,
        Intent::Perceptual,
    )
    .expect("应能建立 CMYK->sRGB 变换");

    let cases: [([u8; 4], &str); 5] = [
        ([0, 0, 0, 0], "纸白"),
        ([0, 0, 0, 255], "100% 黑"),
        ([255, 0, 0, 0], "100% 青"),
        ([0, 255, 0, 0], "100% 品红"),
        ([0, 0, 255, 0], "100% 黄"),
    ];

    for (cmyk_val, label) in cases {
        let src = cmyk_val.to_vec();
        let mut dst = vec![0u8; 3];
        t.transform_pixels(&src, &mut dst);

        match label {
            "纸白" => assert!(
                dst.iter().all(|&v| v > 240),
                "纸白应接近 (255,255,255)，实际 {dst:?}"
            ),
            "100% 黑" => assert!(
                dst.iter().all(|&v| v < 60),
                "100% 黑应接近纯黑，实际 {dst:?}"
            ),
            "100% 青" => {
                // 真实印刷青约 (0,160~175,225~245)，绝不能是纯青 (0,255,255)
                assert!(
                    dst[0] < 30 && (150..200).contains(&dst[1]) && dst[2] > 210,
                    "100% 青应落在印刷色域内（约 0,165,229），实际 {dst:?}"
                );
                assert_ne!(dst, [0, 255, 255], "不应退化为朴素反相公式");
            }
            "100% 品红" => {
                assert!(
                    dst[0] > 220 && dst[1] < 30 && (120..150).contains(&dst[2]),
                    "100% 品红应约 (237,7,131)，实际 {dst:?}"
                );
            }
            "100% 黄" => {
                assert!(
                    dst[0] > 240 && dst[1] > 220 && dst[2] < 30,
                    "100% 黄应约 (255,240,0)，实际 {dst:?}"
                );
            }
            _ => {}
        }
    }
}

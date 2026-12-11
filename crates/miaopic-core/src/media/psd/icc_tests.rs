use super::*;

#[test]
fn builtin_profile_is_present_and_valid() {
    assert!(!BUILTIN_CMYK_ICC.is_empty(), "内置 CMYK profile 不应为空");
    validate_cmyk_profile(BUILTIN_CMYK_ICC).expect("内置 profile 必须是合法 CMYK");
}

#[test]
fn builtin_profile_header_is_cmyk() {
    // ICC 头部第 16..20 字节是色彩空间签名，36..40 是 'acsp' 魔数
    assert_eq!(&BUILTIN_CMYK_ICC[16..20], b"CMYK");
    assert_eq!(&BUILTIN_CMYK_ICC[36..40], b"acsp");
    // CGATS001Compat-v2-micro.icc 为单向精简 CMYK→PCS 输入配置（scnr），专用于零体积 CMYK 解码兜底
    assert!(
        &BUILTIN_CMYK_ICC[12..16] == b"scnr" || &BUILTIN_CMYK_ICC[12..16] == b"prtr",
        "内置自由 CMYK 应为合法 Input/Output Profile Class，实际 {:?}",
        &BUILTIN_CMYK_ICC[12..16]
    );
}

#[test]
fn builtin_profile_is_lightweight_cc0_gpl_compliant() {
    // 内置兜底为 8.3 KB CC0-1.0 CGATS001Compat-v2-micro.icc（严禁随包夹带 3.4 MB 专有 GRACoL2013）
    assert!(
        BUILTIN_CMYK_ICC.len() > 2_048 && BUILTIN_CMYK_ICC.len() < 32_768,
        "内置 CMYK ICC 应为精简 CC0-1.0 版本（~8.3 KB），实际 {} 字节",
        BUILTIN_CMYK_ICC.len()
    );
}

#[test]
fn default_icc_never_returns_none() {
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
    let mut fake = BUILTIN_CMYK_ICC.to_vec();
    fake[16..20].copy_from_slice(b"RGB ");
    match validate_cmyk_profile(&fake) {
        Err(IccError::Invalid(m)) => {
            assert!(
                m.contains("CMYK") || m.contains("Rgb") || m.contains("RGB"),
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

/// 验证内置自由 CC0 CMYK ICC 经纯 Rust `moxcms` 转换的印刷色落在物理合理区间。
#[test]
fn converting_real_cmyk_values_gives_physical_results() {
    let cases: [([u8; 4], &str); 5] = [
        ([0, 0, 0, 0], "纸白"),
        ([0, 0, 0, 255], "100% 黑"),
        ([255, 0, 0, 0], "100% 青"),
        ([0, 255, 0, 0], "100% 品红"),
        ([0, 0, 255, 0], "100% 黄"),
    ];

    for (cmyk_val, label) in cases {
        let rgba = crate::color_core::convert_cmyk8_to_srgb8(
            &cmyk_val,
            None,
            Some(BUILTIN_CMYK_ICC),
        )
        .expect("内置 CC0 CMYK 变换应成功");
        let dst = &rgba[0..3];

        match label {
            "纸白" => assert!(
                dst.iter().all(|&v| v > 235),
                "纸白应接近 (255,255,255)，实际 {dst:?}"
            ),
            "100% 黑" => assert!(
                dst.iter().all(|&v| v < 70),
                "100% 黑应接近纯黑，实际 {dst:?}"
            ),
            "100% 青" => {
                assert!(
                    dst[0] < 45 && (135..210).contains(&dst[1]) && dst[2] > 195,
                    "100% 青应落在印刷色域内，实际 {dst:?}"
                );
                assert_ne!(dst, &[0, 255, 255], "不应退化为朴素反相公式");
            }
            "100% 品红" => {
                assert!(
                    dst[0] > 200 && dst[1] < 55 && (105..175).contains(&dst[2]),
                    "100% 品红应落在印刷色域内，实际 {dst:?}"
                );
            }
            "100% 黄" => {
                assert!(
                    dst[0] > 235 && dst[1] > 205 && dst[2] < 55,
                    "100% 黄应落在印刷色域内，实际 {dst:?}"
                );
            }
            _ => {}
        }
    }
}

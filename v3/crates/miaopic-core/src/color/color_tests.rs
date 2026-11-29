//! `color` 模块测试：sRGB→Lab 换算、十六进制解析、预设色名。

use super::*;

/// 浮点比较（色彩换算精度到小数后几位就够）。
#[track_caller]
fn close(a: f64, b: f64, tol: f64) {
    assert!(
        (a - b).abs() <= tol,
        "期望 {b}±{tol}，实际 {a}（差 {}）",
        (a - b).abs()
    );
}

#[test]
fn hex_with_hash_and_without_are_equivalent() {
    assert_eq!(parse_hex("#FF5500"), Some((255, 85, 0)));
    assert_eq!(parse_hex("FF5500"), Some((255, 85, 0)));
    assert_eq!(parse_hex("#ff5500"), Some((255, 85, 0)));
    assert_eq!(parse_hex("  #FF5500  "), Some((255, 85, 0)));
}

#[test]
fn short_hex_expands() {
    assert_eq!(parse_hex("#ABC"), Some((0xAA, 0xBB, 0xCC)));
    assert_eq!(parse_hex("#f0f"), Some((0xFF, 0x00, 0xFF)));
}

#[test]
fn invalid_hex_is_rejected_not_guessed() {
    // 8 位（含 alpha）不静默截断 —— 打错字时给「差不多」的结果更难排查
    assert_eq!(parse_hex("#FF5500FF"), None);
    assert_eq!(parse_hex("#GGGGGG"), None);
    assert_eq!(parse_hex(""), None);
    assert_eq!(parse_hex("#12"), None);
}

#[test]
fn pure_white_maps_to_l100() {
    let lab = rgb_to_lab(255, 255, 255);
    close(lab.l, 100.0, 0.02);
    close(lab.a, 0.0, 0.02);
    close(lab.b, 0.0, 0.02);
}

#[test]
fn pure_black_maps_to_l0() {
    let lab = rgb_to_lab(0, 0, 0);
    close(lab.l, 0.0, 0.001);
    close(lab.a, 0.0, 0.001);
    close(lab.b, 0.0, 0.001);
}

#[test]
fn mid_gray_has_zero_chroma() {
    let lab = rgb_to_lab(128, 128, 128);
    // 灰阶的 a/b 必须是 0（这是 CIELAB 的定义性质，也是「搜灰不该命中绿」的基础）
    close(lab.a, 0.0, 0.02);
    close(lab.b, 0.0, 0.02);
    assert!(lab.l > 40.0 && lab.l < 60.0, "中灰的 L 应在 40~60，实际 {}", lab.l);
}

#[test]
fn known_reference_colors_match_published_values() {
    // 参考值来自 sRGB→CIELAB(D65) 标准换算表
    let red = rgb_to_lab(255, 0, 0);
    close(red.l, 53.24, 0.1);
    close(red.a, 80.09, 0.1);
    close(red.b, 67.20, 0.1);

    let green = rgb_to_lab(0, 255, 0);
    close(green.l, 87.73, 0.1);
    close(green.a, -86.18, 0.1);
    close(green.b, 83.18, 0.1);

    let blue = rgb_to_lab(0, 0, 255);
    close(blue.l, 32.30, 0.1);
    close(blue.a, 79.19, 0.1);
    close(blue.b, -107.86, 0.1);
}

#[test]
fn delta_e_is_zero_for_same_color() {
    let lab = rgb_to_lab(120, 80, 200);
    close(lab.delta_e(lab), 0.0, 1e-9);
}

#[test]
fn delta_e_matches_perceptual_expectation() {
    // 「深灰 vs 稍浅灰」的差异必须显著小于「红 vs 绿」
    let dark = rgb_to_lab(32, 32, 32);
    let light = rgb_to_lab(48, 48, 48);
    let red = rgb_to_lab(255, 0, 0);
    let green = rgb_to_lab(0, 255, 0);

    assert!(
        dark.delta_e(light) < red.delta_e(green),
        "灰阶间的 ΔE 应远小于红绿之间：{} vs {}",
        dark.delta_e(light),
        red.delta_e(green)
    );
}

#[test]
fn named_colors_resolve() {
    let warm = parse_color("暖黄");
    assert!(warm.is_some(), "预设色名应可解析");

    // 色名是「族中心」，不要求与某个具体 hex 精确相等 ——
    // 只要求落在族内（阈值内），且与真正跨族的色拉开
    let same_family = parse_color("#F8D25A").expect("hex 应可解析");
    assert!(
        warm.unwrap().delta_e(same_family) < crate::search::sql::COLOR_NAME_DELTA_E_MAX,
        "暖黄与同族 hex 的距离应在阈值内"
    );

    let blue = parse_color("蓝").unwrap();
    assert!(
        warm.unwrap().delta_e(blue) > crate::search::sql::COLOR_NAME_DELTA_E_MAX * 2.0,
        "暖黄与蓝必须明显分开"
    );

    assert!(parse_color("灰").is_some());
    assert!(parse_color("藏蓝").is_some());
}

#[test]
fn preset_lookup_is_case_and_space_tolerant() {
    // 大小写不敏感 + 首尾空白忽略
    let a = parse_color("天蓝");
    let b = parse_color(" 天蓝 ");
    assert_eq!(a.map(|l| (l.l as i64, l.a as i64)), b.map(|l| (l.l as i64, l.a as i64)));
}

#[test]
fn unknown_color_name_is_rejected() {
    assert_eq!(parse_color("这个颜色不存在"), None);
    assert_eq!(parse_color(""), None);
}

#[test]
fn presets_are_unique_by_name() {
    let names = preset_names();
    let mut sorted = names.clone();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(names.len(), sorted.len(), "预设色名不应重复");
}

/// 各色族的代表色 —— 用于验证「预设中心能覆盖整族」。
///
/// 每项是 `(色名, 族内代表色列表)`。代表色取自设计/摄影语境下
/// 该色名的常见实感色，不是精确色（那正是「族」的含义）。
#[allow(clippy::type_complexity)]
const FAMILY_SAMPLES: &[(&str, &[(u8, u8, u8)])] = &[
    (
        "红",
        &[
            (220, 38, 38),  // 大红
            (185, 28, 28),  // 深红
            (239, 68, 68),  // 亮红
        ],
    ),
    (
        "暖黄",
        &[
            (248, 210, 90),  // 族中心
            (240, 210, 60),  // 饱和暖黄
            (250, 204, 21),  // 金黄
            (253, 224, 71),  // 柠檬黄
        ],
    ),
    (
        "蓝",
        &[
            (35, 80, 210),   // 族中心
            (30, 60, 200),   // 中蓝
            (29, 78, 216),   // 深中蓝
            (37, 99, 235),   // 亮蓝
        ],
    ),
    (
        "绿",
        &[
            (34, 160, 72),   // 族中心
            (22, 163, 74),   // 标准绿
            (21, 128, 61),   // 深绿
        ],
    ),
    (
        "灰",
        &[
            (128, 128, 128), // 族中心
            (156, 163, 175), // 偏浅
            (107, 114, 128), // 偏深
        ],
    ),
];

#[test]
fn presets_cover_their_family() {
    // 族内代表色到中心的 ΔE 必须落在色名检索阈值内，
    // 否则用户搜「暖黄」会漏掉大量正常的暖黄素材
    let limit = crate::search::sql::COLOR_NAME_DELTA_E_MAX;

    for (name, samples) in FAMILY_SAMPLES {
        let center = parse_color(name).unwrap_or_else(|| panic!("预设 {name} 应存在"));
        for (r, g, b) in *samples {
            let d = center.delta_e(rgb_to_lab(*r, *g, *b));
            assert!(
                d < limit,
                "「{name}」族内色 rgb({r},{g},{b}) 到中心的 ΔE={d:.1}，\
                 超出阈值 {limit} —— 预设中心选偏了或需要扩大族覆盖"
            );
        }
    }
}

/// 色相族分组。
///
/// ## 为什么需要「族」这个概念
///
/// 色名表本身是**密集**的：相邻色名天然接近（「灰」与「浅灰」只差
/// 明度、「蓝」与「紫」是相邻色相）。若要求任意两个色名都远离，
/// 这张表根本不可能成立 —— 那是错的判据。
///
/// 真正该守的性质是：**A 族的代表色不能落进 B 族色名的检索阈值内**。
/// 也就是「搜蓝不该得紫」，而不是「蓝与紫必须差 2 倍阈值」。
const HUE_GROUPS: &[(&str, &[&str])] = &[
    (
        "暖",
        &[
            "红", "大红", "橙", "橘", "琥珀", "金", "黄", "暖黄", "柠檬黄", "米黄", "米色", "卡其",
            "棕", "咖啡", "玫红", "酒红", "粉",
        ],
    ),
    ("绿", &["绿", "草绿", "墨绿", "青"]),
    ("蓝", &["蓝", "天蓝", "藏蓝"]),
    ("紫", &["紫"]),
    ("中性", &["白", "灰", "浅灰", "深灰", "黑"]),
];

/// 每族的代表色（用于验证「不会串到别的族去」）。
const GROUP_SAMPLES: &[(&str, (u8, u8, u8))] = &[
    ("暖黄", (240, 210, 60)),
    ("黄", (250, 204, 21)),
    ("红", (220, 38, 38)),
    ("橙", (249, 115, 22)),
    ("蓝", (30, 60, 200)),
    ("紫", (139, 92, 246)),
    ("绿", (22, 163, 74)),
    ("青", (20, 184, 166)),
    ("灰", (128, 128, 128)),
    ("粉", (244, 114, 182)),
];

fn group_of(name: &str) -> Option<&'static str> {
    HUE_GROUPS
        .iter()
        .find(|(_, members)| members.contains(&name))
        .map(|(g, _)| *g)
}

#[test]
fn cross_hue_groups_do_not_collide() {
    // ★ 新增色名 / 调整中心时必须过这一关：
    // 某族的代表色，不能落进**其它族**任何色名的检索阈值内。
    //
    // 违反它就意味着「搜蓝得紫」「搜黄得绿」这种用户立刻能察觉的错误。
    let limit = crate::search::sql::COLOR_NAME_DELTA_E_MAX;

    for (sample_name, (r, g, b)) in GROUP_SAMPLES {
        let lab = rgb_to_lab(*r, *g, *b);
        let home = group_of(sample_name)
            .unwrap_or_else(|| panic!("样本 {sample_name} 未归入任何色族"));

        for (other_group, members) in HUE_GROUPS {
            if *other_group == home {
                continue;
            }
            for name in *members {
                let center = parse_color(name)
                    .unwrap_or_else(|| panic!("预设 {name} 应存在"));
                let d = lab.delta_e(center);
                assert!(
                    d >= limit,
                    "「{sample_name}」族的代表色 rgb({r},{g},{b}) 落进了异族色名\
                     「{name}」的阈值内（ΔE={d:.1} < {limit}）—— \
                     会出现串族误命中。请把「{name}」的族中心挪开。"
                );
            }
        }
    }
}

#[test]
fn same_group_aliases_stay_close() {
    // 反向保护：同族别名必须互相落在阈值内，否则「搜暖黄」查不到
    // 被标成「金黄」语义的素材，用户会以为预设失效
    let limit = crate::search::sql::COLOR_NAME_DELTA_E_MAX;
    let pairs = [("暖黄", "黄"), ("红", "大红"), ("橙", "橘"), ("米黄", "米色")];

    for (a, b) in pairs {
        let (la, lb) = (parse_color(a).unwrap(), parse_color(b).unwrap());
        assert!(
            la.delta_e(lb) < limit,
            "同族别名「{a}」与「{b}」相距 {:.1}，超过阈值 {limit}",
            la.delta_e(lb)
        );
    }
}

#[test]
fn hex_tolerance_is_stricter_than_name_tolerance() {
    // hex 是精确色、色名是族 —— 前者必须更严，否则吸色检索失去意义。
    // 用运行时读取（而非 `const` 断言）避免 clippy 的
    // `assertions_on_constants`：这两个值会随实测数据调整，
    // 断言必须在每次运行时真的检查。
    let hex = crate::search::sql::COLOR_HEX_DELTA_E_MAX;
    let name = crate::search::sql::COLOR_NAME_DELTA_E_MAX;
    assert!(
        hex < name,
        "hex 容差（{hex}）必须严格小于色名容差（{name}）"
    );
}

#[test]
fn hex_takes_priority_over_preset_names() {
    // `#FF5500` 既不是色名也不是数字，应走 hex 分支
    let lab = parse_color("#FF5500").expect("hex 应可解析");
    let expect = rgb_to_lab(255, 85, 0);
    close(lab.l, expect.l, 1e-9);
}

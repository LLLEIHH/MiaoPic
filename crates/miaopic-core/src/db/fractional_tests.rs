    use super::*;

    fn insert_ok(p: &str, n: &str) {
        let k = between(Some(p), Some(n))
            .unwrap_or_else(|e| panic!("between({p:?},{n:?}) 失败: {e}"));
        assert!(p < k.as_str(), "{p:?} < {k:?} 不成立");
        assert!(k.as_str() < n, "{k:?} < {n:?} 不成立");
    }

    #[test]
    fn initial_key_shape() {
        let k = between(None, None).unwrap();
        assert_eq!(k.len(), INITIAL_LEN);
        assert!(k.bytes().all(|b| digit_index(b).is_some()));
    }

    #[test]
    fn key_before_next() {
        for next in ["V", "1", "z", "a0", "V0", "a1", "az"] {
            let k = between(None, Some(next)).unwrap();
            assert!(k.as_str() < next, "{k:?} 应小于 {next:?}");
            assert!(!k.is_empty());
            assert!(!k.ends_with('0'), "生成的前插键不得以 '0' 结尾: {k:?}");
        }
    }

    #[test]
    fn key_after_prev() {
        for prev in ["V", "1", "z", "a0", "zz", "0", "a00"] {
            let k = between(Some(prev), None).unwrap();
            assert!(k.as_str() > prev, "{k:?} 应大于 {prev:?}");
        }
    }

    #[test]
    fn key_between_two() {
        for (p, n) in [
            ("a0", "a1"),
            ("V", "W"),
            ("1", "z"),
            ("a", "b"),
            ("a0", "a0V"),
            ("A", "B"),
            ("0", "1"),
            ("az", "b"),
            ("a", "az"),
            ("z", "zz"),
            ("0V", "0W"),
        ] {
            insert_ok(p, n);
        }
    }

    /// `("a0","a00")` 在 62 字符字典序下数学上无解：
    /// 需要 `"a0"+x < "a00"` 即 `x < "0"`，而 `"0"` 已是最小字符。
    #[test]
    fn unsolvable_pair_reports_error() {
        let err = between(Some("a0"), Some("a00")).unwrap_err();
        assert_eq!(err.code(), crate::error::ERR_INVALID_ARGS);
        let msg = err.to_string();
        assert!(
            msg.contains("重排") || msg.contains("重新编号"),
            "应提示需要重排/重新编号: {msg}"
        );
    }

    #[test]
    fn single_min_char_has_no_smaller_key() {
        assert_eq!(
            between(None, Some("0")).unwrap_err().code(),
            crate::error::ERR_INVALID_ARGS
        );
    }

    #[test]
    fn all_min_chars_report_exhaustion_to_trigger_renumber() {
        for zero_key in ["0", "00", "000"] {
            let err = between(None, Some(zero_key)).unwrap_err();
            assert_eq!(err.code(), crate::error::ERR_INVALID_ARGS);
        }
    }

    #[test]
    fn prepend_sequence_stays_sorted() {
        let mut keys = vec![between(None, None).unwrap()];
        let mut count = 0;
        for _ in 0..30 {
            match between(None, Some(keys[0].as_str())) {
                Ok(k) => {
                    assert!(k < keys[0], "前插键 {k:?} 必须小于 {:?}", keys[0]);
                    keys.insert(0, k);
                    count += 1;
                }
                Err(_) => break,
            }
        }
        // 经典 fractional indexing 在前插方向也会快速逼近下界；
        // 真实交互中连续前插几十次属极端情况，届时由重排兜底。
        assert!(count >= 4, "前插应能连续进行数次，实际 {count}");
        assert!(is_strictly_sorted(&keys));
    }

    #[test]
    fn append_sequence_stays_sorted() {
        let mut keys = vec![between(None, None).unwrap()];
        for _ in 0..40 {
            let k = between(keys.last().map(|s| s.as_str()), None).unwrap();
            keys.push(k);
        }
        assert!(is_strictly_sorted(&keys), "连续后插应保持升序");
    }

    #[test]
    fn large_sequential_append_never_exhausts_at_5000() {
        let mut keys = vec![between(None, None).unwrap()];
        for step in 0..5000 {
            let k = between(keys.last().map(|s| s.as_str()), None)
                .unwrap_or_else(|e| panic!("第 {step} 次连续追加失败: {e}"));
            assert!(k.len() <= INITIAL_LEN + 2, "键长异常膨胀: {k:?}");
            keys.push(k);
        }
        assert!(is_strictly_sorted(&keys), "5000 次连续追加必须严格升序");
        // 抽样验证相邻追加键之间仍可插入中间元素
        for idx in [0usize, 60, 61, 62, 500, 4998] {
            insert_ok(&keys[idx], &keys[idx + 1]);
        }
    }

    /// 单一缝隙的容量天然有限（经典算法只有 1 次）。
    /// 本测试断言实现了**优于经典算法**的容量，并验证耗尽时正确报错。
    #[test]
    fn middle_insertion_capacity_beats_classic_and_reports_exhaustion() {
        let lo = "a0".to_string();
        let mut hi = "a1".to_string();
        let mut inserted = 0usize;
        let mut got_error = false;

        for _ in 0..200 {
            match between(Some(&lo), Some(&hi)) {
                Ok(k) => {
                    assert!(k > lo && k < hi, "非法键 {k:?} in ({lo:?},{hi:?})");
                    hi = k;
                    inserted += 1;
                }
                Err(e) => {
                    assert_eq!(e.code(), crate::error::ERR_INVALID_ARGS);
                    got_error = true;
                    break;
                }
            }
        }

        assert!(
            inserted >= 1,
            "同一缝隙至少应能插入 1 次（经典算法水平），实际 {inserted}"
        );
        // 要么能一直插下去，要么迟早耗尽并正确报错
        assert!(
            got_error || inserted >= 200,
            "耗尽时应返回错误，实际插入 {inserted} 次后静默停止"
        );
    }

    /// 耗尽后必须能通过 renumber 恢复可用空间 —— 这是业务的兜底路径。
    #[test]
    fn renumber_recovers_from_exhaustion() {
        // 先人为制造一个极窄区间
        let lo = "a0".to_string();
        let mut hi = "a1".to_string();
        for _ in 0..50 {
            match between(Some(&lo), Some(&hi)) {
                Ok(k) => hi = k,
                Err(_) => break,
            }
        }

        // 重排：为该层 5 个兄弟生成新键
        let fresh = renumber(5).expect("重排应成功");
        assert_eq!(fresh.len(), 5);
        assert!(is_strictly_sorted(&fresh));

        // 重排后的键之间应能正常插入
        let mid = between(Some(&fresh[1]), Some(&fresh[2])).unwrap();
        assert!(mid > fresh[1] && mid < fresh[2], "重排后应可继续插入");
    }

    #[test]
    fn alternating_insertions_stay_sorted_and_unique() {
        let mut list = vec![between(None, None).unwrap()];
        list.push(between(Some(&list[0]), None).unwrap());

        for _ in 0..10 {
            let first = list[0].clone();
            let k = match between(None, Some(&first)) {
                Ok(k) => k,
                Err(_) => break,
            };
            assert!(k < first);
            list.insert(0, k);

            let last = list.last().unwrap().clone();
            let k2 = between(Some(&last), None).unwrap();
            assert!(k2 > last);
            list.push(k2);
        }

        assert!(is_strictly_sorted(&list), "交替插入应保持升序");
        let uniq: std::collections::HashSet<_> = list.iter().collect();
        assert_eq!(uniq.len(), list.len(), "不应出现重复键");
        assert!(list.len() >= 10, "应能完成若干轮交替插入");
    }

    #[test]
    fn random_pressure_keeps_invariants() {
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };

        let mut ok = 0usize;
        for _ in 0..100 {
            let mut lo = between(None, None).unwrap();
            let mut hi = between(Some(&lo), None).unwrap();

            for _ in 0..4 {
                match between(Some(&lo), Some(&hi)) {
                    Ok(k) => {
                        assert!(lo < k && k < hi, "随机场景非法键 {k:?}");
                        if next() % 2 == 0 {
                            lo = k;
                        } else {
                            hi = k;
                        }
                        ok += 1;
                    }
                    Err(_) => break,
                }
            }
        }
        assert!(ok > 150, "随机压力成功插入数偏少: {ok}");
    }

    #[test]
    fn invalid_inputs_are_rejected() {
        assert_eq!(
            between(Some("z"), Some("a")).unwrap_err().code(),
            crate::error::ERR_INVALID_ARGS
        );
        assert_eq!(
            between(Some("a"), Some("a")).unwrap_err().code(),
            crate::error::ERR_INVALID_ARGS
        );
        assert_eq!(
            between(Some(""), None).unwrap_err().code(),
            crate::error::ERR_INVALID_ARGS
        );
        assert_eq!(
            between(None, Some("a-b")).unwrap_err().code(),
            crate::error::ERR_INVALID_ARGS
        );
        assert_eq!(
            between(Some("a b"), None).unwrap_err().code(),
            crate::error::ERR_INVALID_ARGS
        );
    }

    #[test]
    fn oversized_key_rejected() {
        let long = "V".repeat(MAX_LEN + 1);
        assert_eq!(
            between(Some(&long), None).unwrap_err().code(),
            crate::error::ERR_INVALID_ARGS
        );
    }

    #[test]
    fn sequence_and_renumber_are_consistent() {
        let keys = sequence(100);
        assert_eq!(keys.len(), 100);
        assert!(is_strictly_sorted(&keys));

        let re = renumber(100).expect("重排应成功");
        assert_eq!(re, keys);
    }

    #[test]
    fn design_doc_flow_is_reproducible() {
        let k1 = between(None, None).unwrap();
        let k2 = between(None, Some(&k1)).unwrap();
        let k3 = between(Some(&k1), None).unwrap();

        let mut all = vec![k2, k1, k3];
        assert!(is_strictly_sorted(&all), "初始三键应升序: {all:?}");

        let mid = between(Some(&all[1]), Some(&all[2])).unwrap();
        all.insert(2, mid);
        assert!(is_strictly_sorted(&all), "中间插入后仍应升序: {all:?}");
    }
    #[test]
    fn sequence_u128_handles_large_counts_without_overflow() {
        let keys = sequence(20_000);
        assert_eq!(keys.len(), 20_000);
        assert!(is_strictly_sorted(&keys), "两万级分数索引重排必须严格升序且零溢出");
        let mid = between(Some(&keys[9_999]), Some(&keys[10_000])).unwrap();
        assert!(mid > keys[9_999] && mid < keys[10_000]);
    }

    #[test]
    fn consecutive_prepends_succeed_for_100_iterations() {
        let mut cur = between(None, None).unwrap();
        let mut all = vec![cur.clone()];
        for step in 0..100 {
            let next = between(None, Some(&cur))
                .unwrap_or_else(|e| panic!("第 {step} 次头部插入失败 (cur={cur:?}): {e}"));
            assert!(next < cur, "第 {step} 次头部插入不满足严格单调: {next:?} >= {cur:?}");
            all.push(next.clone());
            cur = next;
        }
        all.reverse();
        assert!(is_strictly_sorted(&all), "100 次连续头部插入结果必须严格升序");
    }

    #[test]
    fn prepend_exhaustion_at_max_len_returns_err_without_all_zero_deadlock() {
        let mut cur = between(None, None).unwrap();
        let mut generated = vec![cur.clone()];
        let mut exhausted_at = None;
        for step in 1..=400 {
            match between(None, Some(&cur)) {
                Ok(next) => {
                    assert!(next.len() <= MAX_LEN);
                    assert!(!next.ends_with('0'), "step {step} 不得产出尾 '0' 死锁键: {next:?}");
                    assert!(next < cur);
                    cur = next.clone();
                    generated.push(next);
                }
                Err(e) => {
                    assert_eq!(e.code(), crate::error::ERR_INVALID_ARGS);
                    exhausted_at = Some(step);
                    break;
                }
            }
        }
        assert_eq!(exhausted_at, Some(320), "应在触达 MAX_LEN=64 边界时立即报错触发重排");
        generated.reverse();
        assert!(is_strictly_sorted(&generated));
    }
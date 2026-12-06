//! `import/mod.rs` 的 `TaskRegistry` 单元测试。
//!
//! 重点验证**注册表不会泄漏**：每次导入都 insert 一次，
//! 若 `finish` 漏调，长时间运行的应用会累积成千上万个僵尸令牌。

use super::*;
use std::sync::atomic::Ordering;

#[test]
fn register_returns_unique_ids_and_unset_tokens() {
    let reg = TaskRegistry::new();

    let (id1, t1) = reg.register();
    let (id2, t2) = reg.register();

    assert_ne!(id1, id2, "任务 ID 必须唯一");
    assert!(!t1.load(Ordering::Relaxed), "新任务不应处于取消态");
    assert!(!t2.load(Ordering::Relaxed));
    assert_eq!(reg.running_count(), 2);
}

#[test]
fn cancel_sets_the_token() {
    let reg = TaskRegistry::new();
    let (id, token) = reg.register();

    assert!(!token.load(Ordering::Relaxed));
    assert!(reg.cancel(&id), "应找到任务");
    assert!(token.load(Ordering::Relaxed), "令牌应被置位");
}

#[test]
fn cancel_unknown_task_returns_false() {
    let reg = TaskRegistry::new();
    assert!(!reg.cancel("nonexistent"));
}

#[test]
fn finish_removes_task_and_cancel_no_longer_works() {
    let reg = TaskRegistry::new();
    let (id, _token) = reg.register();

    assert_eq!(reg.running_count(), 1);
    reg.finish(&id);
    assert_eq!(reg.running_count(), 0, "finish 后必须释放");
    assert!(!reg.cancel(&id), "已结束的任务取消应返回 false");
}

#[test]
fn finish_is_idempotent() {
    let reg = TaskRegistry::new();
    let (id, _) = reg.register();
    reg.finish(&id);
    reg.finish(&id); // 不应 panic
    assert_eq!(reg.running_count(), 0);
}

#[test]
fn cancel_is_per_task() {
    let reg = TaskRegistry::new();
    let (a, ta) = reg.register();
    let (_b, tb) = reg.register();

    reg.cancel(&a);

    assert!(ta.load(Ordering::Relaxed));
    assert!(!tb.load(Ordering::Relaxed), "取消 A 不应影响 B");
}

#[test]
fn registry_is_thread_safe() {
    use std::sync::Arc;

    let reg = Arc::new(TaskRegistry::new());
    let mut handles = Vec::new();

    for _ in 0..8 {
        let r = reg.clone();
        handles.push(std::thread::spawn(move || {
            for _ in 0..50 {
                let (id, token) = r.register();
                r.cancel(&id);
                assert!(token.load(Ordering::Relaxed));
                r.finish(&id);
            }
        }));
    }

    for h in handles {
        h.join().unwrap();
    }

    assert_eq!(reg.running_count(), 0, "所有任务都应被释放");
}

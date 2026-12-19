//! 受控词表硬守卫（E3：Constrained Auto-Organization）。
//!
//! 职责：
//! 1. 读取当前素材库完整 `tags` 表、`folders` 表及 `ai_library_prefs` 中的单库策略
//!    （`allow_ai_free_tags`、`tag_taxonomy_json` 同义词别名映射）；
//! 2. 在 VLM / Agent / MCP 写入标签前执行 Rust 层硬校验：
//!    - 命中已有标签（大小写不敏感或别名映射）→ 归一化为规范标签名并放行；
//!    - 未命中已有词表 → 除非该库显式开启 `allow_ai_free_tags`，否则一律拒绝直接写入 `tags` 表，
//!      返回至 `blocked` 列表，由调用方转入 `ai_suggested_tags` 建议标签审核池。

use std::collections::{BTreeMap, HashMap, HashSet};

use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::error::MiaoResult;

use super::{ai_audit, query, tags};

pub const PREF_ALLOW_AI_FREE_TAGS: &str = "allow_ai_free_tags";
pub const PREF_TAG_TAXONOMY_JSON: &str = "tag_taxonomy_json";

/// 单库受控词表策略配置。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaxonomyPolicy {
    /// 是否允许 AI 自由创建新标签（默认 `false`：严格拦截未命中标签至建议池）
    pub allow_ai_free_tags: bool,
    /// 同义词别名映射：`alias -> canonical_tag_name`
    #[serde(default)]
    pub aliases: BTreeMap<String, String>,
    /// 可选的标签分组提示：`group_name -> [tag_names]`
    #[serde(default)]
    pub groups: BTreeMap<String, Vec<String>>,
}

/// 词表校验被拦截的候选新标签。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BlockedTag {
    pub name: String,
    pub group_hint: String,
}

/// 词表过滤结果。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TagFilterOutcome {
    /// 已校验通过、规范化后的标签（可直接写入 `asset_tags`）
    pub allowed: Vec<String>,
    /// 未命中词表且被硬拦截的新标签（应分流至 `ai_suggested_tags`）
    pub blocked: Vec<BlockedTag>,
    /// 经同义词别名表自动归一化命中的 `(原始输入, 规范标签名)`
    pub mapped_aliases: Vec<(String, String)>,
}

/// 加载到内存的单库受控词表守卫实例。
#[derive(Debug, Clone)]
pub struct TaxonomyGuard {
    pub policy: TaxonomyPolicy,
    /// `lowercase(tag_name) -> canonical tag name`
    canonical_tags: HashMap<String, String>,
    /// `lowercase(alias) -> target canonical tag name (or alias target)`
    alias_map: HashMap<String, String>,
    /// `tag_name_lower -> group_name`
    group_hints: HashMap<String, String>,
    /// 现有目录 ID 集合
    folder_ids: HashSet<String>,
    /// `folder_id -> folder_name`
    folder_names: HashMap<String, String>,
}

/// 读取单库受控词表策略。
pub fn get_taxonomy_policy(conn: &Connection) -> MiaoResult<TaxonomyPolicy> {
    let allow_free = ai_audit::get_library_pref(conn, PREF_ALLOW_AI_FREE_TAGS)?
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let mut aliases = BTreeMap::new();
    let mut groups = BTreeMap::new();
    if let Some(raw) = ai_audit::get_library_pref(conn, PREF_TAG_TAXONOMY_JSON)? {
        if let Some(obj) = raw.get("aliases").and_then(Value::as_object) {
            for (k, v) in obj {
                if let Some(target) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    let key = k.trim();
                    if !key.is_empty() {
                        aliases.insert(key.to_string(), target.to_string());
                    }
                }
            }
        }
        if let Some(obj) = raw.get("groups").and_then(Value::as_object) {
            for (g, v) in obj {
                if let Some(arr) = v.as_array() {
                    let items: Vec<String> = arr
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .collect();
                    if !g.trim().is_empty() && !items.is_empty() {
                        groups.insert(g.trim().to_string(), items);
                    }
                }
            }
        }
    }

    Ok(TaxonomyPolicy { allow_ai_free_tags: allow_free, aliases, groups })
}

/// 保存单库受控词表策略。
pub fn set_taxonomy_policy(conn: &Connection, policy: &TaxonomyPolicy) -> MiaoResult<()> {
    ai_audit::set_library_pref(conn, PREF_ALLOW_AI_FREE_TAGS, &Value::Bool(policy.allow_ai_free_tags))?;
    let tax_val = json!({
        "aliases": policy.aliases,
        "groups": policy.groups,
    });
    ai_audit::set_library_pref(conn, PREF_TAG_TAXONOMY_JSON, &tax_val)?;
    Ok(())
}

/// 仅更新单库「是否允许 AI 自由创建新标签」开关。
pub fn set_allow_ai_free_tags(conn: &Connection, allow: bool) -> MiaoResult<TaxonomyPolicy> {
    ai_audit::set_library_pref(conn, PREF_ALLOW_AI_FREE_TAGS, &Value::Bool(allow))?;
    get_taxonomy_policy(conn)
}

/// 增量追加一条同义词别名映射（例如用户将建议标签映射到已有正式标签时调用）。
pub fn upsert_tag_alias(conn: &Connection, alias: &str, canonical_name: &str) -> MiaoResult<()> {
    let a = alias.trim();
    let c = canonical_name.trim();
    if a.is_empty() || c.is_empty() || a.eq_ignore_ascii_case(c) {
        return Ok(());
    }
    let mut policy = get_taxonomy_policy(conn)?;
    policy.aliases.insert(a.to_string(), c.to_string());
    set_taxonomy_policy(conn, &policy)
}

impl TaxonomyGuard {
    /// 从当前数据库连接加载完整词表、目录树与单库策略。
    pub fn load(conn: &Connection) -> MiaoResult<Self> {
        let policy = get_taxonomy_policy(conn)?;
        let existing_tags = tags::list_tags(conn)?;
        let mut canonical_tags = HashMap::with_capacity(existing_tags.len());
        let mut group_hints = HashMap::new();

        for t in existing_tags {
            let lower = t.name.trim().to_lowercase();
            if !lower.is_empty() {
                canonical_tags.insert(lower.clone(), t.name.trim().to_string());
                if !t.group_name.trim().is_empty() {
                    group_hints.insert(lower, t.group_name.trim().to_string());
                }
            }
        }

        // 同时加载 `ai_suggested_tags` 中已经用户手动 mapped 的映射关系作为实时别名补充
        let mut alias_map = HashMap::new();
        for (alias, target) in &policy.aliases {
            alias_map.insert(alias.trim().to_lowercase(), target.trim().to_string());
        }
        if let Ok(mut stmt) = conn.prepare(
            "SELECT s.suggested_name, t.name
             FROM ai_suggested_tags s
             JOIN tags t ON t.id = s.mapped_tag_id
             WHERE s.status = 'mapped'",
        ) {
            if let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))) {
                for row in rows.flatten() {
                    alias_map.entry(row.0.trim().to_lowercase()).or_insert(row.1);
                }
            }
        }

        for (group, names) in &policy.groups {
            for n in names {
                group_hints.entry(n.trim().to_lowercase()).or_insert_with(|| group.clone());
            }
        }

        fn collect_folder_nodes(
            nodes: Vec<query::FolderNode>,
            ids: &mut HashSet<String>,
            names: &mut HashMap<String, String>,
        ) {
            for f in nodes {
                ids.insert(f.id.clone());
                names.insert(f.id, f.name);
                if !f.children.is_empty() {
                    collect_folder_nodes(f.children, ids, names);
                }
            }
        }

        let tree = query::folder_tree(conn)?;
        let mut folder_ids = HashSet::with_capacity(tree.len());
        let mut folder_names = HashMap::with_capacity(tree.len());
        collect_folder_nodes(tree, &mut folder_ids, &mut folder_names);

        Ok(Self { policy, canonical_tags, alias_map, group_hints, folder_ids, folder_names })
    }

    /// 校验并归一化一组候选标签。
    pub fn filter_tags(&self, proposed: &[String]) -> TagFilterOutcome {
        let mut outcome = TagFilterOutcome::default();
        let mut seen_allowed = HashSet::new();
        let mut seen_blocked = HashSet::new();

        for raw in proposed {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            let lower = trimmed.to_lowercase();

            // 1. 直接大小写归一化命中已有正式标签
            if let Some(canon) = self.canonical_tags.get(&lower) {
                if seen_allowed.insert(canon.to_lowercase()) {
                    outcome.allowed.push(canon.clone());
                }
                continue;
            }

            // 2. 通过别名表映射到已有正式标签
            if let Some(mapped_target) = self.alias_map.get(&lower) {
                let target_lower = mapped_target.to_lowercase();
                if let Some(canon) = self.canonical_tags.get(&target_lower) {
                    if seen_allowed.insert(canon.to_lowercase()) {
                        outcome.allowed.push(canon.clone());
                    }
                    outcome.mapped_aliases.push((trimmed.to_string(), canon.clone()));
                    continue;
                }
            }

            // 3. 未命中现有词表：检查是否允许自由创建新标签
            if self.policy.allow_ai_free_tags {
                if seen_allowed.insert(lower) {
                    outcome.allowed.push(trimmed.to_string());
                }
            } else if seen_blocked.insert(lower.clone()) {
                let hint = self.group_hints.get(&lower).cloned().unwrap_or_default();
                outcome.blocked.push(BlockedTag {
                    name: trimmed.to_string(),
                    group_hint: hint,
                });
            }
        }

        outcome
    }

    /// 校验目标目录 ID 是否存在于当前库。
    pub fn folder_exists(&self, folder_id: &str) -> bool {
        self.folder_ids.contains(folder_id)
    }

    /// 获取目录名称（用于 Diff 预览展示）。
    pub fn folder_name(&self, folder_id: &str) -> Option<&str> {
        self.folder_names.get(folder_id).map(String::as_str)
    }

    /// 返回按字母排序的受控词表名称切片（供 VLM/Prompt 引导）。
    pub fn canonical_tag_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.canonical_tags.values().cloned().collect();
        names.sort();
        names
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{folders, migrate, tags, Db, OpenMode};
    use tempfile::TempDir;

    #[test]
    fn taxonomy_guard_blocks_unknown_tags_by_default_and_maps_aliases() {
        let tmp = TempDir::new().unwrap();
        let mut db = Db::open(tmp.path().join("tax.db"), OpenMode::ReadWrite).unwrap();
        migrate(db.conn_mut()).unwrap();

        tags::find_or_create(db.conn(), "赛博朋克").unwrap();
        tags::find_or_create(db.conn(), "UI设计").unwrap();
        upsert_tag_alias(db.conn(), "cyberpunk", "赛博朋克").unwrap();

        let guard = TaxonomyGuard::load(db.conn()).unwrap();
        assert!(!guard.policy.allow_ai_free_tags);

        let res = guard.filter_tags(&[
            "ui设计".into(),
            "CyberPunk".into(),
            "未定义幻觉标签".into(),
            "  ".into(),
        ]);
        assert_eq!(res.allowed, vec!["UI设计", "赛博朋克"]);
        assert_eq!(res.mapped_aliases, vec![("CyberPunk".into(), "赛博朋克".into())]);
        assert_eq!(res.blocked.len(), 1);
        assert_eq!(res.blocked[0].name, "未定义幻觉标签");

        // 开启自由建标后允许新标签直接通过
        set_allow_ai_free_tags(db.conn(), true).unwrap();
        let guard_free = TaxonomyGuard::load(db.conn()).unwrap();
        let res_free = guard_free.filter_tags(&["未定义幻觉标签".into(), "cyberpunk".into()]);
        assert_eq!(res_free.allowed, vec!["未定义幻觉标签", "赛博朋克"]);
        assert!(res_free.blocked.is_empty());
    }

    #[test]
    fn taxonomy_guard_loads_nested_subfolders_depth_ge_2() {
        let tmp = TempDir::new().unwrap();
        let mut db = Db::open(tmp.path().join("tax_folders.db"), OpenMode::ReadWrite).unwrap();
        migrate(db.conn_mut()).unwrap();

        let f0 = folders::create(db.conn(), None, "L0").unwrap();
        let f1 = folders::create(db.conn(), Some(&f0.id), "L1").unwrap();
        let f2 = folders::create(db.conn(), Some(&f1.id), "L2").unwrap();
        let f3 = folders::create(db.conn(), Some(&f2.id), "L3").unwrap();

        let guard = TaxonomyGuard::load(db.conn()).unwrap();
        for (id, name) in [(&f0.id, "L0"), (&f1.id, "L1"), (&f2.id, "L2"), (&f3.id, "L3")] {
            assert!(guard.folder_exists(id), "depth folder {name} ({id}) must be loaded");
            assert_eq!(guard.folder_name(id), Some(name));
        }
    }
}

//! 拆字反查模块（`u` + 部件拼音 → 汉字，Q4.2 懒加载）。
//!
//! 格式：`字\t部件拼音(可含'分隔)\t频率`
//! 反查：输入 `u` + 部件拼音串（去 `'` 分隔符）→ 精确匹配词库 key。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use dict::RadicalLookup;

use crate::log_sink;

#[cfg(test)]
pub(crate) static TEST_LOCK: Mutex<()> = Mutex::new(());

type RadicalMap = HashMap<String, Vec<(String, u32)>>;

struct RadicalState {
    path: Option<PathBuf>,
    map: Option<RadicalMap>,
    loaded: bool,
}

static RADICAL_STATE: Mutex<RadicalState> = Mutex::new(RadicalState {
    path: None,
    map: None,
    loaded: false,
});

/// 登记 `radical_pinyin.dict.yaml` 路径（懒加载）。`None` 清空词库；同路径重复调用幂等。
pub fn init(path: Option<&Path>) {
    let new_path = path.map(Path::to_path_buf);
    let mut state = RADICAL_STATE.lock().unwrap_or_else(|e| e.into_inner());
    if state.path == new_path {
        return;
    }
    state.path = new_path.clone();
    state.map = None;
    state.loaded = new_path.is_none();
    if new_path.is_some() {
        log_sink::info("radical 词库路径已登记（懒加载，待首查触发）");
    }
}

fn ensure_loaded() {
    let target_path = {
        let state = RADICAL_STATE.lock().unwrap_or_else(|e| e.into_inner());
        if state.loaded {
            return;
        }
        state.path.clone()
    };

    let t0 = std::time::Instant::now();
    let mut map: RadicalMap = HashMap::new();
    if let Some(ref path) = target_path {
        if let Ok(content) = std::fs::read_to_string(path) {
            for line in content.lines() {
                let line = line.trim();
                if line.is_empty() || line.starts_with('#') || line.starts_with("---") {
                    continue;
                }
                let parts: Vec<&str> = line.split('\t').collect();
                if parts.len() != 3 {
                    continue;
                }
                let word = parts[0];
                let pys = parts[1].replace('\'', "");
                if word.is_empty()
                    || pys.is_empty()
                    || pys.chars().any(|c| !c.is_ascii_alphabetic())
                {
                    continue;
                }
                let freq: u32 = parts[2].trim().parse().unwrap_or(0);
                map.entry(pys).or_default().push((word.to_string(), freq));
            }
            for entries in map.values_mut() {
                entries.sort_by_key(|e| std::cmp::Reverse(e.1));
            }
            log_sink::info(&format!(
                "radical 词库懒加载完成: {} 条（{}ms）",
                map.len(),
                t0.elapsed().as_millis()
            ));
        } else {
            log_sink::error("radical 词库读取失败（回退空表）");
        }
    }

    let mut state = RADICAL_STATE.lock().unwrap_or_else(|e| e.into_inner());
    if state.path == target_path && !state.loaded {
        state.map = Some(map);
        state.loaded = true;
    }
}

#[cfg(test)]
fn is_loaded() -> bool {
    let state = RADICAL_STATE.lock().unwrap_or_else(|e| e.into_inner());
    state.map.is_some()
}

#[cfg(test)]
fn is_resolved() -> bool {
    let state = RADICAL_STATE.lock().unwrap_or_else(|e| e.into_inner());
    state.loaded
}

/// 反查：部件拼音串（去 `'` 分隔符）→ 候选字（按频率降序，截断 200）。
pub fn query(parts: &str) -> Vec<String> {
    ensure_loaded();
    let key = parts.replace('\'', "");
    let state = RADICAL_STATE.lock().unwrap_or_else(|e| e.into_inner());
    match state.map.as_ref() {
        Some(map) => map
            .get(&key)
            .map(|entries| entries.iter().take(200).map(|(w, _)| w.clone()).collect())
            .unwrap_or_default(),
        None => Vec::new(),
    }
}

/// 接入 `dict::ReadOnlyLexicon::with_radical_lookup` 的全局懒加载适配器。
#[derive(Debug, Default, Clone, Copy)]
pub struct GlobalRadicalLookup;

impl RadicalLookup for GlobalRadicalLookup {
    fn lookup_radical(&self, key: &str, out: &mut Vec<String>) {
        out.extend(query(key));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_dict_path() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../resources/rime_ice/radical_pinyin.dict.yaml")
    }

    #[test]
    fn test_init_and_query() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let path = test_dict_path();
        if !path.exists() {
            return;
        }
        init(Some(&path));
        let results = query("shuishou");
        assert!(!results.is_empty(), "shuishou 应有拆字候选");
    }

    #[test]
    fn test_query_unknown_empty() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        init(None);
        assert!(query("zzzzz").is_empty());
        assert!(query("").is_empty());
    }

    #[test]
    fn test_lazy_init_defers_disk_load_until_first_query() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let path = test_dict_path();
        if !path.exists() {
            return;
        }
        init(None);
        assert!(!is_loaded());

        init(Some(&path));
        assert!(!is_loaded());
        assert!(!is_resolved());

        let hits = query("shuishou");
        assert!(!hits.is_empty());
        assert!(is_loaded());
        assert!(is_resolved());

        init(None);
        assert!(!is_loaded());
        assert!(is_resolved());
        assert!(query("shuishou").is_empty());
    }
}

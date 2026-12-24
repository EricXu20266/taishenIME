//! 运行时只读词库与用户记忆总管（`LexiconStore`，S1-6）。
//!
//! 职责：
//! - 管理全部只读知识层（`SystemLexicon`、`CommonLexicon`、`DomainLexicon`、`BigramLexicon`、
//!   `PolyphoneMisreadTable`、`NgramLm`、`neural_lm`、`radical`）与多版本用户记忆（`UserMemory`）；
//! - 缓存进程级只读快照 trait object（`Arc<dyn LexiconSnapshot + Send + Sync>`，D4 起
//!   `TAISHEN_DECODE_BIN` 开启时为 `HybridLexicon`，否则为 `ReadOnlyLexicon`），
//!   使按键热路径仅需一次 O(1) `Arc::clone` 且复用 `OnceLock<Hash128>`；
//! - 负责 `.bin` 缓存读写（经 `cache_io::write_bin_atomic`）、SQLite 首启建索引、异步并行加载与用户词库幂等自愈；
//! - 负责 `resolve_learn_pinyin`、`canonical_pinyin_for_word`、`AppDomainProfile` 与 `user_io` 桥接。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use dict::bigram::{bigram_bin_path, build_bigram_bin_bytes_btree, parse_bigram_container};
use dict::domain::is_hot_domain;
use dict::mapped::{Backing, ContainerView, LM_CONTAINER_MAGIC, LM_CONTAINER_VERSION};
use dict::pinyin;
use dict::system::{dict_pinyin, sort_by_exact_then_freq};
use dict::trad;
use dict::{
    BigramLexicon, CommonLexicon, DomainLexicon, FullMapRef, HybridLexicon, LexiconSnapshot,
    NgramLm, PolyphoneMisreadTable, ReadOnlyLexicon, StaticGraphLexicon, SystemLexicon,
};
use protocol::Hash128;
use rusqlite::Connection;

use crate::cache_io;
use crate::log_sink;
use crate::neural_lm::{self, GlobalNeuralScorer};
use crate::radical::{self, GlobalRadicalLookup};
use crate::tuning;
use crate::user_io;
use crate::user_memory::{InitialExtractors, UserMemory};
use crate::wal::MemoryOp;
use crate::write_back;

/// 词库加载状态码（与宿主 IPC / 诊断面板口径一致）。
pub const LOAD_STATUS_NO_PATH: i32 = 0;
pub const LOAD_STATUS_LOADING: i32 = 1;
pub const LOAD_STATUS_READY: i32 = 2;
pub const LOAD_STATUS_FILE_NOT_FOUND: i32 = 3;
pub const LOAD_STATUS_ACCESS_DENIED: i32 = 4;
pub const LOAD_STATUS_LOAD_FAILED: i32 = 5;

/// 用户词库默认最大词条数（超限时按连续衰减分 + LRU 裁剪）。
pub const DEFAULT_USER_DICT_MAX_ENTRIES: usize = 10_000;

/// 前台宿主应用对应的领域偏好档位（P1-A4）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AppDomainProfile {
    #[default]
    None,
    DevIde,
    Finance,
    Gaming,
}

impl AppDomainProfile {
    pub fn from_app_name(app: &str) -> Self {
        let raw = app.trim();
        if raw.is_empty() {
            return Self::None;
        }
        let base = raw
            .rsplit(['\\', '/'])
            .next()
            .unwrap_or(raw)
            .to_ascii_lowercase();
        let stem = base.strip_suffix(".exe").unwrap_or(&base);
        if matches!(
            stem,
            "code"
                | "code - insiders"
                | "cursor"
                | "windsurf"
                | "antigravity"
                | "devenv"
                | "idea"
                | "idea64"
                | "clion"
                | "clion64"
                | "pycharm"
                | "pycharm64"
                | "webstorm"
                | "webstorm64"
                | "goland"
                | "goland64"
                | "rider"
                | "rider64"
                | "rustrover"
                | "rustrover64"
                | "studio64"
                | "androidstudio"
                | "zed"
                | "sublime_text"
                | "notepad++"
                | "vim"
                | "nvim"
                | "windowsterminal"
                | "wt"
                | "powershell"
                | "pwsh"
                | "cmd"
                | "mintty"
                | "wezterm"
                | "alacritty"
                | "kitty"
        ) {
            Self::DevIde
        } else if matches!(
            stem,
            "excel"
                | "et"
                | "tonghuashun"
                | "hexin"
                | "tdxw"
                | "eastmoney"
                | "futunn"
                | "wind"
                | "xueqiu"
        ) {
            Self::Finance
        } else if matches!(
            stem,
            "steam"
                | "steamwebhelper"
                | "wegame"
                | "epicgameslauncher"
                | "genshinimpact"
                | "yuanshen"
                | "starrail"
                | "leagueclient"
                | "league of legends"
                | "valorant"
                | "cs2"
                | "dota2"
                | "naraka"
                | "blackmyth"
                | "minecraft"
                | "roblox"
        ) {
            Self::Gaming
        } else {
            Self::None
        }
    }

    #[inline]
    pub fn domain_bonus_q20(self, domain_name: &str) -> i64 {
        const Q20_070: i64 = 734_003; // round(0.70 * 2^20)
        const Q20_065: i64 = 681_574; // round(0.65 * 2^20)
        const Q20_055: i64 = 576_717; // round(0.55 * 2^20)
        match self {
            Self::None => 0,
            Self::DevIde => match domain_name {
                "computer" | "computer_extra" | "thuocl_it" | "sci_extra" | "math" => Q20_070,
                _ => 0,
            },
            Self::Finance => match domain_name {
                "economics" | "thuocl_caijing" | "law" | "thuocl_law" => Q20_065,
                _ => 0,
            },
            Self::Gaming => match domain_name {
                "game" | "network_slang" | "forum_slang" => Q20_055,
                _ => 0,
            },
        }
    }
}

/// 返回使用 `dict::pinyin` 精确音节表的声母提取器对。
pub fn pinyin_initial_extractors() -> InitialExtractors {
    InitialExtractors {
        compact: pinyin::to_initial_string,
        full: pinyin::to_initial_full,
    }
}

/// 词库拼音 → (紧凑简拼, 完整简拼)，带 `'` 边界时按音节边界切分防贪心错切。
fn dict_initials(raw: &str, clean: &str) -> (String, String) {
    if !raw.contains('\'') {
        return (
            pinyin::to_initial_string(clean),
            pinyin::to_initial_full(clean),
        );
    }
    let syls: Vec<&str> = raw.split('\'').filter(|s| !s.is_empty()).collect();
    let compact: String = syls
        .iter()
        .map(|s| s.chars().next().unwrap_or(' '))
        .collect();
    let full: String = syls
        .iter()
        .map(|s| {
            let b = s.as_bytes();
            if b.len() >= 2 && matches!(&b[..2], b"zh" | b"ch" | b"sh") {
                s[..2].to_string()
            } else {
                s.chars().next().unwrap_or(' ').to_string()
            }
        })
        .collect();
    (compact, full)
}

fn split_into_syllables(clean: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = clean;
    while !rest.is_empty() {
        match pinyin::split_first_syllable(rest) {
            Some((syl, tail)) => {
                out.push(syl.to_string());
                rest = tail;
            }
            None => break,
        }
    }
    out
}

fn dict_syllables(raw: &str, clean: &str) -> Vec<String> {
    if raw.contains('\'') {
        raw.split('\'')
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .collect()
    } else {
        split_into_syllables(clean)
    }
}

fn domain_prefix_boundaries(pinyin_raw: &str, pinyin_str: &str) -> Vec<usize> {
    let mut out: Vec<usize> = Vec::new();
    let mut acc = 0usize;
    if pinyin_raw.contains('\'') {
        for part in pinyin_raw.split('\'') {
            if part.is_empty() {
                continue;
            }
            acc += part.len();
            if acc <= pinyin_str.len() {
                out.push(acc);
            }
        }
    } else {
        let mut rest = pinyin_str;
        while !rest.is_empty() {
            match pinyin::split_first_syllable(rest) {
                Some((syl, tail)) => {
                    acc += syl.len();
                    if acc <= pinyin_str.len() {
                        out.push(acc);
                    }
                    rest = tail;
                }
                None => break,
            }
        }
    }
    if out.last().copied() != Some(pinyin_str.len()) {
        out.push(pinyin_str.len());
    }
    out
}

fn probe_load_failure(path: &Path) -> i32 {
    match std::fs::File::open(path) {
        Ok(_) => LOAD_STATUS_LOAD_FAILED,
        Err(e) => match e.kind() {
            std::io::ErrorKind::NotFound => LOAD_STATUS_FILE_NOT_FOUND,
            std::io::ErrorKind::PermissionDenied => LOAD_STATUS_ACCESS_DENIED,
            _ => LOAD_STATUS_LOAD_FAILED,
        },
    }
}

/// 预编译索引构建工具入口（供 `bin/build_index.rs` 与 `package.ps1` 调用）。
pub fn build_index(dict_path: &Path, out_bin: &Path) -> Result<(), String> {
    let (sys, trad_count) = SystemLexicon::from_sqlite_readonly(
        dict_path,
        trad::to_simplified,
        dict_initials,
        dict_syllables,
        pinyin::to_initial_full,
    )?;
    if trad_count > 0 {
        log_sink::info(&format!("繁体字库构建: {trad_count} 词条"));
    }
    let bytes = sys.to_container_bytes()?;
    cache_io::write_bin_atomic(out_bin, &bytes)?;
    log_sink::info(&format!("预编译索引构建完成: {}", out_bin.display()));
    Ok(())
}

/// 构建内置兜底系统词库快照。
fn builtin_system_lexicon() -> SystemLexicon {
    let mut index_map: HashMap<String, Vec<(String, u32, usize)>> = HashMap::new();
    let mut short_index: HashMap<String, Vec<(String, u32, usize)>> = HashMap::new();
    let mut short_index_full: HashMap<String, Vec<(String, u32, usize)>> = HashMap::new();
    let mut suffix_map: HashMap<String, Vec<(String, String, u32)>> = HashMap::new();
    let mut full_map: BTreeMap<String, Vec<(String, u32)>> = BTreeMap::new();

    for entry in dict::system::builtin_entries() {
        full_map
            .entry(entry.pinyin.clone())
            .or_default()
            .push((entry.word.clone(), entry.frequency));
        for i in 1..=entry.pinyin.len() {
            index_map
                .entry(entry.pinyin[..i].to_string())
                .or_default()
                .push((entry.word.clone(), entry.frequency, entry.pinyin.len()));
        }
        let short = pinyin::to_initial_string(&entry.pinyin);
        if !short.is_empty() {
            for i in 1..=short.len() {
                short_index
                    .entry(short[..i].to_string())
                    .or_default()
                    .push((entry.word.clone(), entry.frequency, entry.pinyin.len()));
            }
        }
        let short_full = pinyin::to_initial_full(&entry.pinyin);
        if !short_full.is_empty() && short_full != short {
            for i in 1..=short_full.len() {
                short_index_full
                    .entry(short_full[..i].to_string())
                    .or_default()
                    .push((entry.word.clone(), entry.frequency, entry.pinyin.len()));
            }
        }
        let syls = split_into_syllables(&entry.pinyin);
        if syls.len() >= 2 {
            for split in 1..syls.len() {
                let pref_ini: String = syls[..split]
                    .iter()
                    .map(|s| pinyin::to_initial_full(s))
                    .collect();
                let suf: String = syls[split..].concat();
                suffix_map.entry(suf).or_default().push((
                    pref_ini,
                    entry.word.clone(),
                    entry.frequency,
                ));
            }
        }
    }
    for (k, v) in &mut index_map {
        sort_by_exact_then_freq(v, k.len());
    }
    for (k, v) in &mut short_index {
        sort_by_exact_then_freq(v, k.len());
    }
    for (k, v) in &mut short_index_full {
        sort_by_exact_then_freq(v, k.len());
    }
    for v in full_map.values_mut() {
        v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    }
    let trad_map = HashMap::new();
    SystemLexicon::from_maps(
        &index_map,
        &full_map,
        &suffix_map,
        &short_index,
        &short_index_full,
        &trad_map,
    )
    .unwrap_or_else(|_| SystemLexicon::empty())
}

/// 从 `lm_dir` 加载只读 n-gram 语言模型（支持 `TS_LM_OFF` 与 `TAISHEN_LM_FILE` fail-closed）。
fn load_ngram_lm(lm_dir: &Path) -> Option<Arc<NgramLm>> {
    if std::env::var_os("TS_LM_OFF").is_some() {
        log_sink::info("[lm] 已禁用（TS_LM_OFF）");
        return None;
    }
    if let Ok(raw) = std::env::var("TAISHEN_LM_FILE") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("legacy") {
            let path = PathBuf::from(trimmed);
            return match NgramLm::open_bin(&path) {
                Ok(lm) => {
                    log_sink::info(&format!(
                        "[lm] 已按 TAISHEN_LM_FILE 加载 {}",
                        path.display()
                    ));
                    Some(Arc::new(lm))
                }
                Err(e) => {
                    log_sink::error(&format!(
                        "[lm] TAISHEN_LM_FILE={} 加载失败（fail-closed 不回退）: {e}",
                        path.display()
                    ));
                    None
                }
            };
        }
    }
    for name in ["lm_ours.bin", "lm_cache.bin"] {
        let path = lm_dir.join(name);
        if path.is_file() {
            match ContainerView::open_with_header(&path, LM_CONTAINER_MAGIC, LM_CONTAINER_VERSION)
                .and_then(|v| NgramLm::from_container(v, None))
            {
                Ok(lm) => {
                    log_sink::info(&format!("[lm] 已加载语言模型 {}", path.display()));
                    return Some(Arc::new(lm));
                }
                Err(e) => {
                    log_sink::warn(&format!("[lm] {} 解析失败: {e}", path.display()));
                }
            }
        }
    }
    None
}

/// 从 `domains.db` 锁外构建 `DomainLexicon` 并生成 `.bin` 缓存。
fn build_domain_data(domains_dir: &Path) -> Option<DomainLexicon> {
    let db_path = domains_dir.join("domains.db");
    if !db_path.exists() {
        return None;
    }
    let bin_path = domains_dir.join("domains.db.bin");
    let bin_fresh = std::fs::metadata(&bin_path)
        .and_then(|m| m.modified())
        .ok()
        .zip(std::fs::metadata(&db_path).and_then(|m| m.modified()).ok())
        .map(|(bt, dt)| bt >= dt)
        .unwrap_or(false);
    if bin_fresh
        && let Ok((dd, _)) = DomainLexicon::open_bin(&bin_path)
        && !dd.full_index().is_empty()
    {
        log_sink::info("领域词库 .bin 缓存加载成功");
        return Some(dd);
    }

    let dd = build_domains_from_db(&db_path)?;
    if let Ok(bytes) = dd.to_container_bytes(None)
        && cache_io::write_bin_atomic(&bin_path, &bytes).is_ok()
        && let Ok((mapped_dd, _)) = DomainLexicon::open_bin(&bin_path)
    {
        drop(dd);
        return Some(mapped_dd);
    }
    Some(dd)
}

fn build_domains_from_db(db_path: &Path) -> Option<DomainLexicon> {
    let flags =
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = match Connection::open_with_flags(db_path, flags) {
        Ok(c) => c,
        Err(e) => {
            log_sink::error(&format!("domains.db 打开失败 {}: {e}", db_path.display()));
            return None;
        }
    };
    let mut stmt = match conn
        .prepare("SELECT word, pinyin, domain_id, domain_name FROM domain_words ORDER BY domain_id")
    {
        Ok(s) => s,
        Err(e) => {
            log_sink::error(&format!("domains.db 查询失败: {e}"));
            return None;
        }
    };
    let rows = match stmt.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, usize>(2)?,
            row.get::<_, String>(3)?,
        ))
    }) {
        Ok(r) => r,
        Err(e) => {
            log_sink::error(&format!("domains.db 遍历失败: {e}"));
            return None;
        }
    };

    let mut dom_index: HashMap<String, Vec<(String, u32, usize)>> = HashMap::new();
    let mut dom_full: BTreeMap<String, Vec<(String, u32)>> = BTreeMap::new();
    let mut dom_short: HashMap<String, Vec<(String, u32, usize)>> = HashMap::new();
    let mut dom_exact: HashMap<String, Vec<(String, u32, usize)>> = HashMap::new();
    let mut word_domain: HashMap<String, usize> = HashMap::new();
    let mut domain_names: Vec<String> = Vec::new();
    let mut domain_heat: Vec<i64> = Vec::new();
    let mut count = 0usize;
    let mut seen: HashSet<(String, String)> = HashSet::with_capacity(4096);
    for row in rows {
        let Ok((word, pinyin_raw, domain_id, domain_name)) = row else {
            continue;
        };
        let word = trad::to_simplified(&word);
        let py = dict_pinyin(&pinyin_raw).into_owned();
        if !seen.insert((py.clone(), word.clone())) {
            continue;
        }
        while domain_names.len() <= domain_id {
            domain_names.push(String::new());
            domain_heat.push(0);
        }
        if domain_names[domain_id].is_empty() {
            domain_names[domain_id] = domain_name.clone();
            if is_hot_domain(&domain_name) {
                domain_heat[domain_id] = 1;
            }
        }
        let domain_id_u32 = u32::try_from(domain_id).unwrap_or(u32::MAX);
        word_domain.entry(word.clone()).or_insert(domain_id);
        for &i in domain_prefix_boundaries(&pinyin_raw, &py).iter() {
            dom_index.entry(py[..i].to_string()).or_default().push((
                word.clone(),
                domain_id_u32,
                py.len(),
            ));
        }
        dom_full
            .entry(py.clone())
            .or_default()
            .push((word.clone(), 0));
        let (short, _) = dict_initials(&pinyin_raw, &py);
        if !short.is_empty() {
            for i in 1..=short.len().min(4) {
                dom_short.entry(short[..i].to_string()).or_default().push((
                    word.clone(),
                    domain_id_u32,
                    py.len(),
                ));
            }
            dom_exact
                .entry(short)
                .or_default()
                .push((word, domain_id_u32, py.len()));
        }
        count += 1;
    }
    drop(seen);

    let trad_entries = build_domain_trad(&conn);
    let dom_trad = dict::domain::build_trad_map_from_entries(&trad_entries);
    drop(trad_entries);
    dict::domain::sort_domain_prefix_maps(
        &mut dom_index,
        &mut dom_short,
        &mut dom_exact,
        &domain_heat,
    );

    let domain_count = domain_names.len();
    match DomainLexicon::from_maps(
        &dom_index,
        &dom_full,
        &dom_short,
        &dom_exact,
        &dom_trad,
        &word_domain,
        domain_names,
        domain_heat,
    ) {
        Ok(d) => {
            log_sink::info(&format!(
                "domains.db 构建完成: {domain_count} 领域 ({count} 词)"
            ));
            Some(d)
        }
        Err(e) => {
            log_sink::error(&format!("domains.db 平坦索引构建失败: {e}"));
            None
        }
    }
}

fn build_domain_trad(conn: &Connection) -> Vec<(String, String, u32)> {
    let has_trad = conn
        .prepare("SELECT name FROM sqlite_master WHERE type='table' AND name='domain_words_trad'")
        .map(|mut s| {
            s.query_map([], |r| r.get::<_, String>(0))
                .map(|rows| rows.count() > 0)
                .unwrap_or(false)
        })
        .unwrap_or(false);
    if !has_trad {
        return Vec::new();
    }
    let Ok(mut stmt) = conn.prepare("SELECT word, pinyin FROM domain_words_trad") else {
        return Vec::new();
    };
    let rows = stmt
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map(|r| r.filter_map(|x| x.ok()).collect::<Vec<_>>())
        .unwrap_or_default();
    rows.into_iter()
        .map(|(word, pinyin_raw)| (word, dict_pinyin(&pinyin_raw).into_owned(), 0))
        .collect()
}

fn load_domains_from_txt_dir(dir: &Path) -> Option<DomainLexicon> {
    let entries = std::fs::read_dir(dir).ok()?;
    let mut paths: Vec<PathBuf> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "txt"))
        .collect();
    paths.sort();
    if paths.is_empty() {
        return None;
    }

    let mut dom_index: HashMap<String, Vec<(String, u32, usize)>> = HashMap::new();
    let mut dom_full: BTreeMap<String, Vec<(String, u32)>> = BTreeMap::new();
    let mut dom_short: HashMap<String, Vec<(String, u32, usize)>> = HashMap::new();
    let mut dom_exact: HashMap<String, Vec<(String, u32, usize)>> = HashMap::new();
    let dom_trad: HashMap<String, Vec<(String, u32, usize)>> = HashMap::new();
    let mut word_domain: HashMap<String, usize> = HashMap::new();
    let mut domain_names: Vec<String> = Vec::new();
    let mut domain_heat: Vec<i64> = Vec::new();

    for path in paths {
        let Ok(content) = std::fs::read_to_string(&path) else {
            continue;
        };
        let domain_id = domain_names.len();
        let domain_id_u32 = u32::try_from(domain_id).unwrap_or(u32::MAX);
        let name = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| format!("domain{domain_id}"));
        let init_heat = if is_hot_domain(&name) { 1 } else { 0 };
        domain_names.push(name);
        domain_heat.push(init_heat);

        for line in content.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let mut it = line.split_whitespace();
            let (Some(word), Some(pinyin_raw)) = (it.next(), it.next()) else {
                continue;
            };
            let pinyin_owned = dict_pinyin(pinyin_raw);
            let py_str = pinyin_owned.as_ref();
            if word.is_empty()
                || py_str.is_empty()
                || !py_str.chars().all(|c| c.is_ascii_alphabetic())
            {
                continue;
            }
            let py_lower = py_str.to_lowercase();
            let raw_lower = pinyin_raw.to_lowercase();
            let (short, _) = dict_initials(&raw_lower, &py_lower);
            word_domain.entry(word.to_string()).or_insert(domain_id);
            for &i in domain_prefix_boundaries(&raw_lower, &py_lower).iter() {
                dom_index
                    .entry(py_lower[..i].to_string())
                    .or_default()
                    .push((word.to_string(), domain_id_u32, py_lower.len()));
            }
            dom_full
                .entry(py_lower.clone())
                .or_default()
                .push((word.to_string(), 0));
            if !short.is_empty() {
                for i in 1..=short.len().min(4) {
                    dom_short.entry(short[..i].to_string()).or_default().push((
                        word.to_string(),
                        domain_id_u32,
                        py_lower.len(),
                    ));
                }
                dom_exact.entry(short).or_default().push((
                    word.to_string(),
                    domain_id_u32,
                    py_lower.len(),
                ));
            }
        }
    }
    dict::domain::sort_domain_prefix_maps(
        &mut dom_index,
        &mut dom_short,
        &mut dom_exact,
        &domain_heat,
    );
    DomainLexicon::from_maps(
        &dom_index,
        &dom_full,
        &dom_short,
        &dom_exact,
        &dom_trad,
        &word_domain,
        domain_names,
        domain_heat,
    )
    .ok()
}

fn load_bigram_cached(path: &Path, min_count: u32, per_prev: usize) -> BigramLexicon {
    let bin = bigram_bin_path(path);
    if bin.exists()
        && let Ok(lex) = BigramLexicon::open_bin_verified(path, &bin)
    {
        return lex;
    }
    let table = dict::bigram::load_bigram_from_sqlite_readonly(path, min_count, per_prev);
    if table.is_empty() {
        return BigramLexicon::empty();
    }
    let bt: BTreeMap<String, Vec<(String, u32)>> = table.into_iter().collect();
    let Ok(bytes) = build_bigram_bin_bytes_btree(path, &bt) else {
        return BigramLexicon::from_pairs(&bt).unwrap_or_default();
    };
    drop(bt);
    if cache_io::write_bin_atomic(&bin, &bytes).is_ok()
        && let Ok(lex) = BigramLexicon::open_bin_verified(path, &bin)
    {
        drop(bytes);
        return lex;
    }
    parse_bigram_container(Some(path), Backing::from_vec(bytes))
        .map(BigramLexicon::from_mapped)
        .unwrap_or_default()
}

fn load_system_and_common(
    path: &Path,
) -> Result<(SystemLexicon, CommonLexicon, Option<PolyphoneMisreadTable>), String> {
    let bin_path = PathBuf::from(format!("{}.bin", path.display()));
    let sys = if let Ok((s, _)) = SystemLexicon::open_bin(&bin_path) {
        s
    } else {
        let (mut s, trad_count) = SystemLexicon::from_sqlite_readonly(
            path,
            trad::to_simplified,
            dict_initials,
            dict_syllables,
            pinyin::to_initial_full,
        )?;
        if trad_count > 0 {
            log_sink::info(&format!("繁体字库加载: {trad_count} 词条"));
        }
        if let Ok(bytes) = s.to_container_bytes()
            && cache_io::write_bin_atomic(&bin_path, &bytes).is_ok()
            && let Ok((mapped_sys, _)) = SystemLexicon::open_bin(&bin_path)
        {
            s = mapped_sys;
        }
        s
    };

    let (common, err_msg) = CommonLexicon::load_from_dir(
        path.parent(),
        pinyin::to_initial_string,
        pinyin::to_initial_full,
    );
    if let Some(err) = err_msg {
        log_sink::error(&err);
    }

    let poly = path
        .parent()
        .map(|d| d.join("polyphone_misread.txt"))
        .filter(|p| p.is_file())
        .and_then(|p| PolyphoneMisreadTable::load_file(&p).ok());

    Ok((sys, common, poly))
}

/// E1：decode.bin 静态图缓存（单槽；一进程一个 decode.bin 路径）。
///
/// Why: `rebuild_snapshot` 在 init 期间重建 2-4 次。无缓存时每次重建都重读文件，
/// 且重建瞬间新旧两份图共存（2 × 27.49 MB）+ `Arc::from(Vec)` 瞬时拷贝，
/// 实测峰值 100.54 MB（超 63 MB 门禁）。缓存后后续重建复用同一 `Arc<[u8]>`
/// 字节缓冲（clone 仅 bump 引用计数，零字节拷贝），新旧快照共享同一图字节
/// → 峰值降到单图足迹。decode.bin 是构建产物、进程生命周期内不变，缓存安全。
static DECODE_GRAPH_CACHE: Mutex<Option<StaticGraphLexicon>> = Mutex::new(None);

/// D4 开关：读取 `TAISHEN_DECODE_BIN` 并加载 decode.bin 静态图。
///
/// 返回 `None`（调用方回退纯 SQLite）的情形：
/// 变量未设置 / trim 后为空 / 文件不存在 / 加载或结构校验失败。
/// 全部失败路径只记 `log_sink::error`，绝不 panic。
///
/// E1 加载链：v2 紧凑布局（零拷贝）优先；v2 失败回退 v1 postcard 全量反序列化；
/// 再失败回退 SQLite。E1 图缓存：v2 加载成功后缓存，后续 rebuild 复用（消除双份共存）。
fn load_decode_graph() -> Option<StaticGraphLexicon> {
    // E1 缓存命中：复用已加载图（v2 为 Arc clone，零字节拷贝）
    {
        let cache = DECODE_GRAPH_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(cached) = cache.as_ref() {
            return Some(cached.clone());
        }
    }
    let Ok(raw) = std::env::var("TAISHEN_DECODE_BIN") else {
        return None;
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let path = PathBuf::from(trimmed);
    if !path.is_file() {
        log_sink::error(&format!(
            "[decode] TAISHEN_DECODE_BIN={} 文件不存在，回退 SQLite",
            path.display()
        ));
        return None;
    }
    let loaded = match StaticGraphLexicon::load_v2(&path) {
        Ok(graph) => Some(graph),
        Err(e_v2) => {
            log_sink::warn(&format!("[decode] v2 加载失败，回退 v1: {e_v2}"));
            match StaticGraphLexicon::load(&path) {
                Ok(graph) => Some(graph),
                Err(e_v1) => {
                    log_sink::error(&format!(
                        "[decode] TAISHEN_DECODE_BIN={} 加载失败，回退 SQLite: v1={e_v1}; v2={e_v2}",
                        path.display()
                    ));
                    None
                }
            }
        }
    };
    // E1 缓存回填：仅缓存 v2 存储（`graph()` 为 None）。v1 回退不缓存——
    // v1 是 DecodeGraph 全量结构，clone 为深拷贝（~158 MB），缓存反而放大开销；
    // v1 路径保持每次重载（与 E1 前行为一致，无回归）。
    if let Some(ref graph) = loaded
        && graph.graph().is_none()
    {
        let mut cache = DECODE_GRAPH_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        *cache = Some(graph.clone());
    }
    loaded
}

struct StoreLayers {
    system: Arc<SystemLexicon>,
    common: Arc<CommonLexicon>,
    domain: Arc<DomainLexicon>,
    bigram: Arc<BigramLexicon>,
    polyphone: Arc<PolyphoneMisreadTable>,
    lm: Option<Arc<NgramLm>>,
    /// D4：trait object 快照。`TAISHEN_DECODE_BIN` 开启时为 `HybridLexicon`（全拼走静态图），
    /// 关闭或加载失败时为 `ReadOnlyLexicon`（纯 SQLite，行为与 D4 前完全一致）。
    snapshot: Arc<dyn LexiconSnapshot + Send + Sync>,
}

impl StoreLayers {
    fn new_builtin() -> Self {
        let system = Arc::new(builtin_system_lexicon());
        let common = Arc::new(CommonLexicon::empty());
        let domain = Arc::new(DomainLexicon::empty());
        let bigram = Arc::new(BigramLexicon::empty());
        let polyphone = Arc::new(PolyphoneMisreadTable::empty());
        let snapshot = Self::build_snapshot(&system, &common, &domain, &bigram, &polyphone, &None);
        Self {
            system,
            common,
            domain,
            bigram,
            polyphone,
            lm: None,
            snapshot,
        }
    }

    /// 构建只读快照（D4：`TAISHEN_DECODE_BIN` 开关）。
    ///
    /// 开关语义与回退策略：
    /// - `TAISHEN_DECODE_BIN` 未设置或 trim 后为空 → 纯 SQLite 快照（[`ReadOnlyLexicon`]），
    ///   行为与 D4 前完全一致（默认路径，零行为变化）；
    /// - 设置且文件存在且加载成功 → [`HybridLexicon`]：全拼路径走 decode.bin 静态图
    ///   （`lookup_full` / `exact_word_freq` / `for_each_full_entry` / `entry_count` /
    ///   `content_hash128`），其余全部路径（简拼 / 常用 / 领域 / bigram / 多音字 / LM /
    ///   神经重排 / 拆字）仍委托 SQLite；
    /// - 设置但文件缺失或加载失败 → `log_sink::error` 记录后回退纯 SQLite（绝不 panic）。
    ///
    /// 注意：`HybridLexicon::content_hash128` 返回静态图 `lexicon_hash`（只覆盖全拼信道词表），
    /// 与 SQLite 六表容器哈希不是同一指纹，Provenance 不得互换（见 dict 模块文档）。
    fn build_snapshot(
        system: &Arc<SystemLexicon>,
        common: &Arc<CommonLexicon>,
        domain: &Arc<DomainLexicon>,
        bigram: &Arc<BigramLexicon>,
        polyphone: &Arc<PolyphoneMisreadTable>,
        lm: &Option<Arc<NgramLm>>,
    ) -> Arc<dyn LexiconSnapshot + Send + Sync> {
        let lex = ReadOnlyLexicon::new(
            Arc::clone(system),
            Arc::clone(common),
            Arc::clone(domain),
            Arc::clone(bigram),
            Arc::clone(polyphone),
        )
        .with_lm(lm.clone())
        .with_neural_scorer(Some(Arc::new(GlobalNeuralScorer)))
        .with_radical_lookup(Some(Arc::new(GlobalRadicalLookup)));
        if let Some(graph) = load_decode_graph() {
            log_sink::info(&format!(
                "[decode] 已启用 decode.bin 静态图：{} 词条（全拼路径走图，其余委托 SQLite）",
                graph.entry_count()
            ));
            return Arc::new(HybridLexicon::new(graph, lex));
        }
        Arc::new(lex)
    }

    fn rebuild_snapshot(&mut self) {
        self.snapshot = Self::build_snapshot(
            &self.system,
            &self.common,
            &self.domain,
            &self.bigram,
            &self.polyphone,
            &self.lm,
        );
    }
}

#[derive(Default)]
struct LoadedPaths {
    system: Option<String>,
    domain: Option<String>,
    user: Option<PathBuf>,
    bigram: Option<(String, u64)>,
    context_prior: Option<String>,
    user_disabled: bool,
}

/// 进程/宿主级只读词库 + 多版本用户记忆总管。
pub struct LexiconStore {
    layers: RwLock<StoreLayers>,
    memory: Arc<UserMemory>,
    paths: Mutex<LoadedPaths>,
    foreground_app: RwLock<(String, AppDomainProfile)>,
    ready: AtomicBool,
    load_status: AtomicI32,
    generation: AtomicU64,
    user_dict_max_entries: AtomicUsize,
}

impl Default for LexiconStore {
    fn default() -> Self {
        Self::new()
    }
}

impl LexiconStore {
    pub fn new() -> Self {
        Self {
            layers: RwLock::new(StoreLayers::new_builtin()),
            memory: Arc::new(UserMemory::with_extractors(pinyin_initial_extractors())),
            paths: Mutex::new(LoadedPaths::default()),
            foreground_app: RwLock::new((String::new(), AppDomainProfile::None)),
            ready: AtomicBool::new(false),
            load_status: AtomicI32::new(LOAD_STATUS_NO_PATH),
            generation: AtomicU64::new(0),
            user_dict_max_entries: AtomicUsize::new(DEFAULT_USER_DICT_MAX_ENTRIES),
        }
    }

    /// 构造带空词库（测试/沙箱用）的 `LexiconStore`。
    pub fn empty() -> Self {
        let store = Self::new();
        {
            let mut g = store.layers.write().unwrap_or_else(|e| e.into_inner());
            g.system = Arc::new(SystemLexicon::empty());
            g.rebuild_snapshot();
        }
        store
    }

    /// O(1) 返回当前只读知识快照（热路径零哈希重算）。
    ///
    /// D4：返回 trait object——`TAISHEN_DECODE_BIN` 开启且加载成功时为 [`HybridLexicon`]
    /// （全拼走静态图），否则为 [`ReadOnlyLexicon`]（纯 SQLite，默认）。
    #[inline]
    pub fn snapshot(&self) -> Arc<dyn LexiconSnapshot + Send + Sync> {
        let g = self.layers.read().unwrap_or_else(|e| e.into_inner());
        Arc::clone(&g.snapshot)
    }

    #[inline]
    pub fn memory(&self) -> &Arc<UserMemory> {
        &self.memory
    }

    #[inline]
    pub fn is_ready(&self) -> bool {
        self.ready.load(Ordering::SeqCst)
    }

    #[inline]
    pub fn load_status(&self) -> i32 {
        self.load_status.load(Ordering::SeqCst)
    }

    pub fn dict_entry_count(&self) -> usize {
        if !self.is_ready() {
            return 0;
        }
        let g = self.layers.read().unwrap_or_else(|e| e.into_inner());
        g.system.full_index().entry_count()
    }

    pub fn models_provenance(&self) -> Hash128 {
        let g = self.layers.read().unwrap_or_else(|e| e.into_inner());
        let ngram_hash = g.lm.as_ref().map(|lm| lm.content_hash128());
        neural_lm::combine_models_provenance(neural_lm::global_model_hash128(), ngram_hash)
    }

    pub fn set_user_dict_max_entries(&self, max: usize) {
        self.user_dict_max_entries.store(max, Ordering::Relaxed);
    }

    pub fn set_foreground_app(&self, app: &str) -> bool {
        let trimmed = app.trim();
        let profile = AppDomainProfile::from_app_name(trimmed);
        let mut g = self
            .foreground_app
            .write()
            .unwrap_or_else(|e| e.into_inner());
        if g.0 == trimmed && g.1 == profile {
            return false;
        }
        g.0 = trimmed.to_string();
        g.1 = profile;
        true
    }

    pub fn foreground_profile(&self) -> AppDomainProfile {
        self.foreground_app
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .1
    }

    pub fn foreground_app(&self) -> String {
        self.foreground_app
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .0
            .clone()
    }

    /// 异步初始化系统词库（与 `domains.db` 并行加载，立即兜底内置词库不阻塞宿主）。
    pub fn init_async(self: &Arc<Self>, dict_path: Option<&Path>) {
        if let Some(dir) = dict_path.and_then(|p| p.parent()) {
            let lm_dir = dir.join("lm");
            neural_lm::init(&lm_dir);
            let lm = load_ngram_lm(&lm_dir);
            let mut g = self.layers.write().unwrap_or_else(|e| e.into_inner());
            g.lm = lm;
            g.rebuild_snapshot();
        }
        let path_str = dict_path.map(|p| p.to_string_lossy().into_owned());
        {
            let p = self.paths.lock().unwrap_or_else(|e| e.into_inner());
            if p.system == path_str
                && (path_str.is_none()
                    || self.is_ready()
                    || self.load_status() == LOAD_STATUS_LOADING)
            {
                return;
            }
        }
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        {
            let mut g = self.layers.write().unwrap_or_else(|e| e.into_inner());
            g.system = Arc::new(builtin_system_lexicon());
            g.common = Arc::new(CommonLexicon::empty());
            g.domain = Arc::new(DomainLexicon::empty());
            g.rebuild_snapshot();
        }
        self.ready.store(false, Ordering::SeqCst);
        self.load_status.store(
            if path_str.is_some() {
                LOAD_STATUS_LOADING
            } else {
                LOAD_STATUS_NO_PATH
            },
            Ordering::SeqCst,
        );
        {
            let mut p = self.paths.lock().unwrap_or_else(|e| e.into_inner());
            p.system = path_str.clone();
        }

        let Some(p_str) = path_str else {
            log_sink::info("词库：无路径，使用内置词库");
            return;
        };
        let store = Arc::clone(self);
        std::thread::spawn(move || store.load_dict_worker(PathBuf::from(p_str), generation));
    }

    /// 同步阻塞初始化系统词库（测试 / CLI 工具如 `exam`、`lat_probe`、`corpus_invert` 用）。
    pub fn init_blocking(&self, dict_path: Option<&Path>) {
        if let Some(dir) = dict_path.and_then(|p| p.parent()) {
            let lm_dir = dir.join("lm");
            neural_lm::init(&lm_dir);
            let lm = load_ngram_lm(&lm_dir);
            let mut g = self.layers.write().unwrap_or_else(|e| e.into_inner());
            g.lm = lm;
            g.rebuild_snapshot();
        }
        let path_str = dict_path.map(|p| p.to_string_lossy().into_owned());
        {
            let p = self.paths.lock().unwrap_or_else(|e| e.into_inner());
            if p.system == path_str && (path_str.is_none() || self.is_ready()) {
                return;
            }
        }
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        {
            let mut p = self.paths.lock().unwrap_or_else(|e| e.into_inner());
            p.system = path_str.clone();
        }
        let Some(path) = dict_path else {
            let mut g = self.layers.write().unwrap_or_else(|e| e.into_inner());
            g.system = Arc::new(builtin_system_lexicon());
            g.common = Arc::new(CommonLexicon::empty());
            g.domain = Arc::new(DomainLexicon::empty());
            g.rebuild_snapshot();
            self.ready.store(false, Ordering::SeqCst);
            self.load_status
                .store(LOAD_STATUS_NO_PATH, Ordering::SeqCst);
            return;
        };
        self.load_dict_worker(path.to_path_buf(), generation);
    }

    fn load_dict_worker(&self, path: PathBuf, generation: u64) {
        let domains_dir = path.parent().map(|d| d.join("domains"));
        let db_exists = domains_dir
            .as_ref()
            .is_some_and(|d| d.join("domains.db").exists());

        let domain_handle = if db_exists {
            domains_dir.clone().map(|dir| {
                std::thread::spawn(move || {
                    let dir_str = dir.to_string_lossy().into_owned();
                    let dd = build_domain_data(&dir);
                    // 在后台加载线程预热 N6 内容哈希，避免首键热路径承担数十 MB SHA-256 延迟
                    if let Some(ref d) = dd {
                        let _ = d.content_hash128();
                    }
                    (dir_str, dd)
                })
            })
        } else {
            None
        };

        // 与系统词库 / 领域词库并行加载 bigram 并预热 LM 哈希（零首键冷启动毛刺）
        let bg_path_opt = path
            .parent()
            .map(|d| d.join("bigram.db"))
            .filter(|p| p.exists());
        let already_bg = self
            .paths
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .bigram
            .is_some();
        let lm_arc = self
            .layers
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .lm
            .clone();
        let bg_and_lm_handle = std::thread::spawn(move || {
            if let Some(ref lm) = lm_arc {
                let _ = lm.content_hash128();
            }
            let _ = neural_lm::global_model_hash128();
            if !already_bg && let Some(bg_path) = bg_path_opt {
                let mtime = std::fs::metadata(&bg_path)
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                let lex = load_bigram_cached(&bg_path, 1, usize::MAX);
                if lex.entry_count() > 0 {
                    let _ = lex.content_hash128();
                    return Some((
                        (bg_path.to_string_lossy().into_owned(), mtime),
                        Arc::new(lex),
                    ));
                }
            }
            None
        });

        let sys_res = load_system_and_common(&path);
        if let Ok((ref sys, ref common, ref poly)) = sys_res {
            let _ = sys.content_hash128();
            let _ = common.content_hash128();
            if let Some(p) = poly {
                let _ = p.content_hash128();
            }
        }

        let bg_result = bg_and_lm_handle.join().ok().flatten();
        let domain_result = domain_handle.and_then(|h| h.join().ok());

        if self.generation.load(Ordering::SeqCst) != generation {
            log_sink::info("系统词库结果已过期，丢弃旧代际");
            return;
        }

        if let Some((bg_key, bg_arc)) = bg_result {
            let mut g = self.layers.write().unwrap_or_else(|e| e.into_inner());
            g.bigram = bg_arc;
            g.rebuild_snapshot();
            drop(g);
            self.paths.lock().unwrap_or_else(|e| e.into_inner()).bigram = Some(bg_key);
        }

        match sys_res {
            Ok((sys, common, poly)) => {
                let entry_count = sys.full_index().entry_count();
                let prefix_count = sys.index().len();
                let mut domain_arc = Arc::new(DomainLexicon::empty());
                if let Some((dir_str, dom_opt)) = domain_result {
                    self.paths.lock().unwrap_or_else(|e| e.into_inner()).domain = Some(dir_str);
                    if let Some(dd) = dom_opt {
                        self.memory.reset_domain_heat(dd.initial_heat().to_vec());
                        domain_arc = Arc::new(dd);
                    }
                }
                {
                    let mut g = self.layers.write().unwrap_or_else(|e| e.into_inner());
                    g.system = Arc::new(sys);
                    g.common = Arc::new(common);
                    g.domain = domain_arc;
                    if let Some(p) = poly {
                        g.polyphone = Arc::new(p);
                    }
                    g.rebuild_snapshot();
                    let _ = g.snapshot.content_hash128();
                }

                // 若在 swap 前已挂载 user_dict.db 且尚未自愈，执行一次性自愈重加载
                let user_path = self
                    .paths
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .user
                    .clone();
                if let Some(up) = user_path
                    && !Self::is_user_dict_healed(&up)
                {
                    write_back::flush(true);
                    self.load_user_dict_internal(&up);
                }

                self.ready.store(true, Ordering::SeqCst);
                self.load_status.store(LOAD_STATUS_READY, Ordering::SeqCst);
                log_sink::info(&format!(
                    "大词库加载完成：{entry_count} 词条 / {prefix_count} 前缀"
                ));
            }
            Err(e) => {
                log_sink::warn(&format!(
                    "词库加载失败 {}: {e}，降级内置词库",
                    path.display()
                ));
                if let Some((dir_str, Some(dd))) = domain_result {
                    self.paths.lock().unwrap_or_else(|e| e.into_inner()).domain = Some(dir_str);
                    self.memory.reset_domain_heat(dd.initial_heat().to_vec());
                    let mut g = self.layers.write().unwrap_or_else(|e| e.into_inner());
                    g.domain = Arc::new(dd);
                    g.rebuild_snapshot();
                }
                let status = probe_load_failure(&path);
                self.ready.store(false, Ordering::SeqCst);
                self.load_status.store(status, Ordering::SeqCst);
            }
        }

        if !db_exists && let Some(dir) = domains_dir {
            self.set_domain_dict_path(Some(&dir));
        }
    }

    pub fn set_domain_dict_path(&self, path: Option<&Path>) {
        let path_str = path.map(|p| p.to_string_lossy().into_owned());
        {
            let p = self.paths.lock().unwrap_or_else(|e| e.into_inner());
            if p.domain == path_str {
                return;
            }
        }
        let loaded = match path {
            Some(dir) => {
                if dir.join("domains.db").exists() {
                    build_domain_data(dir)
                } else {
                    load_domains_from_txt_dir(dir)
                }
            }
            None => None,
        };
        {
            let mut g = self.layers.write().unwrap_or_else(|e| e.into_inner());
            match loaded {
                Some(dd) => {
                    self.memory.reset_domain_heat(dd.initial_heat().to_vec());
                    g.domain = Arc::new(dd);
                }
                None => {
                    self.memory.reset_domain_heat(Vec::new());
                    g.domain = Arc::new(DomainLexicon::empty());
                }
            }
            g.rebuild_snapshot();
        }
        self.paths.lock().unwrap_or_else(|e| e.into_inner()).domain = path_str;
    }

    pub fn set_bigram_path(&self, path: &Path, min_count: u32, per_prev: usize) -> usize {
        let mtime = std::fs::metadata(path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let key = (path.to_string_lossy().into_owned(), mtime);
        {
            let p = self.paths.lock().unwrap_or_else(|e| e.into_inner());
            if p.bigram.as_ref() == Some(&key) {
                return self
                    .layers
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .bigram
                    .entry_count();
            }
        }
        let lex = load_bigram_cached(path, min_count, per_prev);
        let pairs = lex.entry_count();
        if pairs == 0 {
            return 0;
        }
        let _ = lex.content_hash128();
        {
            let mut g = self.layers.write().unwrap_or_else(|e| e.into_inner());
            g.bigram = Arc::new(lex);
            g.rebuild_snapshot();
            let _ = g.snapshot.content_hash128();
        }
        self.paths.lock().unwrap_or_else(|e| e.into_inner()).bigram = Some(key);
        pairs
    }

    pub fn install_bigram_pairs(&self, pairs: &BTreeMap<String, Vec<(String, u32)>>) {
        let lex = if pairs.is_empty() {
            BigramLexicon::empty()
        } else {
            BigramLexicon::from_pairs(pairs).unwrap_or_default()
        };
        let mut g = self.layers.write().unwrap_or_else(|e| e.into_inner());
        g.bigram = Arc::new(lex);
        g.rebuild_snapshot();
    }

    pub fn set_context_prior_path(&self, path: Option<&Path>) -> usize {
        let path_str = path.map(|p| p.to_string_lossy().into_owned());
        {
            let p = self.paths.lock().unwrap_or_else(|e| e.into_inner());
            if p.context_prior == path_str {
                return 0;
            }
        }
        let Some(p) = path else {
            self.memory.set_context_prior(BTreeMap::new());
            self.paths
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .context_prior = None;
            return 0;
        };
        let max_w = tuning::tuning().context_prior_max_weight;
        let rows = write_back::load_context_prior(p, 5, 16);
        let mut map: BTreeMap<String, Vec<(String, u32)>> = BTreeMap::new();
        let mut loaded = 0usize;
        for (prev, next, count) in rows {
            if prev.is_empty() || next.is_empty() || prev == next {
                continue;
            }
            let weight = ((count as f64).ln().round() as u32).clamp(1, max_w.max(1));
            let list = map.entry(prev).or_default();
            if !list.iter().any(|(w, _)| w == &next) {
                list.push((next, weight));
                loaded += 1;
            }
        }
        self.memory.set_context_prior(map);
        self.paths
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .context_prior = path_str;
        loaded
    }

    pub fn set_radical_path(&self, path: Option<&Path>) {
        radical::init(path);
    }

    pub fn set_polyphone_misread_file(&self, path: &Path) -> usize {
        match PolyphoneMisreadTable::load_file(path) {
            Ok(table) => {
                let n = table.len();
                let mut g = self.layers.write().unwrap_or_else(|e| e.into_inner());
                g.polyphone = Arc::new(table);
                g.rebuild_snapshot();
                n
            }
            Err(_) => 0,
        }
    }

    pub fn set_user_dict_path(&self, path: Option<&Path>) {
        let new_path = path.map(Path::to_path_buf);
        {
            let mut p = self.paths.lock().unwrap_or_else(|e| e.into_inner());
            p.user_disabled = new_path.is_none();
            if p.user == new_path {
                return;
            }
        }
        if self.memory.db_path().is_some() {
            let _ = self.memory.checkpoint();
            self.memory.close();
        }
        write_back::close();
        match new_path {
            Some(ref p) => {
                self.paths.lock().unwrap_or_else(|e| e.into_inner()).user = Some(p.clone());
                self.load_user_dict_internal(p);
            }
            None => {
                self.paths.lock().unwrap_or_else(|e| e.into_inner()).user = None;
                self.memory.detach_sqlite();
                log_sink::info("用户词库已禁用");
            }
        }
    }

    pub fn resolve_user_dict_path(&self, explicit: Option<&Path>) -> Option<PathBuf> {
        if let Some(p) = explicit
            && !p.as_os_str().is_empty()
        {
            return Some(p.to_path_buf());
        }
        let p = self.paths.lock().unwrap_or_else(|e| e.into_inner());
        if p.user_disabled {
            return None;
        }
        if let Some(ref up) = p.user {
            return Some(up.clone());
        }
        #[cfg(test)]
        {
            Some(std::env::temp_dir().join("taishen-runtime-test-userdict.db"))
        }
        #[cfg(not(test))]
        {
            std::env::var_os("APPDATA")
                .map(|a| PathBuf::from(a).join("taishen-ime").join("user_dict.db"))
        }
    }

    pub fn user_dict_stats(&self, explicit: Option<&Path>) -> Result<(usize, usize), String> {
        let path = self
            .resolve_user_dict_path(explicit)
            .ok_or_else(|| "用户词库路径未配置".to_string())?;
        user_io::user_dict_stats(&path)
    }

    pub fn export_user_dict(
        &self,
        explicit: Option<&Path>,
        out_path: &Path,
    ) -> Result<usize, String> {
        let path = self
            .resolve_user_dict_path(explicit)
            .ok_or_else(|| "用户词库路径未配置".to_string())?;
        let _ = self.memory.checkpoint();
        user_io::export_user_dict(&path, out_path)
    }

    pub fn import_user_dict(
        &self,
        explicit: Option<&Path>,
        in_path: &Path,
    ) -> Result<usize, String> {
        let path = self
            .resolve_user_dict_path(explicit)
            .ok_or_else(|| "用户词库路径未配置".to_string())?;
        let imported = user_io::import_user_dict(&path, in_path)?;
        let should_reload = {
            let p = self.paths.lock().unwrap_or_else(|e| e.into_inner());
            !p.user_disabled && p.user.as_deref() == Some(path.as_path())
        };
        if should_reload {
            self.load_user_dict_internal(&path);
        }
        Ok(imported)
    }

    pub fn clear_user_dict(&self, explicit: Option<&Path>) -> Result<(), String> {
        let path = self
            .resolve_user_dict_path(explicit)
            .ok_or_else(|| "用户词库路径未配置".to_string())?;
        self.memory.close();
        user_io::clear_user_dict(&path)?;
        self.memory.apply_op(MemoryOp::ClearUserWords);
        Ok(())
    }

    pub fn flush_user_writes(&self, force: bool) {
        write_back::flush(force);
        if force {
            let _ = self.memory.flush_wal();
            let _ = self.memory.checkpoint();
        }
    }

    pub fn shutdown(&self) {
        write_back::flush(true);
        let _ = self.memory.checkpoint();
        self.memory.close();
        write_back::close();
    }

    fn load_user_dict_internal(&self, path: &Path) {
        match write_back::open_user_db(path) {
            Ok(conn) => {
                let _ = conn.execute_batch(
                    "CREATE TABLE IF NOT EXISTS user_dict (
                        pinyin TEXT NOT NULL,
                        word TEXT NOT NULL,
                        frequency INTEGER DEFAULT 1,
                        last_used INTEGER DEFAULT 0,
                        PRIMARY KEY (pinyin, word)
                    );
                    CREATE INDEX IF NOT EXISTS idx_user_pinyin ON user_dict(pinyin);",
                );
                let maybe_rows: Option<Vec<(String, String, u32, i64)>> = conn
                    .prepare("SELECT pinyin, word, frequency, last_used FROM user_dict ORDER BY pinyin, word")
                    .ok()
                    .and_then(|mut stmt| {
                        stmt.query_map([], |row| {
                            Ok((
                                row.get::<_, String>(0)?,
                                row.get::<_, String>(1)?,
                                row.get::<_, u32>(2)?,
                                row.get::<_, i64>(3)?,
                            ))
                        })
                        .ok()
                        .map(|rows| rows.flatten().collect())
                    });
                if let Some(raw_rows) = maybe_rows {
                    let full_ready = self
                        .layers
                        .read()
                        .unwrap_or_else(|e| e.into_inner())
                        .system
                        .full_index()
                        .len()
                        >= 1000;
                    let (final_rows, healed_changed) = if full_ready {
                        self.heal_user_dict_once(path, &conn, raw_rows)
                    } else {
                        (raw_rows, false)
                    };
                    drop(conn);

                    let (pins, demotes) = write_back::load_pin_demote_state(path);
                    let (scoped_pins, scoped_demotes) =
                        write_back::load_scoped_pin_demote_state(path);
                    let pairs = write_back::load_context_pairs(path, 1, 16);
                    self.memory.attach_sqlite_snapshot(
                        path,
                        final_rows,
                        pins,
                        demotes,
                        scoped_pins,
                        scoped_demotes,
                        pairs,
                        !healed_changed,
                    );

                    let max_entries = self.user_dict_max_entries.load(Ordering::Relaxed);
                    if max_entries > 0 && self.memory.latest_view().user_entry_count() > max_entries
                    {
                        let now_secs = unix_now_secs();
                        let evicted = self
                            .memory
                            .prune_user_words_lru(max_entries, now_secs, None);
                        if evicted > 0 {
                            log_sink::info(&format!("用户词库启动整理: 淘汰 {evicted} 条低活词条"));
                        }
                    }
                    log_sink::info(&format!(
                        "用户词库加载成功: {} 条（memory_epoch={}）",
                        self.memory.latest_view().user_entry_count(),
                        self.memory.current_epoch()
                    ));
                }
            }
            Err(e) => {
                log_sink::error(&format!("用户词库打开失败（降级为空）: {e}"));
            }
        }
    }

    fn is_user_dict_healed(path: &Path) -> bool {
        let Ok(conn) = write_back::open_user_db(path) else {
            return true;
        };
        conn.query_row(
            "SELECT value FROM meta WHERE key = 'user_dict_heal_v1'",
            [],
            |r| r.get::<_, String>(0),
        )
        .ok()
        .as_deref()
            == Some("1")
    }

    fn pinyin_matches_word(&self, norm_py: &str, word: &str) -> bool {
        let g = self.layers.read().unwrap_or_else(|e| e.into_inner());
        if g.system
            .full_index()
            .get(norm_py)
            .is_some_and(|es| es.find_word_freq(word).is_some())
        {
            return true;
        }
        if g.common
            .full_index()
            .get(norm_py)
            .is_some_and(|es| es.iter().any(|(w, _)| w == word))
        {
            return true;
        }
        if g.domain
            .full_index()
            .get(norm_py)
            .is_some_and(|es| es.find_word_freq(word).is_some())
        {
            return true;
        }
        let simp = trad::to_simplified(word);
        if simp != word {
            return g
                .system
                .full_index()
                .get(norm_py)
                .is_some_and(|es| es.find_word_freq(&simp).is_some())
                || g.common
                    .full_index()
                    .get(norm_py)
                    .is_some_and(|es| es.iter().any(|(w, _)| w == &simp));
        }
        false
    }

    fn heal_user_dict_once(
        &self,
        path: &Path,
        conn: &Connection,
        rows: Vec<(String, String, u32, i64)>,
    ) -> (Vec<(String, String, u32, i64)>, bool) {
        let _ = conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);",
        );
        let already_healed = conn
            .query_row(
                "SELECT value FROM meta WHERE key = 'user_dict_heal_v1'",
                [],
                |r| r.get::<_, String>(0),
            )
            .ok()
            .as_deref()
            == Some("1");
        if already_healed {
            return (rows, false);
        }
        if rows.is_empty() {
            let _ = conn.execute(
                "INSERT OR REPLACE INTO meta (key, value) VALUES ('user_dict_heal_v1', '1')",
                [],
            );
            return (rows, false);
        }

        let mut need_words: HashSet<String> = HashSet::new();
        let mut is_fast_valid: Vec<bool> = Vec::with_capacity(rows.len());
        for (raw_py, word, _, _) in &rows {
            let (stripped, _) = pinyin::parse_delimited(raw_py);
            let norm = pinyin::normalize_v(&stripped.to_lowercase());
            let ok = !raw_py.contains('\'')
                && norm == *raw_py
                && pinyin::is_complete_pinyin(&norm)
                && self.pinyin_matches_word(&norm, word);
            is_fast_valid.push(ok);
            if !ok {
                need_words.insert(word.clone());
                let simp = trad::to_simplified(word);
                if simp != *word {
                    need_words.insert(simp);
                }
            }
        }
        if need_words.is_empty() {
            let _ = conn.execute(
                "INSERT OR REPLACE INTO meta (key, value) VALUES ('user_dict_heal_v1', '1')",
                [],
            );
            return (rows, false);
        }

        type ReadingPool = (Vec<(String, u32)>, Vec<(String, u32)>, Vec<String>);
        let mut readings: HashMap<String, ReadingPool> = HashMap::new();
        {
            let g = self.layers.read().unwrap_or_else(|e| e.into_inner());
            for (py, words) in g.common.full_index() {
                if !pinyin::is_complete_pinyin(py) {
                    continue;
                }
                for (w, rank) in words {
                    if need_words.contains(w) {
                        readings
                            .entry(w.clone())
                            .or_default()
                            .0
                            .push((py.clone(), *rank));
                    }
                }
            }
            for (py, words) in g.system.full_index().iter() {
                for e in words.iter() {
                    if need_words.contains(e.word) {
                        readings
                            .entry(e.word.to_string())
                            .or_default()
                            .1
                            .push((py.to_string(), e.freq));
                    }
                }
            }
            for (py, words) in g.domain.full_index().iter() {
                if !pinyin::is_complete_pinyin(py) {
                    continue;
                }
                for e in words.iter() {
                    if need_words.contains(e.word) {
                        readings
                            .entry(e.word.to_string())
                            .or_default()
                            .2
                            .push(py.to_string());
                    }
                }
            }
        }

        let mut merged: BTreeMap<(String, String), (u32, i64)> = BTreeMap::new();
        let mut delete_keys: Vec<(String, String)> = Vec::new();
        let mut merged_count = 0usize;
        let mut dropped_count = 0usize;

        for ((raw_py, word, freq, last_used), &fast_ok) in rows.iter().zip(is_fast_valid.iter()) {
            if fast_ok {
                let entry = merged
                    .entry((raw_py.clone(), word.clone()))
                    .or_insert((0, 0));
                entry.0 = entry.0.saturating_add(*freq);
                entry.1 = entry.1.max(*last_used);
                continue;
            }
            let (stripped, _) = pinyin::parse_delimited(raw_py);
            let norm = pinyin::normalize_v(&stripped.to_lowercase());
            let simp = trad::to_simplified(word);
            let pool = readings
                .get(word)
                .or_else(|| (simp != *word).then(|| readings.get(&simp)).flatten());
            let target_py = match pool {
                None => (!norm.is_empty()).then_some(norm),
                Some((com, sys, dom)) => com
                    .iter()
                    .filter(|(py, _)| input_matches_reading(&norm, py))
                    .min_by_key(|(_, rank)| *rank)
                    .map(|(py, _)| py.clone())
                    .or_else(|| {
                        sys.iter()
                            .filter(|(py, _)| input_matches_reading(&norm, py))
                            .max_by_key(|(_, f)| *f)
                            .map(|(py, _)| py.clone())
                    })
                    .or_else(|| {
                        dom.iter()
                            .find(|py| input_matches_reading(&norm, py))
                            .cloned()
                    }),
            };
            match target_py {
                Some(tpy) if tpy == *raw_py => {
                    let entry = merged
                        .entry((raw_py.clone(), word.clone()))
                        .or_insert((0, 0));
                    entry.0 = entry.0.saturating_add(*freq);
                    entry.1 = entry.1.max(*last_used);
                }
                Some(tpy) => {
                    delete_keys.push((raw_py.clone(), word.clone()));
                    let entry = merged.entry((tpy, word.clone())).or_insert((0, 0));
                    entry.0 = entry.0.saturating_add(*freq);
                    entry.1 = entry.1.max(*last_used);
                    merged_count += 1;
                }
                None => {
                    delete_keys.push((raw_py.clone(), word.clone()));
                    dropped_count += 1;
                }
            }
        }

        let mut healed_changed = false;
        if merged_count > 0 || dropped_count > 0 {
            let mut backup_os = path.as_os_str().to_os_string();
            backup_os.push(".bak-heal-v1");
            let backup_path = PathBuf::from(backup_os);
            if !backup_path.exists() && path.exists() {
                let _ = std::fs::copy(path, &backup_path);
            }
            if conn.execute_batch("BEGIN IMMEDIATE;").is_ok() {
                for (old_py, old_w) in &delete_keys {
                    let _ = conn.execute(
                        "DELETE FROM user_dict WHERE pinyin = ?1 AND word = ?2",
                        rusqlite::params![old_py, old_w],
                    );
                }
                for ((py, word), (freq, last_used)) in &merged {
                    let _ = conn.execute(
                        "INSERT OR REPLACE INTO user_dict (pinyin, word, frequency, last_used) VALUES (?1, ?2, ?3, ?4)",
                        rusqlite::params![py, word, *freq, *last_used],
                    );
                }
                let _ = conn.execute(
                    "INSERT OR REPLACE INTO meta (key, value) VALUES ('user_dict_heal_v1', '1')",
                    [],
                );
                if conn.execute_batch("COMMIT;").is_ok() {
                    healed_changed = true;
                } else {
                    let _ = conn.execute_batch("ROLLBACK;");
                }
            }
        } else {
            let _ = conn.execute(
                "INSERT OR REPLACE INTO meta (key, value) VALUES ('user_dict_heal_v1', '1')",
                [],
            );
        }

        let out: Vec<(String, String, u32, i64)> = merged
            .into_iter()
            .map(|((py, w), (f, t))| (py, w, f, t))
            .collect();
        (out, healed_changed)
    }

    /// 反查词的规范全拼（用户词 → 常用 → 领域 → 系统）。
    pub fn canonical_pinyin_for_word(&self, word: &str) -> Option<String> {
        let mem = self.memory.latest_view();
        if let Some((py, _, _)) = mem.user_word_readings(word).first() {
            return Some(py.clone());
        }
        let snap = self.snapshot();
        snap.canonical_pinyin_for_word(word)
    }

    /// 反查词的来源：`1=用户词 / 2=专业词库 / 3=系统词`。
    pub fn word_source(&self, word: &str) -> i32 {
        if self.memory.latest_view().has_user_word_readings(word) {
            return 1;
        }
        let g = self.layers.read().unwrap_or_else(|e| e.into_inner());
        if g.domain.word_domain_map().get(word).is_some() {
            return 2;
        }
        3
    }

    /// 从多候选拼音串（如双拼多分支解码结果）中解析最优规范学习键。
    pub fn resolve_learn_pinyin_candidates(
        &self,
        candidates: &[String],
        word: &str,
    ) -> Option<String> {
        if candidates.len() <= 1 {
            return candidates
                .first()
                .and_then(|py| self.resolve_learn_pinyin(py, word));
        }
        for raw in candidates {
            if raw.is_empty() || !raw.is_ascii() {
                continue;
            }
            let (stripped, _) = pinyin::parse_delimited(raw);
            let key = pinyin::normalize_v(&stripped.to_lowercase());
            if pinyin::is_complete_pinyin(&key) && self.pinyin_matches_word(&key, word) {
                return Some(key);
            }
        }
        for raw in candidates {
            if let Some(resolved) = self.resolve_learn_pinyin(raw, word) {
                return Some(resolved);
            }
        }
        None
    }

    /// 为一次选词解析应写入用户词库的规范学习键。
    pub fn resolve_learn_pinyin(&self, input_pinyin: &str, word: &str) -> Option<String> {
        // 学习键只接受 ASCII 拼音串：语音/外部词条提交时 buffer 可能是中文文本，
        // 下游 pinyin 切分按 ASCII 假设按字节推进会在非 char 边界 panic。
        if input_pinyin.is_empty() || word.is_empty() || !input_pinyin.is_ascii() {
            return None;
        }
        let (stripped, _) = pinyin::parse_delimited(input_pinyin);
        let key = pinyin::normalize_v(&stripped.to_lowercase());
        if pinyin::is_complete_pinyin(&key) && self.pinyin_matches_word(&key, word) {
            return Some(key);
        }
        let mut has_any_reading = false;
        let g = self.layers.read().unwrap_or_else(|e| e.into_inner());

        let mut best_common: Option<(u32, String)> = None;
        for (py, words) in g.common.full_index() {
            if let Some((_, rank)) = words.iter().find(|(w, _)| w == word) {
                if !pinyin::is_complete_pinyin(py) {
                    continue;
                }
                has_any_reading = true;
                if input_matches_reading(&key, py)
                    && best_common.as_ref().is_none_or(|(r, _)| *rank < *r)
                {
                    best_common = Some((*rank, py.clone()));
                }
            }
        }
        if let Some((_, py)) = best_common {
            return Some(py);
        }

        let mut best_sys: Option<(u32, String)> = None;
        for (py, words) in g.system.full_index().iter() {
            if let Some(freq) = words.find_word_freq(word) {
                has_any_reading = true;
                if input_matches_reading(&key, py)
                    && best_sys.as_ref().is_none_or(|(f, _)| freq > *f)
                {
                    best_sys = Some((freq, py.to_string()));
                }
            }
        }
        if let Some((_, py)) = best_sys {
            return Some(py);
        }

        for (py, words) in FullMapRef::Mapped(g.domain.full_index()).iter() {
            if words.into_iter().any(|(w, _)| w == word) {
                if !pinyin::is_complete_pinyin(py) {
                    continue;
                }
                has_any_reading = true;
                if input_matches_reading(&key, py) {
                    return Some(py.to_string());
                }
            }
        }
        drop(g);

        let mem = self.memory.latest_view();
        for (py, _, _) in mem.user_word_readings(word).iter() {
            if !pinyin::is_complete_pinyin(py) {
                continue;
            }
            has_any_reading = true;
            if input_matches_reading(&key, py) {
                return Some(py.clone());
            }
        }
        if !has_any_reading { Some(key) } else { None }
    }
}

/// 判断规范全拼 `full_py` 是否能由用户输入串 `input_key`（前缀 / 简拼 / 混拼）合理匹配。
pub fn input_matches_reading(input_key: &str, full_py: &str) -> bool {
    if input_key.is_empty() || full_py.is_empty() {
        return false;
    }
    if full_py.starts_with(input_key) {
        return true;
    }
    let initials = pinyin::to_initial_string(full_py);
    if !initials.is_empty() && initials.starts_with(input_key) {
        return true;
    }
    let syls = split_into_syllables(full_py);
    if syls.len() < 2 || syls.join("") != full_py {
        return false;
    }
    let ib = input_key.as_bytes();
    let n = ib.len();
    let mut reachable = vec![false; n + 1];
    reachable[0] = true;
    for syl in &syls {
        let sb = syl.as_bytes();
        let mut next = vec![false; n + 1];
        for pos in 0..n {
            if !reachable[pos] {
                continue;
            }
            let max_take = sb.len().min(n - pos);
            for take in 1..=max_take {
                if ib[pos..pos + take] == sb[..take] {
                    next[pos + take] = true;
                } else {
                    break;
                }
            }
        }
        if next[n] {
            return true;
        }
        reachable = next;
    }
    false
}

/// 宿主层统一 Unix 秒时钟（N9：绝不进入 `core` 或 `UserMemory`，仅在宿主边界注入事件/记忆时间戳）。
#[inline]
pub fn unix_now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[inline]
pub fn unix_now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 辅助函数：将多条词频对按精确拼音优先排序（复用 `dict::system::sort_by_exact_then_freq`）。
#[allow(dead_code)]
pub(crate) fn sort_entries(entries: &mut [(String, u32, usize)], key_len: usize) {
    sort_by_exact_then_freq(entries, key_len);
}

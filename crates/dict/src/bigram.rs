//! Bigram 静态共现表只读快照（`TSBGRAM3` 零拷贝容器与严格只读 SQLite 加载）。

use std::collections::BTreeMap;
#[cfg(feature = "sqlite")]
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use protocol::Hash128;

use crate::hash::Sha256;
use crate::mapped::{self, Backing, ContainerView, MappedIndex, WordPoolBuilder};

/// `SEC_BIGRAM_META` 固定长度：`(db_len: u64, db_mtime: u64, pair_count: u64)`。
pub const BIGRAM_META_LEN: usize = 24;

/// `bigram.db` → `bigram.db.bin`。
pub fn bigram_bin_path(path: &Path) -> PathBuf {
    let mut s = path.as_os_str().to_os_string();
    s.push(".bin");
    PathBuf::from(s)
}

/// 源库签名：`(字节数, mtime 秒)`，用于缓存有效性判定。
pub fn db_signature(path: &Path) -> (u64, u64) {
    let meta = std::fs::metadata(path).ok();
    let len = meta.as_ref().map(|m| m.len()).unwrap_or(0);
    let mtime = meta
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    (len, mtime)
}

pub fn build_bigram_meta_bytes(db: &Path, pair_count: usize) -> [u8; BIGRAM_META_LEN] {
    let (db_len, db_mtime) = db_signature(db);
    let mut meta = [0u8; BIGRAM_META_LEN];
    meta[0..8].copy_from_slice(&db_len.to_le_bytes());
    meta[8..16].copy_from_slice(&db_mtime.to_le_bytes());
    meta[16..24].copy_from_slice(&(pair_count as u64).to_le_bytes());
    meta
}

/// 将有序 Bigram 表编码为 `TSBGRAM3` 容器字节流（纯内存，不写盘）。
pub fn build_bigram_bin_bytes_btree(
    db: &Path,
    table: &BTreeMap<String, Vec<(String, u32)>>,
) -> Result<Vec<u8>, String> {
    let pair_count: usize = table.values().map(Vec::len).sum();
    let mut pool =
        WordPoolBuilder::with_capacity(table.len().max(16), pair_count.saturating_mul(6));
    let idx_sec = mapped::build_index_section_pairs(table, &mut pool)?;
    let wp_sec = pool.finish();
    let meta = build_bigram_meta_bytes(db, pair_count);
    Ok(mapped::build_container_with_header(
        mapped::BIGRAM_CONTAINER_MAGIC,
        mapped::BIGRAM_CONTAINER_VERSION,
        &[
            (mapped::SEC_WORD_POOL, &wp_sec),
            (mapped::SEC_BIGRAM_INDEX, &idx_sec),
            (mapped::SEC_BIGRAM_META, &meta),
        ],
    ))
}

/// 解析 `TSBGRAM3` 容器并可选校验源 `.db` 签名。
pub fn parse_bigram_container(
    verify_db: Option<&Path>,
    backing: Arc<Backing>,
) -> Result<MappedIndex, String> {
    let view = ContainerView::parse_with_header(
        backing,
        mapped::BIGRAM_CONTAINER_MAGIC,
        mapped::BIGRAM_CONTAINER_VERSION,
    )?;
    let wp_range = view
        .section_range(mapped::SEC_WORD_POOL)
        .ok_or_else(|| "bigram 容器缺少 SEC_WORD_POOL".to_string())?;
    let idx_range = view
        .section_range(mapped::SEC_BIGRAM_INDEX)
        .ok_or_else(|| "bigram 容器缺少 SEC_BIGRAM_INDEX".to_string())?;
    let meta = view
        .section_bytes(mapped::SEC_BIGRAM_META)
        .ok_or_else(|| "bigram 容器缺少 SEC_BIGRAM_META".to_string())?;
    if meta.len() != BIGRAM_META_LEN {
        return Err(format!("bigram 元数据长度异常: {}", meta.len()));
    }
    let bin_len = u64::from_le_bytes(meta[0..8].try_into().map_err(|_| "meta len")?);
    let bin_mtime = u64::from_le_bytes(meta[8..16].try_into().map_err(|_| "meta mtime")?);
    let pair_count = u64::from_le_bytes(meta[16..24].try_into().map_err(|_| "meta pairs")?);
    if let Some(db) = verify_db {
        let (db_len, db_mtime) = db_signature(db);
        if bin_len != db_len || bin_mtime != db_mtime {
            return Err(format!(
                "bigram .bin 与源库不一致（bin {bin_len}B@{bin_mtime} vs db {db_len}B@{db_mtime}），重建"
            ));
        }
    }
    let idx = MappedIndex::from_container(Arc::clone(view.backing()), wp_range, idx_range)?;
    if idx.entry_count() as u64 != pair_count {
        return Err(format!(
            "bigram .bin 条目数校验失败: {} vs {pair_count}",
            idx.entry_count()
        ));
    }
    Ok(idx)
}

/// 在给定 `MappedIndex` 内查询 `(prev, next)` 搭配档位（0 = 无统计）。
#[inline]
pub fn bigram_score_in(idx: &MappedIndex, prev: &str, next: &str) -> u32 {
    idx.get(prev)
        .and_then(|list| list.find_word_freq(next))
        .unwrap_or(0)
}

/// 以严格只读模式从 `bigram.db` 读取搭配表（文件缺失或损坏返回空表）。
#[cfg(feature = "sqlite")]
pub fn load_bigram_from_sqlite_readonly(
    path: &Path,
    min_count: u32,
    per_prev: usize,
) -> HashMap<String, Vec<(String, u32)>> {
    let mut table: HashMap<String, Vec<(String, u32)>> = HashMap::new();
    if !path.exists() {
        return table;
    }
    let flags =
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let Ok(conn) = rusqlite::Connection::open_with_flags(path, flags) else {
        return table;
    };
    let Ok(mut stmt) = conn.prepare(
        "SELECT prev, next, count FROM context_prior WHERE count >= ?1 \
         ORDER BY prev, count DESC, next",
    ) else {
        return table;
    };
    if let Ok(rows) = stmt.query_map(rusqlite::params![min_count], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, u32>(2)?,
        ))
    }) {
        for (prev, next, count) in rows.flatten() {
            let entry = table.entry(prev).or_default();
            if entry.len() < per_prev {
                entry.push((next, count));
            }
        }
    }
    table
}

/// 不可变 Bigram 只读快照（`TSBGRAM3`）。
#[derive(Debug)]
pub struct BigramLexicon {
    index: MappedIndex,
    hash: OnceLock<Hash128>,
}

impl Default for BigramLexicon {
    fn default() -> Self {
        Self::empty()
    }
}

impl BigramLexicon {
    pub fn empty() -> Self {
        Self {
            index: MappedIndex::empty(),
            hash: OnceLock::new(),
        }
    }

    pub fn from_mapped(index: MappedIndex) -> Self {
        Self {
            index,
            hash: OnceLock::new(),
        }
    }

    pub fn from_pairs(table: &BTreeMap<String, Vec<(String, u32)>>) -> Result<Self, String> {
        let index = if table.is_empty() {
            MappedIndex::empty()
        } else {
            MappedIndex::from_pairs(table)?
        };
        Ok(Self::from_mapped(index))
    }

    /// 以只读 mmap 打开 `TSBGRAM3` 容器（不校验源 `.db`，适用于纯只读部署与 V1 WFST）。
    pub fn open_bin(bin_path: &Path) -> Result<Self, String> {
        let backing = Backing::open_mmap(bin_path)?;
        let idx = parse_bigram_container(None, backing)?;
        Ok(Self::from_mapped(idx))
    }

    /// 以只读 mmap 打开 `TSBGRAM3` 容器并校验源 `.db` 签名。
    pub fn open_bin_verified(db_path: &Path, bin_path: &Path) -> Result<Self, String> {
        let backing = Backing::open_mmap(bin_path)?;
        let idx = parse_bigram_container(Some(db_path), backing)?;
        Ok(Self::from_mapped(idx))
    }

    #[inline]
    pub fn index(&self) -> &MappedIndex {
        &self.index
    }

    #[inline]
    pub fn is_available(&self) -> bool {
        self.index.entry_count() > 0
    }

    #[inline]
    pub fn prev_count(&self) -> usize {
        self.index.len()
    }

    #[inline]
    pub fn entry_count(&self) -> usize {
        self.index.entry_count()
    }

    #[inline]
    pub fn score(&self, prev: &str, next: &str) -> u32 {
        bigram_score_in(&self.index, prev, next)
    }

    pub fn scores(&self, prev: &str, nexts: &[&str]) -> Vec<u32> {
        match self.index.get(prev) {
            Some(list) => nexts
                .iter()
                .map(|n| list.find_word_freq(n).unwrap_or(0))
                .collect(),
            None => vec![0; nexts.len()],
        }
    }

    /// 按键字典序遍历全部 `(prev, next, count)`（面向 V1 WFST `G` 构建）。
    pub fn for_each_pair(&self, f: &mut dyn FnMut(&str, &str, u32) -> bool) {
        for (prev, entries) in self.index.iter() {
            for e in entries.iter() {
                if !f(prev, e.word, e.freq) {
                    return;
                }
            }
        }
    }

    /// 惰性计算 Bigram 表的 128 位内容哈希。
    pub fn content_hash128(&self) -> Hash128 {
        *self.hash.get_or_init(|| {
            let mut h = Sha256::new();
            h.update(b"taishen.dict.bigram.v1");
            h.update_len_prefixed(self.index.raw_word_pool_bytes());
            h.update_len_prefixed(self.index.raw_index_bytes());
            h.finalize_trunc128()
        })
    }
}

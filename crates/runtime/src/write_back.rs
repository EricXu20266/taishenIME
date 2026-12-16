//! 用户数据 SQLite 写入缓冲与持久化存储访问（S1-4 从 `engine/src/dictionary/write_back.rs` 迁入）。
//!
//! 职责：
//! - 批量聚合 `user_dict` 学词与 `context_pairs` 搭配写入（累计 20 条或满 2 秒合并单事务，复用常驻连接）；
//! - 统一 SQLite 打开策略：`PRAGMA journal_mode=WAL`、`synchronous=NORMAL`、`busy_timeout=2000`；
//! - 承载 `pin_words` / `demoted_words` / `pin_entries` / `demoted_entries` / `context_prior` / `meta` 读写；
//! - 所有批量写入均按 `BTreeMap` 字典序落盘，保证跨进程 rowid 顺序确定（S1-1 A 类）。

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::Instant;

use protocol::Hash128;
use rusqlite::{Connection, params};

use crate::log_sink;

/// 队列达到该条数立即落盘
const FLUSH_ENTRIES: usize = 20;
/// 距上次落盘满该毫秒数即落盘（可在写入路径或空闲定时器触发）
const FLUSH_INTERVAL_MS: u128 = 2000;
/// 写入连续失败时队列上限，避免无限膨胀
const QUEUE_HARD_CAP: usize = 400;

/// 编码级提降权条目列表：`(pinyin, word)`。
pub type ScopedWordList = Vec<(String, String)>;

/// SQLite `meta` 表记录的 `UserMemory` 检查点（用于 WAL 重放幂等去重）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemoryCheckpointMeta {
    pub epoch: u64,
    pub hash: Hash128,
}

#[cfg(test)]
pub(crate) static TEST_WRITE_LOCK: Mutex<()> = Mutex::new(());

/// 待写入队列与常驻连接
struct WriteBuffer {
    /// (库文件, 拼音, 词, 时间戳, 频次增量)
    words: Vec<(PathBuf, String, String, i64, i64)>,
    /// (库文件, 前词, 后词)
    pairs: Vec<(PathBuf, String, String)>,
    /// 每个库文件待提交队列对应的最高 `UserMemory` 检查点（与同批写入在同一事务提交）
    checkpoints: BTreeMap<PathBuf, MemoryCheckpointMeta>,
    /// 库文件 → 常驻连接
    conns: HashMap<PathBuf, Connection>,
    last_flush: Instant,
    /// 最近一次落盘失败的根因（由 [`flush_checked`] 取出；供 `checkpoint` 中止 meta 推进）
    last_error: Option<String>,
}

impl WriteBuffer {
    fn new() -> Self {
        Self {
            words: Vec::new(),
            pairs: Vec::new(),
            checkpoints: BTreeMap::new(),
            conns: HashMap::new(),
            last_flush: Instant::now(),
            last_error: None,
        }
    }

    fn pending(&self) -> usize {
        self.words.len() + self.pairs.len()
    }

    fn clear_queues(&mut self) {
        self.words.clear();
        self.pairs.clear();
        self.checkpoints.clear();
        self.last_flush = Instant::now();
    }

    fn reset(&mut self) {
        self.clear_queues();
        self.conns.clear();
    }
}

static BUFFER: LazyLock<Mutex<WriteBuffer>> = LazyLock::new(|| Mutex::new(WriteBuffer::new()));

/// 是否到达落盘阈值
fn due(buf: &WriteBuffer) -> bool {
    let pending = buf.pending();
    pending >= FLUSH_ENTRIES
        || (pending > 0 && buf.last_flush.elapsed().as_millis() >= FLUSH_INTERVAL_MS)
}

/// 记录一次用户词学习（频次增量默认为 1）。内存叠加层已由调用方同步更新，这里只排 SQLite 落盘。
pub fn enqueue_user_word(path: &Path, pinyin: &str, word: &str, now: i64) {
    enqueue_user_word_weighted(path, pinyin, word, 1, now);
}

/// 记录带权重增量的用户词学习（可选附带 `UserMemory` 检查点，随同批事务原子落盘）。
pub fn enqueue_user_word_weighted(path: &Path, pinyin: &str, word: &str, weight: u16, now: i64) {
    enqueue_user_word_with_checkpoint(path, pinyin, word, weight, now, None);
}

/// 记录带权重增量与 `UserMemory` 检查点的用户词学习。
pub fn enqueue_user_word_with_checkpoint(
    path: &Path,
    pinyin: &str,
    word: &str,
    weight: u16,
    now: i64,
    checkpoint: Option<MemoryCheckpointMeta>,
) {
    if pinyin.is_empty() || word.is_empty() || path.as_os_str().is_empty() || weight == 0 {
        return;
    }
    let need = {
        let mut buf = BUFFER.lock().unwrap_or_else(|e| e.into_inner());
        buf.words.push((
            path.to_path_buf(),
            pinyin.to_string(),
            word.to_string(),
            now,
            i64::from(weight),
        ));
        if let Some(meta) = checkpoint {
            buf.checkpoints.insert(path.to_path_buf(), meta);
        }
        due(&buf)
    };
    if need {
        flush(false);
    }
}

/// 记录一次上下文搭配共现。
pub fn enqueue_context_pair(path: &Path, prev: &str, next: &str) {
    enqueue_context_pair_with_checkpoint(path, prev, next, None);
}

/// 记录带 `UserMemory` 检查点的上下文搭配共现。
pub fn enqueue_context_pair_with_checkpoint(
    path: &Path,
    prev: &str,
    next: &str,
    checkpoint: Option<MemoryCheckpointMeta>,
) {
    if prev.is_empty() || next.is_empty() || prev == next || path.as_os_str().is_empty() {
        return;
    }
    let need = {
        let mut buf = BUFFER.lock().unwrap_or_else(|e| e.into_inner());
        buf.pairs
            .push((path.to_path_buf(), prev.to_string(), next.to_string()));
        if let Some(meta) = checkpoint {
            buf.checkpoints.insert(path.to_path_buf(), meta);
        }
        due(&buf)
    };
    if need {
        flush(false);
    }
}

/// 落盘待写队列。`force=false` 时仅在阈值到达才写（供空闲定时器调用）。
pub fn flush(force: bool) {
    let mut buf = BUFFER.lock().unwrap_or_else(|e| e.into_inner());
    if buf.pending() == 0 {
        return;
    }
    if !force && !due(&buf) {
        return;
    }
    write_pending(&mut buf);
}

/// 落盘并返回本次（或最近一次未取走的）失败根因。
///
/// `checkpoint` 必须先调用本函数并确认 `Ok` 再推进 `memory_checkpoint_meta`，
/// 否则 meta 会领先于 `user_dict` 真实数据，重启后重放会永久跳过对应 epoch。
pub fn flush_checked(force: bool) -> Result<(), String> {
    flush(force);
    let mut buf = BUFFER.lock().unwrap_or_else(|e| e.into_inner());
    match buf.last_error.take() {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

/// 强制落盘并关闭全部连接（切换/禁用用户词库、进程退出前调用）。
pub fn close() {
    let mut buf = BUFFER.lock().unwrap_or_else(|e| e.into_inner());
    if buf.pending() > 0 {
        write_pending(&mut buf);
    }
    buf.reset();
}

/// 批量从磁盘 `user_dict` 删除被 LRU 淘汰的 `(pinyin, word)` 条目，并记录整理时间戳（V0.8.2–0.8.3）。
pub fn delete_user_words(path: &Path, entries: &[(String, String)], prune_ts: i64) {
    if entries.is_empty() || path.as_os_str().is_empty() {
        return;
    }
    flush(true);
    let Ok(mut conn) = open_user_db(path) else {
        return;
    };
    let Ok(tx) = conn.transaction() else {
        return;
    };
    let _ = tx.execute_batch("CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT);");
    for (pinyin, word) in entries {
        let _ = tx.execute(
            "DELETE FROM user_dict WHERE pinyin = ?1 AND word = ?2",
            params![pinyin, word],
        );
    }
    let _ = tx.execute(
        "INSERT OR REPLACE INTO meta (key, value) VALUES ('user_dict_last_prune_ts', ?1)",
        params![prune_ts.to_string()],
    );
    let _ = tx.commit();
}

/// 按词从磁盘 `user_dict` 删除该词在所有拼音下的记录（与内存按词删除对称）。
pub fn delete_user_word_by_word(path: &Path, word: &str) {
    if word.is_empty() || path.as_os_str().is_empty() {
        return;
    }
    flush(true);
    if let Ok(conn) = open_user_db(path) {
        let _ = conn.execute("DELETE FROM user_dict WHERE word = ?1", params![word]);
    }
}

/// 当前待写条数（诊断与测试用）
pub fn pending_count() -> usize {
    BUFFER.lock().unwrap_or_else(|e| e.into_inner()).pending()
}

type WordQueueMap = BTreeMap<PathBuf, Vec<(String, String, i64, i64)>>;
type PairQueueMap = BTreeMap<PathBuf, Vec<(String, String)>>;
type CheckpointQueueMap = BTreeMap<PathBuf, MemoryCheckpointMeta>;

/// 取出指定库文件的待写条目并清空队列。
fn take_queues(buf: &mut WriteBuffer) -> (WordQueueMap, PairQueueMap, CheckpointQueueMap, bool) {
    let mut words: WordQueueMap = BTreeMap::new();
    for (path, pinyin, word, ts, delta) in buf.words.drain(..) {
        words
            .entry(path)
            .or_default()
            .push((pinyin, word, ts, delta));
    }
    let mut pairs: PairQueueMap = BTreeMap::new();
    for (path, prev, next) in buf.pairs.drain(..) {
        pairs.entry(path).or_default().push((prev, next));
    }
    let checkpoints = std::mem::take(&mut buf.checkpoints);
    buf.last_flush = Instant::now();
    let overflow = words.values().map(Vec::len).sum::<usize>()
        + pairs.values().map(Vec::len).sum::<usize>()
        > QUEUE_HARD_CAP;
    (words, pairs, checkpoints, overflow)
}

fn write_pending(buf: &mut WriteBuffer) {
    if buf.pending() == 0 {
        return;
    }
    let (mut words, mut pairs, mut checkpoints, _overflow) = take_queues(buf);
    let mut paths: Vec<PathBuf> = words.keys().chain(pairs.keys()).cloned().collect();
    paths.sort();
    paths.dedup();

    for path in paths {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if !buf.conns.contains_key(&path) {
            match open_user_db(&path) {
                Ok(conn) => {
                    buf.conns.insert(path.clone(), conn);
                }
                Err(e) => {
                    log_sink::log_error(&format!("用户词库打开失败（保留待写）: {e}"));
                    buf.last_error = Some(format!("用户词库打开失败: {e}"));
                    if let Some(list) = words.remove(&path) {
                        for (pinyin, word, ts, delta) in list {
                            buf.words.push((path.clone(), pinyin, word, ts, delta));
                        }
                    }
                    if let Some(list) = pairs.remove(&path) {
                        for (prev, next) in list {
                            buf.pairs.push((path.clone(), prev, next));
                        }
                    }
                    if let Some(meta) = checkpoints.remove(&path) {
                        buf.checkpoints.insert(path.clone(), meta);
                    }
                    continue;
                }
            }
        }
        let word_list = words.remove(&path).unwrap_or_default();
        let pair_list = pairs.remove(&path).unwrap_or_default();
        let ckpt = checkpoints.remove(&path);
        let Some(conn) = buf.conns.get_mut(&path) else {
            continue;
        };
        if let Err(e) = apply_pending(conn, &word_list, &pair_list, ckpt) {
            log_sink::log_error(&format!("用户词库批量写入失败: {e}"));
            buf.last_error = Some(format!("用户词库批量写入失败: {e}"));
            for (pinyin, word, ts, delta) in word_list {
                buf.words.push((path.clone(), pinyin, word, ts, delta));
            }
            for (prev, next) in pair_list {
                buf.pairs.push((path.clone(), prev, next));
            }
            if let Some(meta) = ckpt {
                buf.checkpoints.insert(path.clone(), meta);
            }
            buf.conns.remove(&path);
        }
    }

    if buf.pending() > QUEUE_HARD_CAP {
        // 保留最新 FLUSH_ENTRIES 条：队列尾部是最新学习，丢头部（最旧）才不会丢刚发生的操作。
        let drop_words = buf.words.len().saturating_sub(FLUSH_ENTRIES);
        if drop_words > 0 {
            buf.words.drain(0..drop_words);
        }
        let drop_pairs = buf.pairs.len().saturating_sub(FLUSH_ENTRIES);
        if drop_pairs > 0 {
            buf.pairs.drain(0..drop_pairs);
        }
        let msg =
            format!("用户词库待写队列超限，已丢弃最旧 {drop_words} 词 / {drop_pairs} 搭配条目");
        log_sink::log_error(&msg);
        buf.last_error = Some(msg);
    }
}

/// 打开用户词库连接，统一启用 WAL、NORMAL 同步与 2000ms busy_timeout，避免多进程 SQLITE_BUSY。
pub fn open_user_db(path: &Path) -> rusqlite::Result<Connection> {
    let conn = Connection::open(path)?;
    let _ = conn.busy_timeout(std::time::Duration::from_millis(2000));
    let _ = conn.execute_batch(
        "PRAGMA busy_timeout=2000;
         PRAGMA journal_mode=WAL;
         PRAGMA synchronous=NORMAL;",
    );
    Ok(conn)
}

fn apply_pending(
    conn: &mut Connection,
    words: &[(String, String, i64, i64)],
    pairs: &[(String, String)],
    checkpoint: Option<MemoryCheckpointMeta>,
) -> rusqlite::Result<()> {
    let tx = conn.transaction()?;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS user_dict (
                pinyin TEXT NOT NULL,
                word TEXT NOT NULL,
                frequency INTEGER DEFAULT 1,
                last_used INTEGER DEFAULT 0,
                PRIMARY KEY (pinyin, word)
            );
        CREATE TABLE IF NOT EXISTS context_pairs (
                prev TEXT NOT NULL,
                next TEXT NOT NULL,
                count INTEGER NOT NULL DEFAULT 1,
                PRIMARY KEY (prev, next)
            );
        CREATE TABLE IF NOT EXISTS meta (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );",
    )?;

    // 同批次相同词合并，一次 UPSERT 累加；BTreeMap 保证新词插入 user_dict 的 rowid 顺序跨进程确定（S1-1 A 类）。
    let mut word_agg: BTreeMap<(&str, &str), (i64, i64)> = BTreeMap::new();
    for (pinyin, word, ts, delta) in words {
        let slot = word_agg
            .entry((pinyin.as_str(), word.as_str()))
            .or_insert((0, 0));
        slot.0 = slot.0.saturating_add(*delta);
        slot.1 = slot.1.max(*ts);
    }
    for ((pinyin, word), (delta, ts)) in word_agg {
        tx.execute(
            "INSERT INTO user_dict (pinyin, word, frequency, last_used)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(pinyin, word)
                 DO UPDATE SET frequency = frequency + ?3, last_used = MAX(last_used, ?4)",
            params![pinyin, word, delta, ts],
        )?;
    }

    // BTreeMap 保证 context_pairs 写入顺序跨进程确定。
    let mut pair_agg: BTreeMap<(&str, &str), i64> = BTreeMap::new();
    for (prev, next) in pairs {
        *pair_agg.entry((prev.as_str(), next.as_str())).or_insert(0) += 1;
    }
    for ((prev, next), delta) in pair_agg {
        tx.execute(
            "INSERT INTO context_pairs (prev, next, count) VALUES (?1, ?2, ?3)
                 ON CONFLICT(prev, next) DO UPDATE SET count = count + ?3",
            params![prev, next, delta],
        )?;
    }

    if let Some(meta) = checkpoint {
        tx.execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES ('user_memory_checkpoint_epoch', ?1)",
            params![meta.epoch.to_string()],
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES ('user_memory_checkpoint_hash', ?1)",
            params![encode_hex128(meta.hash)],
        )?;
    }
    tx.commit()
}

/// 建表（pin_words / demoted_words 旧词级 + pin_entries / demoted_entries 编码级，Phase 4）：幂等。
pub fn ensure_pin_demote_tables(conn: &Connection) {
    let _ = conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS pin_words (
            word TEXT PRIMARY KEY
        );
        CREATE TABLE IF NOT EXISTS demoted_words (
            word TEXT PRIMARY KEY
        );
        CREATE TABLE IF NOT EXISTS pin_entries (
            pinyin TEXT NOT NULL,
            word TEXT NOT NULL,
            PRIMARY KEY (pinyin, word)
        );
        CREATE TABLE IF NOT EXISTS demoted_entries (
            pinyin TEXT NOT NULL,
            word TEXT NOT NULL,
            PRIMARY KEY (pinyin, word)
        );",
    );
}

/// 学习型上下文搭配表建表：幂等。
pub fn ensure_context_pair_table(conn: &Connection) {
    let _ = conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS context_pairs (
            prev TEXT NOT NULL,
            next TEXT NOT NULL,
            count INTEGER NOT NULL DEFAULT 1,
            PRIMARY KEY (prev, next)
        );",
    );
}

/// 从 `user_dict.db` 加载编码级置顶/降权集合（确定性字典序）。
pub fn load_scoped_pin_demote_state(path: &Path) -> (ScopedWordList, ScopedWordList) {
    flush(true);
    let Ok(conn) = open_user_db(path) else {
        return (Vec::new(), Vec::new());
    };
    ensure_pin_demote_tables(&conn);
    let mut pins = Vec::new();
    let mut demotes = Vec::new();
    if let Ok(mut stmt) = conn.prepare("SELECT pinyin, word FROM pin_entries ORDER BY pinyin, word")
        && let Ok(rows) = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
    {
        for pair in rows.flatten() {
            pins.push(pair);
        }
    }
    if let Ok(mut stmt) =
        conn.prepare("SELECT pinyin, word FROM demoted_entries ORDER BY pinyin, word")
        && let Ok(rows) = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
    {
        for pair in rows.flatten() {
            demotes.push(pair);
        }
    }
    (pins, demotes)
}

/// 持久化编码级置顶项 `(pinyin, word)`。
pub fn save_scoped_pin(path: &Path, pinyin: &str, word: &str) {
    if pinyin.is_empty() || word.is_empty() {
        return;
    }
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(conn) = open_user_db(path) {
        ensure_pin_demote_tables(&conn);
        if let Err(e) = conn.execute(
            "INSERT OR REPLACE INTO pin_entries (pinyin, word) VALUES (?1, ?2)",
            params![pinyin, word],
        ) {
            log_sink::log_error(&format!("pin_entries 写入失败: {e}"));
        }
    }
}

/// 删除编码级置顶项 `(pinyin, word)`。
pub fn remove_scoped_pin(path: &Path, pinyin: &str, word: &str) {
    if pinyin.is_empty() || word.is_empty() {
        return;
    }
    if let Ok(conn) = open_user_db(path) {
        ensure_pin_demote_tables(&conn);
        if let Err(e) = conn.execute(
            "DELETE FROM pin_entries WHERE pinyin = ?1 AND word = ?2",
            params![pinyin, word],
        ) {
            log_sink::log_error(&format!("pin_entries 删除失败: {e}"));
        }
    }
}

/// 持久化编码级降权项 `(pinyin, word)`。
pub fn save_scoped_demote(path: &Path, pinyin: &str, word: &str) {
    if pinyin.is_empty() || word.is_empty() {
        return;
    }
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(conn) = open_user_db(path) {
        ensure_pin_demote_tables(&conn);
        if let Err(e) = conn.execute(
            "INSERT OR REPLACE INTO demoted_entries (pinyin, word) VALUES (?1, ?2)",
            params![pinyin, word],
        ) {
            log_sink::log_error(&format!("demoted_entries 写入失败: {e}"));
        }
    }
}

/// 删除编码级降权项 `(pinyin, word)`。
pub fn remove_scoped_demote(path: &Path, pinyin: &str, word: &str) {
    if pinyin.is_empty() || word.is_empty() {
        return;
    }
    if let Ok(conn) = open_user_db(path) {
        ensure_pin_demote_tables(&conn);
        if let Err(e) = conn.execute(
            "DELETE FROM demoted_entries WHERE pinyin = ?1 AND word = ?2",
            params![pinyin, word],
        ) {
            log_sink::log_error(&format!("demoted_entries 删除失败: {e}"));
        }
    }
}

/// 加载词级置顶/降权集合（确定性字典序）。
pub fn load_pin_demote_state(path: &Path) -> (Vec<String>, Vec<String>) {
    flush(true);
    let Ok(conn) = open_user_db(path) else {
        return (Vec::new(), Vec::new());
    };
    ensure_pin_demote_tables(&conn);
    let mut pins = Vec::new();
    let mut demotes = Vec::new();
    if let Ok(mut stmt) = conn.prepare("SELECT word FROM pin_words ORDER BY word")
        && let Ok(rows) = stmt.query_map([], |row| row.get::<_, String>(0))
    {
        for w in rows.flatten() {
            pins.push(w);
        }
    }
    if let Ok(mut stmt) = conn.prepare("SELECT word FROM demoted_words ORDER BY word")
        && let Ok(rows) = stmt.query_map([], |row| row.get::<_, String>(0))
    {
        for w in rows.flatten() {
            demotes.push(w);
        }
    }
    (pins, demotes)
}

/// 持久化词级置顶词。
pub fn save_pin_word(path: &Path, word: &str) {
    if word.is_empty() {
        return;
    }
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(conn) = open_user_db(path) {
        ensure_pin_demote_tables(&conn);
        if let Err(e) = conn.execute(
            "INSERT OR REPLACE INTO pin_words (word) VALUES (?1)",
            params![word],
        ) {
            log_sink::log_error(&format!("pin_words 写入失败: {e}"));
        }
    }
}

/// 删除词级置顶词。
pub fn remove_pin_word(path: &Path, word: &str) {
    if word.is_empty() {
        return;
    }
    if let Ok(conn) = open_user_db(path) {
        ensure_pin_demote_tables(&conn);
        if let Err(e) = conn.execute("DELETE FROM pin_words WHERE word = ?1", params![word]) {
            log_sink::log_error(&format!("pin_words 删除失败: {e}"));
        }
    }
}

/// 持久化词级降权词。
pub fn save_demoted_word(path: &Path, word: &str) {
    if word.is_empty() {
        return;
    }
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(conn) = open_user_db(path) {
        ensure_pin_demote_tables(&conn);
        if let Err(e) = conn.execute(
            "INSERT OR REPLACE INTO demoted_words (word) VALUES (?1)",
            params![word],
        ) {
            log_sink::log_error(&format!("demoted_words 写入失败: {e}"));
        }
    }
}

/// 删除词级降权词。
pub fn remove_demoted_word(path: &Path, word: &str) {
    if word.is_empty() {
        return;
    }
    if let Ok(conn) = open_user_db(path) {
        ensure_pin_demote_tables(&conn);
        if let Err(e) = conn.execute("DELETE FROM demoted_words WHERE word = ?1", params![word]) {
            log_sink::log_error(&format!("demoted_words 删除失败: {e}"));
        }
    }
}

/// 加载学习型搭配：按共现次数降序，每个前词最多保留 `per_prev` 条。
pub fn load_context_pairs(
    path: &Path,
    min_count: i64,
    per_prev: usize,
) -> Vec<(String, String, i64)> {
    flush(true);
    let Ok(conn) = open_user_db(path) else {
        return Vec::new();
    };
    ensure_context_pair_table(&conn);
    let mut out = Vec::new();
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    let Ok(mut stmt) = conn.prepare(
        "SELECT prev, next, count FROM context_pairs WHERE count >= ?1 ORDER BY prev, count DESC, next",
    ) else {
        return Vec::new();
    };
    if let Ok(rows) = stmt.query_map(params![min_count], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, i64>(2)?,
        ))
    }) {
        for (prev, next, count) in rows.flatten() {
            let n = seen.entry(prev.clone()).or_insert(0);
            if *n >= per_prev {
                continue;
            }
            *n += 1;
            out.push((prev, next, count));
        }
    }
    out
}

/// 离线上下文先验表只读加载（`prev, next, count`）。
pub fn load_context_prior(
    path: &Path,
    min_count: i64,
    per_prev: usize,
) -> Vec<(String, String, i64)> {
    if !path.exists() {
        return Vec::new();
    }
    let Ok(conn) = Connection::open(path) else {
        log_sink::log_info(&format!("上下文先验表打开失败: {}", path.display()));
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    let Ok(mut stmt) = conn.prepare(
        "SELECT prev, next, count FROM context_prior WHERE count >= ?1 ORDER BY prev, count DESC, next",
    ) else {
        return Vec::new();
    };
    if let Ok(rows) = stmt.query_map(params![min_count], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, i64>(2)?,
        ))
    }) {
        for (prev, next, count) in rows.flatten() {
            let n = seen.entry(prev.clone()).or_insert(0);
            if *n >= per_prev {
                continue;
            }
            *n += 1;
            out.push((prev, next, count));
        }
    }
    log_sink::log_info(&format!(
        "上下文先验表加载: {} 对（{} → 每前词 ≤{}）",
        out.len(),
        path.display(),
        per_prev
    ));
    out
}

/// 读取 `user_dict` 全部词条 `(pinyin, word, frequency, last_used)`（确定性字典序）。
pub fn load_user_dict_rows(path: &Path) -> Result<Vec<(String, String, u32, i64)>, String> {
    flush(true);
    let conn = open_user_db(path).map_err(|e| format!("打开用户词库失败: {e}"))?;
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
    let mut stmt = conn
        .prepare("SELECT pinyin, word, frequency, last_used FROM user_dict ORDER BY pinyin, word")
        .map_err(|e| format!("用户词库查询失败: {e}"))?;
    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, u32>(2)?,
                row.get::<_, i64>(3)?,
            ))
        })
        .map_err(|e| format!("用户词库读取失败: {e}"))?;
    Ok(rows.flatten().collect())
}

fn encode_hex128(h: Hash128) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(32);
    for b in h {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn decode_hex128(s: &str) -> Option<Hash128> {
    let bytes = s.as_bytes();
    if bytes.len() != 32 {
        return None;
    }
    let hex_val = |b: u8| -> Option<u8> {
        match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            b'A'..=b'F' => Some(b - b'A' + 10),
            _ => None,
        }
    };
    let mut out = [0u8; 16];
    for i in 0..16 {
        let hi = hex_val(bytes[i * 2])?;
        let lo = hex_val(bytes[i * 2 + 1])?;
        out[i] = (hi << 4) | lo;
    }
    Some(out)
}

/// 读取 SQLite `meta` 表中记录的 `UserMemory` 检查点 `(epoch, hash)`。
pub fn load_memory_checkpoint_meta(path: &Path) -> Option<MemoryCheckpointMeta> {
    if !path.exists() {
        return None;
    }
    let conn = open_user_db(path).ok()?;
    let epoch_str: String = conn
        .query_row(
            "SELECT value FROM meta WHERE key = 'user_memory_checkpoint_epoch'",
            [],
            |r| r.get(0),
        )
        .ok()?;
    let hash_str: String = conn
        .query_row(
            "SELECT value FROM meta WHERE key = 'user_memory_checkpoint_hash'",
            [],
            |r| r.get(0),
        )
        .ok()?;
    let epoch = epoch_str.parse::<u64>().ok()?;
    let hash = decode_hex128(&hash_str)?;
    Some(MemoryCheckpointMeta { epoch, hash })
}

/// 将 `UserMemory` 检查点 `(epoch, hash)` 写入 SQLite `meta` 表（先刷待写队列确保状态一致）。
pub fn save_memory_checkpoint_meta(path: &Path, meta: MemoryCheckpointMeta) -> Result<(), String> {
    flush(true);
    if let Some(dir) = path.parent()
        && !dir.as_os_str().is_empty()
    {
        std::fs::create_dir_all(dir).map_err(|e| format!("创建用户词库目录失败: {e}"))?;
    }
    let mut conn = open_user_db(path).map_err(|e| format!("打开用户词库失败: {e}"))?;
    let tx = conn
        .transaction()
        .map_err(|e| format!("开启检查点事务失败: {e}"))?;
    tx.execute_batch("CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT);")
        .map_err(|e| format!("初始化 meta 表失败: {e}"))?;
    tx.execute(
        "INSERT OR REPLACE INTO meta (key, value) VALUES ('user_memory_checkpoint_epoch', ?1)",
        params![meta.epoch.to_string()],
    )
    .map_err(|e| format!("写入检查点 epoch 失败: {e}"))?;
    tx.execute(
        "INSERT OR REPLACE INTO meta (key, value) VALUES ('user_memory_checkpoint_hash', ?1)",
        params![encode_hex128(meta.hash)],
    )
    .map_err(|e| format!("写入检查点 hash 失败: {e}"))?;
    tx.commit()
        .map_err(|e| format!("提交检查点事务失败: {e}"))?;
    Ok(())
}

/// 清除 SQLite `meta` 中的检查点元数据（导入/清空外部重置用户库时调用）。
pub fn clear_memory_checkpoint_meta(path: &Path) {
    if !path.exists() {
        return;
    }
    if let Ok(conn) = open_user_db(path) {
        let _ = conn.execute(
            "DELETE FROM meta WHERE key IN ('user_memory_checkpoint_epoch', 'user_memory_checkpoint_hash')",
            [],
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 测试用唯一临时库路径：进程 ID + 原子序号，避免跨进程/跨运行的同名库残留互相污染。
    fn temp_db(name: &str) -> PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let stem = name.strip_suffix(".db").unwrap_or(name);
        let p = std::env::temp_dir().join(format!("{stem}_{}_{seq}.db", std::process::id()));
        let _ = std::fs::remove_file(&p);
        let _ = std::fs::remove_file(p.with_extension("db-wal"));
        let _ = std::fs::remove_file(p.with_extension("db-shm"));
        p
    }

    #[test]
    fn test_batch_aggregates_same_word() {
        let _g = TEST_WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        close();
        let db = temp_db("taishen_rt_write_buffer_agg.db");
        for _ in 0..5 {
            enqueue_user_word(&db, "taishen", "泰深", 100);
        }
        flush(true);
        assert_eq!(pending_count(), 0);

        let conn = Connection::open(&db).expect("打开测试库");
        let freq: i64 = conn
            .query_row(
                "SELECT frequency FROM user_dict WHERE pinyin=?1 AND word=?2",
                params!["taishen", "泰深"],
                |row| row.get(0),
            )
            .expect("应有聚合后的词条");
        assert_eq!(freq, 5, "同一批次的重复词应合并累加");
        drop(conn);
        close();
        let _ = std::fs::remove_file(&db);
    }

    #[test]
    fn test_batch_pairs_accumulate() {
        let _g = TEST_WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        close();
        let db = temp_db("taishen_rt_write_buffer_pairs.db");
        for _ in 0..3 {
            enqueue_context_pair(&db, "北京", "大学");
        }
        flush(true);

        let conn = Connection::open(&db).expect("打开测试库");
        let count: i64 = conn
            .query_row(
                "SELECT count FROM context_pairs WHERE prev=?1 AND next=?2",
                params!["北京", "大学"],
                |row| row.get(0),
            )
            .expect("应有搭配记录");
        assert_eq!(count, 3);
        drop(conn);
        close();
        let _ = std::fs::remove_file(&db);
    }

    #[test]
    fn test_flush_threshold_triggers_write() {
        let _g = TEST_WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        close();
        let db = temp_db("taishen_rt_write_buffer_threshold.db");
        for i in 0..FLUSH_ENTRIES {
            enqueue_user_word(&db, "ci", &format!("词{i}"), 1);
        }
        assert_eq!(pending_count(), 0, "达到 {FLUSH_ENTRIES} 条应自动落盘");
        close();
        let _ = std::fs::remove_file(&db);
    }

    #[test]
    fn test_concurrent_open_user_db_no_sqlite_busy() {
        let _g = TEST_WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let db = temp_db("taishen_rt_concurrent_open_user_db.db");
        {
            let init_conn = open_user_db(&db).expect("初始化测试用户库");
            init_conn
                .execute(
                    "CREATE TABLE IF NOT EXISTS concurrent_test (
                        tid INTEGER NOT NULL,
                        iter INTEGER NOT NULL,
                        PRIMARY KEY (tid, iter)
                    )",
                    [],
                )
                .expect("建测试表");
        }

        const THREADS: i64 = 8;
        const ITERS: i64 = 25;
        let mut handles = Vec::new();
        for tid in 0..THREADS {
            let db_path = db.clone();
            handles.push(std::thread::spawn(move || {
                for iter in 0..ITERS {
                    let conn = open_user_db(&db_path).expect("并发 open_user_db 失败");
                    conn.execute(
                        "INSERT OR REPLACE INTO concurrent_test (tid, iter) VALUES (?1, ?2)",
                        params![tid, iter],
                    )
                    .expect("并发写入不应出现 SQLITE_BUSY");
                    let _: i64 = conn
                        .query_row("SELECT COUNT(*) FROM concurrent_test", [], |r| r.get(0))
                        .expect("并发读取不应出现 SQLITE_BUSY");
                }
            }));
        }
        for h in handles {
            h.join().expect("并发线程不应 panic");
        }

        let check_conn = open_user_db(&db).expect("复查测试库");
        let total: i64 = check_conn
            .query_row("SELECT COUNT(*) FROM concurrent_test", [], |r| r.get(0))
            .expect("读取总条数");
        assert_eq!(total, THREADS * ITERS);
        drop(check_conn);
        let _ = std::fs::remove_file(&db);
        let _ = std::fs::remove_file(db.with_extension("db-wal"));
        let _ = std::fs::remove_file(db.with_extension("db-shm"));
    }
}

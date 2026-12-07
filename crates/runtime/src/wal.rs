//! `UserMemory` 异步 WAL（Write-Ahead Log）与 128 位增量哈希链（S1-4，对应架构 §3.8 / §3.10 / N6 / N9）。
//!
//! 二进制容器格式（`TSMWAL01`）：
//! - 文件头（16 字节）：`magic = b"TSMWAL01"` (8B) | `version = 1u32` (4B LE) | `flags = 0u32` (4B LE)
//! - 追加帧序列：每帧 `payload_len: u32 LE` | `crc32: u32 LE` | `payload: [u8; payload_len]`（`postcard` 编码 [`WalEntry`]）
//!
//! 崩溃安全与校验语义：
//! - 写路径由独立后台线程异步顺序追加，`apply_op` 热路径仅做一次无阻塞通道投递（微秒级）；
//! - 恢复路径对尾部截断/CRC 损坏帧自动截断到最后一个完整帧（torn-tail recovery）；
//! - 对 CRC 完整但哈希链断裂或 epoch 非单调的帧直接返回错误，防静默篡改与分叉。

use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use dict::Sha256;
use protocol::Hash128;
use serde::{Deserialize, Serialize};

use crate::log_sink;

/// WAL 文件头魔数（8 字节）。
pub const WAL_MAGIC: &[u8; 8] = b"TSMWAL01";
/// WAL 文件格式版本号。
pub const WAL_VERSION: u32 = 1;
/// WAL 文件头固定字节数。
pub const WAL_HEADER_LEN: usize = 16;
/// 单帧最大长度保护（4 MiB，防损坏长度字段触发 OOM）。
const MAX_FRAME_LEN: usize = 4 * 1024 * 1024;

/// N10 自动策略建议类别（类型层面不得覆写用户的显式 Pin / Demote / Delete 标记）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum AutoPolicyKind {
    Boost,
    Demote,
}

/// `UserMemory` 的确定性状态变更操作（所有变更经此枚举进入多版本叠加层、哈希链与 WAL）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MemoryOp {
    /// 学词：规范全拼、词文本、频次增量、显式注入时间戳秒（N9：禁止内部读墙钟）。
    LearnWord {
        pinyin: String,
        word: String,
        weight: u16,
        ts_secs: i64,
    },
    /// 按词删除用户词（清除全拼/简拼/读音索引与磁盘行，同时写入删除墓碑）。
    DeleteUserWord { word: String },
    /// 记录领域命中（热度 +1 上限 64，每 8 次命中对其他超出基准热度的领域各衰减 1）。
    RecordDomainHit { domain_id: u16, word: String },
    /// 学习上下文共现搭配（`prev -> next`，受 `weight_cap` 与 `per_prev_cap` 约束）。
    LearnContextPair {
        prev: String,
        next: String,
        weight_cap: u32,
        per_prev_cap: usize,
    },
    /// 用户显式词级置顶（N10 最高优先级，互斥清除词级降权）。
    PinWord { word: String },
    /// 取消用户显式词级置顶。
    UnpinWord { word: String },
    /// 用户显式词级降权（N10 最高优先级，互斥清除词级置顶）。
    DemoteWord { word: String },
    /// 取消用户显式词级降权。
    UndemoteWord { word: String },
    /// 用户显式编码级置顶 `(norm_pinyin, word)`（互斥清除同编码降权）。
    ScopedPin { pinyin: String, word: String },
    /// 取消编码级置顶（按既有语义同步清理旧词级全局置顶）。
    ScopedUnpin { pinyin: String, word: String },
    /// 用户显式编码级降权 `(norm_pinyin, word)`（互斥清除同编码置顶）。
    ScopedDemote { pinyin: String, word: String },
    /// 取消编码级降权（按既有语义同步清理旧词级全局降权）。
    ScopedUndemote { pinyin: String, word: String },
    /// 设置或更新快捷短语。
    SetPhrase {
        code: String,
        text: String,
        is_user_explicit: bool,
    },
    /// 自动策略建议（D7 反射锁定 / 慢脑补丁；N10 强制不得覆写用户显式操作）。
    ApplyAutoPolicy { word: String, kind: AutoPolicyKind },
    /// 清空全部用户词条（保留 pin / demote / phrase 配置）。
    ClearUserWords,
    /// 按 LRU + 衰减分淘汰指定 `(pinyin, word)` 列表。
    PruneUserWords {
        evicted: Vec<(String, String)>,
        prune_ts_secs: i64,
    },
}

/// WAL 持久化单条记录（携带哈希链前后锚点）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WalEntry {
    pub epoch: u64,
    pub prev_hash: Hash128,
    pub next_hash: Hash128,
    pub op: MemoryOp,
}

/// WAL 恢复报告。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WalReplayReport {
    /// 需要应用到基线之上的有效增量条目（严格满足 `entry.epoch > start_epoch`）。
    pub entries: Vec<WalEntry>,
    /// 崩溃尾部截断修复时裁剪掉的损坏字节数（正常退出应为 0）。
    pub truncated_tail_bytes: u64,
    /// 跳过且校验通过的已检查点条目数（`entry.epoch <= start_epoch`）。
    pub skipped_checkpointed: usize,
}

/// 根据 SQLite 用户词库路径推导伴随 WAL 文件路径（`<db>.mwal`）。
pub fn wal_path_for_db(db_path: &Path) -> PathBuf {
    let mut os = db_path.as_os_str().to_os_string();
    os.push(".mwal");
    PathBuf::from(os)
}

/// O(1) 增量 128 位哈希链推进：`H(n+1) = SHA256_trunc128("taishen.memory.chain.v1" || H(n) || len_prefixed(postcard(op)))`。
///
/// 不扫描全量记忆，跨平台、跨进程逐位确定（N6）。
pub fn advance_memory_hash(prev: Hash128, op: &MemoryOp) -> Hash128 {
    let encoded = postcard::to_allocvec(op).unwrap_or_default();
    let mut h = Sha256::new();
    h.update(b"taishen.memory.chain.v1");
    h.update(&prev);
    h.update_len_prefixed(&encoded);
    h.finalize_trunc128()
}

/// 零依赖 IEEE 802.3 CRC-32（与 zlib/Ethernet 同多项式 `0xEDB88320`）。
pub fn crc32_ieee(data: &[u8]) -> u32 {
    const TABLE: [u32; 256] = {
        let mut table = [0u32; 256];
        let mut i = 0usize;
        while i < 256 {
            let mut c = i as u32;
            let mut j = 0;
            while j < 8 {
                if (c & 1) != 0 {
                    c = 0xEDB8_8320 ^ (c >> 1);
                } else {
                    c >>= 1;
                }
                j += 1;
            }
            table[i] = c;
            i += 1;
        }
        table
    };
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc = TABLE[((crc ^ u32::from(b)) & 0xFF) as usize] ^ (crc >> 8);
    }
    !crc
}

fn build_header_bytes() -> [u8; WAL_HEADER_LEN] {
    let mut hdr = [0u8; WAL_HEADER_LEN];
    hdr[..8].copy_from_slice(WAL_MAGIC);
    hdr[8..12].copy_from_slice(&WAL_VERSION.to_le_bytes());
    hdr[12..16].copy_from_slice(&0u32.to_le_bytes());
    hdr
}

fn encode_frame(entry: &WalEntry) -> Result<Vec<u8>, String> {
    let payload = postcard::to_allocvec(entry).map_err(|e| format!("WAL 帧编码失败: {e}"))?;
    if payload.len() > MAX_FRAME_LEN {
        return Err(format!("WAL 帧过大: {} 字节", payload.len()));
    }
    let crc = crc32_ieee(&payload);
    let mut frame = Vec::with_capacity(8 + payload.len());
    frame.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    frame.extend_from_slice(&crc.to_le_bytes());
    frame.extend_from_slice(&payload);
    Ok(frame)
}

/// 同步扫描并校验 WAL 文件，返回需重放的有效增量。
///
/// - 文件不存在或 0 字节 → 空报告；
/// - 尾部残帧或 CRC 不匹配 → 自动截断至最后完整帧，返回已恢复前缀；
/// - CRC 完整但哈希链断裂或 epoch 不连续 → 返回 `Err`，拒绝静默接受篡改数据。
pub fn replay_wal(
    path: &Path,
    start_epoch: u64,
    start_hash: Hash128,
) -> Result<WalReplayReport, String> {
    if !path.exists() {
        return Ok(WalReplayReport {
            entries: Vec::new(),
            truncated_tail_bytes: 0,
            skipped_checkpointed: 0,
        });
    }
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .map_err(|e| format!("打开 WAL 失败: {e}"))?;
    let file_len = file
        .metadata()
        .map_err(|e| format!("读取 WAL 元数据失败: {e}"))?
        .len();
    if file_len == 0 {
        return Ok(WalReplayReport {
            entries: Vec::new(),
            truncated_tail_bytes: 0,
            skipped_checkpointed: 0,
        });
    }

    let mut raw = Vec::with_capacity(file_len as usize);
    file.read_to_end(&mut raw)
        .map_err(|e| format!("读取 WAL 内容失败: {e}"))?;

    if raw.len() < WAL_HEADER_LEN {
        // 头部未写完整（首次建文件瞬间崩溃）→ 截断重写空头
        file.set_len(0)
            .map_err(|e| format!("截断残缺 WAL 头失败: {e}"))?;
        return Ok(WalReplayReport {
            entries: Vec::new(),
            truncated_tail_bytes: raw.len() as u64,
            skipped_checkpointed: 0,
        });
    }
    if &raw[..8] != WAL_MAGIC {
        return Err("WAL 文件头魔数不匹配".to_string());
    }
    let ver = u32::from_le_bytes([raw[8], raw[9], raw[10], raw[11]]);
    if ver != WAL_VERSION {
        return Err(format!("不支持的 WAL 版本: {ver}"));
    }

    let mut offset = WAL_HEADER_LEN;
    let mut last_good_offset = WAL_HEADER_LEN;
    let mut expected_epoch = start_epoch;
    let mut expected_hash = start_hash;
    let mut entries = Vec::new();
    let mut skipped_checkpointed = 0usize;
    let mut truncated_tail_bytes = 0u64;

    while offset < raw.len() {
        if raw.len() - offset < 8 {
            truncated_tail_bytes = (raw.len() - last_good_offset) as u64;
            break;
        }
        let len = u32::from_le_bytes([
            raw[offset],
            raw[offset + 1],
            raw[offset + 2],
            raw[offset + 3],
        ]) as usize;
        let stored_crc = u32::from_le_bytes([
            raw[offset + 4],
            raw[offset + 5],
            raw[offset + 6],
            raw[offset + 7],
        ]);
        if len == 0 || len > MAX_FRAME_LEN {
            return Err(format!("WAL 帧长度非法（offset={offset}，len={len}）"));
        }
        if raw.len() - offset - 8 < len {
            // 帧本身未写完（崩溃残尾）：允许按尾部截断恢复
            truncated_tail_bytes = (raw.len() - last_good_offset) as u64;
            break;
        }
        let payload = &raw[offset + 8..offset + 8 + len];
        if crc32_ieee(payload) != stored_crc {
            // 帧完整但 CRC 不匹配 = 中部损坏，不得当残尾静默丢弃
            return Err(format!(
                "WAL 帧 CRC 校验失败（offset={offset}，len={len}）：文件中部损坏"
            ));
        }
        let entry: WalEntry = match postcard::from_bytes(payload) {
            Ok(e) => e,
            Err(_) => {
                truncated_tail_bytes = (raw.len() - last_good_offset) as u64;
                break;
            }
        };

        // 校验每条记录自身哈希链等式：next_hash == H(prev_hash || op)
        let recomputed = advance_memory_hash(entry.prev_hash, &entry.op);
        if recomputed != entry.next_hash {
            return Err(format!(
                "WAL 哈希链校验失败（epoch={}，记录内部 next_hash 不一致）",
                entry.epoch
            ));
        }

        if entry.epoch <= start_epoch {
            if entry.epoch == start_epoch && entry.next_hash != start_hash {
                return Err(format!(
                    "WAL 检查点锚点不一致（epoch={}，WAL hash 与 SQLite 检查点不匹配）",
                    entry.epoch
                ));
            }
            skipped_checkpointed += 1;
        } else {
            if entry.epoch != expected_epoch + 1 {
                return Err(format!(
                    "WAL epoch 不连续: 期望 {}，实际 {}",
                    expected_epoch + 1,
                    entry.epoch
                ));
            }
            if entry.prev_hash != expected_hash {
                return Err(format!(
                    "WAL 哈希链断裂（epoch={}，prev_hash 与前驱不匹配）",
                    entry.epoch
                ));
            }
            expected_epoch = entry.epoch;
            expected_hash = entry.next_hash;
            entries.push(entry);
        }

        offset += 8 + len;
        last_good_offset = offset;
    }

    if truncated_tail_bytes > 0 {
        file.set_len(last_good_offset as u64)
            .map_err(|e| format!("截断损坏 WAL 尾部失败: {e}"))?;
        let _ = file.flush();
    }

    Ok(WalReplayReport {
        entries,
        truncated_tail_bytes,
        skipped_checkpointed,
    })
}

enum WalCommand {
    Append(WalEntry),
    Flush(Sender<Result<(), String>>),
    Truncate(Sender<Result<(), String>>),
    Shutdown,
}

/// 异步 WAL 落盘句柄（后台单线程顺序写盘，不阻塞热路径）。
pub struct AsyncWalWriter {
    tx: Option<Sender<WalCommand>>,
    handle: Option<JoinHandle<()>>,
    written_entries: Arc<AtomicU64>,
    artificial_delay_us: Arc<AtomicU64>,
}

impl AsyncWalWriter {
    /// 启动面向指定路径的异步 WAL 后台写线程。
    pub fn open(path: PathBuf) -> Result<Self, String> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).map_err(|e| format!("创建 WAL 目录失败: {e}"))?;
        }
        let file = open_or_init_wal_file(&path)?;
        let (tx, rx) = mpsc::channel::<WalCommand>();
        let written_entries = Arc::new(AtomicU64::new(0));
        let artificial_delay_us = Arc::new(AtomicU64::new(0));
        let written_bg = Arc::clone(&written_entries);
        let delay_bg = Arc::clone(&artificial_delay_us);

        let handle = thread::Builder::new()
            .name("taishen-memory-wal".to_string())
            .spawn(move || {
                wal_worker_loop(path, file, rx, written_bg, delay_bg);
            })
            .map_err(|e| format!("启动 WAL 后台线程失败: {e}"))?;

        Ok(Self {
            tx: Some(tx),
            handle: Some(handle),
            written_entries,
            artificial_delay_us,
        })
    }

    /// 非阻塞异步入队单条 WAL 记录（微秒级）。
    pub fn enqueue(&self, entry: WalEntry) {
        if let Some(tx) = &self.tx
            && let Err(e) = tx.send(WalCommand::Append(entry))
        {
            log_sink::log_error(&format!("WAL 异步入队失败: {e}"));
        }
    }

    /// 同步屏障：等待所有先前入队的 WAL 记录写入文件并刷新内核缓冲。
    pub fn flush(&self) -> Result<(), String> {
        let Some(tx) = &self.tx else {
            return Ok(());
        };
        let (ack_tx, ack_rx) = mpsc::channel();
        tx.send(WalCommand::Flush(ack_tx))
            .map_err(|e| format!("发送 WAL flush 指令失败: {e}"))?;
        ack_rx
            .recv()
            .map_err(|e| format!("等待 WAL flush 回执失败: {e}"))?
    }

    /// 检查点完成后截断并重置 WAL 文件头（同步等待后台线程执行完毕）。
    pub fn truncate_clean(&self) -> Result<(), String> {
        let Some(tx) = &self.tx else {
            return Ok(());
        };
        let (ack_tx, ack_rx) = mpsc::channel();
        tx.send(WalCommand::Truncate(ack_tx))
            .map_err(|e| format!("发送 WAL truncate 指令失败: {e}"))?;
        ack_rx
            .recv()
            .map_err(|e| format!("等待 WAL truncate 回执失败: {e}"))?
    }

    /// 已由后台线程落盘的 WAL 条目计数（测试与诊断用）。
    pub fn written_count(&self) -> u64 {
        self.written_entries.load(Ordering::Acquire)
    }

    /// 注入后台写盘人工微秒抖动（供 N9 随机调度属性测试验证与查询解耦）。
    pub fn set_artificial_delay_us(&self, delay_us: u64) {
        self.artificial_delay_us.store(delay_us, Ordering::Release);
    }

    /// 排空队列并优雅关闭后台线程。
    pub fn shutdown(&mut self) {
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(WalCommand::Shutdown);
        }
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for AsyncWalWriter {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn open_or_init_wal_file(path: &Path) -> Result<File, String> {
    let mut file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(path)
        .map_err(|e| format!("打开 WAL 文件失败: {e}"))?;
    let len = file
        .metadata()
        .map_err(|e| format!("查询 WAL 长度失败: {e}"))?
        .len();
    if len == 0 {
        let hdr = build_header_bytes();
        file.write_all(&hdr)
            .map_err(|e| format!("写入 WAL 文件头失败: {e}"))?;
        file.flush()
            .map_err(|e| format!("刷新 WAL 文件头失败: {e}"))?;
    } else {
        file.seek(SeekFrom::End(0))
            .map_err(|e| format!("定位 WAL 末尾失败: {e}"))?;
    }
    Ok(file)
}

fn wal_worker_loop(
    path: PathBuf,
    mut file: File,
    rx: mpsc::Receiver<WalCommand>,
    written_entries: Arc<AtomicU64>,
    artificial_delay_us: Arc<AtomicU64>,
) {
    let mut last_err: Option<String> = None;
    while let Ok(cmd) = rx.recv() {
        match cmd {
            WalCommand::Append(entry) => {
                let delay = artificial_delay_us.load(Ordering::Acquire);
                if delay > 0 {
                    thread::sleep(Duration::from_micros(delay));
                }
                match encode_frame(&entry).and_then(|frame| {
                    file.write_all(&frame)
                        .map_err(|e| format!("写入 WAL 帧失败: {e}"))
                }) {
                    Ok(()) => {
                        written_entries.fetch_add(1, Ordering::Release);
                    }
                    Err(e) => {
                        log_sink::log_error(&e);
                        last_err = Some(e);
                    }
                }
            }
            WalCommand::Flush(ack) => {
                let res = match last_err.take() {
                    Some(e) => Err(e),
                    None => file.flush().map_err(|e| format!("刷新 WAL 失败: {e}")),
                };
                let _ = ack.send(res);
            }
            WalCommand::Truncate(ack) => {
                let res = (|| -> Result<(), String> {
                    file.set_len(0).map_err(|e| format!("清空 WAL 失败: {e}"))?;
                    file.seek(SeekFrom::Start(0))
                        .map_err(|e| format!("重置 WAL 偏移失败: {e}"))?;
                    let hdr = build_header_bytes();
                    file.write_all(&hdr)
                        .map_err(|e| format!("重写 WAL 头失败: {e}"))?;
                    file.flush()
                        .map_err(|e| format!("刷新重写 WAL 头失败: {e}"))?;
                    Ok(())
                })();
                if res.is_err() {
                    // 文件句柄异常时尝试重开
                    if let Ok(reopened) = open_or_init_wal_file(&path) {
                        file = reopened;
                    }
                }
                let _ = ack.send(res);
            }
            WalCommand::Shutdown => {
                let _ = file.flush();
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_engine::genesis_memory_hash;

    fn temp_wal(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(name);
        let _ = std::fs::remove_file(&p);
        p
    }

    #[test]
    fn wal_hash_chain_replay_and_torn_tail_recovery() {
        let wal_path = temp_wal("taishen_wal_torn_tail.mwal");
        let h0 = genesis_memory_hash();
        let op1 = MemoryOp::LearnWord {
            pinyin: "taishen".to_string(),
            word: "泰深".to_string(),
            weight: 1,
            ts_secs: 1_700_000_000,
        };
        let h1 = advance_memory_hash(h0, &op1);
        let op2 = MemoryOp::PinWord {
            word: "泰深".to_string(),
        };
        let h2 = advance_memory_hash(h1, &op2);
        assert_ne!(h0, h1);
        assert_ne!(h1, h2);

        {
            let writer = AsyncWalWriter::open(wal_path.clone()).expect("打开 WAL");
            writer.enqueue(WalEntry {
                epoch: 1,
                prev_hash: h0,
                next_hash: h1,
                op: op1.clone(),
            });
            writer.enqueue(WalEntry {
                epoch: 2,
                prev_hash: h1,
                next_hash: h2,
                op: op2.clone(),
            });
            writer.flush().expect("flush WAL");
            assert_eq!(writer.written_count(), 2);
        }

        // 模拟断电尾部写入半截残帧
        {
            let mut f = OpenOptions::new()
                .append(true)
                .open(&wal_path)
                .expect("追加损坏尾部");
            f.write_all(&[0x40, 0x00, 0x00, 0x00, 0xDE, 0xAD, 0xBE, 0xEF, 0x01, 0x02])
                .expect("写入残帧");
        }

        let report = replay_wal(&wal_path, 0, h0).expect("重放应自动截断残尾并恢复前两条");
        assert_eq!(report.entries.len(), 2);
        assert_eq!(report.truncated_tail_bytes, 10);
        assert_eq!(report.entries[0].op, op1);
        assert_eq!(report.entries[1].op, op2);
        assert_eq!(report.entries[1].next_hash, h2);

        // 再次重放应零截断
        let report2 = replay_wal(&wal_path, 0, h0).expect("二次重放");
        assert_eq!(report2.truncated_tail_bytes, 0);
        assert_eq!(report2.entries.len(), 2);

        // 检查点已推进到 epoch=1 时应幂等跳过第 1 条，只返回 epoch=2
        let report3 = replay_wal(&wal_path, 1, h1).expect("检查点后重放");
        assert_eq!(report3.skipped_checkpointed, 1);
        assert_eq!(report3.entries.len(), 1);
        assert_eq!(report3.entries[0].epoch, 2);

        let _ = std::fs::remove_file(&wal_path);
    }

    #[test]
    fn wal_detects_hash_chain_tampering() {
        let wal_path = temp_wal("taishen_wal_tamper.mwal");
        let h0 = genesis_memory_hash();
        let op1 = MemoryOp::PinWord {
            word: "泰深".to_string(),
        };
        let bad_next = [0xAA; 16];
        {
            let writer = AsyncWalWriter::open(wal_path.clone()).expect("打开 WAL");
            writer.enqueue(WalEntry {
                epoch: 1,
                prev_hash: h0,
                next_hash: bad_next,
                op: op1,
            });
            writer.flush().expect("flush");
        }
        let err = replay_wal(&wal_path, 0, h0).expect_err("篡改 next_hash 必须被拒绝");
        assert!(err.contains("哈希链校验失败"), "错误消息={err}");
        let _ = std::fs::remove_file(&wal_path);
    }

    #[test]
    fn wal_rejects_mid_file_crc_corruption_instead_of_truncating() {
        let wal_path = temp_wal("taishen_wal_mid_crc.mwal");
        let h0 = genesis_memory_hash();
        let op1 = MemoryOp::LearnWord {
            pinyin: "taishen".to_string(),
            word: "泰深".to_string(),
            weight: 1,
            ts_secs: 1_700_000_000,
        };
        let h1 = advance_memory_hash(h0, &op1);
        let op2 = MemoryOp::PinWord {
            word: "泰深".to_string(),
        };
        let h2 = advance_memory_hash(h1, &op2);
        {
            let writer = AsyncWalWriter::open(wal_path.clone()).expect("打开 WAL");
            writer.enqueue(WalEntry {
                epoch: 1,
                prev_hash: h0,
                next_hash: h1,
                op: op1,
            });
            writer.enqueue(WalEntry {
                epoch: 2,
                prev_hash: h1,
                next_hash: h2,
                op: op2,
            });
            writer.flush().expect("flush");
        }

        // 破坏第一帧 payload 首字节（文件头之后：帧头 8 字节 = len + crc），保持帧长不变
        let mut bytes = std::fs::read(&wal_path).expect("读取 WAL");
        bytes[WAL_HEADER_LEN + 8] ^= 0xFF;
        std::fs::write(&wal_path, &bytes).expect("写回损坏帧");
        let original_len = bytes.len();

        let err = replay_wal(&wal_path, 0, h0).expect_err("中部 CRC 损坏必须 fail-closed");
        assert!(err.contains("CRC"), "错误消息={err}");
        let len_after = std::fs::metadata(&wal_path).expect("读取文件元数据").len();
        assert_eq!(len_after as usize, original_len, "中段损坏不得触发截断回写");
        let _ = std::fs::remove_file(&wal_path);
    }
}

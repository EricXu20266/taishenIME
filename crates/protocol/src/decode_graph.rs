//! `decode.bin` 静态图契约（S3-2 V1 决策 B：词典层静态化）。
//!
//! 设计约束：
//! - 只承载 `S∘L`（输入码 → 音节序列 → 词）；`G`（bigram）属第二遍 `rescore`，不入本图。
//! - 零浮点、零平台字长依赖；所有索引为 `u32`，标签为 ASCII 字节。
//! - 结构本身不含 I/O 与序列化实现，由调用方选择编码（compiler 写、runtime 读）。
//!
//! 版本策略：`DECODE_GRAPH_VERSION` 与本模块结构同步递增；与 IPC 协议版本无关。

use alloc::string::String;
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};

use crate::Hash128;

/// 文件魔数（写入文件头，读取方校验）。
pub const DECODE_GRAPH_MAGIC: [u8; 4] = *b"TSDG";

/// 本模块结构版本。
pub const DECODE_GRAPH_VERSION: u32 = 1;

/// 信道种类。编号写入文件，**只允许追加，不允许重排**。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum DecodeChannelKind {
    FullPinyin = 0,
    Mspy = 1,
    Flypy = 2,
    Zrm = 3,
}

/// 整张静态图。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecodeGraph {
    pub version: u32,
    /// 生成时词库的内容哈希（与 `Provenance.lexicon` 对齐，N6）。
    pub lexicon_hash: Hash128,
    /// 音节表（`channels/syllables.toml` 的快照，供加载方自检）。
    pub syllables: Vec<String>,
    pub channels: Vec<DecodeChannel>,
}

/// 单个信道的确定性前缀树。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecodeChannel {
    pub kind: DecodeChannelKind,
    /// 节点数组，索引 0 恒为根。
    pub nodes: Vec<DecodeNode>,
    /// 边数组，按号段归属各节点（`node.edge_start..node.edge_start + node.edge_len`）。
    pub edges: Vec<DecodeEdge>,
    /// 词表；某节点的终止词是其 `word_start..word_start + word_len` 区间。
    pub words: Vec<DecodeWord>,
}

/// 节点：出边区间 + 终止词区间。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecodeNode {
    pub edge_start: u32,
    pub edge_len: u32,
    pub word_start: u32,
    pub word_len: u32,
}

/// 边：单字节标签 + 目标节点索引。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecodeEdge {
    pub label: u8,
    pub target: u32,
}

/// 词条输出。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecodeWord {
    pub text: String,
    pub freq: u32,
}

/// 校验失败原因。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecodeGraphError {
    /// `version` 与本模块不一致。
    VersionMismatch,
    /// `lexicon_hash` 全零。
    EmptyLexiconHash,
    /// 无信道。
    NoChannels,
    /// 某信道节点数组为空（缺根）。
    EmptyNodes(DecodeChannelKind),
    /// 节点索引区间越界（边）。
    EdgeRangeOutOfBounds(DecodeChannelKind, u32),
    /// 节点索引区间越界（词）。
    WordRangeOutOfBounds(DecodeChannelKind, u32),
    /// 边目标越界。
    EdgeTargetOutOfBounds(DecodeChannelKind, u32),
    /// 边标签非 ASCII。
    NonAsciiLabel(DecodeChannelKind, u32),
    /// 词表为空但存在终止词区间。
    EmptyWordText(DecodeChannelKind, u32),
    /// E1 v2：魔数不是 `TSD2`。
    BadMagicV2,
    /// E1 v2：`layout_version` 不是 2。
    BadLayoutVersion,
    /// E1 v2：数据截断（头部不完整或五区总长不足）。
    TruncatedV2,
    /// E1 v2：`channel_kind` 不是 FullPinyin(0)。
    UnsupportedChannelV2(u32),
}

// ============================================================================
// E1：v2 紧凑布局（零拷贝访问）——新增，不改动上方 v1 结构。
// ============================================================================

/// v2 文件魔数（写入文件头，读取方校验）。
pub const DECODE_LAYOUT_V2_MAGIC: [u8; 4] = *b"TSD2";

/// v2 布局版本号（写入文件头，与 `DECODE_GRAPH_VERSION` 相互独立）。
pub const DECODE_LAYOUT_V2_LAYOUT_VERSION: u32 = 2;

/// v2 文件头长度：magic(4) + layout_version(4) + graph_version(4) + channel_kind(4)
/// + node_count(4) + edge_count(4) + word_count(4) + lexicon_hash(16) = 44 字节。
///
/// Why: 任务规格标注 "Header 32B"，但字段清单合计 44 字节；以字段清单为准，
/// 常量必须与实际布局一致，否则解析必然错位（偏离已在 E1 回执记录）。
pub const DECODE_LAYOUT_V2_HEADER_LEN: usize = 44;

/// 从字节切片偏移处读 u32 LE；越界返回 `None`。
fn u32_at(bytes: &[u8], off: usize) -> Option<u32> {
    let end = off.checked_add(4)?;
    let slice = bytes.get(off..end)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

/// v2 紧凑布局零拷贝视图（E1）。
///
/// 持有整个文件字节切片与头部字段；[`DecodeGraphView::node`] / [`DecodeGraphView::edge`] /
/// [`DecodeGraphView::word`] 访问器直接从字节切片解析，零反序列化、零堆分配、零内存放大。
/// 视图本身是纯索引结构（构造成本 ≈ 头部读取与偏移计算），调用方可按需从 `&[u8]`
/// 重建（[`parse_v2`]），无需自引用结构。
///
/// v2 字节布局（无 padding，按序拼接）：
/// - Header 44B：magic(`TSD2`) / layout_version(2) / graph_version / channel_kind /
///   node_count / edge_count / word_count / lexicon_hash(16B)；
/// - nodes：`node_count × 16B`（edge_start / edge_len / word_start / word_len，各 u32 LE）；
/// - edges：`edge_count × 5B`（label u8 + target u32 LE）；
/// - word_off：`(word_count + 1) × 4B`（累计字节偏移，首项 0）；
/// - word_buf：UTF-8 拼接的单词字节；
/// - word_freq：`word_count × 4B`。
#[derive(Clone, Copy, Debug)]
pub struct DecodeGraphView<'a> {
    bytes: &'a [u8],
    graph_version: u32,
    channel_kind: u32,
    node_count: u32,
    edge_count: u32,
    word_count: u32,
    lexicon_hash: Hash128,
    nodes_off: usize,
    edges_off: usize,
    word_off_off: usize,
    word_buf_off: usize,
    word_freq_off: usize,
    word_buf_len: usize,
}

impl<'a> DecodeGraphView<'a> {
    /// 底层文件字节（零拷贝借用）。
    #[inline]
    pub fn bytes(&self) -> &'a [u8] {
        self.bytes
    }

    /// 图结构版本（`DECODE_GRAPH_VERSION`）。
    #[inline]
    pub fn graph_version(&self) -> u32 {
        self.graph_version
    }

    /// 信道种类编号（v2 仅承载 FullPinyin=0）。
    #[inline]
    pub fn channel_kind(&self) -> u32 {
        self.channel_kind
    }

    /// 节点数（索引 0 恒为根）。
    #[inline]
    pub fn node_count(&self) -> u32 {
        self.node_count
    }

    /// 边数。
    #[inline]
    pub fn edge_count(&self) -> u32 {
        self.edge_count
    }

    /// 词数。
    #[inline]
    pub fn word_count(&self) -> u32 {
        self.word_count
    }

    /// 生成时词库内容哈希（N6）。
    #[inline]
    pub fn lexicon_hash(&self) -> Hash128 {
        self.lexicon_hash
    }

    /// 节点元组 `(edge_start, edge_len, word_start, word_len)`；越界返回 `None`。
    #[inline]
    pub fn node(&self, i: usize) -> Option<(u32, u32, u32, u32)> {
        if i >= self.node_count as usize {
            return None;
        }
        let base = self.nodes_off + i * 16;
        Some((
            u32_at(self.bytes, base)?,
            u32_at(self.bytes, base + 4)?,
            u32_at(self.bytes, base + 8)?,
            u32_at(self.bytes, base + 12)?,
        ))
    }

    /// 边元组 `(label, target)`；越界返回 `None`。
    #[inline]
    pub fn edge(&self, i: usize) -> Option<(u8, u32)> {
        if i >= self.edge_count as usize {
            return None;
        }
        let base = self.edges_off + i * 5;
        let label = *self.bytes.get(base)?;
        let target = u32_at(self.bytes, base + 1)?;
        Some((label, target))
    }

    /// 词元组 `(text, freq)`；越界或字节非合法 UTF-8 返回 `None`。
    #[inline]
    pub fn word(&self, i: usize) -> Option<(&'a str, u32)> {
        if i >= self.word_count as usize {
            return None;
        }
        let start = u32_at(self.bytes, self.word_off_off + i * 4)?;
        let end = u32_at(self.bytes, self.word_off_off + (i + 1) * 4)?;
        let s = usize::try_from(start).ok()?;
        let e = usize::try_from(end).ok()?;
        if s > e || e > self.word_buf_len {
            return None;
        }
        let buf: &'a [u8] = self.bytes;
        let text = core::str::from_utf8(&buf[self.word_buf_off + s..self.word_buf_off + e]).ok()?;
        let freq = u32_at(self.bytes, self.word_freq_off + i * 4)?;
        Some((text, freq))
    }
}

/// 解析 v2 紧凑布局字节为 [`DecodeGraphView`]（E1）。
///
/// 校验链：魔数(`TSD2`) → layout_version(2) → graph_version → channel_kind(FullPinyin)
/// → lexicon_hash 非零 → node_count 非零 → 五区总长足够。
/// 结构深校验（节点区间 / 边目标越界）由访问器越界返回 `None` 兜底，不在此重复。
pub fn parse_v2(bytes: &[u8]) -> Result<DecodeGraphView<'_>, DecodeGraphError> {
    if bytes.len() < DECODE_LAYOUT_V2_HEADER_LEN {
        return Err(DecodeGraphError::TruncatedV2);
    }
    if bytes[..4] != DECODE_LAYOUT_V2_MAGIC {
        return Err(DecodeGraphError::BadMagicV2);
    }
    let layout_version = u32_at(bytes, 4).ok_or(DecodeGraphError::TruncatedV2)?;
    if layout_version != DECODE_LAYOUT_V2_LAYOUT_VERSION {
        return Err(DecodeGraphError::BadLayoutVersion);
    }
    let graph_version = u32_at(bytes, 8).ok_or(DecodeGraphError::TruncatedV2)?;
    if graph_version != DECODE_GRAPH_VERSION {
        return Err(DecodeGraphError::VersionMismatch);
    }
    let channel_kind = u32_at(bytes, 12).ok_or(DecodeGraphError::TruncatedV2)?;
    if channel_kind != DecodeChannelKind::FullPinyin as u32 {
        return Err(DecodeGraphError::UnsupportedChannelV2(channel_kind));
    }
    let node_count = u32_at(bytes, 16).ok_or(DecodeGraphError::TruncatedV2)?;
    let edge_count = u32_at(bytes, 20).ok_or(DecodeGraphError::TruncatedV2)?;
    let word_count = u32_at(bytes, 24).ok_or(DecodeGraphError::TruncatedV2)?;
    let mut lexicon_hash = [0u8; 16];
    lexicon_hash.copy_from_slice(&bytes[28..DECODE_LAYOUT_V2_HEADER_LEN]);
    if lexicon_hash.iter().all(|&b| b == 0) {
        return Err(DecodeGraphError::EmptyLexiconHash);
    }
    if node_count == 0 {
        return Err(DecodeGraphError::EmptyNodes(DecodeChannelKind::FullPinyin));
    }

    let nodes_len = (node_count as usize)
        .checked_mul(16)
        .ok_or(DecodeGraphError::TruncatedV2)?;
    let edges_len = (edge_count as usize)
        .checked_mul(5)
        .ok_or(DecodeGraphError::TruncatedV2)?;
    let word_off_len = (word_count as usize)
        .checked_add(1)
        .and_then(|n| n.checked_mul(4))
        .ok_or(DecodeGraphError::TruncatedV2)?;
    let word_freq_len = (word_count as usize)
        .checked_mul(4)
        .ok_or(DecodeGraphError::TruncatedV2)?;
    let fixed_len = DECODE_LAYOUT_V2_HEADER_LEN
        .checked_add(nodes_len)
        .and_then(|n| n.checked_add(edges_len))
        .and_then(|n| n.checked_add(word_off_len))
        .and_then(|n| n.checked_add(word_freq_len))
        .ok_or(DecodeGraphError::TruncatedV2)?;
    if bytes.len() < fixed_len {
        return Err(DecodeGraphError::TruncatedV2);
    }

    let nodes_off = DECODE_LAYOUT_V2_HEADER_LEN;
    let edges_off = nodes_off + nodes_len;
    let word_off_off = edges_off + edges_len;
    let word_buf_off = word_off_off + word_off_len;
    let word_freq_off = bytes.len() - word_freq_len;
    if word_buf_off > word_freq_off {
        return Err(DecodeGraphError::TruncatedV2);
    }
    let word_buf_len = word_freq_off - word_buf_off;

    Ok(DecodeGraphView {
        bytes,
        graph_version,
        channel_kind,
        node_count,
        edge_count,
        word_count,
        lexicon_hash,
        nodes_off,
        edges_off,
        word_off_off,
        word_buf_off,
        word_freq_off,
        word_buf_len,
    })
}

impl DecodeGraph {
    /// 结构自检：版本、哈希、索引区间、边目标、标签与词文非空。
    pub fn validate(&self) -> Result<(), DecodeGraphError> {
        if self.version != DECODE_GRAPH_VERSION {
            return Err(DecodeGraphError::VersionMismatch);
        }
        if self.lexicon_hash.iter().all(|&b| b == 0) {
            return Err(DecodeGraphError::EmptyLexiconHash);
        }
        if self.channels.is_empty() {
            return Err(DecodeGraphError::NoChannels);
        }
        for ch in &self.channels {
            let kind = ch.kind;
            if ch.nodes.is_empty() {
                return Err(DecodeGraphError::EmptyNodes(kind));
            }
            let edge_count = ch.edges.len() as u64;
            let word_count = ch.words.len() as u64;
            let node_count = ch.nodes.len() as u64;
            for node in &ch.nodes {
                if u64::from(node.edge_start) + u64::from(node.edge_len) > edge_count {
                    return Err(DecodeGraphError::EdgeRangeOutOfBounds(
                        kind,
                        node.edge_start,
                    ));
                }
                if u64::from(node.word_start) + u64::from(node.word_len) > word_count {
                    return Err(DecodeGraphError::WordRangeOutOfBounds(
                        kind,
                        node.word_start,
                    ));
                }
            }
            for edge in &ch.edges {
                if u64::from(edge.target) >= node_count {
                    return Err(DecodeGraphError::EdgeTargetOutOfBounds(kind, edge.target));
                }
                if !edge.label.is_ascii() {
                    return Err(DecodeGraphError::NonAsciiLabel(kind, u32::from(edge.label)));
                }
            }
            for word in &ch.words {
                if word.text.is_empty() {
                    return Err(DecodeGraphError::EmptyWordText(kind, word.freq));
                }
            }
        }
        Ok(())
    }

    /// 命名信道查找。
    pub fn channel(&self, kind: DecodeChannelKind) -> Option<&DecodeChannel> {
        self.channels.iter().find(|c| c.kind == kind)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn sample() -> DecodeGraph {
        DecodeGraph {
            version: DECODE_GRAPH_VERSION,
            lexicon_hash: [7u8; 16],
            syllables: vec![String::from("ni")],
            channels: vec![DecodeChannel {
                kind: DecodeChannelKind::FullPinyin,
                nodes: vec![
                    DecodeNode {
                        edge_start: 0,
                        edge_len: 1,
                        word_start: 0,
                        word_len: 0,
                    },
                    DecodeNode {
                        edge_start: 1,
                        edge_len: 0,
                        word_start: 0,
                        word_len: 1,
                    },
                ],
                edges: vec![DecodeEdge {
                    label: b'n',
                    target: 1,
                }],
                words: vec![DecodeWord {
                    text: String::from("你"),
                    freq: 3900,
                }],
            }],
        }
    }

    #[test]
    fn valid_graph_passes() {
        assert_eq!(sample().validate(), Ok(()));
    }

    #[test]
    fn rejects_bad_version_and_empty_hash() {
        let mut g = sample();
        g.version = 99;
        assert_eq!(g.validate(), Err(DecodeGraphError::VersionMismatch));

        let mut g = sample();
        g.lexicon_hash = [0u8; 16];
        assert_eq!(g.validate(), Err(DecodeGraphError::EmptyLexiconHash));
    }

    #[test]
    fn rejects_out_of_bounds_and_non_ascii() {
        let mut g = sample();
        g.channels[0].edges[0].target = 99;
        assert_eq!(
            g.validate(),
            Err(DecodeGraphError::EdgeTargetOutOfBounds(
                DecodeChannelKind::FullPinyin,
                99
            ))
        );

        let mut g = sample();
        g.channels[0].edges[0].label = 0xC3;
        assert_eq!(
            g.validate(),
            Err(DecodeGraphError::NonAsciiLabel(
                DecodeChannelKind::FullPinyin,
                0xC3
            ))
        );

        let mut g = sample();
        g.channels[0].nodes[1].word_start = 5;
        assert_eq!(
            g.validate(),
            Err(DecodeGraphError::WordRangeOutOfBounds(
                DecodeChannelKind::FullPinyin,
                5
            ))
        );
    }

    #[test]
    fn channel_lookup_works() {
        let g = sample();
        assert!(g.channel(DecodeChannelKind::FullPinyin).is_some());
        assert!(g.channel(DecodeChannelKind::Mspy).is_none());
    }

    // ---- E1：v2 紧凑布局 ----

    /// 手写 mini v2 文件字节：与 `sample()` 同构（`ni`→你）。
    /// 布局：Header(44) + nodes(2×16) + edges(1×5) + word_off(2×4) + word_buf("你") + word_freq(1×4)。
    fn mini_v2_bytes() -> Vec<u8> {
        let mut buf = Vec::new();
        buf.extend_from_slice(&DECODE_LAYOUT_V2_MAGIC);
        buf.extend_from_slice(&DECODE_LAYOUT_V2_LAYOUT_VERSION.to_le_bytes());
        buf.extend_from_slice(&DECODE_GRAPH_VERSION.to_le_bytes());
        buf.extend_from_slice(&(DecodeChannelKind::FullPinyin as u32).to_le_bytes());
        buf.extend_from_slice(&2u32.to_le_bytes()); // node_count
        buf.extend_from_slice(&1u32.to_le_bytes()); // edge_count
        buf.extend_from_slice(&1u32.to_le_bytes()); // word_count
        buf.extend_from_slice(&[7u8; 16]); // lexicon_hash
        // nodes
        buf.extend_from_slice(&0u32.to_le_bytes()); // node0.edge_start
        buf.extend_from_slice(&1u32.to_le_bytes()); // node0.edge_len
        buf.extend_from_slice(&0u32.to_le_bytes()); // node0.word_start
        buf.extend_from_slice(&0u32.to_le_bytes()); // node0.word_len
        buf.extend_from_slice(&1u32.to_le_bytes()); // node1.edge_start
        buf.extend_from_slice(&0u32.to_le_bytes()); // node1.edge_len
        buf.extend_from_slice(&0u32.to_le_bytes()); // node1.word_start
        buf.extend_from_slice(&1u32.to_le_bytes()); // node1.word_len
        // edges
        buf.push(b'n');
        buf.extend_from_slice(&1u32.to_le_bytes()); // target=1
        // word_off（首项 0，累计偏移）
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&3u32.to_le_bytes()); // "你" = 3 字节 UTF-8
        // word_buf
        buf.extend_from_slice("你".as_bytes());
        // word_freq
        buf.extend_from_slice(&3900u32.to_le_bytes());
        buf
    }

    #[test]
    fn v2_parse_and_accessors() {
        let bytes = mini_v2_bytes();
        let view = parse_v2(&bytes).expect("parse_v2 mini v2");
        assert_eq!(view.graph_version(), DECODE_GRAPH_VERSION);
        assert_eq!(view.channel_kind(), DecodeChannelKind::FullPinyin as u32);
        assert_eq!(view.node_count(), 2);
        assert_eq!(view.edge_count(), 1);
        assert_eq!(view.word_count(), 1);
        assert_eq!(view.lexicon_hash(), [7u8; 16]);
        assert_eq!(view.node(0), Some((0, 1, 0, 0)));
        assert_eq!(view.node(1), Some((1, 0, 0, 1)));
        assert_eq!(view.edge(0), Some((b'n', 1)));
        assert_eq!(view.word(0), Some(("你", 3900)));
        // 越界
        assert_eq!(view.node(2), None);
        assert_eq!(view.edge(1), None);
        assert_eq!(view.word(1), None);
    }

    #[test]
    fn v2_rejects_bad_magic_and_truncated() {
        let bytes = mini_v2_bytes();
        let mut bad_magic = bytes.clone();
        bad_magic[0] = b'X';
        assert_eq!(
            parse_v2(&bad_magic).err(),
            Some(DecodeGraphError::BadMagicV2)
        );

        assert_eq!(
            parse_v2(&bytes[..DECODE_LAYOUT_V2_HEADER_LEN - 1]).err(),
            Some(DecodeGraphError::TruncatedV2)
        );
        // 五区总长不足（截掉 word_freq）
        assert_eq!(
            parse_v2(&bytes[..bytes.len() - 4]).err(),
            Some(DecodeGraphError::TruncatedV2)
        );
    }

    #[test]
    fn v2_rejects_bad_versions_and_empty_hash() {
        let bytes = mini_v2_bytes();
        let mut bad_layout = bytes.clone();
        bad_layout[4..8].copy_from_slice(&99u32.to_le_bytes());
        assert_eq!(
            parse_v2(&bad_layout).err(),
            Some(DecodeGraphError::BadLayoutVersion)
        );

        let mut bad_graph = bytes.clone();
        bad_graph[8..12].copy_from_slice(&99u32.to_le_bytes());
        assert_eq!(
            parse_v2(&bad_graph).err(),
            Some(DecodeGraphError::VersionMismatch)
        );

        let mut bad_channel = bytes.clone();
        bad_channel[12..16].copy_from_slice(&1u32.to_le_bytes());
        assert_eq!(
            parse_v2(&bad_channel).err(),
            Some(DecodeGraphError::UnsupportedChannelV2(1))
        );

        let mut empty_hash = bytes.clone();
        empty_hash[28..44].copy_from_slice(&[0u8; 16]);
        assert_eq!(
            parse_v2(&empty_hash).err(),
            Some(DecodeGraphError::EmptyLexiconHash)
        );

        let mut no_nodes = bytes.clone();
        no_nodes[16..20].copy_from_slice(&0u32.to_le_bytes());
        assert_eq!(
            parse_v2(&no_nodes).err(),
            Some(DecodeGraphError::EmptyNodes(DecodeChannelKind::FullPinyin))
        );
    }
}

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
}

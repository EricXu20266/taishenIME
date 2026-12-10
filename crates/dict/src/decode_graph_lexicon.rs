//! `decode.bin` 静态图加载器（[`StaticGraphLexicon`]，实现 [`LexiconSnapshot`]）。
//!
//! 文件格式（D0 冻结契约，与 D1 生成器共享）：
//! `MAGIC(4B "TSDG") + version(u32 LE) + payload_len(u64 LE) + payload(postcard DecodeGraph)`。
//!
//! 设计约束：
//! - **H2**：全部方法仅接受 `&self`；`load` 为只读文件读取（std 门控），零写盘。
//! - **N3**：`from_bytes` 在 `#![no_std] + alloc` 下可用（postcard `alloc` feature）；
//!   仅 `load`（文件 IO）受 `std` feature 门控。
//! - **D2 批次范围**：只实现 FullPinyin 信道查询（`lookup_full` / `for_each_full_entry` /
//!   `exact_word_freq` / `entry_count`）；其余 `LexiconSnapshot` 方法为空实现
//!   （双拼 / 常用 / 领域 / bigram 层仍由 SQLite 路径提供，见编排表第二轮 D2）。
//!
//! `for_each_full_entry` 拼音形式：**紧凑形式**（trie 路径字节直接拼接，不带 `'` 分隔符）。
//! 理由：图的边标签即紧凑拼音字节，重建无需音节边界信息；且与既有 `full_index`
//! 键形态（如 `nihao`）一致，compiler 消费时可无损往返。

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use protocol::{
    DECODE_GRAPH_MAGIC, DECODE_GRAPH_VERSION, DecodeChannel, DecodeChannelKind, DecodeGraph,
    DecodeGraphError, Hash128,
};

use crate::snapshot::{LexiconEntry, LexiconSnapshot, PolyphoneEntry, SuffixLexiconEntry};

/// 文件头长度：MAGIC(4) + version(4) + payload_len(8)。
const HEADER_LEN: usize = 16;

/// `for_each_full_entry` DFS 深度上限（字节）：防畸形环图导致无限递归。
/// 合法全拼键远低于该值（最长词为几十字节量级）。
const MAX_PATH_LEN: usize = 256;

/// `decode.bin` 加载失败原因。
#[derive(Debug, PartialEq, Eq)]
pub enum LoadError {
    /// 文件头魔数不是 `TSDG`。
    BadMagic,
    /// 文件头版本与 `DECODE_GRAPH_VERSION` 不符。
    BadVersion,
    /// 数据截断：头部不完整，或 `payload_len` 与实际剩余字节不一致。
    Truncated,
    /// payload postcard 反序列化失败；`load` 路径下亦承载底层文件读取失败信息。
    Postcard(String),
    /// 反序列化成功但 `DecodeGraph::validate` 结构校验失败。
    Invalid(DecodeGraphError),
}

impl core::fmt::Display for LoadError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::BadMagic => write!(f, "decode.bin 魔数错误（期望 TSDG）"),
            Self::BadVersion => write!(f, "decode.bin 文件头版本与 DECODE_GRAPH_VERSION 不符"),
            Self::Truncated => write!(f, "decode.bin 数据截断或 payload_len 与实际不符"),
            Self::Postcard(msg) => write!(f, "decode.bin payload 解析失败: {msg}"),
            Self::Invalid(e) => write!(f, "decode.bin 结构校验失败: {e:?}"),
        }
    }
}

impl core::error::Error for LoadError {}

/// 静态图只读词库快照（D2：`decode.bin` 加载器）。
#[derive(Debug, Clone, PartialEq)]
pub struct StaticGraphLexicon {
    graph: DecodeGraph,
}

impl StaticGraphLexicon {
    /// 从内存字节解析（`no_std + alloc` 可用）。
    ///
    /// 校验链：魔数 → 文件头版本 → `payload_len` 一致性 → postcard 反序列化
    /// → `DecodeGraph::validate` 结构校验。
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, LoadError> {
        if bytes.len() < 4 {
            return Err(LoadError::Truncated);
        }
        if bytes[..4] != DECODE_GRAPH_MAGIC {
            return Err(LoadError::BadMagic);
        }
        if bytes.len() < HEADER_LEN {
            return Err(LoadError::Truncated);
        }
        let version = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
        if version != DECODE_GRAPH_VERSION {
            return Err(LoadError::BadVersion);
        }
        let payload_len = u64::from_le_bytes([
            bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15],
        ]);
        let payload = &bytes[HEADER_LEN..];
        let Ok(pl) = usize::try_from(payload_len) else {
            return Err(LoadError::Truncated);
        };
        if pl != payload.len() {
            return Err(LoadError::Truncated);
        }
        let (graph, rest) = postcard::take_from_bytes::<DecodeGraph>(payload)
            .map_err(|e| LoadError::Postcard(e.to_string()))?;
        if !rest.is_empty() {
            return Err(LoadError::Postcard(String::from(
                "payload 存在未消费的尾部字节",
            )));
        }
        graph.validate().map_err(LoadError::Invalid)?;
        Ok(Self { graph })
    }

    /// 从文件路径读取并解析（std 门控，只读）。
    ///
    /// 文件读取失败以 [`LoadError::Postcard`] 承载（枚举中唯一带负载的变体），
    /// 消息前缀 `文件读取失败:` 以便与反序列化错误区分。
    #[cfg(feature = "std")]
    pub fn load(path: &std::path::Path) -> Result<Self, LoadError> {
        let bytes =
            std::fs::read(path).map_err(|e| LoadError::Postcard(format!("文件读取失败: {e}")))?;
        Self::from_bytes(&bytes)
    }

    /// 借用底层静态图（供 D3/runtime 读取 `lexicon_hash`、`syllables` 等）。
    #[inline]
    pub fn graph(&self) -> &DecodeGraph {
        &self.graph
    }
}

impl LexiconSnapshot for StaticGraphLexicon {
    fn entry_count(&self) -> usize {
        self.graph
            .channel(DecodeChannelKind::FullPinyin)
            .map_or(0, |ch| ch.words.len())
    }

    fn content_hash128(&self) -> Hash128 {
        self.graph.lexicon_hash
    }

    /// 完整拼音精确查询：去 `'` 分隔符后在 FullPinyin trie 上走完，推入终止词。
    ///
    /// `pinyin_len` 为去分隔符后的紧凑拼音字节数。输入须已完成小写与 `v→ü` 规范化
    /// （与 trait 契约一致）；图内标签为小写 ASCII。
    fn lookup_full(&self, pinyin: &str, out: &mut Vec<LexiconEntry>) {
        let Some(ch) = self.graph.channel(DecodeChannelKind::FullPinyin) else {
            return;
        };
        let mut node = 0usize;
        let mut matched = 0usize;
        for &b in pinyin.as_bytes() {
            if b == b'\'' {
                continue;
            }
            let n = &ch.nodes[node];
            let es = n.edge_start as usize;
            let Some(edge) = ch.edges[es..es + n.edge_len as usize]
                .iter()
                .find(|e| e.label == b)
            else {
                return;
            };
            node = edge.target as usize;
            matched += 1;
        }
        let n = &ch.nodes[node];
        let ws = n.word_start as usize;
        for w in &ch.words[ws..ws + n.word_len as usize] {
            out.push(LexiconEntry {
                word: w.text.clone(),
                freq: w.freq,
                pinyin_len: matched,
            });
        }
    }

    fn exact_word_freq(&self, pinyin: &str, word: &str) -> Option<u32> {
        let ch = self.graph.channel(DecodeChannelKind::FullPinyin)?;
        let mut node = 0usize;
        for &b in pinyin.as_bytes() {
            if b == b'\'' {
                continue;
            }
            let n = &ch.nodes[node];
            let es = n.edge_start as usize;
            let edge = ch.edges[es..es + n.edge_len as usize]
                .iter()
                .find(|e| e.label == b)?;
            node = edge.target as usize;
        }
        let n = &ch.nodes[node];
        let ws = n.word_start as usize;
        ch.words[ws..ws + n.word_len as usize]
            .iter()
            .find(|w| w.text == word)
            .map(|w| w.freq)
    }

    /// 只读有序遍历 FullPinyin 信道全部叶节点词。
    ///
    /// 遍历序为确定性 DFS 前序（节点索引序 + 边数组序），**非字典序**。
    /// 拼音为紧凑形式（见模块文档）。回调返回 `false` 提前终止。
    fn for_each_full_entry(&self, f: &mut dyn FnMut(&str, &str, u32) -> bool) {
        let Some(ch) = self.graph.channel(DecodeChannelKind::FullPinyin) else {
            return;
        };
        let mut path: Vec<u8> = Vec::new();
        visit_channel(ch, 0, &mut path, f);
    }

    // ---- 以下为空实现：D2 只承载 FullPinyin 信道，其余层走 SQLite 路径 ----

    fn lookup_prefix(&self, _prefix: &str, _out: &mut Vec<LexiconEntry>) {}
    fn lookup_short(&self, _initials: &str, _out: &mut Vec<LexiconEntry>) {}
    fn lookup_short_full(&self, _initials: &str, _out: &mut Vec<LexiconEntry>) {}
    fn lookup_suffix(&self, _suffix: &str, _out: &mut Vec<SuffixLexiconEntry>) {}
    fn lookup_trad(&self, _prefix: &str, _out: &mut Vec<LexiconEntry>) {}
    fn is_common_word(&self, _word: &str) -> bool {
        false
    }
    fn common_rank(&self, _word: &str) -> Option<u32> {
        None
    }
    fn common_rank_for_pinyin(
        &self,
        _pinyin: &str,
        _is_complete: bool,
        _word: &str,
    ) -> Option<u32> {
        None
    }
    fn lookup_common_prefix(&self, _prefix: &str, _out: &mut Vec<LexiconEntry>) {}
    fn lookup_common_short(&self, _initials: &str, _out: &mut Vec<LexiconEntry>) {}
    fn lookup_common_short_full(&self, _initials: &str, _out: &mut Vec<LexiconEntry>) {}
    fn lookup_common_full(&self, _pinyin: &str, _out: &mut Vec<LexiconEntry>) {}
    fn word_domain(&self, _word: &str) -> Option<usize> {
        None
    }
    fn domain_name(&self, _id: usize) -> Option<&str> {
        None
    }
    fn domain_count(&self) -> usize {
        0
    }
    fn lookup_domain_prefix(&self, _prefix: &str, _out: &mut Vec<LexiconEntry>) {}
    fn lookup_domain_full(&self, _pinyin: &str, _out: &mut Vec<LexiconEntry>) {}
    fn lookup_domain_short(&self, _initials: &str, _out: &mut Vec<LexiconEntry>) {}
    fn lookup_domain_exact_short(&self, _initials: &str, _out: &mut Vec<LexiconEntry>) {}
    fn bigram_available(&self) -> bool {
        false
    }
    fn bigram_score(&self, _prev: &str, _next: &str) -> u32 {
        0
    }
    fn has_polyphone_misread(&self) -> bool {
        false
    }
    fn lookup_polyphone_misread(&self, _key: &str, _limit: usize) -> Vec<PolyphoneEntry> {
        Vec::new()
    }
    fn is_primary_reading(&self, _key: &str, _is_complete: bool, _word: &str, _freq: u32) -> bool {
        true
    }
    fn word_hints(
        &self,
        _key: &str,
        _is_complete: bool,
        _word: &str,
        _freq: u32,
    ) -> (bool, Option<u32>) {
        (true, None)
    }
    fn canonical_pinyin_for_word(&self, _word: &str) -> Option<String> {
        None
    }
    fn for_each_bigram_entry(&self, _f: &mut dyn FnMut(&str, &str, u32) -> bool) {}
}

/// DFS 前序遍历 FullPinyin 信道（节点索引序 + 边数组序，确定性）。
///
/// 深度超过 `MAX_PATH_LEN` 停止下降（畸形环图保护；合法 trie 不会触及）。
fn visit_channel(
    ch: &DecodeChannel,
    node: u32,
    path: &mut Vec<u8>,
    f: &mut dyn FnMut(&str, &str, u32) -> bool,
) -> bool {
    if path.len() >= MAX_PATH_LEN {
        return true;
    }
    let n = &ch.nodes[node as usize];
    let ws = n.word_start as usize;
    let py = core::str::from_utf8(path).unwrap_or("");
    for w in &ch.words[ws..ws + n.word_len as usize] {
        if !f(py, &w.text, w.freq) {
            return false;
        }
    }
    let es = n.edge_start as usize;
    for e in &ch.edges[es..es + n.edge_len as usize] {
        path.push(e.label);
        let cont = visit_channel(ch, e.target, path, f);
        path.pop();
        if !cont {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use alloc::vec::Vec;

    use protocol::{
        DecodeChannel, DecodeChannelKind, DecodeEdge, DecodeGraph, DecodeNode, DecodeWord,
    };

    const NI_FREQ: u32 = 5000;
    const NIHAO_FREQ: u32 = 4200;
    const LEX_HASH: Hash128 = [7u8; 16];

    /// 手写 mini 图：`ni`→你、`nihao`→你好 的 FullPinyin trie。
    ///
    /// 节点布局：0 根 →(n) 1 →(i) 2[你] →(h) 3 →(a) 4 →(o) 5[你好]。
    fn mini_graph() -> DecodeGraph {
        DecodeGraph {
            version: DECODE_GRAPH_VERSION,
            lexicon_hash: LEX_HASH,
            syllables: vec![String::from("ni"), String::from("hao")],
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
                        edge_len: 1,
                        word_start: 0,
                        word_len: 0,
                    },
                    DecodeNode {
                        edge_start: 2,
                        edge_len: 1,
                        word_start: 0,
                        word_len: 1,
                    },
                    DecodeNode {
                        edge_start: 3,
                        edge_len: 1,
                        word_start: 0,
                        word_len: 0,
                    },
                    DecodeNode {
                        edge_start: 4,
                        edge_len: 1,
                        word_start: 0,
                        word_len: 0,
                    },
                    DecodeNode {
                        edge_start: 5,
                        edge_len: 0,
                        word_start: 1,
                        word_len: 1,
                    },
                ],
                edges: vec![
                    DecodeEdge {
                        label: b'n',
                        target: 1,
                    },
                    DecodeEdge {
                        label: b'i',
                        target: 2,
                    },
                    DecodeEdge {
                        label: b'h',
                        target: 3,
                    },
                    DecodeEdge {
                        label: b'a',
                        target: 4,
                    },
                    DecodeEdge {
                        label: b'o',
                        target: 5,
                    },
                ],
                words: vec![
                    DecodeWord {
                        text: String::from("你"),
                        freq: NI_FREQ,
                    },
                    DecodeWord {
                        text: String::from("你好"),
                        freq: NIHAO_FREQ,
                    },
                ],
            }],
        }
    }

    /// 按 D0/D1 约定格式拼文件：MAGIC + version(u32 LE) + payload_len(u64 LE) + postcard payload。
    fn encode(graph: &DecodeGraph) -> Vec<u8> {
        let payload = postcard::to_allocvec(graph).expect("postcard 序列化 mini 图");
        let mut buf = Vec::new();
        buf.extend_from_slice(&DECODE_GRAPH_MAGIC);
        buf.extend_from_slice(&DECODE_GRAPH_VERSION.to_le_bytes());
        let payload_len = u64::try_from(payload.len()).expect("payload 长度可入 u64");
        buf.extend_from_slice(&payload_len.to_le_bytes());
        buf.extend_from_slice(&payload);
        buf
    }

    fn loaded() -> StaticGraphLexicon {
        StaticGraphLexicon::from_bytes(&encode(&mini_graph())).expect("mini 图往返加载")
    }

    #[test]
    fn roundtrip_loads_valid_graph() {
        let lex = loaded();
        assert_eq!(lex.entry_count(), 2);
        assert_eq!(lex.content_hash128(), LEX_HASH);
        assert_eq!(lex.graph().version, DECODE_GRAPH_VERSION);
        assert_eq!(lex.graph().lexicon_hash, LEX_HASH);
    }

    #[test]
    fn lookup_full_returns_exact_words() {
        let lex = loaded();
        let mut out = Vec::new();
        lex.lookup_full("ni", &mut out);
        assert_eq!(
            out,
            vec![LexiconEntry {
                word: String::from("你"),
                freq: NI_FREQ,
                pinyin_len: 2,
            }]
        );

        out.clear();
        lex.lookup_full("nihao", &mut out);
        assert_eq!(
            out,
            vec![LexiconEntry {
                word: String::from("你好"),
                freq: NIHAO_FREQ,
                pinyin_len: 5,
            }]
        );

        // 分隔符剥离：ni'hao 与 nihao 等价
        out.clear();
        lex.lookup_full("ni'hao", &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].word, "你好");
        assert_eq!(out[0].pinyin_len, 5);

        // 未命中与空输入
        out.clear();
        lex.lookup_full("nihaoo", &mut out);
        assert!(out.is_empty());
        out.clear();
        lex.lookup_full("", &mut out);
        assert!(out.is_empty());
    }

    #[test]
    fn for_each_full_entry_visits_all_words_compact_form() {
        let lex = loaded();
        let mut seen: Vec<(String, String, u32)> = Vec::new();
        lex.for_each_full_entry(&mut |py, w, f| {
            seen.push((py.to_string(), w.to_string(), f));
            true
        });
        assert_eq!(seen.len(), 2);
        // 紧凑形式：无 `'` 分隔符，与 full_index 键形态一致
        assert_eq!(
            seen,
            vec![
                (String::from("ni"), String::from("你"), NI_FREQ),
                (String::from("nihao"), String::from("你好"), NIHAO_FREQ),
            ]
        );
    }

    #[test]
    fn for_each_full_entry_early_stop() {
        let lex = loaded();
        let mut count = 0usize;
        lex.for_each_full_entry(&mut |_py, _w, _f| {
            count += 1;
            false
        });
        assert_eq!(count, 1);
    }

    #[test]
    fn exact_word_freq_matches_graph_words() {
        let lex = loaded();
        assert_eq!(lex.exact_word_freq("ni", "你"), Some(NI_FREQ));
        assert_eq!(lex.exact_word_freq("nihao", "你好"), Some(NIHAO_FREQ));
        assert_eq!(lex.exact_word_freq("ni'hao", "你好"), Some(NIHAO_FREQ));
        assert_eq!(lex.exact_word_freq("ni", "你好"), None);
        assert_eq!(lex.exact_word_freq("wei", "你"), None);
    }

    #[test]
    fn rejects_bad_magic() {
        let mut bytes = encode(&mini_graph());
        bytes[0] = b'X';
        assert_eq!(
            StaticGraphLexicon::from_bytes(&bytes),
            Err(LoadError::BadMagic)
        );
    }

    #[test]
    fn rejects_truncated_input() {
        let bytes = encode(&mini_graph());

        // 头部不完整（仅 magic + version）
        assert_eq!(
            StaticGraphLexicon::from_bytes(&bytes[..8]),
            Err(LoadError::Truncated)
        );
        // payload 中途截断
        let half = bytes.len() / 2;
        assert_eq!(
            StaticGraphLexicon::from_bytes(&bytes[..half]),
            Err(LoadError::Truncated)
        );
        // payload_len 虚高（声明长度 > 实际剩余）
        let mut inflated = bytes.clone();
        let mut len_bytes = [0u8; 8];
        len_bytes.copy_from_slice(&inflated[8..16]);
        let bogus = u64::from_le_bytes(len_bytes) + 9999;
        inflated[8..16].copy_from_slice(&bogus.to_le_bytes());
        assert_eq!(
            StaticGraphLexicon::from_bytes(&inflated),
            Err(LoadError::Truncated)
        );
        // 尾部多余字节（payload_len 偏小）
        let mut extra = bytes.clone();
        extra.push(0);
        assert_eq!(
            StaticGraphLexicon::from_bytes(&extra),
            Err(LoadError::Truncated)
        );
    }

    #[test]
    fn rejects_bad_header_version() {
        let mut bytes = encode(&mini_graph());
        bytes[4..8].copy_from_slice(&99u32.to_le_bytes());
        assert_eq!(
            StaticGraphLexicon::from_bytes(&bytes),
            Err(LoadError::BadVersion)
        );
    }

    #[test]
    fn rejects_invalid_graph_structure() {
        // 图内 version 与契约不符（文件头仍是合法版本）→ validate 拒绝
        let mut graph = mini_graph();
        graph.version = 99;
        assert_eq!(
            StaticGraphLexicon::from_bytes(&encode(&graph)),
            Err(LoadError::Invalid(DecodeGraphError::VersionMismatch))
        );

        // 无信道 → validate 拒绝
        let mut graph = mini_graph();
        graph.channels.clear();
        assert_eq!(
            StaticGraphLexicon::from_bytes(&encode(&graph)),
            Err(LoadError::Invalid(DecodeGraphError::NoChannels))
        );
    }

    #[test]
    fn rejects_postcard_garbage_payload() {
        let mut bytes = encode(&mini_graph());
        // payload_len 保持原值（与实际剩余一致），但内容全 0xFF → postcard 解析失败
        for b in bytes[HEADER_LEN..].iter_mut() {
            *b = 0xFF;
        }
        assert!(matches!(
            StaticGraphLexicon::from_bytes(&bytes),
            Err(LoadError::Postcard(_))
        ));
    }

    #[cfg(feature = "std")]
    #[test]
    fn load_reads_file_roundtrip_and_missing_file() {
        let dir = std::env::temp_dir();
        let path = dir.join("taishen_d2_test_decode.bin");
        std::fs::write(&path, encode(&mini_graph())).expect("写临时 decode.bin");
        let lex = StaticGraphLexicon::load(&path).expect("load 临时文件");
        assert_eq!(lex.entry_count(), 2);
        assert_eq!(lex.content_hash128(), LEX_HASH);
        std::fs::remove_file(&path).ok();

        // 缺失文件 → Postcard 变体承载 io 失败（枚举唯一带负载变体）
        let missing = dir.join("taishen_d2_test_decode_missing.bin");
        assert!(matches!(
            StaticGraphLexicon::load(&missing),
            Err(LoadError::Postcard(_))
        ));
    }

    #[test]
    fn trait_is_object_safe_and_send_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<StaticGraphLexicon>();
        let lex = loaded();
        let snap: &dyn LexiconSnapshot = &lex;
        assert_eq!(snap.entry_count(), 2);
        let mut out = Vec::new();
        snap.lookup_full("ni", &mut out);
        assert_eq!(out[0].word, "你");
    }
}

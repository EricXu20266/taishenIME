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
use alloc::sync::Arc;
use alloc::vec::Vec;

use protocol::{
    DECODE_GRAPH_MAGIC, DECODE_GRAPH_VERSION, DecodeChannel, DecodeChannelKind, DecodeGraph,
    DecodeGraphError, DecodeGraphView, Hash128, parse_v2,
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

/// v2 解析错误 → [`LoadError`] 映射（魔数/版本/截断对齐 v1 口径，其余入 `Invalid`）。
fn map_v2_load_error(e: DecodeGraphError) -> LoadError {
    match e {
        DecodeGraphError::BadMagicV2 => LoadError::BadMagic,
        DecodeGraphError::BadLayoutVersion | DecodeGraphError::VersionMismatch => {
            LoadError::BadVersion
        }
        DecodeGraphError::TruncatedV2 => LoadError::Truncated,
        other => LoadError::Invalid(other),
    }
}

/// 静态图底层存储形态：v1 postcard 全量反序列化（D2）或 v2 紧凑布局整文件字节（E1）。
#[derive(Debug, Clone, PartialEq)]
enum GraphInner {
    /// v1：`DecodeGraph` 全量结构（postcard 反序列化；371885 个 `String` 放大足迹 ~158 MB）。
    V1(DecodeGraph),
    /// v2：整文件字节（`Arc` 共享所有权，零拷贝解析，无内存放大 ~16.42 MiB）。
    ///
    /// Why: 视图按需从字节重建（[`parse_v2`] 纯索引结构，无堆分配），避免自引用结构；
    /// `Arc` 可在旧快照替换时释放，不用 `Box::leak`（生产 init 路径会重建快照 2-4 次，
    /// 泄漏会累积）。
    V2(Arc<[u8]>),
}

/// 静态图只读词库快照（D2：`decode.bin` 加载器；E1：v2 紧凑布局零拷贝）。
#[derive(Debug, Clone, PartialEq)]
pub struct StaticGraphLexicon {
    inner: GraphInner,
}

impl StaticGraphLexicon {
    /// 从内存字节解析 v1 格式（`no_std + alloc` 可用）。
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
        Ok(Self {
            inner: GraphInner::V1(graph),
        })
    }

    /// 从 v2 紧凑布局字节解析（E1，`no_std + alloc` 可用）。
    ///
    /// 校验链：魔数(`TSD2`) → layout_version → graph_version → channel_kind
    /// → lexicon_hash 非零 → node_count 非零 → 五区总长足够（[`parse_v2`]）。
    /// 持有策略：字节拷入 `Arc<[u8]>` 所有权（结构须无生命周期参数，供 `HybridLexicon`
    /// 与 `Arc<dyn LexiconSnapshot>` 消费）；一次性拷贝，无泄漏、无放大。
    pub fn from_bytes_v2(bytes: &'static [u8]) -> Result<Self, LoadError> {
        parse_v2(bytes).map_err(map_v2_load_error)?;
        Ok(Self {
            inner: GraphInner::V2(Arc::from(bytes.to_vec())),
        })
    }

    /// 从文件路径读取并解析 v1 格式（std 门控，只读）。
    ///
    /// 文件读取失败以 [`LoadError::Postcard`] 承载（枚举中唯一带负载的变体），
    /// 消息前缀 `文件读取失败:` 以便与反序列化错误区分。
    #[cfg(feature = "std")]
    pub fn load(path: &std::path::Path) -> Result<Self, LoadError> {
        let bytes =
            std::fs::read(path).map_err(|e| LoadError::Postcard(format!("文件读取失败: {e}")))?;
        Self::from_bytes(&bytes)
    }

    /// 从文件路径读取并按 v2 紧凑布局零拷贝加载（E1，std 门控，只读）。
    ///
    /// 读整个文件到 `Vec<u8>`，`Vec → Arc<[u8]>` 复用堆分配（零拷贝）；
    /// 视图按需从字节重建，无自引用结构、无内存放大。
    #[cfg(feature = "std")]
    pub fn load_v2(path: &std::path::Path) -> Result<Self, LoadError> {
        let bytes =
            std::fs::read(path).map_err(|e| LoadError::Postcard(format!("文件读取失败: {e}")))?;
        parse_v2(&bytes).map_err(map_v2_load_error)?;
        let arc: Arc<[u8]> = Arc::from(bytes);
        Ok(Self {
            inner: GraphInner::V2(arc),
        })
    }

    /// 借用底层静态图（仅 v1 存储；v2 紧凑布局无 `DecodeGraph` 实例，返回 `None`）。
    #[inline]
    pub fn graph(&self) -> Option<&DecodeGraph> {
        match &self.inner {
            GraphInner::V1(graph) => Some(graph),
            GraphInner::V2(_) => None,
        }
    }

    /// v2 零拷贝视图（v1 存储返回 `None`）。
    ///
    /// 重建成本 ≈ 头部读取与偏移计算（纯索引结构，无堆分配）；
    /// 加载期已经 [`parse_v2`] 校验，此处解析不会失败。
    #[inline]
    fn view(&self) -> Option<DecodeGraphView<'_>> {
        match &self.inner {
            GraphInner::V2(bytes) => parse_v2(bytes).ok(),
            GraphInner::V1(_) => None,
        }
    }
}

impl LexiconSnapshot for StaticGraphLexicon {
    fn entry_count(&self) -> usize {
        match &self.inner {
            GraphInner::V1(graph) => graph
                .channel(DecodeChannelKind::FullPinyin)
                .map_or(0, |ch| ch.words.len()),
            GraphInner::V2(_) => self.view().map_or(0, |v| v.word_count() as usize),
        }
    }

    fn content_hash128(&self) -> Hash128 {
        match &self.inner {
            GraphInner::V1(graph) => graph.lexicon_hash,
            GraphInner::V2(_) => self.view().map_or([0u8; 16], |v| v.lexicon_hash()),
        }
    }

    /// 完整拼音精确查询：去 `'` 分隔符后在 FullPinyin trie 上走完，推入终止词。
    ///
    /// `pinyin_len` 为去分隔符后的紧凑拼音字节数。输入须已完成小写与 `v→ü` 规范化
    /// （与 trait 契约一致）；图内标签为小写 ASCII。
    fn lookup_full(&self, pinyin: &str, out: &mut Vec<LexiconEntry>) {
        match &self.inner {
            GraphInner::V1(graph) => {
                let Some(ch) = graph.channel(DecodeChannelKind::FullPinyin) else {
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
            GraphInner::V2(_) => {
                let Some(view) = self.view() else {
                    return;
                };
                let mut node = 0usize;
                let mut matched = 0usize;
                for &b in pinyin.as_bytes() {
                    if b == b'\'' {
                        continue;
                    }
                    let Some((es, el, _, _)) = view.node(node) else {
                        return;
                    };
                    let mut target = None;
                    for k in 0..el {
                        let Some((label, t)) = view.edge(es as usize + k as usize) else {
                            return;
                        };
                        if label == b {
                            target = Some(t);
                            break;
                        }
                    }
                    let Some(t) = target else {
                        return;
                    };
                    node = t as usize;
                    matched += 1;
                }
                let Some((_, _, ws, wl)) = view.node(node) else {
                    return;
                };
                for k in 0..wl {
                    if let Some((text, freq)) = view.word(ws as usize + k as usize) {
                        out.push(LexiconEntry {
                            word: text.to_string(),
                            freq,
                            pinyin_len: matched,
                        });
                    }
                }
            }
        }
    }

    fn exact_word_freq(&self, pinyin: &str, word: &str) -> Option<u32> {
        match &self.inner {
            GraphInner::V1(graph) => {
                let ch = graph.channel(DecodeChannelKind::FullPinyin)?;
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
            GraphInner::V2(_) => {
                let view = self.view()?;
                let mut node = 0usize;
                for &b in pinyin.as_bytes() {
                    if b == b'\'' {
                        continue;
                    }
                    let (es, el, _, _) = view.node(node)?;
                    let mut target = None;
                    for k in 0..el {
                        let (label, t) = view.edge(es as usize + k as usize)?;
                        if label == b {
                            target = Some(t);
                            break;
                        }
                    }
                    node = target? as usize;
                }
                let (_, _, ws, wl) = view.node(node)?;
                for k in 0..wl {
                    let Some((text, freq)) = view.word(ws as usize + k as usize) else {
                        continue;
                    };
                    if text == word {
                        return Some(freq);
                    }
                }
                None
            }
        }
    }

    /// 只读有序遍历 FullPinyin 信道全部叶节点词。
    ///
    /// 遍历序为确定性 DFS 前序（节点索引序 + 边数组序），**非字典序**。
    /// 拼音为紧凑形式（见模块文档）。回调返回 `false` 提前终止。
    fn for_each_full_entry(&self, f: &mut dyn FnMut(&str, &str, u32) -> bool) {
        match &self.inner {
            GraphInner::V1(graph) => {
                let Some(ch) = graph.channel(DecodeChannelKind::FullPinyin) else {
                    return;
                };
                let mut path: Vec<u8> = Vec::new();
                visit_channel(ch, 0, &mut path, f);
            }
            GraphInner::V2(_) => {
                let Some(view) = self.view() else {
                    return;
                };
                let mut path: Vec<u8> = Vec::new();
                visit_channel_v2(&view, 0, &mut path, f);
            }
        }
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

/// v2 零拷贝视图上的 DFS 前序遍历（E1）；遍历序与 [`visit_channel`] 严格一致
/// （节点索引序 + 边数组序，先词后边），保证 `for_each_full_entry` 输出逐条相同。
fn visit_channel_v2(
    view: &DecodeGraphView<'_>,
    node: usize,
    path: &mut Vec<u8>,
    f: &mut dyn FnMut(&str, &str, u32) -> bool,
) -> bool {
    if path.len() >= MAX_PATH_LEN {
        return true;
    }
    let Some((es, el, ws, wl)) = view.node(node) else {
        return true;
    };
    let py = core::str::from_utf8(path).unwrap_or("");
    for k in 0..wl {
        let Some((text, freq)) = view.word(ws as usize + k as usize) else {
            continue;
        };
        if !f(py, text, freq) {
            return false;
        }
    }
    for k in 0..el {
        let Some((label, target)) = view.edge(es as usize + k as usize) else {
            continue;
        };
        path.push(label);
        let cont = visit_channel_v2(view, target as usize, path, f);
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
        let graph = lex.graph().expect("v1 存储应有 DecodeGraph");
        assert_eq!(graph.version, DECODE_GRAPH_VERSION);
        assert_eq!(graph.lexicon_hash, LEX_HASH);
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

    // ---- E1：v2 紧凑布局 ----

    /// 手工拼 v2 文件字节（与 `mini_graph()` 同构；镜像 compiler `write_decode_bin_v2` 布局）。
    ///
    /// Why: dict 不能依赖 compiler（循环依赖），测试侧独立拼字节验证加载器。
    fn encode_v2(graph: &DecodeGraph) -> Vec<u8> {
        use protocol::{DECODE_LAYOUT_V2_LAYOUT_VERSION, DECODE_LAYOUT_V2_MAGIC};
        let ch = graph
            .channel(DecodeChannelKind::FullPinyin)
            .expect("FullPinyin 信道");
        let mut buf = Vec::new();
        buf.extend_from_slice(&DECODE_LAYOUT_V2_MAGIC);
        buf.extend_from_slice(&DECODE_LAYOUT_V2_LAYOUT_VERSION.to_le_bytes());
        buf.extend_from_slice(&graph.version.to_le_bytes());
        buf.extend_from_slice(&(ch.kind as u32).to_le_bytes());
        buf.extend_from_slice(&(ch.nodes.len() as u32).to_le_bytes());
        buf.extend_from_slice(&(ch.edges.len() as u32).to_le_bytes());
        buf.extend_from_slice(&(ch.words.len() as u32).to_le_bytes());
        buf.extend_from_slice(&graph.lexicon_hash);
        for n in &ch.nodes {
            buf.extend_from_slice(&n.edge_start.to_le_bytes());
            buf.extend_from_slice(&n.edge_len.to_le_bytes());
            buf.extend_from_slice(&n.word_start.to_le_bytes());
            buf.extend_from_slice(&n.word_len.to_le_bytes());
        }
        for e in &ch.edges {
            buf.push(e.label);
            buf.extend_from_slice(&e.target.to_le_bytes());
        }
        let mut acc = 0u32;
        buf.extend_from_slice(&acc.to_le_bytes());
        for w in &ch.words {
            acc += w.text.len() as u32;
            buf.extend_from_slice(&acc.to_le_bytes());
        }
        for w in &ch.words {
            buf.extend_from_slice(w.text.as_bytes());
        }
        for w in &ch.words {
            buf.extend_from_slice(&w.freq.to_le_bytes());
        }
        buf
    }

    /// v2 加载后 5 个走图方法与 v1 逐项一致（mini 图）。
    #[test]
    fn v2_mini_loads_and_matches_v1() {
        let graph = mini_graph();
        let v1 = StaticGraphLexicon::from_bytes(&encode(&graph)).expect("v1 加载");
        let leaked: &'static [u8] = Box::leak(encode_v2(&graph).into_boxed_slice());
        let v2 = StaticGraphLexicon::from_bytes_v2(leaked).expect("v2 加载");

        assert_eq!(v1.entry_count(), v2.entry_count());
        assert_eq!(v2.entry_count(), 2);
        assert_eq!(v1.content_hash128(), v2.content_hash128());
        assert_eq!(v2.content_hash128(), LEX_HASH);
        // v2 存储无 DecodeGraph 实例
        assert!(v2.graph().is_none());
        assert!(v1.graph().is_some());

        // lookup_full 逐条一致（含分隔符剥离 / 未命中 / 空输入）
        for py in ["ni", "nihao", "ni'hao", "nihaoo", ""] {
            let mut a = Vec::new();
            let mut b = Vec::new();
            v1.lookup_full(py, &mut a);
            v2.lookup_full(py, &mut b);
            assert_eq!(a, b, "lookup_full({py}) v1/v2 不一致");
        }

        // exact_word_freq 一致
        assert_eq!(v2.exact_word_freq("ni", "你"), Some(NI_FREQ));
        assert_eq!(v2.exact_word_freq("nihao", "你好"), Some(NIHAO_FREQ));
        assert_eq!(v2.exact_word_freq("ni'hao", "你好"), Some(NIHAO_FREQ));
        assert_eq!(v2.exact_word_freq("ni", "你好"), None);
        assert_eq!(
            v1.exact_word_freq("wei", "你"),
            v2.exact_word_freq("wei", "你")
        );

        // for_each_full_entry 逐条一致（含遍历序）
        let mut sa: Vec<(String, String, u32)> = Vec::new();
        let mut sb: Vec<(String, String, u32)> = Vec::new();
        v1.for_each_full_entry(&mut |py, w, f| {
            sa.push((py.to_string(), w.to_string(), f));
            true
        });
        v2.for_each_full_entry(&mut |py, w, f| {
            sb.push((py.to_string(), w.to_string(), f));
            true
        });
        assert_eq!(sa, sb);
        assert_eq!(
            sb,
            vec![
                (String::from("ni"), String::from("你"), NI_FREQ),
                (String::from("nihao"), String::from("你好"), NIHAO_FREQ),
            ]
        );
    }

    /// v2 拒绝坏魔数 / 截断 / 坏布局版本。
    #[test]
    fn v2_rejects_bad_magic_and_truncated() {
        use protocol::DECODE_LAYOUT_V2_HEADER_LEN;

        let bytes = encode_v2(&mini_graph());

        let mut bad_magic = bytes.clone();
        bad_magic[0] = b'X';
        let p = Box::leak(bad_magic.into_boxed_slice());
        assert_eq!(
            StaticGraphLexicon::from_bytes_v2(p),
            Err(LoadError::BadMagic)
        );

        let trunc = bytes[..DECODE_LAYOUT_V2_HEADER_LEN - 1].to_vec();
        let p = Box::leak(trunc.into_boxed_slice());
        assert_eq!(
            StaticGraphLexicon::from_bytes_v2(p),
            Err(LoadError::Truncated)
        );

        let mut bad_layout = bytes.clone();
        bad_layout[4..8].copy_from_slice(&99u32.to_le_bytes());
        let p = Box::leak(bad_layout.into_boxed_slice());
        assert_eq!(
            StaticGraphLexicon::from_bytes_v2(p),
            Err(LoadError::BadVersion)
        );
    }

    /// `load_v2` 文件往返 + v1 文件拒绝 + 缺失文件。
    #[cfg(feature = "std")]
    #[test]
    fn load_v2_reads_file_roundtrip_and_rejects_v1() {
        let dir = std::env::temp_dir();
        let path = dir.join("taishen_e1_test_decode_v2.bin");
        std::fs::write(&path, encode_v2(&mini_graph())).expect("写临时 v2 decode.bin");
        let lex = StaticGraphLexicon::load_v2(&path).expect("load_v2 临时文件");
        assert_eq!(lex.entry_count(), 2);
        assert_eq!(lex.content_hash128(), LEX_HASH);
        let mut out = Vec::new();
        lex.lookup_full("ni", &mut out);
        assert_eq!(out[0].word, "你");
        std::fs::remove_file(&path).ok();

        // v1 文件 → load_v2 拒绝（BadMagic）→ runtime 回退链 v2→v1 的前提
        let v1_path = dir.join("taishen_e1_test_v1_as_v2.bin");
        std::fs::write(&v1_path, encode(&mini_graph())).expect("写 v1 文件");
        assert_eq!(
            StaticGraphLexicon::load_v2(&v1_path),
            Err(LoadError::BadMagic)
        );
        std::fs::remove_file(&v1_path).ok();

        // 缺失文件 → Postcard 变体承载 io 失败
        let missing = dir.join("taishen_e1_test_decode_v2_missing.bin");
        assert!(matches!(
            StaticGraphLexicon::load_v2(&missing),
            Err(LoadError::Postcard(_))
        ));
    }
}

// ============================================================================
// E1 等价性验证：v2 图路径 vs SQLite 路径（真实词库，沿用 D3 测试模式）。
// 需要 resources/system_dict.db 与 tmp/decode-v2.bin；sqlite feature 提供
// rusqlite 只读连接与 SystemLexicon::from_sqlite_readonly。
// ============================================================================
#[cfg(all(test, feature = "std", feature = "sqlite"))]
mod v2_equivalence_tests {
    use super::*;
    use alloc::string::ToString;
    use std::collections::BTreeSet;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    use crate::bigram::BigramLexicon;
    use crate::common::CommonLexicon;
    use crate::domain::DomainLexicon;
    use crate::lexicon::ReadOnlyLexicon;
    use crate::polyphone::PolyphoneMisreadTable;
    use crate::system::SystemLexicon;
    use crate::trad::to_simplified;

    fn repo_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    fn graph_path() -> PathBuf {
        repo_root().join("tmp/decode-v2.bin")
    }

    fn db_path() -> PathBuf {
        repo_root().join("resources/system_dict.db")
    }

    /// 加载 `tmp/decode-v2.bin` v2 静态图；缺失即 panic 并提示生成命令。
    fn require_v2_graph() -> StaticGraphLexicon {
        let path = graph_path();
        assert!(
            path.is_file(),
            "缺少 {}，请先运行: cargo run --release -p compiler -- decode --layout v2 --out tmp/decode-v2.bin",
            path.display()
        );
        StaticGraphLexicon::load_v2(&path).expect("加载 decode-v2.bin 失败")
    }

    /// 从 `resources/system_dict.db` 构建 SQLite 侧 [`ReadOnlyLexicon`]（与 D3 同款闭包）。
    fn require_sqlite_lexicon() -> ReadOnlyLexicon {
        let db = db_path();
        assert!(db.is_file(), "缺少 {}（系统词库）", db.display());
        let (system, _trad_count) = SystemLexicon::from_sqlite_readonly(
            &db,
            to_simplified,
            |_, _| (String::new(), String::new()),
            |_, _| Vec::new(),
            |s| s.to_string(),
        )
        .expect("从 system_dict.db 构建 SystemLexicon 失败");
        ReadOnlyLexicon::new(
            Arc::new(system),
            Arc::new(CommonLexicon::empty()),
            Arc::new(DomainLexicon::empty()),
            Arc::new(BigramLexicon::empty()),
            Arc::new(PolyphoneMisreadTable::empty()),
        )
    }

    /// 按 rowid 降序取前 `limit` 个唯一拼音（原始形态），返回归一化（去 `'`）后的序列（与 D3 同款）。
    fn sample_pinyins_desc_rowid(db: &Path, limit: usize) -> Vec<String> {
        let conn = rusqlite::Connection::open_with_flags(
            db,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .expect("只读打开 system_dict.db");
        let mut stmt = conn
            .prepare("SELECT pinyin FROM system_dict ORDER BY rowid DESC")
            .expect("prepare");
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .expect("query_map");
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        for r in rows {
            let py = r.expect("row");
            let norm = py.replace('\'', "");
            if seen.insert(norm.clone()) {
                out.push(norm);
                if out.len() >= limit {
                    break;
                }
            }
        }
        out
    }

    /// E1 验证 3：500 条确定性抽样拼音，v2 图路径 vs SQLite 路径 lookup_full 逐条比较（沿用 D3 模式）。
    #[test]
    fn v2_lookup_full_query_equivalence_500() {
        let graph = require_v2_graph();
        let sqlite = require_sqlite_lexicon();
        let db = db_path();

        let samples = sample_pinyins_desc_rowid(&db, 500);
        assert_eq!(samples.len(), 500, "抽样拼音不足 500 条");

        let mut tie_order_divergence = 0usize;
        let mut content_divergence = 0usize;
        for py in &samples {
            let mut g_out = Vec::new();
            let mut s_out = Vec::new();
            graph.lookup_full(py, &mut g_out);
            let sqlite_snap: &dyn LexiconSnapshot = &sqlite;
            sqlite_snap.lookup_full(py, &mut s_out);

            // 1) 包含性：v2 图的每个 (word, freq) 都在 SQLite 结果中
            for g in &g_out {
                assert!(
                    s_out.iter().any(|s| s.word == g.word && s.freq == g.freq),
                    "拼音 {py}: v2 图词 ({}, {}) 不在 SQLite 结果中",
                    g.word,
                    g.freq
                );
            }

            // 2) 内容等价：词 + 频次集合一致
            let g_words: BTreeSet<(&str, u32)> =
                g_out.iter().map(|e| (e.word.as_str(), e.freq)).collect();
            let s_words: BTreeSet<(&str, u32)> =
                s_out.iter().map(|e| (e.word.as_str(), e.freq)).collect();
            if g_words != s_words {
                content_divergence += 1;
                println!(
                    "[eq500-v2] 内容分歧 {py}: v2={:?} sqlite={:?}",
                    g_words, s_words
                );
            }

            // 3) 顺序等价：词频降序序列逐位一致；同频并列内词序允许分歧（D3 已知设计内差异），计数设上限防回归。
            if g_out.len() != s_out.len() {
                continue;
            }
            let freq_seq_g: Vec<u32> = g_out.iter().map(|e| e.freq).collect();
            let freq_seq_s: Vec<u32> = s_out.iter().map(|e| e.freq).collect();
            assert_eq!(
                freq_seq_g, freq_seq_s,
                "拼音 {py}: 词频序列不一致（契约序破坏）"
            );
            for (g, s) in g_out.iter().zip(s_out.iter()) {
                if g.word != s.word {
                    tie_order_divergence += 1;
                    break;
                }
            }
        }

        println!(
            "[eq500-v2] 样本={} 内容分歧={} 并列序分歧={}",
            samples.len(),
            content_divergence,
            tie_order_divergence
        );
        assert_eq!(content_divergence, 0, "存在内容分歧的拼音");
        // 同频并列序分歧为 D1 确定性排序的设计内差异（D3 实测 3/500），上限防回归。
        assert!(
            tie_order_divergence <= 10,
            "同频并列序分歧 {tie_order_divergence} 条 > 10"
        );
    }
}

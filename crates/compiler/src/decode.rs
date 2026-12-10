//! `decode.bin` 生成器（D1 批次）：系统词库 → 全拼确定性静态图。
//!
//! 文件格式（D0 冻结契约，与 D2 `StaticGraphLexicon` 共享）：
//! `MAGIC(4B "TSDG") + version(u32 LE) + payload_len(u64 LE) + payload(postcard DecodeGraph)`。
//!
//! 确定性（同输入 → 逐字节同输出）：
//! - 词条先按（路径字节升序、freq 降序、词升序）排序，再插入 trie；
//! - 节点编号按首次访问序分配（节点 0 恒为根）；
//! - 边按节点编号序序列化，同节点内按标签升序；
//! - 每节点词按 freq 降序、词升序排列。
//!
//! 本批只生成全拼信道（`DecodeChannelKind::FullPinyin`）；双拼留后续批次。

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::Path;
use std::sync::Arc;

use dict::trad::to_simplified;
use dict::{
    BigramLexicon, CommonLexicon, DomainLexicon, LexiconSnapshot, PolyphoneMisreadTable,
    ReadOnlyLexicon, SystemLexicon,
};
use protocol::{
    DECODE_GRAPH_MAGIC, DECODE_GRAPH_VERSION, DECODE_LAYOUT_V2_HEADER_LEN,
    DECODE_LAYOUT_V2_LAYOUT_VERSION, DECODE_LAYOUT_V2_MAGIC, DecodeChannel, DecodeChannelKind,
    DecodeEdge, DecodeGraph, DecodeNode, DecodeWord,
};

/// 文件头长度：MAGIC(4) + version(4) + payload_len(8)。
pub const DECODE_BIN_HEADER_LEN: usize = 16;

/// 从词库快照构建全拼信道静态图。
///
/// 音节表从 `crates/schema/channels/syllables.toml` 加载；加载失败即 panic
/// （离线构建工具，schema 缺失属硬错误，不得静默产出空表图）。
pub fn build_decode_graph(lex: &dyn LexiconSnapshot) -> DecodeGraph {
    let syllables =
        load_syllables().expect("音节表加载失败: crates/schema/channels/syllables.toml");
    let mut entries = collect_full_entries(lex);
    // Why: 显式排序使节点编号与词序不依赖快照遍历序，同输入恒同输出。
    entries.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| b.2.cmp(&a.2))
            .then_with(|| a.1.cmp(&b.1))
    });
    DecodeGraph {
        version: DECODE_GRAPH_VERSION,
        lexicon_hash: lex.content_hash128(),
        syllables,
        channels: vec![build_full_pinyin_channel(&entries)],
    }
}

/// 从 `system_dict.db` 加载只读快照（仅离线构建使用）。
///
/// D1 只消费全拼信道：简拼 / 混合简拼后缀索引以空闭包跳过构建。
pub fn load_lexicon_from_sqlite(db_path: &Path) -> Result<ReadOnlyLexicon, String> {
    let (system, _trad_count) = SystemLexicon::from_sqlite_readonly(
        db_path,
        to_simplified,
        |_, _| (String::new(), String::new()),
        |_, _| Vec::new(),
        |s| s.to_string(),
    )?;
    Ok(ReadOnlyLexicon::new(
        Arc::new(system),
        Arc::new(CommonLexicon::empty()),
        Arc::new(DomainLexicon::empty()),
        Arc::new(BigramLexicon::empty()),
        Arc::new(PolyphoneMisreadTable::empty()),
    ))
}

/// 按 D0 冻结格式写盘。
pub fn write_decode_bin(graph: &DecodeGraph, path: &Path) -> io::Result<()> {
    let payload = postcard::to_allocvec(graph).map_err(|e| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("postcard 序列化失败: {e}"),
        )
    })?;
    let payload_len = u64::try_from(payload.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "payload 长度超出 u64"))?;
    let mut buf = Vec::with_capacity(DECODE_BIN_HEADER_LEN + payload.len());
    buf.extend_from_slice(&DECODE_GRAPH_MAGIC);
    buf.extend_from_slice(&DECODE_GRAPH_VERSION.to_le_bytes());
    buf.extend_from_slice(&payload_len.to_le_bytes());
    buf.extend_from_slice(&payload);
    fs::write(path, buf)
}

/// 按 v2 紧凑布局写盘（E1：零拷贝消费，解决 v1 postcard 反序列化的内存放大）。
///
/// 字节布局（与 `protocol::parse_v2` / `DECODE_LAYOUT_V2_HEADER_LEN` 共享契约）：
/// Header(44B) + nodes(16B×N) + edges(5B×M) + word_off(4B×(K+1)) + word_buf + word_freq(4B×K)。
/// 词按 `graph.words` 原序写出，`word_off` 为累计字节偏移（首项 0）。
/// v1 的 [`write_decode_bin`] 保留不动（D3 等价性测试仍消费 `tmp/decode-d1.bin`）。
pub fn write_decode_bin_v2(graph: &DecodeGraph, path: &Path) -> io::Result<()> {
    let ch = graph
        .channel(DecodeChannelKind::FullPinyin)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "DecodeGraph 缺少 FullPinyin 信道，无法写 v2 布局",
            )
        })?;
    let node_count = u32::try_from(ch.nodes.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "节点数超出 u32"))?;
    let edge_count = u32::try_from(ch.edges.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "边数超出 u32"))?;
    let word_count = u32::try_from(ch.words.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "词数超出 u32"))?;
    let word_bytes: usize = ch.words.iter().map(|w| w.text.len()).sum();

    let mut buf = Vec::with_capacity(
        DECODE_LAYOUT_V2_HEADER_LEN
            + node_count as usize * 16
            + edge_count as usize * 5
            + (word_count as usize + 1) * 4
            + word_bytes
            + word_count as usize * 4,
    );
    // Header(44B)
    buf.extend_from_slice(&DECODE_LAYOUT_V2_MAGIC);
    buf.extend_from_slice(&DECODE_LAYOUT_V2_LAYOUT_VERSION.to_le_bytes());
    buf.extend_from_slice(&graph.version.to_le_bytes());
    buf.extend_from_slice(&(ch.kind as u32).to_le_bytes());
    buf.extend_from_slice(&node_count.to_le_bytes());
    buf.extend_from_slice(&edge_count.to_le_bytes());
    buf.extend_from_slice(&word_count.to_le_bytes());
    buf.extend_from_slice(&graph.lexicon_hash);
    // nodes：16B × N
    for n in &ch.nodes {
        buf.extend_from_slice(&n.edge_start.to_le_bytes());
        buf.extend_from_slice(&n.edge_len.to_le_bytes());
        buf.extend_from_slice(&n.word_start.to_le_bytes());
        buf.extend_from_slice(&n.word_len.to_le_bytes());
    }
    // edges：5B × M（label u8 + target u32 LE）
    for e in &ch.edges {
        buf.push(e.label);
        buf.extend_from_slice(&e.target.to_le_bytes());
    }
    // word_off：4B × (K+1)，累计字节偏移，首项 0
    let mut acc = 0u32;
    buf.extend_from_slice(&acc.to_le_bytes());
    for w in &ch.words {
        let wlen = u32::try_from(w.text.len())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "单词字节长度超出 u32"))?;
        acc = acc
            .checked_add(wlen)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "词表总字节超出 u32"))?;
        buf.extend_from_slice(&acc.to_le_bytes());
    }
    // word_buf：UTF-8 拼接
    for w in &ch.words {
        buf.extend_from_slice(w.text.as_bytes());
    }
    // word_freq：4B × K
    for w in &ch.words {
        buf.extend_from_slice(&w.freq.to_le_bytes());
    }
    fs::write(path, buf)
}

/// 读回 [`write_decode_bin`] 写出的文件并做结构校验。
///
/// 校验链：魔数 → 文件头版本 → `payload_len` 一致性 → postcard 反序列化
/// → `DecodeGraph::validate` 结构校验。
pub fn read_decode_bin(path: &Path) -> io::Result<DecodeGraph> {
    let bytes = fs::read(path)?;
    if bytes.len() < DECODE_BIN_HEADER_LEN {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "decode.bin 头部不完整",
        ));
    }
    if bytes[..4] != DECODE_GRAPH_MAGIC {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "decode.bin 魔数错误（期望 TSDG）",
        ));
    }
    let version = u32::from_le_bytes(bytes[4..8].try_into().expect("切片长度恒为 4"));
    if version != DECODE_GRAPH_VERSION {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("decode.bin 版本不符: 文件={version}, 期望={DECODE_GRAPH_VERSION}"),
        ));
    }
    let payload_len = u64::from_le_bytes(bytes[8..16].try_into().expect("切片长度恒为 8"));
    let payload = &bytes[DECODE_BIN_HEADER_LEN..];
    let declared = usize::try_from(payload_len)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "payload_len 超出可寻址范围"))?;
    if declared != payload.len() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "decode.bin payload_len={declared} 与实际剩余字节 {} 不一致",
                payload.len()
            ),
        ));
    }
    let (graph, rest) = postcard::take_from_bytes::<DecodeGraph>(payload).map_err(|e| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("postcard 反序列化失败: {e}"),
        )
    })?;
    if !rest.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "payload 存在未消费的尾部字节",
        ));
    }
    graph.validate().map_err(|e| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("DecodeGraph 结构校验失败: {e:?}"),
        )
    })?;
    Ok(graph)
}

/// 遍历快照收集全拼词条 `(紧凑拼音路径, 词, 频次)`。
fn collect_full_entries(lex: &dyn LexiconSnapshot) -> Vec<(Vec<u8>, String, u32)> {
    let mut entries = Vec::new();
    lex.for_each_full_entry(&mut |py, word, freq| {
        // Why: 图边标签为紧凑 ASCII 字节；防御性剥离 `'` 分隔符（快照键通常已紧凑，幂等）。
        let path: Vec<u8> = py.bytes().filter(|&b| b != b'\'').collect();
        entries.push((path, word.to_string(), freq));
        true
    });
    entries
}

/// 插入式 trie 构建 + 确定性序列化（要求 `entries` 已按路径字节升序排序）。
fn build_full_pinyin_channel(entries: &[(Vec<u8>, String, u32)]) -> DecodeChannel {
    let mut children: Vec<BTreeMap<u8, u32>> = vec![BTreeMap::new()];
    let mut node_words: Vec<Vec<(u32, String)>> = vec![Vec::new()];
    for (path, word, freq) in entries {
        let mut cur = 0usize;
        for &b in path {
            let next = match children[cur].get(&b) {
                Some(&n) => n as usize,
                None => {
                    children.push(BTreeMap::new());
                    node_words.push(Vec::new());
                    let n = children.len() - 1;
                    children[cur].insert(b, n as u32);
                    n
                }
            };
            cur = next;
        }
        node_words[cur].push((*freq, word.clone()));
    }

    let mut nodes: Vec<DecodeNode> = (0..children.len())
        .map(|_| DecodeNode {
            edge_start: 0,
            edge_len: 0,
            word_start: 0,
            word_len: 0,
        })
        .collect();
    let mut edges: Vec<DecodeEdge> = Vec::new();
    let mut words: Vec<DecodeWord> = Vec::new();
    for (i, node) in nodes.iter_mut().enumerate() {
        node.edge_start = edges.len() as u32;
        for (&label, &target) in &children[i] {
            edges.push(DecodeEdge { label, target });
        }
        node.edge_len = edges.len() as u32 - node.edge_start;

        let mut ws = std::mem::take(&mut node_words[i]);
        ws.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        node.word_start = words.len() as u32;
        for (freq, text) in ws {
            words.push(DecodeWord { text, freq });
        }
        node.word_len = words.len() as u32 - node.word_start;
    }

    DecodeChannel {
        kind: DecodeChannelKind::FullPinyin,
        nodes,
        edges,
        words,
    }
}

#[derive(serde::Deserialize)]
struct SyllablesToml {
    syllables: Vec<String>,
}

/// 加载音节表快照（`crates/schema/channels/syllables.toml`，单一真源）。
fn load_syllables() -> Result<Vec<String>, String> {
    let schema_dir = crate::schema::default_schema_dir()?;
    let path = schema_dir.join("channels").join("syllables.toml");
    let text =
        fs::read_to_string(&path).map_err(|e| format!("读取 {} 失败: {e}", path.display()))?;
    let parsed: SyllablesToml =
        toml::from_str(&text).map_err(|e| format!("解析 {} 失败: {e}", path.display()))?;
    if parsed.syllables.is_empty() {
        return Err(format!("音节表 {} 为空", path.display()));
    }
    Ok(parsed.syllables)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 手写 mini 图：`ni`→你、`nihao`→你好（与 D2 加载器单测同款布局）。
    ///
    /// 节点布局：0 根 →(n) 1 →(i) 2[你] →(h) 3 →(a) 4 →(o) 5[你好]。
    fn mini_graph() -> DecodeGraph {
        DecodeGraph {
            version: DECODE_GRAPH_VERSION,
            lexicon_hash: [7u8; 16],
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
                        freq: 5000,
                    },
                    DecodeWord {
                        text: String::from("你好"),
                        freq: 4200,
                    },
                ],
            }],
        }
    }

    #[test]
    fn mini_graph_file_roundtrip_and_bad_magic_rejected() {
        let graph = mini_graph();
        assert_eq!(graph.validate(), Ok(()));

        let path = std::env::temp_dir().join("taishen_d1_test_mini.bin");
        write_decode_bin(&graph, &path).expect("写 mini decode.bin");
        let back = read_decode_bin(&path).expect("读回 mini decode.bin");
        assert_eq!(back.validate(), Ok(()));
        assert_eq!(back, graph);
        fs::remove_file(&path).ok();

        // 魔数破坏 → 拒绝
        let path2 = std::env::temp_dir().join("taishen_d1_test_mini_bad.bin");
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"XTDG");
        bytes.extend_from_slice(&DECODE_GRAPH_VERSION.to_le_bytes());
        let payload = postcard::to_allocvec(&graph).expect("序列化 mini 图");
        let payload_len = u64::try_from(payload.len()).expect("长度可入 u64");
        bytes.extend_from_slice(&payload_len.to_le_bytes());
        bytes.extend_from_slice(&payload);
        fs::write(&path2, &bytes).expect("写坏魔数文件");
        assert!(read_decode_bin(&path2).is_err());
        fs::remove_file(&path2).ok();
    }

    #[test]
    fn real_dict_roundtrip_validate_and_partial_eq() {
        let db = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../resources/system_dict.db");
        assert!(db.exists(), "词库缺失: {}", db.display());
        let lex = load_lexicon_from_sqlite(&db).expect("加载 system_dict.db");
        let graph = build_decode_graph(&lex);
        assert_eq!(graph.validate(), Ok(()));
        assert!(!graph.lexicon_hash.iter().all(|&b| b == 0));
        assert_eq!(graph.syllables.len(), 412);

        let path = std::env::temp_dir().join("taishen_d1_test_real.bin");
        write_decode_bin(&graph, &path).expect("写真实 decode.bin");
        let back = read_decode_bin(&path).expect("读回真实 decode.bin");
        assert_eq!(back.validate(), Ok(()));
        assert_eq!(back, graph);
        fs::remove_file(&path).ok();

        // 确定性：同快照重建两次，图逐字段相等
        let graph2 = build_decode_graph(&lex);
        assert_eq!(graph2, graph);
    }

    #[test]
    fn rejects_truncated_file() {
        let graph = mini_graph();
        let path = std::env::temp_dir().join("taishen_d1_test_trunc.bin");
        write_decode_bin(&graph, &path).expect("写文件");
        let bytes = fs::read(&path).expect("读文件");
        let half = bytes.len() / 2;
        fs::write(&path, &bytes[..half]).expect("写截断文件");
        let err = read_decode_bin(&path).expect_err("截断文件必须被拒绝");
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        fs::remove_file(&path).ok();
    }

    // ---- E1：v2 紧凑布局 ----

    /// E1 验证 2：同一 graph 写 v2 再读回，node/edge/word 与 v1 graph 逐项相等。
    #[test]
    fn v2_roundtrip_node_edge_word_match_graph() {
        let graph = mini_graph();
        assert_eq!(graph.validate(), Ok(()));
        let ch = graph
            .channel(DecodeChannelKind::FullPinyin)
            .expect("FullPinyin 信道");

        let path = std::env::temp_dir().join("taishen_e1_test_mini_v2.bin");
        write_decode_bin_v2(&graph, &path).expect("写 mini v2");
        let bytes = fs::read(&path).expect("读回 v2 文件");
        let view = protocol::parse_v2(&bytes).expect("parse_v2 mini v2");

        // 头部字段
        assert_eq!(view.graph_version(), DECODE_GRAPH_VERSION);
        assert_eq!(view.channel_kind(), DecodeChannelKind::FullPinyin as u32);
        assert_eq!(view.lexicon_hash(), graph.lexicon_hash);
        assert_eq!(view.node_count() as usize, ch.nodes.len());
        assert_eq!(view.edge_count() as usize, ch.edges.len());
        assert_eq!(view.word_count() as usize, ch.words.len());

        // node 逐项
        for (i, n) in ch.nodes.iter().enumerate() {
            assert_eq!(
                view.node(i),
                Some((n.edge_start, n.edge_len, n.word_start, n.word_len)),
                "node[{i}] 不一致"
            );
        }
        // edge 逐项
        for (i, e) in ch.edges.iter().enumerate() {
            assert_eq!(view.edge(i), Some((e.label, e.target)), "edge[{i}] 不一致");
        }
        // word 逐项
        for (i, w) in ch.words.iter().enumerate() {
            assert_eq!(
                view.word(i),
                Some((w.text.as_str(), w.freq)),
                "word[{i}] 不一致"
            );
        }
        fs::remove_file(&path).ok();
    }

    /// E1：真实词库 graph 写 v2 → parse_v2 → 全量逐项比对（371885 词 / 1070812 节点）。
    #[test]
    fn real_dict_v2_roundtrip_matches_graph() {
        let db = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../resources/system_dict.db");
        assert!(db.exists(), "词库缺失: {}", db.display());
        let lex = load_lexicon_from_sqlite(&db).expect("加载 system_dict.db");
        let graph = build_decode_graph(&lex);
        assert_eq!(graph.validate(), Ok(()));
        let ch = graph
            .channel(DecodeChannelKind::FullPinyin)
            .expect("FullPinyin 信道");

        let path = std::env::temp_dir().join("taishen_e1_test_real_v2.bin");
        write_decode_bin_v2(&graph, &path).expect("写真实 v2");
        let bytes = fs::read(&path).expect("读回 v2 文件");
        let view = protocol::parse_v2(&bytes).expect("parse_v2 真实 v2");

        assert_eq!(view.lexicon_hash(), graph.lexicon_hash);
        assert_eq!(view.node_count() as usize, ch.nodes.len());
        assert_eq!(view.edge_count() as usize, ch.edges.len());
        assert_eq!(view.word_count() as usize, ch.words.len());
        for (i, n) in ch.nodes.iter().enumerate() {
            assert_eq!(
                view.node(i),
                Some((n.edge_start, n.edge_len, n.word_start, n.word_len)),
                "node[{i}] 不一致"
            );
        }
        for (i, e) in ch.edges.iter().enumerate() {
            assert_eq!(view.edge(i), Some((e.label, e.target)), "edge[{i}] 不一致");
        }
        for (i, w) in ch.words.iter().enumerate() {
            assert_eq!(
                view.word(i),
                Some((w.text.as_str(), w.freq)),
                "word[{i}] 不一致"
            );
        }
        fs::remove_file(&path).ok();
    }
}

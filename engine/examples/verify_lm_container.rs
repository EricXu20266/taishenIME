//! 校验自建 LM 容器结构 + 抽样解码。
//!
//! 用法：cargo run --release --manifest-path engine/Cargo.toml --example verify_lm_container -- resources/lm/lm_ours.bin

use std::fs;
use std::path::Path;

const HDR: usize = 32;
const DIR: usize = 24;

fn u32le(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}
fn u64le(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes([
        b[o],
        b[o + 1],
        b[o + 2],
        b[o + 3],
        b[o + 4],
        b[o + 5],
        b[o + 6],
        b[o + 7],
    ])
}

fn decode_a(seg_a: &[u8], k: usize) -> (u32, u8, u8) {
    let o = k * 5;
    let v = u32le(seg_a, o);
    let hi = seg_a[o + 4] as u32;
    let start = v & 0x7F_FFFF;
    let uni = ((v >> 23) & 0xFF) as u8;
    let bo = (((v >> 31) as u8) | (((hi & 0x7F) as u8) << 1)) as u8;
    (start, uni, bo)
}

fn decode_b(seg_b: &[u8], k: usize) -> (u32, u8) {
    let o = k * 3;
    let v = (seg_b[o] as u32) | ((seg_b[o + 1] as u32) << 8) | ((seg_b[o + 2] as u32) << 16);
    (v & 0xFFFFF, ((v >> 20) & 0xF) as u8)
}

fn main() {
    let path = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "resources/lm/lm_ours.bin".into());
    let bytes = fs::read(Path::new(&path)).expect("读文件失败");
    println!("文件 {}  {:.2} MB", path, bytes.len() as f64 / 1e6);

    assert_eq!(&bytes[..8], b"TSLM0001", "magic 不匹配");
    let version = u32le(&bytes, 8);
    let nsec = u32le(&bytes, 12);
    println!("magic=OK version={version} sections={nsec}");

    let mut found: Vec<(u32, usize, usize)> = Vec::new();
    for i in 0..nsec as usize {
        let p = HDR + i * DIR;
        let kind = u32le(&bytes, p);
        let off = u64le(&bytes, p + 8) as usize;
        let len = u64le(&bytes, p + 16) as usize;
        println!("  sec {kind:3}  off={off:>10}  len={len:>10}");
        found.push((kind, off, len));
    }

    let get = |k: u32| -> &[u8] {
        let (_, o, l) = *found.iter().find(|x| x.0 == k).expect("段缺失");
        &bytes[o..o + l]
    };

    let meta = get(30);
    let seg_a = get(31);
    let seg_b = get(32);
    let w2i = get(33);

    let node_count = u32le(meta, 0) as usize;
    println!(
        "\nmeta: node_count={node_count}  data_len={}  words_len={}  meta_len={}",
        u64le(meta, 4),
        u64le(meta, 12),
        meta.len()
    );
    assert_eq!(
        meta.len(),
        4 + 8 + 8 + 256 * 4 + 16 * 4 + 256 * 4,
        "meta 长度不对"
    );
    assert_eq!(seg_a.len() / 5, node_count, "seg_a 与 node_count 不符");
    let edge_count = seg_b.len() / 3;
    println!("seg_a: {} 字节 → {node_count} 节点", seg_a.len());
    println!("seg_b: {} 字节 → {edge_count} 边", seg_b.len());
    println!("w2i:   {} 字节", w2i.len());

    // 量化表
    let mut uni_tab = [0f32; 256];
    let mut bg_tab = [0f32; 16];
    let mut bo_tab = [0f32; 256];
    for i in 0..256 {
        uni_tab[i] = f32::from_le_bytes([
            meta[20 + i * 4],
            meta[21 + i * 4],
            meta[22 + i * 4],
            meta[23 + i * 4],
        ]);
    }
    for i in 0..16 {
        bg_tab[i] = f32::from_le_bytes([
            meta[1044 + i * 4],
            meta[1045 + i * 4],
            meta[1046 + i * 4],
            meta[1047 + i * 4],
        ]);
    }
    for i in 0..256 {
        bo_tab[i] = f32::from_le_bytes([
            meta[1108 + i * 4],
            meta[1109 + i * 4],
            meta[1110 + i * 4],
            meta[1111 + i * 4],
        ]);
    }
    println!(
        "\n量化表: uni [{:.3}, {:.3}]  bg [{:.3}, {:.3}]  bo [{:.3}, {:.3}]",
        uni_tab[0], uni_tab[255], bg_tab[0], bg_tab[15], bo_tab[0], bo_tab[255]
    );

    // 出度统计抽样
    let mut deg_sum = 0u64;
    let mut zero = 0u64;
    let mut max_deg = 0u32;
    for i in 0..node_count {
        let (s, _, _) = decode_a(seg_a, i);
        let e = if i + 1 < node_count {
            decode_a(seg_a, i + 1).0
        } else {
            edge_count as u32
        };
        let d = e.saturating_sub(s);
        deg_sum += d as u64;
        if d == 0 {
            zero += 1;
        }
        if d > max_deg {
            max_deg = d;
        }
    }
    println!(
        "出度: 合计 {deg_sum}（应等于 {edge_count}）均值 {:.2} 最大 {max_deg} 零出度 {zero} ({:.1}%)",
        deg_sum as f64 / node_count as f64,
        zero as f64 / node_count as f64 * 100.0
    );
    assert_eq!(
        deg_sum as usize, edge_count,
        "出度合计 ≠ 边数，seg_a 索引错乱"
    );

    // 抽样前 3 个节点
    println!("\n前 3 节点:");
    for i in 0..3.min(node_count) {
        let (s, u, b) = decode_a(seg_a, i);
        println!(
            "  id={i} start={s} uni_idx={u} → {:.4}  bo_idx={b} → {:.4}",
            uni_tab[u as usize], bo_tab[b as usize]
        );
    }

    // 抽样边
    println!("\n前 5 条边（起点节点的后继）:");
    let (s0, _, _) = decode_a(seg_a, 2);
    for k in s0..(s0 + 5).min(edge_count as u32) {
        let (w, lvl) = decode_b(seg_b, k as usize);
        println!(
            "  后继 id={w} bigram_idx={lvl} → {:.4}",
            bg_tab[lvl as usize]
        );
    }

    println!("\n结构校验通过。");
}

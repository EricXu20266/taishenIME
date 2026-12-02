//! 自建语言模型容器组装：读 `tmp/lm_build/` 中间产物 → 输出 TSLM 容器。
//!
//! 为什么不直接在 Python 里写容器字节：
//! `mapped::build_container_with_header` 与 `build_u32_list_map_section` 是权威实现，
//! 直接调用能保证 8 字节对齐、段目录、键值映射段布局 100% 一致。
//!
//! 用法：
//!   cargo run --release --manifest-path engine/Cargo.toml --example build_lm_container \
//!     -- tmp/lm_build resources/lm/lm_ours.bin

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use taishen_engine::dictionary::mapped;

const MAGIC: &[u8; 8] = b"TSLM0001";
const VERSION: u32 = 1;
const SEC_META: u32 = 30;
const SEC_SEG_A: u32 = 31;
const SEC_SEG_B: u32 = 32;
const SEC_W2I: u32 = 33;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let dir = args
        .get(1)
        .cloned()
        .unwrap_or_else(|| "tmp/lm_build".to_string());
    let out = args
        .get(2)
        .cloned()
        .unwrap_or_else(|| "resources/lm/lm_ours.bin".to_string());

    let dir = Path::new(&dir);
    println!("输入目录: {}", dir.display());

    // ---------- vocab ----------
    let vocab_text = fs::read_to_string(dir.join("vocab.txt")).expect("读 vocab.txt 失败");
    let mut w2i: HashMap<String, Vec<u32>> = HashMap::with_capacity(vocab_text.lines().count());
    for (i, line) in vocab_text.lines().enumerate() {
        let w = line.trim_end_matches('\r');
        if w.is_empty() {
            continue;
        }
        w2i.entry(w.to_string()).or_default().push(i as u32);
    }
    println!("  词表 {:?} 条", w2i.len());

    // ---------- seg_a / seg_b ----------
    let seg_a = fs::read(dir.join("seg_a.bin")).expect("读 seg_a.bin 失败");
    let seg_b = fs::read(dir.join("seg_b.bin")).expect("读 seg_b.bin 失败");
    if seg_a.len() % 5 != 0 {
        panic!("seg_a 长度 {} 不是 5 的倍数", seg_a.len());
    }
    if seg_b.len() % 3 != 0 {
        panic!("seg_b 长度 {} 不是 3 的倍数", seg_b.len());
    }
    let node_count = seg_a.len() / 5;
    let edge_count = seg_b.len() / 3;
    println!("  node_count={node_count}  edge_count={edge_count}");

    // ---------- tables.json ----------
    let tables_text = fs::read_to_string(dir.join("tables.json")).expect("读 tables.json 失败");
    let tables: serde_json::Value =
        serde_json::from_str(&tables_text).expect("解析 tables.json 失败");

    let mut uni_tab = [0f32; 256];
    let mut bg_tab = [0f32; 16];
    let mut bo_tab = [0f32; 256];
    for (i, v) in tables["uni_tab"]
        .as_array()
        .expect("uni_tab 缺失")
        .iter()
        .enumerate()
    {
        uni_tab[i] = v.as_f64().unwrap_or(0.0) as f32;
    }
    for (i, v) in tables["bg_tab"]
        .as_array()
        .expect("bg_tab 缺失")
        .iter()
        .enumerate()
    {
        bg_tab[i] = v.as_f64().unwrap_or(0.0) as f32;
    }
    for (i, v) in tables["bo_tab"]
        .as_array()
        .expect("bo_tab 缺失")
        .iter()
        .enumerate()
    {
        bo_tab[i] = v.as_f64().unwrap_or(0.0) as f32;
    }

    // 校验 JSON 里的 node_count 与 seg_a 推导值一致
    if let Some(n) = tables["node_count"].as_u64() {
        if n as usize != node_count {
            panic!("tables.json node_count={n} 与 seg_a 推导 {node_count} 不一致");
        }
    }

    // ---------- meta 段 ----------
    // 布局：node_count(4) + data_len(8) + words_len(8) + uni_tab(1024) + bg_tab(64) + bo_tab(1024)
    // data_len / words_len 用于缓存失效校验；自建场景无源文件，填 0 表示「不依赖源」
    let mut meta = Vec::with_capacity(4 + 8 + 8 + 1024 + 64 + 1024);
    meta.extend_from_slice(&(node_count as u32).to_le_bytes());
    meta.extend_from_slice(&0u64.to_le_bytes());
    meta.extend_from_slice(&0u64.to_le_bytes());
    for &v in &uni_tab {
        meta.extend_from_slice(&v.to_le_bytes());
    }
    for &v in &bg_tab {
        meta.extend_from_slice(&v.to_le_bytes());
    }
    for &v in &bo_tab {
        meta.extend_from_slice(&v.to_le_bytes());
    }

    // ---------- w2i 段 ----------
    let w2i_sec =
        mapped::build_u32_list_map_section(w2i.iter().map(|(k, v)| (k.as_str(), v.as_slice())))
            .expect("构建 w2i 段失败");

    // ---------- 组装 ----------
    let bytes = mapped::build_container_with_header(
        MAGIC,
        VERSION,
        &[
            (SEC_META, &meta),
            (SEC_SEG_A, seg_a.as_slice()),
            (SEC_SEG_B, seg_b.as_slice()),
            (SEC_W2I, &w2i_sec),
        ],
    );

    if let Some(parent) = Path::new(&out).parent() {
        fs::create_dir_all(parent).ok();
    }
    fs::write(&out, &bytes).expect("写出容器失败");

    println!(
        "  写出 {}  {:.2} MB（seg_a {:.2} + seg_b {:.2} + w2i {:.2}）",
        out,
        bytes.len() as f64 / 1e6,
        seg_a.len() as f64 / 1e6,
        seg_b.len() as f64 / 1e6,
        w2i_sec.len() as f64 / 1e6
    );
    println!("完成。引擎加载路径：resources/lm/lm_ours.bin");
}

//! 索引加载耗时剖析：对比直接读取文件与 `Dictionary::from_bin`（TSDICT06 mmap 容器）冷/热打开耗时。
//!
//! 用法：cargo run --release --example bench_index -- resources/system_dict.db.bin

use std::time::Instant;

fn main() {
    let path = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "resources/system_dict.db.bin".to_string());
    let path = std::path::Path::new(&path);

    let file_len = std::fs::metadata(path).expect("读取 .bin 元数据失败").len();
    println!("file size           : {:>6} MB", file_len / 1024 / 1024);

    let t1 = Instant::now();
    let d1 = taishen_engine::dictionary::Dictionary::from_bin(path).expect("from_bin(冷) 失败");
    let open1_ms = t1.elapsed().as_millis();
    println!("from_bin mmap (冷)  : {:>6} ms", open1_ms);
    drop(d1);

    let t2 = Instant::now();
    let d2 = taishen_engine::dictionary::Dictionary::from_bin(path).expect("from_bin(热) 失败");
    let open2_ms = t2.elapsed().as_millis();
    println!("from_bin mmap (热)  : {:>6} ms", open2_ms);

    println!("--------------------------------------------------");
    println!("---- 各索引体积 ----");
    let mut total = 0usize;
    for (name, keys, size) in d2.index_sizes() {
        total += size;
        println!(
            "{:<18} 键 {:>9}  索引体积 {:>7} MB",
            name,
            keys,
            size / 1024 / 1024
        );
    }
    println!(
        "合计               {:<24} {:>7} MB",
        "",
        total / 1024 / 1024
    );
}

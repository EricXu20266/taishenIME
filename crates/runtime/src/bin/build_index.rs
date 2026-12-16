//! 部署工具：为系统词库 SQLite 预生成 `.bin` 预编译索引（`TSDICT06`）。
//!
//! 用法：`cargo run --release -p runtime --bin build_index -- <dict.db> <out.bin>`

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 3 {
        eprintln!("用法: build_index <dict.db> <out.bin>");
        std::process::exit(2);
    }
    let dict = std::path::Path::new(&args[1]);
    let out = std::path::Path::new(&args[2]);
    match runtime::build_index(dict, out) {
        Ok(()) => {
            let size = std::fs::metadata(out).map(|m| m.len()).unwrap_or(0);
            println!(
                "[OK] {} -> {} ({} MB)",
                dict.display(),
                out.display(),
                size / 1024 / 1024
            );
        }
        Err(e) => {
            eprintln!("[ERROR] build_index 失败: {e}");
            std::process::exit(1);
        }
    }
}

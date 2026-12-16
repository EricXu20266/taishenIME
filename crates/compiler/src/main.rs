//! 泰深离线图编译器命令行入口（对应 ARCHITECTURE-OMNIPLATFORM.md §7）。
//!
//! 用法：
//!   `cargo run --release -p compiler -- classify [--platform win|mac|all] [--out <dir>] [--max-seconds 10]`

use compiler::{
    CLASSIFY_RULE_SPEC, SchemaBundle, TargetPlatform, compile_and_verify, standard_config_profiles,
};
use dict::LexiconSnapshot;
use protocol::DecodeChannelKind;
use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

fn fmt_hash(h: &[u8; 16]) -> String {
    let mut s = String::with_capacity(32);
    for b in h {
        use std::fmt::Write;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("[FAIL] compiler: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("classify") => run_classify(&args),
        Some("decode") => run_decode(&args),
        _ => Err(
            "用法: cargo run --release -p compiler -- classify [--platform win|mac|all] [--out <dir>] [--max-seconds <f64>]\n      cargo run --release -p compiler -- decode [--dict <system_dict.db>] [--out <decode.bin>] [--layout v1|v2（默认 v2）]"
                .to_string(),
        ),
    }
}

fn run_classify(args: &[String]) -> Result<(), String> {
    let mut platforms = vec![TargetPlatform::Windows, TargetPlatform::MacOs];
    let mut out_dir: Option<PathBuf> = None;
    let mut max_seconds: f64 = 10.0;

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--platform" => {
                i += 1;
                let p = args.get(i).ok_or("--platform 缺少参数")?;
                platforms = match p.as_str() {
                    "win" | "windows" => vec![TargetPlatform::Windows],
                    "mac" | "macos" => vec![TargetPlatform::MacOs],
                    "all" => vec![TargetPlatform::Windows, TargetPlatform::MacOs],
                    other => return Err(format!("未知 --platform: `{other}`（可选 win|mac|all）")),
                };
            }
            "--out" => {
                i += 1;
                let p = args.get(i).ok_or("--out 缺少路径参数")?;
                out_dir = Some(PathBuf::from(p));
            }
            "--max-seconds" => {
                i += 1;
                let s = args.get(i).ok_or("--max-seconds 缺少数值参数")?;
                max_seconds = s
                    .parse::<f64>()
                    .map_err(|_| format!("--max-seconds 非法数值: `{s}`"))?;
            }
            other => return Err(format!("未知参数: `{other}`")),
        }
        i += 1;
    }

    let total_start = Instant::now();
    let bundle = SchemaBundle::load_default()?;
    let profiles = standard_config_profiles();

    println!("=== 泰深 classify.bin 编译与 α 空间穷举翻译验证（ISA v1） ===");
    println!(
        "Schema 已校验：classify={} 规则，punct_fst={} 组配对 / {} 条转移，win_keymap={} 条，mac_keymap={} 条",
        bundle.classify.rule.len(),
        bundle.punct_fst.pair.len(),
        bundle.punct_fst.transition.len(),
        bundle.keymap_win.bind.len(),
        bundle.keymap_mac.bind.len(),
    );

    if let Some(dir) = &out_dir {
        fs::create_dir_all(dir).map_err(|e| format!("创建输出目录 {} 失败: {e}", dir.display()))?;
    }

    let mut tasks = Vec::new();
    for &platform in &platforms {
        for &(profile_name, cfg) in &profiles {
            tasks.push((platform, profile_name, cfg));
        }
    }

    // 各 (platform, profile) 相互独立且只读共享 SchemaBundle，并行穷举可将耗时压到 ~2s 内
    let results: Vec<Result<compiler::VerificationReport, String>> = std::thread::scope(|s| {
        let handles: Vec<_> = tasks
            .iter()
            .map(|&(platform, profile_name, cfg)| {
                let bundle_ref = &bundle;
                s.spawn(move || compile_and_verify(bundle_ref, platform, profile_name, &cfg))
            })
            .collect();
        handles
            .into_iter()
            .map(|h| {
                h.join()
                    .unwrap_or_else(|_| Err("翻译验证工作线程意外 panic".to_string()))
            })
            .collect()
    });

    let mut grand_total_checks = 0u64;
    for res in results {
        let report = res?;
        let st = &report.compiled.stats;
        grand_total_checks += report.total_checks;
        println!(
            "[OK]   {:<7} / {:<19} | size={:4}B | dag={:3}/4096 | km={:2} | mealy={:2} | str={:3}B | hash={} | checks={:>10} | {:.3}s",
            report.platform.as_str(),
            report.profile_name,
            st.total_bytes,
            st.dag_nodes,
            st.keymap_entries,
            st.mealy_entries,
            st.strpool_bytes,
            fmt_hash(&st.content_hash),
            report.total_checks,
            report.elapsed.as_secs_f64(),
        );

        if let Some(dir) = &out_dir
            && report.profile_name == "default"
        {
            let out_path = dir.join(format!("classify-{}.bin", report.platform.as_str()));
            fs::write(&out_path, &report.compiled.bytes)
                .map_err(|e| format!("写入 {} 失败: {e}", out_path.display()))?;
            println!("       -> 已输出 {}", out_path.display());
        }
    }

    println!(
        "\n=== classify.toml 规则 ↔ 历史 C++ 行号逐条勾销表（{} 条） ===",
        CLASSIFY_RULE_SPEC.len()
    );
    for (idx, &(id, cpp_ref)) in CLASSIFY_RULE_SPEC.iter().enumerate() {
        println!("  {:>2}. {:<34} -> {}", idx + 1, id, cpp_ref);
    }

    let total_secs = total_start.elapsed().as_secs_f64();
    println!(
        "\n[PASS] 穷举等价 100%（总比对点 = {grand_total_checks}，总耗时 = {total_secs:.3}s，门禁上限 = {max_seconds:.1}s）"
    );
    if total_secs > max_seconds {
        return Err(format!(
            "穷举翻译验证耗时 {total_secs:.3}s 超过门禁上限 {max_seconds:.1}s"
        ));
    }
    Ok(())
}

fn run_decode(args: &[String]) -> Result<(), String> {
    let mut dict_path = PathBuf::from("resources/system_dict.db");
    let mut out_path = PathBuf::from("tmp/decode.bin");
    let mut layout = "v2";

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--dict" => {
                i += 1;
                dict_path = PathBuf::from(args.get(i).ok_or("--dict 缺少参数")?);
            }
            "--out" => {
                i += 1;
                out_path = PathBuf::from(args.get(i).ok_or("--out 缺少参数")?);
            }
            "--layout" => {
                i += 1;
                layout = args.get(i).ok_or("--layout 缺少参数")?;
            }
            other => return Err(format!("未知参数: `{other}`")),
        }
        i += 1;
    }

    let t0 = Instant::now();
    println!("=== 泰深 decode.bin 生成（D1：全拼信道；E1：默认 v2 紧凑布局） ===");
    println!("词库: {}  布局: {layout}", dict_path.display());
    let lex = compiler::decode::load_lexicon_from_sqlite(&dict_path)?;
    println!(
        "      词库已加载: {} 词条, content_hash={}",
        lex.entry_count(),
        fmt_hash(&lex.content_hash128())
    );

    let graph = compiler::decode::build_decode_graph(&lex);
    graph
        .validate()
        .map_err(|e| format!("DecodeGraph 结构校验失败: {e:?}"))?;

    if let Some(parent) = out_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|e| format!("创建输出目录 {} 失败: {e}", parent.display()))?;
    }
    match layout {
        "v1" => compiler::decode::write_decode_bin(&graph, &out_path)
            .map_err(|e| format!("写入 {} 失败: {e}", out_path.display()))?,
        "v2" => compiler::decode::write_decode_bin_v2(&graph, &out_path)
            .map_err(|e| format!("写入 {} 失败: {e}", out_path.display()))?,
        other => {
            return Err(format!("未知 --layout: `{other}`（可选 v1|v2）"));
        }
    }

    let ch = graph
        .channel(DecodeChannelKind::FullPinyin)
        .ok_or("缺少 FullPinyin 信道")?;
    let bytes = fs::metadata(&out_path)
        .map_err(|e| format!("读取输出文件元数据失败: {e}"))?
        .len();
    println!(
        "[OK] states={} arcs={} words={} syllables={} file={}B ({:.2} MiB) elapsed={:.3}s",
        ch.nodes.len(),
        ch.edges.len(),
        ch.words.len(),
        graph.syllables.len(),
        bytes,
        bytes as f64 / (1024.0 * 1024.0),
        t0.elapsed().as_secs_f64(),
    );
    println!("       -> 已输出 {}", out_path.display());
    Ok(())
}

use runtime::RuntimeHost;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let mut out_path: Option<PathBuf> = None;
    let mut baseline_path: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--out" && i + 1 < args.len() {
            out_path = Some(PathBuf::from(&args[i + 1]));
            i += 2;
        } else if args[i] == "--baseline" && i + 1 < args.len() {
            baseline_path = Some(PathBuf::from(&args[i + 1]));
            i += 2;
        } else {
            i += 1;
        }
    }

    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();

    let host = RuntimeHost::new_without_event_log();
    let report =
        eval::run_full_corpus(&host, root).unwrap_or_else(|e| panic!("corpus_invert: {e}"));

    let json = serde_json::to_string_pretty(&report).unwrap() + "\n";
    if let Some(path) = out_path {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create out dir");
        }
        fs::write(&path, &json).expect("write report");
        println!("[OK] corpus_invert report written to {}", path.display());
    } else {
        print!("{json}");
    }

    if let Some(base_path) = baseline_path {
        let base_raw = fs::read_to_string(&base_path)
            .unwrap_or_else(|e| panic!("read baseline {}: {e}", base_path.display()));
        let base: eval::CorpusReport = serde_json::from_str(&base_raw)
            .unwrap_or_else(|e| panic!("parse baseline {}: {e}", base_path.display()));
        if !eval::check_against_baseline(&report, &base) {
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}

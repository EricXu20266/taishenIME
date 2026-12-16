//! EventLog 本地运维 CLI 入口（S3-3 补口 D2：外部触发 `clear_event_log` / `prune_event_log`）。
//!
//! 不改 wire 协议、不新增 FFI，UI 设置中心接线留待后续阶段；本工具验证清除与滚动清理可由外部真实触发。
//!
//! 用法：
//! - `cargo run -p runtime --example event_log_cli -- clear [--dir <PATH>]`
//! - `cargo run -p runtime --example event_log_cli -- prune [--dir <PATH>] [--days <7..=90>]`
//! - `cargo run -p runtime --example event_log_cli -- status [--dir <PATH>]`

use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;

use runtime::{
    DEFAULT_EVENT_LOG_RETENTION_DAYS, RuntimeHost, SecretError, SecretKeyProvider,
    default_events_dir,
};

/// 仅用于 `enabled = false` 挂载目标目录以执行清除/过期清理（不加载也不创建任何平台密钥）。
struct NoopKeyProvider;

impl SecretKeyProvider for NoopKeyProvider {
    fn load_or_create(&self, _name: &str) -> Result<[u8; 32], SecretError> {
        Err(SecretError::Unsupported(
            "event_log_cli clear/prune does not access secret keys",
        ))
    }
}

fn print_usage() {
    eprintln!(
        "用法:\n  event_log_cli clear [--dir <PATH>]\n  event_log_cli prune [--dir <PATH>] [--days <7..=90>]\n  event_log_cli status [--dir <PATH>]"
    );
}

fn resolve_dir(explicit: Option<PathBuf>) -> Result<PathBuf, String> {
    explicit
        .or_else(default_events_dir)
        .ok_or_else(|| "无法确定默认 events 目录，请通过 --dir 显式指定".to_string())
}

fn count_session_files(dir: &PathBuf) -> usize {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .filter(|e| {
            e.file_name()
                .to_str()
                .is_some_and(|n| n.starts_with("session-") && n.ends_with(".bin"))
        })
        .count()
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() || matches!(args[0].as_str(), "-h" | "--help") {
        print_usage();
        return if args.is_empty() {
            ExitCode::FAILURE
        } else {
            ExitCode::SUCCESS
        };
    }

    let cmd = args[0].as_str();
    let mut explicit_dir: Option<PathBuf> = None;
    let mut days: u16 = DEFAULT_EVENT_LOG_RETENTION_DAYS;

    let mut i = 1usize;
    while i < args.len() {
        match args[i].as_str() {
            "--dir" => {
                if i + 1 >= args.len() {
                    eprintln!("参数 --dir 缺少路径值");
                    return ExitCode::FAILURE;
                }
                explicit_dir = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--days" => {
                if i + 1 >= args.len() {
                    eprintln!("参数 --days 缺少天数");
                    return ExitCode::FAILURE;
                }
                match args[i + 1].parse::<u16>() {
                    Ok(v) => days = v.clamp(7, 90),
                    Err(_) => {
                        eprintln!("非法 --days 参数: {}", args[i + 1]);
                        return ExitCode::FAILURE;
                    }
                }
                i += 2;
            }
            other => {
                eprintln!("未知参数: {other}");
                print_usage();
                return ExitCode::FAILURE;
            }
        }
    }

    let dir = match resolve_dir(explicit_dir) {
        Ok(d) => d,
        Err(msg) => {
            eprintln!("{msg}");
            return ExitCode::FAILURE;
        }
    };

    match cmd {
        "clear" => {
            let host = RuntimeHost::new_without_event_log();
            if let Err(e) = host.attach_event_log(
                dir.clone(),
                &NoopKeyProvider,
                false,
                DEFAULT_EVENT_LOG_RETENTION_DAYS,
            ) {
                eprintln!("挂载 EventLog 目录失败: {e}");
                return ExitCode::FAILURE;
            }
            match host.clear_event_log() {
                Ok(removed) => {
                    println!("EventLog 已清除: dir={} removed={removed}", dir.display());
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("EventLog 清除失败: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        "prune" => {
            let host = RuntimeHost::new_without_event_log();
            if let Err(e) = host.attach_event_log(dir.clone(), &NoopKeyProvider, false, days) {
                eprintln!("挂载 EventLog 目录失败: {e}");
                return ExitCode::FAILURE;
            }
            match host.prune_event_log() {
                Ok(removed) => {
                    println!(
                        "EventLog 已过期清理: dir={} retention_days={days} removed={removed}",
                        dir.display()
                    );
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("EventLog 过期清理失败: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        "status" => {
            let exists = dir.exists();
            let count = if exists { count_session_files(&dir) } else { 0 };
            println!(
                "EventLog 状态: dir={} exists={exists} session_files={count}",
                dir.display()
            );
            ExitCode::SUCCESS
        }
        other => {
            eprintln!("未知子命令: {other}");
            print_usage();
            ExitCode::FAILURE
        }
    }
}

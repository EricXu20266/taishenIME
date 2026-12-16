//! round-trip 集成测试（P1-2 验收 3）。
//!
//! 覆盖：
//! 1. C++ `SaveConfig` 真实产物读 → 写 → 与原文逐字节一致（canonical 复刻）。
//! 2. 旧格式样本（VAD 浮点、组合键列表、别名、废弃键、无 `#` 主题色）读 → 写 → 再读，
//!    语义等价且键已规范化。
//! 3. 未知键 `foo_bar` 读 → 写 → 仍存在；注释与空行原样保留。
//! 4. 读路径与写路径不同（`%ProgramFiles%` 首次升级）时未知键仍保留。

use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

use taishen_settings::config::{self, Document, Settings, keys, render_canonical};

const CPP_SAVED: &str = include_str!("fixtures/config_cpp_saved.ini");

/// 旧格式（含全部迁移分支）样本。
const LEGACY_SAMPLE: &str = "\
# 旧格式样本（模拟历史 config.ini）
candidate_count=9
candidate_layout=vertical
voice_vad_threshold=0.02
voice_vad_silence_timeout_sec=1.8
voice_vad_min_speech_sec=0.8
key_toggle_ascii=shift
key_page_extra=comma_period,brackets
theme_bg=1E1E1E
use_server_engine=0

# 用户自己加的键，设置窗不认识
foo_bar=123
";

fn temp_config_path(tag: &str) -> PathBuf {
    static SEQ: AtomicU32 = AtomicU32::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!(
        "taishen-settings-{tag}-{}-{seq}.ini",
        std::process::id()
    ))
}

fn write_temp(tag: &str, text: &str) -> PathBuf {
    let path = temp_config_path(tag);
    std::fs::write(&path, text).unwrap();
    path
}

/// 只取 `key=value` 行的键（跳过注释行——注释正文里含 `=`）。
fn entry_keys(text: &str) -> Vec<&str> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .filter_map(|line| line.split_once('=').map(|(key, _)| key))
        .collect()
}

#[test]
fn cpp_saved_config_roundtrips_byte_for_byte() {
    let loaded = config::load_from_str(CPP_SAVED);
    let path = temp_config_path("cpp-saved");
    config::save_to_path_merging(&path, Some(CPP_SAVED), &loaded).unwrap();

    let written = std::fs::read_to_string(&path).unwrap();
    let _ = std::fs::remove_file(&path);

    // 真实 C++ 产物应被逐字节重建（含注释头、空行、键顺序、取值格式）。
    assert_eq!(written, CPP_SAVED, "C++ SaveConfig 产物未被逐字节复刻");
}

#[test]
fn cpp_saved_config_semantics_are_read_correctly() {
    let loaded = config::load_from_str(CPP_SAVED);
    assert_eq!(loaded.get_int("candidate_count"), Some(7));
    assert_eq!(loaded.get_bool("context_assoc"), Some(false));
    assert_eq!(loaded.get_bool("toolbar"), Some(false));
    assert_eq!(loaded.get_str("dict_path"), Some("system_dict.db"));
    // fuzzy=0 显式关闭 + 9 组全开：总开关保持关闭，分项保留。
    assert_eq!(loaded.get_bool("fuzzy"), Some(false));
    assert_eq!(loaded.get_bool("fuzzy_z_zh"), Some(true));
    assert_eq!(loaded.get_bool("fuzzy_r_l"), Some(true));
    assert_eq!(loaded.get_bool("page_minus_equal"), Some(true));
    assert_eq!(loaded.get_bool("page_numpad"), Some(true));
    assert_eq!(loaded.get_bool("page_brackets"), Some(false));
    assert_eq!(loaded.get_int("voice_vad_threshold"), Some(20));
    assert_eq!(loaded.get_int("voice_vad_silence_timeout_ds"), Some(18));
    assert_eq!(loaded.get_int("voice_vad_min_speech_ds"), Some(8));
}

#[test]
fn legacy_sample_roundtrips_semantically() {
    let before = config::load_from_str(LEGACY_SAMPLE);

    // 迁移结果逐项核对。
    assert_eq!(before.get_int("candidate_count"), Some(9));
    assert_eq!(before.get_bool("vertical_candidates"), Some(true));
    assert_eq!(before.get_int("voice_vad_threshold"), Some(20));
    assert_eq!(before.get_int("voice_vad_silence_timeout_ds"), Some(18));
    assert_eq!(before.get_int("voice_vad_min_speech_ds"), Some(8));
    assert_eq!(before.get_bool("key_toggle_ascii_ctrl_space"), Some(false));
    assert_eq!(before.get_bool("key_toggle_ascii_shift"), Some(true));
    assert_eq!(before.get_bool("page_comma_period"), Some(true));
    assert_eq!(before.get_bool("page_minus_equal"), Some(false));
    assert_eq!(before.get_bool("page_brackets"), Some(true));
    assert_eq!(before.get_bool("page_numpad"), Some(false));
    assert_eq!(before.get_str("theme_bg"), Some("#1E1E1E"));
    assert!(!before.legacy_use_server_engine);

    let path = temp_config_path("legacy");
    config::save_to_path_merging(&path, Some(LEGACY_SAMPLE), &before).unwrap();

    let written = std::fs::read_to_string(&path).unwrap();
    let after = config::load_from_str(&written);
    let _ = std::fs::remove_file(&path);

    // 语义等价。
    assert_eq!(after, before, "读→写→读 后语义漂移：\n{written}");

    // 键已规范化：别名消失，VAD 单位回写为 C++ 可读的旧浮点键。
    assert!(!written.contains("candidate_layout"));
    assert!(!written.contains("voice_vad_silence_timeout_ds="));
    assert!(!written.contains("voice_vad_min_speech_ds="));
    assert!(!written.contains("event_log_enabled"));
    assert!(written.contains("vertical_candidates=1"));
    assert!(written.contains("voice_vad_threshold=0.02"));
    assert!(written.contains("voice_vad_silence_timeout_sec=1.8"));
    assert!(written.contains("voice_vad_min_speech_sec=0.8"));
    assert!(written.contains("key_toggle_ascii=shift"));
    assert!(written.contains("key_page_extra=comma_period,brackets"));
    assert!(written.contains("theme_bg=1E1E1E"));
    assert!(written.contains("use_server_engine=0"));
}

#[test]
fn unknown_keys_and_comments_survive_roundtrip() {
    let before = config::load_from_str(LEGACY_SAMPLE);
    let path = temp_config_path("unknown");
    config::save_to_path_merging(&path, Some(LEGACY_SAMPLE), &before).unwrap();
    let written = std::fs::read_to_string(&path).unwrap();
    let _ = std::fs::remove_file(&path);

    assert!(
        written.contains("foo_bar=123"),
        "未知键未被保留：\n{written}"
    );
    assert!(
        written.contains("# 旧格式样本（模拟历史 config.ini）"),
        "用户注释未被保留：\n{written}"
    );
    assert!(
        written.contains("# 用户自己加的键，设置窗不认识"),
        "未知键的注释未被保留：\n{written}"
    );
    // 原样本有 1 处空行。
    assert_eq!(
        written.lines().filter(|line| line.is_empty()).count(),
        1,
        "空行数量变化：\n{written}"
    );
}

#[test]
fn unknown_keys_survive_when_write_path_differs_from_read_path() {
    // %ProgramFiles% 首次升级：读安装目录旧文件，写 APPDATA 新文件。
    let source_path = write_temp("upgrade-read", LEGACY_SAMPLE);
    let target = temp_config_path("upgrade-write");
    let store = config::ConfigStore::open_paths(source_path.clone(), Some(target.clone())).unwrap();
    store.save().unwrap();

    let written = std::fs::read_to_string(&target).unwrap();
    let _ = std::fs::remove_file(&source_path);
    let _ = std::fs::remove_file(&target);

    assert!(written.contains("foo_bar=123"), "未知键丢失：\n{written}");
    assert!(
        written.contains("vertical_candidates=1"),
        "别名迁移丢失：\n{written}"
    );
}

#[test]
fn missing_canonical_keys_are_inserted_in_order() {
    let text = "# 只有两个键\ncandidate_count=5\nsort_mode=2\n";
    let settings = config::load_from_str(text);
    let doc = Document::parse(text);
    let written = config::ini::render_updated(&doc, &keys::ini_entries(&settings));

    // 原注释与值保留，其余 canonical 键补齐。
    assert!(written.starts_with("# 只有两个键\n"));
    assert!(written.contains("candidate_count=5\n"));
    assert!(written.contains("sort_mode=2\n"));
    let keys_written = entry_keys(&written);
    assert_eq!(keys_written.len(), 73, "补齐后键数");
    let ctx_pos = keys_written.iter().position(|key| *key == "context_assoc");
    let count_pos = keys_written
        .iter()
        .position(|key| *key == "candidate_count");
    assert!(ctx_pos > count_pos, "缺失键应插在前驱键之后");
}

#[test]
fn canonical_render_equals_ini_entries_order() {
    let settings = Settings::defaults();
    let entries = keys::ini_entries(&settings);
    let rendered = render_canonical(&entries);
    let layout_keys = entry_keys(&rendered);
    let entry_keys: Vec<&str> = entries.iter().map(|(key, _)| *key).collect();
    assert_eq!(layout_keys, entry_keys);
    // 写出必须是 LF（与 C++ binary 写出、现有 config.ini 一致）。
    assert!(!rendered.contains('\r'));
    assert!(rendered.ends_with('\n'));
}

#[test]
fn config_store_refuses_write_without_target() {
    let source = write_temp("readonly-read", "candidate_count=5\n");
    let store = config::ConfigStore::open_paths(source.clone(), None).unwrap();
    let _ = std::fs::remove_file(&source);
    let err = store.save().unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
}

#[test]
fn empty_file_loads_defaults() {
    let path = write_temp("empty", "");
    let store = config::ConfigStore::open_paths(path.clone(), Some(path.clone())).unwrap();
    let _ = std::fs::remove_file(&path);
    assert_eq!(store.settings, Settings::defaults());
}

#[test]
fn path_argument_is_used_for_io_smoke() {
    // 纯 smoke：确认 save_to_path 对已存在文件走「就地更新」而不是 canonical 重排。
    let path = write_temp("inplace", "# 自定义头\ncandidate_count=3\n");
    let settings = config::load_from_str("# 自定义头\ncandidate_count=3\n");
    config::save_to_path(&path, &settings).unwrap();
    let written = std::fs::read_to_string(&path).unwrap();
    let _ = std::fs::remove_file(&path);
    assert!(written.starts_with("# 自定义头\ncandidate_count=3\n"));
    assert_eq!(entry_keys(&written).len(), 73);
}

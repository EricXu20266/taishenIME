//! 范围夹取：逐键对齐 `platform/windows/src/settings_config_io.cpp`
//! 的 `std::clamp` 与 `crates/schema/settings.toml` 的 `range`。

use super::keys::{KEY_DEFS, Settings, Value};

/// 单键夹取：有 `range` 的整数键夹到 `[lo, hi]`，其余原样返回。
pub fn clamp_int(key: &str, value: i64) -> i64 {
    match KEY_DEFS
        .iter()
        .find(|def| def.key == key)
        .and_then(|def| def.range)
    {
        Some((lo, hi)) => value.clamp(lo, hi),
        None => value,
    }
}

/// 全量夹取：对 [`Settings`] 中所有整数键按 schema 范围夹取。
///
/// 返回实际被改动的键数。模型写入路径（`Settings::set_int`）已自带夹取，
/// 这里用于从外部来源整体导入后的兜底。
pub fn clamp_settings(settings: &mut Settings) -> usize {
    let mut changed = 0;
    for def in KEY_DEFS {
        let Some((lo, hi)) = def.range else {
            continue;
        };
        let Some(Value::Int(current)) = settings.get(def.key).cloned() else {
            continue;
        };
        let clamped = current.clamp(lo, hi);
        if clamped != current {
            let _ = settings.set_int(def.key, clamped);
            changed += 1;
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 每个有范围的键：下溢、上溢、边界内三态。
    #[test]
    fn every_ranged_key_clamps_both_edges() {
        for def in KEY_DEFS {
            let Some((lo, hi)) = def.range else {
                continue;
            };
            assert_eq!(clamp_int(def.key, lo - 1), lo, "{} 下溢", def.key);
            assert_eq!(clamp_int(def.key, hi + 1), hi, "{} 上溢", def.key);
            assert_eq!(clamp_int(def.key, lo), lo, "{} 下界", def.key);
            assert_eq!(clamp_int(def.key, hi), hi, "{} 上界", def.key);
            if hi - lo >= 2 {
                assert_eq!(clamp_int(def.key, lo + 1), lo + 1, "{} 区间内", def.key);
            }
        }
    }

    #[test]
    fn unbounded_key_is_untouched() {
        assert_eq!(clamp_int("debug_log", 42), 42);
        assert_eq!(clamp_int("no_such_key", -7), -7);
    }

    #[test]
    fn clamp_settings_reports_and_fixes_outliers() {
        let mut settings = Settings::defaults();
        settings.set_int("candidate_count", 999).unwrap();
        settings.set_int("font_size", 0).unwrap();
        // set_int 自身已夹取；这里模拟非法值已进入模型的场景。
        settings.set_value("padding", Value::Int(50)).unwrap();
        let changed = clamp_settings(&mut settings);
        assert_eq!(changed, 1);
        assert_eq!(settings.get_int("padding"), Some(20));
        assert_eq!(settings.get_int("candidate_count"), Some(20));
        assert_eq!(settings.get_int("font_size"), Some(12));
    }

    /// settings_config_io.cpp 的 clamp 范围逐项核对（防范围漂移）。
    #[test]
    fn ui_clamp_ranges_match_settings_config_io() {
        let expected = [
            ("candidate_count", 1, 20),
            ("font_size", 12, 32),
            ("corner_radius", 1, 16),
            ("hilite_corner_radius", 1, 16),
            ("padding", 0, 20),
            ("candidate_spacing", 0, 40),
        ];
        for (key, lo, hi) in expected {
            let def = Settings::def_of(key).expect("键存在");
            assert_eq!(def.range, Some((lo, hi)), "{key} 范围");
        }
    }
}

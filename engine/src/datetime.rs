//! 日期/时间/星期/农历输入（纯计算核心下沉至 `core_engine::datetime`，本模块仅保留旧墙钟兼容包装）。

use std::time::{SystemTime, UNIX_EPOCH};

pub use core_engine::datetime::{
    breakdown_unix_secs, cn_lunar_day, cn_num, compact_timestamp_at, date_candidates_at,
    dateen_candidates_at, datezh_candidates_at, days_to_date, iso_candidates_at,
    lunar_candidates_at, pinyin_candidates_at, shortcode_candidates_at, solar_to_lunar,
    time_candidates_at, timestamp_candidates_at, weekday_candidates_at, year_candidates_at,
};

fn current_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
fn now() -> (i32, u32, u32, u32, u32, u32, u32) {
    breakdown_unix_secs(current_unix_secs())
}

pub(crate) fn compact_timestamp() -> String {
    compact_timestamp_at(current_unix_secs())
}

pub fn date_candidates() -> Vec<String> {
    date_candidates_at(current_unix_secs())
}

pub fn iso_candidates() -> Vec<String> {
    iso_candidates_at(current_unix_secs())
}

pub fn timestamp_candidates() -> Vec<String> {
    timestamp_candidates_at(current_unix_secs())
}

pub fn year_candidates() -> Vec<String> {
    year_candidates_at(current_unix_secs())
}

pub fn datezh_candidates() -> Vec<String> {
    datezh_candidates_at(current_unix_secs())
}

pub fn dateen_candidates() -> Vec<String> {
    dateen_candidates_at(current_unix_secs())
}

pub fn time_candidates() -> Vec<String> {
    time_candidates_at(current_unix_secs())
}

pub fn weekday_candidates() -> Vec<String> {
    weekday_candidates_at(current_unix_secs())
}

pub fn lunar_candidates() -> Vec<String> {
    lunar_candidates_at(current_unix_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_date_candidates_format() {
        let cands = date_candidates();
        assert_eq!(cands.len(), 3);
        // ISO 格式校验：YYYY-MM-DD
        assert!(cands[0].len() == 10);
        assert!(cands[0].chars().nth(4) == Some('-'));
        assert!(cands[1].contains('年') && cands[1].contains('日'));
    }

    #[test]
    fn test_time_candidates_format() {
        let cands = time_candidates();
        assert_eq!(cands.len(), 2);
        assert!(cands[0].contains(':'));
    }

    #[test]
    fn test_weekday_candidates_format() {
        let cands = weekday_candidates();
        assert_eq!(cands.len(), 3);
        assert!(cands[0].contains("星期") || cands[0].contains("周日"));
        assert!(cands[2].len() >= 6, "英文星期应为完整单词");
    }

    #[test]
    fn test_lunar_known_date() {
        // 2026-08-03（今天）应能算出农历（返回 Some）
        let (y, m, d, _, _, _, _) = now();
        let lunar = solar_to_lunar(y, m, d);
        assert!(lunar.is_some(), "当前日期应能转农历");
        let (lm, ld, _) = lunar.unwrap();
        assert!((1..=12).contains(&lm));
        assert!((1..=30).contains(&ld));
    }

    #[test]
    fn test_lunar_spring_festival() {
        // 2026-02-17 是 2026 春节（正月初一）
        let lunar = solar_to_lunar(2026, 2, 17);
        assert_eq!(lunar, Some((1, 1, false)));
    }

    #[test]
    fn test_lunar_out_of_range() {
        assert!(solar_to_lunar(2200, 1, 1).is_none());
        assert!(solar_to_lunar(1800, 1, 1).is_none());
    }

    #[test]
    fn test_cn_lunar_day_names() {
        assert_eq!(cn_lunar_day(1), "初一");
        assert_eq!(cn_lunar_day(10), "初十");
        assert_eq!(cn_lunar_day(15), "十五");
        assert_eq!(cn_lunar_day(20), "二十");
        assert_eq!(cn_lunar_day(23), "廿三");
        assert_eq!(cn_lunar_day(30), "三十");
    }

    #[test]
    fn test_days_to_date_epoch() {
        assert_eq!(days_to_date(0), (1970, 1, 1));
        assert_eq!(days_to_date(31), (1970, 2, 1));
        assert_eq!(days_to_date(365), (1971, 1, 1)); // 1970 非闰年
    }

    // ─── P1-3 日期增强 ───

    #[test]
    fn test_iso_candidates() {
        let cands = iso_candidates();
        assert_eq!(cands.len(), 1);
        // 2026-08-03T18:13:11+08:00
        assert_eq!(cands[0].len(), 25);
        assert!(cands[0].contains('T'));
        assert!(cands[0].ends_with("+08:00"));
    }

    #[test]
    fn test_timestamp_candidates() {
        let cands = timestamp_candidates();
        assert_eq!(cands.len(), 1);
        // 2026 年时间戳约 17 亿秒
        let secs: u64 = cands[0].parse().expect("时间戳应为数字");
        assert!(
            secs > 1_700_000_000 && secs < 1_900_000_000,
            "2026 时间戳应约 17-18 亿, got {secs}"
        );
    }

    #[test]
    fn test_datezh_candidates() {
        let cands = datezh_candidates();
        assert_eq!(cands.len(), 2);
        // 两种年份写法：二〇二六 / 二零二六
        assert!(cands[0].starts_with("二〇二六") || cands[0].starts_with("二〇二七"));
        assert!(cands[0].contains('年') && cands[0].contains('日'));
        // 〇 与 零 版本不同
        assert_ne!(cands[0], cands[1]);
    }

    #[test]
    fn test_dateen_candidates() {
        let cands = dateen_candidates();
        assert_eq!(cands.len(), 2);
        // 英式格式包含一个英文月份；月份随系统日期变化，不能硬编码某两个月。
        const MONTHS: [&str; 12] = [
            "January",
            "February",
            "March",
            "April",
            "May",
            "June",
            "July",
            "August",
            "September",
            "October",
            "November",
            "December",
        ];
        assert!(MONTHS.iter().any(|month| cands[0].contains(month)));
        assert!(cands[1].contains(','));
    }

    #[test]
    fn test_cn_num() {
        assert_eq!(cn_num(1), "一");
        assert_eq!(cn_num(10), "十");
        assert_eq!(cn_num(11), "十一");
        assert_eq!(cn_num(20), "二十");
        assert_eq!(cn_num(23), "二十三");
        assert_eq!(cn_num(31), "三十一");
    }
}

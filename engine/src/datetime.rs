/// 日期/时间/星期/农历输入（V0.2.19）
///
/// 简码触发：rq 日期 / sj 时间 / xq 星期 / nl 农历。
/// 农历采用 1900-2100 年数据表查表算法（公历 → 农历月日）。
use std::time::{SystemTime, UNIX_EPOCH};

/// 当前系统 Unix 时间戳（秒；仅旧非 `Tick` 入口兜底使用，N9 新路径统一走 `*_at(unix_secs)`）。
fn current_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// 将显式 Unix 时间戳（秒）换算为东八区（UTC+8）本地时间（年/月/日/时/分/秒/星期）。
/// 纯函数，零墙钟依赖（N9）。
fn breakdown_unix_secs(secs: i64) -> (i32, u32, u32, u32, u32, u32, u32) {
    // 东八区（UTC+8）固定偏移——泰深输入法面向中国用户
    let local = secs.max(0).saturating_add(8 * 3600);
    let days = local.div_euclid(86400);
    let rem = local.rem_euclid(86400);
    let hour = (rem / 3600) as u32;
    let minute = (rem / 60 % 60) as u32;
    let second = (rem % 60) as u32;
    // 1970-01-01 是星期四（4），day_of_week: 0=周日
    let weekday = ((days + 4).rem_euclid(7)) as u32;
    // 公历日期：从 1970-01-01 递增
    let (year, month, day) = days_to_date(days);
    (year, month, day, hour, minute, second, weekday)
}

/// 当前本地时间（年/月/日/时/分/秒/星期）
fn now() -> (i32, u32, u32, u32, u32, u32, u32) {
    breakdown_unix_secs(current_unix_secs())
}

/// 天数 → 公历年月日（1970-01-01 起）
fn days_to_date(mut days: i64) -> (i32, u32, u32) {
    let mut year = 1970i32;
    loop {
        let days_in_year = if is_leap(year) { 366 } else { 365 };
        if days < days_in_year {
            break;
        }
        days -= days_in_year;
        year += 1;
    }
    let mut month = 1u32;
    loop {
        let dim = month_days(year, month);
        if days < dim as i64 {
            break;
        }
        days -= dim as i64;
        month += 1;
    }
    (year, month, (days + 1) as u32)
}

fn is_leap(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn month_days(year: i32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// 紧凑本地时间戳（YYYYMMDD-HHMMSS，供用户词库自愈前备份命名使用）
pub(crate) fn compact_timestamp() -> String {
    let (y, m, d, h, mi, s, _) = now();
    format!("{y:04}{m:02}{d:02}-{h:02}{mi:02}{s:02}")
}

/// 日期候选（3 格式）：ISO / 中文 / 短（显式 Unix 秒，N9 纯确定性）
pub fn date_candidates_at(unix_secs: i64) -> Vec<String> {
    let (y, m, d, _, _, _, _) = breakdown_unix_secs(unix_secs);
    vec![
        format!("{y:04}-{m:02}-{d:02}"),
        format!("{y}年{m}月{d}日"),
        format!("{m}月{d}日"),
    ]
}

/// 日期候选（3 格式）：ISO / 中文 / 短
pub fn date_candidates() -> Vec<String> {
    date_candidates_at(current_unix_secs())
}

/// ISO 8601 候选（显式 Unix 秒，N9 纯确定性）：2026-08-03T18:13:11+08:00
pub fn iso_candidates_at(unix_secs: i64) -> Vec<String> {
    let (y, m, d, h, mi, s, _) = breakdown_unix_secs(unix_secs);
    vec![format!("{y:04}-{m:02}-{d:02}T{h:02}:{mi:02}:{s:02}+08:00")]
}

/// ISO 8601 候选（P1-3，对标 rime dt）：2026-08-03T18:13:11+08:00
pub fn iso_candidates() -> Vec<String> {
    iso_candidates_at(current_unix_secs())
}

/// 时间戳候选（显式 Unix 秒，N9 纯确定性）
pub fn timestamp_candidates_at(unix_secs: i64) -> Vec<String> {
    vec![format!("{}", unix_secs.max(0))]
}

/// 时间戳候选（P1-3，对标 rime ts）：Unix 秒
pub fn timestamp_candidates() -> Vec<String> {
    timestamp_candidates_at(current_unix_secs())
}

/// 年份候选（显式 Unix 秒，N9 纯确定性）
pub fn year_candidates_at(unix_secs: i64) -> Vec<String> {
    let (y, _, _, _, _, _, _) = breakdown_unix_secs(unix_secs);
    vec![format!("{y}"), format!("{y}年")]
}

/// 年份候选（V0.5+，对标主流输入法：输入"年/年份"出当前年份）
pub fn year_candidates() -> Vec<String> {
    year_candidates_at(current_unix_secs())
}

/// 中文数字：0-9 → 〇一二三四五六七八九
fn cn_digit(c: char) -> &'static str {
    match c {
        '0' => "〇",
        '1' => "一",
        '2' => "二",
        '3' => "三",
        '4' => "四",
        '5' => "五",
        '6' => "六",
        '7' => "七",
        '8' => "八",
        '9' => "九",
        _ => "",
    }
}

/// 中文数字（十以下含十）：1-31 → 一/十/十一/二十/三十一
fn cn_num(n: u32) -> String {
    const C: [&str; 11] = [
        "", "一", "二", "三", "四", "五", "六", "七", "八", "九", "十",
    ];
    if (1..=10).contains(&n) {
        return C[n as usize].to_string();
    }
    if n < 20 {
        return format!("十{}", C[(n % 10) as usize]);
    }
    if n.is_multiple_of(10) {
        return format!("{}十", C[(n / 10) as usize]);
    }
    format!("{}十{}", C[(n / 10) as usize], C[(n % 10) as usize])
}

/// 中文日期候选（显式 Unix 秒，N9 纯确定性）
pub fn datezh_candidates_at(unix_secs: i64) -> Vec<String> {
    let (y, m, d, _, _, _, _) = breakdown_unix_secs(unix_secs);
    let y1: String = y.to_string().chars().map(cn_digit).collect();
    let y2: String = y
        .to_string()
        .chars()
        .map(|c| if c == '0' { "零" } else { cn_digit(c) })
        .collect();
    vec![
        format!("{y1}年{}月{}日", cn_num(m), cn_num(d)),
        format!("{y2}年{}月{}日", cn_num(m), cn_num(d)),
    ]
}

/// 中文日期候选（P1-3，对标 rime rqzh）：
/// 二〇二六年八月三日（年份按位〇） / 二零二六年八月三日（年份用零）
pub fn datezh_candidates() -> Vec<String> {
    datezh_candidates_at(current_unix_secs())
}

/// 英文日期候选（显式 Unix 秒，N9 纯确定性）
pub fn dateen_candidates_at(unix_secs: i64) -> Vec<String> {
    let (y, m, d, _, _, _, _) = breakdown_unix_secs(unix_secs);
    const EN_M: [&str; 13] = [
        "",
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
    vec![
        format!("{} {} {}", d, EN_M[m as usize], y), // 英式：日 月 年
        format!("{} {}, {}", EN_M[m as usize], d, y), // 美式：月 日, 年
    ]
}

/// 英文日期候选（P1-3，对标 rime rqen）：
/// 英式 8 March 2026 / 美式 March 8, 2026
pub fn dateen_candidates() -> Vec<String> {
    dateen_candidates_at(current_unix_secs())
}

/// 时间候选（显式 Unix 秒，N9 纯确定性）：HH:MM / HH:MM:SS
pub fn time_candidates_at(unix_secs: i64) -> Vec<String> {
    let (_, _, _, h, m, s, _) = breakdown_unix_secs(unix_secs);
    vec![format!("{h:02}:{m:02}"), format!("{h:02}:{m:02}:{s:02}")]
}

/// 时间候选（2 格式）：HH:MM / HH:MM:SS
pub fn time_candidates() -> Vec<String> {
    time_candidates_at(current_unix_secs())
}

/// 星期候选（显式 Unix 秒，N9 纯确定性）：星期一 / 周一 / Monday
pub fn weekday_candidates_at(unix_secs: i64) -> Vec<String> {
    let (_, _, _, _, _, _, w) = breakdown_unix_secs(unix_secs);
    let cn_full = [
        "星期日",
        "星期一",
        "星期二",
        "星期三",
        "星期四",
        "星期五",
        "星期六",
    ];
    let cn_short = ["周日", "周一", "周二", "周三", "周四", "周五", "周六"];
    let en = [
        "Sunday",
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
    ];
    vec![
        cn_full[w as usize].to_string(),
        cn_short[w as usize].to_string(),
        en[w as usize].to_string(),
    ]
}

/// 星期候选（3 格式）：星期一 / 周一 / Monday
pub fn weekday_candidates() -> Vec<String> {
    weekday_candidates_at(current_unix_secs())
}

/// 农历候选（显式 Unix 秒，N9 纯确定性）：月日（含闰月标记）
pub fn lunar_candidates_at(unix_secs: i64) -> Vec<String> {
    let (y, m, d, _, _, _, _) = breakdown_unix_secs(unix_secs);
    match solar_to_lunar(y, m, d) {
        Some((lm, ld, leap)) => {
            let mut text = String::new();
            if leap {
                text.push('闰');
            }
            text.push_str(cn_lunar_month(lm));
            text.push_str(&cn_lunar_day(ld));
            vec![text]
        }
        None => Vec::new(),
    }
}

/// 农历候选：月日（含闰月标记）。闰月格式"闰六月"
pub fn lunar_candidates() -> Vec<String> {
    lunar_candidates_at(current_unix_secs())
}
fn cn_lunar_month(m: u8) -> &'static str {
    match m {
        1 => "正月",
        2 => "二月",
        3 => "三月",
        4 => "四月",
        5 => "五月",
        6 => "六月",
        7 => "七月",
        8 => "八月",
        9 => "九月",
        10 => "十月",
        11 => "冬月",
        12 => "腊月",
        _ => "",
    }
}

/// 农历日名：初一~三十
fn cn_lunar_day(d: u8) -> String {
    if d == 10 {
        return "初十".to_string();
    }
    if d == 20 {
        return "二十".to_string();
    }
    if d == 30 {
        return "三十".to_string();
    }
    let tens = d / 10;
    let ones = d % 10;
    if tens == 0 {
        return match ones {
            1 => "初一",
            2 => "初二",
            3 => "初三",
            4 => "初四",
            5 => "初五",
            6 => "初六",
            7 => "初七",
            8 => "初八",
            9 => "初九",
            _ => "",
        }
        .to_string();
    }
    let t = match tens {
        1 => "十",
        2 => "廿",
        _ => "",
    };
    let o = match ones {
        0 => "",
        1 => "一",
        2 => "二",
        3 => "三",
        4 => "四",
        5 => "五",
        6 => "六",
        7 => "七",
        8 => "八",
        9 => "九",
        _ => "",
    };
    format!("{t}{o}")
}

/// 农历数据表：1900-2100，每年一个 u32。
/// 编码：低 12 位 = 12 个月份大小（1=大月30，0=小月29，bit0=正月...），
/// 高 4 位 = 闰月月份（0=无闰月），闰月大小取当年第一个月的位。
/// 来源：公开农历算法标准数据。
const LUNAR_INFO: [u32; 201] = [
    0x04bd8, 0x04ae0, 0x0a570, 0x054d5, 0x0d260, 0x0d950, 0x16554, 0x056a0, 0x09ad0,
    0x055d2, // 1900-1909
    0x04ae0, 0x0a5b6, 0x0a4d0, 0x0d250, 0x1d255, 0x0b540, 0x0d6a0, 0x0ada2, 0x095b0,
    0x14977, // 1910-1919
    0x04970, 0x0a4b0, 0x0b4b5, 0x06a50, 0x06d40, 0x1ab54, 0x02b60, 0x09570, 0x052f2,
    0x04970, // 1920-1929
    0x06566, 0x0d4a0, 0x0ea50, 0x06e95, 0x05ad0, 0x02b60, 0x186e3, 0x092e0, 0x1c8d7,
    0x0c950, // 1930-1939
    0x0d4a0, 0x1d8a6, 0x0b550, 0x056a0, 0x1a5b4, 0x025d0, 0x092d0, 0x0d2b2, 0x0a950,
    0x0b557, // 1940-1949
    0x06ca0, 0x0b550, 0x15355, 0x04da0, 0x0a5b0, 0x14573, 0x052b0, 0x0a9a8, 0x0e950,
    0x06aa0, // 1950-1959
    0x0aea6, 0x0ab50, 0x04b60, 0x0aae4, 0x0a570, 0x05260, 0x0f263, 0x0d950, 0x05b57,
    0x056a0, // 1960-1969
    0x096d0, 0x04dd5, 0x04ad0, 0x0a4d0, 0x0d4d4, 0x0d250, 0x0d558, 0x0b540, 0x0b6a0,
    0x195a6, // 1970-1979
    0x095b0, 0x049b0, 0x0a974, 0x0a4b0, 0x0b27a, 0x06a50, 0x06d40, 0x0af46, 0x0ab60,
    0x09570, // 1980-1989
    0x04af5, 0x04970, 0x064b0, 0x074a3, 0x0ea50, 0x06b58, 0x055c0, 0x0ab60, 0x096d5,
    0x092e0, // 1990-1999
    0x0c960, 0x0d954, 0x0d4a0, 0x0da50, 0x07552, 0x056a0, 0x0abb7, 0x025d0, 0x092d0,
    0x0cab5, // 2000-2009
    0x0a950, 0x0b4a0, 0x0baa4, 0x0ad50, 0x055d9, 0x04ba0, 0x0a5b0, 0x15176, 0x052b0,
    0x0a930, // 2010-2019
    0x07954, 0x06aa0, 0x0ad50, 0x05b52, 0x04b60, 0x0a6e6, 0x0a4e0, 0x0d260, 0x0ea65,
    0x0d530, // 2020-2029
    0x05aa0, 0x076a3, 0x096d0, 0x04afb, 0x04ad0, 0x0a4d0, 0x1d0b6, 0x0d250, 0x0d520,
    0x0dd45, // 2030-2039
    0x0b5a0, 0x056d0, 0x055b2, 0x049b0, 0x0a577, 0x0a4b0, 0x0aa50, 0x1b255, 0x06d20,
    0x0ada0, // 2040-2049
    0x14b63, 0x09370, 0x049f8, 0x04970, 0x064b0, 0x168a6, 0x0ea50, 0x06b20, 0x1a6c4,
    0x0aae0, // 2050-2059
    0x092e0, 0x0d2e3, 0x0c960, 0x0d557, 0x0d4a0, 0x0da50, 0x05d55, 0x056a0, 0x0a6d0,
    0x055d4, // 2060-2069
    0x052d0, 0x0a9b8, 0x0a950, 0x0b4a0, 0x0b6a6, 0x0ad50, 0x055a0, 0x0aba4, 0x0a5b0,
    0x052b0, // 2070-2079
    0x0b273, 0x06930, 0x07337, 0x06aa0, 0x0ad50, 0x14b55, 0x04b60, 0x0a570, 0x054e4,
    0x0d160, // 2080-2089
    0x0e968, 0x0d520, 0x0daa0, 0x16aa6, 0x056d0, 0x04ae0, 0x0a9d4, 0x0a2d0, 0x0d150,
    0x0f252, // 2090-2099
    0x0d520, // 2100
];

/// 公历 → 农历（月, 日, 是否闰月）。范围 1900-2100。
pub fn solar_to_lunar(year: i32, month: u32, day: u32) -> Option<(u8, u8, bool)> {
    if !(1900..=2100).contains(&year) {
        return None;
    }
    let mut offset = 0i64;
    // 1900-01-31 是农历 1900 年正月初一
    // 先算公历距 1900-01-31 的天数
    let mut y = 1900i32;
    while y < year {
        offset += if is_leap(y) { 366 } else { 365 };
        y += 1;
    }
    for m in 1..month {
        offset += month_days(year, m) as i64;
    }
    offset += (day - 1) as i64;
    // 减去 1900-01-31 的偏移：1900-01-01 到 01-31 是 30 天
    let days_from_lunar_epoch = offset - 30;
    // 从 1900 正月初一逐月推进
    let mut remaining = days_from_lunar_epoch;
    let mut idx = 0usize;
    loop {
        let info = LUNAR_INFO[idx];
        let year_days = lunar_year_days(info);
        if remaining < year_days {
            break;
        }
        remaining -= year_days;
        idx += 1;
        if idx >= LUNAR_INFO.len() {
            return None;
        }
    }
    // 在 lunar_year 内逐月定位
    let info = LUNAR_INFO[idx];
    let leap_month = (info & 0xF) as u8; // bit0-3：闰月月份
    let leap_big = ((info >> 16) & 1) == 1; // bit16：闰月大小
    // 12 个普通月（bit15=正月 ... bit4=腊月）
    let mut months_days: Vec<(u8, u32, bool)> = Vec::new();
    for i in 0..12u8 {
        let big = ((info >> (15 - i)) & 1) == 1;
        months_days.push((i + 1, if big { 30 } else { 29 }, false));
    }
    // 插入闰月（在闰月月份之后）
    if leap_month > 0 {
        let mut inserted = Vec::new();
        for (mm, days, is_leap) in months_days {
            inserted.push((mm, days, is_leap));
            if mm == leap_month {
                inserted.push((leap_month, if leap_big { 30 } else { 29 }, true));
            }
        }
        months_days = inserted;
    }
    for (mm, days, lp) in months_days {
        if remaining < days as i64 {
            return Some((mm, (remaining + 1) as u8, lp));
        }
        remaining -= days as i64;
    }
    // 超出（理论上不会到）
    None
}

/// 农历某年总天数（普通月 12 + 闰月）
fn lunar_year_days(info: u32) -> i64 {
    let mut days = 0i64;
    for i in 0..12u8 {
        let big = ((info >> (15 - i)) & 1) == 1;
        days += if big { 30 } else { 29 };
    }
    let leap_month = (info & 0xF) as u8;
    if leap_month > 0 {
        let leap_big = ((info >> 16) & 1) == 1;
        days += if leap_big { 30 } else { 29 };
    }
    days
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

//! 只读英文词典（中英混输与英文强前缀准入判据）。
//!
//! 词表：google-10000-english（约 1 万高频英文词，按频次降序）；
//! 显示形式沿用原静态表（AI / GitHub 等保持原文写法）。
//! 编译期 `include_str!` 进二进制，首次查询惰性解析并缓存；全部对外方法严格只读（H2）。

use std::sync::OnceLock;

/// 每行格式：`code<TAB>display<TAB>rank`（rank 越小越常用）。
static WORDS_RAW: &str = include_str!("../../../resources/english_words.txt");

static WORDS: OnceLock<Vec<(String, String, u32)>> = OnceLock::new();

fn words() -> &'static Vec<(String, String, u32)> {
    WORDS.get_or_init(|| {
        WORDS_RAW
            .lines()
            .filter_map(|line| {
                let mut it = line.split('\t');
                let code = it.next()?.trim();
                if code.is_empty() {
                    return None;
                }
                let display = it.next().unwrap_or(code).trim();
                let rank: u32 = it.next().and_then(|s| s.parse().ok()).unwrap_or(99_999);
                Some((code.to_string(), display.to_string(), rank))
            })
            .collect()
    })
}

/// 英文前缀查询：精确匹配置首，其余按频次降序，最多 8 个。
/// 空前缀 / 无匹配返回空。
pub fn query(prefix: &str) -> Vec<String> {
    let p = prefix.to_lowercase();
    if p.is_empty() {
        return Vec::new();
    }
    let mut exact: Option<&str> = None;
    let mut hits: Vec<(&str, u32)> = Vec::new();
    for (code, display, rank) in words() {
        if code == &p {
            exact = Some(display.as_str());
        } else if code.starts_with(&p) {
            hits.push((display.as_str(), *rank));
        }
    }
    hits.sort_by_key(|(_, rank)| *rank);
    let mut out: Vec<String> = Vec::with_capacity(8);
    if let Some(e) = exact {
        out.push(e.to_string());
    }
    for (d, _) in hits {
        if out.len() >= 8 {
            break;
        }
        out.push(d.to_string());
    }
    out
}

/// 纯整数比例英文强前缀判定：输入是否为某常用英文词（`rank <= max_rank`）的严格前缀，
/// 且覆盖率满足 `len(input) * min_den >= len(word) * min_num`（`min_den == 0` 恒返回 `false`）。
pub fn is_strong_prefix_ratio(input: &str, min_num: usize, min_den: usize, max_rank: u32) -> bool {
    if input.is_empty() || !input.is_ascii() || min_den == 0 {
        return false;
    }
    let p = input.to_ascii_lowercase();
    let p_len = p.len();
    words().iter().any(|(code, _, rank)| {
        *rank <= max_rank
            && code.len() > p_len
            && code.starts_with(&p)
            && p_len.saturating_mul(min_den) >= code.len().saturating_mul(min_num)
    })
}

/// 浮点比例兼容封装（供旧调用方过渡使用）。
pub fn is_strong_prefix(input: &str, min_ratio: f64, max_rank: u32) -> bool {
    if input.is_empty() || !input.is_ascii() {
        return false;
    }
    let p = input.to_ascii_lowercase();
    let p_len = p.len();
    words().iter().any(|(code, _, rank)| {
        *rank <= max_rank
            && code.len() > p_len
            && code.starts_with(&p)
            && (p_len as f64 / code.len() as f64) >= min_ratio
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_and_strong_prefix_ratio_match_legacy() {
        let r = query("hel");
        assert!(r.iter().any(|w| w == "hello"));
        assert!(query("ai").iter().any(|w| w == "AI"));
        assert!(query("a").len() <= 8);
        assert!(query("").is_empty());

        for s in [
            "releas", "succe", "succes", "funct", "pyth", "syst", "handl", "avail",
        ] {
            assert!(is_strong_prefix_ratio(s, 1, 2, 5000));
            assert_eq!(
                is_strong_prefix_ratio(s, 1, 2, 5000),
                is_strong_prefix(s, 0.5, 5000)
            );
        }
        for s in ["", "avai", "python", "depl", "deepm", "nimzai", "zhrmghg"] {
            assert!(!is_strong_prefix_ratio(s, 1, 2, 5000));
        }
    }
}

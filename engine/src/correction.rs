/// 智能纠错模块 — 键盘相邻键位容错（V0.2.10）
///
/// 快速打字时误触相邻键（logn→long→龙、nihap→nihao→你好）。
/// 与模糊音（fuzzy.rs，发音相近）不同，这里是**键位相邻**（手指误触层面）。
///
/// 两类变体：
///   1. 单键替换：任一位字符 → 相邻键（覆盖误触）
///   2. 相邻交换：任两位相邻字符互换（覆盖打字顺序错，logn→long 即 n/g 交换）
use std::collections::HashMap;
use std::sync::OnceLock;

/// QWERTY 键盘相邻键映射（每行相邻 + 上下行斜邻）
fn build_nearby_map() -> HashMap<char, Vec<char>> {
    // 三行键位
    let row1 = ['q', 'w', 'e', 'r', 't', 'y', 'u', 'i', 'o', 'p'];
    let row2 = ['a', 's', 'd', 'f', 'g', 'h', 'j', 'k', 'l'];
    let row3 = ['z', 'x', 'c', 'v', 'b', 'n', 'm'];

    let mut map: HashMap<char, Vec<char>> = HashMap::new();

    // 同行左右相邻
    for row in [row1.as_slice(), row2.as_slice(), row3.as_slice()] {
        for i in 0..row.len() {
            let ch = row[i];
            let entry = map.entry(ch).or_default();
            if i > 0 {
                entry.push(row[i - 1]);
            }
            if i + 1 < row.len() {
                entry.push(row[i + 1]);
            }
        }
    }

    // 上下行斜邻：上一行键与下一行键的关系
    // row2 键的正上方 + 左上/右上（row1），正下方 + 左下/右下（row3）
    let upper_of_row2 = ['q', 'w', 'e', 'r', 't', 'y', 'u', 'i', 'o', 'p'];
    let lower_of_row2 = ['z', 'x', 'c', 'v', 'b', 'n', 'm'];
    // row2[i] 上方是 row1[i] 和 row1[i+1]（斜邻）
    for i in 0..row2.len() {
        let ch = row2[i];
        let entry = map.entry(ch).or_default();
        // 上方：row1[i]、row1[i+1]（若存在）
        if i < upper_of_row2.len() {
            entry.push(upper_of_row2[i]);
        }
        if i + 1 < upper_of_row2.len() {
            entry.push(upper_of_row2[i + 1]);
        }
        // 下方：row3[i-1]、row3[i]（若存在）
        if i > 0 && i - 1 < lower_of_row2.len() {
            entry.push(lower_of_row2[i - 1]);
        }
        if i < lower_of_row2.len() {
            entry.push(lower_of_row2[i]);
        }
    }
    // row1 键的下方是 row2（正下 + 斜下）
    for i in 0..row1.len() {
        let ch = row1[i];
        let entry = map.entry(ch).or_default();
        if i < row2.len() {
            entry.push(row2[i]);
        }
        if i > 0 && i - 1 < row2.len() {
            entry.push(row2[i - 1]);
        }
    }
    // row3 键的上方是 row2（正上 + 斜上）
    for i in 0..row3.len() {
        let ch = row3[i];
        let entry = map.entry(ch).or_default();
        // row3[i] 上方是 row2[i] 和 row2[i+1]
        if i < row2.len() {
            entry.push(row2[i]);
        }
        if i + 1 < row2.len() {
            entry.push(row2[i + 1]);
        }
    }

    // 去重 + 排序（确定性输出）
    for entry in map.values_mut() {
        entry.sort_unstable();
        entry.dedup();
    }
    map
}

/// 获取相邻键映射（惰性构建）
pub fn nearby_map() -> &'static HashMap<char, Vec<char>> {
    static MAP: OnceLock<HashMap<char, Vec<char>>> = OnceLock::new();
    MAP.get_or_init(build_nearby_map)
}

/// 查询单个键的相邻键
pub fn nearby_keys(ch: char) -> Vec<char> {
    nearby_map().get(&ch).cloned().unwrap_or_default()
}

/// 最大变体数（防膨胀）
const MAX_VARIANTS: usize = 24;

/// 计算输入串中非法音节边界窗口 `[err_start, err_end)`：
/// 先从左贪心跳过合法音节前缀，再从右跳过可完整切分的合法后缀，
/// 使纠错变体优先集中在断节/错键区域（消除词尾错键如 `jiucup→jiucuo` 被 `MAX_VARIANTS` 从左截断）。
fn illegal_boundary_window(input: &str) -> (usize, usize) {
    let n = input.len();
    if n == 0 || !input.is_ascii() {
        return (0, n);
    }
    if crate::pinyin::is_complete_pinyin(input) {
        return (0, n);
    }
    // 1. 左端最长可贪心切分的合法音节前缀
    let mut prefix_ok = 0usize;
    let mut rest = input;
    while !rest.is_empty() {
        if let Some((syl, tail)) = crate::pinyin::split_first_syllable(rest) {
            prefix_ok += syl.len();
            rest = tail;
        } else {
            break;
        }
    }
    // 2. 右端最长可完整切分的合法音节后缀（仅当存在明显合法后缀如 zhpng+guo 时收缩右界）
    let mut err_end = n;
    for split in (prefix_ok.max(1)..n).rev() {
        let suffix = &input[split..];
        if suffix.len() >= 2 && crate::pinyin::is_complete_pinyin(suffix) {
            err_end = split + 1;
        }
    }
    // 窗口向左扩 1 字节，覆盖错键落入前一个合法音节尾部的情形（如 jiucup 在 jiu|cup 边界）
    let err_start = prefix_ok.saturating_sub(1).min(n);
    let err_end = err_end.max(err_start.saturating_add(1)).min(n);
    (err_start, err_end)
}

/// 生成优先位置序列：非法音节边界窗口 `[err_start, err_end)` 内位置优先（靠右错尾优先），其余位置随后。
fn prioritized_positions(n: usize, err_start: usize, err_end: usize) -> Vec<usize> {
    let mut pos = Vec::with_capacity(n);
    // 窗口内从右到左：快速打字词尾手滑最高频（jiucup/nihap/shurufs/pengyoi）
    for i in (err_start..err_end.min(n)).rev() {
        pos.push(i);
    }
    for i in 0..err_start.min(n) {
        pos.push(i);
    }
    for i in err_end.min(n)..n {
        pos.push(i);
    }
    pos
}

/// 生成纠错变体（P1-A3 升级）：
/// 1. 优先产出能完整切分为合法拼音（`is_complete_pinyin`）的变体，杜绝无效乱码耗尽 `MAX_VARIANTS=24` 截断词尾错键；
/// 2. 按非法音节边界窗口优先生成相邻交换与单键邻键替换（`jiucup→jiucuo` 必中）；
/// 3. 若仍有剩余配额，再补非完整变体保持向后兼容。
pub fn correction_variants(input: &str) -> Vec<String> {
    if input.len() < 3 {
        return Vec::new();
    }
    let chars: Vec<char> = input.chars().collect();
    let n = chars.len();
    let (err_start, err_end) = illegal_boundary_window(input);
    let prio_pos = prioritized_positions(n, err_start, err_end);
    let prio_swaps: Vec<usize> = {
        let mut s = Vec::with_capacity(n.saturating_sub(1));
        for i in err_start..err_end.min(n.saturating_sub(1)) {
            s.push(i);
        }
        for i in 0..n.saturating_sub(1) {
            if !s.contains(&i) {
                s.push(i);
            }
        }
        s
    };

    let mut variants: Vec<String> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut fallback: Vec<String> = Vec::new();

    // 1. 相邻交换（错误边界窗口优先；合法完整拼音进主表，其余暂存 fallback）
    for &i in &prio_swaps {
        if i + 1 >= n {
            continue;
        }
        let mut v: String = chars[..i].iter().collect();
        v.push(chars[i + 1]);
        v.push(chars[i]);
        v.extend(chars[i + 2..].iter());
        if v != input && seen.insert(v.clone()) {
            if crate::pinyin::is_complete_pinyin(&v) {
                variants.push(v);
                if variants.len() >= MAX_VARIANTS {
                    return variants;
                }
            } else if fallback.len() < MAX_VARIANTS {
                fallback.push(v);
            }
        }
    }

    // 2. 单键邻键替换（非法音节边界优先，保证词尾错键如 jiucup→jiucuo 永不被截断）
    for &idx in &prio_pos {
        let ch = chars[idx];
        for near in nearby_keys(ch) {
            let mut v = String::with_capacity(input.len());
            for &c in &chars[..idx] {
                v.push(c);
            }
            v.push(near);
            for &c in &chars[idx + 1..] {
                v.push(c);
            }
            if v != input && seen.insert(v.clone()) {
                if crate::pinyin::is_complete_pinyin(&v) {
                    variants.push(v);
                    if variants.len() >= MAX_VARIANTS {
                        return variants;
                    }
                } else if fallback.len() < MAX_VARIANTS {
                    fallback.push(v);
                }
            }
        }
    }

    // 3. 剩余配额补入非完整变体（兼容诊断与非完整前缀场景）
    for v in fallback {
        if variants.len() >= MAX_VARIANTS {
            break;
        }
        variants.push(v);
    }

    variants
}

/// 2 字母高频手滑误触白名单（P1-A3）：
/// 仅收录高频虚词/代词在 QWERTY 上极高发、无英文冲突的邻键误触，
/// 返回 `(规范拼音, 目标单字)`，供查询层在不抢占精确简拼首位的前提下保活于首屏。
pub fn two_letter_typo_variants(input: &str) -> &'static [(&'static str, &'static str)] {
    match input {
        "lr" | "lw" => &[("le", "了")],
        "dr" | "dw" => &[("de", "的")],
        "wp" => &[("wo", "我")],
        _ => &[],
    }
}

/// 是否需要纠错（快速预判：长度 >= 3 且含可替换字符）
pub fn may_need_correction(input: &str) -> bool {
    if input.len() < 3 {
        return false;
    }
    // 只要长度足够就尝试（避免复杂预判）；空串/纯符号不处理
    input.chars().all(|c| c.is_ascii_alphabetic())
}

// ─────────────────────────────────────────────────────────────
// V0.3.x 拼写纠错（对标 rime-ice speller algebra 的 derive 规则）
// 雾凇的"自动纠错"是拼音拼写错误纠正（非按键相邻）：
//   - zh/ch/sh 声母错位：hzi→zhi、zih→zhi
//   - 韵母写反：wia→wai、wie→wei、jei→jie、oa→ao、uo→ou
//   - 后鼻音错位：ang→nag/agn、eng→neg/egn、ing→nig/ign、ong→nog/ogn
//   - 复合韵母错位：iao→ioa/oia、ui↔iu、iang→aing/inag、ua→au、uai→aui、
//     uan→aun、ue→eu、uang→aung/uagn/unag/augn、iong→inog/oing/iogn/oign
//   - 其他：do→dou/dong、lon→long、ten→teng、lng→lang/leng/ling/long
// 这些模式是拼音特有的，对英文单词天然不匹配（hello 不产生任何变体）——
// 因此不受 is_full_pinyin 限制（与按键纠错不同）。
// ─────────────────────────────────────────────────────────────

/// 后缀替换规则：(前缀末字符类, 错误后缀, 正确后缀)
/// 输入以错误后缀结尾且前缀末字符在类中 → 错误后缀替换为正确后缀。
/// 例：("wia") → 末字符 w ∈ [wghk]，ia→ai → "wai"
const SUFFIX_RULES: &[(&str, &str, &str)] = &[
    ("wghktzcs", "ia", "ai"), // wia → wai, tia → tai, zia → zai 等（排除 b/d/p/m/n 避免误伤 bian/dian/pian/mian/nian 混拼）
    ("wfghkz", "ie", "ei"),   // wie → wei
    ("jqx", "ei", "ie"),      // jei → jie
    ("rtypsdghklzcbnm", "oa", "ao"),
    ("ypfm", "uo", "ou"),
    ("wrtypsdfghklzcbnm", "nag", "ang"),
    ("wrtypsdfghklzcbnm", "agn", "ang"),
    ("wrtpsdfghklzcbnm", "neg", "eng"),
    ("wrtpsdfghklzcbnm", "egn", "eng"),
    ("qtypdjlxbnm", "nig", "ing"),
    ("qtypdjlxbnm", "ign", "ing"),
    ("rtysdghklzcn", "nog", "ong"),
    ("rtysdghklzcn", "ogn", "ong"),
    ("qtpdjlxbnm", "ioa", "iao"),
    ("qtpdjlxbnm", "oia", "iao"),
    ("rtsghkzc", "iu", "ui"), // dui 类（对）
    ("qjlxnm", "ui", "iu"),   // qiu 类（求）
    ("qjlxn", "aing", "iang"),
    ("qjlxn", "inag", "iang"),
    ("ghkshzh", "au", "ua"), // g/k/h/zh/sh 后
    ("ghkshzh", "aui", "uai"),
    ("qrtysdghjklzxcn", "aun", "uan"),
    ("nlyjqx", "eu", "ue"),
    ("ghkshzh", "aung", "uang"),
    ("ghkshzh", "uagn", "uang"),
    ("ghkshzh", "unag", "uang"),
    ("ghkshzh", "augn", "uang"),
    ("jqx", "inog", "iong"),
    ("jqx", "oing", "iong"),
    ("jqx", "iogn", "iong"),
    ("jqx", "oign", "iong"),
];

/// 拼写纠错变体（对标 rime derive 规则，拼音特有模式）
pub fn spelling_variants(input: &str) -> Vec<String> {
    if input.len() < 2 || input.len() > 6 {
        return Vec::new();
    }
    let b = input.as_bytes();
    let n = b.len();
    if !b.iter().all(|c| c.is_ascii_alphabetic()) {
        return Vec::new();
    }
    let mut out: Vec<String> = Vec::new();
    let mut push = |v: String| {
        if v != input && !out.contains(&v) {
            out.push(v);
        }
    };

    // ── zh/ch/sh 声母错位 ──
    // hzi → zhi / hci → chi / hsi → shi（h 误置于声母前）
    for i in 0..n.saturating_sub(2) {
        if b[i] == b'h' && matches!(b[i + 1], b'z' | b'c' | b's') {
            let mut v = String::with_capacity(n);
            v.push_str(&input[..i]);
            v.push(b[i + 1] as char);
            v.push('h');
            v.push_str(&input[i + 2..]);
            push(v);
        }
    }
    // zih → zhi / cih → chi / sih → shi（h 误置于末尾）
    for i in 0..n.saturating_sub(2) {
        if matches!(b[i], b'z' | b'c' | b's') && b[i + 1] == b'i' && b[i + 2] == b'h' {
            let mut v = String::with_capacity(n);
            v.push_str(&input[..i + 1]);
            v.push('h');
            v.push('i');
            v.push_str(&input[i + 3..]);
            push(v);
        }
    }

    // ── 后缀替换规则 ──
    for (cls, err, corr) in SUFFIX_RULES {
        if input.ends_with(err) {
            let prefix = &input[..n - err.len()];
            if let Some(&last) = prefix.as_bytes().last()
                && cls.as_bytes().contains(&last)
            {
                let mut v = String::with_capacity(n + corr.len() - err.len());
                v.push_str(prefix);
                v.push_str(corr);
                push(v);
            }
        }
    }

    // ── 单音节尾韵特殊规则 ──
    // do → dou / dong（rtsdghkzc + o 结尾，可能是 ou/ong 的简写）
    if n >= 2 && b[n - 1] == b'o' {
        let prefix = &input[..n - 1];
        if let Some(&last) = prefix.as_bytes().last()
            && b"rtsdghkzc".contains(&last)
        {
            push(format!("{prefix}ou"));
            push(format!("{prefix}ong"));
        }
    }
    // lon → long（on 结尾补 g）
    if n >= 3 && input.ends_with("on") && !input.ends_with("ong") {
        push(format!("{input}g"));
    }
    // ten → teng / len → leng（t/l + en 结尾补 g）
    if n >= 3 && input.ends_with("en") && !input.ends_with("eng") {
        let prefix = &input[..n - 2];
        if let Some(&last) = prefix.as_bytes().last()
            && b"tl".contains(&last)
        {
            push(format!("{input}g"));
        }
    }
    // lng → lang/leng/ling/long（[声母]+ng，缺中间韵母）
    if n == 3 && input.ends_with("ng") {
        let first = b[0];
        if b"qwrtypsdfghjklzxcbnm".contains(&first) {
            for v in *b"aeio" {
                push(format!("{}{}{}", first as char, v as char, "ng"));
            }
        }
    }

    out
}

// ─────────────────────────────────────────────────────────────
// V0.4.4 多打字母容错（删除变体）
// 用户快速打字时多打了一个键 → 删除一位即可恢复正确拼音。
// 例：weom → wom（删除 e）、zhongg → zhong（删除 g）、womn → wom
// 删除后仍为合法拼音前缀的变体保留；输入必须 ≥ 3 字符避免误伤。
// is_full_pinyin=false 时也可触发（weom 不是完整拼音但需纠错），
// 由 query 层候选不足 + correction_enabled 门控。
// ─────────────────────────────────────────────────────────────

/// 生成删除一个字符的拼音变体（多打字母容错）。
/// 按非法音节边界窗口与重复连打字符优先排序，保留长度 ≥ 2 且全为 ASCII 字母的变体。
pub fn deletion_variants(input: &str) -> Vec<String> {
    if input.len() < 3 {
        return Vec::new();
    }
    let b = input.as_bytes();
    if !b.iter().all(|c| c.is_ascii_alphabetic()) {
        return Vec::new();
    }
    let n = b.len();
    let (err_start, err_end) = illegal_boundary_window(input);
    let mut order: Vec<usize> = Vec::with_capacity(n);
    // 1. 相邻重复字符优先（zhongguoo / zhinengg / keyyi 等多打一键）
    for i in (1..n).rev() {
        if b[i] == b[i - 1] && !order.contains(&i) {
            order.push(i);
        }
    }
    // 2. 非法音节边界窗口内位置优先，随后其余位置
    for i in prioritized_positions(n, err_start, err_end) {
        if !order.contains(&i) {
            order.push(i);
        }
    }
    let mut out: Vec<String> = Vec::new();
    for i in order {
        let variant: String = b[..i]
            .iter()
            .chain(b[i + 1..].iter())
            .map(|&c| c as char)
            .collect();
        if variant.len() >= 2 && !out.contains(&variant) && variant != input {
            out.push(variant);
        }
    }
    out
}

// ─────────────────────────────────────────────────────────────
// V0.5.x 漏打字母容错（插入变体）
// 少打一个字母 → 插入一位即可恢复正确拼音。
// 例：meiganxi → meiguanxi（没关系，gan 漏了 u）
// 插入后必须能完整切分为合法拼音才保留（英文词如 hello 插字母几乎不可能全切完，
// 天然被挡掉）。变体数上限 24，防候选膨胀。
// ─────────────────────────────────────────────────────────────

/// 插入变体上限（防膨胀；热路径每次按键最多算这么多）
const MAX_INSERT_VARIANTS: usize = 24;

/// 生成插入一个字母的拼音变体（漏打字母容错）。
/// 保留条件：插入后能完整切分，且首音节与原串一致（噪声被挡掉大半）。
pub fn insertion_variants(input: &str) -> Vec<String> {
    // 太短误伤高；太长是整句输入，插入变体没有意义且代价高
    if input.len() < 3 || input.len() > 12 {
        return Vec::new();
    }
    let b = input.as_bytes();
    if !b.iter().all(|c| c.is_ascii_alphabetic()) {
        return Vec::new();
    }
    let n = b.len();
    // 首音节是锚：插入点落在首音节内部会把它改成另一个音节（meiganxi 插 a → maeiganxi），
    // 只有落在 >= orig_first.len()（与在 orig_first 内部重复相同字母等价于插在边界）才可能保持首音节一致。
    let orig_first = crate::pinyin::split_first_syllable(input)
        .map(|(s, _)| s)
        .unwrap_or("");
    let start_i = orig_first.len();
    let mut out: Vec<String> = Vec::new();
    let mut buf = [0u8; 16];
    for i in start_i..=n {
        buf[..i].copy_from_slice(&b[..i]);
        buf[i + 1..n + 1].copy_from_slice(&b[i..]);
        for letter in b'a'..=b'z' {
            buf[i] = letter;
            let Ok(cand) = std::str::from_utf8(&buf[..n + 1]) else {
                continue;
            };
            if !crate::pinyin::is_complete_pinyin(cand) {
                continue;
            }
            if !orig_first.is_empty() {
                let same_first = crate::pinyin::split_first_syllable(cand)
                    .map(|(f, _)| f)
                    .is_some_and(|f| f == orig_first);
                if !same_first {
                    continue;
                }
            }
            if !out.iter().any(|existing| existing == cand) {
                out.push(cand.to_string());
                if out.len() >= MAX_INSERT_VARIANTS {
                    return out;
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_nearby_keys() {
        // l 相邻：k、o、p（同行）+ 上方 o/p（row1）
        let l_near = nearby_keys('l');
        assert!(l_near.contains(&'k'), "l 相邻应含 k, got {l_near:?}");
        // o 相邻：i、p
        let o_near = nearby_keys('o');
        assert!(
            o_near.contains(&'i') && o_near.contains(&'p'),
            "o 相邻应含 i,p, got {o_near:?}"
        );
        // n 相邻：b、m（同行）+ 上方 h/j（row2）
        let n_near = nearby_keys('n');
        assert!(
            n_near.contains(&'b') && n_near.contains(&'m'),
            "n 相邻应含 b,m, got {n_near:?}"
        );
        assert!(
            n_near.contains(&'h'),
            "n 上方应含 h（斜邻）, got {n_near:?}"
        );
    }

    #[test]
    fn test_correction_swap_logn_to_long() {
        // logn → 相邻交换 n/g → long
        let variants = correction_variants("logn");
        assert!(
            variants.iter().any(|v| v == "long"),
            "logn 应生成 long 变体, got {variants:?}"
        );
    }

    #[test]
    fn test_correction_replace_nihap_to_nihao() {
        // nihap → p 误触（o 相邻）→ nihao
        let variants = correction_variants("nihap");
        assert!(
            variants.iter().any(|v| v == "nihao"),
            "nihap 应生成 nihao 变体, got {variants:?}"
        );
    }

    #[test]
    fn test_correction_tail_key_not_truncated_jiucup() {
        // P1-A3：词尾错键不得被 MAX_VARIANTS=24 从左截断
        for (typo, expected) in [
            ("jiucup", "jiucuo"),
            ("shurufs", "shurufa"),
            ("mingtisn", "mingtian"),
            ("pengyoi", "pengyou"),
            ("diannso", "diannao"),
            ("zhpngguo", "zhongguo"),
        ] {
            let variants = correction_variants(typo);
            assert!(
                variants.iter().any(|v| v == expected),
                "{typo} 应生成 {expected}, got {variants:?}"
            );
        }
    }

    #[test]
    fn test_spelling_tia_to_tai_and_two_letter_whitelist() {
        let v = spelling_variants("tia");
        assert!(v.iter().any(|s| s == "tai"), "tia 应纠为 tai, got {v:?}");
        assert_eq!(two_letter_typo_variants("lr"), &[("le", "了")]);
        assert_eq!(two_letter_typo_variants("dr"), &[("de", "的")]);
        assert_eq!(two_letter_typo_variants("wp"), &[("wo", "我")]);
        assert!(two_letter_typo_variants("ni").is_empty());
    }

    #[test]
    fn test_correction_short_input_no_variants() {
        // 短输入不纠错（误伤率高）
        assert!(correction_variants("ni").is_empty());
    }

    #[test]
    fn test_correction_no_duplicate() {
        let variants = correction_variants("nihao");
        let mut dedup = variants.clone();
        dedup.sort();
        dedup.dedup();
        assert_eq!(variants.len(), dedup.len(), "不应有重复变体");
    }

    #[test]
    fn test_may_need_correction() {
        assert!(may_need_correction("logn"));
        assert!(may_need_correction("nihap"));
        assert!(!may_need_correction("ni"));
        assert!(!may_need_correction(""));
    }

    // ── V0.3.x 拼写纠错（对标 rime-ice derive 规则）──

    #[test]
    fn test_spelling_wia_to_wai() {
        let v = spelling_variants("wia");
        assert!(v.iter().any(|s| s == "wai"), "wia 应纠为 wai, got {v:?}");
    }

    #[test]
    fn test_spelling_hzi_to_zhi() {
        let v = spelling_variants("hzi");
        assert!(v.iter().any(|s| s == "zhi"), "hzi 应纠为 zhi, got {v:?}");
    }

    #[test]
    fn test_spelling_zih_to_zhi() {
        let v = spelling_variants("zih");
        assert!(v.iter().any(|s| s == "zhi"), "zih 应纠为 zhi, got {v:?}");
    }

    #[test]
    fn test_spelling_lng_variants() {
        let v = spelling_variants("lng");
        for expected in ["lang", "leng", "ling", "long"] {
            assert!(
                v.iter().any(|s| s == expected),
                "lng 应含 {expected}, got {v:?}"
            );
        }
    }

    #[test]
    fn test_spelling_do_variants() {
        let v = spelling_variants("do");
        assert!(
            v.iter().any(|s| s == "dou") && v.iter().any(|s| s == "dong"),
            "do 应纠为 dou/dong, got {v:?}"
        );
    }

    #[test]
    fn test_spelling_ten_to_teng() {
        let v = spelling_variants("ten");
        assert!(v.iter().any(|s| s == "teng"), "ten 应纠为 teng, got {v:?}");
    }

    #[test]
    fn test_spelling_agn_to_ang() {
        let v = spelling_variants("zagn");
        assert!(v.iter().any(|s| s == "zang"), "zagn 应纠为 zang, got {v:?}");
    }

    #[test]
    fn test_spelling_english_safe() {
        // 英文单词不产生拼写变体（模式是拼音特有的）
        assert!(spelling_variants("hello").is_empty());
        assert!(spelling_variants("world").is_empty());
        assert!(spelling_variants("welcome").is_empty());
    }

    // ── V0.4.4 多打字母容错（删除变体）──

    #[test]
    fn test_deletion_weom_to_wom() {
        let v = deletion_variants("weom");
        assert!(
            v.iter().any(|s| s == "wom"),
            "weom 应含删除变体 wom, got {v:?}"
        );
        // 4 个字符 → 4 个变体
        assert_eq!(v.len(), 4, "weom 应产生 4 个删除变体");
    }

    #[test]
    fn test_deletion_too_short() {
        // 2 字符不生成变体（误伤高）
        assert!(deletion_variants("wo").is_empty());
    }

    #[test]
    fn test_deletion_zhongg_to_zhong() {
        let v = deletion_variants("zhongg");
        assert!(
            v.iter().any(|s| s == "zhong"),
            "zhongg 应含删除变体 zhong, got {v:?}"
        );
    }

    // ── V0.5.x 漏打字母容错（插入变体）──

    #[test]
    fn test_insertion_meiganxi_to_meiguanxi() {
        // 没关系：gan 漏打 u → guan
        let v = insertion_variants("meiganxi");
        assert!(
            v.iter().any(|s| s == "meiguanxi"),
            "meiganxi 应含 meiguanxi, got {v:?}"
        );
        assert!(v.len() <= MAX_INSERT_VARIANTS);
        assert!(
            v.iter().all(|s| crate::pinyin::is_complete_pinyin(s)),
            "插入变体必须能完整切分, got {v:?}"
        );
    }

    #[test]
    fn test_insertion_bounds() {
        // 短串不纠（误伤高）
        assert!(insertion_variants("ni").is_empty());
        // 超长不纠（整句输入，代价高）
        assert!(insertion_variants("zhonghuarenmingongheguo").is_empty());
        // 非字母不纠
        assert!(insertion_variants("ni3hao").is_empty());
    }

    #[test]
    fn test_insertion_variants_matches_naive_reference() {
        fn naive(input: &str) -> Vec<String> {
            if input.len() < 3
                || input.len() > 12
                || !input.bytes().all(|c| c.is_ascii_alphabetic())
            {
                return Vec::new();
            }
            let b = input.as_bytes();
            let orig_first = crate::pinyin::split_first_syllable(input)
                .map(|(s, _)| s)
                .unwrap_or("");
            let mut out = Vec::new();
            for i in 0..=b.len() {
                for letter in b'a'..=b'z' {
                    let mut v = Vec::with_capacity(b.len() + 1);
                    v.extend_from_slice(&b[..i]);
                    v.push(letter);
                    v.extend_from_slice(&b[i..]);
                    let s = String::from_utf8(v).unwrap();
                    if !crate::pinyin::is_complete_pinyin(&s) {
                        continue;
                    }
                    if !orig_first.is_empty()
                        && crate::pinyin::split_first_syllable(&s).map(|(f, _)| f)
                            != Some(orig_first)
                    {
                        continue;
                    }
                    if !out.contains(&s) {
                        out.push(s);
                        if out.len() >= MAX_INSERT_VARIANTS {
                            return out;
                        }
                    }
                }
            }
            out
        }

        for sample in [
            "meiganxi",
            "shenm",
            "guor",
            "zhongguor",
            "zhegeweomende",
            "anli",
        ] {
            let mut got = insertion_variants(sample);
            let mut exp = naive(sample);
            got.sort();
            exp.sort();
            assert_eq!(got, exp, "insertion_variants parity mismatch on {sample}");
        }
    }
}

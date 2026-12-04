//! 双拼模块 — 多方案支持（P2-7，对标 rime double_pinyin_*）
//!
//! 双拼：一个汉字 = 声母键 + 韵母键（共两键）。
//! 方案：微软 mspy（默认）/ 小鹤 flypy / 搜狗 sogou / 自然码 zrm。
//! 紫光 ziguang / 拼音加加 jiajia 差异极小，映射到 mspy 表。
//! 智能ABC 结构特殊（ch→c/sh→s 与单声母冲突），暂不提供。
//!
//! 键位权威来源（2026-10 校正）：微软 = 搜狗 = 自然码布局微调 ing→`;`、ü→Y；
//! 四张表中仅小鹤与 RIME double_pinyin_flypy 逐条一致，其余曾按搜狗式布局误置。
//!
//! 方案数据：声母 zh/ch/sh 的键 + 韵母→键 + 键→韵母（一键可多韵母，decode 返回全部可能）。

/// 单字母声母集合
const SINGLE_SHENGMU: &str = "bpmfdtnlgkhjqxrzcsyw";

/// 双拼方案定义
pub struct Scheme {
    /// 方案 ID（配置用）：mspy/flypy/sogou/zrm
    pub id: &'static str,
    /// 声母 zh/ch/sh → 键
    pub shengmu: &'static [(&'static str, char)],
    /// 韵母 → 键（正向：全拼→双拼）
    pub yunmu_to_key: &'static [(&'static str, char)],
    /// 键 → 韵母列表（反向，一键可多韵母）
    pub key_to_yunmu: &'static [(char, &'static [&'static str])],
}

/// 声母表（zh/ch/sh 映射，微软系通用；智能ABC 除外——未提供）
const SM_MS: &[(&str, char)] = &[("zh", 'v'), ("ch", 'i'), ("sh", 'u')];

// ── 微软 / 搜狗双拼（mspy / sogou，二者键位完全相同）──
/// 权威键位：自然码布局微调 ing→`;`、ü(v)→Y。
/// 参考 RIME double_pinyin_mspy 与方案对比资料（微软=搜狗）。
const MS_Y2K: &[(&str, char)] = &[
    ("a", 'a'),
    ("ai", 'l'),
    ("an", 'j'),
    ("ang", 'h'),
    ("ao", 'k'),
    ("e", 'e'),
    ("ei", 'z'),
    ("en", 'f'),
    ("eng", 'g'),
    ("er", 'r'),
    ("i", 'i'),
    ("ia", 'w'),
    ("ian", 'm'),
    ("iang", 'd'),
    ("iao", 'c'),
    ("ie", 'x'),
    ("in", 'n'),
    ("ing", ';'),
    ("iong", 's'),
    ("iu", 'q'),
    ("o", 'o'),
    ("ong", 's'),
    ("ou", 'b'),
    ("u", 'u'),
    ("ua", 'w'),
    ("uai", 'y'),
    ("uan", 'r'),
    ("uang", 'd'),
    ("ue", 't'),
    ("ui", 'v'),
    ("un", 'p'),
    ("uo", 'o'),
    ("v", 'y'),
    ("ve", 't'),
];
/// 微软的 `v` 键兼作 üe（`lv` → lve）；搜狗不兼 üe，但两者共用这张表——
/// 多出的别名只让搜狗也能打 `lv`，不会让正确码失效。
const MS_K2Y: &[(char, &[&str])] = &[
    ('a', &["a"]),
    ('b', &["ou"]),
    ('c', &["iao"]),
    ('d', &["iang", "uang"]),
    ('e', &["e"]),
    ('f', &["en"]),
    ('g', &["eng"]),
    ('h', &["ang"]),
    ('i', &["i"]),
    ('j', &["an"]),
    ('k', &["ao"]),
    ('l', &["ai"]),
    ('m', &["ian"]),
    ('n', &["in"]),
    ('o', &["o", "uo"]),
    ('p', &["un"]),
    ('q', &["iu"]),
    ('r', &["er", "uan"]),
    ('s', &["ong", "iong"]),
    ('t', &["ue", "ve"]),
    ('u', &["u"]),
    ('v', &["ui", "ve", "ue"]),
    ('w', &["ia", "ua"]),
    ('x', &["ie"]),
    ('y', &["uai", "v"]),
    ('z', &["ei"]),
    (';', &["ing"]),
];

// ── 小鹤双拼（flypy）──
const FY_Y2K: &[(&str, char)] = &[
    ("a", 'a'),
    ("ai", 'd'),
    ("an", 'j'),
    ("ang", 'h'),
    ("ao", 'c'),
    ("e", 'e'),
    ("ei", 'w'),
    ("en", 'f'),
    ("eng", 'g'),
    ("er", 'r'),
    ("i", 'i'),
    ("ia", 'x'),
    ("ian", 'm'),
    ("iang", 'l'),
    ("iao", 'n'),
    ("ie", 'p'),
    ("in", 'b'),
    ("ing", 'k'),
    ("iong", 's'),
    ("iu", 'q'),
    ("o", 'o'),
    ("ong", 's'),
    ("ou", 'z'),
    ("u", 'u'),
    ("ua", 'x'),
    ("uai", 'k'),
    ("uan", 'r'),
    ("uang", 'l'),
    ("ue", 't'),
    ("ui", 'v'),
    ("un", 'y'),
    ("uo", 'o'),
    ("v", 'v'),
    ("ve", 't'),
];
const FY_K2Y: &[(char, &[&str])] = &[
    ('a', &["a"]),
    ('b', &["in"]),
    ('c', &["ao"]),
    ('d', &["ai"]),
    ('e', &["e"]),
    ('f', &["en"]),
    ('g', &["eng"]),
    ('h', &["ang"]),
    ('i', &["i"]),
    ('j', &["an"]),
    ('k', &["ing", "uai"]),
    ('l', &["iang", "uang"]),
    ('m', &["ian"]),
    ('n', &["iao"]),
    ('o', &["o", "uo"]),
    ('p', &["ie"]),
    ('q', &["iu"]),
    ('r', &["er", "uan"]),
    ('s', &["ong", "iong"]),
    ('t', &["ue", "ve"]),
    ('u', &["u"]),
    ('v', &["ui", "v"]),
    ('w', &["ei"]),
    ('x', &["ia", "ua"]),
    ('y', &["un"]),
    ('z', &["ou"]),
];

// 搜狗双拼与微软双拼键位完全相同（同为自然码微调版），共用 MS_Y2K / MS_K2Y。

// ── 自然码（zrm）──
/// 权威键位（RIME double_pinyin）：ing/uai→Y、un→P、in→N、ie→X、ia/ua→W、ou→B、ü→V。
const ZR_Y2K: &[(&str, char)] = &[
    ("a", 'a'),
    ("ai", 'l'),
    ("an", 'j'),
    ("ang", 'h'),
    ("ao", 'k'),
    ("e", 'e'),
    ("ei", 'z'),
    ("en", 'f'),
    ("eng", 'g'),
    ("er", 'r'),
    ("i", 'i'),
    ("ia", 'w'),
    ("ian", 'm'),
    ("iang", 'd'),
    ("iao", 'c'),
    ("ie", 'x'),
    ("in", 'n'),
    ("ing", 'y'),
    ("iong", 's'),
    ("iu", 'q'),
    ("o", 'o'),
    ("ong", 's'),
    ("ou", 'b'),
    ("u", 'u'),
    ("ua", 'w'),
    ("uai", 'y'),
    ("uan", 'r'),
    ("uang", 'd'),
    ("ue", 't'),
    ("ui", 'v'),
    ("un", 'p'),
    ("uo", 'o'),
    ("v", 'v'),
    ("ve", 't'),
];
const ZR_K2Y: &[(char, &[&str])] = &[
    ('a', &["a"]),
    ('b', &["ou"]),
    ('c', &["iao"]),
    ('d', &["iang", "uang"]),
    ('e', &["e"]),
    ('f', &["en"]),
    ('g', &["eng"]),
    ('h', &["ang"]),
    ('i', &["i"]),
    ('j', &["an"]),
    ('k', &["ao"]),
    ('l', &["ai"]),
    ('m', &["ian"]),
    ('n', &["in"]),
    ('o', &["o", "uo"]),
    ('p', &["un"]),
    ('q', &["iu"]),
    ('r', &["er", "uan"]),
    ('s', &["ong", "iong"]),
    ('t', &["ue", "ve"]),
    ('u', &["u"]),
    ('v', &["ui", "v"]),
    ('w', &["ia", "ua"]),
    ('x', &["ie"]),
    ('y', &["ing", "uai"]),
    ('z', &["ei"]),
];

/// 方案表（紫光/加加映射到微软表——差异极小）
pub static SCHEMES: &[Scheme] = &[
    Scheme {
        id: "mspy",
        shengmu: SM_MS,
        yunmu_to_key: MS_Y2K,
        key_to_yunmu: MS_K2Y,
    },
    Scheme {
        id: "flypy",
        shengmu: SM_MS,
        yunmu_to_key: FY_Y2K,
        key_to_yunmu: FY_K2Y,
    },
    Scheme {
        id: "sogou",
        shengmu: SM_MS,
        yunmu_to_key: MS_Y2K,
        key_to_yunmu: MS_K2Y,
    },
    Scheme {
        id: "zrm",
        shengmu: SM_MS,
        yunmu_to_key: ZR_Y2K,
        key_to_yunmu: ZR_K2Y,
    },
];

/// 按 ID 查找方案（ziguang/jiajia 别名映射到 mspy）。未知名返回 None。
pub fn find_scheme(id: &str) -> Option<&'static Scheme> {
    match id {
        "ziguang" | "jiajia" => SCHEMES.iter().find(|s| s.id == "mspy"),
        _ => SCHEMES.iter().find(|s| s.id == id),
    }
}

/// 是否为双拼模式下的合法声母键（v/i/u = zh/ch/sh，其余单声母）
fn is_shengmu_key(c: char) -> bool {
    c == 'v' || c == 'i' || c == 'u' || SINGLE_SHENGMU.contains(c)
}

/// 双拼解码后的音节格：每个已完成 2 键槽位保留全部合法全拼音节分支（单键多韵母不丢弃），
/// 若输入为奇数键则额外保留末尾声母提示（`v→zh`、`i→ch`、`u→sh`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShuangpinLattice {
    /// 每个成对码位对应的去重合法全拼音节列表（每个槽位均非空）。
    pub slots: Vec<Vec<String>>,
    /// 末尾奇数单键映射的声母/字母提示，偶数键输入为 `None`。
    pub tail_initial: Option<String>,
}

impl ShuangpinLattice {
    /// 取每个槽位首选合法音节组成的主音节序列。
    pub fn primary_syllables(&self) -> Vec<String> {
        self.slots
            .iter()
            .filter_map(|opts| opts.first().cloned())
            .collect()
    }

    /// 主路径无分隔拼接全拼串（如 `jintiantianqizhenhao`）。
    pub fn primary_joined(&self) -> String {
        self.primary_syllables().concat()
    }

    /// 主路径显式隔音分隔全拼串（如 `jin'tian'tian'qi'zhen'hao`），供 `InputShape` 锁边界。
    pub fn primary_delimited(&self) -> String {
        self.primary_syllables().join("'")
    }

    /// 主路径各音节间的内部字节边界偏移列表。
    pub fn primary_boundaries(&self) -> Vec<usize> {
        let mut bounds = Vec::with_capacity(self.slots.len().saturating_sub(1));
        let mut off = 0usize;
        for (idx, opts) in self.slots.iter().enumerate() {
            if let Some(syl) = opts.first() {
                off += syl.len();
                if idx + 1 < self.slots.len() {
                    bounds.push(off);
                }
            }
        }
        bounds
    }

    /// 展开全部多分支全拼路径（上限 `limit` 条），每条返回 `(无分隔全拼, 内部边界, 音节序列)`。
    pub fn expand_paths(&self, limit: usize) -> Vec<(String, Vec<usize>, Vec<String>)> {
        if self.slots.is_empty() || limit == 0 {
            return Vec::new();
        }
        let mut out: Vec<(String, Vec<usize>, Vec<String>)> = Vec::new();
        let mut chosen: Vec<&str> = Vec::with_capacity(self.slots.len());
        fn dfs<'a>(
            slots: &'a [Vec<String>],
            idx: usize,
            chosen: &mut Vec<&'a str>,
            out: &mut Vec<(String, Vec<usize>, Vec<String>)>,
            limit: usize,
        ) {
            if out.len() >= limit {
                return;
            }
            if idx == slots.len() {
                let mut joined = String::new();
                let mut bounds = Vec::with_capacity(chosen.len().saturating_sub(1));
                let mut syls = Vec::with_capacity(chosen.len());
                for (i, &s) in chosen.iter().enumerate() {
                    joined.push_str(s);
                    syls.push(s.to_string());
                    if i + 1 < chosen.len() {
                        bounds.push(joined.len());
                    }
                }
                out.push((joined, bounds, syls));
                return;
            }
            for opt in &slots[idx] {
                chosen.push(opt.as_str());
                dfs(slots, idx + 1, chosen, out, limit);
                chosen.pop();
                if out.len() >= limit {
                    return;
                }
            }
        }
        dfs(&self.slots, 0, &mut chosen, &mut out, limit);
        out
    }
}

/// 小鹤 / 自然码零声母标准两键映射（如 `aa→a`、`ai→ai`、`an→an`、`ah→ang`、`eg→eng`、`ou→ou`）。
fn zero_initial_ae_pair(sheng_key: char, yun_key: char) -> Option<&'static str> {
    match (sheng_key, yun_key) {
        ('a', 'a') => Some("a"),
        ('a', 'i') => Some("ai"),
        ('a', 'n') => Some("an"),
        ('a', 'h') => Some("ang"),
        ('a', 'o') => Some("ao"),
        ('e', 'e') => Some("e"),
        ('e', 'i') => Some("ei"),
        ('e', 'n') => Some("en"),
        ('e', 'g') => Some("eng"),
        ('e', 'r') => Some("er"),
        _ => None,
    }
}

/// 将单键声母码转为显示/前缀串（`v→zh`、`i→ch`、`u→sh`）。
pub fn initial_key_to_prefix(c: char) -> String {
    match c {
        'v' => "zh".to_string(),
        'i' => "ch".to_string(),
        'u' => "sh".to_string(),
        _ => c.to_string(),
    }
}

impl Scheme {
    /// 将单个拼音音节编码为双拼（正向，测试/显示用）。零声母音节以 'o' 开头。
    pub fn encode(&self, syllable: &str) -> Option<String> {
        if syllable.is_empty() {
            return None;
        }
        let (sheng, yun) = self.split(syllable);
        let mut code = String::with_capacity(2);
        if sheng.is_empty() {
            code.push('o');
        } else {
            match self.shengmu.iter().find(|(s, _)| *s == sheng) {
                Some((_, c)) => code.push(*c),
                None => code.push(sheng.chars().next().unwrap()),
            }
        }
        match self.yunmu_to_key.iter().find(|(y, _)| *y == yun) {
            Some((_, c)) => code.push(*c),
            None => code.push(yun.chars().next().unwrap()),
        }
        Some(code)
    }

    /// 切分音节为 (声母, 韵母)。零声母返回 ("", 全音节)。
    pub fn split<'a>(&self, syllable: &'a str) -> (&'a str, &'a str) {
        for (sheng, _) in self.shengmu {
            if syllable.starts_with(sheng) && syllable.len() > sheng.len() {
                return (sheng, &syllable[sheng.len()..]);
            }
        }
        if syllable.len() > 1 {
            let first = &syllable[..1];
            if SINGLE_SHENGMU.contains(first) {
                return (first, &syllable[1..]);
            }
        }
        ("", syllable)
    }

    /// 解码单个双拼码（1-2 键）为可能的全拼音节。返回所有可能全拼（含歧义）。
    pub fn decode(&self, code: &str) -> Vec<String> {
        let chars: Vec<char> = code.chars().collect();
        let mut result = Vec::new();

        if chars.len() == 1 {
            let c = chars[0];
            if let Some(yunmus) = self.key_to_yunmu.iter().find(|(k, _)| *k == c) {
                for y in yunmus.1 {
                    result.push(y.to_string());
                }
            }
            match c {
                'v' => result.push("zh".to_string()),
                'i' => result.push("ch".to_string()),
                'u' => result.push("sh".to_string()),
                _ => {
                    if SINGLE_SHENGMU.contains(c) {
                        result.push(c.to_string());
                    }
                }
            }
            return result;
        }

        if chars.len() == 2 {
            let (sheng_key, yun_key) = (chars[0], chars[1]);
            if sheng_key == 'o' {
                if let Some(yunmus) = self.key_to_yunmu.iter().find(|(k, _)| *k == yun_key) {
                    for y in yunmus.1 {
                        result.push(y.to_string());
                    }
                }
                if yun_key == 'u'
                    && matches!(self.id, "flypy" | "zrm")
                    && !result.iter().any(|s| s == "ou")
                {
                    result.push("ou".to_string());
                }
                return result;
            }
            if matches!(self.id, "flypy" | "zrm")
                && let Some(zero_syl) = zero_initial_ae_pair(sheng_key, yun_key)
            {
                result.push(zero_syl.to_string());
                return result;
            }
            if !is_shengmu_key(sheng_key) {
                return result;
            }
            let sheng_owned: String = match sheng_key {
                'v' => "zh".to_string(),
                'i' => "ch".to_string(),
                'u' => "sh".to_string(),
                _ => sheng_key.to_string(),
            };
            if let Some(yunmus) = self.key_to_yunmu.iter().find(|(k, _)| *k == yun_key) {
                for y in yunmus.1 {
                    result.push(format!("{}{}", sheng_owned, y));
                }
            }
            return result;
        }

        result
    }

    /// 解码单个 2 键双拼码为去重后的全部合法全拼音节（保留单键多韵母全部合法分支）。
    pub fn decode_pair_valid(&self, code: &str) -> Vec<String> {
        let mut valid: Vec<String> = Vec::new();
        for raw in self.decode(code) {
            let norm = crate::pinyin::normalize_v(&raw);
            if crate::pinyin::is_valid_syllable(&norm) && !valid.iter().any(|s| s == &norm) {
                valid.push(norm);
            }
        }
        valid
    }

    /// 将双拼码流解码为音节序列格（O(N) 线性按槽位过滤合法音节，消除长串笛卡尔积爆炸）。
    ///
    /// - 任一成对码位解不出合法音节时返回 `None`（交英文混输或兜底路径处理）；
    /// - 空串返回 `None`；单键输入返回 `slots = []` + `tail_initial = Some(...)`。
    pub fn decode_lattice(&self, input: &str) -> Option<ShuangpinLattice> {
        let chars: Vec<char> = input.chars().collect();
        if chars.is_empty() {
            return None;
        }
        let pairs_len = chars.len() / 2 * 2;
        let mut slots: Vec<Vec<String>> = Vec::with_capacity(pairs_len / 2);
        let mut i = 0;
        while i < pairs_len {
            let pair: String = chars[i..i + 2].iter().collect();
            let valid = self.decode_pair_valid(&pair);
            if valid.is_empty() {
                return None;
            }
            slots.push(valid);
            i += 2;
        }
        let tail_initial = if pairs_len < chars.len() {
            Some(initial_key_to_prefix(chars[pairs_len]))
        } else {
            None
        };
        Some(ShuangpinLattice {
            slots,
            tail_initial,
        })
    }

    /// 这套方案是否把 `;` 当编码键（微软/搜狗把 ing 放在分号上）。
    pub fn uses_semicolon(&self) -> bool {
        self.key_to_yunmu.iter().any(|(k, _)| *k == ';')
    }

    /// 将双拼码串切分为音节解码（成对切分，最后不足 2 键作为前缀）。
    /// 对 2 键成对段优先过滤合法音节（避免长串因无效音节产生 2^N 笛卡尔积爆炸）。
    pub fn decode_string(&self, input: &str) -> Vec<String> {
        let mut results = vec![String::new()];
        let chars: Vec<char> = input.chars().collect();
        let mut i = 0;
        while i < chars.len() {
            let end = (i + 2).min(chars.len());
            let code: String = chars[i..end].iter().collect();
            let options = if end - i == 2 {
                let valid = self.decode_pair_valid(&code);
                if valid.is_empty() {
                    self.decode(&code)
                } else {
                    valid
                }
            } else {
                self.decode(&code)
            };
            if options.is_empty() {
                return Vec::new();
            }
            let mut next = Vec::new();
            for prefix in &results {
                for opt in &options {
                    next.push(format!("{}{}", prefix, opt));
                    if next.len() >= 64 {
                        break;
                    }
                }
                if next.len() >= 64 {
                    break;
                }
            }
            results = next;
            i = end;
        }
        results
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms() -> &'static Scheme {
        find_scheme("mspy").unwrap()
    }
    fn fy() -> &'static Scheme {
        find_scheme("flypy").unwrap()
    }
    fn sg() -> &'static Scheme {
        find_scheme("sogou").unwrap()
    }
    fn zr() -> &'static Scheme {
        find_scheme("zrm").unwrap()
    }

    #[test]
    fn test_split() {
        assert_eq!(ms().split("zhong"), ("zh", "ong"));
        assert_eq!(ms().split("ni"), ("n", "i"));
        assert_eq!(ms().split("ai"), ("", "ai"));
    }

    #[test]
    fn test_ms_encode_zhong() {
        // zhong: zh→v, ong→s → "vs"
        assert_eq!(ms().encode("zhong").as_deref(), Some("vs"));
    }

    #[test]
    fn test_flypy_encode_zhong() {
        // 小鹤：zh→v, ong→s → "vs"
        assert_eq!(fy().encode("zhong").as_deref(), Some("vs"));
    }

    #[test]
    fn test_flypy_encode_ai() {
        // 小鹤：ai→d（微软 l）→ 零声母 od
        assert_eq!(fy().encode("ai").as_deref(), Some("od"));
        assert_eq!(ms().encode("ai").as_deref(), Some("ol"), "微软 ai→ol");
    }

    #[test]
    fn test_flypy_encode_jia() {
        // 小鹤：j + ia→x → "jx"
        assert_eq!(fy().encode("jia").as_deref(), Some("jx"));
    }

    #[test]
    fn test_zrm_ing_y() {
        // 自然码：ing→Y（微软/搜狗 ing→';'）
        assert_eq!(zr().encode("xing").as_deref(), Some("xy"));
        assert_eq!(ms().encode("xing").as_deref(), Some("x;"));
    }

    #[test]
    fn test_ms_sogou_same_layout() {
        // 微软 = 搜狗键位完全相同：ai→l、ing→;、in→n、un→p、ie→x、ia/ua→w、uai→y、ü→y
        for s in [ms(), sg()] {
            assert_eq!(s.encode("ai").as_deref(), Some("ol"));
            assert_eq!(s.encode("xing").as_deref(), Some("x;"));
            assert_eq!(s.encode("xin").as_deref(), Some("xn"));
            assert_eq!(s.encode("lun").as_deref(), Some("lp"));
            assert_eq!(s.encode("bie").as_deref(), Some("bx"));
            assert_eq!(s.encode("jia").as_deref(), Some("jw"));
            assert_eq!(s.encode("hua").as_deref(), Some("hw"));
            assert_eq!(s.encode("kuai").as_deref(), Some("ky"));
            assert_eq!(s.encode("nv").as_deref(), Some("ny"));
        }
    }

    #[test]
    fn test_zrm_authoritative_layout() {
        // 自然码：un→p、in→n、ie→x、ia/ua→w、uai→y、ou→b、ü→v
        assert_eq!(zr().encode("lun").as_deref(), Some("lp"));
        assert_eq!(zr().encode("xin").as_deref(), Some("xn"));
        assert_eq!(zr().encode("bie").as_deref(), Some("bx"));
        assert_eq!(zr().encode("jia").as_deref(), Some("jw"));
        assert_eq!(zr().encode("kuai").as_deref(), Some("ky"));
        assert_eq!(zr().encode("shou").as_deref(), Some("ub"));
        assert_eq!(zr().encode("nv").as_deref(), Some("nv"));
    }

    #[test]
    fn test_decode_ing_semicolon() {
        // 微软/搜狗 ing 在分号键：x; → xing
        assert!(ms().decode("x;").iter().any(|d| d == "xing"));
        assert!(sg().decode("x;").iter().any(|d| d == "xing"));
    }

    #[test]
    fn test_ms_v_key_ue_alias() {
        // 微软 v 键兼作 üe：lv → lve（略）；xv → xue（学）
        assert!(ms().decode("lv").iter().any(|d| d == "lve"));
        assert!(ms().decode("xv").iter().any(|d| d == "xue"));
        // flypy / zrm 的 v 键是 ui / ü
        assert!(fy().decode("lv").iter().any(|d| d == "lv"));
    }

    /// 全部合法音节：编码两键后必须能解回原音节（防键位表漂移）。
    /// 同码歧义（如 o 键兼 o/uo）只要求解出的候选里包含原音节。
    #[test]
    fn test_every_syllable_round_trips() {
        for id in ["mspy", "sogou", "flypy", "zrm"] {
            let s = find_scheme(id).unwrap();
            for syl in crate::pinyin::all_syllables() {
                let code = s
                    .encode(syl)
                    .unwrap_or_else(|| panic!("{id}: {syl} 编不出双拼码"));
                let decoded = s.decode_string(&code);
                assert!(
                    decoded.iter().any(|d| d == syl),
                    "{id}: {syl} → {code} 解出 {decoded:?}"
                );
            }
        }
    }

    /// 独立黄金向量：手写权威映射，不经过本文件的 encode 生成。
    /// 挡住「正向/反向表一起改错」这类同源自证挡不住的漂移。
    #[test]
    fn test_golden_vectors() {
        let cases: &[(&str, &str, &str)] = &[
            ("mspy", "zhong", "vs"),
            ("mspy", "guo", "go"),
            ("mspy", "xing", "x;"),
            ("mspy", "xin", "xn"),
            ("mspy", "lun", "lp"),
            ("mspy", "jia", "jw"),
            ("mspy", "hua", "hw"),
            ("mspy", "kuai", "ky"),
            ("mspy", "bei", "bz"),
            ("mspy", "bie", "bx"),
            ("flypy", "zhong", "vs"),
            ("flypy", "hao", "hc"),
            ("flypy", "ai", "od"),
            ("flypy", "kuai", "kk"),
            ("flypy", "shuang", "ul"),
            ("flypy", "xie", "xp"),
            ("flypy", "xue", "xt"),
            ("zrm", "zhong", "vs"),
            ("zrm", "hao", "hk"),
            ("zrm", "shou", "ub"),
            ("zrm", "lun", "lp"),
            ("zrm", "bei", "bz"),
            ("zrm", "nv", "nv"),
        ];
        for (id, syl, code) in cases {
            let s = find_scheme(id).unwrap();
            assert_eq!(
                s.encode(syl).as_deref(),
                Some(*code),
                "{id}: {syl} 期望 {code}"
            );
            assert!(
                s.decode(code).iter().any(|d| d == syl),
                "{id}: {code} 应解出 {syl}"
            );
        }
    }

    /// 正向表里的每个韵母键都必须在反向表里能查到（防漏键）
    #[test]
    fn test_key_tables_are_consistent() {
        for id in ["mspy", "sogou", "flypy", "zrm"] {
            let s = find_scheme(id).unwrap();
            for (yun, key) in s.yunmu_to_key {
                let Some((_, back)) = s.key_to_yunmu.iter().find(|(k, _)| k == key) else {
                    panic!("{id}: 韵母 {yun} 的键 {key} 不在反向表");
                };
                assert!(
                    back.contains(yun),
                    "{id}: 键 {key} 的反向表缺韵母 {yun}（{back:?}）"
                );
            }
        }
    }

    /// 任意两键组合最多解出一个合法音节（解码无歧义）。
    ///
    /// 例外必须显式登记：韵母键本身合并（微软双拼 o 键兼 o/uo）时，
    /// 新增的边缘音节会与旧音节同码。登记表是「新歧义必须被审查」的闸门，
    /// 不允许为了让测试通过而删断言。
    #[test]
    fn test_key_pair_unambiguous() {
        const KNOWN_AMBIGUOUS: &[(&str, &[&str])] = &[
            // 2026-12-05：音节表补 lo（咯）。各家双拼的 o 键兼 o/uo
            // （微软/搜狗/小鹤/自然码皆然），lo 因此同解 lo/luo。
            ("lo", &["lo", "luo"]),
        ];
        let keys: Vec<char> = "abcdefghijklmnopqrstuvwxyz;".chars().collect();
        for id in ["mspy", "sogou", "flypy", "zrm"] {
            let s = find_scheme(id).unwrap();
            for a in &keys {
                for b in &keys {
                    let code: String = [*a, *b].iter().collect();
                    let valid: Vec<String> = s
                        .decode(&code)
                        .into_iter()
                        .filter(|x| crate::pinyin::is_valid_syllable(x))
                        .collect();
                    if valid.len() <= 1 {
                        continue;
                    }
                    let registered = KNOWN_AMBIGUOUS.iter().any(|(scode, set)| {
                        *scode == code && valid.iter().all(|v| set.contains(&v.as_str()))
                    });
                    assert!(
                        registered,
                        "{id}: {code} 解出多个合法音节 {valid:?}（新歧义需在 KNOWN_AMBIGUOUS 登记并审查）"
                    );
                }
            }
        }
    }

    #[test]
    fn test_decode_zhong() {
        let decoded = ms().decode("vs");
        assert!(decoded.iter().any(|d| d == "zhong"), "got {:?}", decoded);
    }

    #[test]
    fn test_decode_string() {
        let decoded = ms().decode_string("vsni");
        assert!(decoded.iter().any(|d| d == "zhongni"), "got {:?}", decoded);
    }

    #[test]
    fn test_find_scheme_alias() {
        assert_eq!(find_scheme("ziguang").map(|s| s.id), Some("mspy"));
        assert_eq!(find_scheme("jiajia").map(|s| s.id), Some("mspy"));
        assert!(find_scheme("abc").is_none());
        assert!(find_scheme("unknown").is_none());
    }

    #[test]
    fn test_all_schemes_available() {
        for id in ["mspy", "flypy", "sogou", "zrm"] {
            assert!(find_scheme(id).is_some(), "{id} 应可用");
        }
    }

    #[test]
    fn test_decode_lattice_long_sentences_all_schemes() {
        // 今天天气真好 = jin tian tian qi zhen hao
        let ms_lat = ms().decode_lattice("jntmtmqivfhk").expect("mspy 应解码");
        assert_eq!(
            ms_lat.primary_syllables(),
            vec!["jin", "tian", "tian", "qi", "zhen", "hao"]
        );
        assert_eq!(ms_lat.primary_delimited(), "jin'tian'tian'qi'zhen'hao");
        assert!(ms_lat.tail_initial.is_none());

        let fy_lat = fy().decode_lattice("jbtmtmqivfhc").expect("flypy 应解码");
        assert_eq!(
            fy_lat.primary_syllables(),
            vec!["jin", "tian", "tian", "qi", "zhen", "hao"]
        );

        let zr_lat = zr().decode_lattice("jntmtmqivfhk").expect("zrm 应解码");
        assert_eq!(
            zr_lat.primary_syllables(),
            vec!["jin", "tian", "tian", "qi", "zhen", "hao"]
        );

        // 我们在北京 = wo men zai bei jing
        assert_eq!(
            ms().decode_lattice("womfzlbzj;")
                .unwrap()
                .primary_syllables(),
            vec!["wo", "men", "zai", "bei", "jing"]
        );
        assert_eq!(
            fy().decode_lattice("womfzdbwjk")
                .unwrap()
                .primary_syllables(),
            vec!["wo", "men", "zai", "bei", "jing"]
        );
        assert_eq!(
            zr().decode_lattice("womfzlbzjy")
                .unwrap()
                .primary_syllables(),
            vec!["wo", "men", "zai", "bei", "jing"]
        );

        // 奇数键保留末尾声母提示
        let odd = ms().decode_lattice("jntmv").expect("奇数键应解码");
        assert_eq!(odd.primary_syllables(), vec!["jin", "tian"]);
        assert_eq!(odd.tail_initial.as_deref(), Some("zh"));
    }

    #[test]
    fn test_flypy_zrm_zero_initial_ae_pairs() {
        for s in [fy(), zr()] {
            assert_eq!(s.decode_pair_valid("aa"), vec!["a"]);
            assert_eq!(s.decode_pair_valid("ai"), vec!["ai"]);
            assert_eq!(s.decode_pair_valid("an"), vec!["an"]);
            assert_eq!(s.decode_pair_valid("ah"), vec!["ang"]);
            assert_eq!(s.decode_pair_valid("ao"), vec!["ao"]);
            assert_eq!(s.decode_pair_valid("ee"), vec!["e"]);
            assert_eq!(s.decode_pair_valid("ei"), vec!["ei"]);
            assert_eq!(s.decode_pair_valid("en"), vec!["en"]);
            assert_eq!(s.decode_pair_valid("eg"), vec!["eng"]);
            assert_eq!(s.decode_pair_valid("er"), vec!["er"]);
            assert_eq!(s.decode_pair_valid("ou"), vec!["ou"]);
        }
        // xi'an 保留硬边界
        let xian = fy().decode_lattice("xian").expect("flypy xian");
        assert_eq!(xian.primary_syllables(), vec!["xi", "an"]);
        assert_eq!(xian.primary_boundaries(), vec![2]);
    }

    #[test]
    fn test_lattice_expand_paths_multi_branch() {
        let lat = ShuangpinLattice {
            slots: vec![
                vec!["lv".to_string(), "lve".to_string()],
                vec!["you".to_string()],
                vec!["qu".to_string()],
            ],
            tail_initial: None,
        };
        let paths = lat.expand_paths(8);
        assert_eq!(paths.len(), 2);
        assert_eq!(paths[0].0, "lvyouqu");
        assert_eq!(paths[0].1, vec![2, 5]);
        assert_eq!(paths[1].0, "lveyouqu");
        assert_eq!(paths[1].1, vec![3, 6]);
    }
}

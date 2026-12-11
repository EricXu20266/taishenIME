//! `config.ini` 行级文档模型与 canonical 布局输出。
//!
//! `CANONICAL_LAYOUT` 是 `platform/windows/src/config_reader.cpp` 的
//! `SaveConfig` 的逐行镜像：键顺序、注释头、空行分节完全一致。
//! `render_canonical` 对新建文件逐字节复刻它。
//!
//! 已有文件走 `render_updated`：已知键就地改值，未知键 / 注释 / 空行
//! 原样保留，已迁移键删除。
//!
//! # 行尾
//!
//! 现有 `config.ini` 实测为 LF（`SaveConfig` 以 `std::ios::binary` 打开，
//! `"\n"` 不做转换）。本层统一写 [`LINE_ENDING`]，与 C++ 产物逐字节一致。

use std::collections::{BTreeMap, BTreeSet};

/// 行尾：与 `SaveConfig` 的 binary 写出一致（LF）。
pub const LINE_ENDING: &str = "\n";

/// canonical 布局的一行。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutLine {
    Comment(&'static str),
    Blank,
    Key(&'static str),
}

/// `SaveConfig` 的逐行镜像（73 个键）。
pub const CANONICAL_LAYOUT: &[LayoutLine] = &[
    LayoutLine::Comment("# 泰深输入法配置（由设置窗口生成，可直接编辑）"),
    LayoutLine::Comment("# 修改保存后 2 秒内自动生效"),
    LayoutLine::Blank,
    LayoutLine::Comment("# 候选词数量上限（1-20，默认 7）"),
    LayoutLine::Key("candidate_count"),
    LayoutLine::Comment("# 候选排序模式（0=默认 1=单字优先 2=长词优先）"),
    LayoutLine::Key("sort_mode"),
    LayoutLine::Comment("# 智能联想（按前文搭配与用词习惯调整候选，1=开 0=关）"),
    LayoutLine::Key("context_assoc"),
    LayoutLine::Comment("# 前缀补全（输入停在音节边界时补「只差一个音节」的词，1=开 0=关）"),
    LayoutLine::Key("completion"),
    LayoutLine::Comment(
        "# 进程外候选窗渲染（已废弃，保留兼容；V4 THIN_DLL 统一走 taishen_server.exe，应急回退请降级安装旧版本）",
    ),
    LayoutLine::Key("use_server_render"),
    LayoutLine::Comment(
        "# 进程外服务端引擎（已废弃，保留兼容；置 0 无进程内回退且会记录警告日志，应急回退请降级安装旧版本）",
    ),
    LayoutLine::Key("use_server_engine"),
    LayoutLine::Comment("# 专业词库分类（逗号分隔文件路径，空=停用）"),
    LayoutLine::Key("domain_dicts"),
    LayoutLine::Blank,
    LayoutLine::Comment("# 系统词库路径（相对 DLL 目录或绝对路径；留空 = 内置词库）"),
    LayoutLine::Key("dict_path"),
    LayoutLine::Comment("# 用户词库路径（留空 = 默认 %APPDATA%/taishen-ime/user_dict.db）"),
    LayoutLine::Key("user_dict_path"),
    LayoutLine::Blank,
    LayoutLine::Comment("# 模糊音总开关与 9 组独立开关（1=开，0=关；Q2.1 默认全关）"),
    LayoutLine::Key("fuzzy"),
    LayoutLine::Key("fuzzy_z_zh"),
    LayoutLine::Key("fuzzy_c_ch"),
    LayoutLine::Key("fuzzy_s_sh"),
    LayoutLine::Key("fuzzy_an_ang"),
    LayoutLine::Key("fuzzy_en_eng"),
    LayoutLine::Key("fuzzy_in_ing"),
    LayoutLine::Key("fuzzy_n_l"),
    LayoutLine::Key("fuzzy_f_h"),
    LayoutLine::Key("fuzzy_r_l"),
    LayoutLine::Comment("# 智能纠错开关"),
    LayoutLine::Key("correction"),
    LayoutLine::Comment("# 中英混输开关"),
    LayoutLine::Key("mix_mode"),
    LayoutLine::Comment("# 简繁转换开关"),
    LayoutLine::Key("traditional"),
    LayoutLine::Comment("# 快捷短语开关"),
    LayoutLine::Key("phrase"),
    LayoutLine::Comment("# 自定义短语文件路径（留空 = 仅内置）"),
    LayoutLine::Key("phrase_path"),
    LayoutLine::Comment("# 双拼模式开关"),
    LayoutLine::Key("shuangpin"),
    LayoutLine::Comment("# 双拼方案（mspy/flypy/sogou/zrm/ziguang/jiajia）"),
    LayoutLine::Key("shuangpin_scheme"),
    LayoutLine::Comment("# 双拼组合区显示全拼音节（1=显示全拼 0=显示按键）"),
    LayoutLine::Key("shuangpin_full_preedit"),
    LayoutLine::Comment("# 候选窗字体名"),
    LayoutLine::Key("font_face"),
    LayoutLine::Comment("# 候选窗正文字号（px，12-32）"),
    LayoutLine::Key("font_size"),
    LayoutLine::Comment("# 行内预编辑开关"),
    LayoutLine::Key("inline_preedit"),
    LayoutLine::Comment("# 竖排候选窗（1=竖排，0=横排，默认 0）"),
    LayoutLine::Key("vertical_candidates"),
    LayoutLine::Comment("# 英文标点透传开关（1=英文标点，0=中文全角）"),
    LayoutLine::Key("ascii_punct"),
    LayoutLine::Comment("# 配对符号成对上屏（1=成对+光标居中，0=单符号）"),
    LayoutLine::Key("pair_punct"),
    LayoutLine::Comment("# 诊断日志（1=开，0=关——默认关，开发调试用）"),
    LayoutLine::Key("debug_log"),
    LayoutLine::Comment("# Emoji 候选开关"),
    LayoutLine::Key("emoji"),
    LayoutLine::Comment("# 浮动工具栏（1=显示在屏幕右下角，0=隐藏；对应托盘菜单「显示工具栏」）"),
    LayoutLine::Key("toolbar"),
    LayoutLine::Comment("# 中英切换键（逗号分隔：ctrl_space / shift；至少保留一个）"),
    LayoutLine::Key("key_toggle_ascii"),
    LayoutLine::Comment("# 全/半角切换（none / shift_space）"),
    LayoutLine::Key("key_toggle_fullwidth"),
    LayoutLine::Comment("# 中英标点切换（none / ctrl_period）"),
    LayoutLine::Key("key_toggle_punct"),
    LayoutLine::Comment("# 简繁切换（none / ctrl_shift_<字母>）"),
    LayoutLine::Key("key_toggle_traditional"),
    LayoutLine::Comment("# 翻页附加键（逗号分隔：comma_period / minus_equal / brackets / numpad）"),
    LayoutLine::Key("key_page_extra"),
    LayoutLine::Comment(
        "# 应用级默认英文：逗号分隔进程名（小写，如 cod.exe,cmd.exe），首次进入该程序时初始英文",
    ),
    LayoutLine::Key("app_ascii"),
    LayoutLine::Comment("# 应用级默认中文：逗号分隔进程名（小写，如 notepad.exe）"),
    LayoutLine::Key("app_cn"),
    LayoutLine::Comment("# 应用级强制行内预编辑：逗号分隔进程名（小写，如 firefox.exe）"),
    LayoutLine::Key("app_inline"),
    LayoutLine::Comment(
        "# 应用级禁用行内预编辑：逗号分隔进程名（拼音只在候选窗显示，不写进应用文档）",
    ),
    LayoutLine::Key("app_no_inline"),
    LayoutLine::Comment(
        "# 应用级 vim 模式：逗号分隔进程名（小写，如 nvim-qt.exe），Esc/Ctrl+C/Ctrl+[ 切英文并透传",
    ),
    LayoutLine::Key("app_vim"),
    LayoutLine::Comment(
        "# 应用级强制自绘候选窗：逗号分隔进程名（宿主拒绝 TSF 候选 UI 时仍由我们画）",
    ),
    LayoutLine::Key("app_self_draw"),
    LayoutLine::Comment("# 应用级禁止自绘候选窗：逗号分隔进程名（宿主自己绘制候选时用）"),
    LayoutLine::Key("app_no_self_draw"),
    LayoutLine::Comment("# 候选标签格式（%d = 数字，%s = 数字文本）"),
    LayoutLine::Key("label_format"),
    LayoutLine::Comment("# 候选窗口主题（HEX RRGGBB）"),
    LayoutLine::Key("theme_bg"),
    LayoutLine::Key("theme_text"),
    LayoutLine::Key("theme_label"),
    LayoutLine::Key("theme_comment"),
    LayoutLine::Key("theme_border"),
    LayoutLine::Key("theme_highlight"),
    LayoutLine::Key("theme_highlight_text"),
    LayoutLine::Key("theme_highlight_label"),
    LayoutLine::Key("theme_dim"),
    LayoutLine::Key("theme_mark"),
    LayoutLine::Comment("# 主题模式（0=跟随系统 1=深色 2=浅色）"),
    LayoutLine::Key("theme_mode"),
    LayoutLine::Comment("# 窗口圆角（1-16）"),
    LayoutLine::Key("corner_radius"),
    LayoutLine::Comment("# 高亮块圆角（1-16）"),
    LayoutLine::Key("hilite_corner_radius"),
    LayoutLine::Comment("# 窗口内边距（0-20）"),
    LayoutLine::Key("padding"),
    LayoutLine::Comment("# 候选间距（0-40）"),
    LayoutLine::Key("candidate_spacing"),
    LayoutLine::Blank,
    LayoutLine::Comment("# ═══ 语音输入（V0.5）═══"),
    LayoutLine::Comment("# 语音输入总开关（1=开，0=关——默认关，需在设置页下载引擎和模型后开启）"),
    LayoutLine::Key("voice_enabled"),
    LayoutLine::Comment("# 语音引擎（whisper，后续可扩展）"),
    LayoutLine::Key("voice_engine"),
    LayoutLine::Comment("# 模型大小（tiny/base/small/medium/large-v3-turbo，推荐 large-v3-turbo）"),
    LayoutLine::Key("voice_model_size"),
    LayoutLine::Comment("# whisper-server 端口（1-65535，默认 9080；与泰深 18081 冲突时修改）"),
    LayoutLine::Key("voice_server_port"),
    LayoutLine::Comment("# 识别语言（zh=中文 / auto=自动）"),
    LayoutLine::Key("voice_language"),
    LayoutLine::Comment("# 引擎风格（cpu / cuda / blas——GPU 检测后自动推荐）"),
    LayoutLine::Key("voice_engine_flavor"),
    LayoutLine::Comment("# VAD 能量阈值（0.005-0.20，安静环境 0.01-0.02，嘈杂调高）"),
    LayoutLine::Key("voice_vad_threshold"),
    LayoutLine::Comment("# 静音超时（0.5-5.0s，1.8s 是自然停顿平衡点）"),
    LayoutLine::Key("voice_vad_silence_timeout_sec"),
    LayoutLine::Comment("# 最短语音时长（0.3-2.0s，防杂音误触发）"),
    LayoutLine::Key("voice_vad_min_speech_sec"),
];

/// 文档中的一行。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Line {
    /// 空行。
    Blank,
    /// 注释行（保留原始行文本，含缩进）。
    Comment(String),
    /// `key=value`（`raw` 为原始行，未改动时原样回写）。
    Entry {
        raw: String,
        key: String,
        value: String,
    },
    /// 无法解析的行（无 `=`、空键等），原样回写。
    Raw(String),
}

impl Line {
    pub fn render(&self) -> String {
        match self {
            Line::Blank => String::new(),
            Line::Comment(raw) | Line::Raw(raw) => raw.clone(),
            Line::Entry { raw, .. } => raw.clone(),
        }
    }
}

/// `config.ini` 行级文档。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Document {
    lines: Vec<Line>,
}

impl Document {
    /// 按行解析（`\n` 分隔，容忍 `\r\n`）。
    pub fn parse(text: &str) -> Self {
        let mut parts: Vec<&str> = text.split('\n').collect();
        // 文件末尾的换行不产生额外空行。
        if parts.last() == Some(&"") {
            parts.pop();
        }
        let lines = parts
            .into_iter()
            .map(|raw| {
                let line = raw.strip_suffix('\r').unwrap_or(raw);
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    Line::Blank
                } else if trimmed.starts_with('#') {
                    Line::Comment(line.to_string())
                } else if let Some((left, right)) = trimmed.split_once('=') {
                    let key = left.trim();
                    if key.is_empty() {
                        Line::Raw(line.to_string())
                    } else {
                        Line::Entry {
                            raw: line.to_string(),
                            key: key.to_string(),
                            value: right.trim().to_string(),
                        }
                    }
                } else {
                    Line::Raw(line.to_string())
                }
            })
            .collect();
        Self { lines }
    }

    pub fn lines(&self) -> &[Line] {
        &self.lines
    }

    /// 取键值：多处出现时取最后一处（`LoadConfig` 顺序覆盖语义）。
    pub fn get(&self, key: &str) -> Option<&str> {
        self.lines
            .iter()
            .filter_map(|line| match line {
                Line::Entry { key: k, value, .. } if k == key => Some(value.as_str()),
                _ => None,
            })
            .next_back()
    }

    pub fn has(&self, key: &str) -> bool {
        self.get(key).is_some()
    }
}

/// 全量 canonical 输出（新建文件路径）：逐字节复刻 `SaveConfig`。
pub fn render_canonical(entries: &[(&'static str, String)]) -> String {
    let values: BTreeMap<&str, &str> = entries
        .iter()
        .map(|(key, value)| (*key, value.as_str()))
        .collect();
    let mut out = String::new();
    for line in CANONICAL_LAYOUT {
        match line {
            LayoutLine::Comment(text) => {
                out.push_str(text);
                out.push_str(LINE_ENDING);
            }
            LayoutLine::Blank => out.push_str(LINE_ENDING),
            LayoutLine::Key(key) => {
                out.push_str(key);
                out.push('=');
                out.push_str(values.get(key).copied().unwrap_or(""));
                out.push_str(LINE_ENDING);
            }
        }
    }
    out
}

/// 就地更新输出：已知键改值，未知键 / 注释 / 空行原样保留，已迁移键删除。
///
/// 文件缺某个 canonical 键时，插到它在 canonical 顺序中前驱键的下一行；
/// 没有前驱时插到首个键行之前。
pub fn render_updated(doc: &Document, entries: &[(&'static str, String)]) -> String {
    let values: BTreeMap<&str, &str> = entries
        .iter()
        .map(|(key, value)| (*key, value.as_str()))
        .collect();

    let mut out: Vec<Option<String>> = Vec::with_capacity(doc.lines.len());
    // canonical 键 → out 中的行号
    let mut index_of: BTreeMap<&'static str, usize> = BTreeMap::new();
    let mut seen: BTreeSet<&'static str> = BTreeSet::new();

    for line in &doc.lines {
        match line {
            Line::Entry { key, raw, .. } => {
                if let Some((canonical_key, value)) = values.get_key_value(key.as_str()) {
                    index_of.insert(*canonical_key, out.len());
                    seen.insert(*canonical_key);
                    out.push(Some(format!("{canonical_key}={value}")));
                } else if super::keys::is_retired_ini_key(key) {
                    // 已迁移键：删除（写盘只保留新格式）。
                } else {
                    out.push(Some(raw.clone()));
                }
            }
            other => out.push(Some(other.render())),
        }
    }

    // 缺失键按 canonical 顺序插入。
    let canonical_keys: Vec<&'static str> = CANONICAL_LAYOUT
        .iter()
        .filter_map(|line| match line {
            LayoutLine::Key(key) => Some(*key),
            _ => None,
        })
        .collect();

    for (idx, key) in canonical_keys.iter().enumerate() {
        if seen.contains(key) {
            continue;
        }
        let pos = match idx.checked_sub(1) {
            Some(prev_idx) => canonical_keys[..=prev_idx]
                .iter()
                .rev()
                .find_map(|prev| index_of.get(prev).copied())
                .map(|p| p + 1),
            None => None,
        };
        let pos = pos.unwrap_or_else(|| first_entry_position(&out));
        insert_at(
            &mut out,
            &mut index_of,
            pos,
            key,
            values.get(key).copied().unwrap_or(""),
        );
        seen.insert(key);
    }

    let mut text = String::new();
    for line in out.into_iter().flatten() {
        text.push_str(&line);
        text.push_str(LINE_ENDING);
    }
    text
}

fn first_entry_position(out: &[Option<String>]) -> usize {
    out.iter()
        .position(|line| {
            line.as_deref()
                .map(|text| {
                    let trimmed = text.trim();
                    !trimmed.is_empty() && !trimmed.starts_with('#') && trimmed.contains('=')
                })
                .unwrap_or(false)
        })
        .unwrap_or(out.len())
}

fn insert_at(
    out: &mut Vec<Option<String>>,
    index_of: &mut BTreeMap<&'static str, usize>,
    pos: usize,
    key: &'static str,
    value: &str,
) {
    for idx in index_of.values_mut() {
        if *idx >= pos {
            *idx += 1;
        }
    }
    out.insert(pos, Some(format!("{key}={value}")));
    index_of.insert(key, pos);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_layout_has_73_keys() {
        let keys: Vec<&str> = CANONICAL_LAYOUT
            .iter()
            .filter_map(|line| match line {
                LayoutLine::Key(key) => Some(*key),
                _ => None,
            })
            .collect();
        assert_eq!(keys.len(), 73);
        let unique: BTreeSet<&str> = keys.iter().copied().collect();
        assert_eq!(unique.len(), 73, "canonical 键重复");
    }

    #[test]
    fn parse_keeps_unknown_and_comment_lines() {
        let text = "# head\n\nfoo_bar=123\ncandidate_count = 9\n";
        let doc = Document::parse(text);
        assert_eq!(doc.lines().len(), 4);
        assert_eq!(doc.get("foo_bar"), Some("123"));
        assert_eq!(doc.get("candidate_count"), Some("9"));
    }

    #[test]
    fn duplicate_key_takes_last_value() {
        let doc = Document::parse("candidate_count=3\ncandidate_count=11\n");
        assert_eq!(doc.get("candidate_count"), Some("11"));
    }

    #[test]
    fn crlf_is_normalized_on_parse() {
        let doc = Document::parse("# c\r\ncandidate_count=5\r\n");
        assert_eq!(doc.lines().len(), 2);
        assert_eq!(doc.get("candidate_count"), Some("5"));
    }

    #[test]
    fn render_preserves_unknown_entry_raw_format() {
        let doc = Document::parse("foo_bar = 123\n");
        let entries = vec![("candidate_count", "7".to_string())]
            .into_iter()
            .map(|(k, v)| (k, v))
            .collect::<Vec<_>>();
        let text = render_updated(&doc, &entries);
        assert!(text.contains("foo_bar = 123"), "未知键原样保留：{text}");
    }
}

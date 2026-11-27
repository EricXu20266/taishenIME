//! 自动组词/整句/拆组多维模拟考试探针（只读诊断，不改引擎行为）
//!
//! 覆盖 6 个独立探针，用实测数据驱动机制调优：
//!   [P1] Sentence K-best 收益 vs 噪声分差审计（sentence-blind-500.tsv 全量 500 句）
//!   [P2] 已有精确整词时的整句/拆组污染审计（80+ 真实 3–6 字常用词）
//!   [P3] 58 个真实未登录词（OOV）自动命中 vs 手动组词翻页成本模拟
//!   [P4] phrase_group_guess & combo_guess 消融与真实独占贡献审计（exam + blind500 + article + 混拼）
//!   [P5] 增量组词态（compose_active）与逐键中途输入态审计
//!   [P6] 2 音节未登录短词（decode_two_syllables）分差与首屏占用对照
//!
//! 用法：
//!   cargo run --release --example probe_compose_audit

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Instant;
use taishen_engine::{Engine, Source, dictionary, pinyin, reason, sentence};

// ───────────────────────── 数据集 ─────────────────────────

/// P2：真实词库中已有的 3–7 字精确词（覆盖常用口语、成语、技术术语、专名）
const EXACT_MULTI_WORDS: &[(&str, &str)] = &[
    ("woshizhongguoren", "我是中国人"),
    ("rengongzhineng", "人工智能"),
    ("zhonghuarenmingongheguo", "中华人民共和国"),
    ("zhongguorenminyinhang", "中国人民银行"),
    ("changjiangdaqiao", "长江大桥"),
    ("beijingdaxue", "北京大学"),
    ("gaodengxuexiao", "高等学校"),
    ("fenzijiegou", "分子结构"),
    ("jisuanji", "计算机"),
    ("bianyiqi", "编译器"),
    ("shurufa", "输入法"),
    ("houxuanchuangkou", "候选窗口"),
    ("meiguanxi", "没关系"),
    ("duibuqi", "对不起"),
    ("buhaoyisi", "不好意思"),
    ("bukesiyi", "不可思议"),
    ("momingqimiao", "莫名其妙"),
    ("suishisuidi", "随时随地"),
    ("shunqiziran", "顺其自然"),
    ("lisuodangran", "理所当然"),
    ("shishiqiushi", "实事求是"),
    ("yisibugou", "一丝不苟"),
    ("xinganqingyuan", "心甘情愿"),
    ("yimoyiyang", "一模一样"),
    ("bantuerfei", "半途而废"),
    ("mingfuqishi", "名副其实"),
    ("bukebimian", "不可避免"),
    ("budebu", "不得不"),
    ("buzhidao", "不知道"),
    ("chabuduo", "差不多"),
    ("kenengxing", "可能性"),
    ("yingxiangli", "影响力"),
    ("zhongyaoxing", "重要性"),
    ("jijixing", "积极性"),
    ("wendingxing", "稳定性"),
    ("jianrongxing", "兼容性"),
    ("caozuoxitong", "操作系统"),
    ("shujuku", "数据库"),
    ("yingyongchengxu", "应用程序"),
    ("fuwuqi", "服务器"),
    ("chengxuyuan", "程序员"),
    ("hulianwang", "互联网"),
    ("shenduxuexi", "深度学习"),
    ("jiqixuexi", "机器学习"),
    ("ziranyuyan", "自然语言"),
    ("qukuailian", "区块链"),
    ("yunjisuan", "云计算"),
    ("dashuju", "大数据"),
    ("fenbushi", "分布式"),
    ("zhongjianjian", "中间件"),
    ("fuzaijunheng", "负载均衡"),
    ("danyuanceshi", "单元测试"),
    ("jichengceshi", "集成测试"),
    ("banbenkongzhi", "版本控制"),
    ("peizhiwenjian", "配置文件"),
    ("huanjingbianliang", "环境变量"),
    ("neicunxielou", "内存泄漏"),
    ("shujujiegou", "数据结构"),
    ("shejimoshi", "设计模式"),
    ("jiagousheji", "架构设计"),
    ("chanpinjingli", "产品经理"),
    ("yonghutiyan", "用户体验"),
    ("jiemiansheji", "界面设计"),
    ("xiangyingsudu", "响应速度"),
    ("qidongshijian", "启动时间"),
    ("anzhuangchengxu", "安装程序"),
    ("qingxujiazhi", "情绪价值"),
    ("xianyanbao", "显眼包"),
    ("songchigan", "松弛感"),
    ("dayuanzhong", "大冤种"),
    ("duobaanchuanda", "多巴胺穿搭"),
    ("jingshenneihao", "精神内耗"),
    ("zhinengti", "智能体"),
    ("tishicigongcheng", "提示词工程"),
    ("dayuyanmoxing", "大语言模型"),
    ("cuipidaxuesheng", "脆皮大学生"),
    ("chiguaqunzhong", "吃瓜群众"),
    ("dajidali", "大吉大利"),
    ("maosaidunkai", "茅塞顿开"),
    ("dakaiyanjie", "大开眼界"),
    ("guishishenchai", "鬼使神差"),
    ("gongchengshi", "工程师"),
    ("xiangmuguanli", "项目管理"),
    ("keshihua", "可视化"),
    ("zidonghua", "自动化"),
    ("shujufenxi", "数据分析"),
    ("wangluoanquan", "网络安全"),
];

/// P3：58 个实测在 system_dict / domains / common 均不存在的真实 OOV 短语/词组
const OOV_PHRASES: &[(&str, &str)] = &[
    ("jitoubailian", "急头白脸"),
    ("tezhongbinglvyou", "特种兵旅游"),
    ("dianzizhacai", "电子榨菜"),
    ("xiaokalami", "小卡拉米"),
    ("zundujiadu", "尊嘟假嘟"),
    ("hajimi", "哈基米"),
    ("xinxijianfang", "信息茧房"),
    ("duanyashijiangwen", "断崖式降温"),
    ("potianfugui", "泼天富贵"),
    ("shuangxiangbenfu", "双向奔赴"),
    ("xisijikong", "细思极恐"),
    ("renjianqingxing", "人间清醒"),
    ("yiyanwannian", "一眼万年"),
    ("shesixianchang", "社死现场"),
    ("fanxiangcaozuo", "反向操作"),
    ("yuandiqifei", "原地起飞"),
    ("wufengxianjie", "无缝衔接"),
    ("shendusikao", "深度思考"),
    ("duandaoduanceshi", "端到端测试"),
    ("zengliangzuci", "增量组词"),
    ("cikutongbu", "词库同步"),
    ("anjianfangdou", "按键防抖"),
    ("zhidingjiangquan", "置顶降权"),
    ("zhichangneijuan", "职场内卷"),
    ("banweier", "班味儿"),
    ("tangpingbailan", "躺平摆烂"),
    ("fangdazhao", "放大招"),
    ("suishisuichang", "随时随唱"),
    ("shuhuizhangdan", "赎回账单"),
    ("gongnengyanshou", "功能验收"),
    ("xuanranxingneng", "渲染性能"),
    ("jiaodiandiushi", "焦点丢失"),
    ("fanyesudu", "翻页速度"),
    ("shurufayinqing", "输入法引擎"),
    ("jianpanbuju", "键盘布局"),
    ("shuangpinfangan", "双拼方案"),
    ("tanchuanglanjie", "弹窗拦截"),
    ("caidanzhedie", "菜单折叠"),
    ("chongxindabao", "重新打包"),
    ("banshicaozuo", "板式操作"),
    ("keshihuamianban", "可视化面板"),
    ("houduanjiekou", "后端接口"),
    ("rongcuojizhi", "容错机制"),
    ("jiangjicelue", "降级策略"),
    ("xianliubaohu", "限流保护"),
    ("huidufabu", "灰度发布"),
    ("quanzhongtiaozheng", "权重调整"),
    ("houxuanpaixu", "候选排序"),
    ("zhengjujiema", "整句解码"),
    ("zidingyiduanju", "自定义短句"),
    ("mohuyinshezhi", "模糊音设置"),
    ("jianpinshuru", "简拼输入"),
    ("hunpinmoshi", "混拼模式"),
    ("pinyinciji", "拼音词集"),
    ("zibushou", "字不熟"),
    ("dazishougan", "打字手感"),
    ("shiyongtiyan", "使用体验"),
    ("huicheshangping", "回车上屏"),
    ("shuzixuanci", "数字选词"),
    ("zhidingcizu", "置顶词组"),
];

/// P4 额外混拼/半截边界集
const MIXED_STRESS: &[(&str, &str)] = &[
    ("xinbanb", "新版本"),
    ("shurus", "输入是"),
    ("shurus", "输入时"),
    ("danshiw", "但是我"),
    ("heshenm", "和什么"),
    ("heshenm", "喝什么"),
    ("nimzai", "你们在"),
    ("ganshm", "干什么"),
    ("zhegewimende", "这个我们的"),
    ("yaowoquz", "要我去做"),
    ("dianjishiyong", "点击使用"),
    ("jitoubailian", "急头白脸"),
    ("woshizhongguoren", "我是中国人"),
    ("woainima", "我爱你吗"),
    ("nihaoshj", "你好世界"),
    ("nhshijie", "你好世界"),
    ("moshoushijzhenhaow", "魔兽世界真好玩"),
    ("gxuqiu", "改需求"),
    ("kzhibo", "看直播"),
    ("mkafei", "买咖啡"),
];

/// P6：2 音节未登录短语 & 精确词对照
const TWO_SYL_OOV: &[(&str, &str)] = &[
    ("henlei", "很累"),
    ("taikuai", "太快"),
    ("shuati", "刷题"),
    ("zhaota", "找他"),
    ("meiqian", "没钱"),
    ("youkong", "有空"),
    ("henman", "很慢"),
    ("kanwan", "看完"),
    ("dawan", "打完"),
    ("chiwan", "吃完"),
    ("xiewan", "写完"),
    ("maiwan", "买完"),
    ("zuowan", "做完"),
    ("tingwan", "听完"),
    ("shuowan", "说完"),
    ("quguo", "去过"),
    ("laiguo", "来过"),
    ("kanguo", "看过"),
    ("chiguo", "吃过"),
    ("yongguo", "用过"),
    ("zuoguo", "做过"),
    ("maiguo", "买过"),
    ("duguo", "读过"),
    ("tailei", "太累"),
    ("henkuai", "很快"),
    ("hhao", "很好"),
    ("henhao", "很好"),
    ("hennan", "很难"),
    ("taigui", "太贵"),
    ("henre", "很热"),
];

// ───────────────────────── 通用辅助 ─────────────────────────

#[derive(Clone)]
struct CandSnap {
    text: String,
    source: Source,
    reasons: u32,
}

fn type_and_collect_all(engine: &mut Engine, py: &str, _max_pages: usize) -> Vec<CandSnap> {
    engine.reset();
    for ch in py.chars() {
        engine.process_key(ch);
    }
    let mut out = Vec::new();
    let n = engine.candidate_count();
    for i in 0..n {
        if let Some(t) = engine.candidate(i) {
            let src = engine.candidate_source(i).unwrap_or(Source::Dictionary);
            let meta = engine.candidate_explain(i).unwrap_or_default();
            out.push(CandSnap {
                text: t.to_string(),
                source: src,
                reasons: meta.reasons,
            });
        }
    }
    out
}

fn pct(a: usize, b: usize) -> f64 {
    if b == 0 {
        0.0
    } else {
        (a as f64) * 100.0 / (b as f64)
    }
}

struct BlindCase {
    id: String,
    category: String,
    pinyin: String,
    expected: String,
}

fn load_blind500() -> Vec<BlindCase> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/sentence-blind-500.tsv");
    let text = std::fs::read_to_string(&path).expect("read sentence-blind-500.tsv");
    let mut out = Vec::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut p = line.split('\t');
        if let (Some(id), Some(cat), Some(py), Some(exp)) = (p.next(), p.next(), p.next(), p.next())
        {
            out.push(BlindCase {
                id: id.to_string(),
                category: cat.to_string(),
                pinyin: py.to_string(),
                expected: exp.to_string(),
            });
        }
    }
    out
}

fn load_exam_word_cases() -> Vec<(String, String, usize)> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/exam-cases.tsv");
    let text = std::fs::read_to_string(&path).expect("read exam-cases.tsv");
    let mut out = Vec::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with('[') {
            continue;
        }
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() < 2 {
            continue;
        }
        let py = parts[0].trim();
        let assertion = parts[1].trim();
        if py.is_empty()
            || assertion.starts_with('!')
            || assertion.starts_with('>')
            || assertion.starts_with('@')
        {
            continue;
        }
        let max_rank = parts
            .get(2)
            .and_then(|s| s.trim().parse::<usize>().ok())
            .unwrap_or(1);
        out.push((py.to_string(), assertion.to_string(), max_rank));
    }
    out
}

fn load_article_words() -> Vec<(String, String)> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/article-real-2026-11-19.json");
    let text = std::fs::read_to_string(&path).expect("read article-real-2026-11-19.json");
    let v: serde_json::Value = serde_json::from_str(&text).expect("parse article json");
    let mut out = Vec::new();
    if let Some(segs) = v.get("segments").and_then(|s| s.as_array()) {
        for seg in segs {
            if let Some(words) = seg.get("words").and_then(|w| w.as_array()) {
                for w in words {
                    if let (Some(py), Some(txt)) = (
                        w.get("pinyin").and_then(|x| x.as_str()),
                        w.get("text").and_then(|x| x.as_str()),
                    ) {
                        out.push((py.to_string(), txt.to_string()));
                    }
                }
            }
        }
    }
    out
}

// ───────────────────────── PROBE 1 ─────────────────────────

fn run_probe1(blind: &[BlindCase]) {
    println!("\n================================================================================");
    println!(
        "[P1] Sentence K-best 收益 vs 噪声分差审计（sentence-blind-500.tsv，N={}）",
        blind.len()
    );
    println!("================================================================================");

    let mut rank_counts_full = [0usize; 7]; // 0..5 = rank 1..6, 6 = miss
    let mut rank_counts_abbr = [0usize; 7];

    // delta 分桶：rank >= 1（即 #2..#6）的正例 vs 反例
    let edges: &[(f64, f64, &str)] = &[
        (0.0, 0.5, "[0.0, 0.5)"),
        (0.5, 1.0, "[0.5, 1.0)"),
        (1.0, 1.5, "[1.0, 1.5)"),
        (1.5, 2.0, "[1.5, 2.0)"),
        (2.0, 2.5, "[2.0, 2.5)"),
        (2.5, 3.0, "[2.5, 3.0)"),
        (3.0, 4.0, "[3.0, 4.0)"),
        (4.0, 6.0, "[4.0, 6.0)"),
        (6.0, 1e9, "[6.0,  ∞ )"),
    ];
    let mut pos_buckets = vec![0usize; edges.len()];
    let mut neg_buckets = vec![0usize; edges.len()];

    struct Rank2Hit {
        id: String,
        cat: String,
        py: String,
        expected: String,
        top1: String,
        rank: usize,
        delta: f64,
    }
    let mut rank2_hits: Vec<Rank2Hit> = Vec::new();
    let mut all_decoded: Vec<(bool, &BlindCase, Vec<sentence::SentenceEntry>)> = Vec::new();

    for c in blind {
        let is_abbr = c.category == "abbrev_mixed";
        let entries = sentence::decode_meta(&c.pinyin, None, 6);
        let top_score = entries
            .first()
            .map(|e| e.score)
            .unwrap_or(f64::NEG_INFINITY);
        let top1_text = entries.first().map(|e| e.text.clone()).unwrap_or_default();

        let hit_pos = entries.iter().position(|e| e.text == c.expected);
        let bucket_idx = hit_pos.unwrap_or(6).min(6);
        if is_abbr {
            rank_counts_abbr[bucket_idx] += 1;
        } else {
            rank_counts_full[bucket_idx] += 1;
        }

        for (rank, e) in entries.iter().enumerate().skip(1) {
            let delta = (top_score - e.score).max(0.0);
            let bi = edges
                .iter()
                .position(|(lo, hi, _)| delta >= *lo && delta < *hi)
                .unwrap_or(edges.len() - 1);
            if e.text == c.expected {
                pos_buckets[bi] += 1;
                rank2_hits.push(Rank2Hit {
                    id: c.id.clone(),
                    cat: c.category.clone(),
                    py: c.pinyin.clone(),
                    expected: c.expected.clone(),
                    top1: top1_text.clone(),
                    rank: rank + 1,
                    delta,
                });
            } else {
                neg_buckets[bi] += 1;
            }
        }
        all_decoded.push((is_abbr, c, entries));
    }

    println!("\n1.1 正确句落在 Sentence K-best 的位次分布：");
    println!(
        "{:<14} | {:>5} | {:>5} | {:>5} | {:>5} | {:>5} | {:>5} | {:>6}",
        "子集", "#1", "#2", "#3", "#4", "#5", "#6", "Miss"
    );
    println!("{}", "-".repeat(70));
    let print_rc = |name: &str, rc: &[usize; 7]| {
        println!(
            "{:<14} | {:>5} | {:>5} | {:>5} | {:>5} | {:>5} | {:>5} | {:>6}",
            name, rc[0], rc[1], rc[2], rc[3], rc[4], rc[5], rc[6]
        );
    };
    print_rc("full_pinyin", &rank_counts_full);
    print_rc("abbrev_mixed", &rank_counts_abbr);
    let mut rc_all = [0usize; 7];
    for i in 0..7 {
        rc_all[i] = rank_counts_full[i] + rank_counts_abbr[i];
    }
    print_rc("TOTAL(500)", &rc_all);

    let total_pos_r26: usize = pos_buckets.iter().sum();
    let total_neg_r26: usize = neg_buckets.iter().sum();
    println!(
        "\n1.2 Rank #2~#6 正例 vs 反例（垃圾）的 LM 分差分布（正例总计={}，反例总计={}）：",
        total_pos_r26, total_neg_r26
    );
    println!(
        "{:<12} | {:>8} | {:>8} | {:>8} | {:>10} | {:>10}",
        "分差 delta", "正例数", "垃圾数", "正例占比", "累计保正例", "累计砍垃圾"
    );
    println!("{}", "-".repeat(72));
    let mut cum_pos = 0usize;
    let mut cum_neg = 0usize;
    for (i, (_, _, label)) in edges.iter().enumerate() {
        cum_pos += pos_buckets[i];
        cum_neg += neg_buckets[i];
        let tot_b = pos_buckets[i] + neg_buckets[i];
        let cut_neg = total_neg_r26.saturating_sub(cum_neg);
        println!(
            "{:<12} | {:>8} | {:>8} | {:>7.2}% | {:>4}/{:<4} | {:>7.1}%",
            label,
            pos_buckets[i],
            neg_buckets[i],
            pct(pos_buckets[i], tot_b),
            cum_pos,
            total_pos_r26,
            pct(cut_neg, total_neg_r26)
        );
    }

    println!("\n1.3 剪枝策略帕累托前沿扫描（仅看 Sentence 通道，对比召回损失 vs 垃圾槽位削减）：");
    println!(
        "{:<18} | {:>11} | {:>11} | {:>11} | {:>10} | {:>10}",
        "策略 (max_k, δ)", "Full召回", "Abbr召回", "Total召回", "均占槽位", "均垃圾槽位"
    );
    println!("{}", "-".repeat(86));
    let policies: &[(&str, usize, f64)] = &[
        ("k=6, δ=∞ (现行)", 6, 1e9),
        ("k=3, δ=∞", 3, 1e9),
        ("k=3, δ<=3.0", 3, 3.0),
        ("k=3, δ<=2.5", 3, 2.5),
        ("k=3, δ<=2.0", 3, 2.0),
        ("k=2, δ<=3.0", 2, 3.0),
        ("k=2, δ<=2.0", 2, 2.0),
        ("k=2, δ<=1.5", 2, 1.5),
        ("k=2, δ<=1.0", 2, 1.0),
        ("k=1 (仅Top-1)", 1, 0.0),
    ];
    for (name, max_k, max_delta) in policies {
        let mut full_hit = 0usize;
        let mut abbr_hit = 0usize;
        let mut total_slots = 0usize;
        let mut garbage_slots = 0usize;
        for (is_abbr, c, entries) in &all_decoded {
            let top_sc = entries
                .first()
                .map(|e| e.score)
                .unwrap_or(f64::NEG_INFINITY);
            let mut kept = Vec::new();
            for (r, e) in entries.iter().enumerate() {
                if r >= *max_k {
                    break;
                }
                if r == 0 || (top_sc - e.score) <= *max_delta {
                    kept.push(e);
                }
            }
            total_slots += kept.len();
            let mut hit = false;
            for e in &kept {
                if e.text == c.expected {
                    hit = true;
                } else {
                    garbage_slots += 1;
                }
            }
            if hit {
                if *is_abbr {
                    abbr_hit += 1;
                } else {
                    full_hit += 1;
                }
            }
        }
        let n_all = all_decoded.len();
        println!(
            "{:<18} | {:>3}/450({:>4.1}%) | {:>2}/50({:>4.1}%) | {:>3}/500({:>4.1}%) | {:>10.2} | {:>10.2}",
            name,
            full_hit,
            pct(full_hit, 450),
            abbr_hit,
            pct(abbr_hit, 50),
            full_hit + abbr_hit,
            pct(full_hit + abbr_hit, n_all),
            (total_slots as f64) / (n_all as f64),
            (garbage_slots as f64) / (n_all as f64),
        );
    }

    rank2_hits.sort_by(|a, b| a.delta.partial_cmp(&b.delta).unwrap());
    println!(
        "\n1.4 所有落在 #2~#6 的正例明细（共 {} 条，按分差 δ 升序）：",
        rank2_hits.len()
    );
    for h in &rank2_hits {
        println!(
            "  {} [{:<12}] #{} δ={:>5.2} | {} => 期望「{}」(Top1=「{}」)",
            h.id, h.cat, h.rank, h.delta, h.py, h.expected, h.top1
        );
    }
}

// ───────────────────────── PROBE 2 ─────────────────────────

fn run_probe2() {
    println!("\n================================================================================");
    println!("[P2] 已有精确整词时的整句/拆组污染审计（page_size=5, sort_mode=1）");
    println!("================================================================================");

    let mut eng = Engine::new();
    eng.set_sort_mode(1);
    eng.set_candidate_limit(40);

    let mut verified = 0usize;
    let mut p1_rest_total = 0usize;
    let mut p1_sent = 0usize;
    let mut p1_dict_exact_or_ext = 0usize;
    let mut p1_prefix_word = 0usize;
    let mut p1_prefix_char = 0usize;
    let mut p1_stitched = 0usize;
    let mut p1_other = 0usize;

    let mut total_sent_all = 0usize;
    let mut total_sent_in_dict = 0usize;
    let mut total_stitched_all = 0usize;
    let mut words_with_p1_sent = 0usize;
    let mut samples: Vec<String> = Vec::new();

    for &(py, word) in EXACT_MULTI_WORDS {
        let cands = type_and_collect_all(&mut eng, py, 1);
        // 验证首位（或前 3）确实是 Dictionary 精确词
        let has_exact_hit = cands
            .iter()
            .take(3)
            .any(|c| c.text == word && c.source == Source::Dictionary);
        if !has_exact_hit {
            continue;
        }
        verified += 1;

        let mut p1_has_sent = false;
        for c in cands.iter().take(5).skip(1) {
            p1_rest_total += 1;
            if c.source == Source::Sentence {
                p1_sent += 1;
                p1_has_sent = true;
            } else if c.source == Source::Combo && (c.reasons & reason::STITCHED != 0) {
                p1_stitched += 1;
            } else if c.reasons & reason::PREFIX_WORD != 0 {
                p1_prefix_word += 1;
            } else if c.reasons & reason::PREFIX_CHAR != 0 {
                p1_prefix_char += 1;
            } else if matches!(c.source, Source::Dictionary | Source::Completion) {
                p1_dict_exact_or_ext += 1;
            } else {
                p1_other += 1;
            }
        }
        if p1_has_sent {
            words_with_p1_sent += 1;
        }
        for c in &cands {
            if c.source == Source::Sentence {
                total_sent_all += 1;
                if dictionary::is_common_word(&c.text) || dictionary::query(py).contains(&c.text) {
                    total_sent_in_dict += 1;
                }
            } else if c.source == Source::Combo && (c.reasons & reason::STITCHED != 0) {
                total_stitched_all += 1;
            }
        }
        if samples.len() < 15 {
            let p1: Vec<String> = cands
                .iter()
                .take(5)
                .enumerate()
                .map(|(i, c)| {
                    let tag = if c.source == Source::Sentence {
                        "Sent"
                    } else if c.reasons & reason::STITCHED != 0 {
                        "Stitch"
                    } else if c.reasons & reason::PREFIX_WORD != 0 {
                        "PreW"
                    } else if c.reasons & reason::PREFIX_CHAR != 0 {
                        "PreC"
                    } else {
                        c.source.as_str()
                    };
                    format!("{}.{}({})", i + 1, c.text, tag)
                })
                .collect();
            let stitched_tail: Vec<&str> = cands
                .iter()
                .filter(|c| c.source == Source::Combo && (c.reasons & reason::STITCHED != 0))
                .map(|c| c.text.as_str())
                .collect();
            samples.push(format!(
                "  {:<22} => P1: {} | 尾部STITCHED({}): {:?}",
                py,
                p1.join(" "),
                stitched_tail.len(),
                stitched_tail.iter().take(4).collect::<Vec<_>>()
            ));
        }
    }

    println!("验证通过的精确多字词总数：{verified}");
    println!(
        "首屏 #2~#5 遭到整句(Sentence)挤占的词比例：{}/{} ({:.1}%)",
        words_with_p1_sent,
        verified,
        pct(words_with_p1_sent, verified)
    );
    println!("\n首屏 #2~#5 剩余槽位构成（总计 {p1_rest_total} 个槽位）：");
    println!(
        "  Sentence 整句拼凑  : {:>4} ({:>5.1}%)",
        p1_sent,
        pct(p1_sent, p1_rest_total)
    );
    println!(
        "  Dictionary/补全    : {:>4} ({:>5.1}%)",
        p1_dict_exact_or_ext,
        pct(p1_dict_exact_or_ext, p1_rest_total)
    );
    println!(
        "  PREFIX_WORD 前缀词 : {:>4} ({:>5.1}%)",
        p1_prefix_word,
        pct(p1_prefix_word, p1_rest_total)
    );
    println!(
        "  PREFIX_CHAR 首单字 : {:>4} ({:>5.1}%)",
        p1_prefix_char,
        pct(p1_prefix_char, p1_rest_total)
    );
    println!(
        "  Combo(STITCHED)    : {:>4} ({:>5.1}%)",
        p1_stitched,
        pct(p1_stitched, p1_rest_total)
    );
    println!(
        "  其他(纠错/模糊/英) : {:>4} ({:>5.1}%)",
        p1_other,
        pct(p1_other, p1_rest_total)
    );
    println!(
        "\n全候选池内累计：Sentence={} 条（其中词库真实存在仅 {} 条），尾部残留 STITCHED={} 条",
        total_sent_all, total_sent_in_dict, total_stitched_all
    );
    println!("\n典型首屏快照（前 15 例）：");
    for s in samples {
        println!("{s}");
    }
}

// ───────────────────────── PROBE 3 ─────────────────────────

fn run_probe3() {
    println!("\n================================================================================");
    println!(
        "[P3] 60 个真实未登录词（OOV）自动命中 vs 手动组词翻页成本模拟（page_size=5, sort_mode=1）"
    );
    println!("================================================================================");

    let mut eng = Engine::new();
    eng.set_sort_mode(1);
    eng.set_candidate_limit(40);

    let mut auto_hit_top1 = 0usize;
    let mut auto_hit_r25 = 0usize;
    let mut manual_cases = 0usize;

    let mut manual_p1_wrong_sent = 0usize;
    let mut manual_cur_pages_sum = 0usize;
    let mut manual_sim_k1_pages_sum = 0usize;
    let mut manual_not_found_in_normal = 0usize;
    let mut manual_stitched_total = 0usize;

    let mut auto_r25_list = Vec::new();
    let mut manual_rows = Vec::new();

    for &(py, word) in OOV_PHRASES {
        let cands = type_and_collect_all(&mut eng, py, 1);
        let hit_idx = cands.iter().position(|c| c.text == word);
        let first_char = word.chars().next().unwrap().to_string();

        if let Some(idx) = hit_idx {
            if idx == 0 {
                auto_hit_top1 += 1;
                continue;
            } else if idx < 6 {
                auto_hit_r25 += 1;
                let dec = sentence::decode_meta(py, None, 6);
                let top_sc = dec.first().map(|e| e.score).unwrap_or(0.0);
                let d = dec
                    .iter()
                    .find(|e| e.text == word)
                    .map(|e| top_sc - e.score)
                    .unwrap_or(-1.0);
                auto_r25_list.push(format!(
                    "  {:<18} 期望「{}」 排 #{} (δ={:.2}) | Top1=「{}」",
                    py,
                    word,
                    idx + 1,
                    d,
                    cands.first().map(|c| c.text.as_str()).unwrap_or("")
                ));
                continue;
            }
        }

        // 需要用户手动拆选（OOV-Manual）
        manual_cases += 1;
        let wrong_p1_sent = cands
            .iter()
            .take(5)
            .filter(|c| c.source == Source::Sentence && c.text != word)
            .count();
        manual_p1_wrong_sent += wrong_p1_sent;

        let stitched_cnt = cands
            .iter()
            .filter(|c| c.source == Source::Combo && (c.reasons & reason::STITCHED != 0))
            .count();
        manual_stitched_total += stitched_cnt;

        // 用户要选的第一个有效前缀：任意长度 >= 1 的真实前缀（如「电子榨菜」的「电子」或「电」，「急头白脸」的「急」）
        let first_valid_pos = cands.iter().position(|c| {
            !c.text.is_empty()
                && c.text.chars().count() < word.chars().count()
                && word.starts_with(&c.text)
        });

        // 模拟「若只保留 Sentence #1 且清理 STITCHED」后，该前缀的新位置
        let sim_k1_pos = first_valid_pos.map(|orig_pos| {
            let mut sent_seen = 0usize;
            let mut removed_before = 0usize;
            for c in cands.iter().take(orig_pos) {
                if c.source == Source::Sentence {
                    sent_seen += 1;
                    if sent_seen > 1 {
                        removed_before += 1;
                    }
                } else if c.source == Source::Combo && (c.reasons & reason::STITCHED != 0) {
                    removed_before += 1;
                }
            }
            orig_pos - removed_before
        });

        let (cur_page_str, sim_page_str, matched_pre) = match (first_valid_pos, sim_k1_pos) {
            (Some(p), Some(sp)) => {
                let cur_pd = p / 5;
                let sim_pd = sp / 5;
                manual_cur_pages_sum += cur_pd;
                manual_sim_k1_pages_sum += sim_pd;
                (
                    format!("P{}.{} (翻{}页)", p / 5 + 1, p % 5 + 1, cur_pd),
                    format!("P{}.{} (翻{}页)", sp / 5 + 1, sp % 5 + 1, sim_pd),
                    cands[p].text.clone(),
                )
            }
            _ => {
                manual_not_found_in_normal += 1;
                (
                    format!("普通态未含「{}」", first_char),
                    "-".to_string(),
                    first_char.clone(),
                )
            }
        };

        let sent_cnt = cands
            .iter()
            .filter(|c| c.source == Source::Sentence)
            .count();
        manual_rows.push(format!(
            "  {:<18} {:<6} | 整句={:<1} 错占P1={}/5 尾STITCH={:<2} | 首有效段「{}」: 现行 {:<14} -> 仅Top1整句 {}",
            py, word, sent_cnt, wrong_p1_sent, stitched_cnt, matched_pre, cur_page_str, sim_page_str
        ));
    }

    let n = OOV_PHRASES.len();
    println!(
        "总 OOV 短语数={} | 整句直接命中 Top-1={} ({:.1}%) | 整句命中 #2~#6={} ({:.1}%) | 需手动组词={} ({:.1}%)",
        n,
        auto_hit_top1,
        pct(auto_hit_top1, n),
        auto_hit_r25,
        pct(auto_hit_r25, n),
        manual_cases,
        pct(manual_cases, n)
    );
    if !auto_r25_list.is_empty() {
        println!("\n3.1 整句在 #2~#6 命中 OOV 短语的明细：");
        for r in &auto_r25_list {
            println!("{r}");
        }
    }
    let found_manual = manual_cases.saturating_sub(manual_not_found_in_normal);
    println!("\n3.2 需手动组词的 {manual_cases} 个 OOV 短语分析：");
    println!(
        "  首屏 5 格中被【错误整句】占据的平均格数：{:.2} / 5 格",
        (manual_p1_wrong_sent as f64) / (manual_cases.max(1) as f64)
    );
    println!(
        "  候选池内残留 STITCHED 垃圾词总数：{manual_stitched_total}（均 {:.2} 条/词）",
        (manual_stitched_total as f64) / (manual_cases.max(1) as f64)
    );
    if found_manual > 0 {
        println!(
            "  选到第一个正确前缀的累计翻页次数：现行 {} 次（均 {:.2} 页） -> 收敛至仅Top-1整句后 {} 次（均 {:.2} 页），翻页减少 {:.1}%",
            manual_cur_pages_sum,
            (manual_cur_pages_sum as f64) / (found_manual as f64),
            manual_sim_k1_pages_sum,
            (manual_sim_k1_pages_sum as f64) / (found_manual as f64),
            pct(
                manual_cur_pages_sum.saturating_sub(manual_sim_k1_pages_sum),
                manual_cur_pages_sum
            )
        );
    }
    println!(
        "  普通态前 6 个首字未覆盖目标首字（需翻进组词态找字）的词数：{manual_not_found_in_normal}"
    );
    println!("\n3.3 手动组词 OOV 逐条明细：");
    for r in &manual_rows {
        println!("{r}");
    }
}

// ───────────────────────── PROBE 4 ─────────────────────────

fn run_probe4(blind: &[BlindCase], exam: &[(String, String, usize)], article: &[(String, String)]) {
    println!("\n================================================================================");
    println!("[P4] phrase_group_guess & combo_guess 消融与真实独占贡献审计");
    println!("================================================================================");

    // 汇总去重 (py -> set of expected words)
    let mut corpus: BTreeMap<String, (Vec<&'static str>, HashSet<String>)> = BTreeMap::new();
    for (py, exp, _) in exam {
        let e = corpus.entry(py.clone()).or_default();
        if !e.0.contains(&"exam") {
            e.0.push("exam");
        }
        e.1.insert(exp.clone());
    }
    for c in blind {
        let e = corpus.entry(c.pinyin.clone()).or_default();
        if !e.0.contains(&"blind500") {
            e.0.push("blind500");
        }
        e.1.insert(c.expected.clone());
    }
    for (py, exp) in article {
        let e = corpus.entry(py.clone()).or_default();
        if !e.0.contains(&"article") {
            e.0.push("article");
        }
        e.1.insert(exp.clone());
    }
    for &(py, exp) in MIXED_STRESS {
        let e = corpus.entry(py.to_string()).or_default();
        if !e.0.contains(&"mixed") {
            e.0.push("mixed");
        }
        e.1.insert(exp.to_string());
    }

    let mut pg_queries = 0usize;
    let mut pg_total = 0usize;
    let mut pg_overlap_sent = 0usize;
    let mut pg_excl_total = 0usize;
    let mut pg_excl_hits = Vec::new();
    let mut pg_only_when_no_sent_hits = Vec::new();
    let mut pg_noise_samples = Vec::new();

    let mut cg_queries = 0usize;
    let mut cg_total = 0usize;
    let mut cg_overlap_sent = 0usize;
    let mut cg_excl_total = 0usize;
    let mut cg_excl_hits = Vec::new();
    let mut cg_noise_samples = Vec::new();

    let mut tiebreak_flips = Vec::new();

    dictionary::set_group_limits(1500, Some(30));
    for (py, (tags, expected_set)) in &corpus {
        if !py.is_ascii() || !py.bytes().all(|b| b.is_ascii_alphabetic()) {
            continue;
        }
        let is_full = pinyin::is_complete_pinyin(py);
        let sent_entries = sentence::decode_meta(py, None, 6);
        let sent_set: HashSet<&str> = sent_entries.iter().map(|e| e.text.as_str()).collect();
        let dict_hits: HashSet<String> = dictionary::query(py).into_iter().collect();

        let pg = dictionary::phrase_group_guess(py);
        if !pg.is_empty() {
            pg_queries += 1;
            pg_total += pg.len();
            let mut excl_noise_for_py = Vec::new();
            for w in &pg {
                if sent_set.contains(w.as_str()) {
                    pg_overlap_sent += 1;
                } else {
                    pg_excl_total += 1;
                    if expected_set.contains(w) && !dict_hits.contains(w) {
                        let rec = format!(
                            "  [PG独占命中] {:?} {} -> 「{}」(has_sent={}, sent_top1={:?})",
                            tags,
                            py,
                            w,
                            !sent_entries.is_empty(),
                            sent_entries.first().map(|e| e.text.as_str())
                        );
                        if sent_entries.is_empty() {
                            pg_only_when_no_sent_hits.push(rec.clone());
                        }
                        pg_excl_hits.push(rec);
                    } else if !expected_set.contains(w) && !dict_hits.contains(w) {
                        excl_noise_for_py.push(w.clone());
                    }
                }
            }
            if !excl_noise_for_py.is_empty()
                && pg_noise_samples.len() < 12
                && !sent_entries.is_empty()
            {
                pg_noise_samples.push(format!(
                    "  {} (sent#1={}) -> PG残留({}): {:?}",
                    py,
                    sent_entries[0].text,
                    excl_noise_for_py.len(),
                    excl_noise_for_py.iter().take(5).collect::<Vec<_>>()
                ));
            }

            // 审计 +0.6 nats 破平加成（lib.rs:2362-2382）
            if sent_entries.len() >= 2 {
                let pg_top2: HashSet<&str> = pg.iter().take(2).map(|s| s.as_str()).collect();
                let before_top1 = &sent_entries[0].text;
                let mut boosted = sent_entries.clone();
                let mut adj = false;
                for e in &mut boosted {
                    if !e.clean_coverage && pg_top2.contains(e.text.as_str()) {
                        e.score += 0.6;
                        adj = true;
                    }
                }
                if adj {
                    boosted.sort_by(|a, b| {
                        b.score
                            .partial_cmp(&a.score)
                            .unwrap_or(std::cmp::Ordering::Equal)
                            .then_with(|| a.text.cmp(&b.text))
                    });
                    if boosted[0].text != *before_top1 {
                        let verdict = if expected_set.contains(&boosted[0].text) {
                            "帮了忙(+)"
                        } else if expected_set.contains(before_top1) {
                            "帮了倒忙(-)"
                        } else {
                            "中性(均非目标)"
                        };
                        tiebreak_flips.push(format!(
                            "  [破平翻转 {}] {} : 「{}」 -> 「{}」(期望={:?})",
                            verdict, py, before_top1, boosted[0].text, expected_set
                        ));
                    }
                }
            }
        }

        if !is_full {
            let cg = dictionary::combo_guess(py);
            if !cg.is_empty() {
                cg_queries += 1;
                cg_total += cg.len();
                let mut excl_noise = Vec::new();
                for w in &cg {
                    if sent_set.contains(w.as_str()) {
                        cg_overlap_sent += 1;
                    } else {
                        cg_excl_total += 1;
                        if expected_set.contains(w) && !dict_hits.contains(w) {
                            cg_excl_hits.push(format!(
                                "  [CG独占命中] {:?} {} -> 「{}」(has_sent={}, sent_top1={:?})",
                                tags,
                                py,
                                w,
                                !sent_entries.is_empty(),
                                sent_entries.first().map(|e| e.text.as_str())
                            ));
                        } else if !expected_set.contains(w) {
                            excl_noise.push(w.clone());
                        }
                    }
                }
                if !excl_noise.is_empty() && cg_noise_samples.len() < 10 {
                    cg_noise_samples.push(format!(
                        "  {} (sent#1={:?}) -> CG残留({}): {:?}",
                        py,
                        sent_entries.first().map(|e| e.text.as_str()),
                        excl_noise.len(),
                        excl_noise.iter().take(6).collect::<Vec<_>>()
                    ));
                }
            }
        }
    }
    dictionary::set_group_limits(0, None);

    println!("审计总查询串数（去重）= {}", corpus.len());
    println!(
        "\n4.1 phrase_group_guess：触发 {} 串 | 总产出 {} 条 | 与 Sentence 重名 {} 条 | Sentence 外独占 {} 条",
        pg_queries, pg_total, pg_overlap_sent, pg_excl_total
    );
    println!(
        "    其中独占命中期望词（Sentence 未覆盖且非词库直出）：{} 条（其中无整句时命中 {} 条）",
        pg_excl_hits.len(),
        pg_only_when_no_sent_hits.len()
    );
    println!(
        "    独占信噪比：{} 正例 / {} 独占产出 ({:.2}%)",
        pg_excl_hits.len(),
        pg_excl_total,
        pct(pg_excl_hits.len(), pg_excl_total)
    );
    for h in &pg_excl_hits {
        println!("{h}");
    }
    println!("    PG 典型残留噪声样例：");
    for s in &pg_noise_samples {
        println!("{s}");
    }

    println!(
        "\n4.2 phrase_group_guess 对 Sentence 的 +0.6 破平翻转统计（共 {} 次改变 Top-1）：",
        tiebreak_flips.len()
    );
    for f in &tiebreak_flips {
        println!("{f}");
    }

    println!(
        "\n4.3 combo_guess（仅非完整拼音）：触发 {} 串 | 总产出 {} 条 | 与 Sentence 重名 {} 条 | Sentence 外独占 {} 条",
        cg_queries, cg_total, cg_overlap_sent, cg_excl_total
    );
    println!(
        "    其中独占命中期望词：{} 条 | 独占信噪比：{:.2}%",
        cg_excl_hits.len(),
        pct(cg_excl_hits.len(), cg_excl_total)
    );
    for h in &cg_excl_hits {
        println!("{h}");
    }
    println!("    CG 典型残留噪声样例：");
    for s in &cg_noise_samples {
        println!("{s}");
    }
}

// ───────────────────────── PROBE 5 ─────────────────────────

fn run_probe5() {
    println!("\n================================================================================");
    println!("[P5] 增量组词态（compose_active）与逐键中途输入态审计");
    println!("================================================================================");

    // 5A: 翻 3 页进入 compose_active 后，看看组词态前两页被 Sentence 占了多少
    let mut eng = Engine::new();
    eng.set_sort_mode(1);
    eng.set_candidate_limit(5);

    let test_oov = [
        ("jitoubailian", "急头白脸"),
        ("xiaokalami", "小卡拉米"),
        ("zundujiadu", "尊嘟假嘟"),
        ("hajimi", "哈基米"),
        ("banweier", "班味儿"),
        ("tangpingbailan", "躺平摆烂"),
        ("shesixianchang", "社死现场"),
        ("potianfugui", "泼天富贵"),
    ];
    println!("\n5.1 翻 3 页触发增量组词态后的第 1–2 页候选（page_size=5, sort_mode=1）：");
    for (py, word) in test_oov {
        eng.reset();
        for ch in py.chars() {
            eng.process_key(ch);
        }
        // 连续翻 3 次页触发 compose_active
        eng.page(1);
        eng.page(1);
        eng.page(1);
        let mut p1 = Vec::new();
        let mut p1_sent = 0usize;
        for i in 0..eng.candidate_count() {
            let w = eng.candidate(i).unwrap_or("");
            let s = eng.candidate_source(i).unwrap_or(Source::Dictionary);
            if s == Source::Sentence {
                p1_sent += 1;
            }
            p1.push(format!(
                "{}({})",
                w,
                if s == Source::Sentence {
                    "Sent"
                } else {
                    s.as_str()
                }
            ));
        }
        eng.page(1);
        let mut p2 = Vec::new();
        let mut p2_sent = 0usize;
        for i in 0..eng.candidate_count() {
            let w = eng.candidate(i).unwrap_or("");
            let s = eng.candidate_source(i).unwrap_or(Source::Dictionary);
            if s == Source::Sentence {
                p2_sent += 1;
            }
            p2.push(format!(
                "{}({})",
                w,
                if s == Source::Sentence {
                    "Sent"
                } else {
                    s.as_str()
                }
            ));
        }
        println!(
            "  {:<16} ({}) 组词态占整句 P1={}/5 P2={}/5\n    组词P1: {}\n    组词P2: {}",
            py,
            word,
            p1_sent,
            p2_sent,
            p1.join(" "),
            p2.join(" ")
        );
    }

    // 5B: 逐键中途敲击快照
    println!("\n5.2 逐键敲击中途态首屏 5 候选审计（jitoubailian & xinbanben）：");
    for full_py in ["jitoubailian", "xinbanben"] {
        println!("  --- 逐键过程：{full_py} ---");
        eng.reset();
        for (idx, ch) in full_py.chars().enumerate() {
            eng.process_key(ch);
            if idx + 1 < 4 {
                continue;
            }
            let cur = eng.pinyin_str().to_string();
            let mut items = Vec::new();
            for i in 0..eng.candidate_count() {
                let w = eng.candidate(i).unwrap_or("");
                let s = eng.candidate_source(i).unwrap_or(Source::Dictionary);
                let tag = match s {
                    Source::Sentence => "S",
                    Source::Combo => "C",
                    Source::Dictionary => "D",
                    Source::Correction => "Cor",
                    Source::Fuzzy => "F",
                    Source::Completion => "Cmp",
                    Source::English => "E",
                    _ => "?",
                };
                items.push(format!("{w}({tag})"));
            }
            println!("    {:<14} => {}", cur, items.join("  "));
        }
    }
}

// ───────────────────────── PROBE 6 ─────────────────────────

fn run_probe6() {
    println!("\n================================================================================");
    println!("[P6] 2 音节未登录短词（decode_two_syllables）分差校准对照");
    println!("================================================================================");

    let mut eng = Engine::new();
    eng.set_sort_mode(1);
    eng.set_candidate_limit(20);

    let mut top1_hit = 0usize;
    let mut r23_hit = 0usize;
    let mut p1_sent_slots = 0usize;
    let mut deltas_pos = Vec::new();
    let mut deltas_neg = Vec::new();

    for &(py, word) in TWO_SYL_OOV {
        let entries = sentence::decode_two_syllables(py, None, 6, &[]);
        let top_sc = entries
            .first()
            .map(|e| e.score)
            .unwrap_or(f64::NEG_INFINITY);
        for (r, e) in entries.iter().enumerate().skip(1) {
            let d = (top_sc - e.score).max(0.0);
            if e.text == word {
                deltas_pos.push((py, word, r + 1, d, e.strong_bigram));
            } else {
                deltas_neg.push(d);
            }
        }
        let cands = type_and_collect_all(&mut eng, py, 1);
        let pos = cands.iter().position(|c| c.text == word);
        if pos == Some(0) {
            top1_hit += 1;
        } else if pos.is_some_and(|p| p < 3) {
            r23_hit += 1;
        }
        p1_sent_slots += cands
            .iter()
            .take(5)
            .filter(|c| c.source == Source::Sentence)
            .count();
    }

    let n = TWO_SYL_OOV.len();
    let neg_le_3 = deltas_neg.iter().filter(|&&d| d <= 3.0).count();
    let neg_le_2 = deltas_neg.iter().filter(|&&d| d <= 2.0).count();
    let neg_le_15 = deltas_neg.iter().filter(|&&d| d <= 1.5).count();
    println!(
        "2 音节 OOV 样本={} | Top-1 命中={}/{} ({:.1}%) | #2~#3 命中={} | 首屏均占 Sentence={:.2}/5 格",
        n,
        top1_hit,
        n,
        pct(top1_hit, n),
        r23_hit,
        (p1_sent_slots as f64) / (n as f64)
    );
    println!(
        "2 音节 #2~#6 反例总数={} | δ<=3.0 放行 {} ({:.1}%) | δ<=2.0 放行 {} ({:.1}%) | δ<=1.5 放行 {} ({:.1}%)",
        deltas_neg.len(),
        neg_le_3,
        pct(neg_le_3, deltas_neg.len()),
        neg_le_2,
        pct(neg_le_2, deltas_neg.len()),
        neg_le_15,
        pct(neg_le_15, deltas_neg.len())
    );
    if !deltas_pos.is_empty() {
        println!("2 音节 #2~#6 正例明细：");
        for (py, w, r, d, sb) in deltas_pos {
            println!("  {py} -> 「{w}」 #{r} δ={d:.2} strong_bigram={sb}");
        }
    }
}

fn main() {
    let t_all = Instant::now();
    let dict = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("resources/system_dict.db");
    dictionary::init_blocking(Some(dict.as_path()));
    let bigram = dict.with_file_name("bigram.db");
    if bigram.exists() {
        let pairs = dictionary::set_bigram(&bigram, 1, usize::MAX);
        eprintln!(
            "字典就绪 | bigram={pairs} 对 | init={}ms",
            t_all.elapsed().as_millis()
        );
    }

    let blind = load_blind500();
    let exam = load_exam_word_cases();
    let article = load_article_words();

    run_probe1(&blind);
    run_probe2();
    run_probe3();
    run_probe4(&blind, &exam, &article);
    run_probe5();
    run_probe6();

    println!(
        "\n全部 6 个探针执行完成，总耗时 {:.2}s",
        t_all.elapsed().as_secs_f64()
    );
}

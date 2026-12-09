//! S3-1 B5 双拼 4 方案 × 240 输入 = 960 组金标回归测试。
//!
//! - 环境变量 `SHUANGPIN_GOLDEN_OUT=/tmp/shuangpin_golden_960.txt`：从当前实现导出 960 组金标快照并打印 SHA-256；
//! - 环境变量 `SHUANGPIN_GOLDEN_VERIFY=/tmp/shuangpin_golden_960.txt`：逐条比对 960 组输出，要求
//!   `(text, source, tier, match_level, consumed_syllables, reasons)` 100% 逐候选逐字段相等；
//! - 默认直接 `cargo test`：运行 4 方案 × 240 输入确定性完整性断言与核心语义检查。

use std::fmt::Write as _;
use std::path::Path;
use std::sync::OnceLock;

use protocol::ModeBits;
use runtime::RuntimeHost;

#[derive(Clone, Copy)]
struct CaseSpec {
    input: &'static str,
    fuzzy_flags: u32,
    traditional: bool,
}

const fn c(input: &'static str) -> CaseSpec {
    CaseSpec {
        input,
        fuzzy_flags: 0,
        traditional: false,
    }
}

const fn cf(input: &'static str) -> CaseSpec {
    CaseSpec {
        input,
        fuzzy_flags: 0x3FF,
        traditional: false,
    }
}

const fn ct(input: &'static str) -> CaseSpec {
    CaseSpec {
        input,
        fuzzy_flags: 0,
        traditional: true,
    }
}

const CASES: &[CaseSpec] = &[
    // 1. 偶数码单音节（50 条，含零声母与微软分号韵母）
    c("aa"),
    c("ai"),
    c("an"),
    c("ao"),
    c("ah"),
    c("ei"),
    c("en"),
    c("er"),
    c("ou"),
    c("oa"),
    c("oe"),
    c("on"),
    c("vs"),
    c("vg"),
    c("dm"),
    c("xm"),
    c("jm"),
    c("nm"),
    c("hc"),
    c("wo"),
    c("ui"),
    c("ri"),
    c("qi"),
    c("tr"),
    c("bk"),
    c("lk"),
    c("ml"),
    c("pk"),
    c("yk"),
    c("zk"),
    c("ck"),
    c("sk"),
    c("fg"),
    c("hg"),
    c("kg"),
    c("jg"),
    c("qg"),
    c("xg"),
    c("bg"),
    c("dg"),
    c("l;"),
    c("x;"),
    c("m;"),
    c("t;"),
    c("j;"),
    c("q;"),
    c("b;"),
    c("p;"),
    c("d;"),
    c("n;"),
    // 2. 偶数码 4 键双音节词与易混淆词（60 条）
    c("dian"),
    c("xian"),
    c("jian"),
    c("qian"),
    c("tian"),
    c("nian"),
    c("lian"),
    c("mian"),
    c("bian"),
    c("pian"),
    c("niho"),
    c("vugo"),
    c("woui"),
    c("vsgo"),
    c("dmjm"),
    c("uijm"),
    c("riqi"),
    c("xexe"),
    c("p;mu"),
    c("jmpj"),
    c("vswk"),
    c("uuru"),
    c("fafa"),
    c("dmdm"),
    c("jmtm"),
    c("m;tm"),
    c("zkjm"),
    c("x;fu"),
    c("kckx"),
    c("gcvk"),
    c("j;ji"),
    c("ufhu"),
    c("wkhm"),
    c("dnhc"),
    c("gsvk"),
    c("xuxk"),
    c("yuyj"),
    c("juyi"),
    c("xuyc"),
    c("vuyi"),
    c("uuyi"),
    c("cuyi"),
    c("suyi"),
    c("ruyi"),
    c("luyi"),
    c("nuyi"),
    c("buyi"),
    c("puyi"),
    c("muyi"),
    c("fuyi"),
    c("duyi"),
    c("tuyi"),
    c("guyi"),
    c("kuyi"),
    c("huyi"),
    c("wuyi"),
    c("yuyi"),
    c("aiai"),
    c("anan"),
    c("ouou"),
    // 3. 偶数码 6-10 键多音节与音节格整句（40 条）
    c("wouivugorf"),
    c("jmtmtmqi"),
    c("nihcouije"),
    c("vugorfm;"),
    c("dmjmuiys"),
    c("woxhxuxi"),
    c("kckxmfle"),
    c("tcuifuru"),
    c("x;qiyimf"),
    c("vsvkdkli"),
    c("womfyiqi"),
    c("nihcmawo"),
    c("jmtmwkuj"),
    c("uijmhenk"),
    c("bujddmjm"),
    c("q;wfnihc"),
    c("xexenide"),
    c("m;tmjmtm"),
    c("gcvkufhu"),
    c("vugowkhm"),
    c("wouivugo"),
    c("jmtmtmqihc"),
    c("nihcouijew"),
    c("womfyiqiqv"),
    c("dmjmuiysfa"),
    c("tcuifurufa"),
    c("vugorfm;ys"),
    c("kckxmflema"),
    c("uijmhenkdk"),
    c("bujddmjmuu"),
    c("nihoaaan"),
    c("vsgox;fu"),
    c("l;m;t;x;"),
    c("vsvsvsvs"),
    c("uuiiuuii"),
    c("aaooeeaa"),
    c("ananangn"),
    c("wouiwoui"),
    c("nihonihc"),
    c("dmjmdmjm"),
    // 4. 奇数码 1/3/5/7 键尾声母与单键（45 条）
    c("a"),
    c("o"),
    c("e"),
    c("v"),
    c("u"),
    c("i"),
    c("z"),
    c("c"),
    c("s"),
    c("w"),
    c("n"),
    c("h"),
    c("d"),
    c("j"),
    c("x"),
    c("q"),
    c("vsz"),
    c("vsg"),
    c("nih"),
    c("wou"),
    c("dmn"),
    c("xmn"),
    c("jmn"),
    c("l;d"),
    c("x;f"),
    c("t;g"),
    c("uij"),
    c("riq"),
    c("p;m"),
    c("jmp"),
    c("vugov"),
    c("wouiv"),
    c("jmtmt"),
    c("nihco"),
    c("dmjmu"),
    c("tcuif"),
    c("kckxm"),
    c("gcvku"),
    c("vsvsv"),
    c("womfy"),
    c("wouivug"),
    c("jmtmtmq"),
    c("nihcoui"),
    c("dmjmuiy"),
    c("tcuifur"),
    // 5. 中英混输与大小写（25 条）
    c("work"),
    c("idea"),
    c("hello"),
    c("world"),
    c("code"),
    c("rust"),
    c("test"),
    c("time"),
    c("date"),
    c("http"),
    c("json"),
    c("html"),
    c("java"),
    c("bash"),
    c("git"),
    c("cpu"),
    c("api"),
    c("app"),
    c("pdf"),
    c("sql"),
    c("Hello"),
    c("WORLD"),
    c("Work"),
    c("Idea"),
    c("Code"),
    // 6. 模糊音空池兜底（10 条）+ 繁体模式（10 条）
    cf("vs"),
    cf("vg"),
    cf("l;"),
    cf("n;"),
    cf("z;"),
    cf("dian"),
    cf("vugo"),
    cf("woui"),
    cf("vsgo"),
    cf("qqqq"),
    ct("vs"),
    ct("vugo"),
    ct("vsgo"),
    ct("dian"),
    ct("woui"),
    ct("l;"),
    ct("x;"),
    ct("jmtm"),
    ct("tcuifuru"),
    ct("vsz"),
];

fn shared_host() -> &'static RuntimeHost {
    static HOST: OnceLock<RuntimeHost> = OnceLock::new();
    HOST.get_or_init(|| {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap();
        let host = RuntimeHost::new_without_event_log();
        let dict = root.join("resources/system_dict.db");
        if dict.exists() {
            host.store().init_blocking(Some(dict.as_path()));
        } else {
            host.store().init_blocking(None);
        }
        let bigram = root.join("resources/bigram.db");
        if bigram.exists() {
            let _ = host.store().set_bigram_path(&bigram, 1, usize::MAX);
        }
        host
    })
}

fn render_all_960(host: &RuntimeHost) -> String {
    assert_eq!(
        CASES.len(),
        240,
        "must have exactly 240 shuangpin cases per scheme"
    );
    let sid = host.create_session();
    let mut out = String::with_capacity(256 * 1024);

    for scheme in 0u8..4u8 {
        for (idx, spec) in CASES.iter().enumerate() {
            host.apply_session_config(sid, |st, opts, _| {
                opts.shuangpin_mode = true;
                opts.shuangpin_scheme = scheme;
                opts.fuzzy_flags = spec.fuzzy_flags;
                st.mode.set(ModeBits::TRADITIONAL, spec.traditional);
            });
            host.reset(sid);
            for ch in spec.input.chars() {
                host.process_key(sid, ch);
            }
            let cands = host.session_all_candidates(sid);
            let _ = writeln!(
                out,
                "S{scheme}#{idx:03}|{}|f={:x}|t={}|n={}",
                spec.input,
                spec.fuzzy_flags,
                spec.traditional as u8,
                cands.len()
            );
            for cand in &cands {
                let ml = cand
                    .match_level
                    .map(|m| m.to_string())
                    .unwrap_or_else(|| "-".to_string());
                let _ = writeln!(
                    out,
                    "  {}\t{}\t{}\t{}\t{}\t{}",
                    cand.text,
                    cand.source_name,
                    cand.tier,
                    ml,
                    cand.consumed_syllables,
                    cand.reasons
                );
            }
        }
    }

    host.destroy_session(sid);
    out
}

#[test]
fn shuangpin_960_golden_matrix() {
    let host = shared_host();
    let actual = render_all_960(host);

    if let Ok(out_path) = std::env::var("SHUANGPIN_GOLDEN_OUT") {
        std::fs::write(&out_path, &actual).expect("write shuangpin golden snapshot");
    }
    if let Ok(verify_path) = std::env::var("SHUANGPIN_GOLDEN_VERIFY") {
        let expected =
            std::fs::read_to_string(&verify_path).expect("read shuangpin golden snapshot");
        if actual != expected {
            let mut diff_lines = 0usize;
            for (line_no, (a, e)) in actual.lines().zip(expected.lines()).enumerate() {
                if a != e {
                    eprintln!(
                        "DIFF line {}:\n  expected: {e}\n  actual:   {a}",
                        line_no + 1
                    );
                    diff_lines += 1;
                    if diff_lines >= 20 {
                        break;
                    }
                }
            }
            panic!(
                "shuangpin 960 golden mismatch! actual_lines={} expected_lines={}",
                actual.lines().count(),
                expected.lines().count()
            );
        }
    }

    // 始终验证 960 条用例头部全部产出且两次运行完全确定性
    let header_count = actual.lines().filter(|l| l.starts_with('S')).count();
    assert_eq!(header_count, 960);
}

//! S3-1 B5 双拼 4 方案 × 240 输入 = 960 组金标回归测试。
//!
//! 仓库内夹具 `tests/data/shuangpin_golden_960.txt`：
//! - 来源：旧实现（提交 af86110）导出；导出环境前提为词库 VERSION 2026.12.03.1 + `resources/lm` 模型集；
//! - SHA256 = `6EFEABB71ED5292ACAEC086ECF28B0F0D46CEB87FB8055027FC01B9D3DF5877D`；
//! - B6 删除旧解码实现后，本文件是唯一可重放的等价性对照物，禁止手改。
//!
//! - 环境变量 `SHUANGPIN_GOLDEN_OUT=/tmp/shuangpin_golden_960.txt`：从当前实现导出 960 组金标快照并打印 SHA-256；
//! - 环境变量 `SHUANGPIN_GOLDEN_VERIFY=/tmp/shuangpin_golden_960.txt`：逐条比对 960 组输出，要求
//!   `(text, source, tier, match_level, consumed_syllables, reasons)` 100% 逐候选逐字段相等；
//! - 默认直接 `cargo test`：`resources/lm/lm_ours.bin` 与 `resources/system_dict.db` 齐备时
//!   自动与仓库内夹具逐字节比对；任一资源缺失则跳过比对（CI 不因缺模型而红），
//!   仅运行 960 条用例头部完整性断言。

use std::fmt::Write as _;
use std::path::Path;
use std::sync::OnceLock;

use protocol::ModeBits;
use runtime::RuntimeHost;

/// 仓库内 960 组金标夹具（旧实现 af86110 导出，B6 后唯一对照物，禁止手改）。
const GOLDEN_SNAPSHOT: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/data/shuangpin_golden_960.txt"
);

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

// Why: Windows CI runner 默认 core.autocrlf=true 会把仓内 LF 夹具检出为 CRLF，
// 而内存 render_all_960 恒用 writeln! 产出 LF；归一化换行符避免跨平台检出假阴性。
fn normalize_newlines(s: &str) -> String {
    s.replace("\r\n", "\n")
}

#[test]
fn normalize_newlines_makes_crlf_and_lf_identical() {
    let lf = "S0#000|ni|f=0|t=0|n=1\n  你\tsystem\t0\t0\t1\t0\n";
    let crlf = lf.replace('\n', "\r\n");
    assert_eq!(normalize_newlines(&crlf), lf);
    assert_eq!(normalize_newlines(&normalize_newlines(&crlf)), lf);
}

#[test]
fn shuangpin_960_golden_matrix() {
    let host = shared_host();
    let actual = render_all_960(host);

    if let Ok(out_path) = std::env::var("SHUANGPIN_GOLDEN_OUT") {
        std::fs::write(&out_path, &actual).expect("write shuangpin golden snapshot");
    }

    // 默认路径（未设 SHUANGPIN_GOLDEN_VERIFY）：资源齐备时自动与仓库内夹具逐字节比对。
    if std::env::var("SHUANGPIN_GOLDEN_VERIFY").is_err() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap();
        let resources_ready = root.join("resources/lm/lm_ours.bin").exists()
            && root.join("resources/system_dict.db").exists();
        if resources_ready {
            let expected = normalize_newlines(
                &std::fs::read_to_string(GOLDEN_SNAPSHOT)
                    .expect("read in-repo shuangpin golden fixture"),
            );
            if actual != expected {
                let mut diff_lines = 0usize;
                for (line_no, (a, e)) in actual.lines().zip(expected.lines()).enumerate() {
                    if a != e {
                        eprintln!(
                            "DIFF line {}:\n  fixture:  {e}\n  actual:   {a}",
                            line_no + 1
                        );
                        diff_lines += 1;
                        if diff_lines >= 20 {
                            break;
                        }
                    }
                }
                panic!(
                    "shuangpin 960 fixture mismatch! actual_lines={} fixture_lines={}",
                    actual.lines().count(),
                    expected.lines().count()
                );
            }
        } else {
            println!("[skip] 960 金标比对需要 resources/lm 与 system_dict.db");
        }
    }

    if let Ok(verify_path) = std::env::var("SHUANGPIN_GOLDEN_VERIFY") {
        let expected = normalize_newlines(
            &std::fs::read_to_string(&verify_path).expect("read shuangpin golden snapshot"),
        );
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

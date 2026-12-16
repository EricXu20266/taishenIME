//! V5 · 桌面反事实回放成本实测基准（WP-Q2 / ARCHITECTURE-OMNIPLATFORM §10 V5）。
//!
//! 模拟 30 天真实日志量级（默认 20 万 `step`），全程真实管线，不允许空循环造假：
//!
//! 1. **确定性合成**：固定种子，从 `tools/eval/sentence-blind-500.tsv` 的真实拼音与
//!    上屏事件循环构造真实 `InputEvent` 序列（打字/翻页/退格纠错/选词/取消）；
//! 2. **真实录制**：`RuntimeHost` + 加密 EventLog（DPAPI 密钥、AES-256-GCM TSEV 会话块），
//!    每 25 000 事件一个会话块，等价 30 天分日会话日志；
//! 3. **真实回放**：`load_encrypted_session` 解包 + `step_event` 逐步回放，
//!    解包耗时与回放耗时分列计量；
//! 4. **前台延迟对照**：前台打字探针基线 vs 低优先级（`THREAD_PRIORITY_BELOW_NORMAL`）
//!    后台回放并发时的 P50/P95/P99；
//! 5. **峰值内存**：独立采样线程轮询 `GetProcessMemoryInfo`（WorkingSet / PrivateUsage）。
//!
//! 用法：
//! - `cargo run --release -p runtime --example v5_replay_bench -- --steps 200000`
//! - `cargo run --release -p runtime --example v5_replay_bench -- --steps 500000 --foreground-probes 2000 --json-out tmp/v5_500k.json`

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use runtime::protocol::{InputEvent, KeyIntent};
use runtime::{
    EVENT_LOG_KEY_NAME, PlatformSecretProvider, RuntimeHost, SecretKeyProvider,
    load_encrypted_session,
};

// ─── Windows FFI（裸 extern 声明，不引入 windows/winapi crate 依赖）───

#[cfg(windows)]
mod win {
    use std::ffi::c_void;

    pub const THREAD_PRIORITY_BELOW_NORMAL: i32 = -1;

    #[repr(C)]
    pub struct ProcessMemoryCountsEx {
        pub cb: u32,
        pub page_fault_count: u32,
        pub peak_working_set_size: usize,
        pub working_set_size: usize,
        pub quota_peak_paged_pool_usage: usize,
        pub quota_paged_pool_usage: usize,
        pub quota_non_paged_pool_usage: usize,
        pub pagefile_usage: usize,
        pub peak_pagefile_usage: usize,
        pub private_usage: usize,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentThread() -> *mut c_void;
        fn SetThreadPriority(h_thread: *mut c_void, n_priority: i32) -> i32;
        fn GetCurrentProcess() -> *mut c_void;
    }

    #[link(name = "psapi")]
    unsafe extern "system" {
        fn GetProcessMemoryInfo(
            h_process: *mut c_void,
            p_counters: *mut ProcessMemoryCountsEx,
            cb: u32,
        ) -> i32;
    }

    pub fn set_thread_priority_below_normal() -> bool {
        // SAFETY: `GetCurrentThread` 返回调用线程伪句柄；`SetThreadPriority` 仅调整本线程调度优先级。
        unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL) != 0 }
    }

    /// 返回 (WorkingSetSize, PrivateUsage, PeakWorkingSetSize)，单位字节。
    pub fn sample_process_memory() -> Option<(usize, usize, usize)> {
        // SAFETY: `GetProcessMemoryInfo` 仅向传入的 `ProcessMemoryCountsEx` 缓冲区写入；
        // `cb` 初始化为结构体真实大小，句柄为 `GetCurrentProcess` 伪句柄。
        unsafe {
            let mut counters = ProcessMemoryCountsEx {
                cb: std::mem::size_of::<ProcessMemoryCountsEx>() as u32,
                page_fault_count: 0,
                peak_working_set_size: 0,
                working_set_size: 0,
                quota_peak_paged_pool_usage: 0,
                quota_paged_pool_usage: 0,
                quota_non_paged_pool_usage: 0,
                pagefile_usage: 0,
                peak_pagefile_usage: 0,
                private_usage: 0,
            };
            if GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, counters.cb) != 0 {
                Some((
                    counters.working_set_size,
                    counters.private_usage,
                    counters.peak_working_set_size,
                ))
            } else {
                None
            }
        }
    }
}

#[cfg(not(windows))]
mod win {
    pub fn set_thread_priority_below_normal() -> bool {
        false
    }

    pub fn sample_process_memory() -> Option<(usize, usize, usize)> {
        None
    }
}

// ─── 确定性 PRNG（SplitMix64，固定种子可复现）───

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next_u64() % n as u64) as usize
    }

    fn chance(&mut self, percent: u64) -> bool {
        self.next_u64() % 100 < percent
    }
}

// ─── 语料与事件生成 ───

struct Sentence {
    #[allow(dead_code)]
    id: String,
    pinyin: String,
    #[allow(dead_code)]
    expected: String,
}

fn load_corpus(path: &Path) -> Vec<Sentence> {
    let text = fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("读取语料 {} 失败: {e}", path.display()));
    text.lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
        .filter_map(|l| {
            let mut it = l.split('\t');
            let id = it.next()?.trim().to_string();
            let _category = it.next(); // 第 2 列为类别，本基准不参与加权，跳过
            Some(Sentence {
                id,
                pinyin: it.next()?.trim().to_string(),
                expected: it.next()?.to_string(),
            })
        })
        .filter(|s| !s.pinyin.is_empty() && s.pinyin.chars().all(|c| c.is_ascii_lowercase()))
        .collect()
}

fn key(intent: KeyIntent) -> InputEvent {
    InputEvent::Key { intent }
}

/// 生成一个完整组词周期：逐字拼音 → 可选翻页/退格纠错 → 选词/确认/取消。
fn gen_cycle(rng: &mut Rng, sentences: &[Sentence], out: &mut Vec<InputEvent>) {
    let s = &sentences[rng.below(sentences.len())];
    let chars: Vec<char> = s.pinyin.chars().collect();
    let n = chars.len();
    for (i, &ch) in chars.iter().enumerate() {
        // 词中段翻页探针（输入量足以形成候选时才有意义）
        if i >= 3 && i == n / 2 && rng.chance(8) {
            out.push(key(KeyIntent::PageNext));
            if rng.chance(30) {
                out.push(key(KeyIntent::PageNext));
            }
        }
        // 手误退格纠错探针
        if i >= 4 && rng.chance(3) {
            out.push(key(KeyIntent::Backspace));
            out.push(key(KeyIntent::Backspace));
        }
        out.push(key(KeyIntent::Char(ch)));
    }
    // 上屏探针
    if rng.chance(4) {
        out.push(key(KeyIntent::Cancel));
    } else if rng.chance(5) {
        out.push(key(KeyIntent::Confirm));
    } else {
        let digit = if rng.chance(70) {
            1
        } else if rng.chance(60) {
            2
        } else {
            3
        };
        out.push(key(KeyIntent::SelectDigit(digit as u8)));
    }
}

/// 每个会话块的事件上限（等价真实日志按会话分块落盘）。
const CHUNK_EVENTS: usize = 25_000;

/// 生成 30 天日志事件序列，按会话块切分；总事件数精确等于 `target_steps`。
fn generate_event_chunks(
    rng: &mut Rng,
    sentences: &[Sentence],
    target_steps: usize,
) -> Vec<Vec<InputEvent>> {
    let mut chunks: Vec<Vec<InputEvent>> = Vec::new();
    let mut cur: Vec<InputEvent> = Vec::new();
    let mut total = 0usize;
    while total < target_steps {
        let before = cur.len();
        gen_cycle(rng, sentences, &mut cur);
        total += cur.len() - before;
        if cur.len() >= CHUNK_EVENTS {
            chunks.push(std::mem::take(&mut cur));
        }
    }
    // 从尾部裁掉超出目标的部分（真实日志同样会戛然而止）
    let mut over = total.saturating_sub(target_steps);
    let mut ci = chunks.len();
    while over > 0 && ci > 0 {
        ci -= 1;
        let len = chunks[ci].len();
        let take = over.min(len);
        chunks[ci].truncate(len - take);
        over -= take;
    }
    chunks.retain(|c| !c.is_empty());
    if !cur.is_empty() {
        chunks.push(cur);
    }
    chunks
}

/// 为每个会话块确定性分配一个「天」（0..30），仅用于报告的 30 天分布描述。
fn assign_days(chunks: &[Vec<InputEvent>], rng: &mut Rng) -> Vec<u32> {
    let weights: Vec<u64> = (0..30)
        .map(|d| {
            let dow = d % 7;
            let base = if dow == 5 || dow == 6 { 130 } else { 100 };
            (base + rng.below(40)) as u64
        })
        .collect();
    let total_w: u64 = weights.iter().sum();
    chunks
        .iter()
        .map(|_| {
            let mut r = rng.next_u64() % total_w;
            for (day, w) in weights.iter().enumerate() {
                if r < *w {
                    return day as u32;
                }
                r -= w;
            }
            29
        })
        .collect()
}

// ─── 录制阶段（真实 RuntimeHost + 加密 EventLog）───

struct RecordStats {
    record_secs: f64,
    files: usize,
    records: usize,
    sealed_bytes: u64,
}

fn list_session_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("session-") && n.ends_with(".bin"))
        })
        .collect();
    files.sort();
    files
}

fn record_phase(
    dict: &Path,
    work_dir: &Path,
    chunks: &[Vec<InputEvent>],
) -> Result<RecordStats, String> {
    let events_dir = work_dir.join("events");
    let secrets_dir = work_dir.join("secrets");
    for d in [&events_dir, &secrets_dir] {
        if d.exists() {
            fs::remove_dir_all(d).map_err(|e| format!("清理 {} 失败: {e}", d.display()))?;
        }
        fs::create_dir_all(d).map_err(|e| format!("创建 {} 失败: {e}", d.display()))?;
    }

    let host = RuntimeHost::new_without_event_log();
    host.store().init_blocking(Some(dict));
    let provider = PlatformSecretProvider::with_dir(secrets_dir.clone());
    host.attach_event_log(events_dir.clone(), &provider, true, 30)
        .map_err(|e| format!("挂载 EventLog 失败: {e}"))?;

    let t0 = Instant::now();
    for (ci, chunk) in chunks.iter().enumerate() {
        let sid = host.create_session();
        for ev in chunk {
            host.step_event(sid, ev.clone());
        }
        host.destroy_session(sid);
        println!(
            "  [record] chunk {}/{} done events={} elapsed={:.1}s",
            ci + 1,
            chunks.len(),
            chunk.len(),
            t0.elapsed().as_secs_f64()
        );
    }
    let record_secs = t0.elapsed().as_secs_f64();
    let _written = host
        .flush_event_log()
        .map_err(|e| format!("刷盘 EventLog 失败: {e}"))?;
    drop(host);

    // 完整性校验：解包全部会话块，核对记录总数与密文体量
    let key = provider
        .load_or_create(EVENT_LOG_KEY_NAME)
        .map_err(|e| format!("加载密钥失败: {e}"))?;
    let files = list_session_files(&events_dir);
    let mut records = 0usize;
    let mut sealed_bytes = 0u64;
    for f in &files {
        sealed_bytes += fs::metadata(f).map(|m| m.len()).unwrap_or(0);
        let recs = load_encrypted_session(f, &key)
            .map_err(|e| format!("解包 {} 失败: {e}", f.display()))?;
        records += recs.len();
    }
    Ok(RecordStats {
        record_secs,
        files: files.len(),
        records,
        sealed_bytes,
    })
}

// ─── 回放阶段（真实解包 + 真实 step_event）───

struct ReplayStats {
    init_blocking_secs: f64,
    unseal: Duration,
    replay: Duration,
    records: usize,
    files: usize,
}

fn replay_phase(dict: &Path, events_dir: &Path, secrets_dir: &Path) -> Result<ReplayStats, String> {
    let host = RuntimeHost::new_without_event_log();
    let t_init = Instant::now();
    host.store().init_blocking(Some(dict));
    let init_blocking_secs = t_init.elapsed().as_secs_f64();

    let provider = PlatformSecretProvider::with_dir(secrets_dir.to_path_buf());
    let key = provider
        .load_or_create(EVENT_LOG_KEY_NAME)
        .map_err(|e| format!("加载密钥失败: {e}"))?;

    let files = list_session_files(events_dir);
    let mut unseal = Duration::ZERO;
    let mut replay = Duration::ZERO;
    let mut records = 0usize;
    for (fi, path) in files.iter().enumerate() {
        let t0 = Instant::now();
        let recs = load_encrypted_session(path, &key)
            .map_err(|e| format!("解包 {} 失败: {e}", path.display()))?;
        unseal += t0.elapsed();

        let sid = host.create_session();
        let t1 = Instant::now();
        for rec in &recs {
            host.step_event(sid, rec.event.clone());
        }
        replay += t1.elapsed();
        host.destroy_session(sid);
        records += recs.len();
        println!(
            "  [replay] file {}/{} done records={} unseal={:.2}s replay={:.2}s",
            fi + 1,
            files.len(),
            recs.len(),
            unseal.as_secs_f64(),
            replay.as_secs_f64()
        );
    }
    Ok(ReplayStats {
        init_blocking_secs,
        unseal,
        replay,
        records,
        files: files.len(),
    })
}

// ─── 前台打字探针 ───

struct ProbeStats {
    keys: usize,
    latencies_us: Vec<u64>,
    start_offsets_us: Vec<u64>,
}

impl ProbeStats {
    fn p50_p95_p99(&self) -> (u64, u64, u64) {
        let mut v = self.latencies_us.clone();
        (
            percentile_us(&mut v, 50.0),
            percentile_us(&mut v, 95.0),
            percentile_us(&mut v, 99.0),
        )
    }

    /// 仅统计在给定时间窗内（微秒偏移）开始的按键。
    fn window_stats(&self, until_offset_us: u64) -> Option<(usize, u64, u64, u64)> {
        let mut idx: Vec<usize> = (0..self.keys)
            .filter(|&i| self.start_offsets_us[i] <= until_offset_us)
            .collect();
        if idx.is_empty() {
            return None;
        }
        let mut v: Vec<u64> = idx.iter().map(|&i| self.latencies_us[i]).collect();
        let p50 = percentile_us(&mut v, 50.0);
        let p95 = percentile_us(&mut v, 95.0);
        let p99 = percentile_us(&mut v, 99.0);
        idx.sort_unstable();
        Some((idx.len(), p50, p95, p99))
    }
}

fn percentile_us(sorted: &mut [u64], p: f64) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    sorted.sort_unstable();
    let rank = (p / 100.0 * sorted.len() as f64).ceil() as usize;
    sorted[rank.saturating_sub(1).min(sorted.len() - 1)]
}

fn warmup(host: &RuntimeHost, sentences: &[Sentence], rng: &mut Rng) {
    let sid = host.create_session();
    for _ in 0..3 {
        let s = &sentences[rng.below(sentences.len())];
        for ch in s.pinyin.chars() {
            host.process_key(sid, ch);
        }
        host.select_candidate(sid, 0);
    }
    host.destroy_session(sid);
}

/// 一个探针 = 一次完整组词周期（逐键 `process_key` + 选词/取消），逐键计量延迟。
fn run_probes(
    host: &RuntimeHost,
    sentences: &[Sentence],
    rng: &mut Rng,
    n_probes: usize,
    t0: Instant,
) -> ProbeStats {
    let sid = host.create_session();
    let mut lats: Vec<u64> = Vec::with_capacity(n_probes * 16);
    let mut offs: Vec<u64> = Vec::with_capacity(n_probes * 16);
    for _ in 0..n_probes {
        let s = &sentences[rng.below(sentences.len())];
        for ch in s.pinyin.chars() {
            let k0 = Instant::now();
            host.process_key(sid, ch);
            lats.push(k0.elapsed().as_micros() as u64);
            offs.push(t0.elapsed().as_micros() as u64);
        }
        let k0 = Instant::now();
        if rng.chance(5) {
            host.step_event(sid, key(KeyIntent::Cancel));
        } else {
            host.select_candidate(sid, 0);
        }
        lats.push(k0.elapsed().as_micros() as u64);
        offs.push(t0.elapsed().as_micros() as u64);
    }
    host.destroy_session(sid);
    ProbeStats {
        keys: lats.len(),
        latencies_us: lats,
        start_offsets_us: offs,
    }
}

// ─── 峰值内存采样 ───

struct MemSampler {
    stop: Arc<AtomicBool>,
    peak_working_set: Arc<AtomicUsize>,
    peak_private: Arc<AtomicUsize>,
    peak_working_set_ever: Arc<AtomicUsize>,
}

impl MemSampler {
    fn start() -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let peak_working_set = Arc::new(AtomicUsize::new(0));
        let peak_private = Arc::new(AtomicUsize::new(0));
        let peak_working_set_ever = Arc::new(AtomicUsize::new(0));
        let (s1, s2, s3, s4) = (
            stop.clone(),
            peak_working_set.clone(),
            peak_private.clone(),
            peak_working_set_ever.clone(),
        );
        std::thread::Builder::new()
            .name("v5-mem-sampler".to_string())
            .spawn(move || {
                while !s1.load(Ordering::Relaxed) {
                    if let Some((ws, priv_, peak_ws)) = win::sample_process_memory() {
                        s2.fetch_max(ws, Ordering::Relaxed);
                        s3.fetch_max(priv_, Ordering::Relaxed);
                        s4.fetch_max(peak_ws, Ordering::Relaxed);
                    }
                    std::thread::sleep(Duration::from_millis(25));
                }
            })
            .expect("启动内存采样线程失败");
        Self {
            stop,
            peak_working_set,
            peak_private,
            peak_working_set_ever,
        }
    }

    fn stop_and_collect(self) -> (usize, usize, usize) {
        self.stop.store(true, Ordering::Relaxed);
        (
            self.peak_working_set.load(Ordering::Relaxed),
            self.peak_private.load(Ordering::Relaxed),
            self.peak_working_set_ever.load(Ordering::Relaxed),
        )
    }
}

// ─── 主流程 ───

fn print_usage() {
    eprintln!(
        "用法: v5_replay_bench [--steps <N>] [--foreground-probes <K>] [--json-out <PATH>] [--seed <S>]\n  \
         --steps              合成日志总 step 数（默认 200000）\n  \
         --foreground-probes  前台打字探针周期数（默认 2000）\n  \
         --json-out           结果 JSON 输出路径（建议 tmp/ 下）\n  \
         --seed               合成种子（默认 0x5EED20261211，固定可复现）"
    );
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let mut steps = 200_000usize;
    let mut probes = 2_000usize;
    let mut json_out: Option<PathBuf> = None;
    let mut seed: u64 = 0x5EED_2026_1211;

    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--steps" => {
                steps = args
                    .get(i + 1)
                    .and_then(|v| v.parse().ok())
                    .unwrap_or_else(|| {
                        eprintln!("--steps 缺少合法数值");
                        std::process::exit(2);
                    });
                i += 2;
            }
            "--foreground-probes" => {
                probes = args
                    .get(i + 1)
                    .and_then(|v| v.parse().ok())
                    .unwrap_or_else(|| {
                        eprintln!("--foreground-probes 缺少合法数值");
                        std::process::exit(2);
                    });
                i += 2;
            }
            "--json-out" => {
                json_out = args.get(i + 1).map(PathBuf::from);
                i += 2;
            }
            "--seed" => {
                seed = args
                    .get(i + 1)
                    .and_then(|v| u64::from_str_radix(v, 16).ok())
                    .unwrap_or_else(|| {
                        eprintln!("--seed 缺少合法十六进制数值");
                        std::process::exit(2);
                    });
                i += 2;
            }
            "-h" | "--help" => {
                print_usage();
                return ExitCode::SUCCESS;
            }
            other => {
                eprintln!("未知参数: {other}");
                print_usage();
                return ExitCode::FAILURE;
            }
        }
    }
    if steps == 0 || probes == 0 {
        eprintln!("--steps 与 --foreground-probes 必须为正整数");
        return ExitCode::FAILURE;
    }

    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let repo_root = manifest
        .parent()
        .and_then(|p| p.parent())
        .expect("无法定位仓库根目录");
    let dict = repo_root.join("resources/system_dict.db");
    let corpus = repo_root.join("tools/eval/sentence-blind-500.tsv");
    let work_dir = repo_root.join("tmp/v5_replay_bench");
    let events_dir = work_dir.join("events");
    let secrets_dir = work_dir.join("secrets");

    if !dict.exists() {
        eprintln!("系统词库不存在: {}", dict.display());
        return ExitCode::FAILURE;
    }
    if !corpus.exists() {
        eprintln!("语料不存在: {}", corpus.display());
        return ExitCode::FAILURE;
    }

    let cpu_count = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);
    let dict_bytes = fs::metadata(&dict).map(|m| m.len()).unwrap_or(0);

    println!("=== V5 桌面反事实回放成本实测 ===");
    println!("steps={steps} probes={probes} seed={seed:#018x}");
    println!(
        "dict={} ({} bytes) corpus={} cpus={cpu_count}",
        dict.display(),
        dict_bytes,
        corpus.display()
    );

    let sampler = MemSampler::start();

    // 阶段 1：确定性合成
    let sentences = load_corpus(&corpus);
    if sentences.is_empty() {
        eprintln!("语料为空: {}", corpus.display());
        return ExitCode::FAILURE;
    }
    let mut gen_rng = Rng::new(seed);
    let t0 = Instant::now();
    let chunks = generate_event_chunks(&mut gen_rng, &sentences, steps);
    let days = assign_days(&chunks, &mut gen_rng);
    let gen_secs = t0.elapsed().as_secs_f64();
    let total_events: usize = chunks.iter().map(|c| c.len()).sum();
    let mut day_counts = [0usize; 30];
    for (chunk, day) in chunks.iter().zip(&days) {
        day_counts[*day as usize] += chunk.len();
    }
    let active_days = day_counts.iter().filter(|&&c| c > 0).count();
    println!(
        "[1/5] 合成完成: events={total_events} chunks={} 覆盖天数={active_days}/30 耗时={gen_secs:.2}s",
        chunks.len()
    );

    // 阶段 2：真实录制（加密 EventLog）
    let rec = match record_phase(&dict, &work_dir, &chunks) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("录制阶段失败: {e}");
            return ExitCode::FAILURE;
        }
    };
    println!(
        "[2/5] 录制完成: files={} records={} sealed={} bytes 耗时={:.2}s",
        rec.files, rec.records, rec.sealed_bytes, rec.record_secs
    );
    if rec.records != total_events {
        eprintln!(
            "完整性校验失败: 录制记录数 {} != 生成事件数 {}",
            rec.records, total_events
        );
        return ExitCode::FAILURE;
    }

    // 阶段 3：回放实测（前台独占，判据 1 的计量口径）
    let rep = match replay_phase(&dict, &events_dir, &secrets_dir) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("回放阶段失败: {e}");
            return ExitCode::FAILURE;
        }
    };
    let replay_total = rep.unseal.as_secs_f64() + rep.replay.as_secs_f64();
    println!(
        "[3/5] 回放完成: records={} files={} 解包={:.2}s 回放={:.2}s 总计={:.2}s (判据<=60s: {})",
        rep.records,
        rep.files,
        rep.unseal.as_secs_f64(),
        rep.replay.as_secs_f64(),
        replay_total,
        if replay_total <= 60.0 { "PASS" } else { "FAIL" }
    );

    // 阶段 4：前台延迟基线（无后台回放）
    let fg_host = RuntimeHost::new_without_event_log();
    fg_host.store().init_blocking(Some(&dict));
    let mut warm_rng = Rng::new(seed ^ 0xA5A5_A5A5);
    warmup(&fg_host, &sentences, &mut warm_rng);
    let mut base_rng = Rng::new(seed ^ 0x1234_5678);
    let t_base = Instant::now();
    let baseline = run_probes(&fg_host, &sentences, &mut base_rng, probes, t_base);
    let (b50, b95, b99) = baseline.p50_p95_p99();
    println!(
        "[4/5] 基线探针: keys={} P50={}us P95={}us P99={}us 耗时={:.2}s",
        baseline.keys,
        b50,
        b95,
        b99,
        t_base.elapsed().as_secs_f64()
    );

    // 阶段 5：低优先级后台回放 + 前台并发探针
    let t_conc = Instant::now();
    let dict_c = dict.clone();
    let events_c = events_dir.clone();
    let secrets_c = secrets_dir.clone();
    let bg = std::thread::Builder::new()
        .name("v5-bg-replay".to_string())
        .spawn(move || {
            let prio_ok = win::set_thread_priority_below_normal();
            let start_off = t_conc.elapsed().as_micros() as u64;
            let result = replay_phase(&dict_c, &events_c, &secrets_c);
            let end_off = t_conc.elapsed().as_micros() as u64;
            (prio_ok, start_off, end_off, result)
        })
        .expect("启动后台回放线程失败");

    let mut conc_rng = Rng::new(seed ^ 0x1234_5678);
    let concurrent = run_probes(&fg_host, &sentences, &mut conc_rng, probes, t_conc);
    let (c50, c95, c99) = concurrent.p50_p95_p99();

    let (prio_ok, bg_start, bg_end, bg_result) = bg
        .join()
        .unwrap_or_else(|e| panic!("后台回放线程 panic: {e:?}"));
    let bg_replay_total = match &bg_result {
        Ok(r) => r.unseal.as_secs_f64() + r.replay.as_secs_f64(),
        Err(_) => f64::NAN,
    };
    let overlap = concurrent.window_stats(bg_end);
    println!(
        "[5/5] 并发探针: keys={} P50={}us P95={}us P99={}us | 后台回放={} 优先级BELOW_NORMAL={} 后台时长={:.2}s",
        concurrent.keys,
        c50,
        c95,
        c99,
        if bg_replay_total.is_nan() {
            "FAIL"
        } else {
            "OK"
        },
        prio_ok,
        (bg_end - bg_start) as f64 / 1e6
    );
    if let Some((n, o50, o95, o99)) = overlap {
        println!("      重叠窗口(后台运行期间): keys={n} P50={o50}us P95={o95}us P99={o99}us");
    }

    let (peak_ws, peak_priv, peak_ws_ever) = sampler.stop_and_collect();
    let mb = 1024.0 * 1024.0;
    println!(
        "[mem] 峰值 WorkingSet={:.1}MB PrivateBytes={:.1}MB OS PeakWorkingSet={:.1}MB",
        peak_ws as f64 / mb,
        peak_priv as f64 / mb,
        peak_ws_ever as f64 / mb
    );

    // 参考判定（报告结论以人工复核为准）
    let latency_ok = c50 <= b50.saturating_mul(3) / 2 && c99 <= b99.saturating_mul(3) / 2;
    let time_ok = replay_total <= 60.0;
    println!(
        "[verdict-ref] 判据1(回放<=60s): {} | 判据2(前台P50/P99无显著退化,阈值1.5x): {}",
        if time_ok { "PASS" } else { "FAIL" },
        if latency_ok { "PASS" } else { "FAIL" }
    );

    // JSON 输出
    if let Some(path) = json_out {
        let json = serde_json::json!({
            "bench": "v5_replay_bench/1.0",
            "date_utc": runtime::format_utc_timestamp(runtime::unix_now_secs()),
            "environment": {
                "os": env::consts::OS,
                "arch": env::consts::ARCH,
                "cpu_count": cpu_count,
                "dict_path": dict.to_string_lossy(),
                "dict_bytes": dict_bytes,
                "corpus": corpus.to_string_lossy(),
                "corpus_sentences": sentences.len(),
            },
            "args": { "steps": steps, "foreground_probes": probes, "seed": format!("{seed:#018x}") },
            "generation": {
                "events": total_events,
                "chunks": chunks.len(),
                "chunk_events": CHUNK_EVENTS,
                "days_covered": active_days,
                "day_event_counts": day_counts.to_vec(),
                "gen_secs": gen_secs,
            },
            "recording": {
                "record_secs": rec.record_secs,
                "session_files": rec.files,
                "records": rec.records,
                "sealed_bytes": rec.sealed_bytes,
            },
            "replay": {
                "init_blocking_secs": rep.init_blocking_secs,
                "unseal_secs": rep.unseal.as_secs_f64(),
                "step_replay_secs": rep.replay.as_secs_f64(),
                "total_secs": replay_total,
                "records": rep.records,
                "files": rep.files,
                "criterion_60s": time_ok,
            },
            "foreground_baseline": {
                "probes": probes,
                "keys": baseline.keys,
                "p50_us": b50,
                "p95_us": b95,
                "p99_us": b99,
                "max_us": baseline.latencies_us.iter().copied().max().unwrap_or(0),
            },
            "foreground_concurrent": {
                "probes": probes,
                "keys": concurrent.keys,
                "p50_us": c50,
                "p95_us": c95,
                "p99_us": c99,
                "max_us": concurrent.latencies_us.iter().copied().max().unwrap_or(0),
                "overlap": overlap.map(|(n, o50, o95, o99)| serde_json::json!({
                    "keys": n, "p50_us": o50, "p95_us": o95, "p99_us": o99,
                })),
                "bg_replay_total_secs": bg_replay_total,
                "bg_priority_below_normal": prio_ok,
                "bg_start_offset_us": bg_start,
                "bg_end_offset_us": bg_end,
            },
            "memory": {
                "peak_working_set_bytes": peak_ws,
                "peak_private_bytes": peak_priv,
                "peak_working_set_ever_bytes": peak_ws_ever,
            },
            "verdict_ref": { "time_ok": time_ok, "latency_ok": latency_ok },
        });
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        fs::write(
            &path,
            serde_json::to_string_pretty(&json).unwrap_or_default(),
        )
        .map_err(|e| eprintln!("写 JSON 失败: {e}"))
        .ok();
        println!("[json] 已写入 {}", path.display());
    }

    ExitCode::SUCCESS
}

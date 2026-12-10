//! 纯 Rust 零拷贝字级神经语言模型推理引擎（`TSNL0001` v1）。
//!
//! 设计要点（对齐 `docs/ARCHITECTURE-OMNIPLATFORM.md` §3.7 / N5 与 `docs/modules/rescore/FIXED-POINT-SPEC.md`）：
//! - **No external inference dependencies**: uses `dict::mapped::{Backing, ContainerView}` and `rescore`；
//! - **强校验防呆（Fail-Closed）**：加载期严格校验魔数、版本、64B 对齐、张量维度与字节数、`vocab_sha256`，
//!   绝不 `unwrap` / `panic`；
//! - **全链路零浮点定点推理（默认路径，S1-2）**：全部矩阵乘与非线性算子委托 `#![no_std]` `rescore` 执行
//!   （`W8G32 + A8G32`、`Q16.16` 激活流、`LogProb` 输出），跨 `x86_64 AVX2 / aarch64 NEON / Scalar` 逐位一致；
//! - **旧容器向后兼容**：继续零崩溃加载 `FP32 / I8PerRow / Hybrid F16+I8G32 / I8G32 / W8A8` 全部 5 种容器，
//!   旧格式在加载期一次性纯整数重定量为 W8G32，运行时仍走全定点路径；
//! - **前缀 Trie 批量重排 + 跨按键 LRU 缓存**：共享前缀与 KV / `h_norm` / `log_Z` 状态跨按键复用，
//!   新增目标字仅需 O(d) 补算内积且与批量投影逐位相等；
//! - **过渡回滚门控**：旧版浮点推理路径保留在 `#[cfg(feature = "legacy_float_neural_lm")]` 后（默认关闭）。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use dict::mapped::{Backing, ContainerView};

/// 神经 LM 零拷贝容器魔数（v1 格式）。
pub const NEURAL_CONTAINER_MAGIC: &[u8; 8] = b"TSNL0001";
/// 神经 LM 零拷贝容器版本号。
pub const NEURAL_CONTAINER_VERSION: u32 = 1;

/// 段类型标识（`TSNL0001`）。
pub const SEC_NL_META: u32 = 40;
pub const SEC_NL_VOCAB: u32 = 41;
pub const SEC_NL_WEIGHTS: u32 = 42;

/// 架构枚举（对齐 `tools/lm_train/export_tsnl.py`）。
pub const ARCH_TRANSFORMER: u32 = 1;
pub const ARCH_GRU: u32 = 2;

/// 量化方案枚举。
pub const QUANT_FP32: u32 = 0;
pub const QUANT_INT8_PER_ROW_SYM: u32 = 1;
pub const QUANT_HYBRID_FP16_I8G32: u32 = 2;
pub const QUANT_INT8_G32_SYM: u32 = 3;
/// 全链路零浮点定点 W8A8 分组 32 维对称量化（S1-2）。
pub const QUANT_W8A8_G32_FIXED: u32 = 4;

/// 张量存储类型枚举。
pub const DTYPE_F32: u32 = 0;
pub const DTYPE_I8_PER_ROW_SYM: u32 = 1;
pub const DTYPE_F16: u32 = 2;
pub const DTYPE_I8_G32_SYM: u32 = 3;

/// 分组量化步长（与 AVX2 4×f32x8 对齐）。
pub const GROUP_SIZE_G32: usize = 32;

/// 固定特殊符号 ID（与 `tools/lm_train/vocab.py` 严格一致）。
pub const PAD_ID: u16 = 0;
pub const BOS_ID: u16 = 1;
pub const EOS_ID: u16 = 2;
pub const UNK_ID: u16 = 3;

/// 生产默认熔断节点上限（手册 §7.3）。
pub const DEFAULT_MAX_TRIE_NODES: usize = 128;
/// 生产默认跨按键前缀 LRU 槽位数（`E5 d=256, L=2` 约 2.7 MB <= 4 MB 硬上限）。
pub const DEFAULT_LRU_CAPACITY: usize = 512;
/// 传入神经 LM 的已上屏上文最大汉字数（保证 `1 + ctx + 30 <= max_seq_len(64)`，永不触发左截断回退）。
pub const MAX_NEURAL_CONTEXT_CHARS: usize = 16;

/// 全局只读神经 LM 单例：`None` 表示未启用、文件缺失或校验失败（静默回退纯 n-gram）。
static NEURAL_LM: OnceLock<Option<NeuralLm>> = OnceLock::new();
/// 全局单线程复用推理会话（承载 512 槽跨按键 LRU，仅在 `neural_lm_weight_milli > 0` 首次打分时惰性分配）。
static GLOBAL_SESSION: OnceLock<Mutex<Option<NeuralLmSession>>> = OnceLock::new();
/// 紧急环境变量熔断开关：`TS_NEURAL_LM_OFF` 存在时强制关闭。
static NEURAL_ENABLED: OnceLock<bool> = OnceLock::new();

#[inline]
fn env_enabled() -> bool {
    *NEURAL_ENABLED.get_or_init(|| std::env::var_os("TS_NEURAL_LM_OFF").is_none())
}

/// `TAISHEN_NEURAL_LM_FILE` 覆盖策略（对齐 `lm::LmOverride`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NeuralLmOverride {
    /// 未设置或为空：尝试读取 `<lm_dir>/neural_lm.bin`，缺文件时静默降级纯 n-gram。
    Default,
    /// `off` / `none` / `0`（不区分大小写）：显式禁用神经 LM。
    Disabled,
    /// 显式指定 `TSNL0001` 容器路径：**fail-closed**，打开或校验失败绝不静默回退默认文件。
    File(PathBuf),
}

/// 纯解析函数：将 `TAISHEN_NEURAL_LM_FILE` 原始字符串解析为覆盖策略。
pub fn parse_neural_lm_override(raw: Option<&str>) -> NeuralLmOverride {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return NeuralLmOverride::Default;
    };
    if s.eq_ignore_ascii_case("off")
        || s.eq_ignore_ascii_case("none")
        || s.eq_ignore_ascii_case("0")
    {
        NeuralLmOverride::Disabled
    } else {
        NeuralLmOverride::File(PathBuf::from(s))
    }
}

/// 提取已上屏前文的尾部连续汉字（上限 [`MAX_NEURAL_CONTEXT_CHARS`]），
/// 句末标点或英文结尾返回空串，确保不将非汉字噪声送入字级 LM 且绝不记录日志。
pub fn sanitize_context(prev: Option<&str>) -> String {
    let Some(s) = prev else {
        return String::new();
    };
    let mut rev_cjk: Vec<char> = Vec::with_capacity(MAX_NEURAL_CONTEXT_CHARS);
    for ch in s.chars().rev() {
        let code = ch as u32;
        if (CJK_BASE..=CJK_END).contains(&code) {
            rev_cjk.push(ch);
            if rev_cjk.len() >= MAX_NEURAL_CONTEXT_CHARS {
                break;
            }
        } else {
            break;
        }
    }
    rev_cjk.reverse();
    rev_cjk.into_iter().collect()
}

/// 初始化全局神经 LM（幂等）。
///
/// 严格遵守手册 §7.3：
/// - `tuning().neural_lm_weight_milli <= 0` 时立即返回，**不做磁盘 IO、不 `mmap`、不分配任何缓存**；
/// - 显式指定 `TAISHEN_NEURAL_LM_FILE` 时 fail-closed（失败报 ERROR 且不回退默认文件）；
/// - 默认路径缺文件或校验失败时记录 WARN 并静默降级纯 n-gram，绝不 panic。
pub fn init(lm_dir: &Path) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    if !env_enabled() {
        ONCE.call_once(|| crate::log_sink::info("[neural_lm] 已禁用（TS_NEURAL_LM_OFF）"));
        return;
    }
    if crate::tuning::tuning().neural_lm_weight_milli <= 0 {
        return;
    }
    let loaded = NEURAL_LM.get_or_init(|| {
        let env_val = std::env::var("TAISHEN_NEURAL_LM_FILE").ok();
        match parse_neural_lm_override(env_val.as_deref()) {
            NeuralLmOverride::Disabled => {
                crate::log_sink::info("[neural_lm] TAISHEN_NEURAL_LM_FILE=off，禁用神经重排");
                None
            }
            NeuralLmOverride::File(path) => match NeuralLm::open(&path) {
                Ok(lm) => {
                    crate::log_sink::info(&format!(
                        "[neural_lm] 已按 TAISHEN_NEURAL_LM_FILE 加载 {} (d={} L={} H={} V={} quant={} mmap={} backend={:?})",
                        path.display(),
                        lm.meta().d_model,
                        lm.meta().n_layers,
                        lm.meta().n_heads,
                        lm.meta().vocab_size,
                        lm.meta().quant_scheme,
                        lm.is_mmap(),
                        lm.backend()
                    ));
                    Some(lm)
                }
                Err(e) => {
                    crate::log_sink::error(&format!(
                        "[neural_lm] TAISHEN_NEURAL_LM_FILE={} 加载失败（fail-closed 不回退）: {e}",
                        path.display()
                    ));
                    None
                }
            },
            NeuralLmOverride::Default => {
                let path = lm_dir.join("neural_lm.bin");
                if !path.is_file() {
                    crate::log_sink::warn(&format!(
                        "[neural_lm] 未找到 {}，降级纯 n-gram",
                        path.display()
                    ));
                    return None;
                }
                match NeuralLm::open(&path) {
                    Ok(lm) => {
                        crate::log_sink::info(&format!(
                            "[neural_lm] 已加载 {} (d={} L={} H={} V={} quant={} mmap={} backend={:?})",
                            path.display(),
                            lm.meta().d_model,
                            lm.meta().n_layers,
                            lm.meta().n_heads,
                            lm.meta().vocab_size,
                            lm.meta().quant_scheme,
                            lm.is_mmap(),
                            lm.backend()
                        ));
                        Some(lm)
                    }
                    Err(e) => {
                        crate::log_sink::warn(&format!(
                            "[neural_lm] {} 校验失败，降级纯 n-gram: {e}",
                            path.display()
                        ));
                        None
                    }
                }
            }
        }
    });

    ONCE.call_once(|| {
        if let Some(lm) = loaded.as_ref()
            && std::env::var_os("TS_MEM_REPORT").is_some()
        {
            let file_mb = lm.inner.backing.len() as f64 / (1024.0 * 1024.0);
            let heap_kb = lm.resident_heap_bytes() as f64 / 1024.0;
            crate::log_sink::info(&format!(
                "[mem] {:<12} V={:<8} mmap={:.2} MB heap={:.1} KB backend={:?}",
                "neural_lm",
                lm.vocab_size(),
                file_mb,
                heap_kb,
                lm.backend()
            ));
        }
    });
}

/// 当前进程内神经 LM 是否已启用且成功加载。
#[inline]
pub fn available() -> bool {
    env_enabled()
        && crate::tuning::tuning().neural_lm_weight_milli > 0
        && matches!(NEURAL_LM.get(), Some(Some(_)))
}

/// 返回全局已加载神经 LM 容器的 128 位内容哈希（供 `Provenance.models` 使用）。
/// 未启用或未加载时返回 `None`。
pub fn global_model_hash128() -> Option<[u8; 16]> {
    if !available() {
        return None;
    }
    let lm = NEURAL_LM.get()?.as_ref()?;
    Some(lm.content_hash128())
}

/// 使用全局神经 LM 与复用跨按键 LRU 会话执行带节点熔断的前缀 Trie 批量打分。
///
/// 返回 `None` 表示未启用/未加载，或内部 Trie 节点超过 `max_trie_nodes` 触发熔断。
pub fn score_candidates_global(
    context: &str,
    candidates: &[&str],
    max_trie_nodes: usize,
) -> Option<TrieScoreReport> {
    if !available() {
        return None;
    }
    let lm = NEURAL_LM.get()?.as_ref()?;
    let mtx = GLOBAL_SESSION.get_or_init(|| Mutex::new(None));
    let mut guard = mtx.lock().unwrap_or_else(|e| e.into_inner());
    let sess = guard.get_or_insert_with(|| lm.new_session());
    sess.score_candidates_capped(lm, context, candidates, max_trie_nodes)
}

/// 清空全局跨按键 LRU 缓存（进入密码框/英文模式或关闭上下文联想时调用，零分配）。
pub fn clear_global_cache() {
    if let Some(mtx) = GLOBAL_SESSION.get() {
        let mut guard = mtx.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(sess) = guard.as_mut() {
            sess.clear_cache();
        }
    }
}

/// 接入 `dict::ReadOnlyLexicon::with_neural_scorer` 的全局神经打分适配器。
#[derive(Debug, Default, Clone, Copy)]
pub struct GlobalNeuralScorer;

impl dict::NeuralScorer for GlobalNeuralScorer {
    fn is_available(&self) -> bool {
        available()
    }

    fn score_candidates(
        &self,
        context: &str,
        candidates: &[&str],
        max_trie_nodes: usize,
    ) -> Option<Vec<protocol::LogProb>> {
        score_candidates_global(context, candidates, max_trie_nodes).map(|r| r.scores_fixed)
    }
}

/// 将神经 LM 与 n-gram LM 的 128 位内容哈希域分离合并为 `protocol::Provenance.models`。
pub fn combine_models_provenance(
    neural_hash: Option<protocol::Hash128>,
    ngram_hash: Option<protocol::Hash128>,
) -> protocol::Hash128 {
    let mut h = dict::Sha256::new();
    h.update(b"taishen.provenance.models.v1");
    match neural_hash {
        Some(bytes) => {
            h.update(&[1]);
            h.update(&bytes);
        }
        None => {
            h.update(&[0]);
        }
    }
    match ngram_hash {
        Some(bytes) => {
            h.update(&[1]);
            h.update(&bytes);
        }
        None => {
            h.update(&[0]);
        }
    }
    let digest = h.finalize();
    let mut out = [0u8; 16];
    out.copy_from_slice(&digest[..16]);
    out
}

const META_LEN: usize = 128;
const TENSOR_DESC_LEN: usize = 64;
const CJK_BASE: u32 = 0x4E00;
const CJK_END: u32 = 0x9FFF;
const CJK_SPAN: usize = (CJK_END - CJK_BASE + 1) as usize;
const INLINE_KEY_CAP: usize = 64;
const NONE_U32: u32 = u32::MAX;

/// 推理算子后端。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SimdBackend {
    /// 纯标量实现（全平台可用，亦供 `i686` 与跨端一致性测试强制校验）。
    Scalar,
    /// `x86_64` AVX2 向量化实现（默认定点路径仅需 AVX2；`legacy_float_neural_lm` 需 AVX2+FMA+F16C）。
    Avx2FmaF16c,
    #[cfg(all(target_arch = "aarch64", target_endian = "little"))]
    Neon,
}

impl SimdBackend {
    /// 探测当前 CPU 可用的最优后端。
    pub fn detect() -> Self {
        #[cfg(all(target_arch = "aarch64", target_endian = "little"))]
        if Self::is_neon_available() {
            return Self::Neon;
        }
        #[cfg(target_arch = "x86_64")]
        {
            if Self::is_avx2_fma_f16c_available() {
                return Self::Avx2FmaF16c;
            }
        }
        Self::Scalar
    }

    #[cfg(all(target_arch = "aarch64", target_endian = "little"))]
    fn is_neon_available() -> bool {
        #[cfg(not(feature = "legacy_float_neural_lm"))]
        {
            rescore::SimdKernel::is_neon_available()
        }
        #[cfg(feature = "legacy_float_neural_lm")]
        {
            std::arch::is_aarch64_feature_detected!("neon")
        }
    }

    /// 当前运行环境是否支持 x86_64 向量化后端（默认定点路径仅需 AVX2；legacy 浮点路径需 AVX2+FMA+F16C）。
    pub fn is_avx2_fma_f16c_available() -> bool {
        #[cfg(not(feature = "legacy_float_neural_lm"))]
        {
            rescore::SimdKernel::is_avx2_available()
        }
        #[cfg(all(feature = "legacy_float_neural_lm", target_arch = "x86_64"))]
        {
            std::arch::is_x86_feature_detected!("avx2")
                && std::arch::is_x86_feature_detected!("fma")
                && std::arch::is_x86_feature_detected!("f16c")
        }
        #[cfg(all(feature = "legacy_float_neural_lm", not(target_arch = "x86_64")))]
        {
            false
        }
    }

    /// 映射至 `rescore` 纯整数内核枚举（默认零浮点定点路径使用）。
    #[cfg(not(feature = "legacy_float_neural_lm"))]
    #[inline]
    pub fn to_rescore_kernel(self) -> rescore::SimdKernel {
        match self {
            Self::Scalar => rescore::SimdKernel::Scalar,
            Self::Avx2FmaF16c => rescore::SimdKernel::Avx2,
            #[cfg(all(target_arch = "aarch64", target_endian = "little"))]
            Self::Neon => rescore::SimdKernel::Neon,
        }
    }
}

#[cfg(not(feature = "legacy_float_neural_lm"))]
type Act = i32;
#[cfg(feature = "legacy_float_neural_lm")]
type Act = f32;

/// `Sec 40 [META]` 解码后的模型元信息。
#[derive(Clone, Debug)]
pub struct NeuralLmMeta {
    pub arch_id: u32,
    pub d_model: usize,
    pub n_layers: usize,
    pub n_heads: usize,
    pub head_dim: usize,
    pub max_seq_len: usize,
    pub vocab_size: usize,
    pub quant_scheme: u32,
    pub tensor_count: usize,
    pub default_w_nn: f32,
    pub flags: u32,
    pub vocab_sha256: [u8; 32],
    pub train_commit: [u8; 20],
    pub train_tokens: u64,
    pub train_step: u32,
    pub ln_eps: f32,
    /// `ln_eps` 的纯整数无符号 `Q0.32` 编码（供 `rescore::layernorm_q16` 使用）。
    pub ln_eps_q32: u32,
}

impl NeuralLmMeta {
    /// `flags bit0 = 0` 表示精确 `erf` GELU（PyTorch `F.gelu` 默认），`1` 表示 tanh 近似。
    #[inline]
    pub fn use_tanh_gelu(&self) -> bool {
        (self.flags & 1) != 0
    }

    /// 小写十六进制 `vocab_sha256`。
    pub fn vocab_sha256_hex(&self) -> String {
        bytes_to_hex(&self.vocab_sha256)
    }
}

/// 单序列逐字评测结果（用于黄金一致性验收与诊断）。
#[derive(Clone, Debug)]
pub struct SequenceEval {
    pub input_ids: Vec<u16>,
    pub target_ids: Vec<u16>,
    pub offset: isize,
    pub step_logprobs: Vec<f32>,
    pub step_log_z: Vec<f32>,
    pub total_logprob: f32,
    /// S1-2 定点每步 `log_prob`（`Q16.16`，N5 逐位对拍真源）。
    pub step_logprobs_q16: Vec<i32>,
    /// S1-2 定点每步 `log_Z`（`Q16.16`，N5 逐位对拍真源）。
    pub step_log_z_q16: Vec<i32>,
    /// S1-2 整句定点对数概率（`protocol::LogProb = i32`，`1/1024 nat`）。
    pub total_logprob_fixed: i32,
}

/// 前缀 Trie 批量候选打分结果。
#[derive(Clone, Debug)]
pub struct TrieScoreReport {
    pub scores: Vec<f32>,
    /// S1-2 整句定点对数概率序列（`protocol::LogProb = i32`，`1/1024 nat`，N5 逐位一致真源）。
    pub scores_fixed: Vec<i32>,
    pub trie_nodes: usize,
    pub cache_hits: usize,
    pub cache_misses: usize,
    pub truncated_fallback: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TensorDtype {
    F32,
    I8PerRowSym,
    F16,
    I8G32Sym,
}

/// 指向 `Backing` 内 64B 对齐区域的零拷贝 2D 权重矩阵描述符。
#[derive(Clone, Copy, Debug)]
struct WeightMatrix2D {
    dtype: TensorDtype,
    rows: usize,
    cols: usize,
    /// 相对于 `Backing` 起始位置的字节偏移。
    data_off: usize,
    data_len: usize,
    /// 量化 scale 相对于 `Backing` 起始位置的字节偏移（F32/F16 时为 0）。
    scale_off: usize,
    scale_len: usize,
}

#[cfg(feature = "legacy_float_neural_lm")]
impl WeightMatrix2D {
    /// 构造 `[row_start..row_start + row_count, cols]` 的零拷贝行切片视图。
    #[inline]
    fn row_slice(&self, row_start: usize, row_count: usize) -> Self {
        let k = self.cols;
        match self.dtype {
            TensorDtype::F32 => Self {
                dtype: self.dtype,
                rows: row_count,
                cols: k,
                data_off: self.data_off + row_start * k * 4,
                data_len: row_count * k * 4,
                scale_off: 0,
                scale_len: 0,
            },
            TensorDtype::F16 => Self {
                dtype: self.dtype,
                rows: row_count,
                cols: k,
                data_off: self.data_off + row_start * k * 2,
                data_len: row_count * k * 2,
                scale_off: 0,
                scale_len: 0,
            },
            TensorDtype::I8PerRowSym => Self {
                dtype: self.dtype,
                rows: row_count,
                cols: k,
                data_off: self.data_off + row_start * k,
                data_len: row_count * k,
                scale_off: self.scale_off + row_start * 4,
                scale_len: row_count * 4,
            },
            TensorDtype::I8G32Sym => {
                let ng = k / GROUP_SIZE_G32;
                Self {
                    dtype: self.dtype,
                    rows: row_count,
                    cols: k,
                    data_off: self.data_off + row_start * k,
                    data_len: row_count * k,
                    scale_off: self.scale_off + row_start * ng * 4,
                    scale_len: row_count * ng * 4,
                }
            }
        }
    }
}

/// 默认零浮点定点路径的 2D 权重存储（`I8G32Sym` / `I8PerRowSym` 零拷贝 mmap，旧 `F32`/`F16` 加载期纯整数重定量）。
#[cfg(not(feature = "legacy_float_neural_lm"))]
#[derive(Debug)]
enum FixedWeightStorage {
    MappedG32 {
        rows: usize,
        cols: usize,
        data_off: usize,
        data_len: usize,
        w_qms: Vec<rescore::QuantizedMultiplier>,
    },
    OwnedG32 {
        rows: usize,
        cols: usize,
        q_w: Vec<i8>,
        w_qms: Vec<rescore::QuantizedMultiplier>,
    },
}

#[cfg(not(feature = "legacy_float_neural_lm"))]
impl FixedWeightStorage {
    fn from_matrix(backing: &[u8], mat: WeightMatrix2D, name: &str) -> Result<Self, String> {
        let rows = mat.rows;
        let cols = mat.cols;
        if !cols.is_multiple_of(GROUP_SIZE_G32) {
            return Err(format!(
                "定点路径要求张量 {name} 列数 {cols} 为 {GROUP_SIZE_G32} 的整数倍"
            ));
        }
        let ng = cols / GROUP_SIZE_G32;
        let data = backing
            .get(mat.data_off..mat.data_off + mat.data_len)
            .ok_or_else(|| format!("张量 {name} 数据切片越界"))?;

        match mat.dtype {
            TensorDtype::I8G32Sym => {
                let scales = backing
                    .get(mat.scale_off..mat.scale_off + mat.scale_len)
                    .ok_or_else(|| format!("张量 {name} scale 切片越界"))?;
                let total_g = rows * ng;
                let mut w_qms = Vec::with_capacity(total_g);
                for i in 0..total_g {
                    let bits = read_u32_le(scales, i * 4);
                    w_qms.push(rescore::quantize_multiplier_div127_from_bits(bits));
                }
                Ok(Self::MappedG32 {
                    rows,
                    cols,
                    data_off: mat.data_off,
                    data_len: mat.data_len,
                    w_qms,
                })
            }
            TensorDtype::I8PerRowSym => {
                let scales = backing
                    .get(mat.scale_off..mat.scale_off + mat.scale_len)
                    .ok_or_else(|| format!("张量 {name} scale 切片越界"))?;
                let mut w_qms = Vec::with_capacity(rows * ng);
                for r in 0..rows {
                    let bits = read_u32_le(scales, r * 4);
                    let qm = rescore::quantize_multiplier_div127_from_bits(bits);
                    for _ in 0..ng {
                        w_qms.push(qm);
                    }
                }
                Ok(Self::MappedG32 {
                    rows,
                    cols,
                    data_off: mat.data_off,
                    data_len: mat.data_len,
                    w_qms,
                })
            }
            TensorDtype::F16 => {
                let mut q_w = vec![0i8; rows * cols];
                let mut w_qms = vec![rescore::QuantizedMultiplier::ZERO; rows * ng];
                let mut row_q16 = vec![0i32; cols];
                for r in 0..rows {
                    let row_byte_off = r * cols * 2;
                    for (c, slot) in row_q16.iter_mut().enumerate().take(cols) {
                        let bits = read_u16_le(data, row_byte_off + c * 2);
                        *slot = rescore::f16_bits_to_q16(bits);
                    }
                    rescore::quantize_q16_row_to_w8g32(
                        &row_q16,
                        &mut q_w[r * cols..(r + 1) * cols],
                        &mut w_qms[r * ng..(r + 1) * ng],
                    );
                }
                Ok(Self::OwnedG32 {
                    rows,
                    cols,
                    q_w,
                    w_qms,
                })
            }
            TensorDtype::F32 => {
                let mut q_w = vec![0i8; rows * cols];
                let mut w_qms = vec![rescore::QuantizedMultiplier::ZERO; rows * ng];
                let mut row_q16 = vec![0i32; cols];
                for r in 0..rows {
                    let row_byte_off = r * cols * 4;
                    for (c, slot) in row_q16.iter_mut().enumerate().take(cols) {
                        let bits = read_u32_le(data, row_byte_off + c * 4);
                        if (bits & 0x7F80_0000) == 0x7F80_0000 {
                            return Err(format!("张量 {name} 含非有限浮点数"));
                        }
                        *slot = rescore::f32_bits_to_q16(bits);
                    }
                    rescore::quantize_q16_row_to_w8g32(
                        &row_q16,
                        &mut q_w[r * cols..(r + 1) * cols],
                        &mut w_qms[r * ng..(r + 1) * ng],
                    );
                }
                Ok(Self::OwnedG32 {
                    rows,
                    cols,
                    q_w,
                    w_qms,
                })
            }
        }
    }

    #[inline]
    fn as_view<'a>(&'a self, backing: &'a [u8]) -> rescore::FixedWeight2DView<'a> {
        match self {
            Self::MappedG32 {
                rows,
                cols,
                data_off,
                data_len,
                w_qms,
            } => {
                let bytes = &backing[*data_off..*data_off + *data_len];
                // SAFETY: `i8` 对齐要求为 1 且所有 256 个字节模式均为合法 `i8`，生命周期受 `backing` 约束。
                let q_w =
                    unsafe { std::slice::from_raw_parts(bytes.as_ptr() as *const i8, bytes.len()) };
                rescore::FixedWeight2DView {
                    rows: *rows,
                    cols: *cols,
                    q_w,
                    w_qms,
                }
            }
            Self::OwnedG32 {
                rows,
                cols,
                q_w,
                w_qms,
            } => rescore::FixedWeight2DView {
                rows: *rows,
                cols: *cols,
                q_w,
                w_qms,
            },
        }
    }

    fn heap_bytes(&self) -> usize {
        match self {
            Self::MappedG32 { w_qms, .. } => {
                w_qms.capacity() * std::mem::size_of::<rescore::QuantizedMultiplier>()
            }
            Self::OwnedG32 { q_w, w_qms, .. } => {
                q_w.capacity()
                    + w_qms.capacity() * std::mem::size_of::<rescore::QuantizedMultiplier>()
            }
        }
    }
}

#[cfg(not(feature = "legacy_float_neural_lm"))]
type Weight2D = FixedWeightStorage;
#[cfg(feature = "legacy_float_neural_lm")]
type Weight2D = WeightMatrix2D;

#[derive(Debug)]
struct BlockWeights {
    ln1_w: Vec<Act>,
    ln1_b: Vec<Act>,
    qkv_w: Weight2D,
    qkv_b: Vec<Act>,
    proj_w: Weight2D,
    proj_b: Vec<Act>,
    ln2_w: Vec<Act>,
    ln2_b: Vec<Act>,
    fc_in_w: Weight2D,
    fc_in_b: Vec<Act>,
    fc_out_w: Weight2D,
    fc_out_b: Vec<Act>,
}

#[derive(Debug)]
struct NeuralLmInner {
    backing: Arc<Backing>,
    meta: NeuralLmMeta,
    /// 惰性计算的容器完整字节流 128 位内容哈希（供 `Provenance.models` 溯源，零冷启动开销）。
    content_hash: OnceLock<[u8; 16]>,
    cjk_lut: Vec<u16>,
    extra_char_to_id: HashMap<char, u16>,
    emb_w: Weight2D,
    pos_emb: Vec<Act>,
    blocks: Vec<BlockWeights>,
    ln_f_w: Vec<Act>,
    ln_f_b: Vec<Act>,
    out_bias: Vec<Act>,
}

/// 只读、线程安全的字级神经语言模型句柄（`Clone` 为 O(1) `Arc` 计数增加）。
#[derive(Clone, Debug)]
pub struct NeuralLm {
    inner: Arc<NeuralLmInner>,
    default_backend: SimdBackend,
}

impl NeuralLm {
    /// 以零拷贝 `mmap` 打开 `TSNL0001` 容器文件，并执行完整安全校验。
    pub fn open(path: &Path) -> Result<Self, String> {
        let backing = Backing::open_mmap(path)?;
        Self::parse(backing)
    }

    /// 从内存字节流解析 `TSNL0001` 容器（测试/降级路径）。
    pub fn from_bytes(bytes: Vec<u8>) -> Result<Self, String> {
        Self::parse(Backing::from_vec(bytes))
    }

    /// 从已映射或内存 `Backing` 解析 `TSNL0001` 容器。
    pub fn parse(backing: Arc<Backing>) -> Result<Self, String> {
        let view = ContainerView::parse_with_header(
            Arc::clone(&backing),
            NEURAL_CONTAINER_MAGIC,
            NEURAL_CONTAINER_VERSION,
        )?;

        for &kind in &[SEC_NL_META, SEC_NL_VOCAB, SEC_NL_WEIGHTS] {
            let (off, _) = view
                .section_range(kind)
                .ok_or_else(|| format!("TSNL 容器缺少必需段 kind={kind}"))?;
            if off % 64 != 0 {
                return Err(format!("TSNL 容器段 kind={kind} 未 64 字节对齐: off={off}"));
            }
        }

        let sec_meta = view
            .section_bytes(SEC_NL_META)
            .ok_or_else(|| "缺少 META 段".to_string())?;
        let meta = parse_meta_section(sec_meta)?;

        let sec_vocab = view
            .section_bytes(SEC_NL_VOCAB)
            .ok_or_else(|| "缺少 VOCAB 段".to_string())?;
        let (cjk_lut, extra_char_to_id) = parse_and_verify_vocab(sec_vocab, &meta)?;

        let (weights_sec_off, weights_sec_len) = view
            .section_range(SEC_NL_WEIGHTS)
            .ok_or_else(|| "缺少 WEIGHTS 段".to_string())?;
        let raw_bytes: &[u8] = &backing;
        let sec_weights = raw_bytes
            .get(weights_sec_off..weights_sec_off + weights_sec_len)
            .ok_or_else(|| "WEIGHTS 段切片越界".to_string())?;

        let tensor_map = parse_weights_directory(sec_weights, weights_sec_off, &meta)?;

        let d = meta.d_model;
        let v = meta.vocab_size;
        let max_len = meta.max_seq_len;

        let emb_w = require_weight_2d(raw_bytes, &tensor_map, "emb.weight", v, d)?;
        let pos_emb = require_act_vec(raw_bytes, &tensor_map, "pos_emb.weight", max_len, d)?;
        let ln_f_w = require_act_vec(raw_bytes, &tensor_map, "ln_f.weight", d, 1)?;
        let ln_f_b = require_act_vec(raw_bytes, &tensor_map, "ln_f.bias", d, 1)?;
        let out_bias = require_act_vec(raw_bytes, &tensor_map, "out_bias", v, 1)?;

        let mut blocks = Vec::with_capacity(meta.n_layers);
        for l in 0..meta.n_layers {
            let ln1_w = require_act_vec(
                raw_bytes,
                &tensor_map,
                &format!("blocks.{l}.ln1.weight"),
                d,
                1,
            )?;
            let ln1_b = require_act_vec(
                raw_bytes,
                &tensor_map,
                &format!("blocks.{l}.ln1.bias"),
                d,
                1,
            )?;
            let qkv_w = require_weight_2d(
                raw_bytes,
                &tensor_map,
                &format!("blocks.{l}.attn.qkv.weight"),
                3 * d,
                d,
            )?;
            let qkv_b = require_act_vec(
                raw_bytes,
                &tensor_map,
                &format!("blocks.{l}.attn.qkv.bias"),
                3 * d,
                1,
            )?;
            let proj_w = require_weight_2d(
                raw_bytes,
                &tensor_map,
                &format!("blocks.{l}.attn.proj.weight"),
                d,
                d,
            )?;
            let proj_b = require_act_vec(
                raw_bytes,
                &tensor_map,
                &format!("blocks.{l}.attn.proj.bias"),
                d,
                1,
            )?;
            let ln2_w = require_act_vec(
                raw_bytes,
                &tensor_map,
                &format!("blocks.{l}.ln2.weight"),
                d,
                1,
            )?;
            let ln2_b = require_act_vec(
                raw_bytes,
                &tensor_map,
                &format!("blocks.{l}.ln2.bias"),
                d,
                1,
            )?;
            let fc_in_w = require_weight_2d(
                raw_bytes,
                &tensor_map,
                &format!("blocks.{l}.fc_in.weight"),
                4 * d,
                d,
            )?;
            let fc_in_b = require_act_vec(
                raw_bytes,
                &tensor_map,
                &format!("blocks.{l}.fc_in.bias"),
                4 * d,
                1,
            )?;
            let fc_out_w = require_weight_2d(
                raw_bytes,
                &tensor_map,
                &format!("blocks.{l}.fc_out.weight"),
                d,
                4 * d,
            )?;
            let fc_out_b = require_act_vec(
                raw_bytes,
                &tensor_map,
                &format!("blocks.{l}.fc_out.bias"),
                d,
                1,
            )?;
            blocks.push(BlockWeights {
                ln1_w,
                ln1_b,
                qkv_w,
                qkv_b,
                proj_w,
                proj_b,
                ln2_w,
                ln2_b,
                fc_in_w,
                fc_in_b,
                fc_out_w,
                fc_out_b,
            });
        }

        let inner = Arc::new(NeuralLmInner {
            backing,
            meta,
            content_hash: OnceLock::new(),
            cjk_lut,
            extra_char_to_id,
            emb_w,
            pos_emb,
            blocks,
            ln_f_w,
            ln_f_b,
            out_bias,
        });

        Ok(Self {
            inner,
            default_backend: SimdBackend::detect(),
        })
    }

    #[inline]
    pub fn meta(&self) -> &NeuralLmMeta {
        &self.inner.meta
    }

    #[inline]
    pub fn vocab_size(&self) -> usize {
        self.inner.meta.vocab_size
    }

    #[inline]
    pub fn backend(&self) -> SimdBackend {
        self.default_backend
    }

    #[inline]
    pub fn is_mmap(&self) -> bool {
        self.inner.backing.is_mmap()
    }

    /// 返回当前已加载神经 LM 容器完整字节流的 128 位内容哈希（SHA-256 截断，惰性缓存，供 `Provenance.models` 溯源）。
    pub fn content_hash128(&self) -> [u8; 16] {
        *self
            .inner
            .content_hash
            .get_or_init(|| sha256_trunc128(&self.inner.backing))
    }

    /// 估算常驻堆内存（不含 mmap 只读页，仅含词表 LUT + 1D 参数拷贝 + 定点乘子表）。
    pub fn resident_heap_bytes(&self) -> usize {
        let inn = &self.inner;
        let mut total = inn.cjk_lut.capacity() * std::mem::size_of::<u16>()
            + inn.extra_char_to_id.capacity()
                * (std::mem::size_of::<char>() + std::mem::size_of::<u16>() + 8)
            + (inn.pos_emb.capacity()
                + inn.ln_f_w.capacity()
                + inn.ln_f_b.capacity()
                + inn.out_bias.capacity())
                * std::mem::size_of::<Act>();
        #[cfg(not(feature = "legacy_float_neural_lm"))]
        {
            total += inn.emb_w.heap_bytes();
        }
        for blk in &inn.blocks {
            total += (blk.ln1_w.capacity()
                + blk.ln1_b.capacity()
                + blk.qkv_b.capacity()
                + blk.proj_b.capacity()
                + blk.ln2_w.capacity()
                + blk.ln2_b.capacity()
                + blk.fc_in_b.capacity()
                + blk.fc_out_b.capacity())
                * std::mem::size_of::<Act>();
            #[cfg(not(feature = "legacy_float_neural_lm"))]
            {
                total += blk.qkv_w.heap_bytes()
                    + blk.proj_w.heap_bytes()
                    + blk.fc_in_w.heap_bytes()
                    + blk.fc_out_w.heap_bytes();
            }
        }
        total
    }

    /// 将字符映射为词表 ID，未登录字返回 `UNK_ID`。
    #[inline]
    pub fn char_to_id(&self, ch: char) -> u16 {
        let code = ch as u32;
        if (CJK_BASE..=CJK_END).contains(&code) {
            self.inner.cjk_lut[(code - CJK_BASE) as usize]
        } else {
            self.inner
                .extra_char_to_id
                .get(&ch)
                .copied()
                .unwrap_or(UNK_ID)
        }
    }

    /// 编码字符串为字级 token ID 序列。
    pub fn encode(&self, text: &str) -> Vec<u16> {
        let mut out = Vec::with_capacity(text.chars().count());
        for ch in text.chars() {
            out.push(self.char_to_id(ch));
        }
        out
    }

    /// 创建默认推理会话（含 512 槽跨按键前缀 LRU 缓存）。
    pub fn new_session(&self) -> NeuralLmSession {
        self.new_session_with_config(DEFAULT_LRU_CAPACITY, self.default_backend)
    }

    /// 创建自定义缓存容量与算子后端的推理会话。
    pub fn new_session_with_config(
        &self,
        lru_capacity: usize,
        backend: SimdBackend,
    ) -> NeuralLmSession {
        let resolved_backend = match backend {
            SimdBackend::Avx2FmaF16c if SimdBackend::is_avx2_fma_f16c_available() => {
                SimdBackend::Avx2FmaF16c
            }
            #[cfg(all(target_arch = "aarch64", target_endian = "little"))]
            SimdBackend::Neon if SimdBackend::is_neon_available() => SimdBackend::Neon,
            _ => SimdBackend::Scalar,
        };
        let m = &self.inner.meta;
        NeuralLmSession {
            backend: resolved_backend,
            cache: PrefixCache::new(lru_capacity, m.n_layers, m.d_model),
            scratch: ScratchBuffers::default(),
        }
    }
}

// ============================================================================
// 容器解析与强校验
// ============================================================================

#[inline]
fn read_u32_le(bytes: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]])
}

#[inline]
fn read_u64_le(bytes: &[u8], off: usize) -> u64 {
    u64::from_le_bytes([
        bytes[off],
        bytes[off + 1],
        bytes[off + 2],
        bytes[off + 3],
        bytes[off + 4],
        bytes[off + 5],
        bytes[off + 6],
        bytes[off + 7],
    ])
}

#[cfg(feature = "legacy_float_neural_lm")]
#[inline]
fn read_f32_le(bytes: &[u8], off: usize) -> f32 {
    f32::from_bits(read_u32_le(bytes, off))
}

#[inline]
fn read_u16_le(bytes: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([bytes[off], bytes[off + 1]])
}

fn parse_meta_section(sec: &[u8]) -> Result<NeuralLmMeta, String> {
    if sec.len() != META_LEN {
        return Err(format!("META 段长度非法: {} != {META_LEN}", sec.len()));
    }
    let arch_id = read_u32_le(sec, 0);
    if arch_id != ARCH_TRANSFORMER {
        return Err(format!(
            "暂不支持的神经 LM 架构 arch_id={arch_id}（当前仅支持 Transformer=1）"
        ));
    }
    let d_model = read_u32_le(sec, 4) as usize;
    let n_layers = read_u32_le(sec, 8) as usize;
    let n_heads = read_u32_le(sec, 12) as usize;
    let max_seq_len = read_u32_le(sec, 16) as usize;
    let vocab_size = read_u32_le(sec, 20) as usize;
    let quant_scheme = read_u32_le(sec, 24);
    let tensor_count = read_u32_le(sec, 28) as usize;
    let default_w_nn_bits = read_u32_le(sec, 32);
    let default_w_nn = f32::from_bits(default_w_nn_bits);
    let flags = read_u32_le(sec, 36);

    let mut vocab_sha256 = [0u8; 32];
    vocab_sha256.copy_from_slice(&sec[40..72]);
    let mut train_commit = [0u8; 20];
    train_commit.copy_from_slice(&sec[72..92]);
    let train_tokens = read_u64_le(sec, 92);
    let train_step = read_u32_le(sec, 100);
    let ln_eps_bits = read_u32_le(sec, 104);
    let ln_eps = f32::from_bits(ln_eps_bits);
    let ln_eps_q32 = rescore::f32_bits_to_q32_u32(ln_eps_bits);

    if d_model == 0 || d_model > 2048 {
        return Err(format!("非法 d_model={d_model}"));
    }
    if n_layers == 0 || n_layers > 32 {
        return Err(format!("非法 n_layers={n_layers}"));
    }
    if n_heads == 0 || !d_model.is_multiple_of(n_heads) {
        return Err(format!(
            "非法 n_heads={n_heads}（无法整除 d_model={d_model}）"
        ));
    }
    if max_seq_len == 0 || max_seq_len > 512 {
        return Err(format!("非法 max_seq_len={max_seq_len}"));
    }
    if vocab_size < 4 || vocab_size > u16::MAX as usize {
        return Err(format!("非法 vocab_size={vocab_size}"));
    }
    if quant_scheme > QUANT_W8A8_G32_FIXED {
        return Err(format!("未知 quant_scheme={quant_scheme}"));
    }
    if (default_w_nn_bits & 0x7F80_0000) == 0x7F80_0000 {
        return Err("META default_w_nn 非有限数".to_string());
    }
    if (flags & !1) != 0 {
        return Err(format!("未知 META flags=0x{flags:08x}"));
    }
    if (ln_eps_bits & 0x7F80_0000) == 0x7F80_0000
        || (ln_eps_bits >> 31) != 0
        || (ln_eps_bits & 0x7FFF_FFFF) == 0
    {
        return Err(format!("非法 ln_eps={ln_eps}"));
    }

    Ok(NeuralLmMeta {
        arch_id,
        d_model,
        n_layers,
        n_heads,
        head_dim: d_model / n_heads,
        max_seq_len,
        vocab_size,
        quant_scheme,
        tensor_count,
        default_w_nn,
        flags,
        vocab_sha256,
        train_commit,
        train_tokens,
        train_step,
        ln_eps,
        ln_eps_q32,
    })
}

fn parse_and_verify_vocab(
    sec: &[u8],
    meta: &NeuralLmMeta,
) -> Result<(Vec<u16>, HashMap<char, u16>), String> {
    if sec.len() < 8 {
        return Err("VOCAB 段过短".to_string());
    }
    let vocab_size = read_u32_le(sec, 0) as usize;
    if vocab_size != meta.vocab_size {
        return Err(format!(
            "VOCAB 大小与 META 不一致: vocab={vocab_size}, meta={}",
            meta.vocab_size
        ));
    }
    let off_table_bytes = (vocab_size + 1)
        .checked_mul(4)
        .ok_or_else(|| "VOCAB 偏移表长度溢出".to_string())?;
    let off_end = 8usize
        .checked_add(off_table_bytes)
        .ok_or_else(|| "VOCAB 偏移表越界".to_string())?;
    if off_end > sec.len() {
        return Err("VOCAB 偏移表超出段范围".to_string());
    }
    let pool = &sec[off_end..];

    let mut cjk_lut = vec![UNK_ID; CJK_SPAN];
    let mut extra_char_to_id = HashMap::new();
    let mut hasher = Sha256::new();
    let mut prev_off = read_u32_le(sec, 8) as usize;
    if prev_off != 0 {
        return Err(format!("VOCAB 首个偏移不为 0: {prev_off}"));
    }

    const EXPECTED_SPECIAL: [&str; 4] = ["<pad>", "<bos>", "<eos>", "<unk>"];
    for id in 0..vocab_size {
        let next_off = read_u32_le(sec, 8 + (id + 1) * 4) as usize;
        if next_off < prev_off || next_off > pool.len() {
            return Err(format!(
                "VOCAB 偏移越界或非单调: id={id}, {prev_off}..{next_off}"
            ));
        }
        let tok_bytes = &pool[prev_off..next_off];
        let tok = std::str::from_utf8(tok_bytes)
            .map_err(|_| format!("VOCAB 含非法 UTF-8 符号: id={id}"))?;
        if id > 0 {
            hasher.update(b"\n");
        }
        hasher.update(tok_bytes);

        if let Some(&expected) = EXPECTED_SPECIAL.get(id) {
            if tok != expected {
                return Err(format!(
                    "VOCAB 特殊符号槽位 {id} 不符: 期望 {expected}, 实得 {tok}"
                ));
            }
        } else {
            let mut chars = tok.chars();
            if let (Some(ch), None) = (chars.next(), chars.next()) {
                let code = ch as u32;
                let tid = id as u16;
                if (CJK_BASE..=CJK_END).contains(&code) {
                    let slot = &mut cjk_lut[(code - CJK_BASE) as usize];
                    if *slot != UNK_ID {
                        return Err(format!("VOCAB 含重复汉字: {ch}"));
                    }
                    *slot = tid;
                } else if extra_char_to_id.insert(ch, tid).is_some() {
                    return Err(format!("VOCAB 含重复字符: {ch}"));
                }
            }
        }
        prev_off = next_off;
    }

    let actual_sha = hasher.finalize();
    if actual_sha != meta.vocab_sha256 {
        return Err(format!(
            "VOCAB SHA256 校验失败: meta={}, actual={}",
            bytes_to_hex(&meta.vocab_sha256),
            bytes_to_hex(&actual_sha)
        ));
    }

    Ok((cjk_lut, extra_char_to_id))
}

fn parse_weights_directory(
    sec_w: &[u8],
    sec_w_abs_off: usize,
    meta: &NeuralLmMeta,
) -> Result<HashMap<String, WeightMatrix2D>, String> {
    if sec_w.len() < 8 {
        return Err("WEIGHTS 段过短".to_string());
    }
    let w_count = read_u32_le(sec_w, 0) as usize;
    if w_count != meta.tensor_count {
        return Err(format!(
            "WEIGHTS 张量数与 META 不一致: weights={w_count}, meta={}",
            meta.tensor_count
        ));
    }
    let dir_bytes = w_count
        .checked_mul(TENSOR_DESC_LEN)
        .ok_or_else(|| "WEIGHTS 目录溢出".to_string())?;
    let w_dir_end = 8usize
        .checked_add(dir_bytes)
        .ok_or_else(|| "WEIGHTS 目录溢出".to_string())?;
    if w_dir_end > sec_w.len() {
        return Err("WEIGHTS 张量目录越界".to_string());
    }

    let mut out = HashMap::with_capacity(w_count);
    for idx in 0..w_count {
        let p = 8 + idx * TENSOR_DESC_LEN;
        let name_len = read_u32_le(sec_w, p) as usize;
        if name_len == 0 || name_len > 32 {
            return Err(format!("张量目录项 {idx} 名称长度非法: {name_len}"));
        }
        let name = std::str::from_utf8(&sec_w[p + 4..p + 4 + name_len])
            .map_err(|_| format!("张量目录项 {idx} 名称非法 UTF-8"))?
            .to_string();

        let dtype_code = read_u32_le(sec_w, p + 36);
        let rows = read_u32_le(sec_w, p + 40) as usize;
        let cols = read_u32_le(sec_w, p + 44) as usize;
        let data_off = read_u32_le(sec_w, p + 48) as usize;
        let data_bytes = read_u32_le(sec_w, p + 52) as usize;
        let scale_off = read_u32_le(sec_w, p + 56) as usize;
        let scale_bytes = read_u32_le(sec_w, p + 60) as usize;

        let elems = rows
            .checked_mul(cols)
            .ok_or_else(|| format!("张量 {name} 元素数溢出"))?;
        if elems == 0 {
            return Err(format!("张量 {name} 维度为零: [{rows}, {cols}]"));
        }

        let data_end = data_off
            .checked_add(data_bytes)
            .ok_or_else(|| format!("张量 {name} 数据偏移溢出"))?;
        if data_off < w_dir_end || data_end > sec_w.len() || !data_off.is_multiple_of(64) {
            return Err(format!(
                "张量 {name} 数据区越界或未 64B 对齐: off={data_off}, len={data_bytes}"
            ));
        }

        let dtype = match dtype_code {
            DTYPE_F32 => {
                let expected = elems
                    .checked_mul(4)
                    .ok_or_else(|| format!("张量 {name} f32 字节溢出"))?;
                if data_bytes != expected || scale_bytes != 0 {
                    return Err(format!(
                        "张量 {name} f32 字节数不符: data={data_bytes} (期望 {expected}), scale={scale_bytes}"
                    ));
                }
                TensorDtype::F32
            }
            DTYPE_F16 => {
                let expected = elems
                    .checked_mul(2)
                    .ok_or_else(|| format!("张量 {name} f16 字节溢出"))?;
                if data_bytes != expected || scale_bytes != 0 {
                    return Err(format!(
                        "张量 {name} f16 字节数不符: data={data_bytes} (期望 {expected}), scale={scale_bytes}"
                    ));
                }
                TensorDtype::F16
            }
            DTYPE_I8_PER_ROW_SYM => {
                let expected_scale = rows
                    .checked_mul(4)
                    .ok_or_else(|| format!("张量 {name} scale 字节溢出"))?;
                if data_bytes != elems || scale_bytes != expected_scale {
                    return Err(format!(
                        "张量 {name} i8_row 字节数不符: data={data_bytes}, scale={scale_bytes}"
                    ));
                }
                let scale_end = scale_off
                    .checked_add(scale_bytes)
                    .ok_or_else(|| format!("张量 {name} scale 偏移溢出"))?;
                if scale_off < w_dir_end || scale_end > sec_w.len() || !scale_off.is_multiple_of(64)
                {
                    return Err(format!("张量 {name} scale 区越界或未 64B 对齐"));
                }
                TensorDtype::I8PerRowSym
            }
            DTYPE_I8_G32_SYM => {
                if !cols.is_multiple_of(GROUP_SIZE_G32) {
                    return Err(format!(
                        "张量 {name} i8_g32 列数 {cols} 无法整除 {GROUP_SIZE_G32}"
                    ));
                }
                let ng = cols / GROUP_SIZE_G32;
                let expected_scale = rows
                    .checked_mul(ng)
                    .and_then(|v| v.checked_mul(4))
                    .ok_or_else(|| format!("张量 {name} g32 scale 字节溢出"))?;
                if data_bytes != elems || scale_bytes != expected_scale {
                    return Err(format!(
                        "张量 {name} i8_g32 字节数不符: data={data_bytes}, scale={scale_bytes}"
                    ));
                }
                let scale_end = scale_off
                    .checked_add(scale_bytes)
                    .ok_or_else(|| format!("张量 {name} scale 偏移溢出"))?;
                if scale_off < w_dir_end || scale_end > sec_w.len() || !scale_off.is_multiple_of(64)
                {
                    return Err(format!("张量 {name} scale 区越界或未 64B 对齐"));
                }
                TensorDtype::I8G32Sym
            }
            _ => return Err(format!("张量 {name} 未知 dtype={dtype_code}")),
        };

        let abs_data_off = sec_w_abs_off
            .checked_add(data_off)
            .ok_or_else(|| format!("张量 {name} 绝对偏移溢出"))?;
        let abs_scale_off = if scale_bytes > 0 {
            sec_w_abs_off
                .checked_add(scale_off)
                .ok_or_else(|| format!("张量 {name} scale 绝对偏移溢出"))?
        } else {
            0
        };

        let mat = WeightMatrix2D {
            dtype,
            rows,
            cols,
            data_off: abs_data_off,
            data_len: data_bytes,
            scale_off: abs_scale_off,
            scale_len: scale_bytes,
        };
        if out.insert(name.clone(), mat).is_some() {
            return Err(format!("WEIGHTS 含重复张量名: {name}"));
        }
    }

    Ok(out)
}

fn require_matrix(
    map: &HashMap<String, WeightMatrix2D>,
    name: &str,
    exp_rows: usize,
    exp_cols: usize,
) -> Result<WeightMatrix2D, String> {
    let mat = *map
        .get(name)
        .ok_or_else(|| format!("缺少必需权重张量: {name}"))?;
    if mat.rows != exp_rows || mat.cols != exp_cols {
        return Err(format!(
            "张量 {name} 形状不符: 期望 [{exp_rows}, {exp_cols}], 实得 [{}, {}]",
            mat.rows, mat.cols
        ));
    }
    Ok(mat)
}

fn require_weight_2d(
    backing: &[u8],
    map: &HashMap<String, WeightMatrix2D>,
    name: &str,
    exp_rows: usize,
    exp_cols: usize,
) -> Result<Weight2D, String> {
    let mat = require_matrix(map, name, exp_rows, exp_cols)?;
    #[cfg(not(feature = "legacy_float_neural_lm"))]
    {
        FixedWeightStorage::from_matrix(backing, mat, name)
    }
    #[cfg(feature = "legacy_float_neural_lm")]
    {
        let _ = backing;
        Ok(mat)
    }
}

fn require_act_vec(
    backing: &[u8],
    map: &HashMap<String, WeightMatrix2D>,
    name: &str,
    exp_rows: usize,
    exp_cols: usize,
) -> Result<Vec<Act>, String> {
    let mat = require_matrix(map, name, exp_rows, exp_cols)?;
    if mat.dtype != TensorDtype::F32 {
        return Err(format!("张量 {name} 期望 F32，实得 {:?}", mat.dtype));
    }
    let slice = backing
        .get(mat.data_off..mat.data_off + mat.data_len)
        .ok_or_else(|| format!("张量 {name} 字节切片越界"))?;
    let n = exp_rows * exp_cols;
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let bits = read_u32_le(slice, i * 4);
        if (bits & 0x7F80_0000) == 0x7F80_0000 {
            return Err(format!("张量 {name} 含非有限浮点数"));
        }
        #[cfg(not(feature = "legacy_float_neural_lm"))]
        out.push(rescore::f32_bits_to_q16(bits));
        #[cfg(feature = "legacy_float_neural_lm")]
        out.push(f32::from_bits(bits));
    }
    Ok(out)
}

// ============================================================================
// 前缀键与 O(1) 跨按键 LRU 状态缓存
// ============================================================================

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum PrefixKey {
    Inline { len: u8, buf: [u16; INLINE_KEY_CAP] },
    Heap(Vec<u16>),
}

impl PrefixKey {
    fn from_slice(ids: &[u16]) -> Self {
        if ids.len() <= INLINE_KEY_CAP {
            let mut buf = [0u16; INLINE_KEY_CAP];
            buf[..ids.len()].copy_from_slice(ids);
            Self::Inline {
                len: ids.len() as u8,
                buf,
            }
        } else {
            Self::Heap(ids.to_vec())
        }
    }

    fn extend_one(&self, tok: u16) -> Self {
        match self {
            Self::Inline { len, buf } => {
                let l = *len as usize;
                if l < INLINE_KEY_CAP {
                    let mut next = *buf;
                    next[l] = tok;
                    Self::Inline {
                        len: (l + 1) as u8,
                        buf: next,
                    }
                } else {
                    let mut v = Vec::with_capacity(l + 1);
                    v.extend_from_slice(&buf[..l]);
                    v.push(tok);
                    Self::Heap(v)
                }
            }
            Self::Heap(v) => {
                let mut next = Vec::with_capacity(v.len() + 1);
                next.extend_from_slice(v);
                next.push(tok);
                Self::Heap(next)
            }
        }
    }
}

struct CacheSlotMeta {
    key: PrefixKey,
    log_z: Act,
    has_log_z: bool,
    prev: u32,
    next: u32,
}

/// 定容 O(1) 跨按键前缀缓存：每槽存 `L` 层 `(K, V)` + `h_norm` + 标量 `log_Z`。
struct PrefixCache {
    capacity: usize,
    d_model: usize,
    kv_stride: usize,
    map: HashMap<PrefixKey, u32>,
    slots: Vec<CacheSlotMeta>,
    kv_pool: Vec<Act>,
    h_norm_pool: Vec<Act>,
    head: u32,
    tail: u32,
}

impl PrefixCache {
    fn new(capacity: usize, n_layers: usize, d_model: usize) -> Self {
        Self {
            capacity,
            d_model,
            kv_stride: n_layers * 2 * d_model,
            map: HashMap::with_capacity(capacity.min(64)),
            slots: Vec::new(),
            kv_pool: Vec::new(),
            h_norm_pool: Vec::new(),
            head: NONE_U32,
            tail: NONE_U32,
        }
    }

    #[inline]
    fn len(&self) -> usize {
        self.map.len()
    }

    fn clear(&mut self) {
        self.map.clear();
        self.slots.clear();
        self.kv_pool.clear();
        self.h_norm_pool.clear();
        self.head = NONE_U32;
        self.tail = NONE_U32;
    }

    fn approx_bytes(&self) -> usize {
        self.kv_pool.capacity() * std::mem::size_of::<Act>()
            + self.h_norm_pool.capacity() * std::mem::size_of::<Act>()
            + self.slots.capacity() * std::mem::size_of::<CacheSlotMeta>()
            + self.map.capacity() * (std::mem::size_of::<PrefixKey>() + 12)
    }

    #[inline]
    fn peek(&self, key: &PrefixKey) -> Option<u32> {
        if self.capacity == 0 {
            return None;
        }
        self.map.get(key).copied()
    }

    #[inline]
    fn slot_k(&self, slot: u32, layer: usize) -> &[Act] {
        let base = (slot as usize) * self.kv_stride + layer * 2 * self.d_model;
        &self.kv_pool[base..base + self.d_model]
    }

    #[inline]
    fn slot_v(&self, slot: u32, layer: usize) -> &[Act] {
        let base = (slot as usize) * self.kv_stride + (layer * 2 + 1) * self.d_model;
        &self.kv_pool[base..base + self.d_model]
    }

    #[inline]
    fn slot_h_norm(&self, slot: u32) -> &[Act] {
        let base = (slot as usize) * self.d_model;
        &self.h_norm_pool[base..base + self.d_model]
    }

    #[inline]
    fn slot_log_z(&self, slot: u32) -> Option<Act> {
        let s = &self.slots[slot as usize];
        if s.has_log_z { Some(s.log_z) } else { None }
    }

    fn set_slot_log_z(&mut self, slot: u32, log_z: Act) {
        let s = &mut self.slots[slot as usize];
        s.log_z = log_z;
        s.has_log_z = true;
    }

    fn touch(&mut self, slot: u32) {
        if self.head == slot || self.capacity == 0 {
            return;
        }
        self.detach(slot);
        self.push_front(slot);
    }

    fn insert(
        &mut self,
        key: PrefixKey,
        kv_by_layer: &[(&[Act], &[Act])],
        h_norm: &[Act],
        log_z: Option<Act>,
    ) {
        if self.capacity == 0 {
            return;
        }
        if let Some(&existing) = self.map.get(&key) {
            if let Some(lz) = log_z {
                self.set_slot_log_z(existing, lz);
            }
            self.touch(existing);
            return;
        }

        let slot_idx = if self.slots.len() < self.capacity {
            let idx = self.slots.len() as u32;
            self.slots.push(CacheSlotMeta {
                key: key.clone(),
                log_z: log_z.unwrap_or_default(),
                has_log_z: log_z.is_some(),
                prev: NONE_U32,
                next: NONE_U32,
            });
            self.kv_pool
                .resize((idx as usize + 1) * self.kv_stride, Act::default());
            self.h_norm_pool
                .resize((idx as usize + 1) * self.d_model, Act::default());
            idx
        } else {
            let victim = self.tail;
            self.detach(victim);
            let old_key = std::mem::replace(&mut self.slots[victim as usize].key, key.clone());
            self.map.remove(&old_key);
            self.slots[victim as usize].log_z = log_z.unwrap_or_default();
            self.slots[victim as usize].has_log_z = log_z.is_some();
            victim
        };

        let kv_base = (slot_idx as usize) * self.kv_stride;
        for (l, &(k, v)) in kv_by_layer.iter().enumerate() {
            let l_base = kv_base + l * 2 * self.d_model;
            self.kv_pool[l_base..l_base + self.d_model].copy_from_slice(k);
            self.kv_pool[l_base + self.d_model..l_base + 2 * self.d_model].copy_from_slice(v);
        }
        let h_base = (slot_idx as usize) * self.d_model;
        self.h_norm_pool[h_base..h_base + self.d_model].copy_from_slice(h_norm);

        self.map.insert(key, slot_idx);
        self.push_front(slot_idx);
    }

    fn detach(&mut self, slot: u32) {
        let prev = self.slots[slot as usize].prev;
        let next = self.slots[slot as usize].next;
        if prev != NONE_U32 {
            self.slots[prev as usize].next = next;
        } else if self.head == slot {
            self.head = next;
        }
        if next != NONE_U32 {
            self.slots[next as usize].prev = prev;
        } else if self.tail == slot {
            self.tail = prev;
        }
        self.slots[slot as usize].prev = NONE_U32;
        self.slots[slot as usize].next = NONE_U32;
    }

    fn push_front(&mut self, slot: u32) {
        self.slots[slot as usize].prev = NONE_U32;
        self.slots[slot as usize].next = self.head;
        if self.head != NONE_U32 {
            self.slots[self.head as usize].prev = slot;
        } else {
            self.tail = slot;
        }
        self.head = slot;
    }
}

// ============================================================================
// 可复用工作区与推理会话
// ============================================================================

#[derive(Default)]
struct ScratchBuffers {
    x: Vec<Act>,
    norm: Vec<Act>,
    qkv: Vec<Act>,
    attn_out: Vec<Act>,
    proj_out: Vec<Act>,
    mlp_mid: Vec<Act>,
    mlp_out: Vec<Act>,
    h_norm: Vec<Act>,
    /// `[n_layers * miss_count * 2 * d_model]`
    miss_kv: Vec<Act>,
    /// 分块输出投影缓存（默认定点路径 `[8 * 256]` 驻留 L1d；legacy 浮点 `[6 * V]`）
    logits_tile: Vec<Act>,
    /// 单节点注意力分数缓存 `[max_seq_len]`
    attn_scores: Vec<Act>,
    /// 单节点祖先链索引 `[max_seq_len]`
    ancestors: Vec<usize>,
    /// 定点注意力权重工作区（Q0.30）
    #[cfg(not(feature = "legacy_float_neural_lm"))]
    attn_w_q30: Vec<i64>,
    /// 定点注意力加权 V 累加工作区（Q16.46）
    #[cfg(not(feature = "legacy_float_neural_lm"))]
    attn_acc_q46: Vec<i64>,
    /// 动态分组 32 维 INT8 激活缓存
    #[cfg(not(feature = "legacy_float_neural_lm"))]
    q_act: Vec<i8>,
    /// 动态分组 32 维激活幅值缓存（`Q16.16` `max_abs`）
    #[cfg(not(feature = "legacy_float_neural_lm"))]
    act_max: Vec<u32>,
}

impl ScratchBuffers {
    fn approx_bytes(&self) -> usize {
        #[allow(unused_mut)]
        let mut total = (self.x.capacity()
            + self.norm.capacity()
            + self.qkv.capacity()
            + self.attn_out.capacity()
            + self.proj_out.capacity()
            + self.mlp_mid.capacity()
            + self.mlp_out.capacity()
            + self.h_norm.capacity()
            + self.miss_kv.capacity()
            + self.logits_tile.capacity()
            + self.attn_scores.capacity())
            * std::mem::size_of::<Act>()
            + self.ancestors.capacity() * std::mem::size_of::<usize>();
        #[cfg(not(feature = "legacy_float_neural_lm"))]
        {
            total += (self.attn_w_q30.capacity() + self.attn_acc_q46.capacity())
                * std::mem::size_of::<i64>()
                + self.q_act.capacity()
                + self.act_max.capacity() * std::mem::size_of::<u32>();
        }
        total
    }
}

/// 单线程推理会话（封装可复用激活工作区与跨按键 LRU 缓存）。
pub struct NeuralLmSession {
    backend: SimdBackend,
    cache: PrefixCache,
    scratch: ScratchBuffers,
}

#[derive(Clone)]
struct DagNode {
    tok: u16,
    pos: usize,
    parent: Option<usize>,
    needs_output: bool,
    key: PrefixKey,
}

#[derive(Clone, Copy)]
enum NodeLocation {
    Cached(u32),
    Miss(usize),
}

impl NeuralLmSession {
    #[inline]
    pub fn backend(&self) -> SimdBackend {
        self.backend
    }

    #[inline]
    pub fn cache_len(&self) -> usize {
        self.cache.len()
    }

    pub fn clear_cache(&mut self) {
        self.cache.clear();
    }

    /// 返回当前会话（缓存 + 激活工作区）占用的近似堆字节数。
    pub fn approx_memory_bytes(&self) -> usize {
        self.cache.approx_bytes() + self.scratch.approx_bytes()
    }

    /// 精确评测单条 `(context, text)` 序列，返回每步 `logprob` 与 `log_Z`（与 Python 黄金脚本严格对齐）。
    pub fn eval_sequence(&mut self, lm: &NeuralLm, context: &str, text: &str) -> SequenceEval {
        let ctx_ids = if context.is_empty() {
            Vec::new()
        } else {
            lm.encode(context)
        };
        let target_ids = lm.encode(text);
        if target_ids.is_empty() {
            return SequenceEval {
                input_ids: Vec::new(),
                target_ids,
                offset: 0,
                step_logprobs: Vec::new(),
                step_log_z: Vec::new(),
                total_logprob: 0.0,
                step_logprobs_q16: Vec::new(),
                step_log_z_q16: Vec::new(),
                total_logprob_fixed: 0,
            };
        }

        let max_len = lm.inner.meta.max_seq_len;
        let mut input_ids = Vec::with_capacity(1 + ctx_ids.len() + target_ids.len() - 1);
        input_ids.push(BOS_ID);
        input_ids.extend_from_slice(&ctx_ids);
        input_ids.extend_from_slice(&target_ids[..target_ids.len() - 1]);

        let mut offset = ctx_ids.len() as isize;
        if input_ids.len() > max_len {
            let trim = input_ids.len() - max_len;
            input_ids.drain(..trim);
            offset -= trim as isize;
        }

        let seq_len = input_ids.len();
        let mut nodes = Vec::with_capacity(seq_len);
        for (i, &tok) in input_ids.iter().enumerate() {
            let parent = if i == 0 { None } else { Some(i - 1) };
            let key = PrefixKey::from_slice(&input_ids[..=i]);
            let needs_output = (i as isize) >= offset;
            nodes.push(DagNode {
                tok,
                pos: i,
                parent,
                needs_output,
                key,
            });
        }

        // 不污染生产缓存：eval_sequence 走独立直算路径，确保每次黄金单测都验证真实前向计算。
        let (h_norm_all, log_z_all, step_targets) = self.run_dag_uncached(lm, &nodes, |pos_idx| {
            let t = (pos_idx as isize) - offset;
            if t >= 0 && (t as usize) < target_ids.len() {
                Some(target_ids[t as usize])
            } else {
                None
            }
        });
        let _ = h_norm_all;

        #[cfg(not(feature = "legacy_float_neural_lm"))]
        {
            let mut step_logprobs = Vec::with_capacity(target_ids.len());
            let mut step_log_z = Vec::with_capacity(target_ids.len());
            let mut step_logprobs_q16 = Vec::with_capacity(target_ids.len());
            let mut step_log_z_q16 = Vec::with_capacity(target_ids.len());
            let mut total_q16: i64 = 0;
            for t in 0..target_ids.len() {
                let pos = offset + t as isize;
                if pos >= 0 && (pos as usize) < seq_len {
                    let p = pos as usize;
                    let lz = log_z_all[p];
                    let lp = step_targets[p].saturating_sub(lz);
                    step_logprobs_q16.push(lp);
                    step_log_z_q16.push(lz);
                    step_logprobs.push((lp as f32) * (1.0 / 65536.0));
                    step_log_z.push((lz as f32) * (1.0 / 65536.0));
                    total_q16 = total_q16.saturating_add(lp as i64);
                }
            }
            let total_fixed = rescore::q16_sum_to_log_prob(total_q16);
            SequenceEval {
                input_ids,
                target_ids,
                offset,
                step_logprobs,
                step_log_z,
                total_logprob: (total_fixed as f32) * (1.0 / 1024.0),
                step_logprobs_q16,
                step_log_z_q16,
                total_logprob_fixed: total_fixed,
            }
        }
        #[cfg(feature = "legacy_float_neural_lm")]
        {
            let mut step_logprobs = Vec::with_capacity(target_ids.len());
            let mut step_log_z = Vec::with_capacity(target_ids.len());
            let mut step_logprobs_q16 = Vec::with_capacity(target_ids.len());
            let mut step_log_z_q16 = Vec::with_capacity(target_ids.len());
            let mut total = 0.0f32;
            for t in 0..target_ids.len() {
                let pos = offset + t as isize;
                if pos >= 0 && (pos as usize) < seq_len {
                    let p = pos as usize;
                    let lz = log_z_all[p];
                    let lp = step_targets[p] - lz;
                    step_logprobs.push(lp);
                    step_log_z.push(lz);
                    step_logprobs_q16.push((lp * 65536.0).round() as i32);
                    step_log_z_q16.push((lz * 65536.0).round() as i32);
                    total += lp;
                }
            }
            SequenceEval {
                input_ids,
                target_ids,
                offset,
                step_logprobs,
                step_log_z,
                total_logprob: total,
                step_logprobs_q16,
                step_log_z_q16,
                total_logprob_fixed: (total * 1024.0).round() as i32,
            }
        }
    }

    /// 对一批候选句按前缀 Trie 批量打分（带跨按键 LRU 缓存，不限节点数）。
    pub fn score_candidates(
        &mut self,
        lm: &NeuralLm,
        context: &str,
        candidates: &[&str],
    ) -> TrieScoreReport {
        self.score_candidates_inner(lm, context, candidates, usize::MAX)
            .unwrap_or_else(|| TrieScoreReport {
                scores: vec![0.0; candidates.len()],
                scores_fixed: vec![0; candidates.len()],
                trie_nodes: 0,
                cache_hits: 0,
                cache_misses: 0,
                truncated_fallback: false,
            })
    }

    /// 带熔断上限的前缀 Trie 批量打分：当内部 Trie 节点数 `M > max_trie_nodes` 时立即返回 `None`（零神经计算）。
    pub fn score_candidates_capped(
        &mut self,
        lm: &NeuralLm,
        context: &str,
        candidates: &[&str],
        max_trie_nodes: usize,
    ) -> Option<TrieScoreReport> {
        self.score_candidates_inner(lm, context, candidates, max_trie_nodes)
    }

    fn score_candidates_inner(
        &mut self,
        lm: &NeuralLm,
        context: &str,
        candidates: &[&str],
        max_trie_nodes: usize,
    ) -> Option<TrieScoreReport> {
        if candidates.is_empty() {
            return Some(TrieScoreReport {
                scores: Vec::new(),
                scores_fixed: Vec::new(),
                trie_nodes: 0,
                cache_hits: 0,
                cache_misses: 0,
                truncated_fallback: false,
            });
        }

        let encoded: Vec<Vec<u16>> = candidates.iter().map(|c| lm.encode(c)).collect();
        if encoded.iter().all(|c| c.is_empty()) {
            return Some(TrieScoreReport {
                scores: vec![0.0; candidates.len()],
                scores_fixed: vec![0; candidates.len()],
                trie_nodes: 0,
                cache_hits: 0,
                cache_misses: 0,
                truncated_fallback: false,
            });
        }

        // 1. 构造内部前缀 Trie（与 rerank_eval.py::_build_internal_prefix_trie 完全一致）
        let mut trie_tok: Vec<u16> = vec![0];
        let mut trie_parent: Vec<Option<usize>> = vec![None];
        let mut trie_depth: Vec<usize> = vec![0];
        let mut trie_children: Vec<Vec<(u16, usize)>> = vec![Vec::new()];
        let mut cand_steps: Vec<Vec<(usize, u16)>> = Vec::with_capacity(encoded.len());
        let mut max_depth = 0usize;

        for c_ids in &encoded {
            let mut steps = Vec::with_capacity(c_ids.len());
            let m = c_ids.len();
            let mut u = 0usize;
            for (t, &tok) in c_ids.iter().enumerate() {
                steps.push((u, tok));
                if t + 1 < m {
                    let next_u = if let Some(&(_, v)) =
                        trie_children[u].iter().find(|&&(ch, _)| ch == tok)
                    {
                        v
                    } else {
                        let v = trie_tok.len();
                        if v >= max_trie_nodes {
                            // 超过熔断上限，立即中止返回 None
                            return None;
                        }
                        trie_children[u].push((tok, v));
                        trie_tok.push(tok);
                        trie_parent.push(Some(u));
                        let d = trie_depth[u] + 1;
                        trie_depth.push(d);
                        if d > max_depth {
                            max_depth = d;
                        }
                        trie_children.push(Vec::new());
                        v
                    };
                    u = next_u;
                }
            }
            cand_steps.push(steps);
        }

        let trie_nodes = trie_tok.len();
        if trie_nodes > max_trie_nodes {
            return None;
        }

        let ctx_ids = if context.is_empty() {
            Vec::new()
        } else {
            lm.encode(context)
        };
        let prefix_len = 1 + ctx_ids.len();
        let max_seq_needed = prefix_len + max_depth;
        if max_seq_needed > lm.inner.meta.max_seq_len {
            // 超出模型最大上下文窗口：退回逐候选左截断精确计算，与黄金脚本行为一致
            let mut scores = Vec::with_capacity(candidates.len());
            let mut scores_fixed = Vec::with_capacity(candidates.len());
            for &c in candidates {
                let ev = self.eval_sequence(lm, context, c);
                scores.push(ev.total_logprob);
                scores_fixed.push(ev.total_logprob_fixed);
            }
            return Some(TrieScoreReport {
                scores,
                scores_fixed,
                trie_nodes,
                cache_hits: 0,
                cache_misses: trie_nodes,
                truncated_fallback: true,
            });
        }

        // 2. 合并上文链 [BOS, ctx_0, ..., ctx_{C-1}] + 内部 Trie 节点为拓扑有序 DAG
        //    dag_idx = 0..prefix_len-1 是纯上文前缀，dag_idx = prefix_len - 1 是 Trie 根（u=0）
        let root_dag_idx = prefix_len - 1;
        let total_nodes = root_dag_idx + trie_nodes;
        let mut nodes: Vec<DagNode> = Vec::with_capacity(total_nodes);

        // 构造上文前缀节点 [0..=root_dag_idx]
        let mut prefix_seq = Vec::with_capacity(prefix_len);
        prefix_seq.push(BOS_ID);
        prefix_seq.extend_from_slice(&ctx_ids);
        for (i, &tok) in prefix_seq.iter().enumerate() {
            let parent = if i == 0 { None } else { Some(i - 1) };
            let key = PrefixKey::from_slice(&prefix_seq[..=i]);
            nodes.push(DagNode {
                tok,
                pos: i,
                parent,
                needs_output: i == root_dag_idx,
                key,
            });
        }

        // 构造内部 Trie 非根节点（u = 1..trie_nodes）
        for u in 1..trie_nodes {
            let p_trie = trie_parent[u].unwrap_or(0);
            let p_dag = root_dag_idx + p_trie;
            let key = nodes[p_dag].key.extend_one(trie_tok[u]);
            nodes.push(DagNode {
                tok: trie_tok[u],
                pos: nodes[p_dag].pos + 1,
                parent: Some(p_dag),
                needs_output: true,
                key,
            });
        }

        // 3. 查询跨按键 LRU 缓存（本阶段只读不驱逐，确保前向读取期间槽位稳定）
        let mut locations: Vec<NodeLocation> = Vec::with_capacity(total_nodes);
        let mut miss_nodes: Vec<usize> = Vec::new();
        let mut hit_slots: Vec<u32> = Vec::new();
        let mut cache_hits = 0usize;
        let mut cache_misses = 0usize;

        for (dag_idx, node) in nodes.iter().enumerate() {
            if let Some(slot) = self.cache.peek(&node.key) {
                locations.push(NodeLocation::Cached(slot));
                hit_slots.push(slot);
                if dag_idx >= root_dag_idx {
                    cache_hits += 1;
                }
            } else {
                let m_idx = miss_nodes.len();
                miss_nodes.push(dag_idx);
                locations.push(NodeLocation::Miss(m_idx));
                if dag_idx >= root_dag_idx {
                    cache_misses += 1;
                }
            }
        }

        // 4. 对全部未命中骨干的节点执行一次批量 Transformer 前向
        let inn = &lm.inner;
        let d = inn.meta.d_model;
        let l_cnt = inn.meta.n_layers;
        let miss_cnt = miss_nodes.len();
        if miss_cnt > 0 {
            self.run_backbone_batch(lm, &nodes, &locations, &miss_nodes);
        }

        // 5. 收集需要计算精确 log_Z 的节点（未命中节点 或 命中但此前仅作为上文未算 log_Z）
        let mut need_log_z_dag: Vec<usize> = Vec::new();
        for (dag_idx, node) in nodes.iter().enumerate() {
            if !node.needs_output {
                continue;
            }
            match locations[dag_idx] {
                NodeLocation::Miss(_) => need_log_z_dag.push(dag_idx),
                NodeLocation::Cached(slot) => {
                    if self.cache.slot_log_z(slot).is_none() {
                        need_log_z_dag.push(dag_idx);
                    }
                }
            }
        }

        // 收集每个 Trie 节点去重后的出边目标字，以便在分块输出投影时顺带直接读出 logit
        let mut trie_targets: Vec<Vec<u16>> = vec![Vec::new(); trie_nodes];
        for steps in &cand_steps {
            for &(u, tok) in steps {
                if !trie_targets[u].contains(&tok) {
                    trie_targets[u].push(tok);
                }
            }
        }

        let mut node_log_z: Vec<Act> = vec![Act::default(); total_nodes];
        for (dag_idx, &loc) in locations.iter().enumerate() {
            if let NodeLocation::Cached(slot) = loc
                && let Some(lz) = self.cache.slot_log_z(slot)
            {
                node_log_z[dag_idx] = lz;
            }
        }

        // 存储 (trie_node_u, target_tok) -> logit（针对刚算完输出投影的节点直接复用；缓存命中节点用 O(d) 点积）
        let mut computed_logits: Vec<Vec<(u16, Act)>> = vec![Vec::new(); trie_nodes];
        if !need_log_z_dag.is_empty() {
            self.compute_tiled_log_z(
                lm,
                &locations,
                &need_log_z_dag,
                root_dag_idx,
                &trie_targets,
                &mut node_log_z,
                &mut computed_logits,
            );
        }

        // 对缓存已命中 log_Z 的节点：仅对实际分叉目标字做 O(d) 点积补算（手册 §8.3 #4）
        let backing: &[u8] = &inn.backing;
        #[cfg(not(feature = "legacy_float_neural_lm"))]
        {
            let emb_view = inn.emb_w.as_view(backing);
            let kernel = self.backend.to_rescore_kernel();
            let ng = d / rescore::GROUP_SIZE;
            self.scratch.q_act.resize(d, 0);
            self.scratch.act_max.resize(ng, 0);
            for u in 0..trie_nodes {
                if !computed_logits[u].is_empty() || trie_targets[u].is_empty() {
                    continue;
                }
                let dag_idx = root_dag_idx + u;
                let h_vec = match locations[dag_idx] {
                    NodeLocation::Cached(slot) => self.cache.slot_h_norm(slot),
                    NodeLocation::Miss(m_idx) => &self.scratch.h_norm[m_idx * d..(m_idx + 1) * d],
                };
                rescore::quantize_act_g32_q16(
                    h_vec,
                    &mut self.scratch.q_act[..d],
                    &mut self.scratch.act_max[..ng],
                );
                let list = &mut computed_logits[u];
                list.reserve(trie_targets[u].len());
                for &tok in &trie_targets[u] {
                    let row = tok as usize;
                    let logit = emb_view.matvec_row(
                        row,
                        &self.scratch.q_act[..d],
                        &self.scratch.act_max[..ng],
                        inn.out_bias[row],
                        kernel,
                    );
                    list.push((tok, logit));
                }
            }
        }
        #[cfg(feature = "legacy_float_neural_lm")]
        {
            for u in 0..trie_nodes {
                if !computed_logits[u].is_empty() || trie_targets[u].is_empty() {
                    continue;
                }
                let dag_idx = root_dag_idx + u;
                let h_vec = match locations[dag_idx] {
                    NodeLocation::Cached(slot) => self.cache.slot_h_norm(slot),
                    NodeLocation::Miss(m_idx) => &self.scratch.h_norm[m_idx * d..(m_idx + 1) * d],
                };
                let list = &mut computed_logits[u];
                list.reserve(trie_targets[u].len());
                for &tok in &trie_targets[u] {
                    let row = tok as usize;
                    let dot = dot_weight_row(backing, &inn.emb_w, row, h_vec, self.backend);
                    list.push((tok, dot + inn.out_bias[row]));
                }
            }
        }

        // 6. 汇总每条候选句的对数似然总分
        let mut scores = Vec::with_capacity(cand_steps.len());
        let mut scores_fixed = Vec::with_capacity(cand_steps.len());
        #[cfg(not(feature = "legacy_float_neural_lm"))]
        for steps in &cand_steps {
            let mut sum_q16: i64 = 0;
            for &(u, tok) in steps {
                let dag_idx = root_dag_idx + u;
                let logit = computed_logits[u]
                    .iter()
                    .find(|&&(t, _)| t == tok)
                    .map(|&(_, v)| v)
                    .unwrap_or(0);
                let step_lp = logit.saturating_sub(node_log_z[dag_idx]);
                sum_q16 = sum_q16.saturating_add(step_lp as i64);
            }
            let lp = rescore::q16_sum_to_log_prob(sum_q16);
            scores_fixed.push(lp);
            scores.push((lp as f32) * (1.0 / 1024.0));
        }
        #[cfg(feature = "legacy_float_neural_lm")]
        for steps in &cand_steps {
            let mut sum = 0.0f32;
            for &(u, tok) in steps {
                let dag_idx = root_dag_idx + u;
                let logit = computed_logits[u]
                    .iter()
                    .find(|&&(t, _)| t == tok)
                    .map(|&(_, v)| v)
                    .unwrap_or(0.0);
                sum += logit - node_log_z[dag_idx];
            }
            scores.push(sum);
            scores_fixed.push((sum * 1024.0).round() as i32);
        }

        // 7. 全部读取完成后，统一刷新 LRU 命中热度并写入新算节点
        if self.cache.capacity > 0 {
            for &slot in &hit_slots {
                self.cache.touch(slot);
            }
            // 更新此前已缓存但本次新补算了 log_Z 的槽位
            for &dag_idx in &need_log_z_dag {
                if let NodeLocation::Cached(slot) = locations[dag_idx] {
                    self.cache.set_slot_log_z(slot, node_log_z[dag_idx]);
                }
            }
            // 插入新算节点（保留所有层的 KV 与 h_norm，必要时附带 log_Z）
            let kv_layer_stride = miss_cnt * 2 * d;
            let mut kv_refs: Vec<(&[Act], &[Act])> = Vec::with_capacity(l_cnt);
            for (m_idx, &dag_idx) in miss_nodes.iter().enumerate() {
                kv_refs.clear();
                for l in 0..l_cnt {
                    let k_off = l * kv_layer_stride + m_idx * 2 * d;
                    let v_off = k_off + d;
                    kv_refs.push((
                        &self.scratch.miss_kv[k_off..k_off + d],
                        &self.scratch.miss_kv[v_off..v_off + d],
                    ));
                }
                let h_slice = &self.scratch.h_norm[m_idx * d..(m_idx + 1) * d];
                let lz = if nodes[dag_idx].needs_output {
                    Some(node_log_z[dag_idx])
                } else {
                    None
                };
                self.cache
                    .insert(nodes[dag_idx].key.clone(), &kv_refs, h_slice, lz);
            }
        }

        Some(TrieScoreReport {
            scores,
            scores_fixed,
            trie_nodes,
            cache_hits,
            cache_misses,
            truncated_fallback: false,
        })
    }

    /// `eval_sequence` 专用的无缓存全量前向，返回 `(h_norm, log_z, target_logits)`（全定点版，与 `compute_tiled_log_z` 逐位一致）。
    #[cfg(not(feature = "legacy_float_neural_lm"))]
    fn run_dag_uncached<F>(
        &mut self,
        lm: &NeuralLm,
        nodes: &[DagNode],
        target_for_pos: F,
    ) -> (Vec<Act>, Vec<Act>, Vec<Act>)
    where
        F: Fn(usize) -> Option<u16>,
    {
        let n = nodes.len();
        let locations: Vec<NodeLocation> = (0..n).map(NodeLocation::Miss).collect();
        let miss_nodes: Vec<usize> = (0..n).collect();
        self.run_backbone_batch(lm, nodes, &locations, &miss_nodes);

        let inn = &lm.inner;
        let d = inn.meta.d_model;
        let v = inn.meta.vocab_size;
        let ng = d / rescore::GROUP_SIZE;
        let backing: &[u8] = &inn.backing;
        let emb_view = inn.emb_w.as_view(backing);
        let kernel = self.backend.to_rescore_kernel();

        let mut need_indices: Vec<usize> = Vec::new();
        for (i, node) in nodes.iter().enumerate() {
            if node.needs_output {
                need_indices.push(i);
            }
        }

        let mut log_z_all = vec![0i32; n];
        let mut target_logits = vec![0i32; n];
        let m_need = need_indices.len();
        if m_need == 0 {
            return (
                self.scratch.h_norm[..n * d].to_vec(),
                log_z_all,
                target_logits,
            );
        }

        // 预先对所有输出节点做一次动态分组 32 维激活量化，避免在 V_BLK 循环内重复量化
        self.scratch.q_act.resize(m_need * d, 0);
        self.scratch.act_max.resize(m_need * ng, 0);
        for (idx, &dag_idx) in need_indices.iter().enumerate() {
            rescore::quantize_act_g32_q16(
                &self.scratch.h_norm[dag_idx * d..(dag_idx + 1) * d],
                &mut self.scratch.q_act[idx * d..(idx + 1) * d],
                &mut self.scratch.act_max[idx * ng..(idx + 1) * ng],
            );
        }

        const V_BLK: usize = rescore::LOGZ_TILE_V_BLK;
        const M_TILE: usize = 8;
        self.scratch.logits_tile.resize(M_TILE * V_BLK, 0);
        let mut acc_max = vec![i32::MIN; m_need];
        let mut acc_sum = vec![0u64; m_need];

        let mut row_start = 0usize;
        while row_start < v {
            let blk_len = (v - row_start).min(V_BLK);
            let row_end = row_start + blk_len;
            let emb_slice = emb_view.row_slice(row_start, blk_len);
            let bias_slice = &inn.out_bias[row_start..row_end];

            let mut m = 0usize;
            while m < m_need {
                let chunk = (m_need - m).min(M_TILE);
                rescore::linear_w8a8_g32_batch(
                    emb_slice.q_w,
                    emb_slice.w_qms,
                    blk_len,
                    d,
                    Some(bias_slice),
                    &self.scratch.q_act[m * d..(m + chunk) * d],
                    &self.scratch.act_max[m * ng..(m + chunk) * ng],
                    &mut self.scratch.logits_tile[..chunk * blk_len],
                    chunk,
                    kernel,
                );
                for c in 0..chunk {
                    let idx = m + c;
                    let dag_idx = need_indices[idx];
                    let row = &self.scratch.logits_tile[c * blk_len..(c + 1) * blk_len];
                    let (bm, bs) = rescore::logsumexp_block_q16(row);
                    let (nm, ns) = rescore::logsumexp_merge_q16(acc_max[idx], acc_sum[idx], bm, bs);
                    acc_max[idx] = nm;
                    acc_sum[idx] = ns;
                    if let Some(tok) = target_for_pos(dag_idx) {
                        let ti = tok as usize;
                        if ti >= row_start && ti < row_end {
                            target_logits[dag_idx] = row[ti - row_start];
                        }
                    }
                }
                m += chunk;
            }
            row_start = row_end;
        }

        for (idx, &dag_idx) in need_indices.iter().enumerate() {
            log_z_all[dag_idx] = rescore::logsumexp_finalize_q16(acc_max[idx], acc_sum[idx]);
        }

        (
            self.scratch.h_norm[..n * d].to_vec(),
            log_z_all,
            target_logits,
        )
    }

    /// 对 `miss_nodes` 批量执行 Embedding + `L` 层 Pre-LN 因果 Transformer + `ln_f`（全链路零浮点定点路径）。
    #[cfg(not(feature = "legacy_float_neural_lm"))]
    fn run_backbone_batch(
        &mut self,
        lm: &NeuralLm,
        nodes: &[DagNode],
        locations: &[NodeLocation],
        miss_nodes: &[usize],
    ) {
        let inn = &lm.inner;
        let backing: &[u8] = &inn.backing;
        let d = inn.meta.d_model;
        let l_cnt = inn.meta.n_layers;
        let n_heads = inn.meta.n_heads;
        let head_dim = inn.meta.head_dim;
        let eps_q32 = inn.meta.ln_eps_q32;
        let use_tanh_gelu = inn.meta.use_tanh_gelu();
        let bsz = miss_nodes.len();
        let kernel = self.backend.to_rescore_kernel();
        let emb_view = inn.emb_w.as_view(backing);
        let emb_ng = d / rescore::GROUP_SIZE;

        // 调整复用工作区尺寸（稳态下容量满足时零分配）
        self.scratch.x.resize(bsz * d, 0);
        self.scratch.norm.resize(bsz * d, 0);
        self.scratch.qkv.resize(bsz * 3 * d, 0);
        self.scratch.attn_out.resize(bsz * d, 0);
        self.scratch.proj_out.resize(bsz * d, 0);
        self.scratch.mlp_mid.resize(bsz * 4 * d, 0);
        self.scratch.mlp_out.resize(bsz * d, 0);
        self.scratch.h_norm.resize(bsz * d, 0);
        let kv_layer_stride = bsz * 2 * d;
        self.scratch.miss_kv.resize(l_cnt * kv_layer_stride, 0);
        if self.scratch.attn_scores.len() < inn.meta.max_seq_len {
            self.scratch.attn_scores.resize(inn.meta.max_seq_len, 0);
        }
        if self.scratch.attn_w_q30.len() < inn.meta.max_seq_len {
            self.scratch.attn_w_q30.resize(inn.meta.max_seq_len, 0);
        }
        if self.scratch.attn_acc_q46.len() < head_dim {
            self.scratch.attn_acc_q46.resize(head_dim, 0);
        }

        // Step 0: emb[tok] + pos_emb[pos]（纯整数 Q16.16）
        for (m_idx, &dag_idx) in miss_nodes.iter().enumerate() {
            let node = &nodes[dag_idx];
            let row = node.tok as usize;
            rescore::emb_lookup_add_pos_q16(
                &emb_view.q_w[row * d..(row + 1) * d],
                &emb_view.w_qms[row * emb_ng..(row + 1) * emb_ng],
                &inn.pos_emb[node.pos * d..(node.pos + 1) * d],
                &mut self.scratch.x[m_idx * d..(m_idx + 1) * d],
            );
        }

        let scale_qm = rescore::attn_scale_qm(head_dim);

        // Step 1: 逐层 Pre-LN Transformer Block（全部算子委托 rescore）
        for (l, blk) in inn.blocks.iter().enumerate() {
            // 1a. LayerNorm1
            rescore::layernorm_q16(
                &self.scratch.x[..bsz * d],
                &mut self.scratch.norm[..bsz * d],
                &blk.ln1_w,
                &blk.ln1_b,
                bsz,
                d,
                eps_q32,
            );

            // 1b. 批量 QKV 投影 [bsz, d] -> [bsz, 3*d]
            blk.qkv_w.as_view(backing).linear_batch_q16(
                Some(&blk.qkv_b),
                &self.scratch.norm[..bsz * d],
                &mut self.scratch.qkv[..bsz * 3 * d],
                bsz,
                &mut self.scratch.q_act,
                &mut self.scratch.act_max,
                kernel,
            );

            // 1c. 写入本层 miss_kv[l]（供本节点及其未命中后代注意力读取）
            let l_base = l * kv_layer_stride;
            for m_idx in 0..bsz {
                let qkv_base = m_idx * 3 * d;
                let dst_k = l_base + m_idx * 2 * d;
                let dst_v = dst_k + d;
                self.scratch.miss_kv[dst_k..dst_k + d]
                    .copy_from_slice(&self.scratch.qkv[qkv_base + d..qkv_base + 2 * d]);
                self.scratch.miss_kv[dst_v..dst_v + d]
                    .copy_from_slice(&self.scratch.qkv[qkv_base + 2 * d..qkv_base + 3 * d]);
            }

            // 1d. 沿父指针链执行全整数因果多头自注意力
            for (m_idx, &dag_idx) in miss_nodes.iter().enumerate() {
                self.scratch.ancestors.clear();
                let mut cur = Some(dag_idx);
                while let Some(a) = cur {
                    self.scratch.ancestors.push(a);
                    cur = nodes[a].parent;
                }
                self.scratch.ancestors.reverse();
                let t_len = self.scratch.ancestors.len();

                let q_all = &self.scratch.qkv[m_idx * 3 * d..m_idx * 3 * d + d];
                let out_all = &mut self.scratch.attn_out[m_idx * d..(m_idx + 1) * d];

                for h in 0..n_heads {
                    let h_off = h * head_dim;
                    let q_h = &q_all[h_off..h_off + head_dim];
                    let scores = &mut self.scratch.attn_scores[..t_len];
                    for (j, &anc_dag) in self.scratch.ancestors.iter().enumerate() {
                        let k_full = match locations[anc_dag] {
                            NodeLocation::Cached(slot) => self.cache.slot_k(slot, l),
                            NodeLocation::Miss(am) => {
                                let off = l_base + am * 2 * d;
                                &self.scratch.miss_kv[off..off + d]
                            }
                        };
                        scores[j] =
                            rescore::attn_dot_q16(q_h, &k_full[h_off..h_off + head_dim], scale_qm);
                    }

                    let w_q30 = &mut self.scratch.attn_w_q30[..t_len];
                    rescore::softmax_q16_to_q30(scores, w_q30);

                    let acc_q46 = &mut self.scratch.attn_acc_q46[..head_dim];
                    acc_q46.fill(0);
                    for (j, &anc_dag) in self.scratch.ancestors.iter().enumerate() {
                        let v_full = match locations[anc_dag] {
                            NodeLocation::Cached(slot) => self.cache.slot_v(slot, l),
                            NodeLocation::Miss(am) => {
                                let off = l_base + am * 2 * d + d;
                                &self.scratch.miss_kv[off..off + d]
                            }
                        };
                        rescore::attn_acc_weighted_v_q46(
                            acc_q46,
                            w_q30[j],
                            &v_full[h_off..h_off + head_dim],
                        );
                    }
                    rescore::attn_finalize_q46_to_q16(
                        acc_q46,
                        &mut out_all[h_off..h_off + head_dim],
                    );
                }
            }

            // 1e. 输出投影 + 饱和残差连接
            blk.proj_w.as_view(backing).linear_batch_q16(
                Some(&blk.proj_b),
                &self.scratch.attn_out[..bsz * d],
                &mut self.scratch.proj_out[..bsz * d],
                bsz,
                &mut self.scratch.q_act,
                &mut self.scratch.act_max,
                kernel,
            );
            rescore::add_inplace_q16(
                &mut self.scratch.x[..bsz * d],
                &self.scratch.proj_out[..bsz * d],
            );

            // 1f. LayerNorm2 + MLP (fc_in -> 定点 GELU -> fc_out) + 残差连接
            rescore::layernorm_q16(
                &self.scratch.x[..bsz * d],
                &mut self.scratch.norm[..bsz * d],
                &blk.ln2_w,
                &blk.ln2_b,
                bsz,
                d,
                eps_q32,
            );
            blk.fc_in_w.as_view(backing).linear_batch_q16(
                Some(&blk.fc_in_b),
                &self.scratch.norm[..bsz * d],
                &mut self.scratch.mlp_mid[..bsz * 4 * d],
                bsz,
                &mut self.scratch.q_act,
                &mut self.scratch.act_max,
                kernel,
            );
            rescore::gelu_inplace_q16(&mut self.scratch.mlp_mid[..bsz * 4 * d], use_tanh_gelu);
            blk.fc_out_w.as_view(backing).linear_batch_q16(
                Some(&blk.fc_out_b),
                &self.scratch.mlp_mid[..bsz * 4 * d],
                &mut self.scratch.mlp_out[..bsz * d],
                bsz,
                &mut self.scratch.q_act,
                &mut self.scratch.act_max,
                kernel,
            );
            rescore::add_inplace_q16(
                &mut self.scratch.x[..bsz * d],
                &self.scratch.mlp_out[..bsz * d],
            );
        }

        // Step 2: Final LayerNorm
        rescore::layernorm_q16(
            &self.scratch.x[..bsz * d],
            &mut self.scratch.h_norm[..bsz * d],
            &inn.ln_f_w,
            &inn.ln_f_b,
            bsz,
            d,
            eps_q32,
        );
    }

    /// 词表分块流式定点 `log_Z`（`V_BLK=256`、`M_TILE=8`，预量化 `h_norm` 一次复用全词表，零浮点）。
    #[cfg(not(feature = "legacy_float_neural_lm"))]
    #[allow(clippy::too_many_arguments)]
    fn compute_tiled_log_z(
        &mut self,
        lm: &NeuralLm,
        locations: &[NodeLocation],
        need_dag: &[usize],
        root_dag_idx: usize,
        trie_targets: &[Vec<u16>],
        node_log_z: &mut [Act],
        computed_logits: &mut [Vec<(u16, Act)>],
    ) {
        let inn = &lm.inner;
        let backing: &[u8] = &inn.backing;
        let emb_view = inn.emb_w.as_view(backing);
        let d = inn.meta.d_model;
        let v = inn.meta.vocab_size;
        let ng = d / rescore::GROUP_SIZE;
        let m_need = need_dag.len();
        let kernel = self.backend.to_rescore_kernel();
        const V_BLK: usize = rescore::LOGZ_TILE_V_BLK;
        const M_TILE: usize = 8;

        // 连续收集并一次性量化全部待投影节点的 h_norm，避免在 V_BLK 循环内重复量化 29 遍
        self.scratch.q_act.resize(m_need * d, 0);
        self.scratch.act_max.resize(m_need * ng, 0);
        for (idx, &dag_idx) in need_dag.iter().enumerate() {
            let src = match locations[dag_idx] {
                NodeLocation::Cached(slot) => self.cache.slot_h_norm(slot),
                NodeLocation::Miss(m_idx) => &self.scratch.h_norm[m_idx * d..(m_idx + 1) * d],
            };
            rescore::quantize_act_g32_q16(
                src,
                &mut self.scratch.q_act[idx * d..(idx + 1) * d],
                &mut self.scratch.act_max[idx * ng..(idx + 1) * ng],
            );
            if dag_idx >= root_dag_idx {
                let u = dag_idx - root_dag_idx;
                computed_logits[u].clear();
                computed_logits[u].reserve(trie_targets[u].len());
            }
        }

        // L1d 驻留分块 logits 缓冲（仅 8 * 256 * 4 = 8 KB）
        self.scratch.logits_tile.resize(M_TILE * V_BLK, 0);
        let mut acc_max = vec![i32::MIN; m_need];
        let mut acc_sum = vec![0u64; m_need];

        let mut row_start = 0usize;
        while row_start < v {
            let blk_len = (v - row_start).min(V_BLK);
            let row_end = row_start + blk_len;
            let emb_slice = emb_view.row_slice(row_start, blk_len);
            let bias_slice = &inn.out_bias[row_start..row_end];

            let mut m = 0usize;
            while m < m_need {
                let chunk = (m_need - m).min(M_TILE);
                rescore::linear_w8a8_g32_batch(
                    emb_slice.q_w,
                    emb_slice.w_qms,
                    blk_len,
                    d,
                    Some(bias_slice),
                    &self.scratch.q_act[m * d..(m + chunk) * d],
                    &self.scratch.act_max[m * ng..(m + chunk) * ng],
                    &mut self.scratch.logits_tile[..chunk * blk_len],
                    chunk,
                    kernel,
                );

                for c in 0..chunk {
                    let idx = m + c;
                    let row = &self.scratch.logits_tile[c * blk_len..(c + 1) * blk_len];
                    let (bm, bs) = rescore::logsumexp_block_q16(row);
                    let (nm, ns) = rescore::logsumexp_merge_q16(acc_max[idx], acc_sum[idx], bm, bs);
                    acc_max[idx] = nm;
                    acc_sum[idx] = ns;

                    let dag_idx = need_dag[idx];
                    if dag_idx >= root_dag_idx {
                        let u = dag_idx - root_dag_idx;
                        for &tok in &trie_targets[u] {
                            let ti = tok as usize;
                            if ti >= row_start && ti < row_end {
                                computed_logits[u].push((tok, row[ti - row_start]));
                            }
                        }
                    }
                }
                m += chunk;
            }
            row_start = row_end;
        }

        for (idx, &dag_idx) in need_dag.iter().enumerate() {
            node_log_z[dag_idx] = rescore::logsumexp_finalize_q16(acc_max[idx], acc_sum[idx]);
        }
    }

    /// `eval_sequence` 专用的无缓存全量前向，返回 `(h_norm, log_z, target_logits)`（legacy 浮点回滚路径）。
    #[cfg(feature = "legacy_float_neural_lm")]
    fn run_dag_uncached<F>(
        &mut self,
        lm: &NeuralLm,
        nodes: &[DagNode],
        target_for_pos: F,
    ) -> (Vec<f32>, Vec<f32>, Vec<f32>)
    where
        F: Fn(usize) -> Option<u16>,
    {
        let n = nodes.len();
        let locations: Vec<NodeLocation> = (0..n).map(NodeLocation::Miss).collect();
        let miss_nodes: Vec<usize> = (0..n).collect();
        self.run_backbone_batch(lm, nodes, &locations, &miss_nodes);

        let inn = &lm.inner;
        let d = inn.meta.d_model;
        let v = inn.meta.vocab_size;
        let backing: &[u8] = &inn.backing;

        let mut need_indices: Vec<usize> = Vec::new();
        for (i, node) in nodes.iter().enumerate() {
            if node.needs_output {
                need_indices.push(i);
            }
        }

        let mut log_z_all = vec![0.0f32; n];
        let mut target_logits = vec![0.0f32; n];
        const OUT_TILE: usize = 6;
        self.scratch.logits_tile.resize(OUT_TILE * v, 0.0);
        let mut h_tile = vec![0.0f32; OUT_TILE * d];

        let mut offset = 0usize;
        while offset < need_indices.len() {
            let chunk = (need_indices.len() - offset).min(OUT_TILE);
            for c in 0..chunk {
                let dag_idx = need_indices[offset + c];
                h_tile[c * d..(c + 1) * d]
                    .copy_from_slice(&self.scratch.h_norm[dag_idx * d..(dag_idx + 1) * d]);
            }
            linear_batch(
                backing,
                &inn.emb_w,
                Some(&inn.out_bias),
                &h_tile[..chunk * d],
                &mut self.scratch.logits_tile[..chunk * v],
                chunk,
                self.backend,
            );
            for c in 0..chunk {
                let dag_idx = need_indices[offset + c];
                let row = &self.scratch.logits_tile[c * v..(c + 1) * v];
                log_z_all[dag_idx] = logsumexp(row, self.backend);
                if let Some(tok) = target_for_pos(dag_idx) {
                    target_logits[dag_idx] = row[tok as usize];
                }
            }
            offset += chunk;
        }

        (
            self.scratch.h_norm[..n * d].to_vec(),
            log_z_all,
            target_logits,
        )
    }

    /// 对 `miss_nodes` 批量执行 Embedding + `L` 层 Pre-LN 因果 Transformer + `ln_f`（legacy 浮点回滚路径）。
    #[cfg(feature = "legacy_float_neural_lm")]
    fn run_backbone_batch(
        &mut self,
        lm: &NeuralLm,
        nodes: &[DagNode],
        locations: &[NodeLocation],
        miss_nodes: &[usize],
    ) {
        let inn = &lm.inner;
        let backing: &[u8] = &inn.backing;
        let d = inn.meta.d_model;
        let l_cnt = inn.meta.n_layers;
        let n_heads = inn.meta.n_heads;
        let head_dim = inn.meta.head_dim;
        let eps = inn.meta.ln_eps;
        let use_tanh_gelu = inn.meta.use_tanh_gelu();
        let bsz = miss_nodes.len();
        let backend = self.backend;

        // 调整复用工作区尺寸（稳态下容量满足时零分配）
        self.scratch.x.resize(bsz * d, 0.0);
        self.scratch.norm.resize(bsz * d, 0.0);
        self.scratch.qkv.resize(bsz * 3 * d, 0.0);
        self.scratch.attn_out.resize(bsz * d, 0.0);
        self.scratch.proj_out.resize(bsz * d, 0.0);
        self.scratch.mlp_mid.resize(bsz * 4 * d, 0.0);
        self.scratch.mlp_out.resize(bsz * d, 0.0);
        self.scratch.h_norm.resize(bsz * d, 0.0);
        let kv_layer_stride = bsz * 2 * d;
        self.scratch.miss_kv.resize(l_cnt * kv_layer_stride, 0.0);
        if self.scratch.attn_scores.len() < inn.meta.max_seq_len {
            self.scratch.attn_scores.resize(inn.meta.max_seq_len, 0.0);
        }

        // Step 0: emb[tok] + pos_emb[pos]
        for (m_idx, &dag_idx) in miss_nodes.iter().enumerate() {
            let node = &nodes[dag_idx];
            let dst = &mut self.scratch.x[m_idx * d..(m_idx + 1) * d];
            emb_lookup_add_pos(
                backing,
                &inn.emb_w,
                &inn.pos_emb,
                node.tok as usize,
                node.pos,
                dst,
                backend,
            );
        }

        let scale = 1.0f32 / (head_dim as f32).sqrt();

        // Step 1: 逐层 Pre-LN Transformer Block
        for (l, blk) in inn.blocks.iter().enumerate() {
            // 1a. LayerNorm1
            layernorm_batch(
                &self.scratch.x[..bsz * d],
                &mut self.scratch.norm[..bsz * d],
                &blk.ln1_w,
                &blk.ln1_b,
                bsz,
                d,
                eps,
            );

            // 1b. 批量 QKV 投影 [bsz, d] -> [bsz, 3*d]
            linear_batch(
                backing,
                &blk.qkv_w,
                Some(&blk.qkv_b),
                &self.scratch.norm[..bsz * d],
                &mut self.scratch.qkv[..bsz * 3 * d],
                bsz,
                backend,
            );

            // 1c. 写入本层 miss_kv[l]（供本节点及其未命中后代注意力读取）
            let l_base = l * kv_layer_stride;
            for m_idx in 0..bsz {
                let qkv_base = m_idx * 3 * d;
                let dst_k = l_base + m_idx * 2 * d;
                let dst_v = dst_k + d;
                self.scratch.miss_kv[dst_k..dst_k + d]
                    .copy_from_slice(&self.scratch.qkv[qkv_base + d..qkv_base + 2 * d]);
                self.scratch.miss_kv[dst_v..dst_v + d]
                    .copy_from_slice(&self.scratch.qkv[qkv_base + 2 * d..qkv_base + 3 * d]);
            }

            // 1d. 沿父指针链执行因果多头自注意力
            for (m_idx, &dag_idx) in miss_nodes.iter().enumerate() {
                self.scratch.ancestors.clear();
                let mut cur = Some(dag_idx);
                while let Some(a) = cur {
                    self.scratch.ancestors.push(a);
                    cur = nodes[a].parent;
                }
                self.scratch.ancestors.reverse();
                let t_len = self.scratch.ancestors.len();

                let q_all = &self.scratch.qkv[m_idx * 3 * d..m_idx * 3 * d + d];
                let out_all = &mut self.scratch.attn_out[m_idx * d..(m_idx + 1) * d];
                out_all.fill(0.0);

                for h in 0..n_heads {
                    let h_off = h * head_dim;
                    let q_h = &q_all[h_off..h_off + head_dim];
                    let scores = &mut self.scratch.attn_scores[..t_len];
                    let mut max_s = f32::NEG_INFINITY;

                    for (j, &anc_dag) in self.scratch.ancestors.iter().enumerate() {
                        let k_full = match locations[anc_dag] {
                            NodeLocation::Cached(slot) => self.cache.slot_k(slot, l),
                            NodeLocation::Miss(am) => {
                                let off = l_base + am * 2 * d;
                                &self.scratch.miss_kv[off..off + d]
                            }
                        };
                        let s = dot_f32(q_h, &k_full[h_off..h_off + head_dim], backend) * scale;
                        scores[j] = s;
                        if s > max_s {
                            max_s = s;
                        }
                    }

                    let mut sum_exp = 0.0f32;
                    for s in scores.iter_mut() {
                        let e = (*s - max_s).exp();
                        *s = e;
                        sum_exp += e;
                    }
                    let inv_sum = 1.0f32 / sum_exp;
                    let out_h = &mut out_all[h_off..h_off + head_dim];

                    for (j, &anc_dag) in self.scratch.ancestors.iter().enumerate() {
                        let w = scores[j] * inv_sum;
                        let v_full = match locations[anc_dag] {
                            NodeLocation::Cached(slot) => self.cache.slot_v(slot, l),
                            NodeLocation::Miss(am) => {
                                let off = l_base + am * 2 * d + d;
                                &self.scratch.miss_kv[off..off + d]
                            }
                        };
                        axpy_f32(out_h, w, &v_full[h_off..h_off + head_dim], backend);
                    }
                }
            }

            // 1e. 输出投影 + 残差连接
            linear_batch(
                backing,
                &blk.proj_w,
                Some(&blk.proj_b),
                &self.scratch.attn_out[..bsz * d],
                &mut self.scratch.proj_out[..bsz * d],
                bsz,
                backend,
            );
            add_inplace(
                &mut self.scratch.x[..bsz * d],
                &self.scratch.proj_out[..bsz * d],
            );

            // 1f. LayerNorm2 + MLP (fc_in -> GELU -> fc_out) + 残差连接
            layernorm_batch(
                &self.scratch.x[..bsz * d],
                &mut self.scratch.norm[..bsz * d],
                &blk.ln2_w,
                &blk.ln2_b,
                bsz,
                d,
                eps,
            );
            linear_batch(
                backing,
                &blk.fc_in_w,
                Some(&blk.fc_in_b),
                &self.scratch.norm[..bsz * d],
                &mut self.scratch.mlp_mid[..bsz * 4 * d],
                bsz,
                backend,
            );
            gelu_inplace(
                &mut self.scratch.mlp_mid[..bsz * 4 * d],
                use_tanh_gelu,
                backend,
            );
            linear_batch(
                backing,
                &blk.fc_out_w,
                Some(&blk.fc_out_b),
                &self.scratch.mlp_mid[..bsz * 4 * d],
                &mut self.scratch.mlp_out[..bsz * d],
                bsz,
                backend,
            );
            add_inplace(
                &mut self.scratch.x[..bsz * d],
                &self.scratch.mlp_out[..bsz * d],
            );
        }

        // Step 2: Final LayerNorm
        layernorm_batch(
            &self.scratch.x[..bsz * d],
            &mut self.scratch.h_norm[..bsz * d],
            &inn.ln_f_w,
            &inn.ln_f_b,
            bsz,
            d,
            eps,
        );
    }

    /// 词表分块流式 `log_Z`（legacy 浮点回滚路径）。
    #[cfg(feature = "legacy_float_neural_lm")]
    #[allow(clippy::too_many_arguments)]
    fn compute_tiled_log_z(
        &mut self,
        lm: &NeuralLm,
        locations: &[NodeLocation],
        need_dag: &[usize],
        root_dag_idx: usize,
        trie_targets: &[Vec<u16>],
        node_log_z: &mut [f32],
        computed_logits: &mut [Vec<(u16, f32)>],
    ) {
        let inn = &lm.inner;
        let backing: &[u8] = &inn.backing;
        let d = inn.meta.d_model;
        let v = inn.meta.vocab_size;
        let m_need = need_dag.len();
        const V_BLK: usize = 256;
        const M_TILE: usize = 6;

        // 连续收集全部待投影节点的 h_norm，复用 norm 缓冲区（<= 64 * 256 * 4 = 64 KB）
        self.scratch.norm.resize(m_need * d, 0.0);
        for (idx, &dag_idx) in need_dag.iter().enumerate() {
            let src = match locations[dag_idx] {
                NodeLocation::Cached(slot) => self.cache.slot_h_norm(slot),
                NodeLocation::Miss(m_idx) => &self.scratch.h_norm[m_idx * d..(m_idx + 1) * d],
            };
            self.scratch.norm[idx * d..(idx + 1) * d].copy_from_slice(src);
            if dag_idx >= root_dag_idx {
                let u = dag_idx - root_dag_idx;
                computed_logits[u].clear();
                computed_logits[u].reserve(trie_targets[u].len());
            }
        }

        // L1d 驻留分块 logits 缓冲（仅 6 * 256 * 4 = 6 KB）
        self.scratch.logits_tile.resize(M_TILE * V_BLK, 0.0);
        let mut acc_max = vec![f32::NEG_INFINITY; m_need];
        let mut acc_sum = vec![0.0f64; m_need];

        let mut row_start = 0usize;
        while row_start < v {
            let blk_len = (v - row_start).min(V_BLK);
            let row_end = row_start + blk_len;
            let emb_slice = inn.emb_w.row_slice(row_start, blk_len);
            let bias_slice = &inn.out_bias[row_start..row_end];

            let mut m = 0usize;
            while m < m_need {
                let chunk = (m_need - m).min(M_TILE);
                linear_batch(
                    backing,
                    &emb_slice,
                    Some(bias_slice),
                    &self.scratch.norm[m * d..(m + chunk) * d],
                    &mut self.scratch.logits_tile[..chunk * blk_len],
                    chunk,
                    self.backend,
                );

                for c in 0..chunk {
                    let idx = m + c;
                    let row = &self.scratch.logits_tile[c * blk_len..(c + 1) * blk_len];
                    let (b_max, b_sum) = logsumexp_pair(row, self.backend);
                    if acc_sum[idx] == 0.0 {
                        acc_max[idx] = b_max;
                        acc_sum[idx] = b_sum;
                    } else if b_max > acc_max[idx] {
                        acc_sum[idx] = acc_sum[idx] * ((acc_max[idx] - b_max) as f64).exp() + b_sum;
                        acc_max[idx] = b_max;
                    } else {
                        acc_sum[idx] += b_sum * ((b_max - acc_max[idx]) as f64).exp();
                    }

                    let dag_idx = need_dag[idx];
                    if dag_idx >= root_dag_idx {
                        let u = dag_idx - root_dag_idx;
                        for &tok in &trie_targets[u] {
                            let ti = tok as usize;
                            if ti >= row_start && ti < row_end {
                                computed_logits[u].push((tok, row[ti - row_start]));
                            }
                        }
                    }
                }
                m += chunk;
            }
            row_start = row_end;
        }

        for (idx, &dag_idx) in need_dag.iter().enumerate() {
            node_log_z[dag_idx] = acc_max[idx] + (acc_sum[idx].ln() as f32);
        }
    }
}

// ============================================================================
// 旧版浮点数学算子与 SIMD 微核（仅 `legacy_float_neural_lm` feature 启用，默认编译期剔除）
// ============================================================================

/// 精确 IEEE-754 half (`u16`) → single (`f32`) 标量转换（与硬件 F16C 逐位等价）。
#[cfg(feature = "legacy_float_neural_lm")]
#[inline]
pub fn f16_to_f32_scalar(bits: u16) -> f32 {
    let sign = ((bits & 0x8000) as u32) << 16;
    let exp = ((bits >> 10) & 0x1F) as u32;
    let mant = (bits & 0x03FF) as u32;

    let f32_bits = if exp == 0 {
        if mant == 0 {
            sign
        } else {
            // 规格化次正规数
            let mut m = mant;
            let mut e = 127 - 14;
            while (m & 0x0400) == 0 {
                m <<= 1;
                e -= 1;
            }
            m &= 0x03FF;
            sign | (e << 23) | (m << 13)
        }
    } else if exp == 31 {
        if mant == 0 {
            sign | 0x7F80_0000
        } else {
            sign | 0x7FC0_0000 | (mant << 13)
        }
    } else {
        sign | ((exp + (127 - 15)) << 23) | (mant << 13)
    };
    f32::from_bits(f32_bits)
}

/// 高精度 `erf(x)`（Abramowitz & Stegun 7.1.26，全局绝对误差 <= 1.5e-7）。
#[cfg(feature = "legacy_float_neural_lm")]
#[inline]
fn erf_f32_scalar(x: f32) -> f32 {
    let sign = if x < 0.0 { -1.0f64 } else { 1.0f64 };
    let ax = (x as f64).abs();
    let t = 1.0 / (1.0 + 0.3275911 * ax);
    let poly = (((((1.061405429 * t - 1.453152027) * t) + 1.421413741) * t - 0.284496736) * t
        + 0.254829592)
        * t;
    let y = 1.0 - poly * (-ax * ax).exp();
    (sign * y) as f32
}

#[cfg(feature = "legacy_float_neural_lm")]
#[inline]
fn add_inplace(dst: &mut [f32], src: &[f32]) {
    for (a, &b) in dst.iter_mut().zip(src.iter()) {
        *a += b;
    }
}

#[cfg(feature = "legacy_float_neural_lm")]
fn layernorm_batch(
    inp: &[f32],
    out: &mut [f32],
    w: &[f32],
    b: &[f32],
    bsz: usize,
    d: usize,
    eps: f32,
) {
    let inv_d = 1.0f64 / (d as f64);
    for row in 0..bsz {
        let base = row * d;
        let x = &inp[base..base + d];
        let y = &mut out[base..base + d];
        let mut sum = 0.0f64;
        for &v in x {
            sum += v as f64;
        }
        let mean = sum * inv_d;
        let mut var_sum = 0.0f64;
        for &v in x {
            let diff = (v as f64) - mean;
            var_sum += diff * diff;
        }
        let inv_std = (1.0f64 / (var_sum * inv_d + eps as f64).sqrt()) as f32;
        let mean_f = mean as f32;
        for i in 0..d {
            y[i] = (x[i] - mean_f) * inv_std * w[i] + b[i];
        }
    }
}

#[cfg(feature = "legacy_float_neural_lm")]
fn gelu_inplace(x: &mut [f32], use_tanh: bool, backend: SimdBackend) {
    if !use_tanh {
        #[cfg(target_arch = "x86_64")]
        if backend == SimdBackend::Avx2FmaF16c {
            // SAFETY: 已在创建会话时通过 is_x86_feature_detected! 验证 avx2/fma/f16c。
            unsafe {
                avx2::gelu_erf_inplace_avx2(x);
            }
            return;
        }
        let _ = backend;
        const INV_SQRT2: f32 = std::f32::consts::FRAC_1_SQRT_2;
        for v in x.iter_mut() {
            let xv = *v;
            *v = 0.5 * xv * (1.0 + erf_f32_scalar(xv * INV_SQRT2));
        }
    } else {
        const SQRT_2_OVER_PI: f32 = 0.797_884_6;
        for v in x.iter_mut() {
            let xv = *v;
            let inner = SQRT_2_OVER_PI * (xv + 0.044715 * xv * xv * xv);
            *v = 0.5 * xv * (1.0 + inner.tanh());
        }
    }
}

#[cfg(feature = "legacy_float_neural_lm")]
fn logsumexp(logits: &[f32], backend: SimdBackend) -> f32 {
    let (max_v, sum) = logsumexp_pair(logits, backend);
    max_v + (sum.ln() as f32)
}

#[cfg(feature = "legacy_float_neural_lm")]
#[inline]
fn logsumexp_pair(logits: &[f32], backend: SimdBackend) -> (f32, f64) {
    #[cfg(target_arch = "x86_64")]
    if backend == SimdBackend::Avx2FmaF16c {
        // SAFETY: 已验证 CPU 支持 AVX2 + FMA。
        return unsafe { avx2::logsumexp_pair_avx2(logits) };
    }
    let _ = backend;
    logsumexp_pair_scalar(logits)
}

#[cfg(feature = "legacy_float_neural_lm")]
#[allow(dead_code)]
fn logsumexp_scalar(logits: &[f32]) -> f32 {
    let (max_v, sum) = logsumexp_pair_scalar(logits);
    max_v + (sum.ln() as f32)
}

#[cfg(feature = "legacy_float_neural_lm")]
#[inline]
fn logsumexp_pair_scalar(logits: &[f32]) -> (f32, f64) {
    let mut max_v = f32::NEG_INFINITY;
    for &v in logits {
        if v > max_v {
            max_v = v;
        }
    }
    let mut sum = 0.0f64;
    for &v in logits {
        sum += ((v - max_v) as f64).exp();
    }
    (max_v, sum)
}

#[cfg(feature = "legacy_float_neural_lm")]
#[inline]
fn dot_f32(a: &[f32], b: &[f32], backend: SimdBackend) -> f32 {
    #[cfg(target_arch = "x86_64")]
    if backend == SimdBackend::Avx2FmaF16c {
        // SAFETY: 已验证 AVX2 + FMA。
        return unsafe { avx2::dot_f32_avx2(a, b) };
    }
    let _ = backend;
    let mut s = 0.0f32;
    for (&x, &y) in a.iter().zip(b.iter()) {
        s += x * y;
    }
    s
}

#[cfg(feature = "legacy_float_neural_lm")]
#[inline]
fn axpy_f32(dst: &mut [f32], alpha: f32, src: &[f32], backend: SimdBackend) {
    #[cfg(target_arch = "x86_64")]
    if backend == SimdBackend::Avx2FmaF16c {
        // SAFETY: 已验证 AVX2 + FMA。
        unsafe {
            avx2::axpy_f32_avx2(dst, alpha, src);
        }
        return;
    }
    let _ = backend;
    for (d, &s) in dst.iter_mut().zip(src.iter()) {
        *d += alpha * s;
    }
}

#[cfg(feature = "legacy_float_neural_lm")]
fn emb_lookup_add_pos(
    backing: &[u8],
    emb: &WeightMatrix2D,
    pos_emb: &[f32],
    tok_row: usize,
    pos: usize,
    dst: &mut [f32],
    backend: SimdBackend,
) {
    let d = emb.cols;
    let pos_slice = &pos_emb[pos * d..(pos + 1) * d];
    let data = &backing[emb.data_off..emb.data_off + emb.data_len];
    match emb.dtype {
        TensorDtype::F32 => {
            let row_off = tok_row * d * 4;
            for i in 0..d {
                dst[i] = read_f32_le(data, row_off + i * 4) + pos_slice[i];
            }
        }
        TensorDtype::F16 => {
            let row_off = tok_row * d * 2;
            #[cfg(target_arch = "x86_64")]
            if backend == SimdBackend::Avx2FmaF16c {
                // SAFETY: 已验证 AVX2 + F16C。
                unsafe {
                    avx2::emb_f16_add_pos_avx2(&data[row_off..row_off + d * 2], pos_slice, dst);
                }
                return;
            }
            let _ = backend;
            for i in 0..d {
                dst[i] = f16_to_f32_scalar(read_u16_le(data, row_off + i * 2)) + pos_slice[i];
            }
        }
        TensorDtype::I8PerRowSym => {
            let scales = &backing[emb.scale_off..emb.scale_off + emb.scale_len];
            let s = read_f32_le(scales, tok_row * 4);
            let row_off = tok_row * d;
            for i in 0..d {
                dst[i] = (data[row_off + i] as i8 as f32) * s + pos_slice[i];
            }
        }
        TensorDtype::I8G32Sym => {
            let ng = d / GROUP_SIZE_G32;
            let scales = &backing[emb.scale_off..emb.scale_off + emb.scale_len];
            let row_off = tok_row * d;
            let s_row_off = tok_row * ng * 4;
            for g in 0..ng {
                let s = read_f32_le(scales, s_row_off + g * 4);
                let g_base = g * GROUP_SIZE_G32;
                for j in 0..GROUP_SIZE_G32 {
                    dst[g_base + j] =
                        (data[row_off + g_base + j] as i8 as f32) * s + pos_slice[g_base + j];
                }
            }
        }
    }
}

#[cfg(feature = "legacy_float_neural_lm")]
fn dot_weight_row(
    backing: &[u8],
    mat: &WeightMatrix2D,
    row: usize,
    x: &[f32],
    backend: SimdBackend,
) -> f32 {
    let k = mat.cols;
    let data = &backing[mat.data_off..mat.data_off + mat.data_len];
    #[cfg(target_arch = "x86_64")]
    if backend == SimdBackend::Avx2FmaF16c {
        // SAFETY: 已验证 AVX2 + FMA + F16C。
        return unsafe {
            match mat.dtype {
                TensorDtype::F16 => {
                    avx2::dot_row_f16_avx2(&data[row * k * 2..(row + 1) * k * 2], x)
                }
                TensorDtype::F32 => {
                    avx2::dot_row_f32_avx2(&data[row * k * 4..(row + 1) * k * 4], x)
                }
                TensorDtype::I8PerRowSym => {
                    let scales = &backing[mat.scale_off..mat.scale_off + mat.scale_len];
                    let s = read_f32_le(scales, row * 4);
                    avx2::dot_row_i8_unscaled_avx2(&data[row * k..(row + 1) * k], x) * s
                }
                TensorDtype::I8G32Sym => {
                    let ng = k / GROUP_SIZE_G32;
                    let scales = &backing[mat.scale_off..mat.scale_off + mat.scale_len];
                    avx2::dot_row_i8g32_avx2(
                        &data[row * k..(row + 1) * k],
                        &scales[row * ng * 4..(row + 1) * ng * 4],
                        x,
                    )
                }
            }
        };
    }
    let _ = backend;
    match mat.dtype {
        TensorDtype::F32 => {
            let base = row * k * 4;
            let mut acc = 0.0f64;
            for (i, &xi) in x.iter().enumerate().take(k) {
                acc += (read_f32_le(data, base + i * 4) as f64) * (xi as f64);
            }
            acc as f32
        }
        TensorDtype::F16 => {
            let base = row * k * 2;
            let mut acc = 0.0f64;
            for (i, &xi) in x.iter().enumerate().take(k) {
                acc += (f16_to_f32_scalar(read_u16_le(data, base + i * 2)) as f64) * (xi as f64);
            }
            acc as f32
        }
        TensorDtype::I8PerRowSym => {
            let scales = &backing[mat.scale_off..mat.scale_off + mat.scale_len];
            let s = read_f32_le(scales, row * 4) as f64;
            let base = row * k;
            let mut acc = 0.0f64;
            for i in 0..k {
                acc += (data[base + i] as i8 as f64) * (x[i] as f64);
            }
            (acc * s) as f32
        }
        TensorDtype::I8G32Sym => {
            let ng = k / GROUP_SIZE_G32;
            let scales = &backing[mat.scale_off..mat.scale_off + mat.scale_len];
            let base = row * k;
            let s_base = row * ng * 4;
            let mut acc = 0.0f64;
            for g in 0..ng {
                let s = read_f32_le(scales, s_base + g * 4) as f64;
                let gb = g * GROUP_SIZE_G32;
                let mut g_acc = 0.0f64;
                for j in 0..GROUP_SIZE_G32 {
                    g_acc += (data[base + gb + j] as i8 as f64) * (x[gb + j] as f64);
                }
                acc += g_acc * s;
            }
            acc as f32
        }
    }
}

/// 批量线性层 `Y[bsz, N] = X[bsz, K] @ W[N, K]^T + bias[N]`。
#[cfg(feature = "legacy_float_neural_lm")]
fn linear_batch(
    backing: &[u8],
    mat: &WeightMatrix2D,
    bias: Option<&[f32]>,
    x: &[f32],
    y: &mut [f32],
    bsz: usize,
    backend: SimdBackend,
) {
    #[cfg(all(target_arch = "aarch64", target_endian = "little"))]
    if backend == SimdBackend::Neon {
        match mat.dtype {
            TensorDtype::F16 if mat.cols.is_multiple_of(8) => {
                unsafe { aarch64::linear_batch::<false>(backing, mat, bias, x, y, bsz) };
                return;
            }
            TensorDtype::I8G32Sym => {
                unsafe { aarch64::linear_batch::<true>(backing, mat, bias, x, y, bsz) };
                return;
            }
            _ => {}
        }
    }
    #[cfg(target_arch = "x86_64")]
    if backend == SimdBackend::Avx2FmaF16c {
        // SAFETY: 已在创建会话时验证 CPU 支持 AVX2 + FMA + F16C。
        unsafe {
            avx2::linear_batch_avx2(backing, mat, bias, x, y, bsz);
        }
        return;
    }
    let _ = backend;
    linear_batch_scalar(backing, mat, bias, x, y, bsz);
}

#[cfg(feature = "legacy_float_neural_lm")]
fn linear_batch_scalar(
    backing: &[u8],
    mat: &WeightMatrix2D,
    bias: Option<&[f32]>,
    x: &[f32],
    y: &mut [f32],
    bsz: usize,
) {
    let n = mat.rows;
    let k = mat.cols;
    let data = &backing[mat.data_off..mat.data_off + mat.data_len];

    match mat.dtype {
        TensorDtype::F32 => {
            for row in 0..n {
                let b_val = bias.map_or(0.0, |b| b[row]) as f64;
                let w_off = row * k * 4;
                for m in 0..bsz {
                    let xm = &x[m * k..(m + 1) * k];
                    let mut acc = 0.0f64;
                    for (i, &xi) in xm.iter().enumerate().take(k) {
                        acc += (read_f32_le(data, w_off + i * 4) as f64) * (xi as f64);
                    }
                    y[m * n + row] = (acc + b_val) as f32;
                }
            }
        }
        TensorDtype::F16 => {
            for row in 0..n {
                let b_val = bias.map_or(0.0, |b| b[row]) as f64;
                let w_off = row * k * 2;
                for m in 0..bsz {
                    let xm = &x[m * k..(m + 1) * k];
                    let mut acc = 0.0f64;
                    for (i, &xi) in xm.iter().enumerate().take(k) {
                        acc += (f16_to_f32_scalar(read_u16_le(data, w_off + i * 2)) as f64)
                            * (xi as f64);
                    }
                    y[m * n + row] = (acc + b_val) as f32;
                }
            }
        }
        TensorDtype::I8PerRowSym => {
            let scales = &backing[mat.scale_off..mat.scale_off + mat.scale_len];
            for row in 0..n {
                let b_val = bias.map_or(0.0, |b| b[row]) as f64;
                let s = read_f32_le(scales, row * 4) as f64;
                let w_off = row * k;
                for m in 0..bsz {
                    let xm = &x[m * k..(m + 1) * k];
                    let mut acc = 0.0f64;
                    for i in 0..k {
                        acc += (data[w_off + i] as i8 as f64) * (xm[i] as f64);
                    }
                    y[m * n + row] = (acc * s + b_val) as f32;
                }
            }
        }
        TensorDtype::I8G32Sym => {
            let ng = k / GROUP_SIZE_G32;
            let scales = &backing[mat.scale_off..mat.scale_off + mat.scale_len];
            for row in 0..n {
                let b_val = bias.map_or(0.0, |b| b[row]) as f64;
                let w_off = row * k;
                let s_off = row * ng * 4;
                for m in 0..bsz {
                    let xm = &x[m * k..(m + 1) * k];
                    let mut acc = 0.0f64;
                    for g in 0..ng {
                        let s = read_f32_le(scales, s_off + g * 4) as f64;
                        let gb = g * GROUP_SIZE_G32;
                        let mut g_acc = 0.0f64;
                        for j in 0..GROUP_SIZE_G32 {
                            g_acc += (data[w_off + gb + j] as i8 as f64) * (xm[gb + j] as f64);
                        }
                        acc += g_acc * s;
                    }
                    y[m * n + row] = (acc + b_val) as f32;
                }
            }
        }
    }
}

#[cfg(all(
    feature = "legacy_float_neural_lm",
    target_arch = "aarch64",
    target_endian = "little"
))]
mod aarch64;

// ============================================================================
// x86_64 AVX2 + FMA + F16C 高性能寄存器分块微核（legacy 浮点回滚路径）
// ============================================================================

#[cfg(all(feature = "legacy_float_neural_lm", target_arch = "x86_64"))]
mod avx2 {
    use std::arch::x86_64::*;

    use super::{
        GROUP_SIZE_G32, TensorDtype, WeightMatrix2D, f16_to_f32_scalar, read_f32_le, read_u16_le,
    };

    #[inline]
    #[target_feature(enable = "avx2")]
    unsafe fn hsum256_ps(v: __m256) -> f32 {
        let hi = _mm256_extractf128_ps::<1>(v);
        let lo = _mm256_castps256_ps128(v);
        let sum128 = _mm_add_ps(lo, hi);
        let shuf = _mm_movehdup_ps(sum128);
        let sums = _mm_add_ps(sum128, shuf);
        let shuf2 = _mm_movehl_ps(shuf, sums);
        _mm_cvtss_f32(_mm_add_ss(sums, shuf2))
    }

    #[inline]
    #[target_feature(enable = "avx2")]
    unsafe fn hmax256_ps(v: __m256) -> f32 {
        let hi = _mm256_extractf128_ps::<1>(v);
        let lo = _mm256_castps256_ps128(v);
        let m128 = _mm_max_ps(lo, hi);
        let shuf = _mm_movehdup_ps(m128);
        let m2 = _mm_max_ps(m128, shuf);
        let shuf2 = _mm_movehl_ps(shuf, m2);
        _mm_cvtss_f32(_mm_max_ss(m2, shuf2))
    }

    /// 向量化高精度 `exp(z)`（Cody-Waite 范围约简 + 6 阶多项式，相对误差 < 2e-7）。
    /// 对 `z < -87.33654` 安全清零，避免次正规数与指数下溢。
    #[inline]
    #[target_feature(enable = "avx2,fma")]
    pub(super) unsafe fn exp_f32x8(z: __m256) -> __m256 {
        let min_z = _mm256_set1_ps(-87.336_54);
        let max_z = _mm256_set1_ps(88.376_26);
        let in_range = _mm256_cmp_ps::<_CMP_GE_OQ>(z, min_z);
        let zc = _mm256_min_ps(_mm256_max_ps(z, min_z), max_z);

        let log2e = _mm256_set1_ps(std::f32::consts::LOG2_E);
        let ln2_hi = _mm256_set1_ps(0.693_359_4);
        let ln2_lo = _mm256_set1_ps(-2.121_944_4e-4);

        let n = _mm256_round_ps::<{ _MM_FROUND_TO_NEAREST_INT | _MM_FROUND_NO_EXC }>(
            _mm256_mul_ps(zc, log2e),
        );
        let r = _mm256_fnmadd_ps(n, ln2_lo, _mm256_fnmadd_ps(n, ln2_hi, zc));

        let c6 = _mm256_set1_ps(1.388_888_9e-3);
        let c5 = _mm256_set1_ps(8.333_334e-3);
        let c4 = _mm256_set1_ps(4.166_666_8e-2);
        let c3 = _mm256_set1_ps(1.666_666_7e-1);
        let c2 = _mm256_set1_ps(0.5);
        let one = _mm256_set1_ps(1.0);

        let mut p = _mm256_fmadd_ps(c6, r, c5);
        p = _mm256_fmadd_ps(p, r, c4);
        p = _mm256_fmadd_ps(p, r, c3);
        p = _mm256_fmadd_ps(p, r, c2);
        p = _mm256_fmadd_ps(p, r, one);
        p = _mm256_fmadd_ps(p, r, one);

        let ni = _mm256_cvtps_epi32(n);
        let pow2n = _mm256_castsi256_ps(_mm256_slli_epi32::<23>(_mm256_add_epi32(
            ni,
            _mm256_set1_epi32(127),
        )));
        _mm256_and_ps(in_range, _mm256_mul_ps(p, pow2n))
    }

    #[target_feature(enable = "avx2,fma")]
    pub(super) unsafe fn logsumexp_pair_avx2(logits: &[f32]) -> (f32, f64) {
        unsafe {
            let len = logits.len();
            let ptr = logits.as_ptr();
            let mut i = 0usize;
            let mut vmax0 = _mm256_set1_ps(f32::NEG_INFINITY);
            let mut vmax1 = _mm256_set1_ps(f32::NEG_INFINITY);
            while i + 16 <= len {
                vmax0 = _mm256_max_ps(vmax0, _mm256_loadu_ps(ptr.add(i)));
                vmax1 = _mm256_max_ps(vmax1, _mm256_loadu_ps(ptr.add(i + 8)));
                i += 16;
            }
            let mut max_v = hmax256_ps(_mm256_max_ps(vmax0, vmax1));
            while i < len {
                let v = *ptr.add(i);
                if v > max_v {
                    max_v = v;
                }
                i += 1;
            }

            let vmax = _mm256_set1_ps(max_v);
            let mut acc0 = _mm256_setzero_ps();
            let mut acc1 = _mm256_setzero_ps();
            let mut j = 0usize;
            while j + 16 <= len {
                let z0 = _mm256_sub_ps(_mm256_loadu_ps(ptr.add(j)), vmax);
                let z1 = _mm256_sub_ps(_mm256_loadu_ps(ptr.add(j + 8)), vmax);
                acc0 = _mm256_add_ps(acc0, exp_f32x8(z0));
                acc1 = _mm256_add_ps(acc1, exp_f32x8(z1));
                j += 16;
            }
            let mut sum = hsum256_ps(_mm256_add_ps(acc0, acc1)) as f64;
            while j < len {
                sum += ((*ptr.add(j) - max_v) as f64).exp();
                j += 1;
            }
            (max_v, sum)
        }
    }

    #[allow(dead_code)]
    #[target_feature(enable = "avx2,fma")]
    pub(super) unsafe fn logsumexp_avx2(logits: &[f32]) -> f32 {
        unsafe {
            let (max_v, sum) = logsumexp_pair_avx2(logits);
            max_v + (sum.ln() as f32)
        }
    }

    #[target_feature(enable = "avx2,fma")]
    pub(super) unsafe fn gelu_erf_inplace_avx2(x: &mut [f32]) {
        unsafe {
            let len = x.len();
            let ptr = x.as_mut_ptr();
            let inv_sqrt2 = _mm256_set1_ps(std::f32::consts::FRAC_1_SQRT_2);
            let half = _mm256_set1_ps(0.5);
            let one = _mm256_set1_ps(1.0);
            let sign_mask = _mm256_set1_ps(-0.0);
            let p_const = _mm256_set1_ps(0.327_591_1);
            let a1 = _mm256_set1_ps(0.254_829_6);
            let a2 = _mm256_set1_ps(-0.284_496_72);
            let a3 = _mm256_set1_ps(1.421_413_8);
            let a4 = _mm256_set1_ps(-1.453_152_1);
            let a5 = _mm256_set1_ps(1.061_405_4);

            let mut i = 0usize;
            while i + 8 <= len {
                let xv = _mm256_loadu_ps(ptr.add(i));
                let z = _mm256_mul_ps(xv, inv_sqrt2);
                let sign = _mm256_and_ps(z, sign_mask);
                let az = _mm256_andnot_ps(sign_mask, z);
                let t = _mm256_div_ps(one, _mm256_fmadd_ps(p_const, az, one));
                let mut poly = _mm256_fmadd_ps(a5, t, a4);
                poly = _mm256_fmadd_ps(poly, t, a3);
                poly = _mm256_fmadd_ps(poly, t, a2);
                poly = _mm256_fmadd_ps(poly, t, a1);
                poly = _mm256_mul_ps(poly, t);

                let neg_z2 = _mm256_xor_ps(_mm256_mul_ps(az, az), sign_mask);
                let e = exp_f32x8(neg_z2);
                let abs_erf = _mm256_fnmadd_ps(poly, e, one);
                let erf_z = _mm256_xor_ps(abs_erf, sign);
                let res = _mm256_mul_ps(_mm256_mul_ps(half, xv), _mm256_add_ps(one, erf_z));
                _mm256_storeu_ps(ptr.add(i), res);
                i += 8;
            }
            while i < len {
                let xv = *ptr.add(i);
                *ptr.add(i) =
                    0.5 * xv * (1.0 + super::erf_f32_scalar(xv * std::f32::consts::FRAC_1_SQRT_2));
                i += 1;
            }
        }
    }

    #[target_feature(enable = "avx2,fma")]
    pub(super) unsafe fn dot_f32_avx2(a: &[f32], b: &[f32]) -> f32 {
        unsafe {
            let n = a.len().min(b.len());
            let pa = a.as_ptr();
            let pb = b.as_ptr();
            let mut i = 0usize;
            let mut acc0 = _mm256_setzero_ps();
            let mut acc1 = _mm256_setzero_ps();
            while i + 16 <= n {
                acc0 =
                    _mm256_fmadd_ps(_mm256_loadu_ps(pa.add(i)), _mm256_loadu_ps(pb.add(i)), acc0);
                acc1 = _mm256_fmadd_ps(
                    _mm256_loadu_ps(pa.add(i + 8)),
                    _mm256_loadu_ps(pb.add(i + 8)),
                    acc1,
                );
                i += 16;
            }
            while i + 8 <= n {
                acc0 =
                    _mm256_fmadd_ps(_mm256_loadu_ps(pa.add(i)), _mm256_loadu_ps(pb.add(i)), acc0);
                i += 8;
            }
            let mut s = hsum256_ps(_mm256_add_ps(acc0, acc1));
            while i < n {
                s += *pa.add(i) * *pb.add(i);
                i += 1;
            }
            s
        }
    }

    #[target_feature(enable = "avx2,fma")]
    pub(super) unsafe fn axpy_f32_avx2(dst: &mut [f32], alpha: f32, src: &[f32]) {
        unsafe {
            let n = dst.len().min(src.len());
            let pd = dst.as_mut_ptr();
            let ps = src.as_ptr();
            let va = _mm256_set1_ps(alpha);
            let mut i = 0usize;
            while i + 8 <= n {
                let d = _mm256_loadu_ps(pd.add(i));
                let s = _mm256_loadu_ps(ps.add(i));
                _mm256_storeu_ps(pd.add(i), _mm256_fmadd_ps(va, s, d));
                i += 8;
            }
            while i < n {
                *pd.add(i) += alpha * *ps.add(i);
                i += 1;
            }
        }
    }

    #[target_feature(enable = "avx2,f16c")]
    pub(super) unsafe fn emb_f16_add_pos_avx2(row_bytes: &[u8], pos: &[f32], dst: &mut [f32]) {
        unsafe {
            let d = dst.len();
            let pw = row_bytes.as_ptr();
            let pp = pos.as_ptr();
            let pd = dst.as_mut_ptr();
            let mut i = 0usize;
            while i + 8 <= d {
                let h8 = _mm_loadu_si128(pw.add(i * 2) as *const __m128i);
                let wf = _mm256_cvtph_ps(h8);
                let pf = _mm256_loadu_ps(pp.add(i));
                _mm256_storeu_ps(pd.add(i), _mm256_add_ps(wf, pf));
                i += 8;
            }
            while i < d {
                *pd.add(i) = f16_to_f32_scalar(read_u16_le(row_bytes, i * 2)) + *pp.add(i);
                i += 1;
            }
        }
    }

    #[target_feature(enable = "avx2,fma,f16c")]
    pub(super) unsafe fn dot_row_f16_avx2(row_bytes: &[u8], x: &[f32]) -> f32 {
        unsafe {
            let k = x.len();
            let pw = row_bytes.as_ptr();
            let px = x.as_ptr();
            let mut i = 0usize;
            let mut acc0 = _mm256_setzero_ps();
            let mut acc1 = _mm256_setzero_ps();
            while i + 16 <= k {
                let w0 = _mm256_cvtph_ps(_mm_loadu_si128(pw.add(i * 2) as *const __m128i));
                let w1 = _mm256_cvtph_ps(_mm_loadu_si128(pw.add((i + 8) * 2) as *const __m128i));
                acc0 = _mm256_fmadd_ps(w0, _mm256_loadu_ps(px.add(i)), acc0);
                acc1 = _mm256_fmadd_ps(w1, _mm256_loadu_ps(px.add(i + 8)), acc1);
                i += 16;
            }
            while i + 8 <= k {
                let w0 = _mm256_cvtph_ps(_mm_loadu_si128(pw.add(i * 2) as *const __m128i));
                acc0 = _mm256_fmadd_ps(w0, _mm256_loadu_ps(px.add(i)), acc0);
                i += 8;
            }
            let mut s = hsum256_ps(_mm256_add_ps(acc0, acc1));
            while i < k {
                s += f16_to_f32_scalar(read_u16_le(row_bytes, i * 2)) * *px.add(i);
                i += 1;
            }
            s
        }
    }

    #[target_feature(enable = "avx2,fma")]
    pub(super) unsafe fn dot_row_f32_avx2(row_bytes: &[u8], x: &[f32]) -> f32 {
        unsafe {
            let k = x.len();
            let pw = row_bytes.as_ptr();
            let px = x.as_ptr();
            let mut i = 0usize;
            let mut acc0 = _mm256_setzero_ps();
            let mut acc1 = _mm256_setzero_ps();
            while i + 16 <= k {
                let w0 = _mm256_loadu_ps(pw.add(i * 4) as *const f32);
                let w1 = _mm256_loadu_ps(pw.add((i + 8) * 4) as *const f32);
                acc0 = _mm256_fmadd_ps(w0, _mm256_loadu_ps(px.add(i)), acc0);
                acc1 = _mm256_fmadd_ps(w1, _mm256_loadu_ps(px.add(i + 8)), acc1);
                i += 16;
            }
            while i + 8 <= k {
                let w0 = _mm256_loadu_ps(pw.add(i * 4) as *const f32);
                acc0 = _mm256_fmadd_ps(w0, _mm256_loadu_ps(px.add(i)), acc0);
                i += 8;
            }
            let mut s = hsum256_ps(_mm256_add_ps(acc0, acc1));
            while i < k {
                s += read_f32_le(row_bytes, i * 4) * *px.add(i);
                i += 1;
            }
            s
        }
    }

    #[target_feature(enable = "avx2,fma")]
    pub(super) unsafe fn dot_row_i8_unscaled_avx2(row_bytes: &[u8], x: &[f32]) -> f32 {
        unsafe {
            let k = x.len();
            let pw = row_bytes.as_ptr();
            let px = x.as_ptr();
            let mut i = 0usize;
            let mut acc0 = _mm256_setzero_ps();
            let mut acc1 = _mm256_setzero_ps();
            while i + 16 <= k {
                let q0 = _mm256_cvtepi32_ps(_mm256_cvtepi8_epi32(_mm_loadl_epi64(
                    pw.add(i) as *const __m128i
                )));
                let q1 = _mm256_cvtepi32_ps(_mm256_cvtepi8_epi32(_mm_loadl_epi64(
                    pw.add(i + 8) as *const __m128i
                )));
                acc0 = _mm256_fmadd_ps(q0, _mm256_loadu_ps(px.add(i)), acc0);
                acc1 = _mm256_fmadd_ps(q1, _mm256_loadu_ps(px.add(i + 8)), acc1);
                i += 16;
            }
            while i + 8 <= k {
                let q0 = _mm256_cvtepi32_ps(_mm256_cvtepi8_epi32(_mm_loadl_epi64(
                    pw.add(i) as *const __m128i
                )));
                acc0 = _mm256_fmadd_ps(q0, _mm256_loadu_ps(px.add(i)), acc0);
                i += 8;
            }
            let mut s = hsum256_ps(_mm256_add_ps(acc0, acc1));
            while i < k {
                s += (*pw.add(i) as i8 as f32) * *px.add(i);
                i += 1;
            }
            s
        }
    }

    #[target_feature(enable = "avx2,fma")]
    pub(super) unsafe fn dot_row_i8g32_avx2(
        row_bytes: &[u8],
        scale_bytes: &[u8],
        x: &[f32],
    ) -> f32 {
        unsafe {
            let k = x.len();
            let ng = k / GROUP_SIZE_G32;
            let pw = row_bytes.as_ptr();
            let px = x.as_ptr();
            let mut acc = _mm256_setzero_ps();
            for g in 0..ng {
                let s = _mm256_set1_ps(read_f32_le(scale_bytes, g * 4));
                let gb = g * GROUP_SIZE_G32;
                let mut gacc = _mm256_setzero_ps();
                for sub in 0..4 {
                    let idx = gb + sub * 8;
                    let q = _mm256_cvtepi32_ps(_mm256_cvtepi8_epi32(_mm_loadl_epi64(
                        pw.add(idx) as *const __m128i
                    )));
                    gacc = _mm256_fmadd_ps(q, _mm256_loadu_ps(px.add(idx)), gacc);
                }
                acc = _mm256_fmadd_ps(gacc, s, acc);
            }
            hsum256_ps(acc)
        }
    }

    /// 统一 AVX2+FMA+F16C 寄存器分块（6×2 微核）批量线性层。
    #[target_feature(enable = "avx2,fma,f16c")]
    pub(super) unsafe fn linear_batch_avx2(
        backing: &[u8],
        mat: &WeightMatrix2D,
        bias: Option<&[f32]>,
        x: &[f32],
        y: &mut [f32],
        bsz: usize,
    ) {
        unsafe {
            let data = &backing[mat.data_off..mat.data_off + mat.data_len];
            match mat.dtype {
                TensorDtype::F16 => {
                    linear_batch_f16_avx2(data, mat.rows, mat.cols, bias, x, y, bsz)
                }
                TensorDtype::I8G32Sym => {
                    let scales = &backing[mat.scale_off..mat.scale_off + mat.scale_len];
                    linear_batch_i8g32_avx2(data, scales, mat.rows, mat.cols, bias, x, y, bsz);
                }
                TensorDtype::I8PerRowSym => {
                    let scales = &backing[mat.scale_off..mat.scale_off + mat.scale_len];
                    linear_batch_i8row_avx2(data, scales, mat.rows, mat.cols, bias, x, y, bsz);
                }
                TensorDtype::F32 => {
                    linear_batch_f32_avx2(data, mat.rows, mat.cols, bias, x, y, bsz)
                }
            }
        }
    }

    /// FP16 权重 `6×2` 寄存器分块微核：每次 `_mm256_cvtph_ps` 摊销到 6 个 batch 向量。
    #[target_feature(enable = "avx2,fma,f16c")]
    unsafe fn linear_batch_f16_avx2(
        data: &[u8],
        n: usize,
        k: usize,
        bias: Option<&[f32]>,
        x: &[f32],
        y: &mut [f32],
        bsz: usize,
    ) {
        unsafe {
            let pw = data.as_ptr();
            let px = x.as_ptr();
            let k_vec = k & !7;
            let row_bytes = k * 2;

            let mut m = 0usize;
            while m + 6 <= bsz {
                let x0 = px.add(m * k);
                let x1 = px.add((m + 1) * k);
                let x2 = px.add((m + 2) * k);
                let x3 = px.add((m + 3) * k);
                let x4 = px.add((m + 4) * k);
                let x5 = px.add((m + 5) * k);

                let mut row = 0usize;
                while row + 2 <= n {
                    let w0p = pw.add(row * row_bytes);
                    let w1p = pw.add((row + 1) * row_bytes);

                    let mut a00 = _mm256_setzero_ps();
                    let mut a10 = _mm256_setzero_ps();
                    let mut a20 = _mm256_setzero_ps();
                    let mut a30 = _mm256_setzero_ps();
                    let mut a40 = _mm256_setzero_ps();
                    let mut a50 = _mm256_setzero_ps();

                    let mut a01 = _mm256_setzero_ps();
                    let mut a11 = _mm256_setzero_ps();
                    let mut a21 = _mm256_setzero_ps();
                    let mut a31 = _mm256_setzero_ps();
                    let mut a41 = _mm256_setzero_ps();
                    let mut a51 = _mm256_setzero_ps();

                    let mut i = 0usize;
                    while i < k_vec {
                        let w0 = _mm256_cvtph_ps(_mm_loadu_si128(w0p.add(i * 2) as *const __m128i));
                        let w1 = _mm256_cvtph_ps(_mm_loadu_si128(w1p.add(i * 2) as *const __m128i));

                        let vx0 = _mm256_loadu_ps(x0.add(i));
                        a00 = _mm256_fmadd_ps(vx0, w0, a00);
                        a01 = _mm256_fmadd_ps(vx0, w1, a01);

                        let vx1 = _mm256_loadu_ps(x1.add(i));
                        a10 = _mm256_fmadd_ps(vx1, w0, a10);
                        a11 = _mm256_fmadd_ps(vx1, w1, a11);

                        let vx2 = _mm256_loadu_ps(x2.add(i));
                        a20 = _mm256_fmadd_ps(vx2, w0, a20);
                        a21 = _mm256_fmadd_ps(vx2, w1, a21);

                        let vx3 = _mm256_loadu_ps(x3.add(i));
                        a30 = _mm256_fmadd_ps(vx3, w0, a30);
                        a31 = _mm256_fmadd_ps(vx3, w1, a31);

                        let vx4 = _mm256_loadu_ps(x4.add(i));
                        a40 = _mm256_fmadd_ps(vx4, w0, a40);
                        a41 = _mm256_fmadd_ps(vx4, w1, a41);

                        let vx5 = _mm256_loadu_ps(x5.add(i));
                        a50 = _mm256_fmadd_ps(vx5, w0, a50);
                        a51 = _mm256_fmadd_ps(vx5, w1, a51);

                        i += 8;
                    }

                    let b0 = bias.map_or(0.0, |b| b[row]);
                    let b1 = bias.map_or(0.0, |b| b[row + 1]);
                    let mut s00 = hsum256_ps(a00) + b0;
                    let mut s10 = hsum256_ps(a10) + b0;
                    let mut s20 = hsum256_ps(a20) + b0;
                    let mut s30 = hsum256_ps(a30) + b0;
                    let mut s40 = hsum256_ps(a40) + b0;
                    let mut s50 = hsum256_ps(a50) + b0;

                    let mut s01 = hsum256_ps(a01) + b1;
                    let mut s11 = hsum256_ps(a11) + b1;
                    let mut s21 = hsum256_ps(a21) + b1;
                    let mut s31 = hsum256_ps(a31) + b1;
                    let mut s41 = hsum256_ps(a41) + b1;
                    let mut s51 = hsum256_ps(a51) + b1;

                    let r0_off = row * row_bytes;
                    let r1_off = (row + 1) * row_bytes;
                    while i < k {
                        let w0s = f16_to_f32_scalar(read_u16_le(data, r0_off + i * 2));
                        let w1s = f16_to_f32_scalar(read_u16_le(data, r1_off + i * 2));
                        s00 += *x0.add(i) * w0s;
                        s01 += *x0.add(i) * w1s;
                        s10 += *x1.add(i) * w0s;
                        s11 += *x1.add(i) * w1s;
                        s20 += *x2.add(i) * w0s;
                        s21 += *x2.add(i) * w1s;
                        s30 += *x3.add(i) * w0s;
                        s31 += *x3.add(i) * w1s;
                        s40 += *x4.add(i) * w0s;
                        s41 += *x4.add(i) * w1s;
                        s50 += *x5.add(i) * w0s;
                        s51 += *x5.add(i) * w1s;
                        i += 1;
                    }

                    y[m * n + row] = s00;
                    y[m * n + row + 1] = s01;
                    y[(m + 1) * n + row] = s10;
                    y[(m + 1) * n + row + 1] = s11;
                    y[(m + 2) * n + row] = s20;
                    y[(m + 2) * n + row + 1] = s21;
                    y[(m + 3) * n + row] = s30;
                    y[(m + 3) * n + row + 1] = s31;
                    y[(m + 4) * n + row] = s40;
                    y[(m + 4) * n + row + 1] = s41;
                    y[(m + 5) * n + row] = s50;
                    y[(m + 5) * n + row + 1] = s51;

                    row += 2;
                }
                while row < n {
                    let b0 = bias.map_or(0.0, |b| b[row]);
                    let r_slice = &data[row * row_bytes..(row + 1) * row_bytes];
                    for dm in 0..6 {
                        y[(m + dm) * n + row] =
                            dot_row_f16_avx2(r_slice, &x[(m + dm) * k..(m + dm + 1) * k]) + b0;
                    }
                    row += 1;
                }
                m += 6;
            }

            // 尾部剩余 1..5 行 batch：拆分为 4×3 / 2×4 / 1×4 静态寄存器微核（零栈溢出）
            if m + 4 <= bsz {
                let x0 = px.add(m * k);
                let x1 = px.add((m + 1) * k);
                let x2 = px.add((m + 2) * k);
                let x3 = px.add((m + 3) * k);
                let mut row = 0usize;
                while row + 3 <= n {
                    let w0p = pw.add(row * row_bytes);
                    let w1p = pw.add((row + 1) * row_bytes);
                    let w2p = pw.add((row + 2) * row_bytes);

                    let mut a00 = _mm256_setzero_ps();
                    let mut a10 = _mm256_setzero_ps();
                    let mut a20 = _mm256_setzero_ps();
                    let mut a30 = _mm256_setzero_ps();
                    let mut a01 = _mm256_setzero_ps();
                    let mut a11 = _mm256_setzero_ps();
                    let mut a21 = _mm256_setzero_ps();
                    let mut a31 = _mm256_setzero_ps();
                    let mut a02 = _mm256_setzero_ps();
                    let mut a12 = _mm256_setzero_ps();
                    let mut a22 = _mm256_setzero_ps();
                    let mut a32 = _mm256_setzero_ps();

                    let mut i = 0usize;
                    while i < k_vec {
                        let w0 = _mm256_cvtph_ps(_mm_loadu_si128(w0p.add(i * 2) as *const __m128i));
                        let w1 = _mm256_cvtph_ps(_mm_loadu_si128(w1p.add(i * 2) as *const __m128i));
                        let w2 = _mm256_cvtph_ps(_mm_loadu_si128(w2p.add(i * 2) as *const __m128i));

                        let vx0 = _mm256_loadu_ps(x0.add(i));
                        a00 = _mm256_fmadd_ps(vx0, w0, a00);
                        a01 = _mm256_fmadd_ps(vx0, w1, a01);
                        a02 = _mm256_fmadd_ps(vx0, w2, a02);

                        let vx1 = _mm256_loadu_ps(x1.add(i));
                        a10 = _mm256_fmadd_ps(vx1, w0, a10);
                        a11 = _mm256_fmadd_ps(vx1, w1, a11);
                        a12 = _mm256_fmadd_ps(vx1, w2, a12);

                        let vx2 = _mm256_loadu_ps(x2.add(i));
                        a20 = _mm256_fmadd_ps(vx2, w0, a20);
                        a21 = _mm256_fmadd_ps(vx2, w1, a21);
                        a22 = _mm256_fmadd_ps(vx2, w2, a22);

                        let vx3 = _mm256_loadu_ps(x3.add(i));
                        a30 = _mm256_fmadd_ps(vx3, w0, a30);
                        a31 = _mm256_fmadd_ps(vx3, w1, a31);
                        a32 = _mm256_fmadd_ps(vx3, w2, a32);
                        i += 8;
                    }

                    let b0 = bias.map_or(0.0, |b| b[row]);
                    let b1 = bias.map_or(0.0, |b| b[row + 1]);
                    let b2 = bias.map_or(0.0, |b| b[row + 2]);
                    let mut s00 = hsum256_ps(a00) + b0;
                    let mut s10 = hsum256_ps(a10) + b0;
                    let mut s20 = hsum256_ps(a20) + b0;
                    let mut s30 = hsum256_ps(a30) + b0;
                    let mut s01 = hsum256_ps(a01) + b1;
                    let mut s11 = hsum256_ps(a11) + b1;
                    let mut s21 = hsum256_ps(a21) + b1;
                    let mut s31 = hsum256_ps(a31) + b1;
                    let mut s02 = hsum256_ps(a02) + b2;
                    let mut s12 = hsum256_ps(a12) + b2;
                    let mut s22 = hsum256_ps(a22) + b2;
                    let mut s32 = hsum256_ps(a32) + b2;

                    while i < k {
                        let w0s = f16_to_f32_scalar(read_u16_le(data, row * row_bytes + i * 2));
                        let w1s =
                            f16_to_f32_scalar(read_u16_le(data, (row + 1) * row_bytes + i * 2));
                        let w2s =
                            f16_to_f32_scalar(read_u16_le(data, (row + 2) * row_bytes + i * 2));
                        s00 += *x0.add(i) * w0s;
                        s01 += *x0.add(i) * w1s;
                        s02 += *x0.add(i) * w2s;
                        s10 += *x1.add(i) * w0s;
                        s11 += *x1.add(i) * w1s;
                        s12 += *x1.add(i) * w2s;
                        s20 += *x2.add(i) * w0s;
                        s21 += *x2.add(i) * w1s;
                        s22 += *x2.add(i) * w2s;
                        s30 += *x3.add(i) * w0s;
                        s31 += *x3.add(i) * w1s;
                        s32 += *x3.add(i) * w2s;
                        i += 1;
                    }

                    y[m * n + row] = s00;
                    y[m * n + row + 1] = s01;
                    y[m * n + row + 2] = s02;
                    y[(m + 1) * n + row] = s10;
                    y[(m + 1) * n + row + 1] = s11;
                    y[(m + 1) * n + row + 2] = s12;
                    y[(m + 2) * n + row] = s20;
                    y[(m + 2) * n + row + 1] = s21;
                    y[(m + 2) * n + row + 2] = s22;
                    y[(m + 3) * n + row] = s30;
                    y[(m + 3) * n + row + 1] = s31;
                    y[(m + 3) * n + row + 2] = s32;
                    row += 3;
                }
                while row < n {
                    let b0 = bias.map_or(0.0, |b| b[row]);
                    let r_slice = &data[row * row_bytes..(row + 1) * row_bytes];
                    for dm in 0..4 {
                        y[(m + dm) * n + row] =
                            dot_row_f16_avx2(r_slice, &x[(m + dm) * k..(m + dm + 1) * k]) + b0;
                    }
                    row += 1;
                }
                m += 4;
            }

            if m + 2 <= bsz {
                let x0 = px.add(m * k);
                let x1 = px.add((m + 1) * k);
                let mut row = 0usize;
                while row + 4 <= n {
                    let w0p = pw.add(row * row_bytes);
                    let w1p = pw.add((row + 1) * row_bytes);
                    let w2p = pw.add((row + 2) * row_bytes);
                    let w3p = pw.add((row + 3) * row_bytes);

                    let mut a00 = _mm256_setzero_ps();
                    let mut a01 = _mm256_setzero_ps();
                    let mut a02 = _mm256_setzero_ps();
                    let mut a03 = _mm256_setzero_ps();
                    let mut a10 = _mm256_setzero_ps();
                    let mut a11 = _mm256_setzero_ps();
                    let mut a12 = _mm256_setzero_ps();
                    let mut a13 = _mm256_setzero_ps();

                    let mut i = 0usize;
                    while i < k_vec {
                        let vx0 = _mm256_loadu_ps(x0.add(i));
                        let vx1 = _mm256_loadu_ps(x1.add(i));
                        let w0 = _mm256_cvtph_ps(_mm_loadu_si128(w0p.add(i * 2) as *const __m128i));
                        let w1 = _mm256_cvtph_ps(_mm_loadu_si128(w1p.add(i * 2) as *const __m128i));
                        let w2 = _mm256_cvtph_ps(_mm_loadu_si128(w2p.add(i * 2) as *const __m128i));
                        let w3 = _mm256_cvtph_ps(_mm_loadu_si128(w3p.add(i * 2) as *const __m128i));
                        a00 = _mm256_fmadd_ps(vx0, w0, a00);
                        a10 = _mm256_fmadd_ps(vx1, w0, a10);
                        a01 = _mm256_fmadd_ps(vx0, w1, a01);
                        a11 = _mm256_fmadd_ps(vx1, w1, a11);
                        a02 = _mm256_fmadd_ps(vx0, w2, a02);
                        a12 = _mm256_fmadd_ps(vx1, w2, a12);
                        a03 = _mm256_fmadd_ps(vx0, w3, a03);
                        a13 = _mm256_fmadd_ps(vx1, w3, a13);
                        i += 8;
                    }

                    let b0 = bias.map_or(0.0, |b| b[row]);
                    let b1 = bias.map_or(0.0, |b| b[row + 1]);
                    let b2 = bias.map_or(0.0, |b| b[row + 2]);
                    let b3 = bias.map_or(0.0, |b| b[row + 3]);
                    let mut s00 = hsum256_ps(a00) + b0;
                    let mut s01 = hsum256_ps(a01) + b1;
                    let mut s02 = hsum256_ps(a02) + b2;
                    let mut s03 = hsum256_ps(a03) + b3;
                    let mut s10 = hsum256_ps(a10) + b0;
                    let mut s11 = hsum256_ps(a11) + b1;
                    let mut s12 = hsum256_ps(a12) + b2;
                    let mut s13 = hsum256_ps(a13) + b3;
                    while i < k {
                        let w0s = f16_to_f32_scalar(read_u16_le(data, row * row_bytes + i * 2));
                        let w1s =
                            f16_to_f32_scalar(read_u16_le(data, (row + 1) * row_bytes + i * 2));
                        let w2s =
                            f16_to_f32_scalar(read_u16_le(data, (row + 2) * row_bytes + i * 2));
                        let w3s =
                            f16_to_f32_scalar(read_u16_le(data, (row + 3) * row_bytes + i * 2));
                        s00 += *x0.add(i) * w0s;
                        s01 += *x0.add(i) * w1s;
                        s02 += *x0.add(i) * w2s;
                        s03 += *x0.add(i) * w3s;
                        s10 += *x1.add(i) * w0s;
                        s11 += *x1.add(i) * w1s;
                        s12 += *x1.add(i) * w2s;
                        s13 += *x1.add(i) * w3s;
                        i += 1;
                    }
                    y[m * n + row] = s00;
                    y[m * n + row + 1] = s01;
                    y[m * n + row + 2] = s02;
                    y[m * n + row + 3] = s03;
                    y[(m + 1) * n + row] = s10;
                    y[(m + 1) * n + row + 1] = s11;
                    y[(m + 1) * n + row + 2] = s12;
                    y[(m + 1) * n + row + 3] = s13;
                    row += 4;
                }
                while row < n {
                    let b0 = bias.map_or(0.0, |b| b[row]);
                    let r_slice = &data[row * row_bytes..(row + 1) * row_bytes];
                    y[m * n + row] = dot_row_f16_avx2(r_slice, &x[m * k..(m + 1) * k]) + b0;
                    y[(m + 1) * n + row] =
                        dot_row_f16_avx2(r_slice, &x[(m + 1) * k..(m + 2) * k]) + b0;
                    row += 1;
                }
                m += 2;
            }

            if m < bsz {
                let x0 = px.add(m * k);
                let mut row = 0usize;
                while row + 4 <= n {
                    let w0p = pw.add(row * row_bytes);
                    let w1p = pw.add((row + 1) * row_bytes);
                    let w2p = pw.add((row + 2) * row_bytes);
                    let w3p = pw.add((row + 3) * row_bytes);

                    let mut a0 = _mm256_setzero_ps();
                    let mut a1 = _mm256_setzero_ps();
                    let mut a2 = _mm256_setzero_ps();
                    let mut a3 = _mm256_setzero_ps();
                    let mut i = 0usize;
                    while i < k_vec {
                        let vx0 = _mm256_loadu_ps(x0.add(i));
                        a0 = _mm256_fmadd_ps(
                            vx0,
                            _mm256_cvtph_ps(_mm_loadu_si128(w0p.add(i * 2) as *const __m128i)),
                            a0,
                        );
                        a1 = _mm256_fmadd_ps(
                            vx0,
                            _mm256_cvtph_ps(_mm_loadu_si128(w1p.add(i * 2) as *const __m128i)),
                            a1,
                        );
                        a2 = _mm256_fmadd_ps(
                            vx0,
                            _mm256_cvtph_ps(_mm_loadu_si128(w2p.add(i * 2) as *const __m128i)),
                            a2,
                        );
                        a3 = _mm256_fmadd_ps(
                            vx0,
                            _mm256_cvtph_ps(_mm_loadu_si128(w3p.add(i * 2) as *const __m128i)),
                            a3,
                        );
                        i += 8;
                    }
                    let mut s0 = hsum256_ps(a0) + bias.map_or(0.0, |b| b[row]);
                    let mut s1 = hsum256_ps(a1) + bias.map_or(0.0, |b| b[row + 1]);
                    let mut s2 = hsum256_ps(a2) + bias.map_or(0.0, |b| b[row + 2]);
                    let mut s3 = hsum256_ps(a3) + bias.map_or(0.0, |b| b[row + 3]);
                    while i < k {
                        let xv = *x0.add(i);
                        s0 += xv * f16_to_f32_scalar(read_u16_le(data, row * row_bytes + i * 2));
                        s1 += xv
                            * f16_to_f32_scalar(read_u16_le(data, (row + 1) * row_bytes + i * 2));
                        s2 += xv
                            * f16_to_f32_scalar(read_u16_le(data, (row + 2) * row_bytes + i * 2));
                        s3 += xv
                            * f16_to_f32_scalar(read_u16_le(data, (row + 3) * row_bytes + i * 2));
                        i += 1;
                    }
                    y[m * n + row] = s0;
                    y[m * n + row + 1] = s1;
                    y[m * n + row + 2] = s2;
                    y[m * n + row + 3] = s3;
                    row += 4;
                }
                while row < n {
                    let b0 = bias.map_or(0.0, |b| b[row]);
                    let r_slice = &data[row * row_bytes..(row + 1) * row_bytes];
                    y[m * n + row] = dot_row_f16_avx2(r_slice, &x[m * k..(m + 1) * k]) + b0;
                    row += 1;
                }
            }
        }
    }

    /// Group-32 INT8 权重：外层按 `N_BLK=128` 切块保证权重驻留 L2，内层采用 `6×2 / 4×3 / 2×4 / 1×4` 静态微核。
    #[target_feature(enable = "avx2,fma")]
    #[allow(clippy::too_many_arguments)]
    unsafe fn linear_batch_i8g32_avx2(
        data: &[u8],
        scales: &[u8],
        n: usize,
        k: usize,
        bias: Option<&[f32]>,
        x: &[f32],
        y: &mut [f32],
        bsz: usize,
    ) {
        unsafe {
            let pw = data.as_ptr();
            let ps = scales.as_ptr();
            let px = x.as_ptr();
            let ng = k / GROUP_SIZE_G32;
            const N_BLK: usize = 128;

            let mut row0 = 0usize;
            while row0 < n {
                let row_end = (row0 + N_BLK).min(n);

                let mut m = 0usize;
                while m + 6 <= bsz {
                    let x0 = px.add(m * k);
                    let x1 = px.add((m + 1) * k);
                    let x2 = px.add((m + 2) * k);
                    let x3 = px.add((m + 3) * k);
                    let x4 = px.add((m + 4) * k);
                    let x5 = px.add((m + 5) * k);

                    let mut row = row0;
                    while row + 2 <= row_end {
                        let w0p = pw.add(row * k);
                        let w1p = pw.add((row + 1) * k);
                        let s0p = ps.add(row * ng * 4);
                        let s1p = ps.add((row + 1) * ng * 4);

                        let mut a00 = _mm256_setzero_ps();
                        let mut a10 = _mm256_setzero_ps();
                        let mut a20 = _mm256_setzero_ps();
                        let mut a30 = _mm256_setzero_ps();
                        let mut a40 = _mm256_setzero_ps();
                        let mut a50 = _mm256_setzero_ps();

                        let mut a01 = _mm256_setzero_ps();
                        let mut a11 = _mm256_setzero_ps();
                        let mut a21 = _mm256_setzero_ps();
                        let mut a31 = _mm256_setzero_ps();
                        let mut a41 = _mm256_setzero_ps();
                        let mut a51 = _mm256_setzero_ps();

                        for g in 0..ng {
                            let sc0 = _mm256_set1_ps(std::ptr::read_unaligned(
                                s0p.add(g * 4) as *const f32
                            ));
                            let sc1 = _mm256_set1_ps(std::ptr::read_unaligned(
                                s1p.add(g * 4) as *const f32
                            ));
                            let gb = g * GROUP_SIZE_G32;

                            for sub in 0..4 {
                                let i = gb + sub * 8;
                                let w0 = _mm256_mul_ps(
                                    _mm256_cvtepi32_ps(_mm256_cvtepi8_epi32(_mm_loadl_epi64(
                                        w0p.add(i) as *const __m128i,
                                    ))),
                                    sc0,
                                );
                                let w1 = _mm256_mul_ps(
                                    _mm256_cvtepi32_ps(_mm256_cvtepi8_epi32(_mm_loadl_epi64(
                                        w1p.add(i) as *const __m128i,
                                    ))),
                                    sc1,
                                );

                                let vx0 = _mm256_loadu_ps(x0.add(i));
                                a00 = _mm256_fmadd_ps(vx0, w0, a00);
                                a01 = _mm256_fmadd_ps(vx0, w1, a01);

                                let vx1 = _mm256_loadu_ps(x1.add(i));
                                a10 = _mm256_fmadd_ps(vx1, w0, a10);
                                a11 = _mm256_fmadd_ps(vx1, w1, a11);

                                let vx2 = _mm256_loadu_ps(x2.add(i));
                                a20 = _mm256_fmadd_ps(vx2, w0, a20);
                                a21 = _mm256_fmadd_ps(vx2, w1, a21);

                                let vx3 = _mm256_loadu_ps(x3.add(i));
                                a30 = _mm256_fmadd_ps(vx3, w0, a30);
                                a31 = _mm256_fmadd_ps(vx3, w1, a31);

                                let vx4 = _mm256_loadu_ps(x4.add(i));
                                a40 = _mm256_fmadd_ps(vx4, w0, a40);
                                a41 = _mm256_fmadd_ps(vx4, w1, a41);

                                let vx5 = _mm256_loadu_ps(x5.add(i));
                                a50 = _mm256_fmadd_ps(vx5, w0, a50);
                                a51 = _mm256_fmadd_ps(vx5, w1, a51);
                            }
                        }

                        let b0 = bias.map_or(0.0, |b| b[row]);
                        let b1 = bias.map_or(0.0, |b| b[row + 1]);
                        y[m * n + row] = hsum256_ps(a00) + b0;
                        y[m * n + row + 1] = hsum256_ps(a01) + b1;
                        y[(m + 1) * n + row] = hsum256_ps(a10) + b0;
                        y[(m + 1) * n + row + 1] = hsum256_ps(a11) + b1;
                        y[(m + 2) * n + row] = hsum256_ps(a20) + b0;
                        y[(m + 2) * n + row + 1] = hsum256_ps(a21) + b1;
                        y[(m + 3) * n + row] = hsum256_ps(a30) + b0;
                        y[(m + 3) * n + row + 1] = hsum256_ps(a31) + b1;
                        y[(m + 4) * n + row] = hsum256_ps(a40) + b0;
                        y[(m + 4) * n + row + 1] = hsum256_ps(a41) + b1;
                        y[(m + 5) * n + row] = hsum256_ps(a50) + b0;
                        y[(m + 5) * n + row + 1] = hsum256_ps(a51) + b1;
                        row += 2;
                    }
                    while row < row_end {
                        let b0 = bias.map_or(0.0, |b| b[row]);
                        let r_slice = &data[row * k..(row + 1) * k];
                        let s_slice = &scales[row * ng * 4..(row + 1) * ng * 4];
                        for dm in 0..6 {
                            y[(m + dm) * n + row] = dot_row_i8g32_avx2(
                                r_slice,
                                s_slice,
                                &x[(m + dm) * k..(m + dm + 1) * k],
                            ) + b0;
                        }
                        row += 1;
                    }
                    m += 6;
                }

                if m + 4 <= bsz {
                    let x0 = px.add(m * k);
                    let x1 = px.add((m + 1) * k);
                    let x2 = px.add((m + 2) * k);
                    let x3 = px.add((m + 3) * k);
                    let mut row = row0;
                    while row + 3 <= row_end {
                        let w0p = pw.add(row * k);
                        let w1p = pw.add((row + 1) * k);
                        let w2p = pw.add((row + 2) * k);
                        let s0p = ps.add(row * ng * 4);
                        let s1p = ps.add((row + 1) * ng * 4);
                        let s2p = ps.add((row + 2) * ng * 4);

                        let mut a00 = _mm256_setzero_ps();
                        let mut a10 = _mm256_setzero_ps();
                        let mut a20 = _mm256_setzero_ps();
                        let mut a30 = _mm256_setzero_ps();
                        let mut a01 = _mm256_setzero_ps();
                        let mut a11 = _mm256_setzero_ps();
                        let mut a21 = _mm256_setzero_ps();
                        let mut a31 = _mm256_setzero_ps();
                        let mut a02 = _mm256_setzero_ps();
                        let mut a12 = _mm256_setzero_ps();
                        let mut a22 = _mm256_setzero_ps();
                        let mut a32 = _mm256_setzero_ps();

                        for g in 0..ng {
                            let sc0 = _mm256_set1_ps(std::ptr::read_unaligned(
                                s0p.add(g * 4) as *const f32
                            ));
                            let sc1 = _mm256_set1_ps(std::ptr::read_unaligned(
                                s1p.add(g * 4) as *const f32
                            ));
                            let sc2 = _mm256_set1_ps(std::ptr::read_unaligned(
                                s2p.add(g * 4) as *const f32
                            ));
                            let gb = g * GROUP_SIZE_G32;
                            for sub in 0..4 {
                                let i = gb + sub * 8;
                                let w0 = _mm256_mul_ps(
                                    _mm256_cvtepi32_ps(_mm256_cvtepi8_epi32(_mm_loadl_epi64(
                                        w0p.add(i) as *const __m128i,
                                    ))),
                                    sc0,
                                );
                                let w1 = _mm256_mul_ps(
                                    _mm256_cvtepi32_ps(_mm256_cvtepi8_epi32(_mm_loadl_epi64(
                                        w1p.add(i) as *const __m128i,
                                    ))),
                                    sc1,
                                );
                                let w2 = _mm256_mul_ps(
                                    _mm256_cvtepi32_ps(_mm256_cvtepi8_epi32(_mm_loadl_epi64(
                                        w2p.add(i) as *const __m128i,
                                    ))),
                                    sc2,
                                );

                                let vx0 = _mm256_loadu_ps(x0.add(i));
                                a00 = _mm256_fmadd_ps(vx0, w0, a00);
                                a01 = _mm256_fmadd_ps(vx0, w1, a01);
                                a02 = _mm256_fmadd_ps(vx0, w2, a02);

                                let vx1 = _mm256_loadu_ps(x1.add(i));
                                a10 = _mm256_fmadd_ps(vx1, w0, a10);
                                a11 = _mm256_fmadd_ps(vx1, w1, a11);
                                a12 = _mm256_fmadd_ps(vx1, w2, a12);

                                let vx2 = _mm256_loadu_ps(x2.add(i));
                                a20 = _mm256_fmadd_ps(vx2, w0, a20);
                                a21 = _mm256_fmadd_ps(vx2, w1, a21);
                                a22 = _mm256_fmadd_ps(vx2, w2, a22);

                                let vx3 = _mm256_loadu_ps(x3.add(i));
                                a30 = _mm256_fmadd_ps(vx3, w0, a30);
                                a31 = _mm256_fmadd_ps(vx3, w1, a31);
                                a32 = _mm256_fmadd_ps(vx3, w2, a32);
                            }
                        }

                        let b0 = bias.map_or(0.0, |b| b[row]);
                        let b1 = bias.map_or(0.0, |b| b[row + 1]);
                        let b2 = bias.map_or(0.0, |b| b[row + 2]);
                        y[m * n + row] = hsum256_ps(a00) + b0;
                        y[m * n + row + 1] = hsum256_ps(a01) + b1;
                        y[m * n + row + 2] = hsum256_ps(a02) + b2;
                        y[(m + 1) * n + row] = hsum256_ps(a10) + b0;
                        y[(m + 1) * n + row + 1] = hsum256_ps(a11) + b1;
                        y[(m + 1) * n + row + 2] = hsum256_ps(a12) + b2;
                        y[(m + 2) * n + row] = hsum256_ps(a20) + b0;
                        y[(m + 2) * n + row + 1] = hsum256_ps(a21) + b1;
                        y[(m + 2) * n + row + 2] = hsum256_ps(a22) + b2;
                        y[(m + 3) * n + row] = hsum256_ps(a30) + b0;
                        y[(m + 3) * n + row + 1] = hsum256_ps(a31) + b1;
                        y[(m + 3) * n + row + 2] = hsum256_ps(a32) + b2;
                        row += 3;
                    }
                    while row < row_end {
                        let b0 = bias.map_or(0.0, |b| b[row]);
                        let r_slice = &data[row * k..(row + 1) * k];
                        let s_slice = &scales[row * ng * 4..(row + 1) * ng * 4];
                        for dm in 0..4 {
                            y[(m + dm) * n + row] = dot_row_i8g32_avx2(
                                r_slice,
                                s_slice,
                                &x[(m + dm) * k..(m + dm + 1) * k],
                            ) + b0;
                        }
                        row += 1;
                    }
                    m += 4;
                }

                if m + 2 <= bsz {
                    let x0 = px.add(m * k);
                    let x1 = px.add((m + 1) * k);
                    let mut row = row0;
                    while row + 4 <= row_end {
                        let w0p = pw.add(row * k);
                        let w1p = pw.add((row + 1) * k);
                        let w2p = pw.add((row + 2) * k);
                        let w3p = pw.add((row + 3) * k);
                        let s0p = ps.add(row * ng * 4);
                        let s1p = ps.add((row + 1) * ng * 4);
                        let s2p = ps.add((row + 2) * ng * 4);
                        let s3p = ps.add((row + 3) * ng * 4);

                        let mut a00 = _mm256_setzero_ps();
                        let mut a01 = _mm256_setzero_ps();
                        let mut a02 = _mm256_setzero_ps();
                        let mut a03 = _mm256_setzero_ps();
                        let mut a10 = _mm256_setzero_ps();
                        let mut a11 = _mm256_setzero_ps();
                        let mut a12 = _mm256_setzero_ps();
                        let mut a13 = _mm256_setzero_ps();

                        for g in 0..ng {
                            let sc0 = _mm256_set1_ps(std::ptr::read_unaligned(
                                s0p.add(g * 4) as *const f32
                            ));
                            let sc1 = _mm256_set1_ps(std::ptr::read_unaligned(
                                s1p.add(g * 4) as *const f32
                            ));
                            let sc2 = _mm256_set1_ps(std::ptr::read_unaligned(
                                s2p.add(g * 4) as *const f32
                            ));
                            let sc3 = _mm256_set1_ps(std::ptr::read_unaligned(
                                s3p.add(g * 4) as *const f32
                            ));
                            let gb = g * GROUP_SIZE_G32;
                            for sub in 0..4 {
                                let i = gb + sub * 8;
                                let vx0 = _mm256_loadu_ps(x0.add(i));
                                let vx1 = _mm256_loadu_ps(x1.add(i));
                                let w0 = _mm256_mul_ps(
                                    _mm256_cvtepi32_ps(_mm256_cvtepi8_epi32(_mm_loadl_epi64(
                                        w0p.add(i) as *const __m128i,
                                    ))),
                                    sc0,
                                );
                                let w1 = _mm256_mul_ps(
                                    _mm256_cvtepi32_ps(_mm256_cvtepi8_epi32(_mm_loadl_epi64(
                                        w1p.add(i) as *const __m128i,
                                    ))),
                                    sc1,
                                );
                                let w2 = _mm256_mul_ps(
                                    _mm256_cvtepi32_ps(_mm256_cvtepi8_epi32(_mm_loadl_epi64(
                                        w2p.add(i) as *const __m128i,
                                    ))),
                                    sc2,
                                );
                                let w3 = _mm256_mul_ps(
                                    _mm256_cvtepi32_ps(_mm256_cvtepi8_epi32(_mm_loadl_epi64(
                                        w3p.add(i) as *const __m128i,
                                    ))),
                                    sc3,
                                );
                                a00 = _mm256_fmadd_ps(vx0, w0, a00);
                                a10 = _mm256_fmadd_ps(vx1, w0, a10);
                                a01 = _mm256_fmadd_ps(vx0, w1, a01);
                                a11 = _mm256_fmadd_ps(vx1, w1, a11);
                                a02 = _mm256_fmadd_ps(vx0, w2, a02);
                                a12 = _mm256_fmadd_ps(vx1, w2, a12);
                                a03 = _mm256_fmadd_ps(vx0, w3, a03);
                                a13 = _mm256_fmadd_ps(vx1, w3, a13);
                            }
                        }

                        let b0 = bias.map_or(0.0, |b| b[row]);
                        let b1 = bias.map_or(0.0, |b| b[row + 1]);
                        let b2 = bias.map_or(0.0, |b| b[row + 2]);
                        let b3 = bias.map_or(0.0, |b| b[row + 3]);
                        y[m * n + row] = hsum256_ps(a00) + b0;
                        y[m * n + row + 1] = hsum256_ps(a01) + b1;
                        y[m * n + row + 2] = hsum256_ps(a02) + b2;
                        y[m * n + row + 3] = hsum256_ps(a03) + b3;
                        y[(m + 1) * n + row] = hsum256_ps(a10) + b0;
                        y[(m + 1) * n + row + 1] = hsum256_ps(a11) + b1;
                        y[(m + 1) * n + row + 2] = hsum256_ps(a12) + b2;
                        y[(m + 1) * n + row + 3] = hsum256_ps(a13) + b3;
                        row += 4;
                    }
                    while row < row_end {
                        let b0 = bias.map_or(0.0, |b| b[row]);
                        let r_slice = &data[row * k..(row + 1) * k];
                        let s_slice = &scales[row * ng * 4..(row + 1) * ng * 4];
                        y[m * n + row] =
                            dot_row_i8g32_avx2(r_slice, s_slice, &x[m * k..(m + 1) * k]) + b0;
                        y[(m + 1) * n + row] =
                            dot_row_i8g32_avx2(r_slice, s_slice, &x[(m + 1) * k..(m + 2) * k]) + b0;
                        row += 1;
                    }
                    m += 2;
                }

                if m < bsz {
                    let x0 = px.add(m * k);
                    let mut row = row0;
                    while row + 4 <= row_end {
                        let w0p = pw.add(row * k);
                        let w1p = pw.add((row + 1) * k);
                        let w2p = pw.add((row + 2) * k);
                        let w3p = pw.add((row + 3) * k);
                        let s0p = ps.add(row * ng * 4);
                        let s1p = ps.add((row + 1) * ng * 4);
                        let s2p = ps.add((row + 2) * ng * 4);
                        let s3p = ps.add((row + 3) * ng * 4);

                        let mut a0 = _mm256_setzero_ps();
                        let mut a1 = _mm256_setzero_ps();
                        let mut a2 = _mm256_setzero_ps();
                        let mut a3 = _mm256_setzero_ps();

                        for g in 0..ng {
                            let sc0 = _mm256_set1_ps(std::ptr::read_unaligned(
                                s0p.add(g * 4) as *const f32
                            ));
                            let sc1 = _mm256_set1_ps(std::ptr::read_unaligned(
                                s1p.add(g * 4) as *const f32
                            ));
                            let sc2 = _mm256_set1_ps(std::ptr::read_unaligned(
                                s2p.add(g * 4) as *const f32
                            ));
                            let sc3 = _mm256_set1_ps(std::ptr::read_unaligned(
                                s3p.add(g * 4) as *const f32
                            ));
                            let gb = g * GROUP_SIZE_G32;
                            for sub in 0..4 {
                                let i = gb + sub * 8;
                                let vx0 = _mm256_loadu_ps(x0.add(i));
                                a0 = _mm256_fmadd_ps(
                                    vx0,
                                    _mm256_mul_ps(
                                        _mm256_cvtepi32_ps(_mm256_cvtepi8_epi32(_mm_loadl_epi64(
                                            w0p.add(i) as *const __m128i,
                                        ))),
                                        sc0,
                                    ),
                                    a0,
                                );
                                a1 = _mm256_fmadd_ps(
                                    vx0,
                                    _mm256_mul_ps(
                                        _mm256_cvtepi32_ps(_mm256_cvtepi8_epi32(_mm_loadl_epi64(
                                            w1p.add(i) as *const __m128i,
                                        ))),
                                        sc1,
                                    ),
                                    a1,
                                );
                                a2 = _mm256_fmadd_ps(
                                    vx0,
                                    _mm256_mul_ps(
                                        _mm256_cvtepi32_ps(_mm256_cvtepi8_epi32(_mm_loadl_epi64(
                                            w2p.add(i) as *const __m128i,
                                        ))),
                                        sc2,
                                    ),
                                    a2,
                                );
                                a3 = _mm256_fmadd_ps(
                                    vx0,
                                    _mm256_mul_ps(
                                        _mm256_cvtepi32_ps(_mm256_cvtepi8_epi32(_mm_loadl_epi64(
                                            w3p.add(i) as *const __m128i,
                                        ))),
                                        sc3,
                                    ),
                                    a3,
                                );
                            }
                        }

                        y[m * n + row] = hsum256_ps(a0) + bias.map_or(0.0, |b| b[row]);
                        y[m * n + row + 1] = hsum256_ps(a1) + bias.map_or(0.0, |b| b[row + 1]);
                        y[m * n + row + 2] = hsum256_ps(a2) + bias.map_or(0.0, |b| b[row + 2]);
                        y[m * n + row + 3] = hsum256_ps(a3) + bias.map_or(0.0, |b| b[row + 3]);
                        row += 4;
                    }
                    while row < row_end {
                        let b0 = bias.map_or(0.0, |b| b[row]);
                        let r_slice = &data[row * k..(row + 1) * k];
                        let s_slice = &scales[row * ng * 4..(row + 1) * ng * 4];
                        y[m * n + row] =
                            dot_row_i8g32_avx2(r_slice, s_slice, &x[m * k..(m + 1) * k]) + b0;
                        row += 1;
                    }
                }

                row0 = row_end;
            }
        }
    }

    /// Per-row INT8 权重 `6×2` 微核。
    #[target_feature(enable = "avx2,fma")]
    #[allow(clippy::too_many_arguments)]
    unsafe fn linear_batch_i8row_avx2(
        data: &[u8],
        scales: &[u8],
        n: usize,
        k: usize,
        bias: Option<&[f32]>,
        x: &[f32],
        y: &mut [f32],
        bsz: usize,
    ) {
        unsafe {
            let pw = data.as_ptr();
            let px = x.as_ptr();
            let k_vec = k & !7;

            let mut m = 0usize;
            while m + 6 <= bsz {
                let x0 = px.add(m * k);
                let x1 = px.add((m + 1) * k);
                let x2 = px.add((m + 2) * k);
                let x3 = px.add((m + 3) * k);
                let x4 = px.add((m + 4) * k);
                let x5 = px.add((m + 5) * k);

                let mut row = 0usize;
                while row + 2 <= n {
                    let w0p = pw.add(row * k);
                    let w1p = pw.add((row + 1) * k);
                    let mut a00 = _mm256_setzero_ps();
                    let mut a10 = _mm256_setzero_ps();
                    let mut a20 = _mm256_setzero_ps();
                    let mut a30 = _mm256_setzero_ps();
                    let mut a40 = _mm256_setzero_ps();
                    let mut a50 = _mm256_setzero_ps();

                    let mut a01 = _mm256_setzero_ps();
                    let mut a11 = _mm256_setzero_ps();
                    let mut a21 = _mm256_setzero_ps();
                    let mut a31 = _mm256_setzero_ps();
                    let mut a41 = _mm256_setzero_ps();
                    let mut a51 = _mm256_setzero_ps();

                    let mut i = 0usize;
                    while i < k_vec {
                        let w0 = _mm256_cvtepi32_ps(_mm256_cvtepi8_epi32(_mm_loadl_epi64(
                            w0p.add(i) as *const __m128i,
                        )));
                        let w1 = _mm256_cvtepi32_ps(_mm256_cvtepi8_epi32(_mm_loadl_epi64(
                            w1p.add(i) as *const __m128i,
                        )));

                        let vx0 = _mm256_loadu_ps(x0.add(i));
                        a00 = _mm256_fmadd_ps(vx0, w0, a00);
                        a01 = _mm256_fmadd_ps(vx0, w1, a01);
                        let vx1 = _mm256_loadu_ps(x1.add(i));
                        a10 = _mm256_fmadd_ps(vx1, w0, a10);
                        a11 = _mm256_fmadd_ps(vx1, w1, a11);
                        let vx2 = _mm256_loadu_ps(x2.add(i));
                        a20 = _mm256_fmadd_ps(vx2, w0, a20);
                        a21 = _mm256_fmadd_ps(vx2, w1, a21);
                        let vx3 = _mm256_loadu_ps(x3.add(i));
                        a30 = _mm256_fmadd_ps(vx3, w0, a30);
                        a31 = _mm256_fmadd_ps(vx3, w1, a31);
                        let vx4 = _mm256_loadu_ps(x4.add(i));
                        a40 = _mm256_fmadd_ps(vx4, w0, a40);
                        a41 = _mm256_fmadd_ps(vx4, w1, a41);
                        let vx5 = _mm256_loadu_ps(x5.add(i));
                        a50 = _mm256_fmadd_ps(vx5, w0, a50);
                        a51 = _mm256_fmadd_ps(vx5, w1, a51);
                        i += 8;
                    }

                    let sc0 = read_f32_le(scales, row * 4);
                    let sc1 = read_f32_le(scales, (row + 1) * 4);
                    let b0 = bias.map_or(0.0, |b| b[row]);
                    let b1 = bias.map_or(0.0, |b| b[row + 1]);

                    let mut t00 = hsum256_ps(a00);
                    let mut t10 = hsum256_ps(a10);
                    let mut t20 = hsum256_ps(a20);
                    let mut t30 = hsum256_ps(a30);
                    let mut t40 = hsum256_ps(a40);
                    let mut t50 = hsum256_ps(a50);
                    let mut t01 = hsum256_ps(a01);
                    let mut t11 = hsum256_ps(a11);
                    let mut t21 = hsum256_ps(a21);
                    let mut t31 = hsum256_ps(a31);
                    let mut t41 = hsum256_ps(a41);
                    let mut t51 = hsum256_ps(a51);
                    while i < k {
                        let q0 = *w0p.add(i) as i8 as f32;
                        let q1 = *w1p.add(i) as i8 as f32;
                        t00 += *x0.add(i) * q0;
                        t01 += *x0.add(i) * q1;
                        t10 += *x1.add(i) * q0;
                        t11 += *x1.add(i) * q1;
                        t20 += *x2.add(i) * q0;
                        t21 += *x2.add(i) * q1;
                        t30 += *x3.add(i) * q0;
                        t31 += *x3.add(i) * q1;
                        t40 += *x4.add(i) * q0;
                        t41 += *x4.add(i) * q1;
                        t50 += *x5.add(i) * q0;
                        t51 += *x5.add(i) * q1;
                        i += 1;
                    }

                    y[m * n + row] = t00 * sc0 + b0;
                    y[m * n + row + 1] = t01 * sc1 + b1;
                    y[(m + 1) * n + row] = t10 * sc0 + b0;
                    y[(m + 1) * n + row + 1] = t11 * sc1 + b1;
                    y[(m + 2) * n + row] = t20 * sc0 + b0;
                    y[(m + 2) * n + row + 1] = t21 * sc1 + b1;
                    y[(m + 3) * n + row] = t30 * sc0 + b0;
                    y[(m + 3) * n + row + 1] = t31 * sc1 + b1;
                    y[(m + 4) * n + row] = t40 * sc0 + b0;
                    y[(m + 4) * n + row + 1] = t41 * sc1 + b1;
                    y[(m + 5) * n + row] = t50 * sc0 + b0;
                    y[(m + 5) * n + row + 1] = t51 * sc1 + b1;
                    row += 2;
                }
                while row < n {
                    let sc0 = read_f32_le(scales, row * 4);
                    let b0 = bias.map_or(0.0, |b| b[row]);
                    let r_slice = &data[row * k..(row + 1) * k];
                    for dm in 0..6 {
                        y[(m + dm) * n + row] =
                            dot_row_i8_unscaled_avx2(r_slice, &x[(m + dm) * k..(m + dm + 1) * k])
                                * sc0
                                + b0;
                    }
                    row += 1;
                }
                m += 6;
            }

            let rem = bsz - m;
            if rem > 0 {
                for row in 0..n {
                    let sc0 = read_f32_le(scales, row * 4);
                    let b0 = bias.map_or(0.0, |b| b[row]);
                    let r_slice = &data[row * k..(row + 1) * k];
                    for dm in 0..rem {
                        y[(m + dm) * n + row] =
                            dot_row_i8_unscaled_avx2(r_slice, &x[(m + dm) * k..(m + dm + 1) * k])
                                * sc0
                                + b0;
                    }
                }
            }
        }
    }

    /// FP32 权重 `6×2` 寄存器分块微核。
    #[target_feature(enable = "avx2,fma")]
    unsafe fn linear_batch_f32_avx2(
        data: &[u8],
        n: usize,
        k: usize,
        bias: Option<&[f32]>,
        x: &[f32],
        y: &mut [f32],
        bsz: usize,
    ) {
        unsafe {
            let pw = data.as_ptr();
            let px = x.as_ptr();
            let k_vec = k & !7;
            let row_bytes = k * 4;

            let mut m = 0usize;
            while m + 6 <= bsz {
                let x0 = px.add(m * k);
                let x1 = px.add((m + 1) * k);
                let x2 = px.add((m + 2) * k);
                let x3 = px.add((m + 3) * k);
                let x4 = px.add((m + 4) * k);
                let x5 = px.add((m + 5) * k);

                let mut row = 0usize;
                while row + 2 <= n {
                    let w0p = pw.add(row * row_bytes);
                    let w1p = pw.add((row + 1) * row_bytes);
                    let mut a00 = _mm256_setzero_ps();
                    let mut a10 = _mm256_setzero_ps();
                    let mut a20 = _mm256_setzero_ps();
                    let mut a30 = _mm256_setzero_ps();
                    let mut a40 = _mm256_setzero_ps();
                    let mut a50 = _mm256_setzero_ps();

                    let mut a01 = _mm256_setzero_ps();
                    let mut a11 = _mm256_setzero_ps();
                    let mut a21 = _mm256_setzero_ps();
                    let mut a31 = _mm256_setzero_ps();
                    let mut a41 = _mm256_setzero_ps();
                    let mut a51 = _mm256_setzero_ps();

                    let mut i = 0usize;
                    while i < k_vec {
                        let w0 = _mm256_loadu_ps(w0p.add(i * 4) as *const f32);
                        let w1 = _mm256_loadu_ps(w1p.add(i * 4) as *const f32);

                        let vx0 = _mm256_loadu_ps(x0.add(i));
                        a00 = _mm256_fmadd_ps(vx0, w0, a00);
                        a01 = _mm256_fmadd_ps(vx0, w1, a01);
                        let vx1 = _mm256_loadu_ps(x1.add(i));
                        a10 = _mm256_fmadd_ps(vx1, w0, a10);
                        a11 = _mm256_fmadd_ps(vx1, w1, a11);
                        let vx2 = _mm256_loadu_ps(x2.add(i));
                        a20 = _mm256_fmadd_ps(vx2, w0, a20);
                        a21 = _mm256_fmadd_ps(vx2, w1, a21);
                        let vx3 = _mm256_loadu_ps(x3.add(i));
                        a30 = _mm256_fmadd_ps(vx3, w0, a30);
                        a31 = _mm256_fmadd_ps(vx3, w1, a31);
                        let vx4 = _mm256_loadu_ps(x4.add(i));
                        a40 = _mm256_fmadd_ps(vx4, w0, a40);
                        a41 = _mm256_fmadd_ps(vx4, w1, a41);
                        let vx5 = _mm256_loadu_ps(x5.add(i));
                        a50 = _mm256_fmadd_ps(vx5, w0, a50);
                        a51 = _mm256_fmadd_ps(vx5, w1, a51);
                        i += 8;
                    }

                    let b0 = bias.map_or(0.0, |b| b[row]);
                    let b1 = bias.map_or(0.0, |b| b[row + 1]);
                    let mut s00 = hsum256_ps(a00) + b0;
                    let mut s10 = hsum256_ps(a10) + b0;
                    let mut s20 = hsum256_ps(a20) + b0;
                    let mut s30 = hsum256_ps(a30) + b0;
                    let mut s40 = hsum256_ps(a40) + b0;
                    let mut s50 = hsum256_ps(a50) + b0;
                    let mut s01 = hsum256_ps(a01) + b1;
                    let mut s11 = hsum256_ps(a11) + b1;
                    let mut s21 = hsum256_ps(a21) + b1;
                    let mut s31 = hsum256_ps(a31) + b1;
                    let mut s41 = hsum256_ps(a41) + b1;
                    let mut s51 = hsum256_ps(a51) + b1;

                    let r0_off = row * row_bytes;
                    let r1_off = (row + 1) * row_bytes;
                    while i < k {
                        let w0s = read_f32_le(data, r0_off + i * 4);
                        let w1s = read_f32_le(data, r1_off + i * 4);
                        s00 += *x0.add(i) * w0s;
                        s01 += *x0.add(i) * w1s;
                        s10 += *x1.add(i) * w0s;
                        s11 += *x1.add(i) * w1s;
                        s20 += *x2.add(i) * w0s;
                        s21 += *x2.add(i) * w1s;
                        s30 += *x3.add(i) * w0s;
                        s31 += *x3.add(i) * w1s;
                        s40 += *x4.add(i) * w0s;
                        s41 += *x4.add(i) * w1s;
                        s50 += *x5.add(i) * w0s;
                        s51 += *x5.add(i) * w1s;
                        i += 1;
                    }

                    y[m * n + row] = s00;
                    y[m * n + row + 1] = s01;
                    y[(m + 1) * n + row] = s10;
                    y[(m + 1) * n + row + 1] = s11;
                    y[(m + 2) * n + row] = s20;
                    y[(m + 2) * n + row + 1] = s21;
                    y[(m + 3) * n + row] = s30;
                    y[(m + 3) * n + row + 1] = s31;
                    y[(m + 4) * n + row] = s40;
                    y[(m + 4) * n + row + 1] = s41;
                    y[(m + 5) * n + row] = s50;
                    y[(m + 5) * n + row + 1] = s51;
                    row += 2;
                }
                while row < n {
                    let b0 = bias.map_or(0.0, |b| b[row]);
                    let r_slice = &data[row * row_bytes..(row + 1) * row_bytes];
                    for dm in 0..6 {
                        y[(m + dm) * n + row] =
                            dot_row_f32_avx2(r_slice, &x[(m + dm) * k..(m + dm + 1) * k]) + b0;
                    }
                    row += 1;
                }
                m += 6;
            }

            let rem = bsz - m;
            if rem > 0 {
                for row in 0..n {
                    let b0 = bias.map_or(0.0, |b| b[row]);
                    let w0p = pw.add(row * row_bytes);
                    let mut accs = [_mm256_setzero_ps(); 5];
                    let mut i = 0usize;
                    while i < k_vec {
                        let w0 = _mm256_loadu_ps(w0p.add(i * 4) as *const f32);
                        for (dm, acc) in accs.iter_mut().enumerate().take(rem) {
                            let vx = _mm256_loadu_ps(px.add((m + dm) * k + i));
                            *acc = _mm256_fmadd_ps(vx, w0, *acc);
                        }
                        i += 8;
                    }
                    for dm in 0..rem {
                        let mut s = hsum256_ps(accs[dm]) + b0;
                        let mut j = i;
                        while j < k {
                            s += *px.add((m + dm) * k + j)
                                * read_f32_le(data, row * row_bytes + j * 4);
                            j += 1;
                        }
                        y[(m + dm) * n + row] = s;
                    }
                }
            }
        }
    }
}

// ============================================================================
// 零依赖纯 Rust SHA-256（FIPS 180-4，用于 vocab_sha256 启动期校验）
// ============================================================================

pub(crate) struct Sha256 {
    state: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total_bits: u64,
}

/// 计算任意字节切片的 SHA-256 前 128 位（供 `Provenance.models` 零依赖复用）。
pub(crate) fn sha256_trunc128(data: &[u8]) -> [u8; 16] {
    let mut h = Sha256::new();
    h.update(data);
    let full = h.finalize();
    let mut out = [0u8; 16];
    out.copy_from_slice(&full[..16]);
    out
}

impl Sha256 {
    const H0: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];

    pub(crate) fn new() -> Self {
        Self {
            state: Self::H0,
            buf: [0u8; 64],
            buf_len: 0,
            total_bits: 0,
        }
    }

    pub(crate) fn update(&mut self, mut data: &[u8]) {
        self.total_bits = self.total_bits.wrapping_add((data.len() as u64) * 8);
        if self.buf_len > 0 {
            let take = (64 - self.buf_len).min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                let block = self.buf;
                self.compress(&block);
                self.buf_len = 0;
            }
        }
        while data.len() >= 64 {
            let mut block = [0u8; 64];
            block.copy_from_slice(&data[..64]);
            self.compress(&block);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }

    pub(crate) fn finalize(mut self) -> [u8; 32] {
        let bit_len = self.total_bits;
        self.buf[self.buf_len] = 0x80;
        self.buf_len += 1;
        if self.buf_len > 56 {
            for b in &mut self.buf[self.buf_len..64] {
                *b = 0;
            }
            let block = self.buf;
            self.compress(&block);
            self.buf_len = 0;
        }
        for b in &mut self.buf[self.buf_len..56] {
            *b = 0;
        }
        self.buf[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let block = self.buf;
        self.compress(&block);

        let mut out = [0u8; 32];
        for (i, &w) in self.state.iter().enumerate() {
            out[i * 4..(i + 1) * 4].copy_from_slice(&w.to_be_bytes());
        }
        out
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[i * 4],
                block[i * 4 + 1],
                block[i * 4 + 2],
                block[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
        for (&k_i, &w_i) in Self::K.iter().zip(w.iter()) {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(k_i)
                .wrapping_add(w_i);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);

            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }

        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
        self.state[4] = self.state[4].wrapping_add(e);
        self.state[5] = self.state[5].wrapping_add(f);
        self.state[6] = self.state[6].wrapping_add(g);
        self.state[7] = self.state[7].wrapping_add(h);
    }
}

fn bytes_to_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0x0F) as usize] as char);
    }
    s
}

// ============================================================================
// 单元测试：跨端黄金一致性（标量 / AVX2 双路径）、防呆校验、LRU 缓存与数学微核
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;
    use std::path::PathBuf;

    #[derive(Deserialize)]
    struct GoldenBundle {
        fp32_model: String,
        hybrid_model: String,
        fp32_golden: GoldenPayload,
        hybrid_golden: GoldenPayload,
    }

    #[derive(Deserialize)]
    struct GoldenPayload {
        vocab_size: usize,
        vocab_sha256: String,
        sequences: Vec<GoldenSequence>,
        trie_batches: Vec<GoldenTrieBatch>,
    }

    #[derive(Deserialize)]
    struct GoldenSequence {
        id: String,
        context: String,
        text: String,
        input_ids: Vec<u16>,
        target_ids: Vec<u16>,
        offset: isize,
        step_logprobs: Vec<f32>,
        #[allow(dead_code)]
        step_log_z: Vec<f32>,
        total_logprob: f32,
    }

    #[derive(Deserialize)]
    struct GoldenTrieBatch {
        batch_id: String,
        context: String,
        candidates: Vec<String>,
        trie_nodes: usize,
        #[allow(dead_code)]
        scores: Vec<f32>,
    }

    #[cfg(not(feature = "legacy_float_neural_lm"))]
    #[derive(Deserialize)]
    struct FixedGoldenBundle {
        spec_version: u32,
        quant_scheme: u32,
        vocab_size: usize,
        vocab_sha256: String,
        w8a8_model: String,
        sequences: Vec<FixedGoldenSequence>,
    }

    #[cfg(not(feature = "legacy_float_neural_lm"))]
    #[derive(Deserialize)]
    struct FixedGoldenSequence {
        id: String,
        context: String,
        text: String,
        input_ids: Vec<u16>,
        target_ids: Vec<u16>,
        offset: isize,
        step_log_z_q16: Vec<i32>,
        step_logprob_q16: Vec<i32>,
        total_logprob: i32,
    }

    fn fixtures_dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("fixtures")
            .join("neural_lm")
    }

    #[cfg(feature = "legacy_float_neural_lm")]
    fn verify_model_against_golden(model_path: &Path, golden: &GoldenPayload, label: &str) {
        let lm = NeuralLm::open(model_path).expect("打开黄金 TSNL0001 失败");
        assert_eq!(lm.vocab_size(), golden.vocab_size);
        assert_eq!(lm.meta().vocab_sha256_hex(), golden.vocab_sha256);

        let mut sess_scalar = lm.new_session_with_config(64, SimdBackend::Scalar);
        let backend = lm.backend();
        let has_simd = backend != SimdBackend::Scalar;
        let mut sess_simd = lm.new_session_with_config(64, backend);

        // 显式回退契约：请求当前 CPU 不具备的后端时必须落回 Scalar，
        // 不能执行不支持的指令。x86 无 AVX2 与 ARM 上请求 AVX2 都走这条路径。
        if !SimdBackend::is_avx2_fma_f16c_available() {
            let fallback = lm.new_session_with_config(64, SimdBackend::Avx2FmaF16c);
            assert_eq!(
                fallback.backend(),
                SimdBackend::Scalar,
                "{label}: requesting AVX2 without support must resolve to Scalar"
            );
        }

        // 1. 20 组单序列逐字 logprob 与 logZ 精确对齐
        let mut max_err_vs_py_scalar = 0.0f32;
        let mut max_err_vs_py_simd = 0.0f32;
        let mut max_err_simd_vs_scalar = 0.0f32;

        for seq in &golden.sequences {
            let ev_s = sess_scalar.eval_sequence(&lm, &seq.context, &seq.text);
            assert_eq!(
                ev_s.input_ids, seq.input_ids,
                "{label}/{}: input_ids",
                seq.id
            );
            assert_eq!(
                ev_s.target_ids, seq.target_ids,
                "{label}/{}: target_ids",
                seq.id
            );
            assert_eq!(ev_s.offset, seq.offset, "{label}/{}: offset", seq.id);
            assert_eq!(ev_s.step_logprobs.len(), seq.step_logprobs.len());
            assert_eq!(ev_s.step_log_z.len(), seq.step_log_z.len());

            for (i, (&got, &exp)) in ev_s
                .step_logprobs
                .iter()
                .zip(&seq.step_logprobs)
                .enumerate()
            {
                let err = (got - exp).abs();
                if err > max_err_vs_py_scalar {
                    max_err_vs_py_scalar = err;
                }
                assert!(
                    err < 1e-4,
                    "{label}/{} step {i} scalar logprob 偏差超限: got={got}, exp={exp}, diff={err}",
                    seq.id
                );
            }
            for (i, (&got, &exp)) in ev_s.step_log_z.iter().zip(&seq.step_log_z).enumerate() {
                let err = (got - exp).abs();
                assert!(
                    err < 1e-4,
                    "{label}/{} step {i} scalar log_z 偏差超限: got={got}, exp={exp}, diff={err}",
                    seq.id
                );
            }
            let tot_err = (ev_s.total_logprob - seq.total_logprob).abs();
            assert!(
                tot_err < 2e-4,
                "{label}/{} scalar total 偏差超限: got={}, exp={}, diff={tot_err}",
                seq.id,
                ev_s.total_logprob,
                seq.total_logprob
            );

            if has_simd {
                let ev_a = sess_simd.eval_sequence(&lm, &seq.context, &seq.text);
                for (i, (&ga, &gs)) in ev_a
                    .step_logprobs
                    .iter()
                    .zip(&ev_s.step_logprobs)
                    .enumerate()
                {
                    let d = (ga - gs).abs();
                    if d > max_err_simd_vs_scalar {
                        max_err_simd_vs_scalar = d;
                    }
                    assert!(
                        d < 1e-5,
                        "{label}/{} step {i} {backend:?} vs scalar: simd={ga}, scalar={gs}, diff={d}",
                        seq.id
                    );
                }
                for (&ga, &exp) in ev_a.step_logprobs.iter().zip(&seq.step_logprobs) {
                    let err = (ga - exp).abs();
                    if err > max_err_vs_py_simd {
                        max_err_vs_py_simd = err;
                    }
                    assert!(
                        err < 1e-4,
                        "{label}/{} {backend:?} vs PyTorch: {err}",
                        seq.id
                    );
                }
            }
        }

        // Compare cold and warm prefix trie batches across the active SIMD and scalar backends.
        for batch in &golden.trie_batches {
            let cand_refs: Vec<&str> = batch.candidates.iter().map(|s| s.as_str()).collect();

            let rep_s1 = sess_scalar.score_candidates(&lm, &batch.context, &cand_refs);
            assert_eq!(
                rep_s1.trie_nodes, batch.trie_nodes,
                "{label}/{}",
                batch.batch_id
            );
            assert!(!rep_s1.truncated_fallback);

            // 第二次调用相同批次应全额命中 LRU 缓存，且分数与首次完全一致
            let rep_s2 = sess_scalar.score_candidates(&lm, &batch.context, &cand_refs);
            assert_eq!(rep_s2.cache_hits, batch.trie_nodes);
            assert_eq!(rep_s2.cache_misses, 0);

            for (i, ((&s1, &s2), &exp)) in rep_s1
                .scores
                .iter()
                .zip(&rep_s2.scores)
                .zip(&batch.scores)
                .enumerate()
            {
                assert!(
                    (s1 - exp).abs() < 2e-4,
                    "{label}/{} cand {i} Trie vs PyTorch 偏差超限: got={s1}, exp={exp}",
                    batch.batch_id
                );
                assert!(
                    (s1 - s2).abs() < 1e-5,
                    "{label}/{} cand {i} 冷热缓存分数漂移: cold={s1}, hot={s2}",
                    batch.batch_id
                );
            }

            if has_simd {
                let rep_a1 = sess_simd.score_candidates(&lm, &batch.context, &cand_refs);
                let rep_a2 = sess_simd.score_candidates(&lm, &batch.context, &cand_refs);
                assert_eq!(rep_a2.cache_hits, batch.trie_nodes);
                for (i, ((&sa1, &sa2), &ss1)) in rep_a1
                    .scores
                    .iter()
                    .zip(&rep_a2.scores)
                    .zip(&rep_s1.scores)
                    .enumerate()
                {
                    assert!(
                        (sa1 - ss1).abs() < 2e-5,
                        "{label}/{} cand {i} trie {backend:?} vs scalar: simd={sa1}, scalar={ss1}",
                        batch.batch_id
                    );
                    assert!(
                        (sa1 - sa2).abs() < 1e-5,
                        "{label}/{} cand {i} {backend:?} cache drift: cold={sa1}, hot={sa2}",
                        batch.batch_id
                    );
                }
            }
        }

        eprintln!(
            "[golden:{label}] PASS | max_err(scalar vs PyTorch)={max_err_vs_py_scalar:.2e} | max_err({backend:?} vs PyTorch)={max_err_vs_py_simd:.2e} | max_err({backend:?} vs scalar)={max_err_simd_vs_scalar:.2e}"
        );
    }

    #[test]
    fn test_sha256_nist_vectors() {
        let mut h = Sha256::new();
        h.update(b"");
        assert_eq!(
            bytes_to_hex(&h.finalize()),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        let mut h2 = Sha256::new();
        h2.update(b"abc");
        assert_eq!(
            bytes_to_hex(&h2.finalize()),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let mut h3 = Sha256::new();
        h3.update(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq");
        assert_eq!(
            bytes_to_hex(&h3.finalize()),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[cfg(feature = "legacy_float_neural_lm")]
    #[test]
    fn test_golden_ci_fp32_and_hybrid_dual_backend() {
        let dir = fixtures_dir();
        let json_str = std::fs::read_to_string(dir.join("neural_lm_golden.json"))
            .expect("读取 neural_lm_golden.json 失败");
        let bundle: GoldenBundle =
            serde_json::from_str(&json_str).expect("解析 neural_lm_golden.json 失败");

        verify_model_against_golden(
            &dir.join(&bundle.fp32_model),
            &bundle.fp32_golden,
            "tiny_fp32",
        );
        verify_model_against_golden(
            &dir.join(&bundle.hybrid_model),
            &bundle.hybrid_golden,
            "tiny_hybrid",
        );
    }

    #[cfg(not(feature = "legacy_float_neural_lm"))]
    #[test]
    fn test_golden_ci_w8a8_bit_exact_dual_backend() {
        let dir = fixtures_dir();
        let fixed_json = std::fs::read_to_string(dir.join("rescore_fixed_golden.json"))
            .expect("读取 rescore_fixed_golden.json 失败");
        let fixed_bundle: FixedGoldenBundle =
            serde_json::from_str(&fixed_json).expect("解析 rescore_fixed_golden.json 失败");
        assert_eq!(fixed_bundle.spec_version, rescore::FIXED_POINT_SPEC_VERSION);
        assert_eq!(fixed_bundle.quant_scheme, QUANT_W8A8_G32_FIXED);

        let lm = NeuralLm::open(&dir.join(&fixed_bundle.w8a8_model))
            .expect("打开 tiny_tf_w8a8.tsnl 失败");
        assert_eq!(lm.meta().quant_scheme, QUANT_W8A8_G32_FIXED);
        assert_eq!(lm.vocab_size(), fixed_bundle.vocab_size);
        assert_eq!(lm.meta().vocab_sha256_hex(), fixed_bundle.vocab_sha256);

        let mut sess_scalar = lm.new_session_with_config(64, SimdBackend::Scalar);
        let backend = lm.backend();
        let has_simd = backend != SimdBackend::Scalar;
        let mut sess_simd = lm.new_session_with_config(64, backend);

        if !SimdBackend::is_avx2_fma_f16c_available() {
            let fallback = lm.new_session_with_config(64, SimdBackend::Avx2FmaF16c);
            assert_eq!(
                fallback.backend(),
                SimdBackend::Scalar,
                "w8a8: requesting AVX2 without support must resolve to Scalar"
            );
        }

        // 1. 20 组单序列与 rescore_fixed_golden.json 逐位相等（0 LSB 偏差）
        for seq in &fixed_bundle.sequences {
            let ev_s = sess_scalar.eval_sequence(&lm, &seq.context, &seq.text);
            assert_eq!(ev_s.input_ids, seq.input_ids, "w8a8/{}: input_ids", seq.id);
            assert_eq!(
                ev_s.target_ids, seq.target_ids,
                "w8a8/{}: target_ids",
                seq.id
            );
            assert_eq!(ev_s.offset, seq.offset, "w8a8/{}: offset", seq.id);
            assert_eq!(
                ev_s.step_log_z_q16, seq.step_log_z_q16,
                "w8a8/{}: scalar step_log_z_q16 与黄金不逐位一致",
                seq.id
            );
            assert_eq!(
                ev_s.step_logprobs_q16, seq.step_logprob_q16,
                "w8a8/{}: scalar step_logprobs_q16 与黄金不逐位一致",
                seq.id
            );
            assert_eq!(
                ev_s.total_logprob_fixed, seq.total_logprob,
                "w8a8/{}: scalar total_logprob_fixed 与黄金不逐位一致",
                seq.id
            );

            if has_simd {
                let ev_a = sess_simd.eval_sequence(&lm, &seq.context, &seq.text);
                assert_eq!(
                    ev_a.step_log_z_q16, ev_s.step_log_z_q16,
                    "w8a8/{}: {backend:?} vs scalar step_log_z_q16",
                    seq.id
                );
                assert_eq!(
                    ev_a.step_logprobs_q16, ev_s.step_logprobs_q16,
                    "w8a8/{}: {backend:?} vs scalar step_logprobs_q16",
                    seq.id
                );
                assert_eq!(
                    ev_a.total_logprob_fixed, ev_s.total_logprob_fixed,
                    "w8a8/{}: {backend:?} vs scalar total_logprob_fixed",
                    seq.id
                );
            }
        }

        // 2. Trie 批量冷热缓存 & 跨后端逐位相等（0 LSB 偏差）
        let py_json = std::fs::read_to_string(dir.join("neural_lm_golden.json"))
            .expect("读取 neural_lm_golden.json 失败");
        let py_bundle: GoldenBundle =
            serde_json::from_str(&py_json).expect("解析 neural_lm_golden.json 失败");
        for batch in &py_bundle.hybrid_golden.trie_batches {
            let cand_refs: Vec<&str> = batch.candidates.iter().map(|s| s.as_str()).collect();
            let rep_s1 = sess_scalar.score_candidates(&lm, &batch.context, &cand_refs);
            let rep_s2 = sess_scalar.score_candidates(&lm, &batch.context, &cand_refs);
            assert_eq!(rep_s1.trie_nodes, batch.trie_nodes);
            assert_eq!(rep_s2.cache_hits, batch.trie_nodes);
            assert_eq!(rep_s2.cache_misses, 0);
            assert_eq!(
                rep_s1.scores_fixed, rep_s2.scores_fixed,
                "w8a8/{}: 冷热缓存 scores_fixed 必须逐位一致",
                batch.batch_id
            );
            // 与 eval_sequence 单条直算逐位一致
            for (i, &c) in cand_refs.iter().enumerate() {
                let ev = sess_scalar.eval_sequence(&lm, &batch.context, c);
                assert_eq!(
                    rep_s1.scores_fixed[i], ev.total_logprob_fixed,
                    "w8a8/{} cand {i}: Trie 与 eval_sequence 必须逐位一致",
                    batch.batch_id
                );
            }
            if has_simd {
                let rep_a1 = sess_simd.score_candidates(&lm, &batch.context, &cand_refs);
                let rep_a2 = sess_simd.score_candidates(&lm, &batch.context, &cand_refs);
                assert_eq!(rep_a1.scores_fixed, rep_s1.scores_fixed);
                assert_eq!(rep_a2.scores_fixed, rep_s1.scores_fixed);
            }
        }
    }

    #[cfg(not(feature = "legacy_float_neural_lm"))]
    #[test]
    fn test_legacy_containers_fp32_and_hybrid_run_fixed_point_bit_exact() {
        let dir = fixtures_dir();
        let json_str = std::fs::read_to_string(dir.join("neural_lm_golden.json"))
            .expect("读取 neural_lm_golden.json 失败");
        let bundle: GoldenBundle =
            serde_json::from_str(&json_str).expect("解析 neural_lm_golden.json 失败");

        for (model_file, golden, label) in [
            (&bundle.fp32_model, &bundle.fp32_golden, "legacy_fp32"),
            (&bundle.hybrid_model, &bundle.hybrid_golden, "legacy_hybrid"),
        ] {
            let lm = NeuralLm::open(&dir.join(model_file)).expect("加载旧版 TSNL 容器失败");
            assert_eq!(lm.vocab_size(), golden.vocab_size);
            assert_eq!(lm.meta().vocab_sha256_hex(), golden.vocab_sha256);

            let mut sess_scalar = lm.new_session_with_config(64, SimdBackend::Scalar);
            let backend = lm.backend();
            let has_simd = backend != SimdBackend::Scalar;
            let mut sess_simd = lm.new_session_with_config(64, backend);

            for seq in &golden.sequences {
                let ev_s = sess_scalar.eval_sequence(&lm, &seq.context, &seq.text);
                assert_eq!(ev_s.input_ids, seq.input_ids);
                assert_eq!(ev_s.target_ids, seq.target_ids);
                assert_eq!(ev_s.offset, seq.offset);
                assert_eq!(ev_s.step_logprobs.len(), seq.step_logprobs.len());
                // 定点量化有界精度校验（避免加载期转换损坏）
                let avg_step_err = (ev_s.total_logprob - seq.total_logprob).abs()
                    / (ev_s.step_logprobs.len().max(1) as f32);
                assert!(
                    avg_step_err < 0.15,
                    "{label}/{}: 定点化后平均步误差过大: {avg_step_err}",
                    seq.id
                );
                if has_simd {
                    let ev_a = sess_simd.eval_sequence(&lm, &seq.context, &seq.text);
                    assert_eq!(ev_a.step_log_z_q16, ev_s.step_log_z_q16);
                    assert_eq!(ev_a.step_logprobs_q16, ev_s.step_logprobs_q16);
                    assert_eq!(ev_a.total_logprob_fixed, ev_s.total_logprob_fixed);
                }
            }

            for batch in &golden.trie_batches {
                let cand_refs: Vec<&str> = batch.candidates.iter().map(|s| s.as_str()).collect();
                let r_s1 = sess_scalar.score_candidates(&lm, &batch.context, &cand_refs);
                let r_s2 = sess_scalar.score_candidates(&lm, &batch.context, &cand_refs);
                assert_eq!(r_s1.trie_nodes, batch.trie_nodes);
                assert_eq!(r_s2.cache_hits, batch.trie_nodes);
                assert_eq!(r_s1.scores_fixed, r_s2.scores_fixed);
                if has_simd {
                    let r_a1 = sess_simd.score_candidates(&lm, &batch.context, &cand_refs);
                    let r_a2 = sess_simd.score_candidates(&lm, &batch.context, &cand_refs);
                    assert_eq!(r_a1.scores_fixed, r_s1.scores_fixed);
                    assert_eq!(r_a2.scores_fixed, r_s1.scores_fixed);
                }
            }
        }
    }

    #[test]
    fn test_incremental_prefix_cache_and_circuit_breaker_and_eviction() {
        let dir = fixtures_dir();
        #[cfg(not(feature = "legacy_float_neural_lm"))]
        let fixture = dir.join("tiny_tf_w8a8.tsnl");
        #[cfg(feature = "legacy_float_neural_lm")]
        let fixture = dir.join("tiny_tf_hybrid.tsnl");
        let lm = NeuralLm::open(&fixture).expect("加载 CI fixture 失败");

        // 熔断测试：T01 有 25 个内部节点，上限设 10 应直接返回 None
        let mut sess = lm.new_session_with_config(64, lm.backend());
        let cands = [
            "杯子里的茶水已经凉了",
            "被子里的茶水已经凉了",
            "杯子里的差税已经凉了",
            "被子里的茶水已经亮了",
        ];
        assert!(sess.score_candidates_capped(&lm, "", &cands, 10).is_none());
        assert_eq!(sess.cache_len(), 0);

        // 模拟连续打字（先短后长 + 新增分支），与无缓存精确计算逐位对齐
        let mut sess_nocache = lm.new_session_with_config(0, lm.backend());
        let step1 = ["杯子里的茶", "被子里的茶"];
        let r1 = sess.score_candidates(&lm, "", &step1);
        let r1_ref = sess_nocache.score_candidates(&lm, "", &step1);
        #[cfg(not(feature = "legacy_float_neural_lm"))]
        assert_eq!(r1.scores_fixed, r1_ref.scores_fixed);
        for (a, b) in r1.scores.iter().zip(&r1_ref.scores) {
            assert!((a - b).abs() < 1e-5, "step1 diff: {a} vs {b}");
        }

        // 第二键延长并新增分支：前几个前缀应命中 LRU，分数与无缓存一致
        let r2 = sess.score_candidates(&lm, "", &cands);
        let r2_ref = sess_nocache.score_candidates(&lm, "", &cands);
        assert!(r2.cache_hits > 0, "连续按键应命中前缀缓存");
        #[cfg(not(feature = "legacy_float_neural_lm"))]
        assert_eq!(r2.scores_fixed, r2_ref.scores_fixed);
        for (a, b) in r2.scores.iter().zip(&r2_ref.scores) {
            assert!((a - b).abs() < 1e-5, "step2 diff: {a} vs {b}");
        }

        // 小容量驱逐测试：容量仅 8 槽（小于节点数 25），驱逐后仍须零误差且 cache_len <= 8
        let mut sess_tiny = lm.new_session_with_config(8, lm.backend());
        let rt1 = sess_tiny.score_candidates(&lm, "", &cands);
        assert_eq!(sess_tiny.cache_len(), 8);
        let rt2 = sess_tiny.score_candidates(
            &lm,
            "今天下班比较晚",
            &["你先吃晚饭不用等我了", "你先吃晚饭不用登我了"],
        );
        let rt2_ref = sess_nocache.score_candidates(
            &lm,
            "今天下班比较晚",
            &["你先吃晚饭不用等我了", "你先吃晚饭不用登我了"],
        );
        assert_eq!(sess_tiny.cache_len(), 8);
        #[cfg(not(feature = "legacy_float_neural_lm"))]
        {
            assert_eq!(rt1.scores_fixed, r2_ref.scores_fixed);
            assert_eq!(rt2.scores_fixed, rt2_ref.scores_fixed);
        }
        for (a, b) in rt1.scores.iter().zip(&r2_ref.scores) {
            assert!((a - b).abs() < 1e-5);
        }
        for (a, b) in rt2.scores.iter().zip(&rt2_ref.scores) {
            assert!((a - b).abs() < 1e-5);
        }
    }

    #[test]
    fn test_fail_closed_corruption_checks() {
        let dir = fixtures_dir();
        for fname in ["tiny_tf_hybrid.tsnl", "tiny_tf_w8a8.tsnl"] {
            let raw = std::fs::read(dir.join(fname)).expect("读取 fixture 失败");

            // 1. 截断文件
            assert!(NeuralLm::from_bytes(raw[..16].to_vec()).is_err());

            // 2. 损坏魔数
            let mut bad_magic = raw.clone();
            bad_magic[0] = b'X';
            assert!(NeuralLm::from_bytes(bad_magic).is_err());

            // 3. 损坏版本
            let mut bad_ver = raw.clone();
            bad_ver[8] = 99;
            assert!(NeuralLm::from_bytes(bad_ver).is_err());

            // 4. 损坏 vocab_sha256（位于 Sec 40 偏移 +40）
            let view = ContainerView::parse_with_header(
                Backing::from_vec(raw.clone()),
                NEURAL_CONTAINER_MAGIC,
                NEURAL_CONTAINER_VERSION,
            )
            .expect("解析合法容器");
            let (meta_off, _) = view.section_range(SEC_NL_META).expect("META 段");
            let mut bad_sha = raw.clone();
            bad_sha[meta_off + 40] ^= 0xFF;
            let err = NeuralLm::from_bytes(bad_sha).unwrap_err();
            assert!(err.contains("SHA256"), "预期 SHA256 错误，实得: {err}");

            // 5. 篡改 d_model 导致维度校验失败
            let mut bad_dim = raw.clone();
            bad_dim[meta_off + 4] ^= 0x10;
            assert!(NeuralLm::from_bytes(bad_dim).is_err());

            // 6. 篡改 quant_scheme 为未知值（99）fail-closed 拒绝
            let mut bad_q = raw.clone();
            bad_q[meta_off + 24] = 99;
            assert!(NeuralLm::from_bytes(bad_q).is_err());
        }
    }

    #[test]
    fn test_truncation_fallback_matches_eval_sequence() {
        let dir = fixtures_dir();
        for fname in ["tiny_tf_hybrid.tsnl", "tiny_tf_w8a8.tsnl"] {
            let lm = NeuralLm::open(&dir.join(fname)).expect("加载 fixture 失败");
            let mut sess = lm.new_session();
            // tiny 模型 max_seq_len = 32；构造 > 32 字符的上文触发左截断回退路径
            let long_ctx = "今天天气真好明天上午去公司开会下午三点在大会议室讨论请你再仔细核对";
            let cands = ["杯子里的茶水已经凉了", "被子里的茶水已经凉了"];
            let rep = sess.score_candidates(&lm, long_ctx, &cands);
            assert!(rep.truncated_fallback);
            for (i, &c) in cands.iter().enumerate() {
                let ev = sess.eval_sequence(&lm, long_ctx, c);
                #[cfg(not(feature = "legacy_float_neural_lm"))]
                assert_eq!(rep.scores_fixed[i], ev.total_logprob_fixed);
                assert!((rep.scores[i] - ev.total_logprob).abs() < 1e-5);
            }
        }
    }

    #[cfg(all(target_arch = "x86_64", feature = "legacy_float_neural_lm"))]
    #[test]
    fn test_avx2_f16_and_exp_precision() {
        if !SimdBackend::is_avx2_fma_f16c_available() {
            return;
        }
        use std::arch::x86_64::*;

        // 穷举校验全部 65,536 个 IEEE-754 half（非 NaN）的标量 vs F16C 逐位一致
        let mut chunk = [0u16; 8];
        let mut out = [0.0f32; 8];
        for base in (0u32..65536).step_by(8) {
            for j in 0..8 {
                chunk[j] = (base + j as u32) as u16;
            }
            unsafe {
                let h = _mm_loadu_si128(chunk.as_ptr() as *const __m128i);
                let f = _mm256_cvtph_ps(h);
                _mm256_storeu_ps(out.as_mut_ptr(), f);
            }
            for j in 0..8 {
                let s = f16_to_f32_scalar(chunk[j]);
                if s.is_nan() {
                    assert!(out[j].is_nan());
                } else {
                    assert_eq!(
                        s.to_bits(),
                        out[j].to_bits(),
                        "f16 mismatch at 0x{:04x}",
                        chunk[j]
                    );
                }
            }
        }

        // 校验 AVX2 logsumexp 在宽动态范围下与标量 < 1e-5
        let mut sample = Vec::with_capacity(7396);
        for i in 0..7396 {
            sample.push(((i as f32 * 0.137).sin()) * 8.0 - 2.0);
        }
        let ls = logsumexp_scalar(&sample);
        let la = unsafe { avx2::logsumexp_avx2(&sample) };
        assert!(
            (ls - la).abs() < 1e-5,
            "logsumexp diff: scalar={ls}, avx2={la}"
        );
    }

    #[test]
    fn parse_neural_lm_override_handles_default_disabled_and_file() {
        assert_eq!(parse_neural_lm_override(None), NeuralLmOverride::Default);
        assert_eq!(
            parse_neural_lm_override(Some("")),
            NeuralLmOverride::Default
        );
        assert_eq!(
            parse_neural_lm_override(Some("   ")),
            NeuralLmOverride::Default
        );
        assert_eq!(
            parse_neural_lm_override(Some("off")),
            NeuralLmOverride::Disabled
        );
        assert_eq!(
            parse_neural_lm_override(Some("NONE")),
            NeuralLmOverride::Disabled
        );
        assert_eq!(
            parse_neural_lm_override(Some(" 0 ")),
            NeuralLmOverride::Disabled
        );
        assert_eq!(
            parse_neural_lm_override(Some("tmp/lm_runs/g3/neural_lm_e5_hybrid.bin")),
            NeuralLmOverride::File(PathBuf::from("tmp/lm_runs/g3/neural_lm_e5_hybrid.bin"))
        );
    }

    #[test]
    fn sanitize_context_extracts_trailing_cjk_and_caps_length() {
        assert_eq!(sanitize_context(None), "");
        assert_eq!(sanitize_context(Some("")), "");
        assert_eq!(sanitize_context(Some("北京")), "北京");
        assert_eq!(sanitize_context(Some("hello世界")), "世界");
        assert_eq!(sanitize_context(Some("你好。")), "");
        assert_eq!(sanitize_context(Some("abc")), "");
        let long = "一二三四五六七八九十甲乙丙丁戊己庚辛壬癸";
        let out = sanitize_context(Some(long));
        assert_eq!(out.chars().count(), MAX_NEURAL_CONTEXT_CHARS);
        assert_eq!(out, "五六七八九十甲乙丙丁戊己庚辛壬癸");
    }
}

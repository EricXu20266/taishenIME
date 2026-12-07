//! 只读 n-gram 语言模型快照（`TSLM0001` 零拷贝 mmap 容器，严格 H2 只读）。
//!
//! 职责：
//! - 零写盘打开 `TSLM0001` 容器（`lm_ours.bin` / `lm_cache.bin` / 内存 `Backing`）；
//! - 载入时将 256/16/256 量化表一次性预转换为 Q20 定点整数（`1.0 = 1 << 20`，误差 `< 5e-7`），
//!   供 `#![no_std]` 的 `crates/core` 零浮点全序消费；
//! - 同时保留原 `f32` 表供过渡期 `engine/src/lm.rs` 共享同一份 `Arc<Backing>` 映射，避免重复 mmap。

use std::path::Path;
use std::sync::{Arc, OnceLock};

use protocol::Hash128;

use crate::hash::sha256_trunc128;
use crate::mapped::{
    Backing, ContainerView, LM_CONTAINER_MAGIC, LM_CONTAINER_VERSION, MappedU32ListMap,
    SEC_LM_META, SEC_LM_SEG_A, SEC_LM_SEG_B, SEC_LM_W2I,
};
use crate::snapshot::{LM_Q_ONE, LmContextKey, LmEdgeQ20, LmSmallIds, LmWordKey};

/// 多音/多读音节点每词最多保留的节点 ID 上限。
pub const MAX_WORD_IDS: usize = 4;

/// `SEC_LM_META` 固定载荷字节数：
/// `node_count(4) + src_data_len(8) + src_words_len(8) + uni_tab(1024) + bg_tab(64) + bo_tab(1024)`。
pub const LM_META_LEN: usize = 4 + 8 + 8 + 256 * 4 + 16 * 4 + 256 * 4;

const OOV_UNI_LOG10_F32: f32 = -6.0;
const OOV_UNI_LOG10_Q20: i32 = -(6 << 20);
// round(-6.0 * ln(10) * 2^20) = round(-13.815510557964274 * 1048576) = -14_486_613
const OOV_UNI_NATS_Q20: i32 = -14_486_613;

#[inline]
fn f32_to_q20(v: f32) -> i32 {
    let scaled = (f64::from(v) * (LM_Q_ONE as f64)).round();
    scaled.clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
}

#[inline]
fn f32_log10_to_nats_q20(v: f32) -> i32 {
    let scaled = (f64::from(v) * std::f64::consts::LN_10 * (LM_Q_ONE as f64)).round();
    scaled.clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
}

#[inline]
fn scale_ratio_i32(val: i32, num: i64, den: i64) -> i32 {
    let prod = i64::from(val) * num;
    let rounded = if prod >= 0 {
        (prod + den / 2) / den
    } else {
        (prod - den / 2) / den
    };
    rounded.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

#[inline]
fn decode_seg_a_entry(seg_a: &[u8], k: usize) -> (u32, u8, u8) {
    let o = k * 5;
    let v = u32::from_le_bytes([seg_a[o], seg_a[o + 1], seg_a[o + 2], seg_a[o + 3]]);
    let hi = seg_a[o + 4] as u32;
    let start = v & 0x7F_FFFF;
    let uni_idx = ((v >> 23) & 0xFF) as u8;
    let bo_idx = ((v >> 31) as u8) | (((hi & 0x7F) as u8) << 1);
    (start, uni_idx, bo_idx)
}

/// 不可变只读 n-gram 语言模型快照（`TSLM0001` 容器，全部方法 `&self`）。
pub struct NgramLm {
    backing: Arc<Backing>,
    seg_a_range: (usize, usize),
    seg_b_range: (usize, usize),
    node_count: usize,
    w2i: MappedU32ListMap,
    uni_tab: [f32; 256],
    bg_tab: [f32; 16],
    bo_tab: [f32; 256],
    uni_tab_log10_q20: [i32; 256],
    uni_tab_nats_q20: [i32; 256],
    bg_tab_nats_q20: [i32; 16],
    bo_tab_nats_q20: [i32; 256],
    content_hash: OnceLock<Hash128>,
}

impl std::fmt::Debug for NgramLm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NgramLm")
            .field("node_count", &self.node_count)
            .field("vocab_len", &self.w2i.len())
            .field("bytes", &self.backing.len())
            .finish()
    }
}

impl NgramLm {
    /// 从已打开的 `TSLM0001` 容器视图解析只读语言模型快照。
    pub fn from_container(
        view: ContainerView,
        expected_src_lens: Option<(u64, u64)>,
    ) -> Result<Self, String> {
        let meta_range = view
            .section_range(SEC_LM_META)
            .ok_or_else(|| "LM 缓存缺少元数据段".to_string())?;
        let seg_a_range = view
            .section_range(SEC_LM_SEG_A)
            .ok_or_else(|| "LM 缓存缺少段A".to_string())?;
        let seg_b_range = view
            .section_range(SEC_LM_SEG_B)
            .ok_or_else(|| "LM 缓存缺少段B".to_string())?;
        let w2i_range = view
            .section_range(SEC_LM_W2I)
            .ok_or_else(|| "LM 缓存缺少词表段".to_string())?;

        if meta_range.1 != LM_META_LEN {
            return Err(format!("LM 元数据长度异常: {}", meta_range.1));
        }

        let backing = Arc::clone(view.backing());
        let meta = &backing[meta_range.0..meta_range.0 + meta_range.1];
        let node_count = u32::from_le_bytes([meta[0], meta[1], meta[2], meta[3]]) as usize;
        if node_count == 0 {
            return Err("LM 节点数为 0".to_string());
        }
        let expected_seg_a_len = node_count
            .checked_mul(5)
            .ok_or_else(|| "LM 段A长度溢出".to_string())?;
        if seg_a_range.1 != expected_seg_a_len {
            return Err(format!(
                "LM 段A长度不匹配: {} vs {}",
                seg_a_range.1, expected_seg_a_len
            ));
        }

        let src_data_len = u64::from_le_bytes([
            meta[4], meta[5], meta[6], meta[7], meta[8], meta[9], meta[10], meta[11],
        ]);
        let src_words_len = u64::from_le_bytes([
            meta[12], meta[13], meta[14], meta[15], meta[16], meta[17], meta[18], meta[19],
        ]);
        if let Some((dl, wl)) = expected_src_lens
            && (src_data_len != dl || src_words_len != wl)
        {
            return Err("LM 源文件大小变更，需重建缓存".to_string());
        }

        let mut uni_tab = [0f32; 256];
        let mut uni_tab_log10_q20 = [0i32; 256];
        let mut uni_tab_nats_q20 = [0i32; 256];
        for i in 0..256 {
            let o = 20 + i * 4;
            let v = f32::from_le_bytes([meta[o], meta[o + 1], meta[o + 2], meta[o + 3]]);
            uni_tab[i] = v;
            uni_tab_log10_q20[i] = f32_to_q20(v);
            uni_tab_nats_q20[i] = f32_log10_to_nats_q20(v);
        }
        let mut bg_tab = [0f32; 16];
        let mut bg_tab_nats_q20 = [0i32; 16];
        for i in 0..16 {
            let o = 1044 + i * 4;
            let v = f32::from_le_bytes([meta[o], meta[o + 1], meta[o + 2], meta[o + 3]]);
            bg_tab[i] = v;
            bg_tab_nats_q20[i] = f32_log10_to_nats_q20(v);
        }
        let mut bo_tab = [0f32; 256];
        let mut bo_tab_nats_q20 = [0i32; 256];
        for i in 0..256 {
            let o = 1108 + i * 4;
            let v = f32::from_le_bytes([meta[o], meta[o + 1], meta[o + 2], meta[o + 3]]);
            bo_tab[i] = v;
            bo_tab_nats_q20[i] = f32_log10_to_nats_q20(v);
        }

        let w2i = MappedU32ListMap::from_container(Arc::clone(&backing), w2i_range)?;
        Ok(Self {
            backing,
            seg_a_range,
            seg_b_range,
            node_count,
            w2i,
            uni_tab,
            bg_tab,
            bo_tab,
            uni_tab_log10_q20,
            uni_tab_nats_q20,
            bg_tab_nats_q20,
            bo_tab_nats_q20,
            content_hash: OnceLock::new(),
        })
    }

    /// 以只读 mmap 打开 `TSLM0001` 容器文件。
    pub fn open_bin(path: &Path) -> Result<Self, String> {
        let view = ContainerView::open_with_header(path, LM_CONTAINER_MAGIC, LM_CONTAINER_VERSION)?;
        Self::from_container(view, None)
    }

    /// 按目录优先级（`lm_ours.bin` → `lm_cache.bin`）严格只读打开语言模型，不写盘、不重建。
    pub fn load_from_dir_readonly(dir: &Path) -> Option<Self> {
        for name in ["lm_ours.bin", "lm_cache.bin"] {
            let path = dir.join(name);
            if path.is_file()
                && let Ok(lm) = Self::open_bin(&path)
            {
                return Some(lm);
            }
        }
        None
    }

    #[inline]
    pub fn vocab_len(&self) -> usize {
        self.w2i.len()
    }

    #[inline]
    pub fn node_count(&self) -> usize {
        self.node_count
    }

    #[inline]
    pub fn is_mmap(&self) -> bool {
        self.backing.is_mmap()
    }

    #[inline]
    pub fn backing_len(&self) -> usize {
        self.backing.len()
    }

    /// 返回当前已加载 n-gram 语言模型容器完整字节流的 128 位内容哈希（SHA-256 截断，惰性缓存）。
    pub fn content_hash128(&self) -> Hash128 {
        *self
            .content_hash
            .get_or_init(|| sha256_trunc128(&self.backing))
    }

    #[inline]
    fn seg_a(&self) -> &[u8] {
        &self.backing[self.seg_a_range.0..self.seg_a_range.0 + self.seg_a_range.1]
    }

    #[inline]
    fn seg_b(&self) -> &[u8] {
        &self.backing[self.seg_b_range.0..self.seg_b_range.0 + self.seg_b_range.1]
    }

    #[inline]
    fn lookup_uni_idx(&self, id: u32) -> Option<usize> {
        let i = id as usize;
        if i >= self.node_count {
            return None;
        }
        let (_, uni_idx, _) = decode_seg_a_entry(self.seg_a(), i);
        Some(uni_idx as usize)
    }

    #[inline]
    fn lookup_bo_idx(&self, id: u32) -> Option<usize> {
        let i = id as usize;
        if i >= self.node_count {
            return None;
        }
        let (_, _, bo_idx) = decode_seg_a_entry(self.seg_a(), i);
        Some(bo_idx as usize)
    }

    /// 在段 B 中查找 `(prev, curr)` 的 bigram 桶号（0..16），未命中返回 `None`。
    fn find_bigram_bucket(&self, prev: u32, curr: u32) -> Option<usize> {
        let p = prev as usize;
        if p + 1 >= self.node_count || (curr as usize) >= self.node_count {
            return None;
        }
        let seg_a = self.seg_a();
        let seg_b = self.seg_b();
        let max_edge = seg_b.len() / 3;
        let mut lo = decode_seg_a_entry(seg_a, p).0 as usize;
        let mut hi = (decode_seg_a_entry(seg_a, p + 1).0 as usize).min(max_edge);
        if hi == 0 || lo >= hi {
            return None;
        }
        hi -= 1;
        while lo <= hi {
            let mid = (lo + hi) / 2;
            let o = mid * 3;
            let v = seg_b[o] as u32 | ((seg_b[o + 1] as u32) << 8) | ((seg_b[o + 2] as u32) << 16);
            let wid = v & 0xF_FFFF;
            if wid == curr {
                return Some(((v >> 20) & 0xF) as usize);
            }
            if wid < curr {
                lo = mid + 1;
            } else if mid == 0 {
                break;
            } else {
                hi = mid - 1;
            }
        }
        None
    }

    #[inline]
    pub fn ids_of(&self, word: &str) -> LmSmallIds {
        match self.w2i.get(word) {
            Some(view) => {
                let (buf, count) = view.to_small_array::<MAX_WORD_IDS>();
                LmSmallIds {
                    buf,
                    len: count as u8,
                }
            }
            None => LmSmallIds::EMPTY,
        }
    }

    #[inline]
    pub fn id_of(&self, word: &str) -> Option<u32> {
        self.w2i.get_first(word)
    }

    // ─── Q20 定点接口（供 `#![no_std]` 的 `crates/core` 消费） ───

    #[inline]
    fn unigram_log10_q20_id(&self, id: u32) -> i32 {
        self.lookup_uni_idx(id)
            .map_or(OOV_UNI_LOG10_Q20, |idx| self.uni_tab_log10_q20[idx])
    }

    #[inline]
    fn unigram_nats_q20_id(&self, id: u32) -> i32 {
        self.lookup_uni_idx(id)
            .map_or(OOV_UNI_NATS_Q20, |idx| self.uni_tab_nats_q20[idx])
    }

    #[inline]
    fn backoff_nats_q20_id(&self, id: u32) -> i32 {
        self.lookup_bo_idx(id)
            .map_or(0, |idx| self.bo_tab_nats_q20[idx])
    }

    #[inline]
    pub fn unigram_log10_q20(&self, word: &str) -> Option<i32> {
        self.id_of(word).map(|id| self.unigram_log10_q20_id(id))
    }

    #[inline]
    pub fn unigram_nats_q20(&self, word: &str) -> Option<i32> {
        self.id_of(word).map(|id| self.unigram_nats_q20_id(id))
    }

    #[inline]
    pub fn backoff_bos_nats_q20(&self) -> i32 {
        self.backoff_nats_q20_id(0)
    }

    #[inline]
    fn lookup_direct_by_ids_nats_q20(&self, pids: &[u32], cids: &[u32]) -> Option<i32> {
        if pids.is_empty() || cids.is_empty() {
            return None;
        }
        let mut best_bg: Option<i32> = None;
        for &p in pids {
            for &c in cids {
                if let Some(bucket) = self.find_bigram_bucket(p, c) {
                    let bg = self.bg_tab_nats_q20[bucket];
                    best_bg = Some(best_bg.map_or(bg, |cur| cur.max(bg)));
                }
            }
        }
        best_bg
    }

    pub fn prepare_word(&self, word: &str) -> LmWordKey {
        let ids = self.ids_of(word);
        let (uni_log10_q20, uni_nats_q20) = match ids.as_slice().first().copied() {
            Some(id) => (
                Some(self.unigram_log10_q20_id(id)),
                Some(self.unigram_nats_q20_id(id)),
            ),
            None => (None, None),
        };
        let mut first_char_ids = LmSmallIds::EMPTY;
        let mut first_char_uni_nats_q20 = 0i32;
        let mut it = word.chars();
        if let (Some(c0), Some(_)) = (it.next(), it.next()) {
            let mut buf = [0u8; 4];
            let c1 = c0.encode_utf8(&mut buf);
            first_char_ids = self.ids_of(c1);
            if let Some(&id) = first_char_ids.as_slice().first() {
                first_char_uni_nats_q20 = self.unigram_nats_q20_id(id);
            }
        }
        LmWordKey {
            ids,
            uni_log10_q20,
            uni_nats_q20,
            first_char_ids,
            first_char_uni_nats_q20,
        }
    }

    pub fn prepare_context(&self, prev: &str) -> LmContextKey {
        let ids = self.ids_of(prev);
        let backoff_nats_q20 = ids
            .as_slice()
            .first()
            .map(|&id| self.backoff_nats_q20_id(id));
        let mut suf2_ids = LmSmallIds::EMPTY;
        let mut suf1_ids = LmSmallIds::EMPTY;
        let mut rev = prev.char_indices().rev();
        if let Some((b1, _)) = rev.next()
            && let Some((b2, _)) = rev.next()
        {
            if rev.next().is_some() {
                suf2_ids = self.ids_of(&prev[b2..]);
            }
            suf1_ids = self.ids_of(&prev[b1..]);
        }
        LmContextKey {
            ids,
            backoff_nats_q20,
            suf2_ids,
            suf1_ids,
        }
    }

    pub fn lookup_bos_nats_q20(&self, wk: &LmWordKey) -> Option<i32> {
        self.lookup_direct_by_ids_nats_q20(&[0], wk.ids.as_slice())
    }

    pub fn lookup_edge_q20(&self, ctx: &LmContextKey, wk: &LmWordKey) -> LmEdgeQ20 {
        if let Some(bg) = self.lookup_direct_by_ids_nats_q20(ctx.ids.as_slice(), wk.ids.as_slice())
        {
            return LmEdgeQ20::DirectProb(bg);
        }
        if let Some(curr_uni) = wk.uni_nats_q20 {
            if let Some(bg) =
                self.lookup_direct_by_ids_nats_q20(ctx.suf2_ids.as_slice(), wk.ids.as_slice())
            {
                return LmEdgeQ20::AffixLift {
                    bo: ctx.backoff_nats_q20,
                    lift: scale_ratio_i32(bg.saturating_sub(curr_uni), 85, 100),
                };
            }
            if let Some(bg) =
                self.lookup_direct_by_ids_nats_q20(ctx.suf1_ids.as_slice(), wk.ids.as_slice())
            {
                return LmEdgeQ20::AffixLift {
                    bo: ctx.backoff_nats_q20,
                    lift: scale_ratio_i32(bg.saturating_sub(curr_uni), 3, 4),
                };
            }
        }
        if let Some(bg) =
            self.lookup_direct_by_ids_nats_q20(ctx.ids.as_slice(), wk.first_char_ids.as_slice())
        {
            return LmEdgeQ20::AffixLift {
                bo: ctx.backoff_nats_q20,
                lift: scale_ratio_i32(bg.saturating_sub(wk.first_char_uni_nats_q20), 3, 4),
            };
        }
        LmEdgeQ20::Miss {
            bo: ctx.backoff_nats_q20,
        }
    }

    pub fn direct_bigram_lift_nats_q20(&self, prev: Option<&str>, curr: &str) -> Option<i32> {
        let cids_buf = self.ids_of(curr);
        let cids = cids_buf.as_slice();
        if cids.is_empty() {
            return None;
        }
        let curr_uni = self.unigram_nats_q20_id(cids[0]);
        let pids_buf: LmSmallIds;
        let pids: &[u32] = match prev {
            None => &[0],
            Some(p) => {
                pids_buf = self.ids_of(p);
                let ids = pids_buf.as_slice();
                if ids.is_empty() {
                    return None;
                }
                ids
            }
        };
        self.lookup_direct_by_ids_nats_q20(pids, cids)
            .map(|bg| bg.saturating_sub(curr_uni))
    }

    pub fn bigram_lift_nats_q20(&self, prev: Option<&str>, curr: &str) -> Option<i32> {
        if let Some(lift) = self.direct_bigram_lift_nats_q20(prev, curr) {
            return Some(lift);
        }
        let prev = prev?;
        let mut rev = prev.char_indices().rev();
        if let Some((b1, _)) = rev.next()
            && let Some((b2, _)) = rev.next()
        {
            if rev.next().is_some()
                && let Some(lift) = self.direct_bigram_lift_nats_q20(Some(&prev[b2..]), curr)
            {
                return Some(scale_ratio_i32(lift, 85, 100));
            }
            if let Some(lift) = self.direct_bigram_lift_nats_q20(Some(&prev[b1..]), curr) {
                return Some(scale_ratio_i32(lift, 3, 4));
            }
        }
        let mut c_it = curr.chars();
        if let (Some(c0), Some(_)) = (c_it.next(), c_it.next()) {
            let mut buf = [0u8; 4];
            let c1 = c0.encode_utf8(&mut buf);
            if let Some(lift) = self.direct_bigram_lift_nats_q20(Some(prev), c1) {
                return Some(scale_ratio_i32(lift, 3, 4));
            }
        }
        None
    }

    // ─── 原生 f32 只读访问器（供过渡期 `engine/src/lm.rs` 共享同一份 mmap 映射） ───

    #[inline]
    pub fn unigram_f32_by_id(&self, id: u32) -> f32 {
        self.lookup_uni_idx(id)
            .map_or(OOV_UNI_LOG10_F32, |idx| self.uni_tab[idx])
    }

    #[inline]
    pub fn backoff_f32_by_id(&self, id: u32) -> f32 {
        self.lookup_bo_idx(id).map_or(0.0, |idx| self.bo_tab[idx])
    }

    #[inline]
    pub fn bigram_f32_by_id(&self, prev: u32, curr: u32) -> (f32, bool) {
        let p = prev as usize;
        if p + 1 >= self.node_count || (curr as usize) >= self.node_count {
            return (self.unigram_f32_by_id(curr), false);
        }
        match self.find_bigram_bucket(prev, curr) {
            Some(bucket) => (self.bg_tab[bucket], true),
            None => (
                self.unigram_f32_by_id(curr) + self.backoff_f32_by_id(prev),
                false,
            ),
        }
    }

    #[inline]
    pub fn lookup_direct_by_ids_f32(&self, pids: &[u32], cids: &[u32]) -> Option<f32> {
        if pids.is_empty() || cids.is_empty() {
            return None;
        }
        let mut best_bg: Option<f32> = None;
        for &p in pids {
            for &c in cids {
                if let Some(bucket) = self.find_bigram_bucket(p, c) {
                    let bg = self.bg_tab[bucket];
                    best_bg = Some(best_bg.map_or(bg, |cur| cur.max(bg)));
                }
            }
        }
        best_bg
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn real_lm_container_loads_and_quantizes_accurately() {
        let res_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../resources/lm");
        let Some(lm) = NgramLm::load_from_dir_readonly(&res_dir) else {
            return;
        };
        assert!(lm.vocab_len() > 10_000);
        assert_ne!(lm.content_hash128(), [0u8; 16]);

        let id = lm.id_of("中国").expect("中国应在 LM 词表中");
        let u_f32 = lm.unigram_f32_by_id(id);
        let u_q20 = lm.unigram_log10_q20("中国").expect("log10 q20");
        let u_nats = lm.unigram_nats_q20("中国").expect("nats q20");
        assert!((f64::from(u_q20) / (LM_Q_ONE as f64) - f64::from(u_f32)).abs() < 1e-5);
        assert!(
            (f64::from(u_nats) / (LM_Q_ONE as f64) - f64::from(u_f32) * std::f64::consts::LN_10)
                .abs()
                < 1e-5
        );

        let ctx = lm.prepare_context("我们");
        let wk = lm.prepare_word("的");
        assert!(wk.uni_nats_q20.is_some());
        let edge = lm.lookup_edge_q20(&ctx, &wk);
        assert!(matches!(edge, LmEdgeQ20::DirectProb(_)));
    }
}

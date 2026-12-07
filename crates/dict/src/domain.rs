//! 专业领域词库只读快照（`TSDOM003` 六表零拷贝容器）。
//!
//! 职责边界（架构 §3.10 & H2）：
//! - 本模块只持静态只读索引、领域名列表与容器内置的初始热度元数据；
//! - 运行期会变化的 `domain_heat` / `domain_hit_counter` / `foreground_app` 属于会话/用户记忆态，不进入本结构体。

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::{Arc, OnceLock};

use protocol::Hash128;

use crate::hash::Sha256;
use crate::mapped::{self, Backing, ContainerView, MappedIndex, MappedU32Map, WordPoolBuilder};
use crate::system::{collect_mapped_pairs, collect_mapped_triples};

/// 热门领域名单：冷启动初始热度为 1（用于静态构建 `TSDOM003` 与离线排序）。
pub fn is_hot_domain(name: &str) -> bool {
    matches!(
        name,
        "network_slang"
            | "conversation"
            | "modern"
            | "computer"
            | "computer_extra"
            | "sci_extra"
            | "idiom"
            | "food"
            | "economics"
            | "sport"
            | "thuocl_chengyu"
            | "thuocl_it"
            | "game"
    )
}

/// 编码 `SEC_DOM_META` 领域元信息段（纯内存序列化）。
pub fn encode_domain_meta(names: &[String], heat: &[i64]) -> Result<Vec<u8>, String> {
    if names.len() != heat.len() {
        return Err(format!(
            "领域元信息长度不一致: names={} heat={}",
            names.len(),
            heat.len()
        ));
    }
    let mut out = Vec::with_capacity(4 + names.len() * 24);
    out.extend_from_slice(&(names.len() as u32).to_le_bytes());
    for (name, &h) in names.iter().zip(heat.iter()) {
        let name_len =
            u32::try_from(name.len()).map_err(|_| format!("领域名过长: {}", name.len()))?;
        out.extend_from_slice(&h.to_le_bytes());
        out.extend_from_slice(&name_len.to_le_bytes());
        out.extend_from_slice(name.as_bytes());
    }
    Ok(out)
}

/// 解码 `SEC_DOM_META` 领域元信息段。
pub fn decode_domain_meta(bytes: &[u8]) -> Result<(Vec<String>, Vec<i64>), String> {
    if bytes.len() < 4 {
        return Err("领域元信息段过短".to_string());
    }
    let count = u32::from_le_bytes(bytes[0..4].try_into().unwrap()) as usize;
    if count.saturating_mul(12) > bytes.len().saturating_sub(4) {
        return Err("领域元信息数量越界".to_string());
    }
    let mut pos = 4usize;
    let mut names = Vec::with_capacity(count);
    let mut heat = Vec::with_capacity(count);
    for _ in 0..count {
        let h_bytes = bytes
            .get(pos..pos + 8)
            .ok_or_else(|| "领域元信息热度越界".to_string())?;
        let h = i64::from_le_bytes(h_bytes.try_into().unwrap());
        pos += 8;
        let len_bytes = bytes
            .get(pos..pos + 4)
            .ok_or_else(|| "领域元信息名称长度越界".to_string())?;
        let name_len = u32::from_le_bytes(len_bytes.try_into().unwrap()) as usize;
        pos += 4;
        let name_slice = bytes
            .get(pos..pos + name_len)
            .ok_or_else(|| "领域元信息名称越界".to_string())?;
        let name = std::str::from_utf8(name_slice)
            .map_err(|e| format!("领域名 UTF-8 无效: {e}"))?
            .to_string();
        pos += name_len;
        names.push(name);
        heat.push(h);
    }
    if pos != bytes.len() {
        return Err("领域元信息段存在多余字节".to_string());
    }
    Ok((names, heat))
}

/// 对领域前缀三张表执行确定性排序（词长升序；精确简拼表再按初始热度降序 + 字典序决胜）。
pub fn sort_domain_prefix_maps(
    dom_index: &mut HashMap<String, Vec<(String, u32, usize)>>,
    dom_short: &mut HashMap<String, Vec<(String, u32, usize)>>,
    dom_exact: &mut HashMap<String, Vec<(String, u32, usize)>>,
    heat: &[i64],
) {
    for v in dom_index.values_mut() {
        v.sort_by_key(|a| a.0.chars().count());
    }
    for v in dom_short.values_mut() {
        v.sort_by_key(|a| a.0.chars().count());
    }
    for v in dom_exact.values_mut() {
        v.sort_by(|a, b| {
            let la = a.0.chars().count();
            let lb = b.0.chars().count();
            let ha = heat.get(a.1 as usize).copied().unwrap_or(0);
            let hb = heat.get(b.1 as usize).copied().unwrap_or(0);
            la.cmp(&lb).then(hb.cmp(&ha)).then(a.0.cmp(&b.0))
        });
    }
}

/// 将领域繁体 `(word, pinyin, freq)` 条目展开为前缀表。
pub fn build_trad_map_from_entries(
    entries: &[(String, String, u32)],
) -> HashMap<String, Vec<(String, u32, usize)>> {
    let mut map: HashMap<String, Vec<(String, u32, usize)>> = HashMap::new();
    for (word, pinyin_str, freq) in entries {
        for i in 1..=pinyin_str.len() {
            let prefix = &pinyin_str[..i];
            map.entry(prefix.to_string()).or_default().push((
                word.clone(),
                *freq,
                pinyin_str.len(),
            ));
        }
    }
    map
}

/// 将六张领域映射表与元信息编码为 `TSDOM003` 容器字节流（纯内存，不写盘）。
#[allow(clippy::too_many_arguments)]
pub fn encode_domain_container_bytes(
    dom_index: &HashMap<String, Vec<(String, u32, usize)>>,
    dom_full: &BTreeMap<String, Vec<(String, u32)>>,
    dom_short: &HashMap<String, Vec<(String, u32, usize)>>,
    dom_exact: &HashMap<String, Vec<(String, u32, usize)>>,
    dom_trad: &HashMap<String, Vec<(String, u32, usize)>>,
    word_domain: &HashMap<String, usize>,
    domain_names: &[String],
    initial_heat: &[i64],
) -> Result<Vec<u8>, String> {
    let mut word_pool =
        WordPoolBuilder::with_capacity(word_domain.len().max(16), word_domain.len().max(16) * 10);
    let idx_sec = mapped::build_index_section_triples(dom_index, &mut word_pool)?;
    let full_sec = mapped::build_index_section_pairs(dom_full, &mut word_pool)?;
    let short_sec = mapped::build_index_section_triples(dom_short, &mut word_pool)?;
    let exact_sec = mapped::build_index_section_triples(dom_exact, &mut word_pool)?;
    let trad_sec = mapped::build_index_section_triples(dom_trad, &mut word_pool)?;
    let wp_sec = word_pool.finish();
    let wd_sec = mapped::build_u32_map_section(word_domain)?;
    let meta_sec = encode_domain_meta(domain_names, initial_heat)?;

    Ok(mapped::build_container_with_header(
        mapped::DOMAIN_CONTAINER_MAGIC,
        mapped::DOMAIN_CONTAINER_VERSION,
        &[
            (mapped::SEC_WORD_POOL, &wp_sec),
            (mapped::SEC_DOM_INDEX, &idx_sec),
            (mapped::SEC_DOM_FULL, &full_sec),
            (mapped::SEC_DOM_SHORT, &short_sec),
            (mapped::SEC_DOM_EXACT_SHORT, &exact_sec),
            (mapped::SEC_DOM_TRAD, &trad_sec),
            (mapped::SEC_DOM_WORD_DOMAIN, &wd_sec),
            (mapped::SEC_DOM_META, &meta_sec),
        ],
    ))
}

/// 不可变专业领域词库只读快照（`TSDOM003`）。
#[derive(Debug)]
pub struct DomainLexicon {
    domain_index: MappedIndex,
    domain_full_index: MappedIndex,
    domain_short_index: MappedIndex,
    domain_exact_short_index: MappedIndex,
    domain_trad_index: MappedIndex,
    word_domain: MappedU32Map,
    domain_names: Vec<String>,
    initial_heat: Vec<i64>,
    hash: OnceLock<Hash128>,
}

impl Default for DomainLexicon {
    fn default() -> Self {
        Self::empty()
    }
}

impl DomainLexicon {
    /// 空领域快照。
    pub fn empty() -> Self {
        Self {
            domain_index: MappedIndex::empty(),
            domain_full_index: MappedIndex::empty(),
            domain_short_index: MappedIndex::empty(),
            domain_exact_short_index: MappedIndex::empty(),
            domain_trad_index: MappedIndex::empty(),
            word_domain: MappedU32Map::empty(),
            domain_names: Vec::new(),
            initial_heat: Vec::new(),
            hash: OnceLock::new(),
        }
    }

    /// 由已解析的六表与元信息直接构造不可变快照。
    #[allow(clippy::too_many_arguments)]
    pub fn from_parts(
        domain_index: MappedIndex,
        domain_full_index: MappedIndex,
        domain_short_index: MappedIndex,
        domain_exact_short_index: MappedIndex,
        domain_trad_index: MappedIndex,
        word_domain: MappedU32Map,
        domain_names: Vec<String>,
        initial_heat: Vec<i64>,
    ) -> Self {
        Self {
            domain_index,
            domain_full_index,
            domain_short_index,
            domain_exact_short_index,
            domain_trad_index,
            word_domain,
            domain_names,
            initial_heat,
            hash: OnceLock::new(),
        }
    }

    /// 从已打开的 `TSDOM003` 容器视图解析只读领域快照。
    pub fn from_container(view: &ContainerView) -> Result<Self, String> {
        let b = view.backing();
        let wp_range = view
            .section_range(mapped::SEC_WORD_POOL)
            .ok_or_else(|| "v3 领域容器缺少词池段".to_string())?;
        let dom_idx_r = view
            .section_range(mapped::SEC_DOM_INDEX)
            .ok_or_else(|| "v3 领域容器缺少主索引段".to_string())?;
        let dom_full_r = view
            .section_range(mapped::SEC_DOM_FULL)
            .ok_or_else(|| "v3 领域容器缺少完整拼音索引段".to_string())?;
        let dom_short_r = view
            .section_range(mapped::SEC_DOM_SHORT)
            .ok_or_else(|| "v3 领域容器缺少简拼索引段".to_string())?;
        let dom_exact_r = view
            .section_range(mapped::SEC_DOM_EXACT_SHORT)
            .ok_or_else(|| "v3 领域容器缺少精确简拼索引段".to_string())?;
        let dom_trad_r = view
            .section_range(mapped::SEC_DOM_TRAD)
            .ok_or_else(|| "v3 领域容器缺少繁体索引段".to_string())?;
        let wd_r = view
            .section_range(mapped::SEC_DOM_WORD_DOMAIN)
            .ok_or_else(|| "v3 领域容器缺少词域映射段".to_string())?;
        let meta_bytes = view
            .section_bytes(mapped::SEC_DOM_META)
            .ok_or_else(|| "v3 领域容器缺少元信息段".to_string())?;
        let (domain_names, initial_heat) = decode_domain_meta(meta_bytes)?;

        Ok(Self::from_parts(
            MappedIndex::from_container(Arc::clone(b), wp_range, dom_idx_r)?,
            MappedIndex::from_container(Arc::clone(b), wp_range, dom_full_r)?,
            MappedIndex::from_container(Arc::clone(b), wp_range, dom_short_r)?,
            MappedIndex::from_container(Arc::clone(b), wp_range, dom_exact_r)?,
            MappedIndex::from_container(Arc::clone(b), wp_range, dom_trad_r)?,
            MappedU32Map::from_container(Arc::clone(b), wd_r)?,
            domain_names,
            initial_heat,
        ))
    }

    /// 以只读 mmap 打开 `TSDOM003` 容器并返回 `(DomainLexicon, 容器字节数)`。
    pub fn open_bin(path: &Path) -> Result<(Self, usize), String> {
        let view = ContainerView::open_with_header(
            path,
            mapped::DOMAIN_CONTAINER_MAGIC,
            mapped::DOMAIN_CONTAINER_VERSION,
        )?;
        let file_bytes = view.backing().len();
        let dom = Self::from_container(&view)?;
        Ok((dom, file_bytes))
    }

    /// 从映射表构建共享词池的不可变 `TSDOM003` 快照。
    #[allow(clippy::too_many_arguments)]
    pub fn from_maps(
        dom_index: &HashMap<String, Vec<(String, u32, usize)>>,
        dom_full: &BTreeMap<String, Vec<(String, u32)>>,
        dom_short: &HashMap<String, Vec<(String, u32, usize)>>,
        dom_exact: &HashMap<String, Vec<(String, u32, usize)>>,
        dom_trad: &HashMap<String, Vec<(String, u32, usize)>>,
        word_domain: &HashMap<String, usize>,
        domain_names: Vec<String>,
        initial_heat: Vec<i64>,
    ) -> Result<Self, String> {
        let bytes = encode_domain_container_bytes(
            dom_index,
            dom_full,
            dom_short,
            dom_exact,
            dom_trad,
            word_domain,
            &domain_names,
            &initial_heat,
        )?;
        let view = ContainerView::parse_with_header(
            Backing::from_vec(bytes),
            mapped::DOMAIN_CONTAINER_MAGIC,
            mapped::DOMAIN_CONTAINER_VERSION,
        )?;
        Self::from_container(&view)
    }

    /// 序列化为 `TSDOM003` 容器字节流（支持传入覆盖热度切片，纯内存不写盘）。
    pub fn to_container_bytes(&self, heat_override: Option<&[i64]>) -> Result<Vec<u8>, String> {
        let heat = heat_override.unwrap_or(&self.initial_heat);
        let b0 = self.domain_index.backing();
        let wp0 = self.domain_index.wp_range();
        let shared = self.domain_full_index.shares_word_pool(b0, wp0)
            && self.domain_short_index.shares_word_pool(b0, wp0)
            && self.domain_exact_short_index.shares_word_pool(b0, wp0)
            && self.domain_trad_index.shares_word_pool(b0, wp0)
            && self.word_domain.shares_backing(b0);

        if shared {
            let meta_sec = encode_domain_meta(&self.domain_names, heat)?;
            return Ok(mapped::build_container_with_header(
                mapped::DOMAIN_CONTAINER_MAGIC,
                mapped::DOMAIN_CONTAINER_VERSION,
                &[
                    (
                        mapped::SEC_WORD_POOL,
                        self.domain_index.raw_word_pool_bytes(),
                    ),
                    (mapped::SEC_DOM_INDEX, self.domain_index.raw_index_bytes()),
                    (
                        mapped::SEC_DOM_FULL,
                        self.domain_full_index.raw_index_bytes(),
                    ),
                    (
                        mapped::SEC_DOM_SHORT,
                        self.domain_short_index.raw_index_bytes(),
                    ),
                    (
                        mapped::SEC_DOM_EXACT_SHORT,
                        self.domain_exact_short_index.raw_index_bytes(),
                    ),
                    (
                        mapped::SEC_DOM_TRAD,
                        self.domain_trad_index.raw_index_bytes(),
                    ),
                    (
                        mapped::SEC_DOM_WORD_DOMAIN,
                        self.word_domain.raw_section_bytes(),
                    ),
                    (mapped::SEC_DOM_META, &meta_sec),
                ],
            ));
        }

        let dom_index = collect_mapped_triples(&self.domain_index);
        let dom_full = collect_mapped_pairs(&self.domain_full_index);
        let dom_short = collect_mapped_triples(&self.domain_short_index);
        let dom_exact = collect_mapped_triples(&self.domain_exact_short_index);
        let dom_trad = collect_mapped_triples(&self.domain_trad_index);
        let mut word_domain = HashMap::with_capacity(self.word_domain.len());
        for (k, v) in self.word_domain.iter() {
            word_domain.insert(k.to_string(), v as usize);
        }
        encode_domain_container_bytes(
            &dom_index,
            &dom_full,
            &dom_short,
            &dom_exact,
            &dom_trad,
            &word_domain,
            &self.domain_names,
            heat,
        )
    }

    #[inline]
    pub fn index(&self) -> &MappedIndex {
        &self.domain_index
    }

    #[inline]
    pub fn full_index(&self) -> &MappedIndex {
        &self.domain_full_index
    }

    #[inline]
    pub fn short_index(&self) -> &MappedIndex {
        &self.domain_short_index
    }

    #[inline]
    pub fn exact_short_index(&self) -> &MappedIndex {
        &self.domain_exact_short_index
    }

    #[inline]
    pub fn trad_index(&self) -> &MappedIndex {
        &self.domain_trad_index
    }

    #[inline]
    pub fn word_domain_map(&self) -> &MappedU32Map {
        &self.word_domain
    }

    #[inline]
    pub fn word_domain(&self, word: &str) -> Option<usize> {
        self.word_domain.get(word).map(|id| id as usize)
    }

    #[inline]
    pub fn domain_name(&self, id: usize) -> Option<&str> {
        self.domain_names.get(id).map(String::as_str)
    }

    #[inline]
    pub fn domain_names_slice(&self) -> &[String] {
        &self.domain_names
    }

    pub fn domain_names(&self) -> Vec<&str> {
        self.domain_names.iter().map(String::as_str).collect()
    }

    #[inline]
    pub fn initial_heat(&self) -> &[i64] {
        &self.initial_heat
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.domain_index.is_empty()
            && self.domain_full_index.is_empty()
            && self.domain_trad_index.is_empty()
            && self.word_domain.is_empty()
    }

    /// 惰性计算领域静态词库的 128 位内容哈希（不含运行期可变热度）。
    pub fn content_hash128(&self) -> Hash128 {
        *self.hash.get_or_init(|| {
            let mut h = Sha256::new();
            h.update(b"taishen.dict.domain.v1");
            h.update_len_prefixed(self.domain_index.raw_word_pool_bytes());
            h.update_len_prefixed(self.domain_index.raw_index_bytes());
            h.update_len_prefixed(self.domain_full_index.raw_index_bytes());
            h.update_len_prefixed(self.domain_short_index.raw_index_bytes());
            h.update_len_prefixed(self.domain_exact_short_index.raw_index_bytes());
            h.update_len_prefixed(self.domain_trad_index.raw_index_bytes());
            h.update_len_prefixed(self.word_domain.raw_section_bytes());
            h.update(&(self.domain_names.len() as u64).to_le_bytes());
            for name in &self.domain_names {
                h.update_len_prefixed(name.as_bytes());
            }
            h.finalize_trunc128()
        })
    }
}

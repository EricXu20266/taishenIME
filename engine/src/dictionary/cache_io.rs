//! `.bin` 缓存文件原子写盘工具（保留在 `engine` 侧，确保 `crates/dict` 严格遵守 H2 零写盘约束）。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// 原子写盘 `.bin` 缓存：先写同目录临时文件，再 rename 替换。
/// 若目标正被其他进程 mmap 占用，先将其改名为 `.old` 再替换，
/// 既防止写出半成品，又保证已映射句柄继续读取旧文件页。
pub fn write_bin_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let mut tmp_os = path.as_os_str().to_os_string();
    tmp_os.push(format!(".tmp.{pid}.{seq}"));
    let tmp = PathBuf::from(tmp_os);
    std::fs::write(&tmp, bytes).map_err(|e| format!("写临时索引失败: {e}"))?;

    match std::fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(first_err) => {
            if path.exists() {
                let mut old_os = path.as_os_str().to_os_string();
                old_os.push(format!(".old.{pid}.{seq}"));
                let old = PathBuf::from(old_os);
                let _ = std::fs::remove_file(&old);
                if std::fs::rename(path, &old).is_ok() {
                    if std::fs::rename(&tmp, path).is_ok() {
                        let _ = std::fs::remove_file(&old);
                        return Ok(());
                    }
                    let _ = std::fs::rename(&old, path);
                }
            }
            let _ = std::fs::remove_file(&tmp);
            Err(format!("原子替换索引失败: {first_err}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dict::mapped::{
        ContainerView, LM_CONTAINER_MAGIC, LM_CONTAINER_VERSION, MappedU32ListMap, SEC_LM_W2I,
        build_container_with_header, build_u32_list_map_section,
    };
    use std::sync::Arc;

    #[test]
    fn write_bin_atomic_replaces_while_mmapped() {
        let dir = std::env::temp_dir().join("taishen_atomic_mmap_replace_test");
        let _ = std::fs::create_dir_all(&dir);
        let bin_path = dir.join("atomic.bin");
        let _ = std::fs::remove_file(&bin_path);

        let sec1 = build_u32_list_map_section([("甲", [1u32].as_slice())]).unwrap();
        let bytes1 = build_container_with_header(
            LM_CONTAINER_MAGIC,
            LM_CONTAINER_VERSION,
            &[(SEC_LM_W2I, &sec1)],
        );
        write_bin_atomic(&bin_path, &bytes1).expect("first write");

        let view1 =
            ContainerView::open_with_header(&bin_path, LM_CONTAINER_MAGIC, LM_CONTAINER_VERSION)
                .expect("mmap v1");
        let map1 = MappedU32ListMap::from_container(
            Arc::clone(view1.backing()),
            view1.section_range(SEC_LM_W2I).unwrap(),
        )
        .unwrap();
        drop(view1);

        let sec2 = build_u32_list_map_section([("乙", [2u32, 3].as_slice())]).unwrap();
        let bytes2 = build_container_with_header(
            LM_CONTAINER_MAGIC,
            LM_CONTAINER_VERSION,
            &[(SEC_LM_W2I, &sec2)],
        );
        write_bin_atomic(&bin_path, &bytes2).expect("replace while mmapped");

        // 旧映射句柄仍然有效且读到旧数据
        assert_eq!(map1.get_first("甲"), Some(1));
        assert_eq!(map1.get_first("乙"), None);

        // 新打开的映射读到新数据
        let view2 =
            ContainerView::open_with_header(&bin_path, LM_CONTAINER_MAGIC, LM_CONTAINER_VERSION)
                .expect("mmap v2");
        let map2 = MappedU32ListMap::from_container(
            Arc::clone(view2.backing()),
            view2.section_range(SEC_LM_W2I).unwrap(),
        )
        .unwrap();
        drop(view2);
        assert_eq!(map2.get_first("乙"), Some(2));
        assert_eq!(map2.get_first("甲"), None);

        drop(map1);
        drop(map2);
        let _ = std::fs::remove_file(&bin_path);
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for e in entries.flatten() {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
}

//! S3-3 补口 D3 集成测试：验证真实生产库（`cfg(not(test))`）下 EventLog 的默认激活、
//! 端到端真实步进落盘（含密文零明文泄露校验）以及密钥提供器失败时的优雅降级。

use std::ffi::OsString;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use protocol::{CandidateOpKind, InputEvent, KeyIntent};
#[cfg(windows)]
use runtime::PlatformSecretProvider;
use runtime::{
    EVENT_LOG_KEY_NAME, EventLogError, LexiconStore, RuntimeHost, SecretError, SecretKeyProvider,
    load_encrypted_session,
};

static ENV_LOCK: Mutex<()> = Mutex::new(());
static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

/// 将平台默认用户数据目录环境变量重定向至独立临时目录，退出作用域自动恢复并清理，
/// 保证集成测试测试真实生产激活路径的同时绝不污染宿主机 `%LOCALAPPDATA%`。
struct IsolatedDataDirGuard {
    _lock: MutexGuard<'static, ()>,
    var_name: &'static str,
    prev: Option<OsString>,
    root: PathBuf,
}

impl IsolatedDataDirGuard {
    fn new(tag: &str) -> Self {
        let lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "taishen_eventlog_act_{tag}_{}_{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("create isolated data dir");

        #[cfg(windows)]
        let var_name = "LOCALAPPDATA";
        #[cfg(not(windows))]
        let var_name = "XDG_DATA_HOME";

        let prev = std::env::var_os(var_name);
        // SAFETY: 本集成测试二进制独占进程，且已由 `ENV_LOCK` 串行化全部环境变量读写。
        unsafe {
            std::env::set_var(var_name, &root);
        }

        Self {
            _lock: lock,
            var_name,
            prev,
            root,
        }
    }

    fn events_dir(&self) -> PathBuf {
        #[cfg(windows)]
        {
            self.root.join("TaishenIME").join("events")
        }
        #[cfg(not(windows))]
        {
            self.root.join("taishen-ime").join("events")
        }
    }

    #[cfg(windows)]
    fn secrets_dir(&self) -> PathBuf {
        self.root.join("TaishenIME").join("secrets")
    }
}

impl Drop for IsolatedDataDirGuard {
    fn drop(&mut self) {
        // SAFETY: 仍持有 `ENV_LOCK`，安全恢复环境变量后再释放锁与临时目录。
        unsafe {
            match &self.prev {
                Some(v) => std::env::set_var(self.var_name, v),
                None => std::env::remove_var(self.var_name),
            }
        }
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn contains_subslice(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|w| w == needle)
}

#[cfg(not(windows))]
struct TestFixedProvider([u8; 32]);

#[cfg(not(windows))]
impl SecretKeyProvider for TestFixedProvider {
    fn load_or_create(&self, _name: &str) -> Result<[u8; 32], SecretError> {
        Ok(self.0)
    }
}

struct FailingProvider(SecretError);

impl SecretKeyProvider for FailingProvider {
    fn load_or_create(&self, _name: &str) -> Result<[u8; 32], SecretError> {
        Err(self.0.clone())
    }
}

/// D3-1 激活路径：
/// - Windows 上按默认配置构造 `RuntimeHost::with_store` 与 `RuntimeHost::global()` 均激活 EventLog，
///   且 `set_event_log_enabled(false)` 可关闭；
/// - 非 Windows 上优雅降级保持 `false` 且不 panic；
/// - `RuntimeHost::empty()` 在所有平台均保持关闭。
#[test]
fn d3_1_default_activation_path_with_store_and_global() {
    let guard = IsolatedDataDirGuard::new("d3_1");

    let empty_host = RuntimeHost::empty();
    assert!(
        !empty_host.is_event_log_active(),
        "RuntimeHost::empty() 绝不得激活 EventLog"
    );

    let host = RuntimeHost::with_store(Arc::new(LexiconStore::new()));
    let global_host = RuntimeHost::global();

    #[cfg(windows)]
    {
        assert!(
            host.is_event_log_active(),
            "Windows 上默认构造 RuntimeHost::with_store 必须自动激活 EventLog"
        );
        assert!(
            global_host.is_event_log_active(),
            "Windows 上 RuntimeHost::global() 必须自动激活 EventLog"
        );
        assert!(
            guard.secrets_dir().join("event_log.bin").is_file(),
            "DPAPI 主密钥应落盘在隔离目录 secrets/event_log.bin"
        );

        host.set_event_log_enabled(false);
        assert!(
            !host.is_event_log_active(),
            "set_event_log_enabled(false) 必须立即关闭 EventLog"
        );
        host.set_event_log_enabled(true);
        assert!(
            host.is_event_log_active(),
            "set_event_log_enabled(true) 应恢复激活状态"
        );

        // 释放测试隔离目录前先关闭全局单例 EventLog，避免进程内后续操作引用已清理路径
        global_host.set_event_log_enabled(false);
    }

    #[cfg(not(windows))]
    {
        let _ = &guard;
        assert!(
            !host.is_event_log_active(),
            "非 Windows 上默认构造应优雅降级保持 event_log_active == false"
        );
        assert!(
            !global_host.is_event_log_active(),
            "非 Windows 上 RuntimeHost::global() 应优雅降级保持 event_log_active == false"
        );
        assert!(host.process_key(0, 'n').consumed);
    }

    drop(host);
    drop(empty_host);
}

/// D3-2 真实写入端到端：
/// 激活后跑一次真实 `step_event`（候选展示 + `CandidateOp::Click` 确认）→ `flush_event_log()`
/// → 断言 `events/` 下出现 `session-*.bin`，密文二进制搜索上屏文本/拼音 0 命中，且可正确解密验真。
#[test]
fn d3_2_real_step_candidate_op_flush_writes_ciphertext_without_plaintext() {
    let guard = IsolatedDataDirGuard::new("d3_2");
    let events_dir = guard.events_dir();

    let host = RuntimeHost::with_store(Arc::new(LexiconStore::new()));

    #[cfg(windows)]
    let key = {
        assert!(
            host.is_event_log_active(),
            "Windows 默认构造后应直接处于激活态，无需手动 attach"
        );
        PlatformSecretProvider::with_dir(guard.secrets_dir())
            .load_or_create(EVENT_LOG_KEY_NAME)
            .expect("reload DPAPI key from isolated secrets dir")
    };

    #[cfg(not(windows))]
    let key = {
        let fixed_key = [0x42u8; 32];
        let provider = TestFixedProvider(fixed_key);
        host.attach_event_log(events_dir.clone(), &provider, true, 30)
            .expect("attach test provider on non-windows");
        assert!(host.is_event_log_active());
        fixed_key
    };

    let sid = host.create_session();
    let mut last_snap = None;
    for ch in "zhongguo".chars() {
        let reply = host.step_event(
            sid,
            InputEvent::Key {
                intent: KeyIntent::Char(ch),
            },
        );
        assert!(reply.consumed);
        last_snap = Some(reply.snapshot);
    }
    let snap = last_snap.expect("candidate snapshot after typing zhongguo");
    assert!(
        !snap.page_candidates.is_empty(),
        "输入 zhongguo 必须展示至少 1 条候选"
    );
    let expected_commit = snap.page_candidates[0].text.clone();
    assert!(!expected_commit.is_empty());

    // 显式 CandidateOp::Click 确认第 0 个候选
    let confirm_reply = host.step_event(
        sid,
        InputEvent::CandidateOp {
            rev: snap.view_rev,
            index: 0,
            op: CandidateOpKind::Click,
        },
    );
    assert_eq!(
        confirm_reply.committed_text.as_deref(),
        Some(expected_commit.as_str()),
        "CandidateOp::Click 必须提交第 0 个候选文本"
    );

    let written = host.flush_event_log().expect("flush_event_log");
    assert_eq!(written.len(), 1, "期望刷出 1 个加密会话文件");
    let chunk_path = &written[0];
    assert_eq!(chunk_path.parent(), Some(events_dir.as_path()));
    let fname = chunk_path
        .file_name()
        .and_then(|s| s.to_str())
        .expect("utf-8 session filename");
    assert!(
        fname.starts_with("session-") && fname.ends_with(".bin"),
        "会话文件名必须为 session-*.bin，实际: {fname}"
    );
    assert!(chunk_path.is_file());

    // 二进制搜索验证密文中零明文泄露（反证 3）
    let raw = fs::read(chunk_path).expect("read encrypted session chunk");
    assert!(raw.starts_with(b"TSEV"), "密文必须携带 TSEV 文件头");
    assert!(
        !contains_subslice(&raw, expected_commit.as_bytes()),
        "密文文件不得泄露上屏明文 `{expected_commit}`"
    );
    assert!(
        !contains_subslice(&raw, b"zhongguo"),
        "密文文件不得泄露原始拼音明文"
    );
    assert!(
        !contains_subslice(&raw, b"selected_index"),
        "密文文件不得泄露 JSON 字段名"
    );

    // 正确密钥解密验真：必须包含该次 CandidateOp 选择与耗时
    let records = load_encrypted_session(chunk_path, &key).expect("decrypt session chunk");
    assert!(
        records.iter().any(|r| {
            r.selected_index == Some(0)
                && r.select_elapsed_ms.is_some()
                && r.outcome.commit.as_deref() == Some(expected_commit.as_str())
        }),
        "解密后的记录必须包含 selected_index=Some(0)、select_elapsed_ms 与上屏文本"
    );

    // 顺带验证 clear_event_log 彻底清空
    let removed = host.clear_event_log().expect("clear_event_log");
    assert_eq!(removed, 1);
    assert_eq!(fs::read_dir(&events_dir).unwrap().count(), 0);

    host.destroy_session(sid);
    drop(host);
}

/// D3-3 降级不阻塞：
/// 注入返回 `SecretError::Unsupported`（及 `Io`/`Platform`）的 provider → `attach_event_log` 返回 Err
/// → `event_log_active == false`、零目录创建，且 host 仍可正常 `step_event` 上屏。
#[test]
fn d3_3_unsupported_provider_degrades_and_host_still_steps() {
    let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
    let events_dir = std::env::temp_dir().join(format!(
        "taishen_eventlog_degrade_{}_{seq}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&events_dir);

    for err_kind in [
        SecretError::Unsupported("simulated linux/macos unsupported"),
        SecretError::Io("simulated secret I/O failure".to_string()),
        SecretError::Platform("simulated DPAPI failure".to_string()),
    ] {
        let host = RuntimeHost::new_without_event_log();
        let provider = FailingProvider(err_kind);
        let err = host
            .attach_event_log(events_dir.clone(), &provider, true, 30)
            .expect_err("failing provider must return Err");
        assert!(matches!(err, EventLogError::Secret(_)));
        assert!(!host.is_event_log_active());

        // host 仍必须完全可用，能正常打字并确认上屏
        let sid = host.create_session();
        let mut view_rev = 0u64;
        for ch in "nihao".chars() {
            let reply = host.step_event(
                sid,
                InputEvent::Key {
                    intent: KeyIntent::Char(ch),
                },
            );
            assert!(reply.consumed);
            view_rev = reply.snapshot.view_rev;
        }
        let confirm = host.step_event(
            sid,
            InputEvent::CandidateOp {
                rev: view_rev,
                index: 0,
                op: CandidateOpKind::Click,
            },
        );
        assert!(
            confirm.committed_text.is_some(),
            "EventLog 降级关闭后宿主仍须正常 step 与上屏"
        );
        host.destroy_session(sid);
        assert!(!events_dir.exists(), "降级关闭后不得创建或写入 events 目录");
    }
}

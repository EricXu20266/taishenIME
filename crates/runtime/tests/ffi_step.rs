//! `taishen_step` C ABI 端到端集成测试（S1-6 唯一服务端 FFI 验收 + N12 强回环拦截）。

use runtime::wire::{
    ClassifyConfigWire, ExplicitEditStateWire, MEM_OP_IS_PINNED, MEM_OP_PIN, MEM_OP_UNPIN,
    OPT_PAGE_SIZE, OPT_SHUANGPIN, OPT_SHUANGPIN_SCHEME, OPT_TRADITIONAL, RuntimeRequest,
    RuntimeResponse,
};
use runtime::{RuntimeHandle, RuntimeHost, taishen_step};

fn call_step(host: &RuntimeHost, req: &RuntimeRequest) -> RuntimeResponse {
    let req_bytes = postcard::to_allocvec(req).expect("encode RuntimeRequest");
    let mut out_ptr: *mut u8 = std::ptr::null_mut();
    let mut out_len: usize = 0;
    let rc = unsafe {
        taishen_step(
            host as *const RuntimeHost as *mut RuntimeHandle,
            req_bytes.as_ptr(),
            req_bytes.len(),
            &mut out_ptr,
            &mut out_len,
        )
    };
    assert_eq!(rc, 0, "taishen_step 返回非零错误码: {rc}");
    assert!(
        !out_ptr.is_null() && out_len > 0,
        "taishen_step 未输出有效帧"
    );
    let slice = unsafe { std::slice::from_raw_parts(out_ptr, out_len) };
    postcard::from_bytes(slice).expect("decode RuntimeResponse")
}

#[test]
fn ffi_step_session_lifecycle_and_edit_state_roundtrip() {
    let host = RuntimeHost::new_without_event_log();

    // 1. 查询词库与构建 ID
    let status = call_step(&host, &RuntimeRequest::DictStatus);
    match status {
        RuntimeResponse::DictStatus { build_id, .. } => {
            assert!(build_id.contains("taishen-runtime-"));
        }
        other => panic!("期望 DictStatus，实际 {other:?}"),
    }

    // 2. 创建两个独立会话验证多会话隔离（SessionMap）
    let sid_a = match call_step(&host, &RuntimeRequest::CreateSession) {
        RuntimeResponse::SessionId(id) => id,
        other => panic!("期望 SessionId，实际 {other:?}"),
    };
    let sid_b = match call_step(&host, &RuntimeRequest::CreateSession) {
        RuntimeResponse::SessionId(id) => id,
        other => panic!("期望 SessionId，实际 {other:?}"),
    };
    assert_ne!(sid_a, sid_b);

    // 会话 A 输入 `zhongguo`，会话 B 保持空
    let mut last_snap = None;
    for ch in "zhongguo".chars() {
        let resp = call_step(
            &host,
            &RuntimeRequest::ProcessKey {
                session_id: sid_a,
                ch: ch as u32,
            },
        );
        match resp {
            RuntimeResponse::Step(reply) => last_snap = Some(reply.snapshot),
            other => panic!("期望 Step，实际 {other:?}"),
        }
    }
    let snap_a = last_snap.unwrap();
    assert_eq!(snap_a.pinyin, "zhongguo");
    assert!(snap_a.page_candidates.iter().any(|c| c.text == "中国"));
    assert!(!snap_a.edit_state_bytes.is_empty());

    let snap_b = match call_step(&host, &RuntimeRequest::GetSnapshot { session_id: sid_b }) {
        RuntimeResponse::Snapshot(s) => s,
        other => panic!("期望 Snapshot，实际 {other:?}"),
    };
    assert!(snap_b.pinyin.is_empty(), "会话 B 不得受会话 A 污染");

    // 3. 切换繁体与每页条数
    let snap_trad = match call_step(
        &host,
        &RuntimeRequest::SetOption {
            session_id: sid_a,
            key: OPT_TRADITIONAL,
            value: 1,
        },
    ) {
        RuntimeResponse::Snapshot(s) => s,
        other => panic!("期望 Snapshot，实际 {other:?}"),
    };
    assert!(snap_trad.page_candidates.iter().any(|c| c.text == "中國"));

    let snap_ps = match call_step(
        &host,
        &RuntimeRequest::SetOption {
            session_id: sid_a,
            key: OPT_PAGE_SIZE,
            value: 3,
        },
    ) {
        RuntimeResponse::Snapshot(s) => s,
        other => panic!("期望 Snapshot，实际 {other:?}"),
    };
    assert_eq!(snap_ps.page_size, 3);
    assert!(snap_ps.page_candidates.len() <= 3);

    // 4. 选中首个候选提交上屏
    let committed = match call_step(
        &host,
        &RuntimeRequest::SelectCandidate {
            session_id: sid_a,
            page_index: 0,
        },
    ) {
        RuntimeResponse::Step(r) => r,
        other => panic!("期望 Step，实际 {other:?}"),
    };
    assert!(committed.committed_text.is_some());
    assert!(committed.snapshot.pinyin.is_empty());

    // 5. Pin / Unpin 往返
    let pinned = match call_step(
        &host,
        &RuntimeRequest::CandidateMemoryOp {
            session_id: sid_a,
            op: MEM_OP_PIN,
            pinyin: String::new(),
            word: "测试置顶词".to_string(),
            page_index: 0,
        },
    ) {
        RuntimeResponse::BoolAndSnapshot { flag, .. } => flag,
        other => panic!("期望 BoolAndSnapshot，实际 {other:?}"),
    };
    assert!(pinned);
    let check_pin = match call_step(
        &host,
        &RuntimeRequest::CandidateMemoryOp {
            session_id: sid_a,
            op: MEM_OP_IS_PINNED,
            pinyin: String::new(),
            word: "测试置顶词".to_string(),
            page_index: 0,
        },
    ) {
        RuntimeResponse::BoolAndSnapshot { flag, .. } => flag,
        other => panic!("期望 BoolAndSnapshot，实际 {other:?}"),
    };
    assert!(check_pin);
    let _ = call_step(
        &host,
        &RuntimeRequest::CandidateMemoryOp {
            session_id: sid_a,
            op: MEM_OP_UNPIN,
            pinyin: String::new(),
            word: "测试置顶词".to_string(),
            page_index: 0,
        },
    );

    // 6. 双拼开关（mspy: vs -> 中）
    let _ = call_step(
        &host,
        &RuntimeRequest::SetOption {
            session_id: sid_b,
            key: OPT_SHUANGPIN_SCHEME,
            value: 0,
        },
    );
    let _ = call_step(
        &host,
        &RuntimeRequest::SetOption {
            session_id: sid_b,
            key: OPT_SHUANGPIN,
            value: 1,
        },
    );
    let _ = call_step(
        &host,
        &RuntimeRequest::ProcessKey {
            session_id: sid_b,
            ch: 'v' as u32,
        },
    );
    let sp_reply = match call_step(
        &host,
        &RuntimeRequest::ProcessKey {
            session_id: sid_b,
            ch: 's' as u32,
        },
    ) {
        RuntimeResponse::Step(r) => r,
        other => panic!("期望 Step，实际 {other:?}"),
    };
    assert!(
        sp_reply
            .snapshot
            .page_candidates
            .iter()
            .any(|c| c.text == "中")
    );

    // 6b. 语音候选注入 + 以词定字 + 全局候选索引 + 编码级置顶（空拼音自动取当前活跃编码键）
    let inj = match call_step(
        &host,
        &RuntimeRequest::VoiceInjectResult {
            session_id: sid_a,
            text: "语音测试结果".to_string(),
        },
    ) {
        RuntimeResponse::BoolAndSnapshot { flag, snapshot } => {
            assert!(flag);
            snapshot
        }
        other => panic!("期望 BoolAndSnapshot，实际 {other:?}"),
    };
    assert_eq!(inj.page_candidates.len(), 1);
    assert_eq!(inj.page_candidates[0].text, "语音测试结果");
    let got_voice = match call_step(
        &host,
        &RuntimeRequest::GetCandidateAt {
            session_id: sid_a,
            global_index: 0,
        },
    ) {
        RuntimeResponse::Text(t) => t,
        other => panic!("期望 Text，实际 {other:?}"),
    };
    assert_eq!(got_voice, "语音测试结果");
    let _ = call_step(&host, &RuntimeRequest::Reset { session_id: sid_a });

    for ch in "zhongguo".chars() {
        let _ = call_step(
            &host,
            &RuntimeRequest::ProcessKey {
                session_id: sid_a,
                ch: ch as u32,
            },
        );
    }
    let taken = match call_step(
        &host,
        &RuntimeRequest::TakeChar {
            session_id: sid_a,
            first: true,
        },
    ) {
        RuntimeResponse::Step(r) => r,
        other => panic!("期望 Step，实际 {other:?}"),
    };
    assert_eq!(taken.committed_text.as_deref(), Some("中"));

    // 7. 销毁会话
    assert_eq!(
        call_step(&host, &RuntimeRequest::DestroySession { session_id: sid_a }),
        RuntimeResponse::Ok
    );
    assert_eq!(
        call_step(&host, &RuntimeRequest::DestroySession { session_id: sid_b }),
        RuntimeResponse::Ok
    );
}

#[test]
fn ffi_step_n12_blocks_non_loopback_voice_urls() {
    let host = RuntimeHost::new_without_event_log();
    for bad_url in [
        "http://192.168.1.5:9080",
        "https://api.example.com/v1/audio",
        "http://127.0.0.1@evil.com:9080",
    ] {
        let resp = call_step(
            &host,
            &RuntimeRequest::VoiceStart {
                server_url: bad_url.to_string(),
                language: "zh".to_string(),
            },
        );
        match resp {
            RuntimeResponse::Error { code, .. } => {
                assert_eq!(code, -12, "N12 拦截应返回错误码 -12: {bad_url}");
            }
            other => panic!("N12 必须拦截 {bad_url}，实际返回 {other:?}"),
        }
    }
}

#[test]
fn ffi_step_classify_graph_and_sync_fallback() {
    let host = RuntimeHost::new_without_event_log();
    let cfg = ClassifyConfigWire {
        key_toggle_ascii_ctrl_space: true,
        key_toggle_ascii_shift: 1,
        key_toggle_fullwidth: 1,
        key_toggle_punct: 1,
        key_toggle_traditional: b'F',
        page_comma_period: false,
        page_minus_equal: true,
        page_brackets: false,
        page_numpad: false,
        pair_punct: true,
        shuangpin: false,
    };

    let graph = match call_step(
        &host,
        &RuntimeRequest::BuildClassifyGraph {
            cfg,
            isa_version: runtime::protocol::ISA_VERSION,
        },
    ) {
        RuntimeResponse::Bytes(b) => b,
        other => panic!("期望 Bytes，实际 {other:?}"),
    };
    assert!(graph.starts_with(b"TSCG"), "classify.bin 必须带 TSCG 魔数");

    let state_bytes = match call_step(
        &host,
        &RuntimeRequest::EncodeExplicitEditState {
            state: ExplicitEditStateWire {
                buffer_utf8: "ni".to_string(),
                cursor: 2,
                page_len: 5,
                ..ExplicitEditStateWire::default()
            },
        },
    ) {
        RuntimeResponse::Bytes(b) => b,
        other => panic!("期望 Bytes，实际 {other:?}"),
    };
    assert!(!state_bytes.is_empty());

    // 在组合态按 'h' (VK 0x48) 必须返回 EatAndStep (verdict=2)
    let sync_res = call_step(
        &host,
        &RuntimeRequest::ClassifySync {
            cfg,
            state_bytes,
            code: 0x48,
            mods: 0,
            caps: 0,
        },
    );
    match sync_res {
        RuntimeResponse::ClassifySync {
            verdict,
            intent_bytes,
        } => {
            assert_eq!(verdict, 2, "组合态字母键必须返回 EatAndStep");
            assert!(!intent_bytes.is_empty());
        }
        other => panic!("期望 ClassifySync，实际 {other:?}"),
    }
}

#[test]
fn ffi_step_protocol_version_handshake() {
    let host = RuntimeHost::new_without_event_log();
    let resp = call_step(&host, &RuntimeRequest::ProtocolVersion);
    assert_eq!(
        resp,
        RuntimeResponse::ProtocolVersion {
            version: protocol::PROTOCOL_VERSION
        }
    );
}

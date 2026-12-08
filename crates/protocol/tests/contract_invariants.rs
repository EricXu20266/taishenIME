use protocol::*;

#[test]
fn n4_edit_state_size_and_encoded_budget() {
    assert!(
        core::mem::size_of::<EditState>() <= 2048,
        "EditState size {} exceeds 2048 bytes",
        core::mem::size_of::<EditState>()
    );

    // 构造满载 EditState（128 字符 buffer + 32 汉字 rolling_cjk + 16 字节 compose_stack）
    let mut full = EditState::default();
    for _ in 0..128 {
        full.buffer.push('中').unwrap();
    }
    for _ in 0..32 {
        full.rolling_cjk.push('国').unwrap();
    }
    for i in 0..16u8 {
        full.compose_stack.push(i).unwrap();
    }
    full.cursor = 128;
    full.mode.set(ModeBits::TRADITIONAL, true);
    full.mode.set(ModeBits::SECURE, false);
    full.special = SpecialMode::Calculator;
    full.semicolon_active = true;
    full.in_compose = true;
    full.page_len = 9;
    full.punct = PunctState {
        double_quote_open: true,
        single_quote_open: false,
        after_digit: true,
    };
    full.page_cursor = 3;
    full.memory_epoch = 42;
    full.view_rev = 99;
    full.last_ts_ms = 1_733_414_400_000;

    let encoded = postcard::to_allocvec(&full).expect("postcard encode EditState");
    assert!(
        encoded.len() <= 2048,
        "Encoded EditState {} bytes exceeds 2048 bytes",
        encoded.len()
    );

    // N4 往返相等（postcard + JSON）
    let decoded: EditState = postcard::from_bytes(&encoded).expect("postcard decode EditState");
    assert_eq!(full, decoded);

    let json = serde_json::to_string(&full).expect("json encode EditState");
    let decoded_json: EditState = serde_json::from_str(&json).expect("json decode EditState");
    assert_eq!(full, decoded_json);
}

#[test]
fn n5_rank_key_total_order() {
    let a = RankKey {
        score: -100,
        len: 2,
        entry_id: 10,
    };
    let b = RankKey {
        score: -100,
        len: 2,
        entry_id: 20,
    };
    let c = RankKey {
        score: -50,
        len: 3,
        entry_id: 99,
    };
    let mut items = [b, a, c];
    items.sort();
    // 分数更高（-50 > -100）排最前；分数相同 len 小优先；再按 entry_id 升序
    assert_eq!(items, [c, a, b]);
}

#[test]
fn contract_snapshot_roundtrip() {
    let event = InputEvent::CandidateOp {
        rev: 7,
        index: 2,
        op: CandidateOpKind::Pin,
    };
    let json = serde_json::to_string(&event).unwrap();
    assert_eq!(json, r#"{"CandidateOp":{"rev":7,"index":2,"op":"Pin"}}"#);
    let back: InputEvent = serde_json::from_str(&json).unwrap();
    assert_eq!(event, back);

    let ctx = ContextSignal {
        app_class: AppClass::Ide,
        field: FieldKind::Normal,
        code_zone: true,
        secure: true,
    };
    let ctx_json = serde_json::to_string(&ctx).unwrap();
    assert_eq!(
        ctx_json,
        r#"{"app_class":"Ide","field":"Normal","code_zone":true,"secure":true}"#
    );

    // KeyIntent::PunctPair 零堆分配栈编码（postcard varint 判别值 = 23）与 JSON 往返
    let pair = KeyIntent::PunctPair {
        open: '（',
        close: '）',
        caret_delta: -1,
    };
    let mut stack_buf = [0u8; 32];
    let encoded = postcard::to_slice(&pair, &mut stack_buf).expect("postcard encode PunctPair");
    assert_eq!(encoded[0], 23, "PunctPair 判别值必须追加在末尾 = 23");
    assert!(encoded.len() <= 16);
    let decoded: KeyIntent = postcard::from_bytes(encoded).expect("postcard decode PunctPair");
    assert_eq!(decoded, pair);

    let pair_json = serde_json::to_string(&pair).unwrap();
    let pair_back: KeyIntent = serde_json::from_str(&pair_json).unwrap();
    assert_eq!(pair_back, pair);

    let dash = KeyIntent::PunctPair {
        open: '—',
        close: '—',
        caret_delta: 0,
    };
    let dash_enc = postcard::to_slice(&dash, &mut stack_buf).expect("postcard encode dash");
    assert_eq!(dash_enc[0], 23);
    assert_eq!(postcard::from_bytes::<KeyIntent>(dash_enc).unwrap(), dash);
}

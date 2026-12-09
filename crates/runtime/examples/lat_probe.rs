//! 每键延迟探针：基于 `runtime::RuntimeHost` + `core::step` 实测单键延迟（S1-6 延迟基线门禁）。
//!
//! 用法: `cargo run --release -p runtime --example lat_probe`

use std::path::Path;
use std::time::Instant;

use runtime::RuntimeHost;

fn main() {
    let dict = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("resources/system_dict.db");
    let host = RuntimeHost::new_without_event_log();
    host.store().init_blocking(Some(dict.as_path()));

    // 预热：排除首查建页开销
    for input in ["nihao", "shurushi"] {
        let sid = host.create_session();
        for ch in input.chars() {
            host.process_key(sid, ch);
        }
        host.destroy_session(sid);
    }

    let inputs = [
        "nihao",          // 2 音节，精确命中
        "keyima",         // 3 音节
        "shurushi",       // 3 音节，无精确命中
        "womenyiqi",      // 4 音节
        "yigezuci",       // 4 音节
        "jintiantianqi",  // 5 音节
        "zhongguorenmin", // 5 音节
    ];
    for input in inputs {
        for limit in [5u8, 9] {
            let sid = host.create_session();
            host.apply_session_config(sid, |_, opts, _| {
                opts.page_size = limit;
            });
            let mut per_key_us: Vec<u128> = Vec::new();
            let t0 = Instant::now();
            for ch in input.chars() {
                let k0 = Instant::now();
                host.process_key(sid, ch);
                per_key_us.push(k0.elapsed().as_micros());
            }
            host.destroy_session(sid);
            println!(
                "{input:>18} limit={limit} total={:>7}us peak={:>6}us keys={:?}",
                t0.elapsed().as_micros(),
                per_key_us.iter().copied().max().unwrap_or(0),
                per_key_us
            );
        }
    }
}

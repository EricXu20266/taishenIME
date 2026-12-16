# `crates/interp` S0.5-2 实施审计

> **审计对象**：`feature/omniplatform-p0-s0-s05` 上 `1ae02f3..366b298` 五个提交（TSCG 解析、DAG 求值、C FFI、fuzz target、状态回填）
> **审计方式**：主会话独立复跑门禁 + 读代码 + 与开发会话自述交叉比对
> **结论**：主体达标，可进 S0.5-3；交付时 3 项 P1 中 2 项已修、1 项待办
> **初版日期**：2026-12-06

---

## 一、主会话实跑的门禁

| 检查 | 结果 |
|---|---|
| `cargo test -p interp` | 19 个单测 + 1 个 `zero_alloc` 集成测试全过 |
| `cargo clippy -p interp -- -D warnings` | exit 0 |
| `cargo build -p interp --release --target x86_64-pc-windows-msvc` | exit 0，`interp.lib` 12,525,118 B |
| `cargo build -p interp --release --target i686-pc-windows-msvc` | exit 0，`interp.lib` 13,029,272 B |
| `--features standalone-nostd` + `-C panic=abort`（x64 / i686） | 均 exit 0，6.5 MB / 6.8 MB |
| `cargo fmt --all --check` / `cargo build --workspace --release` / `check-structure.ps1` | 全绿 |
| `cargo +nightly fuzz run load_and_key -- -max_total_time=30` | **未能复现**：本机缺 ASan runtime DLL（`0xc0000135 STATUS_DLL_NOT_FOUND`），目标二进制可编译可启动 |

CI 侧（run `47625349841`，28m24s）：`Rust clippy`、`interp standalone no_std build`、`Architecture boundary check`、`Exam baseline gate`、`Corpus inversion gate` 全部 success。

---

## 二、做对的部分

1. **`load()` 校验严密**：全程 `bytes.get(..)?` 而非索引（不 panic），`checked_mul/checked_add`；段边界 + 两两不重叠 + `start < HEADER_SIZE` 拒绝；DAG 回跳/自环/4096 上限；opcode、`var_id`、intent 白名单；Mealy 字符串池 UTF-8 边界。测试覆盖 4097 节点、bad utf8、段重叠等边角。
2. **零分配有实证**：`tests/zero_alloc.rs` 注入 `GlobalAlloc` + `thread_local` 计数，真能捕获分配；`eval.rs` 内零 `Vec/String/Box`。
3. **FFI fail-closed**：空指针、长度越界、`isize::MAX`、postcard 解码失败一律返回 `0 (Pass)`。
4. **主动上报契缺口，未擅自扩 ISA**：发现 `KeyIntent` 只有 `Char(char)`、缺 `Shift`/`Tab`/`Ctrl+Shift+数字` 变体、§4.1 缺 `free`——这是正确的处置方式。
5. **体积口径诚实**：未谎报 ≤100KB，给出 standalone + MSVC `/OPT:REF` 测试 DLL 实测增量 x64 +19.5 KB / x86 +17.5 KB，并说明裸 `.lib` 必然 6 MB+（空 no_std crate 也 3 MB）。

---

## 三、P1 项与处置状态

### P1-1 `taishen_interp_load` 无释放入口（**未修**）

`ffi.rs` 每次成功都 `Box::into_raw(Box::new(graph))`，没有对应释放。S0.5-5 里 server 每次设置变更重推图都会累积一份。

处置：§4.1 只定义 3 个入口，补 `free` 需契约评审；更简单的做法是只 load 一次、由 server 持有唯一实例。**S0.5-5 前必须解决。**

### P1-2 standalone-nostd 构建不在 CI（**已修** `1b1fe15`）

`cargo build --workspace` 只建桥接 std 的默认模式，真正链进 DLL 的 standalone 模式此前无任何 CI 覆盖。已新增独立步骤，`RUSTFLAGS='-C panic=abort'` 下构建双 target。

### P1-3 默认 staticlib 含 std，缺机器门禁（**已修** `595aac3`）

新增两道门禁：

- CI `interp standalone lib purity gate`：扫 x64/i686 的 `interp.lib`，含 `3std` 符号即判红。实测判据有效——默认模式 `has_std=True`，standalone `has_std=False`。
- `tools/check_structure.py` 的 `check_interp_standalone_gate()`：`extern crate std` 必须位于 `cfg(not(feature = "standalone-nostd"))` 之下。

### P1-2 的连带缺陷（开发会话发现，**已修** `595aac3`）

CI 里 `$env:RUSTFLAGS = '-C panic=abort'` 会整体覆盖 `.cargo/config.toml` 的 `[target.*].rustflags`，丢掉 `+crt-static`，产物退化为动态 CRT、与 DLL 侧 `/MT` 不匹配（与 2026-11-17 QQ 崩溃同类风险）。已改为 `'-C panic=abort -C target-feature=+crt-static'`。

---

## 四、P2 项

1. **fuzz 环境未沉淀**：缺 ASan runtime DLL 时无任何提示，本机无法复现开发会话的 60s 冒烟结果。应补 `fuzz/README.md` 写明 PATH 配置与 nightly 前置。
2. **`fuzz/corpus` 被 gitignore**：语料不积累，至少入库种子语料做回归。
3. **`sha256.rs` 手写 213 行**：有 NIST 向量测试，长期建议换 `sha2`（no_std 可用），减少自维护密码学代码。
4. **夜间 1h fuzz 未接入**：当前只有 60s 冒烟（开发会话自述 304,983 次执行零 crash，主会话未能复现）。

---

## 五、契约与规格缺口（开发会话上报，主会话采信但标注为待评审）

- `protocol::KeyIntent` 仅有 `Char(char)`，无法表达 `punct_fst.toml` 的双字符配对符（`caret_delta = -1`）与 `——`/`……`；当前 `EXEC_MEALY` 对多字符/非零偏移返回 `(EatAndStep, None)` 以避免静默截断。
- `classify.toml` 的 `Shift` 轻触、`Tab`、`Ctrl+Shift+1..9` 序号删词缺专用变体。
- §4.1 缺 `taishen_interp_free`。
- `ISA-v1.md` 待补 `KeymapEntry` 12B 布局、`KeyIntent` u32 线编码、SHA-256 截断 128 位哈希算法说明。

以上均需 contract 泳道单独提交并升契约版本，不得在 S0.5-3 顺手扩改。

---

## 六、复现命令

```powershell
cargo test -p interp
cargo clippy -p interp -- -D warnings
cargo build -p interp --release --target x86_64-pc-windows-msvc
cargo build -p interp --release --target i686-pc-windows-msvc

# standalone（必须带 crt-static，RUSTFLAGS 会覆盖 .cargo/config.toml）
$env:RUSTFLAGS = '-C panic=abort -C target-feature=+crt-static'
cargo build -p interp --release --features standalone-nostd --target x86_64-pc-windows-msvc
cargo build -p interp --release --features standalone-nostd --target i686-pc-windows-msvc
$env:RUSTFLAGS = $null

# 产物纯净度（判据：默认模式 True，standalone False）
$b = [System.IO.File]::ReadAllBytes('target\x86_64-pc-windows-msvc\release\interp.lib')
[System.Text.Encoding]::Latin1.GetString($b).Contains('3std')
```

---

## 七、下一步

S0.5-3（`classify_ref` + `compiler classify` + α 空间穷举翻译验证）可以开工。开工前须知：

1. P1-1 未修，穷举验证里不要在同一进程反复 `load` 图几万次。
2. 本地构建 standalone 必须手动带 `+crt-static`，否则与 CI 产物不同形态。
3. 遇到 `KeyIntent` 表达不了的规则，按现约定返回 `(EatAndStep, None)`，把差异记入报告，不扩契约。

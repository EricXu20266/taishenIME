# S6-1 独立审计复核（2026-12-09）

> 审计对象：`21e30cd`（D1 生成头）、`bf6d7ee`（D2 C++ 切换）、`3572144`（D3 握手与未知 tag）三个提交。
> 审计方式：只读静态核对 + 独立重跑全部门禁 + 篡改反证。**所有数字为本轮实测**。
> 对照基线：S2 完成态（workspace 164 tests、exam 291/296、确定性 `f5abd6b070e8b316`、x64 CTest 15/15、x86 2/2）。

---

## 一、判定

**S6-1 达成，且实现强于任务要求。** 判别值从手写完全转为生成，篡改门禁经验证有效；协议版本握手做了 IPC 与 wire 双层，未知 tag 从静默丢键改为显式失败。

一处操作教训（不是代码问题）：Windows 构建前必须先 `cargo build -p runtime`，否则 CMake 的时间戳防呆会拦截。

---

## 二、实测门禁

| 门禁 | S2 基线 | 本轮实测 | 判定 |
|---|---|---|---|
| `cargo test --workspace --release` | 164 passed | **171 passed / 0 failed / 26 套件** | PASS（+7） |
| `xtask codegen --check` | PASS | **PASS** | PASS |
| **篡改反证** | — | **改 `kReqShutdown` 1→5 → `[DRIFT]` 报错、exit=1，恢复后 PASS** | **机制有效** |
| `check_structure.py` | PASS | **PASS**：`Req 49 项、Resp 16 项，codegen --check 通过，C++ 零手写判别值` | PASS |
| `exam` | 291/296 | **291/296，5 条明细逐字相同** | PASS |
| 确定性 5 进程 | `f5abd6b070e8b316` | **5/5 `f5abd6b070e8b316`** | PASS |
| `fmt` / `clippy --workspace --all-targets` | 0 / 0 | **0 / 0** | PASS |
| `i686` check | 通过 | **通过** | PASS |
| Windows x64 clean 构建 | 成功 | **成功** | PASS |
| Windows x64 CTest | 15/15 | **15/15**（含 `test_punctuation`、`test_render_ipc`） | PASS |
| Windows x86 CTest | 2/2 | **2/2** | PASS |

---

## 三、交付物核对

### D1 · 生成头

| 项 | 实测 |
|---|---|
| 产物 | `generated_wire_tags.h`（2,961 B）、`generated_key_intent_tags.h`（1,232 B），均带 `@generated ... DO NOT EDIT` |
| 完整性 | **`kReq*` 49 个、`kResp*` 16 个**（原 48/15 + 各新增 1），不是「只生成 C++ 用到的子集」 |
| 追加位置 | `kReqProtocolVersion = 48`、`kRespProtocolVersion = 15` —— **追加在末尾**，已有变体序未动 |
| KeyIntent | `kKeyIntentCount = 24`（`Char`=0 … `PunctPair`=23），供「已知其他意图 vs 未知新 tag」判定 |
| 版本常量 | `kProtocolVersion = 2` 已进头 |

### D2 · C++ 零手写判别值

- `runtime_bridge.cpp`：原 16–74 行手写块已删，改 `#include "generated_wire_tags.h"`，全部引用改为 `taishen::wire::k*`
- `interp_host.h`：手写的 `kKeyIntentTagChar` / `kKeyIntentTagPunctPair` 已删，改 include 生成头
- 消费生成头的文件：`render_ipc.h`、`ipc_render_client.cpp`、`runtime_bridge.cpp`、`taishen_server.cpp`、`test_punctuation.cpp`（范围比要求更广，合理——IPC 协议版本同样需要单一真源）
- `CMakeLists.txt:106-107`：两个新头已加入 `CMAKE_CONFIGURE_DEPENDS`，与 `generated_settings_keys.h` 同等处理
- `check_structure.py`：**升级而非删除**——保留 `// N:` 交叉校验（抓注释与实际序不符），新增「生成头存在 + `@generated` 标记」，并调用 `codegen --check` 作为唯一真源比对

### D3 · 握手与未知 tag

**握手是双层，强于要求**：

| 层 | 位置 | 行为 |
|---|---|---|
| IPC PING/PONG | `render_ipc.h:377/441`、`ipc_render_client.cpp:417`、`:455` | 版本不匹配 → `m_protocolMismatch=true` + 限流日志（带双方版本号）+ `return false` |
| wire 层 | `runtime_bridge.cpp:222` 发 `kReqProtocolVersion`、`:231` 校验响应 | 同上，作为 IPC 之外的第二道 |

限流设计到位：`kMismatchLogIntervalMs` 控制日志频率，`m_mismatchRetryAfter` 提供重试，避免版本不匹配时刷日志或永久死锁。

**未知 tag 显式失败**：

```cpp
if (tag < keyintent::kKeyIntentCount) {
    out.kind = Kind::Other;   // 已知控制意图，正常分支
    return true;
}
// 未知 KeyIntent tag：显式失败并保留 variant，避免故障被静默吞掉
out.kind = Kind::None;
return false;
```

S2 审计里那条 P2（旧 DLL 遇 tag 23 静默丢键）已被这一改动覆盖：现在会返回 false，调用方记日志，故障可见。

**新增测试 4 条**（超出要求的 2 条）：`generated_wire_header_matches_runtime_enum_variant_counts`（生成头条目数 == 枚举变体数，防脱节）、`protocol_version_request_returns_schema_version_and_appended_tags`、`ffi_step_protocol_version_handshake`、`test_render_ipc` 的握手用例。

---

## 四、发现

### 1. 生成头覆盖全变体，但「C++ 是否使用新变体」仍需人工判断（固有局限，P3）

生成头现在包含全部 49/16 个变体，所以 Rust 新增变体时头会跟着更新——但 C++ 侧不会自动处理新变体，只会「知道它存在」。真正的语义对齐仍需人改 C++。

这比手工同步好得多（至少不会静默错位），但不要误以为「生成了就自动对齐」。建议在 `wire.rs` 加变体时同步看 `runtime_bridge.cpp` 是否有对应分支。

### 2. Windows 构建顺序（操作教训，非代码问题）

首轮构建失败于 `CMake Error at CMakeLists.txt:72: Rust runtime 静态库早于源码 wire.rs`。这是 CMake 防呆**正确工作**——S6-1 改了 `wire.rs` 但没重建 `runtime.lib`。

标准顺序应固化：**改任何 `crates/**` 源码后，先 `cargo build --release -p runtime`，再 `nmake`**。`package.ps1` 已内置顺序，但手工构建容易漏。

### 3. `check_structure.py` 现在会调用 `cargo run`（性能影响，P3）

新门禁在 `check_structure.py` 内部执行 `cargo run -q -p xtask -- codegen --check`，意味着这个静态检查脚本从「纯文件扫描」变成「会触发编译」。首次运行（无缓存）会慢几十秒。

不阻塞，但要知道：CI 上 `Architecture boundary check` 步骤的耗时可能略增。

---

## 五、未验证项

| 项 | 原因 |
|---|---|
| 远端 CI | 本轮改动未 push |
| 握手在真实版本错配下的行为 | 需要构造「旧 DLL + 新 server」组合实测，成本高；当前凭代码路径判断 |
| 实机手感 | S6-1 不改标点行为，理论上无手感变化；未部署 |

---

## 六、复现命令

```powershell
# 生成物一致性 + 篡改反证（手工改一个数再跑，应报 [DRIFT]）
cargo run -q -p xtask -- codegen --check
python tools/check_structure.py

cargo test --workspace --release -- --test-threads=1
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo check -p runtime --target i686-pc-windows-msvc

.\target\release\examples\exam.exe --cases tools/eval/exam-cases.tsv
python tools/baseline/collect_baseline.py --determinism-only --determinism-runs 5 --out tmp/det

# Windows：必须先重建 Rust 静态库，否则 CMake 时间戳防呆会拦
cargo build --release -p runtime
call "...\vcvars64.bat" && cd platform\windows\build && nmake clean && nmake
ctest --test-dir platform/windows/build -C Release --output-on-failure -E test_settings_dialog
```

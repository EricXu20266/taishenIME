# 泰深输入法基线报告 v0.2.4

- 采集时间：2026-12-06 14:08:00
- commit：`4b56a53`（工作区无未提交改动）
- 词库版本：`2026.12.03.1`

## 1. 构建产物与依赖（V4 打薄基准）

| 产物 | 体积 | SHA256(16) | 依赖命中 |
|---|---:|---|---|
| `platform/windows/out/taishen_ime.dll` | 0.74 MB | `f110927accea63a7` | 无 |
| `platform/windows/out/taishen_ime_x86.dll` | 0.63 MB | `8f15ec96f928bf37` | 无 |
| `platform/windows/out/taishen_server.exe` | 5.5 MB | `ddac17b068dd09b5` | d2d1.dll, DWrite.dll, ws2_32.dll |
| `target/release/taishen_engine.dll` | 4.7 MB | `a9ea090aa256160c` | ws2_32.dll |

## 2. V4 收口状态

- 普通宿主渲染默认：bool use_server_render = true;
- 普通宿主引擎默认：bool use_server_engine = true;
- IPC 协议版本：constexpr uint32_t kMinSupportedIpcVersion = 2;; constexpr uint32_t kRenderIpcVersion = 3;
- ime.dll 仍链接引擎静态库：否
- ime.dll 仍链接 d2d1/dwrite：0 处

## 3. 代码规模

| 口径 | 文件数 | 行数 |
|---|---:|---:|
| engine/src (*.rs) | 32 | 51995 |
| engine/** (*.rs，含 examples/tests) | 144 | 104761 |
| platform/windows/src (cpp+h) | 62 | 24693 |
| platform/windows/** (cpp+h，含 test) | 126 | 39646 |

Rust 单元测试函数：**493**

## 4. 词库

| 文件 | 体积 | 词条 |
|---|---:|---|
| `system_dict.db` | 32.56 MB | system_dict=371902, system_dict_trad=18669 |
| `domains.db` | 25.62 MB | domain_words=176620, domain_words_trad=19872 |
| `common.db` | 0.07 MB | common_words=2730 |
| `bigram.db` | 23.42 MB | context_prior=385992 |
| `system_dict.db.bin` | 74256048 B | （预编译索引） |
| `bigram.db.bin` | 4751352 B | （预编译索引） |

## 5. 考试成绩

| 分级 | 通过 | 占比 |
|---|---:|---:|
| L1 | 101/101 | 100.0% |
| L2 | 60/60 | 100.0% |
| L3 | 12/14 | 85.7% |
| L4 | 70/72 | 97.2% |
| L5 | 59/60 | 98.3% |
| **总计** | **291/296** | **98.3%** |

已知缺陷组：11/11（100.0%）

exam 退出码：1（0=全通过，1=有 FAIL）

## 6. 性能与内存

| 输入 | limit | 总耗时(us) | 单键峰值(us) |
|---|---:|---:|---:|
| `nihao` | 5 | 4869 | 1639 |
| `nihao` | 9 | 4478 | 1399 |
| `keyima` | 5 | 10458 | 4117 |
| `keyima` | 9 | 6461 | 1573 |
| `shurushi` | 5 | 13643 | 2837 |
| `shurushi` | 9 | 14541 | 3093 |
| `womenyiqi` | 5 | 20134 | 4931 |
| `womenyiqi` | 9 | 12462 | 3007 |
| `yigezuci` | 5 | 17809 | 3991 |
| `yigezuci` | 9 | 12828 | 2513 |
| `jintiantianqi` | 5 | 35141 | 5068 |
| `jintiantianqi` | 9 | 28634 | 4878 |
| `zhongguorenmin` | 5 | 42710 | 8086 |
| `zhongguorenmin` | 9 | 33731 | 4575 |

峰值私有内存：**19.91 MB**，峰值工作集 62.41 MB

## 7. 确定性

两次独立进程候选输出哈希：`7ed2e74cb5750c53` / `7ed2e74cb5750c53` → **一致**

## 9. 未覆盖项（本基线不采集，需人工/另跑）

- CTest 平台层测试（需先构建 `platform/windows/build` 的 `test_*` 目标）
- 端到端 TSF→IPC→引擎→D2D 延迟（需活体宿主 + QPC 埋点）
- 真实用户词库回归（`exam --user-db`，仅人工入口）
- 多宿主兼容矩阵（Edge/VS Code/Office/微信/IMM32 游戏）

## 10. 复测方法

```
cargo build --release --examples --manifest-path engine/Cargo.toml
python tools/baseline/collect_baseline.py --out docs/baseline/v<新版本>
```

对比方式：`python tools/baseline/collect_baseline.py --diff <旧 baseline.json>`
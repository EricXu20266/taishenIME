# v1.3 复核：ARCHITECTURE-OMNIPLATFORM.md

> **复核对象**：`docs/ARCHITECTURE-OMNIPLATFORM.md` v1.3（851 行）
> **依据**：评审三、`engine/src/neural_lm.rs`、`engine/src/**/*.rs`、`platform/windows/src/tsf_contracts.h`
> **日期**：2026-12-06

---

## 一、结论

**评审三指出的六个缺陷（F1–F6），v1.3 都准确吸收了；但新增的设计只是贴在文档上，没有融入原有正文。**

- 新内容集中在 §3.4、§3.6.1、§9、§10。§2（结构）、§4.1（FFI）、§6（验证）、§7（发布）基本还是 v1.2 的原文，所以**同一份文档里同时存在两套架构**：§2.3 写的是“DLL 本地调 `core::classify`”，§3.4 写的是“DLL 只放解释器”。
- 引入 D2（解释器）和 D3（投机执行）之后出现了**四个新的致命问题**，v1.3 没有处理（P0-1、P0-2、P0-4）。
- F5 的修法不彻底：仓库里现成的代码就能证明“出口处量化”消除不了跨平台分歧（P0-3）。

做得好的部分：§10 的验证清单要求每一项都写明判据和降级分支，并且规定“不允许结果不理想但先上”。这是 v1.3 最有价值的新增。但其中三项验证的设计本身和“纯本地”前提冲突（P1-6、P1-7、P1-9）。

| 级别 | 数量 | 含义 |
|---|---|---|
| P0 | 4 | 照写落地会出现语义错误 |
| P1 | 10 | 自相矛盾，或验证方法不成立 |
| P2 | 8 | 措辞和遗留问题 |

---

## 二、P0：照写落地会出现语义错误

### P0-1 · 屏幕上的第 3 个候选，和按 3 选中的，可能不是同一个词

**问题链**：

1. `EditState`（§3.8）里没有当前候选列表。按 `SelectDigit(3)` 时，`step` 必须用 `(buffer, MemoryView)` **重新算一遍**候选，再取第 3 个。
2. `MemoryDelta` 是“由 runtime 后台异步”应用的（§3.5）。
3. 所以在候选显示和用户按下 3 之间，只要后台刚好应用了一条 delta（例如上一次上屏学到的词），重新算出的列表就会变，**用户选中的词和看到的不一样**。
4. `CandidateOp { index: usize }` 不带 revision，鼠标点击过期的候选窗时会遇到同样的问题。

这同时也是一个**确定性漏洞**：`step` 看到的是哪个版本的 memory，取决于后台线程的执行时机。A1 在真实使用中做不到；N6 虽然能通过 `Provenance` 事后复现，但不同次运行的结果本身就不同。

**修正**：

```diff
 pub struct EditState {
     ...
+    pub memory_epoch: u64,                     // 一次组合期间钉住 memory 版本
+    pub view_rev: u64,                         // 当前展示的 PresentationModel.revision
 }
 pub enum InputEvent {
-    CandidateOp { index: usize, op: CandidateOpKind },
+    CandidateOp { rev: u64, index: u16, op: CandidateOpKind }, // rev 不匹配 → 丢弃
 }
```

再加一条规则：**`MemoryDelta` 先同步应用到内存中的叠加层（微秒级），只有写盘是异步的；新的 epoch 只在组合边界（上屏、取消、失焦）生效。** 这样 memory 版本由事件序列唯一决定，不依赖线程调度。

### P0-2 · DLL 消费了投机帧，server 却不知道，两边状态分叉

§3.6.1 让 `StepOutput.speculative` 推给 DLL，命中时“完全不走 IPC”。但 v1.3 没说明之后会怎样：

- **server 的 SessionMap 没有前进**。下一次 IPC 时，server 还停在旧状态上，DLL 已经在新状态上了。
- **server 自己也会改变状态**：`Schedule`/`Tick` 触发的状态变化，会让 DLL 缓存的帧悄悄失效。
- **Windows 的候选窗由 `taishen_server.exe` 绘制**，所以命中后候选窗仍需更新，“零 IPC”只对 `HostTransaction` 成立。
- 投机帧里的 `memory: Vec<MemoryDelta>` 如果在 DLL 端被消费，这些 delta 怎么送回 server，也没有说明。

**修正**：

```rust
pub struct SpecFrame {                 // 独立类型，不再递归嵌套 StepOutput
    pub base_hash: u64,                // 适用于哪个状态
    pub epoch: u32,                    // server 端任何状态变化都会递增
    pub intent: KeyIntent,
    pub host_tx: Option<HostTransaction>,
    pub next_state: EditState,
}
```

- DLL 命中后，在同一个回调里执行 `host_tx`，然后**单向异步**发出 `Consumed { base_hash, intent }`。server 直接采用预算好的结果（不重新计算），在自己这边应用 memory delta 并刷新渲染。
- server 端发生任何状态变化（Tick、Focus、设置变更）都会递增 `epoch`，`epoch` 不一致的缓存整体作废。
- 新增不变量：**`Key` 事件的 `step` 结果不依赖时间**，时间只能通过 `Tick` 事件进入。否则预先算好的帧在实际使用时可能已经过期。

### P0-3 · “出口处量化”消除不了浮点分歧，现有代码就是反例

`engine/src/neural_lm.rs:11` 写着：*“ARM64 uses NEON for FP16 and grouped INT8 projections. Scalar kernels cover other targets”*；`:271-280` 在运行时按 `target_arch` 选择 NEON 或标量 kernel。

- 不同 kernel 的 FP16 累加顺序不同，得到的浮点值本来就不同。量化只是把分歧挪到量化边界上：恰好落在边界附近的值，在 ARM 和 x86 上会被舍入到不同的整数。**出现概率降低了，但没有消除。**
- 而且这是 `core` 里的 `#[cfg(target_arch)]`，直接违反 §2.3“`core` 不允许平台分支”。

另外两个相关的问题：

- `engine/src/` 里有 **291 处 `HashMap/HashSet`**。std 的 `RandomState` 每个进程用不同的随机种子，如果召回结果按哈希表迭代顺序收集，分数相同的候选每次运行的顺序都可能不同。
- 有 10 处 `sort_by(partial_cmp)`，排序遇到 NaN 时行为不确定。

**修正**：

1. 神经重排单独放进 `rescore` crate（允许架构分支），但**必须是纯整数推理**：INT8×INT8 用 i32 累加。整数加法满足结合律，NEON 和标量 kernel 可以做到逐位相同。FP16 路径要么移除，要么只用于不参与排序的场合。
2. 跨 kernel 的逐位一致性测试作为门禁。
3. `core` 禁止使用 `RandomState`，排序必须有完整的确定性决胜键：`(LogProb, 词长, 词条 ID)`。
4. N5 改为：“排序空间只有整数，且平分时有确定的决胜顺序。”

### P0-4 · 解释器执行的“图”是什么没有定义，而且每个宿主进程都要加载一份

- D2 已经采纳（S0.5），D1（整图 WFST）却还在 V1 待验证中。那 S0.5 的“`compiler` 产出第一版图”**到底是什么图**？
- 如果是 D1 的完整解码图（V1 估计可达百 MB），每个加载了输入法的宿主进程都要映射一份；AppContainer 宿主还不能从任意路径读文件，只能通过管道接收。这条路走不通。
- **顺序也不成立**：S0.5 要产出图，但标点 FST 在 S2 才落地。

**修正**：分成两张图，职责不同。

| 图 | 内容 | 规模 | 所在位置 | 是否依赖 D1 |
|---|---|---|---|---|
| `classify.bin` | `K ∘ P ∘ 模式状态机`（不含词库），由 keymap、`punct_fst` 和设置编译而成 | KB 级 | 由 server 通过管道推给每个宿主 DLL | 否 |
| `decode.bin` | 完整解码图 | 待 V1 测量 | 只在 server 端 mmap | 是 |

S0.5 只需要交付 `classify.bin`。第一版只包含“模式 + buffer 是否为空”就够了；S2 再把标点规则加进同一张图，**DLL 一行都不用改**。这本身就是 D2 成立的第一次实证。

---

## 三、P1：自相矛盾，或验证方法不成立

### P1-1 · §2 仍是 v1.2 的结构
- §2.1 的 L3 仍然列出 `fsm（classify/step）`；§2.2 仍写“六件套”，没有 `interp`、`compiler`；§2.3 的 Facade 第 1 条仍是“本地 `core::classify`”。
- 依赖表缺少两行：`interp`（`no_std`，只依赖 `protocol`，禁止依赖 `core`、`dict`）和 `compiler`（离线工具，可以依赖一切，但不得进入任何运行时产物）。
- C4“`core` 只暴露 `classify` 与 `step`”也要更新：`classify` 的运行期实现已经在 `interp` 里，`core::classify` 降为**参考实现**。

### P1-2 · §4.1 的 FFI 签名没跟着改
`taishen_classify(state, event)` 没有 graph 参数，和 §3.4 的签名对不上。另外 §4 表里写 `ffi.rs` 2,705 行，评审二实测是 2,872 行。

### P1-3 · N7 证明的不是现在最大的风险
D2 之后，真正可能出错的是 **`interp(compile(spec)) ≠ core::classify`**，也就是编译器写错了，而不是 `classify ≠ step.verdict`。

- `classify` 经过状态抽象（模式位 × buffer 是否为空 × 标点子状态 × KeyIntent）后是**有限的**。每次构建时可以直接**穷举验证一致性**（translation validation），不需要 Kani，几秒就能跑完。
- Kani 的用途改为证明两件事：① `step` 的 verdict **与词库无关**（用非确定性的词库桩，对任意词库都成立），这正是“classify 不查词库”这个前提本身；② 解释器执行任意合法图都不会 panic，并且一定终止。

### P1-4 · N8 和在线学词互相冲突
N8 要求“任何权重或图的升级都经过反事实门禁”。可是 `MemoryDelta::PinWord`/`LearnWord` 也会改变排序。用户 pin 一个词，不应该等 5 分钟回放之后才生效。
**修正**：N8 的范围限定为慢脑产出的权重补丁、词库和图的升级；用户的显式操作和在线学词不受门禁约束。

同理，V3 的判据“手动调整失败率 ≤ 1%”不应该是指标，而应该是**不变量**：**D7 的锁定在任何情况下都不能覆盖用户显式的 pin/demote**，失败率按设计就是 0。

### P1-5 · D5 的事件日志缺少隐私边界
D5 要求“记录每一次输入”，v1.3 写入了 N8，但没写哪些内容不能记录：
- **密码框、PIN 框不记录、不学习、不做投机计算。** Windows 侧已经有判据（`tsf_contracts.h:25` 的 `IsAsciiRequiredInputScope`），但它目前只负责切换成英文。应当把 `ContextSignal.secure: bool` 写进契约，同时约束 runtime 的日志、学习和投机三条路径。
- 静态加密、保留期限（例如 30 天滚动删除）、用户可见的一键清除。
- iOS：日志必须放在 App Group 共享容器里，否则容器 App 读不到（见 P1-9）。

### P1-6 · V3 的实验设计违反“纯本地”
V3 要求“锁定组 / 对照组”和“收集两周反馈”，这需要多个用户的数据**回传**，和“任何形式的网络回传都不做”直接冲突。
**修正**：改成**单用户本机内的交替对照**（按天或按会话交替开关锁定），只用本地指标计算 KSPC 和遗憾率，结果只展示给用户本人。产品负责人自己的机器作为第一批样本；需要汇总时，由用户主动导出文件。

### P1-7 · V2 测错了平台
§2.2 写明移动端“进程内直调，不单独起进程”，**移动端本来就没有 IPC 可以省**。D3 的主要收益在 Windows（跨进程往返、AppContainer）。V2 却在 Android/iOS 真机上测“平均 IPC 次数”。
**修正**：
- V2a（Windows，主测）：比较 AppContainer 宿主和普通宿主中 TSF 回调的耗时 P99、命中率、`Consumed` 消息的积压情况。
- V2b（移动端）：默认关闭，只有当进程内 `step` 的 P99 超出预算时才测。
- iOS/Android 无法设置 `TAISHEN_SPECULATIVE` 环境变量，改用调试设置项。

### P1-8 · V1 缺少质量判据
V1 只测图的大小、解码耗时和内存。一个更快但排序更差的 WFST 也能通过。**必须加上**：exam 基线不退化，语料反演（D6）的 Top-1 字准确率不低于现有管线。另外，“37 万词 + 27 阶段特征的图”这个说法本身有误：特征进不了静态图，它们属于第二遍重排。

### P1-9 · V5 在 iOS 上的运行位置不对
iOS 的键盘扩展不能执行后台任务。反事实回放只能在**容器 App** 里通过 `BGProcessingTask`（充电加空闲时）运行，日志放在 App Group 里。这时的内存预算是容器 App 的，不是扩展的 30MB。判据要据此重写。

### P1-10 · D6 和 D8 采纳了，但没有进入验证管线
§6.2 仍然只有三层（属性测试、`no_std`、exam），§7 的打包校验链也没变。应补上：classify 图的穷举一致性（P1-3）、跨 kernel 逐位一致性（P0-3）、语料反演差分（D6）、Kani（D8）。

---

## 四、P2：措辞和遗留问题

| # | 位置 | 问题 | 建议 |
|---|---|---|---|
| 1 | §3.6.1 `Provenance` | memory 有数 MB，每一步都对整份内容求哈希不现实 | 改为哈希链 `H(n+1) = H(H(n) ‖ delta)`；建议用 128 位 |
| 2 | §3.6.1 `speculative` | 类型递归（`StepOutput` 里套 `StepOutput`），并且只按 `KeyIntent` 寻址 | 换成 P0-2 的 `SpecFrame` |
| 3 | §3.8 `EditState` | 缺少输入模式位（中英、全半角、繁简、标点）和 Vim 应用标志，而 classify 依赖这些 | 补上；同时补上 P0-1 的 epoch 和 rev |
| 4 | §3.8 | 注释写“16 字滚动上文”，容量却是 32 | 统一 |
| 5 | §3.4 | 签名里去掉了 `&Config`，配置从哪来没有说明 | 编译进 `classify.bin`；这样 `Provenance.config` 的哈希会包含在 graph 哈希里 |
| 6 | §7 版本四件套 | 缺少指令集版本和图哈希 | 扩展成六件套；明确旧解释器遇到新指令集时的行为（退回同步 IPC classify，或按 `m_protocolMismatch` 规则直通），以及 server 为旧指令集保留几个版本的图（建议 N-1） |
| 7 | §2.2、§8 | 仍写“v1.2 收敛到六个”“v1.2 不采纳” | 改成以 v1.3 为准的表述 |
| 8 | §10 开头 / 附录 | 开头说“三个需要数据”，下面却列了 V1–V5 五项；附录的文档关系表缺评审三 | 统一 |

---

## 五、建议的 v1.4 改动顺序

1. **先修 P0-4**：拆成两张图，S0.5 只交付 `classify.bin`。这决定了 §2、§3.4、§4.1、§8 怎么改写。
2. **P0-1 + P0-2 一起修**：`memory_epoch`、`view_rev`、`SpecFrame`、`Consumed`、Key 事件与时间无关。这几项都在 `protocol` 里，S0-2 之前必须定下来。
3. **P0-3**：`rescore` 改为整数推理，禁用 `RandomState`，加上决胜键。这是对 `neural_lm.rs` 的实际改造，可以作为 S1 的一部分。
4. **把 §2、§4.1、§6、§7 按 v1.3 的结论全部改写一遍**（P1-1、P1-2、P1-10），消除文档里的两套架构。
5. 按 P1-6 到 P1-9 重写 V2、V3、V5，补上 V1 的质量判据。

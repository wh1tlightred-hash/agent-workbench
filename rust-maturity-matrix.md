# Agent Workbench（Rust）成熟度闸门

**目标：达到 OpenClaw / Hermes 同类项目的协作机制成熟度，而不是拷贝其全部插件和部署方式。** Agent Workbench 定位为 Windows 上可独立运行的多 Agent 项目工作台，重点是团队委派、项目资料、交付物、可恢复执行、权限和本地工作流。对“接近”的定义是下面的可验证业务闭环与可靠性指标。不会以文件数、版本号、代码行数或上游功能总数宣称达到目标。

本状态清单以可核对的 Rust alpha.3 提交 `f6f2c69e74ba40b537cec7a84756be64b7aeee4a` 为基线，更新时须填新提交、可复跑命令、实际产物和测试结果。尚不把正在开发的文件当成交付成果。

参考冻结记录：[OpenClaw 架构、会话、委派与工具审批](rust-openclaw-reference.md)、[Hermes 委派、上下文、持久记忆、技能与定时任务](rust-hermes-reference.md)。两份调研均有官方链接；不要求运行上游程序。

## 一、状态等级与停止规则

- **D = 仅设计/缺口**：有文档或需求，尚无相应受测实现。
- **L = 库级**：类型、规则和单元测试存在；未进入真实用户命令、执行器或持久化闭环。
- **I = 已接通**：用户能通过实际 UI/CLI/API 使用相应功能，集成测试与错误反馈通过；仅固定演示或假服务时必须标明，不能说真实模型已接通。
- **V = 验收通过**：下面该行全部功能及负面案例通过，同一候选提交在 Linux/Windows CI、真机 Windows 11 x64（适用时）有证据，测试模型和真实模型验收明确分开，无阻断发布的缺陷。

每项 P0 为正式日常可用的硬门槛；P1 为“接近成熟”的核心能力。**停止强化迭代、交候选版验收的最低条件：全部 P0 和 P1 均为 V；两轮独立复核无未修复严重安全、数据、执行或兼容性错误；完成至少一次 24h 合成任务稳定性测试及两次 Windows 真机冷启/恢复试验。** P2 可列入独立 roadmap，不因未复制整个上游生态而阻断本地工作台成熟。达到条件后继续维护，而不是让无人值守代理无期限调用收费模型或对外发布。若遇到真实凭据或操作需要用户批准的闸门，标注阻塞并完成所有可离线验收项；不靠绕过权限推进。

## 二、功能成熟度矩阵

“现状”列区分真正接通的预览与独立库级实现；“过关”列才是预计完成条件。

| 门槛 | 现状（alpha.3） | V 的可运行验收（独立 [验收记录](#验收记录格式)） |
|---|---|---|
| **P0-A. 耐久调度与子代理** | I：`workspace.rs` 及 `service.rs` 支持固定 Demo，团队 1–64 人、组/全员/负责人三种模式、冻结团队快照、里程碑和验收已接通；L：`scheduler.rs` / `execution.rs` 依赖、尝试租约、事件、恢复和命令幂等 | 在同项目两个目标同时运行 1/2/8 并发限制试验和 64 人团队、65 任务 DAG 样本，记录真实 stub 调用与最大并发；用户可暂停、继续、停单项、取消目标、手动重试、点名问答、交叉复核、只返工影响分支。每条命令由持久化状态确认后启动；崩溃点覆盖预留前、提交后尚未发、已发未回、回包后尚未落盘。假模型计数证明不重复创建任务，不声称远端恰好一次；已发结果未知必须人工核对，过期租约回报不覆盖新结果，恢复不会静默重发。命令重放相同参数不多产工作单，已有 ID 改参数报错；暂停后队列不新增调用。|
| **P0-B. 真实模型适配器与凭据** | L/D：`policy.rs` 中 provider/endpoint/预算及 adapter profile 规则，不等于网络或 CLI 真实服务已接通 | 统一 provider trait，可选择经用户登记的 real route；最少具备一个已授权的真实非流式 API 通道，并保留可靠的离线 Demo。真实通道需先用本地假端点验证 endpoint、固定模型选择、输入/响应大小、超时/取消、429/5xx、JSON 格式错误、认证失败及 TLS，随后经用户明确授权低成本执行单个不含私密资料的真实任务并留成功回执。其他用户依赖的 v0.3.0 服务逐项迁移，未接通的明确禁用。密钥用当前用户凭据存储，项目与规范化地址绑定；日志、DB、IPC、错误及导出中扫描不到测试秘密，撤权后新调用数为零，无无声 fallback。|
| **P0-C. 工具/能力与数据隔离** | L：`policy.rs` / `context.rs` 能力交集、预算、资料来源等独立模块；I：当前 HTTP 演示只有回环/Host/Origin 边界，不是真实身份保护 | 至少接通两个受限业务工具：用户选择的本地资料只读、固定格式的交付导出/变更预览。任何工具执行必须遵守当前项目、成员、任务、资料和目的地许可交集，批准绑定具体动作、输入/版本、目的地、有效期/次数；实际调用之前再核对。覆盖无权、排队撤权、变更目的地、文件版本、重复审批、过期、未知命令与伪造来源；两个项目同名成员/资料绝不能交叉。A 读取 S1 后，B 无权者即使通过汇总、问答、摘要、返工也不能收到 S1 派生文本。外部写入、联网、收费、任意代码分别授权，默认没有通用 shell/全盘目录。|
| **P0-D. 项目资料、版本与交付物** | I：团队、目标、里程碑手工编辑和状态、审计事件；L：旧库只读清点；D：旧文档闭环与完整迁移 | 可运行“选取两份合成资料 → 证据编号与日期冲突 → 多 Agent 分工/复核 → 原始输出与修订版 → Word/Excel 导出 → 行动项导入排期并验证依赖改期 → 人工验收”。资料 TXT/MD/CSV/DOCX/XLSX/PDF 分格式验证大小、位置、索引、失败回退；受权内容只读，源文件哈希不变，未处理日期冲突不能验收，恶意文本不成为 Excel 公式。可按成果版本回溯原文、来源和责任人；导出后打开核对结构、内容、链接、预期表页。旧版备份仅经明确选择迁到独立新库，目标/任务/证据/里程碑/版本数一致，不复制密钥、旧执行授权或未知格式。失败后旧库哈希不变；可继续从旧历史文件恢复，不将 Rust 预览写进 C# 数据目录。|
| **P0-E. Windows 原生桌面与操作** | I：alpha.2 真机 EXE + Chrome 回环 Demo 通过，非原生窗口；D：[原生宿主](rust-desktop-plan.md) 有设计 | 独立 Rust EXE/安装包在干净 Windows 11 x64 当前用户下运行，原生窗口、本地认证桥接、同用户单实例、托盘隐藏恢复、悬浮窗、文件选择/覆盖确认/取消、剪贴板仅主动写、取消任务并退出恢复、中文编辑与 DPI/多屏通过。办公 Demo 不依赖远程页面，不开放通用 IPC 或回环服务；缺 WebView2 有清晰提示。旧数据受保护、安装无须关闭安全防护，未签名状态清楚说明。用户从 launcher 完成上面 P0-D 任务并重启检查；浏览器预览通过不能代替该项。|
| **P0-F. 可靠存储、审计和故障可观测** | I：`store.rs` 事务 CAS、数据格式隔离、预览事件；L：`execution.rs` 收据；D：跨端真实执行诊断 | 结构化事件记录 project/goal/member/job/attempt/request_id、UTC 时间、命令状态、拒绝原因、用量与来源索引；分页/序列与断线后补取状态可核对，突发事件不无限积压，日志不含原始私密材料和凭据。限额拒绝、网络超时、程序崩溃、旧回报、磁盘失败、损坏库的可见状态准确；清晰区分未来重试、用户决策待处理、人工停止。备份/恢复校验 + 修复前明确展示变更，不能静默丢终态或历史。CLI/UI 能查看错误并导出敏感字段已清除的诊断报告。|
| **P0-G. 安全与版本交付** | I：锁定 Cargo 依赖、Linux/Windows 自动化、HTTP JSON/CSP；L：策略与权限；D：完整桌面安全验收 | 以 Rust 为唯一活动应用实现（HTML/CSS/JS 可作嵌入界面，测试脚本不构成旧应用运行依赖）；C# 仅在只读历史 commit/tag 中供公平基准和回退。Release 构建/锁依赖、审查新增权限、已知高危可达依赖与不安全原生调用；所有默认网络/外发、自动技能安装、任意执行关闭；HTML/文档/IPC 不可信的结构和长输入均验证。两项目隔离、同一用户与跨用户边界实测，任务事件不可越权取回。官方签名/用户授权发布流程另验收。不能宣称抵御已控制当前 Windows 用户的恶意进程，不把工作目录隔离描述成 OS sandbox。|
| **P1-H. 可复用工作流** | L：`workflows.rs` 目录、版本、输入、步骤与批准规则；未成为用户执行入口 | 用户可创建/编辑/选择具名字工作流、查看依赖和权限，启动时冻结模板、输入及额度。支持条件失败和有限重试、用户审批节点、事件日志、取消后稳定恢复；工作流实际调用 P0-A 执行器，重启后在原审批点而非重跑。编辑为新版本，旧实例保留旧版本；越权输入和未确认工具仍不能执行。导入/导出仅数据模板，不自动执行钩子。|
| **P1-I. 审查后的项目记忆、技能和上下文** | L：`memory.rs` / `context.rs` 记忆与技能卡、来源继承和预算；未成持久化用户入口 | 通过 UI/CLI 保存明确授权、附来源的项目决定与技能纯文本草案；审批、版本、范围和删除状态落盘。启动时按任务/角色/来源/项目选择必要条目，实际 provider 输入可核对；两个同名项目互不影响，撤权或删除后新请求不加载，旧任务可追溯所用版本。批量 100 张技能只加载选中的正文；即使 64 个中文/英文/表格/emoji 产物输入也不超窗口预算、不切坏 Unicode、不丢验收项；原文留存可回看。无自动记住敏感字段或运行技能中脚本；外来内容不授予权限。|
| **P1-J. 定时与有界计划运行** | D：已有里程碑日期不代表定时任务；定时器尚未接通 | 用户从界面开启并预览本地只读复查计划（时区、重复间隔、有效窗口、结束日期、额度、批准的用途）。持久化 job_id + scheduled UTC window 唯一键，测试时钟驱动、休眠/重启/重复启动、闰日和 DST 跳跃/重复、暂停和项目归档；错过多次按规则合并，超过次数/截止/授权撤销后不生成下次请求。默认只产生本机待办；无网络状态不宣称实时运行；真实付费 provider/外发要单独授权并可暂停。|
| **P1-K. 稳定性与可复现性能** | I（部分）：同机基准已验证 Store 快照路径与 Rust HTTP 演示，未覆盖真桌面/真实模型 | 完成下面性能与长跑矩阵，发布条件必须包括绝对测试结果和原始样本；如果未达到预算，先分析 CPU/IO/渲染/供应方瓶颈再优化。每个版本保持 CLI/API/GUI 的一致 golden flow、同事务耐久与真实权限检查，且不为追求速度缩减工作量。历史结果按提交保留，未有目标对照就不报整体加速。|
| **P2-L. 生态范围** | 不在初期范围 | 远程多渠道、移动配套、通用插件市集、自写 shell 执行器、任意浏览器操作、无人值守公网发布与跨设备网关不构成成熟度硬要求。仅在有具体用户用途时另外明确认证、系统级沙箱、授权和计费，再设计和验收。无须照搬上游生态。|

## 三、长期稳定性和性能具体预算

下列为预设的验收**目标**，不是当前测得的结果。用 [可复跑基准](rust-performance-plan.md) 的同硬件、Release、相同任务及 SQLite WAL/FULL；硬件/测试版本、输入、输出、完整计时全部记录。如环境无法提供对应资源，状态保持待验证，不通过缩减样本伪造达标。

| 试验 | 样本、指标与闸门 |
|---|---|
| 调度准确性 / 并发 | 8、64 人以及两个目标共享项目并发额度，1/2/8 路，零延迟和固定 50 ms stub（不需付费）。每组 30 轮以上，全部任务数量、依赖、授权、状态及终态正确；不发生重复远端调用、超过额度、错误审批消耗、无声重试。测试同负载的取消、故障重启与迟到结果。|
| 压力 + 长跑 | 全部 provider 为 stub，连续 24 小时重复运行和间隔任务，至少 100 个 64 人目标及持续重复写入、UI 读出；必要时按用户设计上限归档，不静默丢历史。故障注入覆盖 DB busy/失败、停止/取消/迟到回包、WebView 关闭、计划单等。要求 0 未捕获崩溃/越权/丢终态/死锁，重新打开状态一致。事件/错误队列有界；相同活动规模在预热后连续采样无持续正向内存增幅，记录 private working set 趋势和磁盘增长（不以强制清理历史来达标）。|
| 持久化 | 8/64 人统一 fixture，6 个 AB/BA 交替批次，每侧每规模 180 次；完整恢复对象一致。比较当前 Rust 与最近已验收 Rust，旧 C# 仅用于历史参考。目标 p50 不高于历史 C# 同机对照、p95 无显著退步；跨版本相同机器重复测得 p50 或 p95 >10% 回归时必须修正或写明功能/可靠性收益审批，不删长尾；至少三个独立时段确认趋势。|
| 真桌面启动、内存、响应 | 同一 Windows 11、WebView2、UI 与样本，20 冷进程 + 2 预热（首次安装/首次 profile 另外测），至少两个独立日/时段；测启动到可操作、主宿主+worker+专属 WebView2 树的同一时刻总 private bytes/working set、首屏交互、托盘/恢复及退出残留。拟定本机目标：常温缓存可操作 p95 ≤2.5s、合成 64 人状态/普通编辑 p95 ≤200ms（不含真实模型和长文件解析），空闲含 WebView2 资源不高于旧版同等功能，更不发生重复后台进程、内存线性增长。若同机器旧版本来超过预算，仍需如实报告并确认可优化的来源。|
| 真实 provider 成功 / 成本 | 真实运行最小验收需用户明确许可；记录可见 route、一次调用、耗时、状态、账单/用量可获得项。日常 CI 只测假端点；网络/模型延迟与本地排队、装配、写入分开。禁止把真实模型耗时与零延迟 Demo 作提速对照。|

## 四、验收记录格式

每轮可写一行到候选版 changelog（模板；下面没有宣称已通过任何 V 项）：

```
commit: <immutable hash>
version: <release>
gate: P0-A
status: D | L | I | V
build: <Cargo.lock hash, Rust/OS/target, dependency audit>
commands: <exact commands, fixture hashes, stub profile>
evidence: <test counts, raw output, screenshots/artifact format check, actual user entry>
failures/blockers: <issue, reproduction, permission requirement or next repair>
independent_review: <review result, fix and retest>
```

迭代先修 P0 的最高风险（真实模型与受权执行闭环、桌面桥接、数据隔离），再把成熟度 P1 独立库接入真实入口；一直补集成/负面测试和性能证据。当前阶段已经得到真实 Windows CLI/Chrome 离线验证和同工作量 Store 数据，仍未满足以上 V 门槛。可以交付候选版进度；**不能将尚未验证的业务说成已达到 OpenClaw/Hermes 级成熟。**

### Alpha.4 阶段证据

活动分支移除了旧 C# 源码与工程（历史 Git 提交仍可复现），新增 Rust-only 桌面宿主源码、独立有界事务执行器、持久化审查记忆日志、模型协议的假传输测试契约、纯 Rust TXT/Markdown/CSV 解析、UTC 计划去重库。开发环境通过 138 项核心测试、6 项桌面 actor/导航/QA 参数测试、三组 HTTP 集成测试和两套严格 Clippy 检查。alpha.4 基础 Windows Tauri 构建和原生 UI 实测通过（[记录](rust-native-qa.md)）。真实模型、完整任务/工作流 UI、日历时区调度及完整原生功能仍未验收；以上 V/P0/P1 状态不得因代码增长自动升级。


### Alpha.5 恢复候选

以已发布 alpha.4 `02c81f9d11394d6626f32859d6bb04a6bc632f5b` 为基线。alpha.5 首次集成草案在云环境重置时未冻结，已用固定基线与逐模块持久补丁重建，不能把前一未保存树的测试结果直接移用。以下仅记录恢复候选的开发证据；独立审查和真实 Windows 另行核验。

- **P0-A/P0-F：I（离线合成任务）**：工作区持久开始、精确尝试领取与完成、暂停/恢复/停止/重试、跨目标并发、重启暂停中断工作、审批去重、显式版本令牌及持久请求回执；独立执行器预留恢复空间并保留满额旧快照的历史。历史验证对完整日志按实质状态转换正向重放，对截断尾部反查可能前态及尝试约束。仍不是远程工作恰好执行一次的保证。
- **P0-B：L（授权/传输契约，非真实 Agent 执行）**：独立 [HTTP/TLS](rust-provider-http/README.md) 使用本地合成端点。凭据代际、数据范围及发送绑定有独立 [安全复查](rust-security-review.md)，未连接真实 Agent、系统凭据库或持久远程账本。
- **P0-C、P1：库级限制和反向用例**：源版本、用途/接收者、派生材料继承、撤权、记忆审计容量等已加强。未全面接入真实工具、跨项目用户入口或完整文件闭环，不升级为 V。
- **P0-E/P0-G：候选 Windows 宿主** 使用严格资源、导航、IPC 及单写线程关闭协议，由 Linux 无窗口 fixture 验证；旧 alpha.4 真实 GUI 证据不等于本候选通过。

#### 恢复候选完整集成复跑

恢复版同一冻结源码，在 Linux x86_64、Rust 1.101.0、锁定离线依赖下重新验证。首次遗失草案的 220 项计数不继承，重新组织或合并的回归用例不能声称逐字、逐条复原。

| 实际试验 | 恢复候选结果 |
|---|---|
| 核心库及 CLI | 175 库 + 2 CLI 测试全部通过；debug CLI 构建通过。 |
| Rust 原生宿主 Linux 无窗口路径 | 15 actor/CLI/边界 + 4 构建资源 fixture 全部通过；未编译 Windows 专用代码。 |
| 独立 HTTP/TLS 模型传输 | 11 合成回环/证书/协议测试通过。 |
| 四组真实本机 HTTP 入口 | 生命周期与重启、团队及 64 人 DAG、里程碑、分步执行/回执并发/失效租约/崩溃恢复通过。 |
| 格式与静态检查 | 三 crate `cargo fmt --all -- --check`、严格 Clippy `-D warnings`、JS 语法、基准适配器编译、差异空白检查通过。 |
| Chromium 真实 UI、丢响应与重试 | **环境阻塞，未执行**：已实际尝试启动，容器有启动脚本但没有 Chromium 二进制；未运行测试场景，不能计为功能失败或通过。CI 须补跑。 |
| alpha.5 真实 Windows CI/原生窗口 | **尚未执行**；须针对本次完整源树验证。 |

合计 **207/207** Rust 自动化测试通过（另四组 HTTP 集成场景）。再验收时用同样源树与锁文件，重建后的精确 SHA-256：

| 锁文件 | SHA-256 |
|---|---|
| `rust-workbench/Cargo.lock` | `af7c0a8b5e36df3ad639959c3d4326c28372da79879593549f618a68f54c61fe` |
| `rust-desktop/Cargo.lock` | `ce7001685456318de117d799ae8a86c089b4935e1a0b66fe4c2b38b7abea68f5` |
| `rust-provider-http/Cargo.lock` | `0c009ea1b9708d7109ae24dce106b5b95eaa37c75cebd9b5b14907dc016c9726` |
| `rust-workbench/bench/store-rs/Cargo.lock` | `bbf50764b42d41d2e2a2fce0cff4f9a2566fb702e03f75eff38838645f2fe538` |

直接依赖所需固定版本保留；环境恢复后重新生成锁文件，不承诺与遗失工作树相同字节。Linux/Windows CI 及最低支持 Rust 版本验收仍应独立完成。

#### 对应前次独立复核的五项主要风险

| 风险 | 本候选实测反例 |
|---|---|
| 满额快照导致无法恢复 | `durable_runner::tests::full_legacy_claim_reopens_safely_without_history_loss`、`normal_claim_boundary_and_repeated_reopen`、`recovery_reserve_bounds_real_wire_records_across_both_log_rollovers` 和 `workspace::tests::new_commit_reserves_exact_headroom_for_multi_goal_recovery`。 |
| 缺失 goalId 被误作项目级 | `memory_store::tests::scope_field_must_be_present_on_requests_and_in_existing_journals`、`goal_scope_transitive_provenance_and_secret_sensitivity_fail_closed`。 |
| IPC 丢回复后重复执行 | `service::tests::durable_create_lost_reply_reopen_returns_original_id`、`all_mutation_routes_replay_after_recovery_without_writes`、原生 `actor::tests::native_receipt_replay_is_persistent_and_scoped_to_current_instance` 与 HTTP 集成；实际 Chromium 的丢回复测试已恢复但未执行。 |
| 凭据撤销再授权导致旧凭据复活 | `provider::tests::same_endpoint_regrant_rejects_enrolled_credential_before_activation`、`policy::tests::cached_scope_is_invalid_after_rotation_endpoint_or_auth_mode_changes`。 |
| 来源、任务尝试、定向用途或撤权未绑定 | `context::tests::parsed_material_is_immutable_scoped_and_exact_body_is_pinned_to_attempt`、`targeted_question_is_bound_to_member_purpose_and_version`、`provider::tests::same_version_same_size_other_catalog_and_stale_attempts_are_denied_before_reserving`、`newly_revoked_inherited_material_cannot_be_sent_via_an_old_context_access_grant`；全部使用合成输入/传输。 |

其他已知待审与改进点：竞争者写入后的只读刷新可能陈旧、嵌套里程碑未知字段及重复 JSON 键的严格拒绝、无关表单编辑保留字段、旧库预览 row ID/JSON ID 对照、首次数据库创建中断后的恢复提示、本地存储错误独立状态码、记忆撤权审计粒度和长期 journal 重放成本。此处是初次候选的历史开发记录，不是独立审查结论，也不声称这些边界已修完。之后 6.3 Max 对该冻结树给出 NO-GO，见下文。本项目的真实 Agent 协作、跨项目受权工具、长期稳定性、同机性能及 Windows 完整验收未达到 V。

复跑命令（仓库根目录）：

```sh
for crate in rust-workbench rust-desktop rust-provider-http; do
  cargo fmt --manifest-path "$crate/Cargo.toml" --all -- --check
  cargo test --manifest-path "$crate/Cargo.toml" --locked --offline --all-targets
  cargo clippy --manifest-path "$crate/Cargo.toml" --locked --offline --all-targets -- -D warnings
done
cargo build --manifest-path rust-workbench/Cargo.toml --locked --offline
for suite in http_smoke team_integration milestone_integration execution_integration host_ownership_integration; do
  python rust-workbench/tests/$suite.py
done
python rust-workbench/tests/ui_browser.py  # 需安装可用 Playwright Chromium
cargo check --manifest-path rust-workbench/bench/store-rs/Cargo.toml --locked --offline --all-targets
node --check rust-workbench/web/app.js
git diff --check
```


### Alpha.5 独立复审整改候选（仍未发布）

对照本机独立 GPT-6.3 Astra Max 审查过的候选 `003c9d742240082c4c31a1b151c7676315f9a116`、树 `0f02c304e036e3f7e8a13c29aad9decddd79528d`：结论 **NO-GO，4 项 P1、6 项 P2、未证实 P0**。该报告不是当前整改候选的接受结论。云电脑再次重置后，从完整持久备份恢复并独立比对 85 个文件的原始 SHA-256/精确 Git 树，然后按分模块已持久修复重建。新的测试结果以本次实际完整集成复跑为准。

| P1 原风险 | 本轮修复与可重复验证 | 证据边界 |
|---|---|---|
| 普通业务 409 误当提交不确定，待回执永久阻塞 | 服务层区分明确无写入业务拒绝与身份/版本/CAS/存储不确定；`business_conflict_is_definite_but_identity_and_storage_uncertainty_are_not` 及 HTTP 执行套件验证业务 409 标记真且 revision 不增，身份冲突标记假。浏览器仅收到明确拒绝才消费本地号并解除 pending。 | 服务/HTTP 回归实际通过；真实 UI 用例未运行。 |
| 同源复制标签页复制身份与序号，误去重或冲突 | Web Locks 占用活动身份，空闲副本获取新的随机客户端，复制待确认请求为只读且不能重发，显式分叉后新身份；不支持锁的浏览器写入关闭。恢复并扩展 Playwright 同源克隆、未知 pending、业务 409 及丢回复场景。 | 静态 JS 语法通过，服务、原生身份/回执用例通过；实际多页/丢回复浏览器交互因缺 Chromium 未执行，仍须 CI/真机确认。 |
| 第二 HTTP/原生宿主误恢复第一宿主的活动数据库 | 共享规范化库路径 OS 排他主机锁先于 Store 打开/恢复。新 Linux 独立进程测试在修复前实测第二宿主 revision 3→4；修复后 6 种同库到达方式均先拒绝、原活动租约与数据完整、独立数据库仍可用，kill 后两个宿主争抢仅一次恢复。native guard 4 单测及 native actor 相关测试通过。 | 进程重现和整改在 Linux 实跑；Windows canonical path/reparse/hardlink、实际 WebView2 须另验。 |
| 第 257 条 stop 导致截断历史逆推误填剩余并发 | 修复前合法 253 指令前缀 + 254 claim(1,2)→255 complete1→256 实际剩1仅 claim3→257 stop2 实测 `InvalidSnapshot`。修复按确定/可能 running、实际 ready 前缀与剩余容量传播约束，再从截断前态正向复核。原复现、少领/多领伪造、两次停止隐藏超发、四种 cap 每种 400 步合法波次和 serde 回归通过；recover 不重派旧租约。 | 真实 Rust 测试红→绿，反例被拒绝；截断历史一致性不是对整个早期未保留历史的密码学认证。 |

| P2 | 本轮实际处理及边界 |
|---|---|
| 临界空间阻塞人工批准 | 新提交为 pending approval/回执留保守余量；边界与旧 pending 缓解用例通过。历史已满数据可能仍需人工容量恢复。 |
| 独立 DurableRunner 完成/终止余量 | 新接纳执行留短失败/停止与最小结果空间，实际边界测试通过；已满旧库可安全只读回执/恢复并标记需迁移，不提供完整容量迁移引擎，对任意超长 terminal payload 不保证可接纳。 |
| 400 混合存储错误 | typed domain/store 区分、明确拒绝与不确定失败，重新读取核对；负面分类回归通过。 |
| 重放时重复 JSON 键 | 规范化前严格 JSON 重复键拒绝；同 ID 回放 与恶意重复键验证不新增写入。 |
| 首建中断遗留空壳 | 初始化完成后原子无覆盖发布到目标位置；历史空文件保持不变、明确诊断；私有 stage 中断、并发发布和外部文件拒绝 Linux 用例通过。Windows/不支持 hardlink 文件系统需测试，遇到不支持应安全拒绝。此前环境中断而未得到 P2-01/02/05 的实际 red 测试；本轮只登记真实 green 验证。 |
| UI 领取数量误导 | 明确用户看到的是可领取上限估计，最终以事务 receipt 为准；真实 UI 尚未运行。 |

早期其他 P2（仓库行/JSON ID 一致性、部分嵌套字段与无关表单保留、记忆 journal 长期 replay 成本及撤权审计粒度等）仍需独立后续审查。不是通过忽略问题而宣称成熟；产品定位是协作外部 Agent 的多 Agent 工作台，真实连接器、权限许可及交付闭环须另轮实现和验收，本轮不扩展直接调用模型。

#### 最新完整复跑
Linux x86_64 Rust 1.101.0、锁定离线依赖，同一整改候选代码：

- core 193 库 + 2 CLI；native 18 actor/CLI/边界 + 4 构建 fixture；HTTP/TLS 11。合计 **228/228 Rust 测试通过**。
- 5 组 HTTP 实际入口通过：生命周期、团队、里程碑、分步执行，以及新双主机所有权/kill 后争抢恢复。进程测试 6 种访问方式拒绝在恢复之前，零额外恢复。
- 三 crate 格式检查、全目标严格 Clippy（`-D warnings`）、debug CLI build、JS 语法、基准适配器 compile、Git diff check 全通过；这不是同工作量性能提升结论。
- Chromium：**环境阻塞，未执行场景**。实测启动报浏览器二进制不存在，退出 127；非业务用例断言失败，也不能计为通过。真实 Windows x64 原生 GUI、Web Locks/丢回复、多主机/文件链接行为和最低支持 Rust 版本仍待 CI/真机。

锁文件此次在第二次环境重置后重新解析并精确匹配此前整改版 SHA-256：

| 文件 | SHA-256 |
|---|---|
| `rust-workbench/Cargo.lock` | `eeb767ca5c14fdf02e04dd85d2946681fdaeae8027f747914891f86cedab968e` |
| `rust-desktop/Cargo.lock` | `0ce3a44db17547733557acb0f65a636fcfb37ad6adc053eb059b3977fea4a680` |
| `rust-provider-http/Cargo.lock` | `877ce41885d8b07b7711c88d21ce75f75cab5d8d321ce8c5857055289e0f97fc` |
| `rust-workbench/bench/store-rs/Cargo.lock` | `6eb0bef9c2d8f73089c3f3f29918a545dad9b70831dab89891e1b15392f3e562` |

使用上一节命令，另运行 `python rust-workbench/tests/host_ownership_integration.py`，CI 已加 Linux/Windows debug 与 Windows release 的独立步骤。此前整改树之后由本机 6.3 Max 独立复审，见下节；Windows 和 Chromium 仍需实际验证。无真实 Agent 付费调用或私密数据；不得把候选当作生产就绪或 OpenClaw/Hermes 同级成熟。

### Alpha.5 第四轮本机独立审查整改（未发布）

本机实际 GPT-6.3 Astra Max 对精确候选 commit `7835f1a7f19d98351c444375d32d54545ca70068` / tree `0f6dded7434e2772b56bd0cc429709346f714116` 的复审仍为 **NO-GO（1 P1、4 P2）**，其余三项此前 P1 已在该轮静态复审关闭。以下是开发侧修复与实测证据，不是该新树独立接受意见。本次环境再次清理，已从前一完整原件恢复精确 Git 树和逐文件哈希，再应用独立保存的四组整改；锁定版本未改变。真实 Agent 调度仍未接入。

| 项目 | 本轮修复及实际证据 |
|---|---|
| P1 复制标签后原页完成操作并退出，副本获得旧锁却复用陈旧身份编号 | 每个新文档都产生新写入身份，不从旧空闲 sessionStorage 接管编号；继承 pending 身份只可查证旧回执，确认后新身份写入，冲突副本保持只读。意外首请求 replay 不作为新操作成功。旧 race 与新逻辑的确定性 Node 模拟采用实际生产 app.js；原浏览器 suite 恢复调用全部三个函数，并包含原页退出、同/不同载荷副本、reload 与 pending 分叉。真实 Chromium 仍未运行。 |
| P2 请求体超限错误过早声明确定失败，覆盖旧操作状态 | 固定长度/分块 HTTP 请求和原生 IPC 超限 413 采用不确定分类；已提交旧编号仍保留可查既有回执。真实 HTTP 集成和原生无窗口回归检查旧请求不被覆盖。 |
| P2 持久执行历史相邻 claim 的占用数互相矛盾但旧校验仍接受 | 真实红测：合法对照 266 条指令，仅把事件262原 offered0 改1且仍为空领取，随后263未释放任何任务却领取1；旧 serde 验证错误接受。新增跨事件最多9个位的占用数见证，从两端按真实 claim/complete/stop/recover 数量变化推进，并在每个边界与阶段约束相交。原 P2 伪造被拒、此前第257条合法 stop/P1 及混合真实波次均通过；这是有界历史一致性判断，不声称能验证未保留完整历史或对抗密码学篡改。 |
| P2 新入库的最大正常领取重启后已不能执行 Retry | 原临界值实测红灯；新增长入库限额保留连续恢复后一次人工重试波次及最小终止/再次恢复空间。真实边界 Retry→Resume→Claim 新 attempt→短 Complete→重开通过；多次中断及旧满库可能仍需人工迁移。 |
| P2 初始化后的硬链接发布在清理前崩溃留下双链接，主机拒绝重启 | 真实旧协议复现：publish 后未 drop/cleanup，HostOwnership 拒绝 UnsafePath。改为 Linux 原子 no-replace renameat2、Windows 同卷 MoveFileExW 不覆盖、不复制；无硬链接后删除降级。Linux 真实 post-publish 未清理阶段的主机重新打开、已有目标非覆盖及旧历史双链接保留用例通过。Windows 专用代码/文件系统行为仍未亲测，不承诺断电持久性或支持任意网络文件系统。 |

#### 最新完整复跑（本轮）
同一已冻结整改源码于 Linux x86_64 Rust 1.101.0、锁定离线依赖重新完整验证：

- **233/233 Rust**：198 核心库 + 2 CLI，18 原生 actor/CLI/边界 + 4 build fixture，11 独立 HTTP/TLS。三 crate fmt、全目标 Clippy `-D warnings` 均通过。
- 5 组实际 HTTP 集成通过（生命周期，团队/64 人任务，里程碑，分步执行与回执，6 种同库别名/双主机竞争恢复），debug CLI、JS 语法、基准适配器编译、Git diff 检查均通过。
- 新 `rust-workbench/tests/ui_identity_node.mjs` 在 Node v24 上由独立开发者及集成者重复实跑通过：完整生产 app.js 未切片，使用 HTML ID 派生最小确定性 DOM、sessionStorage/Web Locks/本地服务模拟，真实注册的页面表单、刷新、生命周期事件。独立旧版本对照复现 2 次请求/1 项目标；新版本 7 组身份、复制、待确认核验、意外 replay、失败关闭等行为均通过。该测试已进 Linux CI，Node >=20。它不能验证真实浏览器自身的 Web Locks/时序。
- **实际 Chromium 未执行用例**：启动时浏览器二进制不存在，退出 127。不能把该环境问题当业务测试失败或通过。真实 Windows/Tauri、Win32 原子发布和 MSRV CI 未在本轮实机验证。

复跑仍使用前节所有三个 crate 与五个 HTTP 命令，再运行 `node rust-workbench/tests/ui_identity_node.mjs`（Node 20+）。四份 Cargo.lock 哈希与前一整改候选相同。本轮实际 3 个独立核心缺陷（历史占用、恢复后继续、首次库发布）有红→绿复现，最关键复制页 race 有全 app.js 的 Node 模拟旧→新对照。没有真实 Agent 付费调用，没有用户真实数据。

真实 Chromium 三个入口现在全部由主程序调用，Node 模拟仅补充可重复行为证据、不是实际浏览器测试。Windows、最低支持 Rust、完整真实 Agent 协作与长期稳定性继续独立验收。不得在独立复审结论之前推送或称为生产就绪。

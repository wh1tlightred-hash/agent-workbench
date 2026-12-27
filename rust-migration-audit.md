# Rust 迁移验收矩阵：从可验证的兼容性开始

基线：`e495c9409dd4d5683c1635f6c64d84aeac048b70`，README 标记 v0.3.0 / Windows x64。本文是对原版源代码、测试及协议的静态审计和迁移建议，不是 Rust 完成证明，也不是性能结果。未用真实账号、真实工作区或密钥。

## 旧版本真正要保留什么？

|能力|兼容契约与反例|原版证据|
|---|---|---|
|团队与目标|1–64 名成员、每项目并发 1–8（默认 2）；目标保存团队和 API 地址快照。派工的 `group: null`、空串、组名分别表示负责人规划、全员、指定组；负责人/复核人可不在所选组。|[Model](src/Workbench.Core/Model.cs)、[Coordinator](src/Workbench.Core/Coordinator.cs)|
|任务生命周期|先整体验证 1–64 项计划才建图；有复核时，下游依赖复核产物而非原输出；最终汇总、修订、验收与单项返工为不同操作。返工产生新 ID 并只替换受影响分支，保留旧版本与此前修订意见。暂停停止新派发而非终止正在跑的任务。|[Planning](src/Workbench.Core/Planning.cs)、[Coordinator](src/Workbench.Core/Coordinator.cs)|
|恢复与权限|先持久化 Running 才调用外部服务；停止后晚到的旧完成不能覆盖重试。重启暂停有 Queued/Running 的目标，Running 变为 Stopped，不能隐式重发可能计费的请求。项目撤权或 API 地址变化需要终止不再授权的任务。|[Coordinator](src/Workbench.Core/Coordinator.cs)、[Store](src/Workbench.Core/Store.cs)|
|资料与问答隔离|权限必须通过派工、复核、依赖结果及汇总传播；负责人拆解不能收到选段。问答仅在当前目标、当前成员内带入最近一个非规划/非问答成果和至多五轮已完成问答。上游预算 30,000 个 UTF-16 单元，先保短答，超限时注明节选；中文、emoji 截断需测试。|[Planning.Input](src/Workbench.Core/Planning.cs)、[Coordinator](src/Workbench.Core/Coordinator.cs)|
|连接器|离线 Demo + Codex、Claude、WorkBuddy、DeepSeek Harness、OpenAI 兼容 API；探测安装不等于模型测试。临时目录不等于 OS 沙箱；命令参数、只读模式、超时、取消、短测试无资料、错误不泄露密钥都需保持。API 非回环地址只许 HTTPS，拒绝重定向。|[ModelAgent](src/Workbench.Core/ModelAgent.cs)、[CliProgram](src/Workbench.Core/CliProgram.cs)、[CLI 模拟](tests/cli-smoke.cjs)|
|资料、核对与交付|本地 TXT/MD/CSV/DOCX/XLSX/文本 PDF，原句可定位；多文件上限/片段预算与来源编号；比较不同来源的冲突日期，不猜测排期；决定追加和版本检查，待处理问题禁止验收。Word 可编辑表格、Excel 以文本而非公式写用户字符串，来源/日期决定随对应成果导出。|[Materials](src/Workbench.Core/Materials.cs)、[DateReview](src/Workbench.Core/DateReview.cs)、[Deliverables](src/Workbench.Core/Deliverables.cs)、[ProjectChecks](tests/Workbench.Specs/ProjectChecks.cs)|
|项目计划|仅导入最新交付版本，行号/依赖、来源三元组、幂等拒绝重复导入；修改用乐观版本检查；无效/循环依赖整批回滚；改期影响沿后继传递，完成需要依赖和依据；未确认日期留空，最多 500 项。|[Schedule](src/Workbench.Core/Schedule.cs)、[ProjectChecks](tests/Workbench.Specs/ProjectChecks.cs)|
|桌面交互|WebView2 前端，本地样式及 JS 内嵌；文件选择、另存为、剪贴板、窗口与悬浮窗由 host 处理。应用单实例、关闭收到托盘、主动退出并清理 worker；外观/深浅跟随、悬浮状态和目标跳转要保留。|[Shell](src/Workbench.Desktop/Shell.cs)、[Program](src/Workbench.Desktop/Program.cs)、[IslandState](src/Workbench.Core/IslandState.cs)、[UI](src/Workbench.Desktop/UI/)、[UI 验收](tests/ui-smoke.cjs)|

## 迁移边界与顺序

1. **分支并行、冻结协议。** 原 EXE 和 C# 主线继续工作。旧桌面与 worker 通过同用户命名管道交换 UTF‑8 无 BOM 的换行 JSON；Request 是按 action 分派的对象，Reply 包含项目列表、焦点、提示、错误及可选结果。DTO 使用 camelCase 字段、camelCase 字符串枚举、N 格式 GUID 和带时区时间。Shell 还直接回传 `clips`、`actions`、`saved`、`openProject/openGoal`；不是所有响应都是 Reply。来源：[Worker](src/Workbench.Core/Worker.cs)、[Wire](src/Workbench.Core/Model.cs)、[Shell](src/Workbench.Desktop/Shell.cs)。先用虚构项目录制动作/预期投影，消去时间与生成 ID 的差异，覆盖旧存档省略字段和双字节字符。命令错误明确返回，未知选项不可默认为已授权。
2. **Rust 核心先用无界面入口。** 建议隔离纯模型/计划校验、状态机、存储、执行适配器和桌面 host。单写者提交事务，运行请求只持轻量租约、不跨 await 持锁。持久化再启动；每次完成核对目标/任务/attempt；暂停、撤权、进程退出的路径与“取消仍返回成功”均可确定性测试。先走 Demo → 工作者/复核 → 汇总 → 验收闭环。无授权外部调用、无任意命令入口。
3. **保守的数据迁移。** 旧库 `%LOCALAPPDATA%/AgentWorkbench/workspace.sqlite` 含 `projects(id,snapshot)` 和 `preferences(name,value)`；SQLite WAL、FULL、secure_delete 是实际设置，不能以每行一个任务的假设读取。关闭旧程序后通过 SQLite backup API 生成一致性备份（不要只复制活跃的主库文件）；从备份只读导入到独立新目录；验证外键样式的业务关系、来源编号、成员权限、项目/目标/任务数量与选段，不认识的版本保留原始备份并报告。新库失败不改旧库；默认不导入提供商授权，不静默重放任务。密钥在独立的 Windows 当前用户 DPAPI 文件、按项目和端点绑定；不得将其拷入日志、导出、JSON 或样例。提示用户按项目重新授权是安全默认，不应宣称无缝密钥迁移。
4. **兼容 UI，再替换宿主。** 先通过协议适配器把既有 Web UI 测试切到 Rust 后端；源码相同不等于协议相同。评估使用 Windows 原生 WebView2 Rust 宿主（或封装它的框架）以复用静态资源和交互；同用户 IPC/进程回收、无权限的远程导航/新窗、禁用任意宿主对象、文件选择和同目录临时文件原子替换须分别验收。不要为了截图暴露无鉴权本地 HTTP 写接口。旧 WPF 可作过渡壳，但仍需 .NET，不能称全 Rust 桌面。
5. **文档、适配器与 Windows 发行。** 每种格式设置解压/字符/页数/时间预算，对照原版 fixture，Office 包结构与公式安全独立验证；每种 provider 用假后端测试票据生命周期与取消，不在 CI 使用真账号。连接器不就绪应明确不可选。最后在 Windows x64 验证安装、首次启动、托盘、退回、升级与回退，才切换默认。新增队列重放、团队模板或手动批准等功能应有独立验收，不冒充现有功能迁移。

## 验收与性能口径

- **P0 数据和授权**：旧库默认值、跨项目/成员/目标隔离、上游资料传播、重启/暂停/撤权、过期租约、执行前落盘、坏数据和存储失败回滚。只用合成数据。
- **P1 用户闭环**：复用 [核心规格](tests/Workbench.Specs/Program.cs)、[项目规格](tests/Workbench.Specs/ProjectChecks.cs) 的断言；复用 [CLI 模拟](tests/cli-smoke.cjs) 与 [浏览器流程](tests/ui-smoke.cjs) 时替换 backend launcher。Playwright 可覆盖交互，不能充当原生 Windows、DPAPI、托盘或实服务验收。
- **P1 启动/工作负载**：同一 Windows x64 主机、Release、相同预热与电源模式；分别测冷/热首屏可交互、UI+worker+WebView 进程树 RSS、64 人 1/2/8 并发下的纯调度与持久化、每次状态更新 JSON 字节数、500 里程碑链/扇出的改期传播。网络模型耗时和本地协调耗时分开。每项记录样本数、p50/p95（迭代足够时）、原始观测、机器/提交，全部对照相同结果与数据持久化强度。不要把内存队列微基准除以 SQLite 端到端耗时。
- **优先测的依据**：现有 Store.Save 在每次变更时序列化整项目，Coordinator.Emit 同步序列化所有项目到无界更新通道；具体瓶颈尚未通过剖析证明。可先测慢 UI、长对话和多目标下的排队/序列化/IO 占比，再决定限长队列、合并非关键 UI 更新或规范化存储。事件/错误/批准结果不可因 UI 限流丢失。
- **发布门槛**：列出每项“已实现/仅演示/待验收/未实现”；无同机 C#/Rust 比较时不公布加速倍数，无 Windows 端到端证据不替换发布版本。

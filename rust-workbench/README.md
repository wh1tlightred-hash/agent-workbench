# Agent Workbench · Rust

**v0.4.0-alpha.4 · 离线开发预览**

原 v0.3.0 的 C# / WPF 版本保留在 Git 历史中，兼容验收完成前不替换旧的正式应用。当前活动 Rust 分支不再维护 C# 代码。Rust 迁移不覆盖旧应用、数据和历史。当前实现是可在浏览器本机运行的原生 Rust 后端预览，尚不是 Windows 桌面正式版，也不是全量功能替换。

## 运行

需要 Rust 1.85 或较新的稳定 Rust、可用的 C 编译工具链（SQLite 随 crate 编译）。

```sh
cd rust-workbench
cargo test --locked
cargo build --release --locked
cargo run --release --locked -- serve --port 12789 --db rust-preview.db
```

另开浏览器访问 `http://127.0.0.1:12789`。这里仅用于本机单用户演示：不要将端口转发到网络、使用真实或私密资料/凭据。回环地址、Host / Origin 校验、JSON 请求限制和 CSP 可减少普通网页跨站写入及注入风险，并不提供本机用户身份验证或操作系统级沙箱。

Windows 下可执行 `target\release\agent-workbench.exe serve --port 12789 --db rust-preview.db`（PowerShell）。首次使用时请创建独立 Rust 数据库（兼容上一 alpha 预览快照），工具会拒绝打开旧 C# SQLite 数据库，且不同实例不能用旧快照覆盖新数据。

## 可试用范围

- 创建/编辑最多 64 人的离线演示团队，设置负责人、职责、提示词、小组、复核人及并发上限；新目标支持负责人、全员、指定小组三种派工。目标创建时冻结团队配置，后续编辑不改变旧目标。输出均为**固定示例文本**，不连接真实模型。
- 查看进度、输出与事件；人工批准或拒绝成果。验收不是工具或模型授权。
- Rust DAG 调度器支持就绪选择、并发上限、暂停、停止、重试、取消后过期执行结果及中断恢复等库级能力；演示界面并不会真实并发请求模型。
- SQLite 事务与版本校验保护快照，重启后可恢复演示记录；权限政策模块单独验证项目、成员、任务、源资料、预算和一次性租约。
- 项目计划可创建、编辑、删除里程碑，关联目标、设置日期与前置依赖、状态、依据、阻塞原因；改期会提示后继复核，过时编辑、循环依赖和伪造来源会被拒绝。
- 传输无关的服务层统一处理目标、派工、验收、团队及里程碑指令；目前由本机 HTTP 预览调用，为原生桌面宿主复用做准备。
- 资料来源权限、UTF-16 上下文预算、可审查的记忆/技能卡、版本化工作流模板、幂等执行状态机已有独立 Rust 库级实现。alpha.4 进一步增加用独立 SQLite 事务提交任务租约与恢复的执行器、记忆审查事件日志、安全模型请求/响应契约（假传输测试）、TXT/Markdown/CSV 来源记录解析和有界 UTC 调度计划；尚未全面接入工作台界面或真实 provider，不授权外部工具。
- [原生 Windows 宿主预览](../rust-desktop/README.md) 复用静态 UI 与服务层，使用本地限定 IPC，不启动 HTTP 服务；实际 Windows 构建及交互验收独立进行。
- 原版备份预检（仅清点，不迁移、不改变文件，不复制密钥）：

```sh
cargo run --release --locked -- legacy-preview /path/to/checkpointed-legacy-backup.sqlite
```

务必关闭旧程序后，用 SQLite backup API 生成无未检查点 WAL 的一致性副本。不要删除活跃数据库的 sidecar 文件。预检输出包含项目名和各项数量，仅应本机查看。

## 尚未完成

原 Windows 界面桥接、真实模型连接器/凭据、资料解析和 Word/Excel 交付、点名问答、运行期动态返工、由文档自动导入项目排期及托盘/悬浮窗仍需逐项迁移和验收。没有原生 Windows、真实模型或完整应用同工作量验证前，不声称已达到旧版功能或整体加速。已有同机 C# / Rust Store 持久化基准，可见 [性能报告](../rust-performance-plan.md)。

## 设计与验收

- [原版兼容与迁移审计](../rust-migration-audit.md)
- [OpenClaw 参考](../rust-openclaw-reference.md) · [Hermes 参考](../rust-hermes-reference.md)
- [成熟度验收矩阵](../rust-maturity-matrix.md) · [持续迭代路线图](../rust-roadmap.md) · [Windows 原生宿主迁移方案](../rust-desktop-plan.md) · [alpha.2 Windows 实机验收](../rust-windows-qa.md)
- [性能测量计划和复跑说明](../rust-performance-plan.md)
- GitHub Actions 在 Linux 与 Windows 验证锁定依赖的 Rust 编译、单元测试、HTTP 生命周期、团队及里程碑集成。真实服务与用户资料不进入 CI。

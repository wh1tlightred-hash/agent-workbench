# Agent Workbench · Rust

**v0.4.0-alpha.1 · 离线开发预览**

原 v0.3.0 的 C# / WPF 版本保留在 `main`。Rust 迁移不覆盖旧应用、数据和历史。当前实现是可在浏览器本机运行的原生 Rust 后端预览，尚不是 Windows 桌面正式版，也不是全量功能替换。

## 运行

需要 Rust 1.85 或较新的稳定 Rust、可用的 C 编译工具链（SQLite 随 crate 编译）。

```sh
cd rust-workbench
cargo test --locked
cargo build --release --locked
cargo run --release --locked -- serve --port 12789 --db rust-preview.db
```

另开浏览器访问 `http://127.0.0.1:12789`。这里仅用于本机单用户演示：不要将端口转发到网络、使用真实或私密资料/凭据。回环地址、Host / Origin 校验、JSON 请求限制和 CSP 可减少普通网页跨站写入及注入风险，并不提供本机用户身份验证或操作系统级沙箱。

Windows 下可执行 `target\release\agent-workbench.exe serve --port 12789 --db rust-preview.db`（PowerShell）。请使用**全新的文件名**，工具会拒绝打开旧版 SQLite 数据库，且不同实例不能用旧快照覆盖新数据。

## 可试用范围

- 创建目标，离线三人团队生成五个有依赖关系的任务，展示方案、风险和复核的**固定示例文本**。
- 查看进度、输出与事件；人工批准或拒绝成果。验收不是工具或模型授权。
- Rust DAG 调度器支持就绪选择、并发上限、暂停、停止、重试、取消后过期执行结果及中断恢复等库级能力；演示界面并不会真实并发请求模型。
- SQLite 事务与版本校验保护快照，重启后可恢复演示记录；权限政策模块单独验证项目、成员、任务、源资料、预算和一次性租约。
- 可配置 64 人团队、三种派工语义、交叉复核、里程碑依赖/版本控制，以及资料来源权限与 UTF-16 上下文预算已具备独立的 Rust 库级实现；尚未接入完整桌面流程。
- 原版备份预检（仅清点，不迁移、不改变文件，不复制密钥）：

```sh
cargo run --release --locked -- legacy-preview /path/to/checkpointed-legacy-backup.sqlite
```

务必关闭旧程序后，用 SQLite backup API 生成无未检查点 WAL 的一致性副本。不要删除活跃数据库的 sidecar 文件。预检输出包含项目名和各项数量，仅应本机查看。

## 尚未完成

原 Windows 界面桥接、真实模型连接器/凭据、资料解析和 Word/Excel 交付、可编辑团队、点名问答、运行期动态返工、完整项目排期界面及托盘/悬浮窗仍需逐项迁移和验收。没有原生 Windows、真实模型或完整应用同工作量验证前，不声称已达到旧版功能或整体加速。已有同机 C# / Rust Store 持久化基准，可见 [性能报告](../rust-performance-plan.md)。

## 设计与验收

- [原版兼容与迁移审计](../rust-migration-audit.md)
- [OpenClaw 参考](../rust-openclaw-reference.md) · [Hermes 参考](../rust-hermes-reference.md)
- [持续迭代路线图](../rust-roadmap.md)
- [性能测量计划和复跑说明](../rust-performance-plan.md)
- GitHub Actions 在 Linux 与 Windows 验证锁定依赖的 Rust 编译、单元测试和 HTTP 生命周期。真实服务与用户资料不进入 CI。

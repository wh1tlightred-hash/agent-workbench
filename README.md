# Agent Workbench · Rust

**v0.4.0-alpha.5｜开发预览**

面向多 Agent 团队协作的 Rust 工作台：可配置团队、分组派工、任务依赖与复核、人工验收、项目里程碑、事件审计。以 OpenClaw 和 Hermes Agent 的成熟度为长期参照，独立实现安全、可恢复、可扩展的协作工作台。

当前版本已在离线演示中接通分步领取、任务状态事务、重启恢复与请求回执，仍是**本地离线预览**，没有真实模型调用、未启用外部工具，尚不能替换旧版正式应用。活动开发分支已改为 Rust-only 实现；原 C# 应用不再维护，其历史提交仍可用于回归测试和回滚。

## 运行与测试

```sh
cd rust-workbench
cargo test --locked
cargo run --release --locked -- serve --port 12789 --db rust-preview.db
```

打开 `http://127.0.0.1:12789`。请使用独立的 Rust 预览数据库，不要打开真实旧库或输入账号、密钥、私密资料。浏览器版仅监听本地回环地址。独立 [Rust/Tauri 原生 Windows 宿主](rust-desktop/README.md) 已开始实现，alpha.4 原生 Windows 构建与基础 GUI 已在真机通过（[历史验收记录](rust-native-qa.md)）；alpha.5 需另行验证。

- [Rust 预览使用说明](rust-workbench/README.md)
- [Windows 真机验收记录](rust-windows-qa.md)
- [持续迭代路线图](rust-roadmap.md)
- [来源、授权与发送边界复查](rust-security-review.md)
- [独立 HTTP/TLS 传输合成测试](rust-provider-http/README.md)
- [成熟度验收矩阵](rust-maturity-matrix.md)
- [原生 Windows 宿主迁移方案](rust-desktop-plan.md)
- [性能基准和复跑方法](rust-performance-plan.md)

## 设计依据

- [OpenClaw 参考](rust-openclaw-reference.md)
- [Hermes 参考](rust-hermes-reference.md)
- [原版功能兼容审计](rust-migration-audit.md)

## 历史与兼容基线

原 C# v0.3.0 的源码、构建说明、原生桌面设计与测试仍可在[历史提交 e495c94](https://github.com/wh1tlightred-hash/agent-workbench/tree/e495c9409dd4d5683c1635f6c64d84aeac048b70) 中完整查阅。基准对照也可用[迁移首轮快照 30c2e9f](https://github.com/wh1tlightred-hash/agent-workbench/tree/30c2e9f82bf60b9ea3172881a005fb6a6999a5e4) 中的 C# 测量适配器复现。

本分支保留 Rust 核心、静态前端、CI/测试及必要产品文档，不再包含 C# 业务源码和编译工程。正式替换旧应用之前仍需完成功能兼容、安全、Windows 原生验收与回滚方案。

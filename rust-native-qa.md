# Alpha.4 Windows 原生宿主实机记录

日期：2026-12-27。被测提交：`02c81f9d11394d6626f32859d6bb04a6bc632f5b`。
Windows x64 原生构建 CI：[run 52105279164](https://github.com/wh1tlightred-hash/agent-workbench/actions/runs/52105279164)，Windows 原生 EXE [artifact 17973914651](https://github.com/wh1tlightred-hash/agent-workbench/actions/runs/52105279164/artifacts/17973914651)（7 日保留）。同时普通 Rust CI [run 52105279055](https://github.com/wh1tlightred-hash/agent-workbench/actions/runs/52105279055) 通过。

使用独立 QA ID 启动预览数据目录及 WebView2 profile。两次启动均未观察到该 EXE 的 TCP Listen 端口。实际 Windows 原生窗口验收仅使用合成数据、未调用真实模型、未访问旧应用或用户凭据。

| 流程 | 已验证结果 |
|---|---|
| 原生启动与本地 IPC | 实际窗口显示“本地桌面已连接”，不依赖 HTTP 预览。 |
| 团队设置 | 修改团队名称、并发为 3，成功保存。 |
| 小组派工与依赖 | 指定“执行组”，两个成员执行、外组负责人复核和汇总，四项 DAG 全部完成，attempt=1。 |
| 人工审批与项目计划 | 产生唯一成果审批并批准；创建关联目标的已完成里程碑，保存验收依据与日期、计划版本 1。 |
| 重启与退出 | 正常关闭第一次实例，使用同一 QA ID 启动新进程；原团队、四项完成、审批、里程碑及 14 条事件全部恢复。两次正常退出。 |
| 数据完整性 | 隔离 SQLite integrity_check=ok，revision=5；重启前后数据库 SHA 相同。 |

**边界：**此处验证 alpha.4，不能证明 alpha.5 分步执行、丢响应回执、Windows reparse path 防护或退出错误路径已通过真实 WebView2。也不代表签名安装包、真实模型、托盘/悬浮窗、完整文件工具验收。见 [成熟度矩阵](rust-maturity-matrix.md)。

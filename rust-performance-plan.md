# Rust 迁移：先量哪里快，再谈「整体加速」

基线：C# `e495c94`（v0.3.0）。两种实验分开报告：其一观察 Rust 本地试用版的实际手感；其二给旧版和新版 Store 相同的合成数据和耐久性要求。不能用 Rust 演示的零网络耗时对比真实模型的响应，也不能把后台服务启动当作 Windows 整个桌面启动。

## 可立即复跑的实验

**A. Rust 本地闭环**（Python 3.9+、正式编译；仓库根目录运行）：

```sh
cargo build --locked --release --manifest-path rust-workbench/Cargo.toml
python3 -B rust-workbench/bench/measure.py --binary rust-workbench/target/release/agent-workbench --warmups 2 --runs 20 --prefill 0 --out http-empty.json
python3 -B rust-workbench/bench/measure.py --binary rust-workbench/target/release/agent-workbench --warmups 2 --runs 20 --prefill 64 --out http-64goals.json
```

Windows 使用 Python 启动器 `py -3` 和带 `.exe` 的路径。每次在独立空目录起新进程，仅连接其回环端口，不触碰原数据库、不使用密钥。计时分为：启动到首次读取状态（包含轮询，约 3 ms 粒度），相同状态连续五次 GET，新增一个目标，完整执行五个固定离线任务至待验收。HTTP 延迟包含新建 TCP 连接和完整响应体传输，不含客户端 JSON 解析。记录 p50、nearest-rank p95、样本数、原始样本、响应字节、可取得的 Linux 进程 RSS/HWM（Windows 使用进程工作集/峰值工作集）；未运行图形界面或模型，缺少内存项并非零。预填 64 指 **64 个目标，不是 64 个成员**。测试为常温文件系统缓存、冷进程，不清系统缓存。程序退出后的 DB 大小不要与采样时 DB+WAL 大小混比。

**B. C#/Rust 同工作量持久化（历史复跑）**：C# 基线及其基准适配器不再作为活动 Rust 分支的代码；冻结在历史提交 `30c2e9f82bf60b9ea3172881a005fb6a6999a5e4` 中（含原 C# `e495c94` 和首次 Rust 基准）。在独立 detached worktree 复跑，不恢复旧文件到活动分支。需要 .NET 10 SDK、Rust 工具链和本仓库依赖；旧版通过项目引用调用原始 `Store.Save/Load`，新版直接调用该历史预览的 `Store.save/load`。运行前一次性构建，不计还原/编译耗时。

```sh
git worktree add --detach ../agent-workbench-historical-bench 30c2e9f82bf60b9ea3172881a005fb6a6999a5e4
cd ../agent-workbench-historical-bench
dotnet build rust-workbench/bench/baseline-cs/StoreBench.csproj -c Release
cargo build --locked --release --manifest-path rust-workbench/bench/store-rs/Cargo.toml
python3 -B rust-workbench/bench/compare_store.py \
  --cs-dll rust-workbench/bench/baseline-cs/bin/Release/net10.0/StoreBench.dll \
  --rust-binary rust-workbench/bench/store-rs/target/release/awb-store-bench \
  --batches 6 --out store-comparison.json
```

`make_fixture.py` 构造 8 / 64 人团队；一个目标包含两波工作任务（每个第二波任务依赖第一波的对应任务）和一个依赖第二波全部任务的汇总，共 9 / 65 项，每项 1 KiB 合成成果。两侧读**同一份 JSON 文件**（记录 SHA-256），一个项目、一个目标、每次相同的 attempt 修改、每个写入独立耐久提交；预热 5 次，记 30 次。另测每次新开连接并完整反序列化的恢复耗时，验证成员数、任务数和最终 attempt。各批次在同一机器交替 C#→Rust、Rust→C#；只用临时数据库，不打开私人数据。输出 raw samples 和 p50/p95，任一端失败就不出比较报告。

边界：C# 用类型化模型、Rust 适配器用 `Value` 保存兼容形状；两种实现的编码器、表结构及 SQLite 版本可能不同，报告有实际序列化字节数。这是**当时冻结的两条持久化路径**的比较，不是同编译器算法赛，也不能代表最终类型化 Rust 核心。两端均应采用磁盘 WAL/FULL，禁止用内存库或掉电持久性不同的 PRAGMA 换取更好的数字。测试数据不包含真实密钥，恢复不授权新的模型调用。两端不同的 WAL checkpoint 时机可能造成长尾；保留样本，不删除“慢值”。

## 下一轮基准与验收

下表所引旧 C# 文件均来自历史基线。当前 Rust 版本的回归检测要另外锁定两个明确的 Rust 提交及同样输入，不能把这些历史 C# 结果当成新版本已自动通过。

| 原版证据与热点假设 | 同工作量实验 | 正确性门槛 |
|---|---|---|
| `Coordinator.Schedule` 每次从各目标、任务重新枚举待运行项；`Planning.Input` 还聚合依赖输出 | 固定 8 / 64 人、队列宽度 1 / 2 / 8、两波 DAG + 汇总；用相同零延迟 stub，不测模型；另开固定 50 ms 模拟 I/O 的套件 | 调用次数、就绪集合、最大同时执行数、依赖整体完成顺序等价；取消重试后旧结果不能覆盖 |
| `Coordinator.Emit` 序列化全部项目入无界通道，`Store.Save` 同步序列化整个项目 | 快/慢两个消费者、1 / 32 / 128 个历史目标；测事件到可见的 p95、最大积压、内存、累计响应字节，以及回放后状态 | 不丢终态或审批；事件合并只丢可替代的过渡快照；重启不自动重发 |
| `Store.Load` 还原所有项目；`Coordinator` 恢复时暂停未完成目标 | 区分新建空库、8/64 成员项目恢复、损坏库拒绝；比较同一磁盘，稳定电源与后台负载 | 使用合成数据的同版本恢复；真实旧库只读，数据与凭据不可丢失或泄露 |
| `tests/Workbench.Specs/Program.cs`（并发、定向聊天、计划原子性、恢复和鉴权），`ProjectChecks.cs`（排期、版本与来源） | 将既有黄金用例作为独立功能门槛。增加同一 Windows x64 机器的桌面冷/热启动、静态/忙时工作集、UI 首次交互 | 使用同等 WebView 生命周期、相同 GUI 功能和相同服务配置；WebView 子进程也算入总资源 |

报告须写明两个 commit、编译和运行时版本、CPU/内存/磁盘、Windows/Linux、实际配置、工作负载和误差。提速倍数仅对两端均通过功能断言、同硬件和同事务耐久性的一列有效；保留回归项。至少三个独立时段或多批次显示可重复趋势后，再选择是否改用增量事件、分表或增量序列化。网络模型延迟、真实 CLI/桌面界面、文档导入导出与这里的测量分开表述。

## 2026-12-27 实测：持久化中位数下降，长尾仍需复验

同一台共享 Linux x64（Debian 13，Xeon Platinum 8573C，约 9.7 GiB 可见内存），原版 .NET SDK 10.0.405 / Runtime 10.0.16，Rust 1.101.0、SQLite Store schema v2，均为 Release。原版七组 Core specs 通过。两侧各规模实际执行 6 批，共 180 次保存、180 次重新打开并加载；保存后完整对象往返一致。下面单位为毫秒，数值为 **p50 / p95**。

| 合成团队 | 操作 | C# v0.3.0 | Rust 预览 |
|---|---|---:|---:|
| 8 人、9 任务，14,016 字节输入 | 保存 | 0.269 / 4.110 | 0.056 / 2.064 |
| 同上 | 重新打开并加载 | 1.170 / 13.361 | 0.287 / 6.825 |
| 64 人、65 任务，99,781 字节输入 | 保存 | 1.111 / 10.257 | 0.308 / 3.523 |
| 同上 | 重新打开并加载 | 2.573 / 12.332 | 0.914 / 8.785 |

在 64 人数据下，Rust 这一条快照保存和恢复路径中位耗时分别约为旧版的 28% 和 36%。**不能据此声称整个应用快了 3 倍。** 同一组恢复的最大样本为 Rust 73.81 ms、C# 32.49 ms，存在长尾；未做隔离 CPU 或 Windows 桌面测量。仅一次试验环境，不做响应时间承诺。[原始计时、试验参数、源码摘要](rust-workbench/bench/results/2026-12-27-store.json)

[Rust HTTP 空库](rust-workbench/bench/results/2026-12-27-http-empty.json)和[预填 64 目标](rust-workbench/bench/results/2026-12-27-http-64goals.json)分别跑了 20 个新进程（另预热 2 个）。空库服务启动到首次取状态 p50 8.70 ms，五项固定离线任务完成并出现待验收项的 HTTP 请求 p50 1.95 ms。**这不是模型推理速度，也没有 .NET 桌面同负载对照。**

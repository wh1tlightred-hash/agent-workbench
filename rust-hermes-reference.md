# Hermes Agent 给 Agent Workbench 的设计启发

这是迁移提案，不是 Rust 分支已完成功能的清单。对照基线：[Workbench v0.3.0 README](https://github.com/wh1tlightred-hash/agent-workbench/blob/e495c9409dd4d5683c1635f6c64d84aeac048b70/README.md)。2026-12-27 查阅 Nous Research 官方文档与源码；链接指向官方维护的页面。没有复制其实现，也不需要安装 Hermes 或接入其云服务。

## 先保住工作台自己的优势

原版可以在 64 人团队内以 1–8 路并发执行，有按组分派、交叉复核、停止重试、保留旧版成果、日期核对和人工验收。点名只带该成员最近成果及最多五轮已完成问答；上游文字总预算 30,000 字符，原文另存。资料授权精确到选段与人，API 密钥使用 Windows DPAPI。Rust 迁移不能为了并行或压缩上下文而弱化这些边界。项目待办的“到期日”也不等于允许系统定时调用收费模型。

## P0：委派与数据边界

1. **把子任务变成明确的工作单。** Hermes 的[委派文档](https://github.com/NousResearch/hermes-agent/blob/main/apps/docs/content/en/user-guide/features/delegation.md)把子会话与父会话分开，完成后返回摘要。工作台可采用 `WorkOrder {goal_id, member_id, dependencies, allowed_sources, deadline, attempt_id}`，结果返回摘要、证据编号、原文引用与状态。原文保留在本地，仅按接收者授权装配摘要和证据；摘要本身也继承来源权限。**验收：**A 可读 S1、B 不可读；A 的输出带有 S1 派生标记，经重试、汇总、复核和点名四条路径都不能流入 B。取消旧 attempt 后迟到的结果不覆盖新结果。
2. **路由不是授权。** Hermes 支持按[工具组](https://github.com/NousResearch/hermes-agent/blob/main/apps/docs/content/en/user-guide/features/tools.md)选择可用能力，官方[高级委派插件](https://github.com/NousResearch/hermes-official-plugins/blob/main/advanced-delegation/README.md)还支持由用户预设命名模型路线。工作台让成员选择已登记的 route_id，密钥始终只在 Windows 凭据适配层解析；运行权限取“当前项目授权 ∩ 任务快照 ∩ 成员权限”。请求开始前复核，拒绝未知路线与权限；失败不自动切到未授权服务。**验收：**排队期间撤权后，假 provider 的调用计数保持 0；演示团队全程断网仍可完成；序列化的任务、日志和导出均不含密钥。

## P1：控制延迟、上下文与成本

3. **把压缩成本算进去。** Hermes 的[上下文压缩器](https://github.com/NousResearch/hermes-agent/blob/main/agent/context_compressor.py)处理摘要预算与摘要服务失效。工作台先沿用可复现、不联网的摘录规则，再按服务上下文窗口预留回答空间；可选模型摘要需独立授权并记账。保存每个 excerpt 的来源、版本和可回看的原文，不让摘要取代验收证据。**验收：**模拟 64 份中英文、表格和 emoji 混合的结果；小窗口和普通窗口分别通过预算测试；计入标记与模板开销，不切坏 UTF-8，不丢受预算保护的验收标准。模拟摘要服务超时，只降级一次，不循环付费。
4. **项目记忆和技能分开。** Hermes 将[有界持久记忆](https://github.com/NousResearch/hermes-agent/blob/main/apps/docs/content/en/user-guide/features/memory.md)与[按需技能文档](https://github.com/NousResearch/hermes-agent/blob/main/apps/docs/content/en/user-guide/features/skills.md)区分。工作台只在用户点“存为项目决定”后保留具名记忆，绑定项目、来源和访问范围；技能先做纯声明式本地模板，只常驻标题与用途，选中后载入版本化正文。模型建议新模板只保存草案，不能静默启用脚本或联网。**验收：**两个项目同名的决定互不命中；删除后不出现在新提示词；100 个模板里只选 1 个，其余正文不进入请求；旧任务重放仍可查到所用版本。

## P2：定时任务单独授权

5. Hermes 的[计划任务](https://github.com/NousResearch/hermes-agent/blob/main/apps/docs/content/en/user-guide/features/cron.md)可从独立会话启动，按任务选工具。工作台可先支持本地只读的项目逾期摘要：定义时区、结束日、预览、预计调用次数与暂停键，默认不发外部消息；每次执行保留 `(job_id, scheduled_utc)` 唯一键。交互配置不自动迁移到无人值守模式。**验收：**重启、重复唤醒和夏令时切换不导致同一时刻重复执行；超预算、授权撤销或配置损坏均停止并记录理由；在未设置补跑策略时不重放离线期间的所有任务。

## 如何判定值得上线

同机器、同数据、同并发、同假模型延迟对照 C# Release 与 Rust Release，分别报告冷启动、队列排队、权限过滤、摘要装配的耗时与峰值内存；真实模型、网络等待与 CPU 时间分列。工具组变少、提示词变短是可能的成本收益，不是 Rust 一定降低端到端延迟的证据。先过原用例，再讨论把新功能设为默认值。

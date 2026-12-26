# Agent Workbench

面向 Windows 的多 Agent 工作台。自己定义目标、成员、模型、交付物和验收标准。负责人分派任务，团队并行执行和交叉复核，你可以点名追问、退回修订或接受成果。

![工作台首页，本地演示模式](docs/workbench.png)

## 先跑一次

使用 Windows 11 x64，完整解压发布包，双击 `AgentWorkbench.exe`。自包含包已带 .NET 运行时。界面使用 [Microsoft Edge WebView2 Runtime](https://developer.microsoft.com/microsoft-edge/webview2/) 的 Evergreen 版本，Windows 11 通常已安装。此试用版尚未签名。

1. 默认打开**本地演示**团队。点“项目排期”填入示例目标和验收标准，点“开始协作”。演示使用固定模板，不联网、不计费。
2. 在任务进度中展开输出，试试停止单项、重试，或暂停派发。已在运行中的任务会继续。
3. 在团队群聊中选择成员或输入 `@苏禾 风险有哪些？`。提问只发给被点名的成员，最近一次该成员的输出可作为上下文。问答与当前交付物分开保存。
4. 等待负责人汇总，在“交付成果”里退回修订或验收。支持另存为 Word，导出 Excel 前可以编辑行动清单。
5. 左上角可新建项目，选择空白团队或复用现有配置。右上角可以开关悬浮窗，拖动可调整位置，点击可返回目标。关闭主窗口会收到托盘，右键托盘图标或点侧栏退出按钮才能完全退出。

## 接入真实模型

先在“连接与权限”允许本项目使用的服务，再在“团队管理”中为各成员选择连接方式。要全程使用真实模型，请把**负责人和每位执行者**都从演示切换到真实服务。更改影响新目标。已创建的目标保留当时的团队配置，项目可用服务仍受当前授权约束。

| 连接 | 准备工作 |
| --- | --- |
| Codex CLI | 安装并登录新版 Codex，在终端确认 `codex exec --help` 支持 `--ephemeral`、`--ignore-user-config` 等选项。使用独立临时目录和只读模式。 |
| Claude Code | 安装并登录新版 Claude Code，确保 `claude` 可从 PATH 启动。使用非交互模式并禁用内置工具和外部 MCP 配置。 |
| OpenAI 兼容 API | 保存基础地址（如 `https://api.openai.com/v1`）与密钥，并在成员配置填写实际模型名。客户端追加 `/chat/completions`，使用非流式文本响应。允许本机回环 HTTP，其他地址要求 HTTPS。 |

负责人须能按要求输出 JSON 计划。每个项目最多同时运行两项，每次请求限时五分钟。失败会保留原因，重试可能产生新的服务费用。不要在提示词中放置密钥。复用团队会复制提示词。

## 资料和权限

- 本地预览 DOCX 正文段落、文本 PDF 页、XLSX 可见工作表、UTF-8 TXT、Markdown 和 CSV 行。Excel 显示原始存储值与公式缓存，CSV 按物理行定位。复杂表格、双栏 PDF 和扫描页请自行复核。暂不做 OCR。
- 单文件上限 20 MB，预览最多 300 页 PDF、2500 个片段和 50 万字符。勾选后可在“片段”中编辑文件名与内容，合计不超过 12000 字。模型引用 `[S1]` 等编号时，可在结果中点击核对本次输入的快照。原文件变化不会自动更新快照。
- 目标、验收条件、成员的提示和点名消息会交给相关服务。只有获准的成员能读取资料片段。汇总、复核和依赖任务可能需要同等权限。查询时只传选段，不直接上传源文件。CLI 在本机运行时仍可能使用云模型，实际网络和插件行为受本机工具版本与配置影响。对有严格隔离要求的资料请使用审查过的本地环境。
- 数据在 `%LOCALAPPDATA%\AgentWorkbench`。项目记录和选段以明文存放在本机 SQLite 数据库，API 密钥单独使用 Windows 当前用户 DPAPI 加密并绑定项目和地址。CLI 使用自己的登录凭据。项目之间独立授权。
- 当前版本用于文本协作、项目计划和文档处理。没有给 Agent 开放自动修改仓库、执行测试、联网搜索、提交 PR、对外发布或部署的工具。固定工作流、复杂排期和发布审批仍是后续阶段。

## 从源码构建

项目使用 .NET 10 SDK、WPF、WebView2、SQLite 和同用户命名管道。前端资源编译进桌面程序，无需 Node 环境即可使用应用。

```powershell
dotnet restore AgentWorkbench.slnx
dotnet build AgentWorkbench.slnx -c Release --no-restore
dotnet run --project tests/Workbench.Specs -c Release --no-build
dotnet publish src/Workbench.Desktop -c Release -r win-x64 --self-contained true -o artifacts/AgentWorkbench-win-x64
```

在 Windows 上可用 `dotnet run --project src/Workbench.Desktop -c Release` 调试。Linux 能交叉编译和运行核心测试。界面测试另需安装 Playwright 和 Chromium，可设 `CHROMIUM` 指向本地浏览器，再执行 `node tests/ui-smoke.cjs`。界面测试使用临时 SQLite 和 .NET 调度器，经测试桥接传输消息。原生窗口、托盘、文件对话框、DPAPI 以及真实服务连接仍需在 Windows 上验证。

## Git 版本与回滚

| 引用 | 内容 |
| --- | --- |
| `design-v0.1` | 开发前的需求和技术评审稿 |
| `core-v0.1` | 调度核心与测试，尚未加入桌面入口 |
| `v0.1.0` | 含 Windows 客户端和资料处理的首个试用版 |

想查看旧版本，推荐在旁边开独立工作目录，当前目录和未提交的改动会保留。

```powershell
git fetch origin --tags
git log --oneline --decorate -10
git worktree add --detach ../agent-workbench-0.1 v0.1.0
```

要继续从旧版开发，可在新目录中执行 `git switch -c restore/v0.1`。要撤销某一次已推送的改动，在干净的工作目录用 `git revert 提交哈希` 创建逆向提交并检查后再推送。无须强制覆盖远程历史。

Git 保存的是代码和设计文档。升级或回退前，请完全退出程序，单独备份本机数据目录。离线 Git 备份可通过 `git clone agent-workbench-v0.1.0.bundle restored-workbench` 在新目录恢复。

## 设计和参考

- [需求与技术评审稿](docs/多Agent协作平台-产品需求与技术方案-v0.1.md) 描述完整产品方向。上文列出当前已实现范围。
- 交互参考 [Codex Pacer](https://github.com/vvbbnn00/codex-pacer/)。应用采用独立实现。

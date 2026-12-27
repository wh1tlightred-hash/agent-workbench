# Rust 原生 Windows 桌面宿主迁移方案

状态：设计待实施；现有 Rust alpha.2 是独立浏览器演示，不是桌面版本。alpha.3 已将原 HTTP 变更请求抽离为 `rust-workbench/src/service.rs` 的传输无关服务，可在后续宿主中复用。C# v0.3.0 / WPF 原程序和数据需完整保留，不在现有安装上覆盖试验。

## 1. 技术选择

| 方案 | 对本仓库合适程度 | 代价与边界 |
|---|---|---|
| **Tauri v2（推荐）** | Windows 使用系统 WebView2，可复用原静态 HTML/CSS/JS；官方有托盘、窗口管理、对话框、打包与本地 IPC。适合先交付可双击的薄宿主而不重写整个界面。 | 新依赖、构建和 ACL 需要独立审计；需配置命令级授权，不能把默认配置当成应用安全边界。 |
| Wry + Tao + Win32 小封装 | Wry 的自定义资源协议、IPC、导航拦截可承载同一前端；Tao 可管理事件循环。底层更可控，适合 Tauri 不符合实测目标时。 | 托盘、多窗口生命周期、原生对话框、IPC 来源验证、安装程序都要自己拼装、测试；未测量前不能假设比 Tauri 更快。 |
| 纯 Windows API（windows/windows-sys + WebView2 bindings） | 用于必须直接控制 Win32 的小部件，例如安全互斥/文件锁、用户 SID、命名管道、DPAPI。 | 直接构建整套 HWND + COM/WebView2、STA 生命周期、DPI、输入法、可访问性和安装流程风险更高。当前以迁移速度和功能回归为先，暂不全量自写。 |

依据：[Tauri 进程模型](https://v2.tauri.app/concept/process-model/)、[Capabilities](https://v2.tauri.app/security/capabilities/)、[Wry WebViewBuilder Windows API](https://docs.rs/wry/latest/x86_64-pc-windows-msvc/wry/struct.WebViewBuilder.html)、[Microsoft Rust for Windows](https://learn.microsoft.com/en-us/windows/dev-environment/rust/rust-for-windows)、[windows-rs](https://github.com/microsoft/windows-rs)。Tauri v2 仍由系统 WebView2 渲染，并非 Rust 直接绘制的 GUI。

## 2. 最小独立宿主

建议结构（均为待实现文件）：

- `rust-workbench/`：保留现有 Cargo 库、CLI、HTTP 测试和 `serve` 浏览器演示；不要使现有 CLI 依赖 WebView2。
- `rust-desktop/Cargo.toml`：独立二进制，依赖本仓库的 `agent-workbench` 路径 crate。使用精确依赖锁、Windows 目标和单独 CI；初版不打包真实 provider。
- `rust-desktop/src/main.rs` ：Tauri 生命周期、窗口、原生托盘、单实例锁；`bridge.rs` 负责类型化请求、窗口身份、速率/长度、错误；`actor.rs` 持有 Workspace + Store，任何 SQLite 访问在唯一专用线程执行，通过有界队列接收命令。GUI 不持有 SQLite 锁，不直接等待阻塞磁盘操作。
- `rust-desktop/ui/`：用确定性的打包步骤复制/编译仓库 `rust-workbench/web` 静态资产，保留一处业务 UI 源码。只增加传输适配层（桌面命令 vs 现有 HTTP 演示），不在网页中实现项目授权/任务租约。前端 JavaScript 编译唯一来源，不在生产启用 dev server。
- `rust-desktop/capabilities/main.json`：仅匹配确切 `main` WebView；定义有限命令权限；未来 `island` 另设只读状态查看/显示主窗权限，不共享主界面审批权限。禁止使用窗口或 WebView 的通配符。
- 使用独立 `%LOCALAPPDATA%\\AgentWorkbenchRust\\`（预览和正式桌面仍建议区分子目录），独立应用 ID/进程名、数据库和 WebView2 profile；权限仅本站 Windows 当前用户；不启用任何管理员服务。不得默认读取或改写原版 `%LOCALAPPDATA%\\AgentWorkbench\\workspace.sqlite`、WebView 和 DPAPI 文件。旧库预览必须由用户在关闭原版后选择备份文件，仅返回清点统计和冲突，不将旧服务授权继承到新应用。

原证据：`src/Workbench.Desktop/Program.cs` 的同用户命名管道、LocalWorker、单实例 mutex、独立 worker、DPAPI；`Shell.cs` 的嵌入资源/导航拦截/托盘/面板/文件导出；`Island.xaml[.cs]`；`Workbench.Core/Store.cs` 的原版数据。新 `rust-workbench/src/main.rs` 目前仅在 loopback 做 Host/Origin 检查，**没有本机身份认证**，不可拿它来承载有真实资料的原生桌面宿主。

### 2.1 同用户宿主与鉴权

首个原生试验采用直连（Tauri WebView -> Tauri authenticated local IPC channel -> 当前用户 Rust host -> actor）。**桌面不启动 tiny_http、不监听 TCP**，也不将 HTTP 端口或认证凭据注入 WebView。Rust 进程只加载自己安装包中的资源；Tauri 运行时给出的 WebView 身份和受控本地 origin 作为桥接边界，所有桥接方法同时须检查当前窗口标签、确切页面 origin、请求类型、项目/目标所有权、版本及状态，不接受请求自报的身份。此机制不是抵御已控制同一 Windows 用户的恶意进程的沙箱。

命令只显式暴露：`state`、`create_goal`、`run_demo`、`decide_approval`、`configure_team`、`edit_milestone`（复用现有类型和原子 `transact`）；`pick_import` / `export_selected` 仅在迁移对应业务模块并完成验收后启用；`copy_output`、`request_exit` 限定对象和行为。写入包含 request_id 与预期版本/transition lease（重放不重复派单，版本冲突必须刷新）；结果/事件包含 revision 或 sequence。响应错误不回显凭据、内部路径或文件内容。工作线程队列有限、拒绝超额，不在队列积压时默默丢终态；关闭时停止接收请求并按期限完成/取消在途请求。

Tauri 应用自定义 command 不自动获得细粒度隔离：构建清单用 `tauri_build::AppManifest::commands` 声明受 ACL 管理的命令，指定实际 capability 文件，一律禁用 remote capabilities；不安装或开放 frontend shell、任意 fs、通用 http 客户端、开放 SQL、深链接、自启动、自动更新等权限。托盘、对话框、剪贴板相关插件只在 Rust host 侧调用必要功能；不把泛用插件 JS 方法暴露给页面。使用打包时 CSP（至少限制 script/style/connect/img/frame 到实际所需范围；IPC 内部 origin 以官方实际构建为准），禁止任意 eval、框架嵌套及 HTML/脚本注入；外部 URL 导航和新窗口全部拒绝。回调验证精确协议/主机/端口/路由，不能用 `starts_with("https://...")`。HTML 仅来自嵌入资产，不解释模型输出为可执行 HTML。Windows 审查原生 WebView2 设置、禁网站请求访问麦克风/摄像头、定位等权限；需要开放固定外部帮助地址时另做明确的用户按钮和 allowlist，经系统默认浏览器打开，而非导航到受信任工作台中。

未来若 provider 接入需要将 actor 变为独立 worker，为 Windows 制定本地认证：宿主创建随机名称的唯一 pipe，`PIPE_REJECT_REMOTE_CLIENTS`、第一实例标志、明确 DACL 仅当前登录 SID，拒绝默认宽松安全描述符和额外网络主体。宿主启动固定签名/校验过的 worker，不接收来自页面的启动命令；连接双方检查预期子进程/父进程 PID，使用一次性 secret 通过受限继承句柄交换并绑定会话、版本和 request_id，不出现在 CLI 参数、前端、SQLite 或日志。连接超时、任意帧长限制、失败关闭，旧 worker/租约结果不可覆盖新记录。worker 生命周期由宿主控制，确认退出或崩溃后持久化暂停，不能自动重发真实请求；不执行任意代码。该设计属于下一阶段，不宣称当前实现已有 pipe 鉴权。

官方依据：[Tauri IPC](https://v2.tauri.app/concept/inter-process-communication/)、[权限](https://v2.tauri.app/security/permissions/)、[CSP](https://v2.tauri.app/security/csp/)、[WebviewWindowBuilder Windows](https://docs.rs/tauri/latest/x86_64-pc-windows-msvc/tauri/webview/struct.WebviewWindowBuilder.html)、[Microsoft WebView2 安全实践](https://learn.microsoft.com/en-us/microsoft-edge/webview2/concepts/security)、[Named Pipe Security](https://learn.microsoft.com/en-us/windows/desktop/ipc/named-pipe-security-and-access-rights)、[CreateNamedPipeW](https://learn.microsoft.com/en-us/windows/win32/api/namedpipeapi/nf-namedpipeapi-createnamedpipew)。

### 2.2 Windows 原生行为

- 单实例：Tauri 官方单实例插件可以唤回已有主窗，但不应信任第二次启动带来的 argv 或 cwd，不处理其中的路径、URL 或动作；再以私有应用目录内 OS 文件锁限定唯一 writer（自动释放比留在磁盘的 sentinel 更可靠），避免不同 Windows 会话或桌面预览锁冲突。拒绝启动时告知已有实例，不执行额外任务。请保留旧 C# app 的不同实例 ID 和数据目录。
- 主窗：默认窗口布局参照 WPF 原版，尺寸/位置记忆的保存仅在当前用户范围；X 按钮隐藏到托盘；首次提示用户如何唤回，禁后台自动启动。托盘双击唤回主窗，右键显示打开主窗、悬浮窗开关、退出。托盘图标创建失败则改为正常关闭，不能令程序永久隐藏。后续独立 `island` 无任务细节外泄且仅允许显示/位置调整，禁点击穿透与误触（除非后续需求明确）。
- 文件：用 Rust 侧原生多选对话框选择本地资料；默认限原版已有 txt/md/csv/docx/xlsx/pdf 类型，预览要等真实 parser 接入后才开放。禁止将前端给定的任意路径作为读权限；用户选择时取得明确文件句柄/能力对象，检查实际类型、大小、有界解析、拒绝设备路径和未获确认的网络路径/重解析路径；不自动扫描目录。对旧库只读预览也只接收 native dialog 选中的路径。用户取消不处理任何文件。
- 导出：固定格式、基于明确项目/目标/版本，在 native Save 对话框由用户选定目标，覆盖前额外清楚确认；原子写临时文件，错误不损坏旧文件。导出时不隐式打开、发布或联网；隐藏功能直到 Word/Excel 兼容性验证已通过。
- 剪贴板：只支持用户主动复制指定输出（纯文本、有限长度）；不读、无监听、无自动复制；不要复制密钥、令牌和隐私字段。
- 真退出：原生退出请求必须明确。当存在活跃任务，展示继续运行/取消任务并退出等选项，而不是隐蔽地在退出后执行；保存暂停，关闭托盘/悬浮窗、WebView2、actor/worker 和相关句柄。如果 Windows 正在注销，尽可能保存且在期限内退出，恢复时保持中断任务待确认；事务/revision CAS 保证突然结束无半写入。

依据：[单实例插件](https://v2.tauri.app/plugin/single-instance/)、[Windows CreateMutexW 对单实例及预创建风险的说明](https://learn.microsoft.com/en-us/windows/win32/api/synchapi/nf-synchapi-createmutexw)、[托盘](https://v2.tauri.app/learn/system-tray/)、[官方对话框](https://v2.tauri.app/plugin/dialog/)、[剪贴板](https://v2.tauri.app/plugin/clipboard/)。

## 3. Windows 构建与试用门槛

Windows 笔记本实际 alpha.2 EXE 与 Chrome 本机 UI 已验收通过，这一结果仅支持现有 CLI/浏览器预览可在该机运行，不可替代这里的原生 Windows 宿主验收。原版是 Windows x64，初期仅 Windows 11 x64 当前用户试用。

依赖：已锁定的稳定 Rust（查询时官方单实例/对话框/剪贴板插件页标注最低 Rust 1.94；新 desktop crate 单独设定并依实际选定的 Cargo.lock 校验 MSRV，不无故抬高当前核心的 1.85）；Visual Studio 2022 Build Tools 的 C++ Desktop workload、x64 MSVC/Windows SDK；系统 WebView2 Evergreen Runtime。原生安装包用 NSIS 当前用户模式，生产启动不上线开发服务器、不要求提升权限。无 Node 亦可通过内置静态资源 + 原生 Rust/Cargo 构建；若选 JS API bundling，才单独锁定 Node/npm 工具链。缺少 runtime 时显示清晰提示；安装试验包不要隐式提升权限或覆盖 C# 版。官方说明：[Tauri Windows 前置](https://v2.tauri.app/start/prerequisites/)、[Windows Installer](https://v2.tauri.app/distribute/windows-installer/)、[WebView2 Runtime 分发](https://learn.microsoft.com/en-us/microsoft-edge/webview2/concepts/distribution)、[Windows 代码签名](https://v2.tauri.app/distribute/sign/windows/)。

待宿主 crate 落地后，Windows x64 可执行以下**计划中的**构建步骤；目前仓库中还没有这些路径，不要误认为能直接构建桌面：

```powershell
rustup toolchain list
rustc --version
cargo test --locked --manifest-path rust-workbench/Cargo.toml
cargo test --locked --manifest-path rust-desktop/Cargo.toml --target x86_64-pc-windows-msvc
cargo build --release --locked --manifest-path rust-desktop/Cargo.toml --target x86_64-pc-windows-msvc
# 通过 code review 后，以独立、锁定版本的 tauri-cli 打包 NSIS
# cd rust-desktop; cargo tauri build --bundles nsis --target x86_64-pc-windows-msvc
```

第一次原生 Windows 试用用全新数据目录、合成资料，人工检查：
1. 运行独立 alpha 桌面程序，正确标题/图标/托盘、窗口输入/中文 IME、100/125/150% DPI、双屏移窗，正常和缺失 WebView2 的行为；拒绝遥控页面，release 不提供 devtools。
2. 无监听端口，以浏览器尝试请求原端口必须失败；外部网页、`file:`、`data:`、iframe、弹窗均不能获得 IPC；伪造标签、未注册命令、错误 schema/未知字段/重复请求、版本冲突应拒绝。Island 不可派工/批准。测试相似域名、URL 重定向、本地路径转义。
3. 运行默认多任务、团队分组、里程碑、审批闭环，与现有 Rust fixture 一致，UI 重开后恢复；例如默认 5 项 Demo 工作和一次审批记录均可核对。只有已迁移功能展示可用；真实云调用、文件读写未迁移时明确禁用。启动第二实例只唤醒，恶意启动参数不能触发运行。
4. 托盘隐藏/唤回、显式退出、缺托盘回退、崩溃/重启、交替运行旧版和新版都测试；打开/取消/保存/取消、覆盖确认、Unicode 文件名、读写失败、剪贴板取消等要在真正接入文件功能后通过。未获授权不读取私有数据；旧版保留可独立打开。
5. 在无网络且 WebView2 已安装的环境执行本机 Demo（真实 provider 仍禁用），记录 Windows Defender/SmartScreen 和签名状态，不要求关安全防护。包内容清单不得带数据库、项目资料、账号、API key；签名/公开分发另验收。

后续阶段顺序：① 原生窗口 + 只读 state；② 同用户 command 迁移当前团队/任务/审批/里程碑；③ 托盘/悬浮窗/文件选择+导出逐项实现；④ provider 与凭据管理/可恢复任务、系统级隔离另行设计；⑤ 对齐旧版全部功能、整理数据迁移和回退，再考虑默认桌面升级。

## 4. 公平的 Windows 启动/内存对照

沿用 [持久化报告](rust-performance-plan.md)，新增一套真 GUI 实验而非用 HTTP 预览冒充桌面。方案：

- 比较同一 Windows 11 x64 机器、同一版本 WebView2 Evergreen Runtime、相同显示 DPI/资源与应用功能。将 C# v0.3.0 Release（冻结基线）与 Rust desktop Release 分开启动；合成数据相同且两端都通过功能断言后才比较。同硬件、用户、电源、后台负载；不关闭安全软件、不清系统缓存来人为制造优势。
- 统一从启动 argv 到主窗可见并获第一份成功状态/可响应动作的端到端计时；两端通过同一外部计时脚本和同等轻量 UI-ready 测试信号；另计只到创建窗口的时间，不能代替首个可用状态。冷进程 + 常温文件缓存各 20 轮（另 2 预热，不计），交替顺序；再次唤醒和应用内切换目标分别计时。首启独立测 WebView profile 创建，不混入普通启动分布。
- 分别记录空库、8/64 人同构项目、同任务数量；固定离线 stub 禁止模型计费，状态回复和最终验收一致，持久化均 WAL/FULL。Windows Job/process tracking 记录主宿主、worker、实际拥有的 WebView2 子进程（独立 profile、无外部共享），取同时点聚合 private bytes 和 private working set；不要把每个进程的累计峰直接相加，不要用 C# 全树与 Rust 主进程单一工作集作对照。
- 采样固定相对时刻（初次可交互、稳定 idle 10s/60s、64 人固定任务闭环峰、托盘隐藏 60s、退出后残留）。可用 Get-Counter/ETW 或同一原生采样器记录过程树、CPU、内存、I/O、线程、响应。若 WebView2 子进程归属不明确或本机计数器不可读，记录不确定性而非杜撰。原始计时连同 SDK/Runtime、Rust toolchain、提交哈希、状态检查记录保留。
- 有性能趋势才决定 Tauri 是否保留；如果 GUI 或依赖显著拖慢，再把同一合成任务和资源放入 Wry 宿主试验对照。模型推理速度、网页请求、安装包尺寸/下载时间与桌面运行效率分开报告。

参考查阅日期：2026-12-27。以上为原创技术路线和验收设计，不包含外部项目代码，也未变更本仓库依赖或开启任何实际桌面权限。

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
// Linux/macOS builds are only for headless actor tests, never a web server.
#[cfg(any(windows, test))]
mod actor;
#[cfg(any(windows, test))]
mod run_v1;

// The only accepted top-level document in the native Windows build.
// Tauri's custom protocol is intercepted by WebView2 (no TCP listener).
// Only static same-document section anchors in the bundled UI are accepted.
#[cfg(any(windows, test))]
fn bundled_main_url(url: &str) -> bool {
    let (base, fragment) = match url.split_once('#') {
        Some((base, fragment)) => (base, Some(fragment)),
        None => (url, None),
    };
    matches!(
        base,
        "https://tauri.localhost/" | "https://tauri.localhost/index.html"
    ) && (fragment.is_none()
        || matches!(
            fragment,
            Some("main" | "workflow" | "team" | "milestones" | "approvals" | "events")
        ))
}

// Both checks are required: another window may load the same local document.
#[cfg(any(windows, test))]
fn bundled_main_document(label: &str, url: Option<&str>) -> bool {
    label == "main" && url.is_some_and(bundled_main_url)
}

// The sole startup override accepts an opaque QA identifier, never a path.
#[cfg(any(windows, test))]
#[derive(Debug, Eq, PartialEq)]
struct QaId(String);
#[cfg(any(windows, test))]
impl QaId {
    fn directory_name(&self) -> String {
        // "." was not legal for older IDs; new fixtures cannot alias old ones.
        format!("agent-workbench-native-qa.v2-{}", self.0)
    }
}
#[cfg(any(windows, test))]
fn parse_qa_id(args: impl IntoIterator<Item = std::ffi::OsString>) -> Result<Option<QaId>, String> {
    let mut args = args.into_iter();
    let invalid = || {
        "启动参数只允许 --qa <1–64 位小写英文字母、数字或连字符的 QA 标识，首位不能是连字符>。"
            .to_owned()
    };
    let Some(flag) = args.next() else {
        return Ok(None);
    };
    if flag != "--qa" {
        return Err(invalid());
    }
    let id = args
        .next()
        .ok_or_else(invalid)?
        .into_string()
        .map_err(|_| invalid())?;
    if id.is_empty()
        || id.len() > 64
        || id.starts_with('-')
        || !id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        || args.next().is_some()
    {
        return Err(invalid());
    }
    Ok(Some(QaId(id)))
}
#[cfg(any(windows, test))]
fn exit_result(code: i32, shutdown: Option<actor::ShutdownStatus>) -> Result<(), String> {
    use actor::ShutdownStatus;
    match (code, shutdown) {
        (0, Some(ShutdownStatus::Drained)) => Ok(()),
        (_, Some(ShutdownStatus::TimedOut)) => Err(
            "关闭时等待本地写入超过五秒，无法确认最后的操作是否已保存。请重新打开工作台核对。"
                .into(),
        ),
        (_, Some(ShutdownStatus::Failed) | None) => {
            Err("未能确认本地工作线程正常退出。请重新打开工作台核对最后的操作。".into())
        }
        (_, Some(ShutdownStatus::Drained)) => Err("本地写入已结束，桌面窗口异常退出。".into()),
    }
}
#[cfg(any(windows, test))]
fn native_run_result(
    startup: Option<&Result<(), actor::BridgeError>>,
    code: i32,
    shutdown: Option<actor::ShutdownStatus>,
) -> Result<(), String> {
    match startup {
        Some(Ok(())) => exit_result(code, shutdown),
        Some(Err(err)) => Err(err.error.clone()),
        None => Err("Rust 桌面预览尚未完成初始化即退出。".into()),
    }
}

#[cfg(windows)]
mod native {
    use super::{QaId, bundled_main_document, bundled_main_url, native_run_result, parse_qa_id};
    use crate::actor::{Actor, BridgeError, Operation, ShutdownStatus, ensure_plain_directory};
    use crate::run_v1::{self, Endpoint};
    use agent_workbench::service::MutationRoute;
    use serde_json::Value;
    use std::sync::{Arc, OnceLock};
    use tauri::{
        AppHandle, Manager, RunEvent, State, WebviewUrl, WebviewWindow,
        ipc::{InvokeBody, Request},
        webview::{NewWindowResponse, PermissionResponse, WebviewWindowBuilder},
    };

    fn require_main(window: &WebviewWindow) -> Result<(), BridgeError> {
        let url = window.url().ok();
        if !bundled_main_document(window.label(), url.as_ref().map(|url| url.as_str())) {
            return Err(BridgeError::new(403, "当前窗口无权访问本地工作台。"));
        }
        Ok(())
    }
    // These four bindings never go through the offline demo/store actor. Use the
    // entire envelope so missing/extra fields and raw payloads fail uniformly.
    fn run_v1_command(
        window: WebviewWindow,
        ipc: Request<'_>,
        endpoint: Endpoint,
    ) -> run_v1::Reply {
        let main = require_main(&window).is_ok();
        let json = match ipc.body() {
            InvokeBody::Json(value) => Some(value),
            _ => None,
        };
        run_v1::handle(endpoint, main, json)
    }

    #[tauri::command]
    fn workbench_run_status(window: WebviewWindow, ipc: Request<'_>) -> run_v1::Reply {
        run_v1_command(window, ipc, Endpoint::Status)
    }
    #[tauri::command]
    fn workbench_run_start(window: WebviewWindow, ipc: Request<'_>) -> run_v1::Reply {
        run_v1_command(window, ipc, Endpoint::Start)
    }
    #[tauri::command]
    fn workbench_run_cancel(window: WebviewWindow, ipc: Request<'_>) -> run_v1::Reply {
        run_v1_command(window, ipc, Endpoint::Cancel)
    }
    #[tauri::command]
    fn workbench_run_decide(window: WebviewWindow, ipc: Request<'_>) -> run_v1::Reply {
        run_v1_command(window, ipc, Endpoint::Decide)
    }

    async fn mutate(
        window: WebviewWindow,
        actor: State<'_, Actor>,
        route: MutationRoute,
        payload: String,
        workspace_instance: Option<String>,
        client_id: Option<String>,
        request_seq: Option<u64>,
    ) -> Result<Value, BridgeError> {
        require_main(&window)?;
        actor
            .request(Operation::Mutate {
                route,
                payload,
                workspace_instance,
                client_id,
                request_seq,
            })
            .await
    }
    #[tauri::command]
    async fn state(window: WebviewWindow, actor: State<'_, Actor>) -> Result<Value, BridgeError> {
        require_main(&window)?;
        actor.request(Operation::State).await
    }
    #[tauri::command]
    async fn mutation_receipt(
        window: WebviewWindow,
        actor: State<'_, Actor>,
        workspace_instance: Option<String>,
        client_id: String,
        request_seq: u64,
    ) -> Result<Value, BridgeError> {
        require_main(&window)?;
        actor
            .request(Operation::Receipt {
                workspace_instance,
                client_id,
                request_seq,
            })
            .await
    }
    #[tauri::command]
    async fn create_goal(
        window: WebviewWindow,
        actor: State<'_, Actor>,
        payload: String,
        workspace_instance: Option<String>,
        client_id: Option<String>,
        request_seq: Option<u64>,
    ) -> Result<Value, BridgeError> {
        mutate(
            window,
            actor,
            MutationRoute::GoalCreate,
            payload,
            workspace_instance,
            client_id,
            request_seq,
        )
        .await
    }
    #[tauri::command]
    async fn run_demo(
        window: WebviewWindow,
        actor: State<'_, Actor>,
        payload: String,
        workspace_instance: Option<String>,
        client_id: Option<String>,
        request_seq: Option<u64>,
    ) -> Result<Value, BridgeError> {
        mutate(
            window,
            actor,
            MutationRoute::DemoRun,
            payload,
            workspace_instance,
            client_id,
            request_seq,
        )
        .await
    }
    #[tauri::command]
    async fn decide_approval(
        window: WebviewWindow,
        actor: State<'_, Actor>,
        payload: String,
        workspace_instance: Option<String>,
        client_id: Option<String>,
        request_seq: Option<u64>,
    ) -> Result<Value, BridgeError> {
        mutate(
            window,
            actor,
            MutationRoute::Approval,
            payload,
            workspace_instance,
            client_id,
            request_seq,
        )
        .await
    }
    #[tauri::command]
    async fn configure_team(
        window: WebviewWindow,
        actor: State<'_, Actor>,
        payload: String,
        workspace_instance: Option<String>,
        client_id: Option<String>,
        request_seq: Option<u64>,
    ) -> Result<Value, BridgeError> {
        mutate(
            window,
            actor,
            MutationRoute::TeamConfigure,
            payload,
            workspace_instance,
            client_id,
            request_seq,
        )
        .await
    }
    #[tauri::command]
    async fn edit_milestone(
        window: WebviewWindow,
        actor: State<'_, Actor>,
        payload: String,
        workspace_instance: Option<String>,
        client_id: Option<String>,
        request_seq: Option<u64>,
    ) -> Result<Value, BridgeError> {
        mutate(
            window,
            actor,
            MutationRoute::MilestoneEdit,
            payload,
            workspace_instance,
            client_id,
            request_seq,
        )
        .await
    }
    #[tauri::command]
    async fn execution_command(
        window: WebviewWindow,
        actor: State<'_, Actor>,
        payload: String,
        workspace_instance: Option<String>,
        client_id: Option<String>,
        request_seq: Option<u64>,
    ) -> Result<Value, BridgeError> {
        mutate(
            window,
            actor,
            MutationRoute::ExecutionCommand,
            payload,
            workspace_instance,
            client_id,
            request_seq,
        )
        .await
    }
    // Preserve recommended setup-time window creation, but capture expected
    // initialization errors rather than panicking in Tauri's setup hook.
    fn initialize_preview(app: &AppHandle, qa_id: Option<&QaId>) -> Result<(), BridgeError> {
        let (parent, preview_name) = match qa_id {
            Some(id) => (std::env::temp_dir(), id.directory_name()),
            None => (
                app.path()
                    .app_local_data_dir()
                    .map_err(|_| BridgeError::new(500, "无法定位 Rust 桌面专用数据目录。"))?,
                "native-preview-v1".into(),
            ),
        };
        ensure_plain_directory(&parent)
            .map_err(|_| BridgeError::new(500, "无法创建 Rust 桌面专用数据目录。"))?;
        let preview = parent.join(preview_name);
        ensure_plain_directory(&preview)
            .map_err(|_| BridgeError::new(500, "无法创建独立桌面预览目录。"))?;
        let webview_profile = preview.join("webview-profile");
        // Acquire single writer lock before using the WebView profile.
        let actor = Actor::start(preview)?;
        if !app.manage(actor) {
            return Err(BridgeError::new(500, "无法启动独立工作台。"));
        }
        ensure_plain_directory(&webview_profile)
            .map_err(|_| BridgeError::new(500, "无法创建独立 WebView2 配置目录。"))?;
        WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
            .title(if qa_id.is_some() {
                "Agent Workbench · Rust 桌面 QA（离线临时数据）"
            } else {
                "Agent Workbench · Rust 桌面预览（离线）"
            })
            .inner_size(1320.0, 850.0)
            .min_inner_size(860.0, 580.0)
            .data_directory(webview_profile)
            .use_https_scheme(true)
            .devtools(false)
            .drag_and_drop(false)
            .disable_drag_drop_handler()
            .on_navigation(|url| bundled_main_url(url.as_str()))
            .on_new_window(|_, _| NewWindowResponse::Deny)
            .on_permission_request(|_, _| PermissionResponse::Deny)
            .build()
            .map_err(|_| {
                BridgeError::new(500, "无法创建本地窗口，请检查 WebView2 Evergreen Runtime。")
            })?;
        Ok(())
    }
    pub fn run() -> Result<(), String> {
        let qa_id = parse_qa_id(std::env::args_os().skip(1))?;
        let startup = Arc::new(OnceLock::new());
        let setup_result = Arc::clone(&startup);
        let app = tauri::Builder::default()
            .invoke_handler(tauri::generate_handler![
                state,
                create_goal,
                run_demo,
                decide_approval,
                configure_team,
                edit_milestone,
                execution_command,
                mutation_receipt,
                workbench_run_status,
                workbench_run_start,
                workbench_run_cancel,
                workbench_run_decide
            ])
            .setup(move |app| {
                let _ = setup_result.set(initialize_preview(app.handle(), qa_id.as_ref()));
                Ok(())
            })
            .build(tauri::generate_context!())
            .map_err(|_| {
                "无法启动 Rust 桌面预览，请检查 WebView2 Evergreen Runtime 和本地预览数据权限。"
                    .to_owned()
            })?;
        let observed_startup = Arc::clone(&startup);
        let shutdown = Arc::new(OnceLock::new());
        let observed_shutdown = Arc::clone(&shutdown);
        let code = app.run_return(move |app, event| match event {
            RunEvent::Ready if !matches!(observed_startup.get(), Some(Ok(()))) => {
                observed_shutdown.get_or_init(|| {
                    app.try_state::<Actor>()
                        .map_or(ShutdownStatus::Failed, |actor| actor.shutdown())
                });
                app.exit(1);
            }
            RunEvent::ExitRequested { .. } | RunEvent::Exit => {
                observed_shutdown.get_or_init(|| {
                    app.try_state::<Actor>()
                        .map_or(ShutdownStatus::Failed, |actor| actor.shutdown())
                });
            }
            _ => {}
        });
        native_run_result(startup.get(), code, shutdown.get().copied())
    }
    pub fn show_error(message: &str) {
        use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
        let title = "Agent Workbench Rust 桌面预览\0"
            .encode_utf16()
            .collect::<Vec<_>>();
        let text = message.encode_utf16().chain(Some(0)).collect::<Vec<_>>();
        // Safety: both buffers remain immutable, valid UTF-16 and NUL-terminated
        // for this synchronous call; the null HWND requests no owner window.
        unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                text.as_ptr(),
                title.as_ptr(),
                MB_OK | MB_ICONERROR,
            );
        }
    }
}

#[cfg(windows)]
fn main() {
    if let Err(e) = native::run() {
        native::show_error(&e);
        std::process::exit(1);
    }
}
#[cfg(not(windows))]
fn main() {
    eprintln!("This preview is Windows-only; Linux/macOS are supported for actor tests only.");
}

#[cfg(test)]
mod navigation_tests {
    use super::{
        actor::{BridgeError, ShutdownStatus},
        bundled_main_document, bundled_main_url, exit_result, native_run_result, parse_qa_id,
    };
    #[test]
    fn qa_id_is_not_a_path_or_extra_arguments() {
        let parse = |args: &[&str]| parse_qa_id(args.iter().map(std::ffi::OsString::from));
        assert_eq!(parse(&[]).unwrap(), None);
        assert_eq!(
            parse(&["--qa", "run-123"])
                .unwrap()
                .unwrap()
                .directory_name(),
            "agent-workbench-native-qa.v2-run-123"
        );
        for args in [
            vec!["--qa"],
            vec!["--other", "example"],
            vec!["--qa", ""],
            vec!["--qa", ".."],
            vec!["--qa", r"C:\temp"],
            vec!["--qa", "a/b"],
            vec!["--qa", r"a\b"],
            vec!["--qa", "a_id"],
            vec!["--qa", "Run-123"],
            vec!["--qa", "RUN-123"],
            vec!["--qa", "测试"],
            vec!["--qa", "--other"],
            vec!["--qa", "a", "b"],
        ] {
            assert!(parse(&args).is_err(), "{args:?}");
        }
        assert!(parse(&["--qa", &"a".repeat(64)]).is_ok());
        assert!(parse(&["--qa", &"a".repeat(65)]).is_err());
    }
    #[test]
    fn native_exit_only_reports_success_after_a_verified_join() {
        assert!(exit_result(0, Some(ShutdownStatus::Drained)).is_ok());
        for status in [
            None,
            Some(ShutdownStatus::TimedOut),
            Some(ShutdownStatus::Failed),
        ] {
            assert!(exit_result(0, status).is_err());
        }
        assert!(exit_result(1, Some(ShutdownStatus::Drained)).is_err());
    }
    #[test]
    fn native_startup_failure_is_not_mistaken_for_a_clean_close_or_worker_failure() {
        let error = Err(BridgeError::new(
            409,
            "已有一个 Rust 桌面预览实例正在使用数据。",
        ));
        for status in [
            None,
            Some(ShutdownStatus::Failed),
            Some(ShutdownStatus::Drained),
        ] {
            assert_eq!(
                native_run_result(Some(&error), 0, status),
                Err(error.as_ref().unwrap_err().error.clone())
            );
        }
        assert!(native_run_result(None, 0, Some(ShutdownStatus::Drained)).is_err());
        assert!(native_run_result(Some(&Ok(())), 0, Some(ShutdownStatus::Drained)).is_ok());
    }
    #[test]
    fn native_capabilities_are_exactly_local_main_actions() {
        let capability: serde_json::Value =
            serde_json::from_str(include_str!("../capabilities/main.json")).unwrap();
        assert_eq!(capability["local"], true);
        assert_eq!(capability["webviews"], serde_json::json!(["main"]));
        assert_eq!(capability["platforms"], serde_json::json!(["windows"]));
        assert!(capability.get("remote").is_none());
        assert!(capability.get("windows").is_none());
        assert_eq!(
            capability["permissions"],
            serde_json::json!([
                "allow-state",
                "allow-create-goal",
                "allow-run-demo",
                "allow-decide-approval",
                "allow-configure-team",
                "allow-edit-milestone",
                "allow-execution-command",
                "allow-mutation-receipt",
                "allow-workbench-run-status",
                "allow-workbench-run-start",
                "allow-workbench-run-cancel",
                "allow-workbench-run-decide"
            ])
        );
        let cfg: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        assert_eq!(
            cfg["app"]["security"]["capabilities"],
            serde_json::json!(["main-local"])
        );
        assert_eq!(cfg["app"]["withGlobalTauri"], true);
        assert_eq!(cfg["app"]["windows"], serde_json::json!([]));
        assert_eq!(cfg["app"]["security"]["assetProtocol"]["enable"], false);
        let csp = cfg["app"]["security"]["csp"].as_str().unwrap();
        assert!(csp.contains("default-src 'none'"));
        assert!(csp.contains("frame-src 'none'"));
        assert!(csp.contains("connect-src ipc: https://ipc.localhost"));
        assert!(!csp.contains("unsafe-eval"));
    }
    #[test]
    fn native_run_commands_require_the_main_local_document() {
        use super::run_v1::{Endpoint, Error, handle};
        let req = serde_json::json!({"request":{"version":1}});
        for (label, url, allowed) in [
            (
                "main",
                Some("https://tauri.localhost/index.html#main"),
                true,
            ),
            ("main", Some("https://tauri.localhost/"), true),
            ("other", Some("https://tauri.localhost/"), false),
            ("main", Some("https://example.com/"), false),
            (
                "main",
                Some("https://tauri.localhost/index.html#unknown"),
                false,
            ),
            ("main", None, false),
        ] {
            let reply = handle(
                Endpoint::Status,
                bundled_main_document(label, url),
                Some(&req),
            );
            if allowed {
                assert!(reply.is_ok());
            } else {
                assert_eq!(reply.unwrap_err(), Error::ActionNotAllowed);
            }
        }
    }
    #[test]
    fn exact_navigation_allowlist() {
        for base in [
            "https://tauri.localhost/",
            "https://tauri.localhost/index.html",
        ] {
            assert!(bundled_main_url(base));
            for fragment in [
                "main",
                "workflow",
                "team",
                "milestones",
                "approvals",
                "events",
            ] {
                assert!(bundled_main_url(&format!("{base}#{fragment}")));
            }
            for suffix in [
                "#",
                "#unknown",
                "#main#team",
                "#%6dain",
                "#main?x=1",
                "?x=1",
                "?x=1#team",
            ] {
                assert!(!bundled_main_url(&format!("{base}{suffix}")));
            }
        }
        for url in [
            "http://tauri.localhost/",
            "https://tauri.localhost.evil/#main",
            "https://tauri.localhost:8443/#team",
            "https://bad@tauri.localhost/#workflow",
            "file:///index.html#team",
            "https://tauri.localhost/app.js#main",
            "https://tauri.localhost/other/index.html#events",
            "data:text/html,hello#main",
            "https://example.com/#main",
        ] {
            assert!(!bundled_main_url(url));
        }
    }
}

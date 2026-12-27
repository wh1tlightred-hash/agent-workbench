#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
// Linux/macOS builds are only for headless actor tests, never a web server.
#[cfg(any(windows, test))]
mod actor;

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

// The sole startup override accepts an opaque QA identifier, never a path.
// QA data/profile live under a fixed name in the OS temporary directory.
#[cfg(any(windows, test))]
fn parse_qa_id(
    args: impl IntoIterator<Item = std::ffi::OsString>,
) -> Result<Option<String>, String> {
    let mut args = args.into_iter();
    let invalid = || "启动参数只允许 --qa <1–64 位字母、数字或连字符的 QA 标识>。".to_owned();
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
        || !id.as_bytes()[0].is_ascii_alphanumeric()
        || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        || args.next().is_some()
    {
        return Err(invalid());
    }
    Ok(Some(id))
}

#[cfg(windows)]
mod native {
    use super::{bundled_main_url, parse_qa_id};
    use crate::actor::{Actor, BridgeError, Operation, ensure_plain_directory};
    use agent_workbench::service::MutationRoute;
    use serde_json::Value;
    use std::sync::{Arc, Mutex};
    use tauri::{
        Manager, RunEvent, State, WebviewUrl, WebviewWindow,
        webview::{NewWindowResponse, PermissionResponse, WebviewWindowBuilder},
    };

    fn require_main(window: &WebviewWindow) -> Result<(), BridgeError> {
        if window.label() != "main" || !window.url().is_ok_and(|url| bundled_main_url(url.as_str()))
        {
            return Err(BridgeError::new(403, "当前窗口无权访问本地工作台。"));
        }
        Ok(())
    }
    async fn mutate(
        window: WebviewWindow,
        actor: State<'_, Actor>,
        route: MutationRoute,
        payload: String,
    ) -> Result<Value, BridgeError> {
        require_main(&window)?;
        // Actor also checks the same route bounds before queuing the request.
        actor.request(Operation::Mutate { route, payload }).await
    }
    #[tauri::command]
    async fn state(window: WebviewWindow, actor: State<'_, Actor>) -> Result<Value, BridgeError> {
        require_main(&window)?;
        actor.request(Operation::State).await
    }
    #[tauri::command]
    async fn create_goal(
        window: WebviewWindow,
        actor: State<'_, Actor>,
        payload: String,
    ) -> Result<Value, BridgeError> {
        mutate(window, actor, MutationRoute::GoalCreate, payload).await
    }
    #[tauri::command]
    async fn run_demo(
        window: WebviewWindow,
        actor: State<'_, Actor>,
        payload: String,
    ) -> Result<Value, BridgeError> {
        mutate(window, actor, MutationRoute::DemoRun, payload).await
    }
    #[tauri::command]
    async fn decide_approval(
        window: WebviewWindow,
        actor: State<'_, Actor>,
        payload: String,
    ) -> Result<Value, BridgeError> {
        mutate(window, actor, MutationRoute::Approval, payload).await
    }
    #[tauri::command]
    async fn configure_team(
        window: WebviewWindow,
        actor: State<'_, Actor>,
        payload: String,
    ) -> Result<Value, BridgeError> {
        mutate(window, actor, MutationRoute::TeamConfigure, payload).await
    }
    #[tauri::command]
    async fn edit_milestone(
        window: WebviewWindow,
        actor: State<'_, Actor>,
        payload: String,
    ) -> Result<Value, BridgeError> {
        mutate(window, actor, MutationRoute::MilestoneEdit, payload).await
    }

    pub fn run() -> Result<(), String> {
        let qa_id = parse_qa_id(std::env::args_os().skip(1))?;
        let setup_error = Arc::new(Mutex::new(None::<String>));
        let error_slot = setup_error.clone();
        let app=tauri::Builder::default()
            .invoke_handler(tauri::generate_handler![
                state,create_goal,run_demo,decide_approval,configure_team,edit_milestone
            ])
            .setup(move |app|{
                // Unique bundle identifier makes this different from both the
                // original app and the HTTP demo. No command accepts a path.
                let (parent,preview_name)=match qa_id.as_deref(){
                    Some(id)=>(std::env::temp_dir(),format!("agent-workbench-native-qa-{id}")),
                    None=>(app.path().app_local_data_dir()
                        .map_err(|_|BridgeError::new(500,"无法定位 Rust 桌面专用数据目录。"))?,
                        "native-preview-v1".into()),
                };
                ensure_plain_directory(&parent)
                    .map_err(|_|BridgeError::new(500,"无法创建 Rust 桌面专用数据目录。"))?;
                let preview=parent.join(preview_name);
                ensure_plain_directory(&preview)
                    .map_err(|_|BridgeError::new(500,"无法创建独立桌面预览目录。"))?;
                let webview_profile=preview.join("webview-profile");
                ensure_plain_directory(&webview_profile)
                    .map_err(|_|BridgeError::new(500,"无法创建独立 WebView2 配置目录。"))?;
                let actor=match Actor::start(preview){
                    Ok(actor)=>actor,
                    Err(e)=>{
                        if let Ok(mut slot)=error_slot.lock(){*slot=Some(e.error.clone());}
                        return Err(Box::new(e));
                    }
                };
                if !app.manage(actor){return Err(Box::new(BridgeError::new(500,"无法启动独立工作台。")));}
                WebviewWindowBuilder::new(app,"main",WebviewUrl::App("index.html".into()))
                    .title(if qa_id.is_some() {"Agent Workbench · Rust 桌面 QA（离线临时数据）"} else {"Agent Workbench · Rust 桌面预览（离线）"})
                    .inner_size(1320.0,850.0)
                    .min_inner_size(860.0,580.0)
                    .data_directory(webview_profile)
                    .use_https_scheme(true)
                    .devtools(false)
                    .drag_and_drop(false)
                    .disable_drag_drop_handler()
                    .on_navigation(|url|bundled_main_url(url.as_str()))
                    .on_new_window(|_,_|NewWindowResponse::Deny)
                    .on_permission_request(|_,_|PermissionResponse::Deny)
                    .build()
                    .map_err(|_|BridgeError::new(500,"无法创建本地窗口，请检查 WebView2 Evergreen Runtime。"))?;
                Ok(())
            })
            .build(tauri::generate_context!())
            .map_err(|_|{
                setup_error.lock().ok().and_then(|slot|slot.clone())
                    .unwrap_or_else(||"无法启动 Rust 桌面预览，请检查 WebView2 Evergreen Runtime 和本地预览数据权限。".into())
            })?;
        app.run(|app, event| {
            if matches!(event, RunEvent::ExitRequested { .. } | RunEvent::Exit) {
                if let Some(actor) = app.try_state::<Actor>() {
                    let _ = actor.shutdown();
                }
            }
        });
        Ok(())
    }

    pub fn show_startup_error(message: &str) {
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
        native::show_startup_error(&e);
        std::process::exit(1);
    }
}
#[cfg(not(windows))]
fn main() {
    eprintln!("This preview is Windows-only; Linux/macOS are supported for actor tests only.");
}

#[cfg(test)]
mod navigation_tests {
    use super::{bundled_main_url, parse_qa_id};
    #[test]
    fn qa_id_is_not_a_path_or_extra_arguments() {
        let parse = |args: &[&str]| parse_qa_id(args.iter().map(std::ffi::OsString::from));
        assert_eq!(parse(&[]).unwrap(), None);
        assert_eq!(
            parse(&["--qa", "Run-123"]).unwrap().as_deref(),
            Some("Run-123")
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

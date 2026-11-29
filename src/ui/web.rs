use crate::engine::OptimizationOrchestrator;
use crate::hardware::models::HardwareProfile;
use crate::modules::{CleanerManager, DebloatManager, StartupManager};
use crate::utils::is_elevated;
use serde::Deserialize;
use std::io::Cursor;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tiny_http::{Header, Method, Response, Server, StatusCode};

#[derive(Deserialize)]
struct CleanRequest {
    ids: Option<Vec<String>>,
}

pub fn launch_gui_window(profile: HardwareProfile) {
    let server = match Server::http("127.0.0.1:0") {
        Ok(s) => s,
        Err(e) => {
            eprintln!("Failed to bind local GUI server: {}", e);
            return;
        }
    };

    let port = server
        .server_addr()
        .to_ip()
        .map(|a| a.port())
        .unwrap_or(8765);
    let target_url = format!("http://127.0.0.1:{}", port);

    // Launch standalone application window via Chrome or Edge or default browser
    let chrome_paths = [
        "C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe",
        "C:\\Program Files (x86)\\Google\\Chrome\\Application\\chrome.exe",
    ];
    let edge_paths = [
        "C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe",
        "C:\\Program Files\\Microsoft\\Edge\\Application\\msedge.exe",
    ];

    let mut launched = false;

    for chrome in chrome_paths {
        if Path::new(chrome).exists()
            && Command::new(chrome)
                .args([
                    &format!("--app={}", target_url),
                    "--window-size=1240,860",
                    "--disable-features=Translate",
                ])
                .spawn()
                .is_ok()
        {
            launched = true;
            break;
        }
    }

    if !launched {
        for edge in edge_paths {
            if Path::new(edge).exists()
                && Command::new(edge)
                    .args([
                        &format!("--app={}", target_url),
                        "--window-size=1240,860",
                    ])
                    .spawn()
                    .is_ok()
            {
                launched = true;
                break;
            }
        }
    }

    if !launched {
        let _ = Command::new("cmd")
            .args(["/c", "start", &target_url])
            .spawn();
    }

    run_server_loop(server, profile);
}

fn run_server_loop(server: Server, profile: HardwareProfile) {
    let orchestrator = Arc::new(OptimizationOrchestrator::new(profile.clone()));
    let html_content = include_str!("../assets/dashboard.html");
    let is_admin = is_elevated();
    let pending_exit = Arc::new(AtomicBool::new(false));

    for mut request in server.incoming_requests() {
        let url = request.url().to_string();
        let method = request.method().clone();

        let json_header =
            Header::from_bytes(&b"Content-Type"[..], &b"application/json"[..]).unwrap();
        let html_header =
            Header::from_bytes(&b"Content-Type"[..], &b"text/html; charset=utf-8"[..]).unwrap();

        if (url == "/" || url.starts_with("/?")) && method == Method::Get {
            pending_exit.store(false, Ordering::SeqCst);
            let response = Response::new(
                StatusCode(200),
                vec![html_header],
                Cursor::new(html_content),
                Some(html_content.len()),
                None,
            );
            let _ = request.respond(response);
            continue;
        }

        if url == "/api/meta" && method == Method::Get {
            let json = serde_json::json!({
                "is_admin": is_admin,
                "version": env!("CARGO_PKG_VERSION"),
            })
            .to_string();
            let response = Response::new(
                StatusCode(200),
                vec![json_header],
                Cursor::new(json.clone()),
                Some(json.len()),
                None,
            );
            let _ = request.respond(response);
            continue;
        }

        if url == "/api/profile" && method == Method::Get {
            let json = serde_json::to_string(&profile).unwrap_or_else(|_| "{}".into());
            let response = Response::new(
                StatusCode(200),
                vec![json_header],
                Cursor::new(json.clone()),
                Some(json.len()),
                None,
            );
            let _ = request.respond(response);
            continue;
        }

        if url == "/api/tweaks" && method == Method::Get {
            let tweaks = orchestrator.get_tweak_infos();
            let json = serde_json::to_string(&tweaks).unwrap_or_else(|_| "[]".into());
            let response = Response::new(
                StatusCode(200),
                vec![json_header],
                Cursor::new(json.clone()),
                Some(json.len()),
                None,
            );
            let _ = request.respond(response);
            continue;
        }

        if url.starts_with("/api/apply-tweak") && method == Method::Post {
            let tweak_id = url.split("id=").nth(1).unwrap_or("");
            let result = orchestrator.apply_tweak_by_id(tweak_id);
            let status_code = if result.is_ok() { 200 } else { 400 };
            let json = match result {
                Ok(_) => r#"{"status":"ok"}"#.to_string(),
                Err(e) => serde_json::json!({"status": "error", "message": e}).to_string(),
            };
            let response = Response::new(
                StatusCode(status_code),
                vec![json_header],
                Cursor::new(json.clone()),
                Some(json.len()),
                None,
            );
            let _ = request.respond(response);
            continue;
        }

        if url.starts_with("/api/revert-tweak") && method == Method::Post {
            let tweak_id = url.split("id=").nth(1).unwrap_or("");
            let result = orchestrator.revert_tweak_by_id(tweak_id);
            let status_code = if result.is_ok() { 200 } else { 400 };
            let json = match result {
                Ok(_) => r#"{"status":"ok"}"#.to_string(),
                Err(e) => serde_json::json!({"status": "error", "message": e}).to_string(),
            };
            let response = Response::new(
                StatusCode(status_code),
                vec![json_header],
                Cursor::new(json.clone()),
                Some(json.len()),
                None,
            );
            let _ = request.respond(response);
            continue;
        }

        if url.starts_with("/api/rollback-all") && method == Method::Post {
            let count = orchestrator.rollback_all().unwrap_or(0);
            let json = format!(r#"{{"status": "ok", "count": {}}}"#, count);
            let response = Response::new(
                StatusCode(200),
                vec![json_header],
                Cursor::new(json.clone()),
                Some(json.len()),
                None,
            );
            let _ = request.respond(response);
            continue;
        }

        if url == "/api/history" && method == Method::Get {
            let backups = orchestrator.rollback.list_backups();
            let json = serde_json::to_string(&backups).unwrap_or_else(|_| "[]".into());
            let response = Response::new(
                StatusCode(200),
                vec![json_header],
                Cursor::new(json.clone()),
                Some(json.len()),
                None,
            );
            let _ = request.respond(response);
            continue;
        }

        if url == "/api/bloatware" && method == Method::Get {
            let apps = DebloatManager::scan_installed_bloatware();
            let json = serde_json::to_string(&apps).unwrap_or_else(|_| "[]".into());
            let response = Response::new(
                StatusCode(200),
                vec![json_header],
                Cursor::new(json.clone()),
                Some(json.len()),
                None,
            );
            let _ = request.respond(response);
            continue;
        }

        if url.starts_with("/api/purge-bloatware") && method == Method::Post {
            let results = DebloatManager::purge_all_safe_bloatware();
            let json = serde_json::to_string(&serde_json::json!({ "removed": results })).unwrap();
            let response = Response::new(
                StatusCode(200),
                vec![json_header],
                Cursor::new(json.clone()),
                Some(json.len()),
                None,
            );
            let _ = request.respond(response);
            continue;
        }

        if url == "/api/startup" && method == Method::Get {
            let items = StartupManager::get_registered_startup_programs();
            let json = serde_json::to_string(&items).unwrap_or_else(|_| "[]".into());
            let response = Response::new(
                StatusCode(200),
                vec![json_header],
                Cursor::new(json.clone()),
                Some(json.len()),
                None,
            );
            let _ = request.respond(response);
            continue;
        }

        if url == "/api/junk-scan" && method == Method::Get {
            let junk = CleanerManager::scan_junk();
            let json = serde_json::to_string(&junk).unwrap_or_else(|_| "[]".into());
            let response = Response::new(
                StatusCode(200),
                vec![json_header],
                Cursor::new(json.clone()),
                Some(json.len()),
                None,
            );
            let _ = request.respond(response);
            continue;
        }

        if url.starts_with("/api/junk-clean") && method == Method::Post {
            let mut body = String::new();
            let _ = request.as_reader().read_to_string(&mut body);

            let filter_ids: Option<Vec<String>> = if let Some(single_id) = url.split("id=").nth(1)
            {
                if !single_id.is_empty() {
                    Some(vec![single_id.to_string()])
                } else {
                    None
                }
            } else if !body.trim().is_empty() {
                serde_json::from_str::<CleanRequest>(&body)
                    .ok()
                    .and_then(|r| r.ids)
            } else {
                None
            };

            let res = CleanerManager::clean_categories(filter_ids.as_deref());
            let json = serde_json::to_string(&res).unwrap_or_else(|_| "{}".into());
            let response = Response::new(
                StatusCode(200),
                vec![json_header],
                Cursor::new(json.clone()),
                Some(json.len()),
                None,
            );
            let _ = request.respond(response);
            continue;
        }

        if url == "/api/shutdown" && method == Method::Post {
            pending_exit.store(true, Ordering::SeqCst);
            let exit_flag = Arc::clone(&pending_exit);
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(1200));
                if exit_flag.load(Ordering::SeqCst) {
                    std::process::exit(0);
                }
            });
            let _ = request.respond(Response::empty(StatusCode(204)));
            continue;
        }

        let _ = request.respond(Response::empty(StatusCode(404)));
    }
}

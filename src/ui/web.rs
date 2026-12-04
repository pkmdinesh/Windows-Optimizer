use crate::engine::OptimizationOrchestrator;
use crate::hardware::models::HardwareProfile;
use crate::modules::{CleanerManager, DebloatManager, StartupManager};
use crate::utils::{is_elevated, relaunch_as_admin};
use serde::Deserialize;
use std::io::Cursor;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use sysinfo::{CpuRefreshKind, MemoryRefreshKind, RefreshKind, System};
use tiny_http::{Header, Method, Response, Server, StatusCode};

#[derive(Deserialize)]
struct CleanRequest {
    ids: Option<Vec<String>>,
}

#[derive(Deserialize)]
struct StartupToggleRequest {
    location: String,
    name: String,
    enabled: bool,
}

#[derive(Deserialize)]
struct RollbackOneRequest {
    session_id: String,
    tweak_id: String,
}

#[derive(Deserialize)]
struct RemoveBloatRequest {
    pattern: String,
}

fn percent_decode(input: &str) -> String {
    let mut out = Vec::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(b) = u8::from_str_radix(hex, 16) {
                    out.push(b);
                    i += 3;
                    continue;
                }
            }
        } else if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn query_param(url: &str, key: &str) -> Option<String> {
    let query = url.split('?').nth(1)?;
    for pair in query.split('&') {
        let mut kv = pair.splitn(2, '=');
        let k = kv.next()?;
        let v = kv.next().unwrap_or("");
        if k == key {
            return Some(percent_decode(v));
        }
    }
    None
}

fn json_response(status: u16, json: String) -> Response<Cursor<String>> {
    let json_header =
        Header::from_bytes(&b"Content-Type"[..], &b"application/json"[..]).unwrap();
    let len = json.len();
    Response::new(
        StatusCode(status),
        vec![json_header],
        Cursor::new(json),
        Some(len),
        None,
    )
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
                    "--window-size=1260,860",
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
                        "--window-size=1260,860",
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
    let mut metrics_sys = System::new_with_specifics(
        RefreshKind::new()
            .with_cpu(CpuRefreshKind::everything())
            .with_memory(MemoryRefreshKind::everything()),
    );

    for mut request in server.incoming_requests() {
        let url = request.url().to_string();
        let method = request.method().clone();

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
            let _ = request.respond(json_response(200, json));
            continue;
        }

        if url == "/api/elevate" && method == Method::Post {
            match relaunch_as_admin() {
                Ok(_) => {
                    let _ = request.respond(json_response(200, r#"{"status":"ok"}"#.to_string()));
                    std::thread::spawn(|| {
                        std::thread::sleep(Duration::from_millis(300));
                        std::process::exit(0);
                    });
                }
                Err(e) => {
                    let json = serde_json::json!({"status": "error", "message": e}).to_string();
                    let _ = request.respond(json_response(400, json));
                }
            }
            continue;
        }

        if url == "/api/profile" && method == Method::Get {
            let json = serde_json::to_string(&profile).unwrap_or_else(|_| "{}".into());
            let _ = request.respond(json_response(200, json));
            continue;
        }

        if url == "/api/metrics" && method == Method::Get {
            metrics_sys.refresh_cpu();
            metrics_sys.refresh_memory();
            let cpu_usage = metrics_sys.global_cpu_info().cpu_usage();
            let total_mb = metrics_sys.total_memory() / (1024 * 1024);
            let avail_mb = metrics_sys.available_memory() / (1024 * 1024);
            let json = serde_json::json!({
                "cpu_usage_pct": cpu_usage,
                "ram_total_mb": total_mb,
                "ram_available_mb": avail_mb,
                "ram_used_pct": if total_mb > 0 { ((total_mb - avail_mb) as f64 / total_mb as f64) * 100.0 } else { 0.0 }
            })
            .to_string();
            let _ = request.respond(json_response(200, json));
            continue;
        }

        if url == "/api/tweaks" && method == Method::Get {
            let tweaks = orchestrator.get_tweak_infos();
            let json = serde_json::to_string(&tweaks).unwrap_or_else(|_| "[]".into());
            let _ = request.respond(json_response(200, json));
            continue;
        }

        if url.starts_with("/api/apply-tweak") && method == Method::Post {
            let tweak_id = query_param(&url, "id").unwrap_or_default();
            let result = orchestrator.apply_tweak_by_id(&tweak_id);
            let (code, json) = match result {
                Ok(_) => (200, r#"{"status":"ok"}"#.to_string()),
                Err(e) => (
                    400,
                    serde_json::json!({"status": "error", "message": e}).to_string(),
                ),
            };
            let _ = request.respond(json_response(code, json));
            continue;
        }

        if url.starts_with("/api/revert-tweak") && method == Method::Post {
            let tweak_id = query_param(&url, "id").unwrap_or_default();
            let result = orchestrator.revert_tweak_by_id(&tweak_id);
            let (code, json) = match result {
                Ok(_) => (200, r#"{"status":"ok"}"#.to_string()),
                Err(e) => (
                    400,
                    serde_json::json!({"status": "error", "message": e}).to_string(),
                ),
            };
            let _ = request.respond(json_response(code, json));
            continue;
        }

        if url.starts_with("/api/rollback-all") && method == Method::Post {
            let (code, json) = match orchestrator.rollback_all() {
                Ok(count) => (200, format!(r#"{{"status": "ok", "count": {}}}"#, count)),
                Err(e) => (
                    400,
                    serde_json::json!({"status": "error", "message": e}).to_string(),
                ),
            };
            let _ = request.respond(json_response(code, json));
            continue;
        }

        if url == "/api/rollback-one" && method == Method::Post {
            let mut body = String::new();
            let _ = request.as_reader().read_to_string(&mut body);
            let res = match serde_json::from_str::<RollbackOneRequest>(&body) {
                Ok(req) => orchestrator
                    .rollback
                    .rollback_one(&req.session_id, &req.tweak_id),
                Err(_) => Err("Invalid request body".to_string()),
            };
            let (code, json) = match res {
                Ok(_) => (200, r#"{"status":"ok"}"#.to_string()),
                Err(e) => (
                    400,
                    serde_json::json!({"status": "error", "message": e}).to_string(),
                ),
            };
            let _ = request.respond(json_response(code, json));
            continue;
        }

        if url == "/api/history" && method == Method::Get {
            let backups = orchestrator.rollback.list_backups();
            let json = serde_json::to_string(&backups).unwrap_or_else(|_| "[]".into());
            let _ = request.respond(json_response(200, json));
            continue;
        }

        if url == "/api/bloatware" && method == Method::Get {
            let apps = DebloatManager::scan_installed_bloatware();
            let json = serde_json::to_string(&apps).unwrap_or_else(|_| "[]".into());
            let _ = request.respond(json_response(200, json));
            continue;
        }

        if url == "/api/remove-bloatware" && method == Method::Post {
            let mut body = String::new();
            let _ = request.as_reader().read_to_string(&mut body);
            let res = match serde_json::from_str::<RemoveBloatRequest>(&body) {
                Ok(req) => DebloatManager::remove_package(&req.pattern),
                Err(_) => Err("Invalid request body".to_string()),
            };
            let (code, json) = match res {
                Ok(msg) => (200, serde_json::json!({"status": "ok", "message": msg}).to_string()),
                Err(e) => (400, serde_json::json!({"status": "error", "message": e}).to_string()),
            };
            let _ = request.respond(json_response(code, json));
            continue;
        }

        if url.starts_with("/api/purge-bloatware") && method == Method::Post {
            let results = DebloatManager::purge_all_safe_bloatware();
            let json = serde_json::to_string(&serde_json::json!({ "removed": results })).unwrap();
            let _ = request.respond(json_response(200, json));
            continue;
        }

        if url == "/api/startup" && method == Method::Get {
            let items = StartupManager::get_registered_startup_programs();
            let json = serde_json::to_string(&items).unwrap_or_else(|_| "[]".into());
            let _ = request.respond(json_response(200, json));
            continue;
        }

        if url == "/api/startup-toggle" && method == Method::Post {
            let mut body = String::new();
            let _ = request.as_reader().read_to_string(&mut body);
            let res = match serde_json::from_str::<StartupToggleRequest>(&body) {
                Ok(req) => StartupManager::set_startup_enabled(&req.location, &req.name, req.enabled),
                Err(_) => Err("Invalid request body".to_string()),
            };
            let (code, json) = match res {
                Ok(_) => (200, r#"{"status":"ok"}"#.to_string()),
                Err(e) => (
                    400,
                    serde_json::json!({"status": "error", "message": e}).to_string(),
                ),
            };
            let _ = request.respond(json_response(code, json));
            continue;
        }

        if url == "/api/junk-scan" && method == Method::Get {
            let junk = CleanerManager::scan_junk();
            let json = serde_json::to_string(&junk).unwrap_or_else(|_| "[]".into());
            let _ = request.respond(json_response(200, json));
            continue;
        }

        if url.starts_with("/api/junk-clean") && method == Method::Post {
            let mut body = String::new();
            let _ = request.as_reader().read_to_string(&mut body);

            let filter_ids: Option<Vec<String>> = if let Some(single_id) = query_param(&url, "id")
            {
                if !single_id.is_empty() {
                    Some(vec![single_id])
                } else {
                    None
                }
            } else if !body.trim().is_empty() {
                match serde_json::from_str::<CleanRequest>(&body) {
                    Ok(r) => r.ids,
                    Err(_) => {
                        let _ = request.respond(json_response(
                            400,
                            r#"{"status":"error","message":"Invalid JSON request body"}"#
                                .to_string(),
                        ));
                        continue;
                    }
                }
            } else {
                None
            };

            let res = CleanerManager::clean_categories(filter_ids.as_deref());
            let json = serde_json::to_string(&res).unwrap_or_else(|_| "{}".into());
            let _ = request.respond(json_response(200, json));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_query_param_and_decode() {
        let url = "/api/junk-clean?id=user_temp&note=hello%20world";
        assert_eq!(query_param(url, "id").as_deref(), Some("user_temp"));
        assert_eq!(query_param(url, "note").as_deref(), Some("hello world"));
        assert_eq!(query_param(url, "missing"), None);
    }
}

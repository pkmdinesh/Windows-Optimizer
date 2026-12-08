use crate::engine::OptimizationOrchestrator;
use crate::hardware::models::HardwareProfile;
use crate::modules::{CleanerManager, DebloatManager, StartupManager};
use crate::utils::{is_elevated, relaunch_as_admin, silent_cmd};
use serde::{Deserialize, Serialize};
use std::io::Cursor;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use sysinfo::{CpuRefreshKind, MemoryRefreshKind, RefreshKind, System};
use tiny_http::{Header, Method, Request, Response, Server, StatusCode};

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

#[derive(Deserialize)]
struct PowerPlanRequest {
    guid: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
struct PowerPlanInfo {
    guid: String,
    name: String,
    is_active: bool,
}

fn is_valid_guid(s: &str) -> bool {
    let parts: Vec<&str> = s.split('-').collect();
    if parts.len() != 5 {
        return false;
    }
    let expected_lens = [8, 4, 4, 4, 12];
    parts
        .iter()
        .zip(expected_lens.iter())
        .all(|(p, &len)| p.len() == len && p.chars().all(|c| c.is_ascii_hexdigit()))
}

fn parse_power_plans(output: &str) -> Vec<PowerPlanInfo> {
    let mut plans = Vec::new();
    for line in output.lines() {
        let trimmed = line.trim();
        // Matches: Power Scheme GUID: 381b4222-f694-41f0-9685-ff5bb260df2e  (Balanced) *
        if let Some(after_colon) = trimmed.split(':').nth(1) {
            let after_colon = after_colon.trim();
            let guid = after_colon.split_whitespace().next().unwrap_or("");
            if !is_valid_guid(guid) {
                continue;
            }
            let is_active = after_colon.ends_with('*');
            let name = if let (Some(start), Some(end)) = (after_colon.find('('), after_colon.rfind(')')) {
                if end > start {
                    after_colon[start + 1..end].trim().to_string()
                } else {
                    guid.to_string()
                }
            } else {
                guid.to_string()
            };
            plans.push(PowerPlanInfo {
                guid: guid.to_string(),
                name,
                is_active,
            });
        }
    }
    plans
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
    let profile_arc = Arc::new(profile);
    let is_admin = is_elevated();
    let pending_exit = Arc::new(AtomicBool::new(false));
    let metrics_sys = Arc::new(Mutex::new(System::new_with_specifics(
        RefreshKind::new()
            .with_cpu(CpuRefreshKind::everything())
            .with_memory(MemoryRefreshKind::everything()),
    )));

    for request in server.incoming_requests() {
        let orchestrator = Arc::clone(&orchestrator);
        let profile_arc = Arc::clone(&profile_arc);
        let pending_exit = Arc::clone(&pending_exit);
        let metrics_sys = Arc::clone(&metrics_sys);
        std::thread::spawn(move || {
            handle_request(
                request,
                &orchestrator,
                &profile_arc,
                is_admin,
                &pending_exit,
                &metrics_sys,
            );
        });
    }
}

fn handle_request(
    mut request: Request,
    orchestrator: &OptimizationOrchestrator,
    profile: &HardwareProfile,
    is_admin: bool,
    pending_exit: &Arc<AtomicBool>,
    metrics_sys: &Arc<Mutex<System>>,
) {
    let url = request.url().to_string();
    let method = request.method().clone();

    let html_content = include_str!("../assets/dashboard.html");
    let logo_svg = include_str!("../assets/logo.svg");
    let icon_ico = include_bytes!("../assets/winopt.ico");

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
        return;
    }

    if url == "/logo.svg" && method == Method::Get {
        let svg_header =
            Header::from_bytes(&b"Content-Type"[..], &b"image/svg+xml; charset=utf-8"[..]).unwrap();
        let response = Response::new(
            StatusCode(200),
            vec![svg_header],
            Cursor::new(logo_svg),
            Some(logo_svg.len()),
            None,
        );
        let _ = request.respond(response);
        return;
    }

    if url == "/favicon.ico" && method == Method::Get {
        let ico_header =
            Header::from_bytes(&b"Content-Type"[..], &b"image/x-icon"[..]).unwrap();
        let response = Response::new(
            StatusCode(200),
            vec![ico_header],
            Cursor::new(icon_ico.as_slice()),
            Some(icon_ico.len()),
            None,
        );
        let _ = request.respond(response);
        return;
    }

    if url == "/api/meta" && method == Method::Get {
        let json = serde_json::json!({
            "is_admin": is_admin,
            "version": env!("CARGO_PKG_VERSION"),
        })
        .to_string();
        let _ = request.respond(json_response(200, json));
        return;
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
        return;
    }

    if url == "/api/profile" && method == Method::Get {
        let json = serde_json::to_string(profile).unwrap_or_else(|_| "{}".into());
        let _ = request.respond(json_response(200, json));
        return;
    }

    if url == "/api/metrics" && method == Method::Get {
        let (cpu_usage, total_mb, avail_mb) = if let Ok(mut sys) = metrics_sys.lock() {
            sys.refresh_cpu();
            sys.refresh_memory();
            (
                sys.global_cpu_info().cpu_usage(),
                sys.total_memory() / (1024 * 1024),
                sys.available_memory() / (1024 * 1024),
            )
        } else {
            (0.0, 0, 0)
        };
        let json = serde_json::json!({
            "cpu_usage_pct": cpu_usage,
            "ram_total_mb": total_mb,
            "ram_available_mb": avail_mb,
            "ram_used_pct": if total_mb > 0 { ((total_mb - avail_mb) as f64 / total_mb as f64) * 100.0 } else { 0.0 }
        })
        .to_string();
        let _ = request.respond(json_response(200, json));
        return;
    }

    if url == "/api/boost" && method == Method::Post {
        let res = CleanerManager::boost_memory_and_network();
        let json = serde_json::to_string(&res).unwrap_or_else(|_| "{}".into());
        let _ = request.respond(json_response(200, json));
        return;
    }

    if url == "/api/power-plans" && method == Method::Get {
        let plans = if let Ok(out) = silent_cmd("powercfg").args(["/list"]).output() {
            let text = String::from_utf8_lossy(&out.stdout);
            parse_power_plans(&text)
        } else {
            Vec::new()
        };
        let json = serde_json::to_string(&plans).unwrap_or_else(|_| "[]".into());
        let _ = request.respond(json_response(200, json));
        return;
    }

    if url == "/api/power-plan" && method == Method::Post {
        let mut body = String::new();
        let _ = request.as_reader().read_to_string(&mut body);
        let res = match serde_json::from_str::<PowerPlanRequest>(&body) {
            Ok(req) if is_valid_guid(&req.guid) => {
                crate::utils::run_checked("powercfg", &["/setactive", &req.guid])
                    .map(|_| "Power plan activated.".to_string())
            }
            Ok(_) => Err("Invalid power plan GUID.".to_string()),
            Err(_) => Err("Invalid request body".to_string()),
        };
        let (code, json) = match res {
            Ok(msg) => (200, serde_json::json!({"status": "ok", "message": msg}).to_string()),
            Err(e) => (400, serde_json::json!({"status": "error", "message": e}).to_string()),
        };
        let _ = request.respond(json_response(code, json));
        return;
    }

    if url == "/api/tweaks" && method == Method::Get {
        let tweaks = orchestrator.get_tweak_infos();
        let json = serde_json::to_string(&tweaks).unwrap_or_else(|_| "[]".into());
        let _ = request.respond(json_response(200, json));
        return;
    }

    if url == "/api/apply-safe-preset" && method == Method::Post {
        let (code, json) = match orchestrator.apply_safe_preset() {
            Ok(count) => (200, serde_json::json!({"status": "ok", "count": count}).to_string()),
            Err(e) => (400, serde_json::json!({"status": "error", "message": e}).to_string()),
        };
        let _ = request.respond(json_response(code, json));
        return;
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
        return;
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
        return;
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
        return;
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
        return;
    }

    if url == "/api/history" && method == Method::Get {
        let backups = orchestrator.rollback.list_backups();
        let json = serde_json::to_string(&backups).unwrap_or_else(|_| "[]".into());
        let _ = request.respond(json_response(200, json));
        return;
    }

    if url == "/api/bloatware" && method == Method::Get {
        let apps = DebloatManager::scan_installed_bloatware();
        let json = serde_json::to_string(&apps).unwrap_or_else(|_| "[]".into());
        let _ = request.respond(json_response(200, json));
        return;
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
        return;
    }

    if url.starts_with("/api/purge-bloatware") && method == Method::Post {
        let results = DebloatManager::purge_all_safe_bloatware();
        let json = serde_json::to_string(&serde_json::json!({ "removed": results })).unwrap();
        let _ = request.respond(json_response(200, json));
        return;
    }

    if url == "/api/startup" && method == Method::Get {
        let items = StartupManager::get_registered_startup_programs();
        let json = serde_json::to_string(&items).unwrap_or_else(|_| "[]".into());
        let _ = request.respond(json_response(200, json));
        return;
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
        return;
    }

    if url == "/api/junk-scan" && method == Method::Get {
        let junk = CleanerManager::scan_junk();
        let json = serde_json::to_string(&junk).unwrap_or_else(|_| "[]".into());
        let _ = request.respond(json_response(200, json));
        return;
    }

    if url.starts_with("/api/junk-clean") && method == Method::Post {
        let mut body = String::new();
        let _ = request.as_reader().read_to_string(&mut body);

        let filter_ids: Option<Vec<String>> = if let Some(single_id) = query_param(&url, "id") {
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
                        r#"{"status":"error","message":"Invalid JSON request body"}"#.to_string(),
                    ));
                    return;
                }
            }
        } else {
            None
        };

        let res = CleanerManager::clean_categories(filter_ids.as_deref());
        let json = serde_json::to_string(&res).unwrap_or_else(|_| "{}".into());
        let _ = request.respond(json_response(200, json));
        return;
    }

    if url == "/api/shutdown" && method == Method::Post {
        pending_exit.store(true, Ordering::SeqCst);
        let exit_flag = Arc::clone(pending_exit);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(1200));
            if exit_flag.load(Ordering::SeqCst) {
                std::process::exit(0);
            }
        });
        let _ = request.respond(Response::empty(StatusCode(204)));
        return;
    }

    let _ = request.respond(Response::empty(StatusCode(404)));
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

    #[test]
    fn test_guid_validation_and_power_plan_parser() {
        assert!(is_valid_guid("381b4222-f694-41f0-9685-ff5bb260df2e"));
        assert!(!is_valid_guid("381b4222-f694-41f0-9685-ff5bb260df2e; calc"));
        assert!(!is_valid_guid("not-a-guid"));

        let sample = "\
Existing Power Schemes (* Active)
-----------------------------------
Power Scheme GUID: 381b4222-f694-41f0-9685-ff5bb260df2e  (Balanced) *
Power Scheme GUID: 8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c  (High performance)
";
        let plans = parse_power_plans(sample);
        assert_eq!(plans.len(), 2);
        assert_eq!(plans[0].name, "Balanced");
        assert!(plans[0].is_active);
        assert_eq!(plans[1].name, "High performance");
        assert!(!plans[1].is_active);
    }

    fn http_roundtrip(addr: std::net::SocketAddr, req: &str) -> (u16, String, Vec<u8>) {
        use std::io::{Read, Write};
        let mut stream = std::net::TcpStream::connect(addr).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        stream.write_all(req.as_bytes()).unwrap();
        let mut buf = Vec::new();
        stream.read_to_end(&mut buf).unwrap();

        let split_pos = buf
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .expect("HTTP response should contain header/body separator");
        let headers = String::from_utf8_lossy(&buf[..split_pos]).to_string();
        let status = headers
            .lines()
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or(0);
        let body = buf[split_pos + 4..].to_vec();
        (status, headers, body)
    }

    #[test]
    fn test_http_server_routes_and_boost() {
        let server = Server::http("127.0.0.1:0").unwrap();
        let addr = server.server_addr().to_ip().unwrap();

        let profile = crate::hardware::HardwareProfiler::collect_profile();
        let orchestrator = Arc::new(OptimizationOrchestrator::new(profile.clone()));
        let profile_arc = Arc::new(profile);
        let pending_exit = Arc::new(AtomicBool::new(false));
        let metrics_sys = Arc::new(Mutex::new(System::new_with_specifics(
            RefreshKind::new()
                .with_cpu(CpuRefreshKind::everything())
                .with_memory(MemoryRefreshKind::everything()),
        )));

        let handle = std::thread::spawn(move || {
            for request in server.incoming_requests().take(11) {
                handle_request(
                    request,
                    &orchestrator,
                    &profile_arc,
                    false,
                    &pending_exit,
                    &metrics_sys,
                );
            }
        });

        let (status, headers, body) = http_roundtrip(
            addr,
            "GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
        );
        assert_eq!(status, 200);
        assert!(headers.contains("text/html"));
        assert!(String::from_utf8_lossy(&body).contains("WinOpt"));

        let (status, headers, body) = http_roundtrip(
            addr,
            "GET /logo.svg HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
        );
        assert_eq!(status, 200);
        assert!(headers.contains("image/svg+xml"));
        assert!(String::from_utf8_lossy(&body).contains("<svg"));

        let (status, headers, body) = http_roundtrip(
            addr,
            "GET /favicon.ico HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
        );
        assert_eq!(status, 200);
        assert!(headers.contains("image/x-icon"));
        assert!(body.starts_with(&[0x00, 0x00, 0x01, 0x00]));

        let (status, _, body) = http_roundtrip(
            addr,
            "GET /api/meta HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
        );
        assert_eq!(status, 200);
        let meta: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(meta["version"], "0.2.0");

        let (status, _, body) = http_roundtrip(
            addr,
            "GET /api/profile HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
        );
        assert_eq!(status, 200);
        let prof: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert!(prof["os"]["name"].is_string());

        let (status, _, body) = http_roundtrip(
            addr,
            "GET /api/metrics HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
        );
        assert_eq!(status, 200);
        let metrics: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert!(metrics["cpu_usage_pct"].is_number());
        assert!(metrics["ram_used_pct"].is_number());

        let (status, _, body) = http_roundtrip(
            addr,
            "GET /api/tweaks HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
        );
        assert_eq!(status, 200);
        let tweaks: Vec<serde_json::Value> = serde_json::from_slice(&body).unwrap();
        assert!(tweaks.iter().any(|t| t["id"] == "disable_lockscreen_tips"));
        assert!(tweaks.iter().any(|t| t["id"] == "disable_tailored_experiences"));
        assert!(tweaks.iter().any(|t| t["id"] == "enable_taskbar_end_task"));

        let (status, _, body) = http_roundtrip(
            addr,
            "GET /api/power-plans HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
        );
        assert_eq!(status, 200);
        let plans: Vec<serde_json::Value> = serde_json::from_slice(&body).unwrap();
        assert!(!plans.is_empty());

        let bad_payload = r#"{"guid":"not-a-guid"}"#;
        let bad_req = format!(
            "POST /api/power-plan HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            bad_payload.len(),
            bad_payload
        );
        let (status, _, _) = http_roundtrip(addr, &bad_req);
        assert_eq!(status, 400);

        let (status, _, body) = http_roundtrip(
            addr,
            "POST /api/boost HTTP/1.1\r\nHost: localhost\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        );
        assert_eq!(status, 200);
        let boost: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert!(boost["processes_trimmed"].as_u64().unwrap_or(0) > 0);
        assert!(boost["dns_flushed"].as_bool().unwrap_or(false));

        let (status, _, _) = http_roundtrip(
            addr,
            "GET /nonexistent HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
        );
        assert_eq!(status, 404);

        handle.join().unwrap();
    }
}

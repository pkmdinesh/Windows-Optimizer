use crate::engine::tweak::*;
use crate::safety::rollback::{OptimizationBackup, RollbackManager};
use crate::utils::{run_checked, silent_cmd};
use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ};
use winreg::RegKey;

pub fn get_telemetry_tweaks() -> Vec<Tweak> {
    vec![
        Tweak {
            id: "telemetry_datacollection",
            name: "Disable Diagnostic Telemetry Collection",
            description: "Restricts Windows Diagnostic Data transmission to basic minimum or security level.",
            category: TweakCategory::Privacy,
            risk_level: RiskLevel::Safe,
            is_applicable: |_| true,
            check_status: || {
                let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
                if let Ok(key) = hklm.open_subkey_with_flags("SOFTWARE\\Policies\\Microsoft\\Windows\\DataCollection", KEY_READ) {
                    if let Ok(val) = key.get_value::<u32, _>("AllowTelemetry") {
                        return val == 0 || val == 1;
                    }
                }
                false
            },
            apply: |rb, session_id| {
                let subkey = "SOFTWARE\\Policies\\Microsoft\\Windows\\DataCollection";
                let snap1 = RollbackManager::snapshot_registry_value("HKLM", subkey, "AllowTelemetry");
                let snap2 = RollbackManager::snapshot_registry_value("HKLM", subkey, "DisableDiagnosticDataViewer");

                let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
                let (key, _) = hklm.create_subkey(subkey).map_err(|e| e.to_string())?;
                key.set_value("AllowTelemetry", &0u32).map_err(|e| e.to_string())?;
                key.set_value("DisableDiagnosticDataViewer", &1u32).map_err(|e| e.to_string())?;

                rb.save_backup(&OptimizationBackup {
                    session_id: session_id.to_string(),
                    timestamp: chrono::Local::now().to_rfc3339(),
                    tweak_id: "telemetry_datacollection".to_string(),
                    description: "Disable Diagnostic Telemetry Collection".to_string(),
                    registry_snapshots: vec![snap1, snap2],
                    service_snapshots: vec![],
                })?;

                Ok(())
            },
            revert: |rb| rb.revert_by_tweak_id("telemetry_datacollection"),
        },
        Tweak {
            id: "telemetry_services",
            name: "Disable Telemetry & Diagnostic Tracking Services",
            description: "Sets Connected User Experiences and Telemetry (DiagTrack) and WAP push services to Manual/Disabled.",
            category: TweakCategory::Privacy,
            risk_level: RiskLevel::Safe,
            is_applicable: |_| true,
            check_status: || {
                let out = silent_cmd("powershell")
                    .args(["-NoProfile", "-Command", "(Get-Service -Name 'DiagTrack' -ErrorAction SilentlyContinue).StartType"])
                    .output();
                if let Ok(o) = out {
                    let s = String::from_utf8_lossy(&o.stdout).trim().to_string();
                    return s == "Disabled" || s == "Manual";
                }
                false
            },
            apply: |rb, session_id| {
                let svc_snap1 = RollbackManager::snapshot_service("DiagTrack");
                let svc_snap2 = RollbackManager::snapshot_service("dmwappushservice");

                // Stop and disable DiagTrack (sc.exe requires space after start=)
                let _ = silent_cmd("sc.exe").args(["stop", "DiagTrack"]).output();
                run_checked("sc.exe", &["config", "DiagTrack", "start=", "disabled"])?;

                // Stop and disable dmwappushservice
                let _ = silent_cmd("sc.exe").args(["stop", "dmwappushservice"]).output();
                let _ = silent_cmd("sc.exe").args(["config", "dmwappushservice", "start=", "disabled"]).output();

                rb.save_backup(&OptimizationBackup {
                    session_id: session_id.to_string(),
                    timestamp: chrono::Local::now().to_rfc3339(),
                    tweak_id: "telemetry_services".to_string(),
                    description: "Disable Telemetry & Diagnostic Tracking Services".to_string(),
                    registry_snapshots: vec![],
                    service_snapshots: vec![svc_snap1, svc_snap2],
                })?;

                Ok(())
            },
            revert: |rb| rb.revert_by_tweak_id("telemetry_services"),
        },
        Tweak {
            id: "disable_advertising_id",
            name: "Disable Windows Advertising ID",
            description: "Stops applications from tracking user activities for targeted advertising.",
            category: TweakCategory::Privacy,
            risk_level: RiskLevel::Safe,
            is_applicable: |_| true,
            check_status: || {
                let hkcu = RegKey::predef(HKEY_CURRENT_USER);
                if let Ok(key) = hkcu.open_subkey("Software\\Microsoft\\Windows\\CurrentVersion\\AdvertisingInfo") {
                    if let Ok(val) = key.get_value::<u32, _>("Enabled") {
                        return val == 0;
                    }
                }
                false
            },
            apply: |rb, session_id| {
                let subkey = "Software\\Microsoft\\Windows\\CurrentVersion\\AdvertisingInfo";
                let snap = RollbackManager::snapshot_registry_value("HKCU", subkey, "Enabled");

                let hkcu = RegKey::predef(HKEY_CURRENT_USER);
                let (key, _) = hkcu.create_subkey(subkey).map_err(|e| e.to_string())?;
                key.set_value("Enabled", &0u32).map_err(|e| e.to_string())?;

                rb.save_backup(&OptimizationBackup {
                    session_id: session_id.to_string(),
                    timestamp: chrono::Local::now().to_rfc3339(),
                    tweak_id: "disable_advertising_id".to_string(),
                    description: "Disable Windows Advertising ID".to_string(),
                    registry_snapshots: vec![snap],
                    service_snapshots: vec![],
                })?;

                Ok(())
            },
            revert: |rb| rb.revert_by_tweak_id("disable_advertising_id"),
        },
        Tweak {
            id: "disable_ceip_tasks",
            name: "Disable Customer Experience Improvement Tasks",
            description: "Disables scheduled background tasks for CEIP and compatibility data collection.",
            category: TweakCategory::Privacy,
            risk_level: RiskLevel::Safe,
            is_applicable: |_| true,
            check_status: || {
                let out = silent_cmd("schtasks")
                    .args(["/query", "/tn", "\\Microsoft\\Windows\\Customer Experience Improvement Program\\Consolidator"])
                    .output();
                if let Ok(o) = out {
                    let s = String::from_utf8_lossy(&o.stdout);
                    return s.to_uppercase().contains("DISABLED");
                }
                false
            },
            apply: |_rb, _session_id| {
                let tasks = [
                    "\\Microsoft\\Windows\\Customer Experience Improvement Program\\Consolidator",
                    "\\Microsoft\\Windows\\Customer Experience Improvement Program\\UsbCeip",
                    "\\Microsoft\\Windows\\Application Experience\\Microsoft Compatibility Appraiser",
                    "\\Microsoft\\Windows\\Application Experience\\ProgramDataUpdater",
                    "\\Microsoft\\Windows\\Autochk\\Proxy",
                ];

                let mut any_ok = false;
                let mut last_err = String::new();
                for task in tasks {
                    match run_checked("schtasks", &["/change", "/tn", task, "/disable"]) {
                        Ok(_) => any_ok = true,
                        Err(e) => last_err = e,
                    }
                }
                if !any_ok && !last_err.is_empty() {
                    return Err(last_err);
                }

                Ok(())
            },
            revert: |_rb| {
                let tasks = [
                    "\\Microsoft\\Windows\\Customer Experience Improvement Program\\Consolidator",
                    "\\Microsoft\\Windows\\Customer Experience Improvement Program\\UsbCeip",
                    "\\Microsoft\\Windows\\Application Experience\\Microsoft Compatibility Appraiser",
                    "\\Microsoft\\Windows\\Application Experience\\ProgramDataUpdater",
                    "\\Microsoft\\Windows\\Autochk\\Proxy",
                ];

                let mut any_ok = false;
                let mut last_err = String::new();
                for task in tasks {
                    match run_checked("schtasks", &["/change", "/tn", task, "/enable"]) {
                        Ok(_) => any_ok = true,
                        Err(e) => last_err = e,
                    }
                }
                if !any_ok && !last_err.is_empty() {
                    return Err(last_err);
                }

                Ok(())
            },
        },
        Tweak {
            id: "disable_tailored_experiences",
            name: "Disable Tailored Experiences with Diagnostic Data",
            description: "Prevents Microsoft from using diagnostic data to offer personalized tips, ads, and recommendations.",
            category: TweakCategory::Privacy,
            risk_level: RiskLevel::Safe,
            is_applicable: |_| true,
            check_status: || {
                let hkcu = RegKey::predef(HKEY_CURRENT_USER);
                if let Ok(key) = hkcu.open_subkey("Software\\Microsoft\\Windows\\CurrentVersion\\Privacy") {
                    if let Ok(val) = key.get_value::<u32, _>("TailoredExperiencesWithDiagnosticDataEnabled") {
                        return val == 0;
                    }
                }
                false
            },
            apply: |rb, session_id| {
                let subkey = "Software\\Microsoft\\Windows\\CurrentVersion\\Privacy";
                let snap = RollbackManager::snapshot_registry_value(
                    "HKCU",
                    subkey,
                    "TailoredExperiencesWithDiagnosticDataEnabled",
                );

                let hkcu = RegKey::predef(HKEY_CURRENT_USER);
                let (key, _) = hkcu.create_subkey(subkey).map_err(|e| e.to_string())?;
                key.set_value("TailoredExperiencesWithDiagnosticDataEnabled", &0u32)
                    .map_err(|e| e.to_string())?;

                rb.save_backup(&OptimizationBackup {
                    session_id: session_id.to_string(),
                    timestamp: chrono::Local::now().to_rfc3339(),
                    tweak_id: "disable_tailored_experiences".to_string(),
                    description: "Disable Tailored Experiences with Diagnostic Data".to_string(),
                    registry_snapshots: vec![snap],
                    service_snapshots: vec![],
                })?;

                Ok(())
            },
            revert: |rb| rb.revert_by_tweak_id("disable_tailored_experiences"),
        },
    ]
}

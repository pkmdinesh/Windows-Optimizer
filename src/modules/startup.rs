use crate::engine::tweak::*;
use crate::safety::rollback::{OptimizationBackup, RollbackManager};
use crate::utils::run_checked;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;
use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WRITE, REG_BINARY};
use winreg::{RegKey, RegValue};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StartupProgram {
    pub name: String,
    pub command: String,
    pub location: String, // "HKLM:Run", "HKCU:Run", "HKLM:Run32", "StartupFolder:User", "StartupFolder:Common"
    pub enabled: bool,
}

pub fn get_startup_tweaks() -> Vec<Tweak> {
    vec![
        Tweak {
            id: "disable_startup_delay",
            name: "Disable Windows Desktop Startup Delay",
            description: "Eliminates the artificial 5-10 second delay Windows introduces before launching startup apps.",
            category: TweakCategory::Startup,
            risk_level: RiskLevel::Safe,
            is_applicable: |_| true,
            check_status: || {
                let hkcu = RegKey::predef(HKEY_CURRENT_USER);
                if let Ok(key) = hkcu.open_subkey("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Serialize") {
                    if let Ok(val) = key.get_value::<u32, _>("StartupDelayInMSec") {
                        return val == 0;
                    }
                }
                false
            },
            apply: |rb, session_id| {
                let subkey = "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Serialize";
                let snap = RollbackManager::snapshot_registry_value("HKCU", subkey, "StartupDelayInMSec");

                let hkcu = RegKey::predef(HKEY_CURRENT_USER);
                let (key, _) = hkcu.create_subkey(subkey).map_err(|e| e.to_string())?;
                key.set_value("StartupDelayInMSec", &0u32).map_err(|e| e.to_string())?;

                rb.save_backup(&OptimizationBackup {
                    session_id: session_id.to_string(),
                    timestamp: chrono::Local::now().to_rfc3339(),
                    tweak_id: "disable_startup_delay".to_string(),
                    description: "Disable Windows Desktop Startup Delay".to_string(),
                    registry_snapshots: vec![snap],
                    service_snapshots: vec![],
                })?;

                Ok(())
            },
            revert: |rb| {
                for b in rb.list_backups().into_iter().filter(|b| b.tweak_id == "disable_startup_delay") {
                    rb.rollback_backup(&b)?;
                }
                Ok(())
            },
        },
        Tweak {
            id: "optimize_startup_scheduled_scans",
            name: "Disable Diagnostic Logon Tasks",
            description: "Stops non-critical diagnostic disk analyzers and telemetry schedulers from firing at user logon.",
            category: TweakCategory::Startup,
            risk_level: RiskLevel::Safe,
            is_applicable: |_| true,
            check_status: || {
                if let Ok(out) = crate::utils::silent_cmd("schtasks")
                    .args(["/query", "/tn", "\\Microsoft\\Windows\\DiskDiagnostic\\Microsoft-Windows-DiskDiagnosticDataCollector"])
                    .output()
                {
                    let s = String::from_utf8_lossy(&out.stdout);
                    return s.to_uppercase().contains("DISABLED");
                }
                false
            },
            apply: |_rb, _session_id| {
                let tasks = [
                    "\\Microsoft\\Windows\\DiskDiagnostic\\Microsoft-Windows-DiskDiagnosticDataCollector",
                    "\\Microsoft\\Windows\\DiskCleanup\\SilentCleanup",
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
                    "\\Microsoft\\Windows\\DiskDiagnostic\\Microsoft-Windows-DiskDiagnosticDataCollector",
                ];

                for task in tasks {
                    let _ = run_checked("schtasks", &["/change", "/tn", task, "/enable"]);
                }

                Ok(())
            },
        },
    ]
}

pub struct StartupManager;

impl StartupManager {
    fn is_startup_approved_enabled(hive: RegKey, approved_subkey: &str, name: &str) -> bool {
        if let Ok(key) = hive.open_subkey_with_flags(approved_subkey, KEY_READ) {
            if let Ok(raw) = key.get_raw_value(name) {
                if let Some(&first_byte) = raw.bytes.first() {
                    // Windows StartupApproved: even byte (0x02, 0x06) = enabled; odd (0x03, 0x07) = disabled
                    return first_byte % 2 == 0;
                }
            }
        }
        true
    }

    fn scan_run_key(
        hive: RegKey,
        run_subkey: &str,
        approved_subkey: &str,
        location_label: &str,
        out: &mut Vec<StartupProgram>,
    ) {
        if let Ok(key) = hive.open_subkey_with_flags(run_subkey, KEY_READ) {
            for val in key.enum_values().flatten() {
                if let Ok(cmd) = key.get_value::<String, _>(&val.0) {
                    let enabled = Self::is_startup_approved_enabled(
                        hive.open_subkey_with_flags("", KEY_READ)
                            .unwrap_or_else(|_| RegKey::predef(HKEY_CURRENT_USER)),
                        approved_subkey,
                        &val.0,
                    );
                    out.push(StartupProgram {
                        name: val.0,
                        command: cmd,
                        location: location_label.to_string(),
                        enabled,
                    });
                }
            }
        }
    }

    fn scan_startup_folder(
        folder: PathBuf,
        approved_hive: RegKey,
        approved_subkey: &str,
        location_label: &str,
        out: &mut Vec<StartupProgram>,
    ) {
        if !folder.exists() {
            return;
        }
        if let Ok(entries) = fs::read_dir(&folder) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_file() {
                    let file_name = entry.file_name().to_string_lossy().to_string();
                    if file_name.eq_ignore_ascii_case("desktop.ini") {
                        continue;
                    }
                    let enabled = Self::is_startup_approved_enabled(
                        approved_hive
                            .open_subkey_with_flags("", KEY_READ)
                            .unwrap_or_else(|_| RegKey::predef(HKEY_CURRENT_USER)),
                        approved_subkey,
                        &file_name,
                    );
                    out.push(StartupProgram {
                        name: file_name,
                        command: path.to_string_lossy().to_string(),
                        location: location_label.to_string(),
                        enabled,
                    });
                }
            }
        }
    }

    /// Enumerate all registered autostart programs in Windows Registry & Startup Folders
    pub fn get_registered_startup_programs() -> Vec<StartupProgram> {
        let mut programs = Vec::new();

        Self::scan_run_key(
            RegKey::predef(HKEY_LOCAL_MACHINE),
            "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Run",
            "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run",
            "HKLM:Run",
            &mut programs,
        );

        Self::scan_run_key(
            RegKey::predef(HKEY_LOCAL_MACHINE),
            "SOFTWARE\\WOW6432Node\\Microsoft\\Windows\\CurrentVersion\\Run",
            "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run32",
            "HKLM:Run32",
            &mut programs,
        );

        Self::scan_run_key(
            RegKey::predef(HKEY_CURRENT_USER),
            "Software\\Microsoft\\Windows\\CurrentVersion\\Run",
            "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run",
            "HKCU:Run",
            &mut programs,
        );

        if let Ok(appdata) = std::env::var("APPDATA") {
            let user_startup = PathBuf::from(appdata)
                .join("Microsoft\\Windows\\Start Menu\\Programs\\Startup");
            Self::scan_startup_folder(
                user_startup,
                RegKey::predef(HKEY_CURRENT_USER),
                "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\StartupFolder",
                "StartupFolder:User",
                &mut programs,
            );
        }

        if let Ok(programdata) = std::env::var("PROGRAMDATA") {
            let common_startup = PathBuf::from(programdata)
                .join("Microsoft\\Windows\\Start Menu\\Programs\\Startup");
            Self::scan_startup_folder(
                common_startup,
                RegKey::predef(HKEY_LOCAL_MACHINE),
                "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\StartupFolder",
                "StartupFolder:Common",
                &mut programs,
            );
        }

        programs
    }

    /// Non-destructively enable or disable a startup program via Windows StartupApproved registry
    pub fn set_startup_enabled(location: &str, name: &str, enabled: bool) -> Result<(), String> {
        let (hive, approved_subkey) = match location {
            "HKLM:Run" => (
                RegKey::predef(HKEY_LOCAL_MACHINE),
                "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run",
            ),
            "HKLM:Run32" => (
                RegKey::predef(HKEY_LOCAL_MACHINE),
                "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run32",
            ),
            "HKCU:Run" => (
                RegKey::predef(HKEY_CURRENT_USER),
                "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run",
            ),
            "StartupFolder:User" => (
                RegKey::predef(HKEY_CURRENT_USER),
                "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\StartupFolder",
            ),
            "StartupFolder:Common" => (
                RegKey::predef(HKEY_LOCAL_MACHINE),
                "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\StartupFolder",
            ),
            _ => return Err(format!("Unsupported startup location: {}", location)),
        };

        let (key, _) = hive
            .create_subkey_with_flags(approved_subkey, KEY_WRITE)
            .map_err(|e| format!("Failed to open StartupApproved (may require Admin): {}", e))?;

        let status_byte: u8 = if enabled { 0x02 } else { 0x03 };
        let bytes = vec![
            status_byte,
            0x00,
            0x00,
            0x00,
            0x00,
            0x00,
            0x00,
            0x00,
            0x00,
            0x00,
            0x00,
            0x00,
        ];
        let val = RegValue {
            bytes,
            vtype: REG_BINARY,
        };
        key.set_raw_value(name, &val)
            .map_err(|e| format!("Failed to update startup state: {}", e))?;
        Ok(())
    }
}

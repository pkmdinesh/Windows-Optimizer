use crate::utils::{run_checked, silent_cmd};
use colored::*;
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::PathBuf;
use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
use winreg::RegKey;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum RegValueData {
    Dword(u32),
    String(String),
    None,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegistrySnapshot {
    pub hive: String, // "HKLM" or "HKCU"
    pub subkey: String,
    pub name: String,
    pub existed: bool,
    pub original_data: RegValueData,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServiceSnapshot {
    pub service_name: String,
    pub previous_start_type: String, // "Automatic", "Manual", "Disabled"
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OptimizationBackup {
    pub session_id: String,
    pub timestamp: String,
    pub tweak_id: String,
    pub description: String,
    pub registry_snapshots: Vec<RegistrySnapshot>,
    pub service_snapshots: Vec<ServiceSnapshot>,
}

pub struct RollbackManager {
    backup_dir: PathBuf,
}

impl RollbackManager {
    pub fn new() -> Self {
        let dir = if let Ok(local_app) = std::env::var("LOCALAPPDATA") {
            if !local_app.is_empty() {
                PathBuf::from(local_app).join("WinOpt").join("backups")
            } else {
                PathBuf::from("backups")
            }
        } else {
            PathBuf::from("backups")
        };

        if !dir.exists() {
            let _ = fs::create_dir_all(&dir);
        }
        RollbackManager { backup_dir: dir }
    }

    fn backup_file_path(&self, session_id: &str, tweak_id: &str) -> PathBuf {
        let safe_session: String = session_id
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' })
            .collect();
        let safe_tweak: String = tweak_id
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' })
            .collect();
        self.backup_dir
            .join(format!("backup_{}_{}.json", safe_session, safe_tweak))
    }

    /// Snapshot a registry value prior to changing it
    pub fn snapshot_registry_value(
        hive_str: &str,
        subkey_str: &str,
        value_name: &str,
    ) -> RegistrySnapshot {
        let hive = if hive_str == "HKLM" {
            RegKey::predef(HKEY_LOCAL_MACHINE)
        } else {
            RegKey::predef(HKEY_CURRENT_USER)
        };

        if let Ok(key) = hive.open_subkey(subkey_str) {
            if let Ok(val) = key.get_value::<u32, _>(value_name) {
                return RegistrySnapshot {
                    hive: hive_str.to_string(),
                    subkey: subkey_str.to_string(),
                    name: value_name.to_string(),
                    existed: true,
                    original_data: RegValueData::Dword(val),
                };
            } else if let Ok(val) = key.get_value::<String, _>(value_name) {
                return RegistrySnapshot {
                    hive: hive_str.to_string(),
                    subkey: subkey_str.to_string(),
                    name: value_name.to_string(),
                    existed: true,
                    original_data: RegValueData::String(val),
                };
            }
        }

        RegistrySnapshot {
            hive: hive_str.to_string(),
            subkey: subkey_str.to_string(),
            name: value_name.to_string(),
            existed: false,
            original_data: RegValueData::None,
        }
    }

    /// Snapshot a Windows service's current start type
    pub fn snapshot_service(service_name: &str) -> ServiceSnapshot {
        let cmd = format!(
            "(Get-Service -Name '{}' -ErrorAction SilentlyContinue).StartType",
            service_name
        );
        let output = silent_cmd("powershell")
            .args(["-NoProfile", "-Command", &cmd])
            .output();

        let start_type = if let Ok(out) = output {
            let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if s.is_empty() {
                "Manual".to_string()
            } else {
                s
            }
        } else {
            "Manual".to_string()
        };

        ServiceSnapshot {
            service_name: service_name.to_string(),
            previous_start_type: start_type,
        }
    }

    /// Persist backup to disk
    pub fn save_backup(&self, backup: &OptimizationBackup) -> Result<(), String> {
        let path = self.backup_file_path(&backup.session_id, &backup.tweak_id);
        let json = serde_json::to_string_pretty(backup).map_err(|e| e.to_string())?;

        let mut f = File::create(&path).map_err(|e| e.to_string())?;
        f.write_all(json.as_bytes()).map_err(|e| e.to_string())?;
        Ok(())
    }

    /// Remove backup file after it has been rolled back
    pub fn remove_backup_file(&self, backup: &OptimizationBackup) {
        let path = self.backup_file_path(&backup.session_id, &backup.tweak_id);
        let _ = fs::remove_file(path);
    }

    /// List all existing backups sorted newest first
    pub fn list_backups(&self) -> Vec<OptimizationBackup> {
        let mut backups = Vec::new();
        if let Ok(entries) = fs::read_dir(&self.backup_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|s| s.to_str()) == Some("json") {
                    if let Ok(mut file) = File::open(&path) {
                        let mut contents = String::new();
                        if file.read_to_string(&mut contents).is_ok() {
                            if let Ok(backup) = serde_json::from_str::<OptimizationBackup>(&contents)
                            {
                                backups.push(backup);
                            }
                        }
                    }
                }
            }
        }
        backups.sort_by(|a, b| b.timestamp.cmp(&a.timestamp));
        backups
    }

    /// Rollback a specific backup and remove its consumed snapshot file
    pub fn rollback_backup(&self, backup: &OptimizationBackup) -> Result<(), String> {
        println!(
            "{}",
            format!("==> Restoring state for tweak: {}", backup.description).yellow()
        );

        for reg in &backup.registry_snapshots {
            let hive = if reg.hive == "HKLM" {
                RegKey::predef(HKEY_LOCAL_MACHINE)
            } else {
                RegKey::predef(HKEY_CURRENT_USER)
            };

            if reg.existed {
                let (key, _) = hive.create_subkey(&reg.subkey).map_err(|e| e.to_string())?;
                match &reg.original_data {
                    RegValueData::Dword(val) => {
                        key.set_value(&reg.name, val).map_err(|e| e.to_string())?;
                        println!("    [✓] Restored {}:{} = {}", reg.subkey, reg.name, val);
                    }
                    RegValueData::String(val) => {
                        key.set_value(&reg.name, val).map_err(|e| e.to_string())?;
                        println!("    [✓] Restored {}:{} = \"{}\"", reg.subkey, reg.name, val);
                    }
                    RegValueData::None => {}
                }
            } else if let Ok(key) =
                hive.open_subkey_with_flags(&reg.subkey, winreg::enums::KEY_WRITE)
            {
                let _ = key.delete_value(&reg.name);
                println!("    [✓] Removed injected value {}:{}", reg.subkey, reg.name);
            }
        }

        for svc in &backup.service_snapshots {
            // Check if service still exists before attempting sc.exe config
            let exists = silent_cmd("sc.exe")
                .args(["query", &svc.service_name])
                .output()
                .map(|o| o.status.success())
                .unwrap_or(false);
            if !exists {
                println!(
                    "    [!] Service '{}' not found on system; skipping.",
                    svc.service_name
                );
                continue;
            }

            let start_mode = match svc.previous_start_type.as_str() {
                "Automatic" => "auto",
                "Disabled" => "disabled",
                _ => "demand",
            };

            // sc.exe requires "start=" and mode as separate arguments
            run_checked("sc.exe", &["config", &svc.service_name, "start=", start_mode])?;
            println!(
                "    [✓] Restored service '{}' startup mode to {}",
                svc.service_name, start_mode
            );
        }

        self.remove_backup_file(backup);
        Ok(())
    }

    /// Rollback a single backup identified by session_id + tweak_id
    pub fn rollback_one(&self, session_id: &str, tweak_id: &str) -> Result<(), String> {
        let backups = self.list_backups();
        let target = backups
            .into_iter()
            .find(|b| b.session_id == session_id && b.tweak_id == tweak_id)
            .ok_or_else(|| "Backup snapshot not found".to_string())?;
        self.rollback_backup(&target)
    }

    /// Rollback all backups associated with a specific tweak_id
    pub fn revert_by_tweak_id(&self, tweak_id: &str) -> Result<(), String> {
        let backups: Vec<_> = self
            .list_backups()
            .into_iter()
            .filter(|b| b.tweak_id == tweak_id)
            .collect();
        if backups.is_empty() {
            return Err(format!(
                "No backup snapshot found for '{}'. Cannot revert without a saved snapshot.",
                tweak_id
            ));
        }
        for b in backups {
            self.rollback_backup(&b)?;
        }
        Ok(())
    }

    /// Rollback all known backups (newest to oldest so original values win)
    pub fn rollback_all(&self) -> Result<usize, String> {
        let backups = self.list_backups();
        let mut count = 0;
        let mut failed = 0;
        let mut last_err = String::new();
        for backup in &backups {
            match self.rollback_backup(backup) {
                Ok(_) => count += 1,
                Err(e) => {
                    failed += 1;
                    last_err = e;
                }
            }
        }
        if failed > 0 {
            return Err(format!(
                "Reverted {} backup(s), {} failed: {}",
                count, failed, last_err
            ));
        }
        Ok(count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_backup_roundtrip_and_missing_revert() {
        let dir = std::env::temp_dir().join(format!("winopt_test_rb_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let rb = RollbackManager {
            backup_dir: dir.clone(),
        };

        assert!(rb.revert_by_tweak_id("nonexistent_tweak").is_err());

        let backup = OptimizationBackup {
            session_id: "sess/1:2".to_string(),
            timestamp: "2026-12-04T00:00:00Z".to_string(),
            tweak_id: "test_tweak".to_string(),
            description: "Test Tweak".to_string(),
            registry_snapshots: vec![],
            service_snapshots: vec![],
        };
        rb.save_backup(&backup).unwrap();

        let listed = rb.list_backups();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].tweak_id, "test_tweak");

        rb.revert_by_tweak_id("test_tweak").unwrap();
        assert!(rb.list_backups().is_empty());

        let _ = fs::remove_dir_all(&dir);
    }
}

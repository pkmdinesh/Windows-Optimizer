use crate::engine::tweak::*;
use crate::hardware::models::{ChassisType, PowerState};
use crate::safety::rollback::{OptimizationBackup, RollbackManager};
use crate::utils::{run_checked, silent_cmd};
use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ};
use winreg::RegKey;

pub fn get_performance_tweaks() -> Vec<Tweak> {
    vec![
        Tweak {
            id: "optimize_storage_trim",
            name: "Hardware-Aware Storage: Enforce TRIM for NVMe/SSD",
            description: "Verifies and enables TRIM command signaling to maximize flash storage endurance and read/write speeds.",
            category: TweakCategory::Performance,
            risk_level: RiskLevel::Safe,
            is_applicable: |p| p.has_fast_storage(),
            check_status: || {
                let out = silent_cmd("fsutil")
                    .args(["behavior", "query", "DisableDeleteNotify"])
                    .output();
                if let Ok(o) = out {
                    let s = String::from_utf8_lossy(&o.stdout);
                    return s.contains("= 0");
                }
                false
            },
            apply: |_rb, _session_id| {
                run_checked("fsutil", &["behavior", "set", "DisableDeleteNotify", "0"])?;
                Ok(())
            },
            revert: |_rb| Ok(()),
        },
        Tweak {
            id: "hardware_aware_sysmain",
            name: "Hardware-Aware SysMain (SuperFetch) Tuning",
            description: "Adapts SysMain based on storage: sets to Manual on ultra-fast NVMe/SSD drives to reduce NAND write wear; keeps active on rotational HDDs.",
            category: TweakCategory::Performance,
            risk_level: RiskLevel::Safe,
            is_applicable: |p| p.has_fast_storage(),
            check_status: || {
                let out = silent_cmd("powershell")
                    .args(["-NoProfile", "-Command", "(Get-Service -Name 'SysMain' -ErrorAction SilentlyContinue).StartType"])
                    .output();
                if let Ok(o) = out {
                    let s = String::from_utf8_lossy(&o.stdout).trim().to_string();
                    return s == "Manual" || s == "Disabled";
                }
                false
            },
            apply: |rb, session_id| {
                let svc_snap = RollbackManager::snapshot_service("SysMain");

                // Set SysMain to manual on SSDs (sc.exe requires space after start=)
                run_checked("sc.exe", &["config", "SysMain", "start=", "demand"])?;

                rb.save_backup(&OptimizationBackup {
                    session_id: session_id.to_string(),
                    timestamp: chrono::Local::now().to_rfc3339(),
                    tweak_id: "hardware_aware_sysmain".to_string(),
                    description: "Hardware-Aware SysMain Tuning".to_string(),
                    registry_snapshots: vec![],
                    service_snapshots: vec![svc_snap],
                })?;

                Ok(())
            },
            revert: |rb| rb.revert_by_tweak_id("hardware_aware_sysmain"),
        },
        Tweak {
            id: "hardware_aware_cpu_priority",
            name: "Hardware-Aware CPU Win32PrioritySeparation",
            description: "Optimizes foreground thread quantum for maximum responsiveness on Desktop PCs while maintaining balanced thermals on Laptops.",
            category: TweakCategory::Performance,
            risk_level: RiskLevel::Safe,
            is_applicable: |p| p.chassis_type == ChassisType::Desktop || p.power_state == PowerState::AcPower,
            check_status: || {
                let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
                if let Ok(key) = hklm.open_subkey_with_flags("SYSTEM\\CurrentControlSet\\Control\\PriorityControl", KEY_READ) {
                    if let Ok(val) = key.get_value::<u32, _>("Win32PrioritySeparation") {
                        return val == 0x26;
                    }
                }
                false
            },
            apply: |rb, session_id| {
                let subkey = "SYSTEM\\CurrentControlSet\\Control\\PriorityControl";
                let snap = RollbackManager::snapshot_registry_value("HKLM", subkey, "Win32PrioritySeparation");

                let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
                let (key, _) = hklm.create_subkey(subkey).map_err(|e| e.to_string())?;
                // 0x26 = 38 decimal (short, variable foreground priority boost)
                key.set_value("Win32PrioritySeparation", &0x26u32).map_err(|e| e.to_string())?;

                rb.save_backup(&OptimizationBackup {
                    session_id: session_id.to_string(),
                    timestamp: chrono::Local::now().to_rfc3339(),
                    tweak_id: "hardware_aware_cpu_priority".to_string(),
                    description: "Hardware-Aware CPU Win32PrioritySeparation".to_string(),
                    registry_snapshots: vec![snap],
                    service_snapshots: vec![],
                })?;

                Ok(())
            },
            revert: |rb| rb.revert_by_tweak_id("hardware_aware_cpu_priority"),
        },
        Tweak {
            id: "disable_network_throttling",
            name: "Disable Multimedia Network & CPU Throttling",
            description: "Removes default Windows network packet throttling and allocates 100% CPU priority to foreground applications.",
            category: TweakCategory::Performance,
            risk_level: RiskLevel::Safe,
            is_applicable: |_| true,
            check_status: || {
                let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
                if let Ok(key) = hklm.open_subkey_with_flags("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Multimedia\\SystemProfile", KEY_READ) {
                    if let Ok(val) = key.get_value::<u32, _>("NetworkThrottlingIndex") {
                        return val == 0xffffffff;
                    }
                }
                false
            },
            apply: |rb, session_id| {
                let subkey = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Multimedia\\SystemProfile";
                let snap1 = RollbackManager::snapshot_registry_value("HKLM", subkey, "NetworkThrottlingIndex");
                let snap2 = RollbackManager::snapshot_registry_value("HKLM", subkey, "SystemResponsiveness");

                let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
                let (key, _) = hklm.create_subkey(subkey).map_err(|e| e.to_string())?;
                key.set_value("NetworkThrottlingIndex", &0xffffffffu32).map_err(|e| e.to_string())?;
                key.set_value("SystemResponsiveness", &0u32).map_err(|e| e.to_string())?;

                rb.save_backup(&OptimizationBackup {
                    session_id: session_id.to_string(),
                    timestamp: chrono::Local::now().to_rfc3339(),
                    tweak_id: "disable_network_throttling".to_string(),
                    description: "Disable Multimedia Network & CPU Throttling".to_string(),
                    registry_snapshots: vec![snap1, snap2],
                    service_snapshots: vec![],
                })?;

                Ok(())
            },
            revert: |rb| rb.revert_by_tweak_id("disable_network_throttling"),
        },
        Tweak {
            id: "disable_gamedvr_overhead",
            name: "Disable GameDVR Background Video Recording",
            description: "Stops GameDVR from constantly encoding background gameplay, saving 10-15% GPU/CPU overhead and eliminating stutter.",
            category: TweakCategory::Performance,
            risk_level: RiskLevel::Safe,
            is_applicable: |_| true,
            check_status: || {
                let hkcu = RegKey::predef(HKEY_CURRENT_USER);
                if let Ok(key) = hkcu.open_subkey_with_flags("System\\GameConfigStore", KEY_READ) {
                    if let Ok(val) = key.get_value::<u32, _>("GameDVR_Enabled") {
                        return val == 0;
                    }
                }
                false
            },
            apply: |rb, session_id| {
                let subkey1 = "System\\GameConfigStore";
                let subkey2 = "SOFTWARE\\Policies\\Microsoft\\Windows\\GameDVR";
                let snap1 = RollbackManager::snapshot_registry_value("HKCU", subkey1, "GameDVR_Enabled");
                let snap2 = RollbackManager::snapshot_registry_value("HKLM", subkey2, "AllowGameDVR");

                let hkcu = RegKey::predef(HKEY_CURRENT_USER);
                let (key1, _) = hkcu.create_subkey(subkey1).map_err(|e| e.to_string())?;
                key1.set_value("GameDVR_Enabled", &0u32).map_err(|e| e.to_string())?;

                let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
                let (key2, _) = hklm.create_subkey(subkey2).map_err(|e| e.to_string())?;
                key2.set_value("AllowGameDVR", &0u32).map_err(|e| e.to_string())?;

                rb.save_backup(&OptimizationBackup {
                    session_id: session_id.to_string(),
                    timestamp: chrono::Local::now().to_rfc3339(),
                    tweak_id: "disable_gamedvr_overhead".to_string(),
                    description: "Disable GameDVR Background Video Recording".to_string(),
                    registry_snapshots: vec![snap1, snap2],
                    service_snapshots: vec![],
                })?;

                Ok(())
            },
            revert: |rb| rb.revert_by_tweak_id("disable_gamedvr_overhead"),
        },
        Tweak {
            id: "optimize_visual_effects",
            name: "Eliminate UI Menu & Window Animation Latency",
            description: "Removes artificial 400ms menu popup delays and sluggish window minimize/maximize animation pauses.",
            category: TweakCategory::Performance,
            risk_level: RiskLevel::Safe,
            is_applicable: |_| true,
            check_status: || {
                let hkcu = RegKey::predef(HKEY_CURRENT_USER);
                if let Ok(key) = hkcu.open_subkey_with_flags("Control Panel\\Desktop", KEY_READ) {
                    if let Ok(val) = key.get_value::<String, _>("MenuShowDelay") {
                        return val == "0";
                    }
                }
                false
            },
            apply: |rb, session_id| {
                let subkey1 = "Control Panel\\Desktop";
                let subkey2 = "Control Panel\\Desktop\\WindowMetrics";
                let snap1 = RollbackManager::snapshot_registry_value("HKCU", subkey1, "MenuShowDelay");
                let snap2 = RollbackManager::snapshot_registry_value("HKCU", subkey2, "MinAnimate");

                let hkcu = RegKey::predef(HKEY_CURRENT_USER);
                let (key1, _) = hkcu.create_subkey(subkey1).map_err(|e| e.to_string())?;
                key1.set_value("MenuShowDelay", &"0".to_string()).map_err(|e| e.to_string())?;

                let (key2, _) = hkcu.create_subkey(subkey2).map_err(|e| e.to_string())?;
                key2.set_value("MinAnimate", &"0".to_string()).map_err(|e| e.to_string())?;

                rb.save_backup(&OptimizationBackup {
                    session_id: session_id.to_string(),
                    timestamp: chrono::Local::now().to_rfc3339(),
                    tweak_id: "optimize_visual_effects".to_string(),
                    description: "Eliminate UI Menu & Window Animation Latency".to_string(),
                    registry_snapshots: vec![snap1, snap2],
                    service_snapshots: vec![],
                })?;

                Ok(())
            },
            revert: |rb| rb.revert_by_tweak_id("optimize_visual_effects"),
        },
        Tweak {
            id: "disable_power_throttling",
            name: "Disable Power Throttling on Foreground Tasks",
            description: "Prevents Windows 11 from artificially downclocking and power-throttling active application threads.",
            category: TweakCategory::Performance,
            risk_level: RiskLevel::Safe,
            is_applicable: |p| p.chassis_type == ChassisType::Desktop || p.power_state == PowerState::AcPower,
            check_status: || {
                let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
                if let Ok(key) = hklm.open_subkey_with_flags("SYSTEM\\CurrentControlSet\\Control\\Power\\PowerThrottling", KEY_READ) {
                    if let Ok(val) = key.get_value::<u32, _>("PowerThrottlingOff") {
                        return val == 1;
                    }
                }
                false
            },
            apply: |rb, session_id| {
                let subkey = "SYSTEM\\CurrentControlSet\\Control\\Power\\PowerThrottling";
                let snap = RollbackManager::snapshot_registry_value("HKLM", subkey, "PowerThrottlingOff");

                let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
                let (key, _) = hklm.create_subkey(subkey).map_err(|e| e.to_string())?;
                key.set_value("PowerThrottlingOff", &1u32).map_err(|e| e.to_string())?;

                rb.save_backup(&OptimizationBackup {
                    session_id: session_id.to_string(),
                    timestamp: chrono::Local::now().to_rfc3339(),
                    tweak_id: "disable_power_throttling".to_string(),
                    description: "Disable Power Throttling on Foreground Tasks".to_string(),
                    registry_snapshots: vec![snap],
                    service_snapshots: vec![],
                })?;

                Ok(())
            },
            revert: |rb| rb.revert_by_tweak_id("disable_power_throttling"),
        },
        Tweak {
            id: "disable_maintenance_wakeups",
            name: "Disable Random Idle Automatic Maintenance",
            description: "Stops Windows Maintenance tasks from abruptly spinning up background CPU and disk scans during brief idle periods.",
            category: TweakCategory::Performance,
            risk_level: RiskLevel::Safe,
            is_applicable: |_| true,
            check_status: || {
                let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
                if let Ok(key) = hklm.open_subkey_with_flags("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Schedule\\Maintenance", KEY_READ) {
                    if let Ok(val) = key.get_value::<u32, _>("MaintenanceDisabled") {
                        return val == 1;
                    }
                }
                false
            },
            apply: |rb, session_id| {
                let subkey = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Schedule\\Maintenance";
                let snap = RollbackManager::snapshot_registry_value("HKLM", subkey, "MaintenanceDisabled");

                let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
                let (key, _) = hklm.create_subkey(subkey).map_err(|e| e.to_string())?;
                key.set_value("MaintenanceDisabled", &1u32).map_err(|e| e.to_string())?;

                rb.save_backup(&OptimizationBackup {
                    session_id: session_id.to_string(),
                    timestamp: chrono::Local::now().to_rfc3339(),
                    tweak_id: "disable_maintenance_wakeups".to_string(),
                    description: "Disable Random Idle Automatic Maintenance".to_string(),
                    registry_snapshots: vec![snap],
                    service_snapshots: vec![],
                })?;

                Ok(())
            },
            revert: |rb| rb.revert_by_tweak_id("disable_maintenance_wakeups"),
        },
        Tweak {
            id: "disable_delivery_optimization_p2p",
            name: "Disable Windows Update Public P2P Upload",
            description: "Restricts Windows Delivery Optimization to LAN only, preventing unwanted bandwidth and CPU usage uploading updates to strangers over the Internet.",
            category: TweakCategory::Performance,
            risk_level: RiskLevel::Safe,
            is_applicable: |_| true,
            check_status: || {
                let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
                if let Ok(key) = hklm.open_subkey_with_flags("SOFTWARE\\Policies\\Microsoft\\Windows\\DeliveryOptimization", KEY_READ) {
                    if let Ok(val) = key.get_value::<u32, _>("DODownloadMode") {
                        return val == 1; // 1 = LAN only (no internet upload)
                    }
                }
                false
            },
            apply: |rb, session_id| {
                let subkey = "SOFTWARE\\Policies\\Microsoft\\Windows\\DeliveryOptimization";
                let snap = RollbackManager::snapshot_registry_value("HKLM", subkey, "DODownloadMode");

                let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
                let (key, _) = hklm.create_subkey(subkey).map_err(|e| e.to_string())?;
                key.set_value("DODownloadMode", &1u32).map_err(|e| e.to_string())?;

                rb.save_backup(&OptimizationBackup {
                    session_id: session_id.to_string(),
                    timestamp: chrono::Local::now().to_rfc3339(),
                    tweak_id: "disable_delivery_optimization_p2p".to_string(),
                    description: "Disable Windows Update Public P2P Upload".to_string(),
                    registry_snapshots: vec![snap],
                    service_snapshots: vec![],
                })?;

                Ok(())
            },
            revert: |rb| rb.revert_by_tweak_id("disable_delivery_optimization_p2p"),
        },
        Tweak {
            id: "disable_ntfs_last_access",
            name: "Disable NTFS Last Access Time Updates",
            description: "Reduces disk write I/O cycles by stopping NTFS from recording timestamps every time a file is accessed.",
            category: TweakCategory::Performance,
            risk_level: RiskLevel::Safe,
            is_applicable: |_| true,
            check_status: || {
                let out = silent_cmd("fsutil")
                    .args(["behavior", "query", "disablelastaccess"])
                    .output();
                if let Ok(o) = out {
                    let s = String::from_utf8_lossy(&o.stdout);
                    return s.contains("= 1") || s.contains("= 2");
                }
                false
            },
            apply: |_rb, _session_id| {
                run_checked("fsutil", &["behavior", "set", "disablelastaccess", "1"])?;
                Ok(())
            },
            revert: |_rb| {
                run_checked("fsutil", &["behavior", "set", "disablelastaccess", "0"])?;
                Ok(())
            },
        },
        Tweak {
            id: "disable_edge_background_boost",
            name: "Disable Microsoft Edge Startup Boost & Background Mode",
            description: "Prevents Microsoft Edge from pre-launching at Windows startup and running hidden processes after closing.",
            category: TweakCategory::Startup,
            risk_level: RiskLevel::Safe,
            is_applicable: |_| true,
            check_status: || {
                let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
                if let Ok(key) = hklm.open_subkey_with_flags("SOFTWARE\\Policies\\Microsoft\\Edge", KEY_READ) {
                    let boost: u32 = key.get_value("StartupBoostEnabled").unwrap_or(1);
                    let bg: u32 = key.get_value("BackgroundModeEnabled").unwrap_or(1);
                    return boost == 0 && bg == 0;
                }
                false
            },
            apply: |rb, session_id| {
                let subkey = "SOFTWARE\\Policies\\Microsoft\\Edge";
                let snap1 = RollbackManager::snapshot_registry_value("HKLM", subkey, "StartupBoostEnabled");
                let snap2 = RollbackManager::snapshot_registry_value("HKLM", subkey, "BackgroundModeEnabled");

                let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
                let (key, _) = hklm.create_subkey(subkey).map_err(|e| e.to_string())?;
                key.set_value("StartupBoostEnabled", &0u32).map_err(|e| e.to_string())?;
                key.set_value("BackgroundModeEnabled", &0u32).map_err(|e| e.to_string())?;

                rb.save_backup(&OptimizationBackup {
                    session_id: session_id.to_string(),
                    timestamp: chrono::Local::now().to_rfc3339(),
                    tweak_id: "disable_edge_background_boost".to_string(),
                    description: "Disable Microsoft Edge Startup Boost & Background Mode".to_string(),
                    registry_snapshots: vec![snap1, snap2],
                    service_snapshots: vec![],
                })?;

                Ok(())
            },
            revert: |rb| rb.revert_by_tweak_id("disable_edge_background_boost"),
        },
        Tweak {
            id: "enable_taskbar_end_task",
            name: "Enable 'End Task' in Windows 11 Taskbar Menu",
            description: "Adds an instant 'End task' option when right-clicking app icons on the Windows 11 taskbar without opening Task Manager.",
            category: TweakCategory::Performance,
            risk_level: RiskLevel::Safe,
            is_applicable: |p| p.os.is_windows_11,
            check_status: || {
                let hkcu = RegKey::predef(HKEY_CURRENT_USER);
                if let Ok(key) = hkcu.open_subkey("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced\\TaskbarDeveloperSettings") {
                    if let Ok(val) = key.get_value::<u32, _>("TaskbarEndTask") {
                        return val == 1;
                    }
                }
                false
            },
            apply: |rb, session_id| {
                let subkey = "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced\\TaskbarDeveloperSettings";
                let snap = RollbackManager::snapshot_registry_value("HKCU", subkey, "TaskbarEndTask");

                let hkcu = RegKey::predef(HKEY_CURRENT_USER);
                let (key, _) = hkcu.create_subkey(subkey).map_err(|e| e.to_string())?;
                key.set_value("TaskbarEndTask", &1u32).map_err(|e| e.to_string())?;

                rb.save_backup(&OptimizationBackup {
                    session_id: session_id.to_string(),
                    timestamp: chrono::Local::now().to_rfc3339(),
                    tweak_id: "enable_taskbar_end_task".to_string(),
                    description: "Enable 'End Task' in Windows 11 Taskbar Menu".to_string(),
                    registry_snapshots: vec![snap],
                    service_snapshots: vec![],
                })?;

                Ok(())
            },
            revert: |rb| rb.revert_by_tweak_id("enable_taskbar_end_task"),
        },
    ]
}

use crate::utils::silent_cmd;
use colored::*;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use sysinfo::{MemoryRefreshKind, RefreshKind, System};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JunkCategoryInfo {
    pub id: String,
    pub name: String,
    pub description: String,
    pub path_display: String,
    pub size_bytes: u64,
    pub file_count: usize,
    pub is_available: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CleanResult {
    pub total_freed_bytes: u64,
    pub files_deleted: usize,
    pub errors_encountered: usize,
    pub categories_cleaned: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryBoostResult {
    pub dns_flushed: bool,
    pub memory_freed_mb: u64,
    pub processes_trimmed: usize,
    pub message: String,
}

struct TargetCategory {
    id: &'static str,
    name: &'static str,
    description: &'static str,
    paths: Vec<PathBuf>,
    is_thumb_filter: bool,
    is_recycle_bin: bool,
}

#[cfg(windows)]
extern "system" {
    fn OpenProcess(dw_desired_access: u32, b_inherit_handle: i32, dw_process_id: u32) -> isize;
    fn CloseHandle(h_object: isize) -> i32;
}

#[cfg(windows)]
#[link(name = "psapi")]
extern "system" {
    fn EmptyWorkingSet(h_process: isize) -> i32;
}

pub struct CleanerManager;

impl CleanerManager {
    /// Returns predefined list of junk directory targets
    fn get_target_categories() -> Vec<TargetCategory> {
        let local_appdata = std::env::var("LOCALAPPDATA").unwrap_or_default();
        let local_path = if local_appdata.is_empty() {
            None
        } else {
            Some(PathBuf::from(&local_appdata))
        };
        let win_dir = std::env::var("SystemRoot")
            .or_else(|_| std::env::var("WINDIR"))
            .unwrap_or_else(|_| "C:\\Windows".to_string());
        let win_path = PathBuf::from(&win_dir);

        let existing = |candidates: Vec<PathBuf>| -> Vec<PathBuf> {
            candidates.into_iter().filter(|p| p.exists()).collect()
        };

        let mut list = Vec::new();

        // 1. User Temp Directory
        list.push(TargetCategory {
            id: "user_temp",
            name: "User Temporary Files (%TEMP%)",
            description: "Temporary files and installer extracts created by user applications",
            paths: vec![std::env::temp_dir()],
            is_thumb_filter: false,
            is_recycle_bin: false,
        });

        // 2. Windows System Temp
        list.push(TargetCategory {
            id: "sys_temp",
            name: "Windows System Temp",
            description: "System logs, installer extracts, and driver temporary files",
            paths: existing(vec![win_path.join("Temp")]),
            is_thumb_filter: false,
            is_recycle_bin: false,
        });

        // 3. Windows Update Download Cache
        list.push(TargetCategory {
            id: "wu_cache",
            name: "Windows Update Download Cache",
            description: "Already installed Windows Update installation archives",
            paths: existing(vec![win_path.join("SoftwareDistribution\\Download")]),
            is_thumb_filter: false,
            is_recycle_bin: false,
        });

        // 4. Browser Caches (Chrome, Edge, Brave, Firefox - safe cache only, preserves cookies/logins)
        let mut browser_paths = Vec::new();
        if let Some(ref lp) = local_path {
            browser_paths.extend(existing(vec![
                lp.join("Google\\Chrome\\User Data\\Default\\Cache\\Cache_Data"),
                lp.join("Google\\Chrome\\User Data\\Default\\Code Cache"),
                lp.join("Google\\Chrome\\User Data\\Default\\GPUCache"),
                lp.join("Microsoft\\Edge\\User Data\\Default\\Cache\\Cache_Data"),
                lp.join("Microsoft\\Edge\\User Data\\Default\\Code Cache"),
                lp.join("Microsoft\\Edge\\User Data\\Default\\GPUCache"),
                lp.join("BraveSoftware\\Brave-Browser\\User Data\\Default\\Cache\\Cache_Data"),
                lp.join("BraveSoftware\\Brave-Browser\\User Data\\Default\\Code Cache"),
            ]));
            let ff_profiles = lp.join("Mozilla\\Firefox\\Profiles");
            if let Ok(entries) = fs::read_dir(&ff_profiles) {
                for entry in entries.flatten() {
                    let cache2 = entry.path().join("cache2\\entries");
                    if cache2.exists() {
                        browser_paths.push(cache2);
                    }
                }
            }
        }
        list.push(TargetCategory {
            id: "browser_cache",
            name: "Browser Web & Code Caches",
            description: "Cached images, scripts, and GPU shader caches from Chrome, Edge, Brave & Firefox (preserves logins & cookies)",
            paths: browser_paths,
            is_thumb_filter: false,
            is_recycle_bin: false,
        });

        // 5. DirectX & GPU Shader Caches
        let mut shader_paths = Vec::new();
        if let Some(ref lp) = local_path {
            shader_paths.extend(existing(vec![
                lp.join("D3DSCache"),
                lp.join("NVIDIA\\DXCache"),
                lp.join("NVIDIA\\GLCache"),
                lp.join("AMD\\DxCache"),
            ]));
        }
        list.push(TargetCategory {
            id: "shader_cache",
            name: "DirectX & GPU Shader Caches",
            description: "Compiled shader caches (D3D, NVIDIA, AMD); stale caches cause 3D microstutter",
            paths: shader_paths,
            is_thumb_filter: false,
            is_recycle_bin: false,
        });

        // 6. Windows Prefetch Cache
        list.push(TargetCategory {
            id: "prefetch",
            name: "Windows Prefetch Stale Data",
            description: "Application launch history and stale prefetch cache files",
            paths: existing(vec![win_path.join("Prefetch")]),
            is_thumb_filter: false,
            is_recycle_bin: false,
        });

        // 7. Crash Dumps
        let mut crash_paths = existing(vec![win_path.join("Minidump")]);
        if let Some(ref lp) = local_path {
            crash_paths.extend(existing(vec![lp.join("CrashDumps")]));
        }
        list.push(TargetCategory {
            id: "crash_dumps",
            name: "Application & System Crash Dumps",
            description: "Memory dump files (.dmp) saved when applications or drivers crash",
            paths: crash_paths,
            is_thumb_filter: false,
            is_recycle_bin: false,
        });

        // 8. Delivery Optimization Cache
        list.push(TargetCategory {
            id: "delivery_cache",
            name: "Delivery Optimization P2P Cache",
            description: "Cached P2P update parts and network distribution files",
            paths: existing(vec![win_path.join(
                "ServiceProfiles\\NetworkService\\AppData\\Local\\Microsoft\\Windows\\DeliveryOptimization\\Cache",
            )]),
            is_thumb_filter: false,
            is_recycle_bin: false,
        });

        // 9. Thumbnails Cache
        let thumb_paths = if let Some(ref lp) = local_path {
            existing(vec![lp.join("Microsoft\\Windows\\Explorer")])
        } else {
            Vec::new()
        };
        list.push(TargetCategory {
            id: "thumb_cache",
            name: "File Explorer Thumbnail Cache",
            description: "Cached folder and image previews that can cause Explorer freezes",
            paths: thumb_paths,
            is_thumb_filter: true,
            is_recycle_bin: false,
        });

        // 10. Windows Error Reporting Logs
        let mut wer_paths = Vec::new();
        if let Some(ref lp) = local_path {
            wer_paths.extend(existing(vec![
                lp.join("Microsoft\\Windows\\WER\\ReportArchive"),
                lp.join("Microsoft\\Windows\\WER\\ReportQueue"),
            ]));
        }
        if let Ok(programdata) = std::env::var("PROGRAMDATA") {
            let pd_path = PathBuf::from(programdata);
            wer_paths.extend(existing(vec![
                pd_path.join("Microsoft\\Windows\\WER\\ReportArchive"),
                pd_path.join("Microsoft\\Windows\\WER\\ReportQueue"),
            ]));
        }
        list.push(TargetCategory {
            id: "wer_reports",
            name: "Windows Error Reporting Logs",
            description: "Archived diagnostic crash & hang reports queued by Windows Error Reporting",
            paths: wer_paths,
            is_thumb_filter: false,
            is_recycle_bin: false,
        });

        // 11. Recycle Bin
        list.push(TargetCategory {
            id: "recycle_bin",
            name: "Windows Recycle Bin",
            description: "Deleted files awaiting permanent removal across all local drives",
            paths: Vec::new(),
            is_thumb_filter: false,
            is_recycle_bin: true,
        });

        list
    }

    /// Recursively calculate folder size and file count
    fn calculate_dir_stats(path: &Path, is_thumb_filter: bool) -> (u64, usize) {
        let mut size = 0u64;
        let mut count = 0usize;

        if let Ok(entries) = fs::read_dir(path) {
            for entry in entries.flatten() {
                let entry_path = entry.path();
                if let Ok(meta) = fs::symlink_metadata(&entry_path) {
                    if meta.file_type().is_symlink() {
                        continue;
                    }
                    if meta.is_file() {
                        if is_thumb_filter {
                            let file_name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                            if !file_name.starts_with("thumbcache_") && !file_name.ends_with(".db") {
                                continue;
                            }
                        }
                        size += meta.len();
                        count += 1;
                    } else if meta.is_dir() && !is_thumb_filter {
                        let (sub_size, sub_count) = Self::calculate_dir_stats(&entry_path, false);
                        size += sub_size;
                        count += sub_count;
                    }
                }
            }
        }

        (size, count)
    }

    fn query_recycle_bin_stats() -> (u64, usize) {
        let script = r#"
        $shell = New-Object -ComObject Shell.Application
        $bin = $shell.NameSpace(0xA)
        $items = $bin.Items()
        $size = ($items | Measure-Object -Property Size -Sum).Sum
        if (-not $size) { $size = 0 }
        Write-Output "$size|$($items.Count)"
        "#;
        if let Ok(out) = silent_cmd("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", script])
            .output()
        {
            let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
            let parts: Vec<&str> = text.split('|').collect();
            if parts.len() == 2 {
                let bytes = parts[0].trim().parse::<u64>().unwrap_or(0);
                let count = parts[1].trim().parse::<usize>().unwrap_or(0);
                return (bytes, count);
            }
        }
        (0, 0)
    }

    /// Scan all junk categories and return detailed breakdown
    pub fn scan_junk() -> Vec<JunkCategoryInfo> {
        let targets = Self::get_target_categories();
        let mut results = Vec::new();

        for cat in targets {
            if cat.is_recycle_bin {
                let (size_bytes, file_count) = Self::query_recycle_bin_stats();
                results.push(JunkCategoryInfo {
                    id: cat.id.to_string(),
                    name: cat.name.to_string(),
                    description: cat.description.to_string(),
                    path_display: "Shell::RecycleBin".to_string(),
                    size_bytes,
                    file_count,
                    is_available: true,
                });
                continue;
            }

            if cat.paths.is_empty() {
                results.push(JunkCategoryInfo {
                    id: cat.id.to_string(),
                    name: cat.name.to_string(),
                    description: cat.description.to_string(),
                    path_display: "Not found on this system".to_string(),
                    size_bytes: 0,
                    file_count: 0,
                    is_available: false,
                });
                continue;
            }

            let mut total_size = 0u64;
            let mut total_count = 0usize;
            for p in &cat.paths {
                let (s, c) = Self::calculate_dir_stats(p, cat.is_thumb_filter);
                total_size += s;
                total_count += c;
            }

            let path_display = if cat.paths.len() == 1 {
                cat.paths[0].to_string_lossy().to_string()
            } else {
                format!(
                    "{} (+{} more)",
                    cat.paths[0].to_string_lossy(),
                    cat.paths.len() - 1
                )
            };

            results.push(JunkCategoryInfo {
                id: cat.id.to_string(),
                name: cat.name.to_string(),
                description: cat.description.to_string(),
                path_display,
                size_bytes: total_size,
                file_count: total_count,
                is_available: true,
            });
        }

        results
    }

    /// Safely cleans contents of a directory without removing the root directory itself
    fn clean_directory_contents(path: &Path, is_thumb_filter: bool) -> (u64, usize, usize) {
        let mut freed_bytes = 0u64;
        let mut deleted_files = 0usize;
        let mut errors = 0usize;

        if let Ok(entries) = fs::read_dir(path) {
            for entry in entries.flatten() {
                let p = entry.path();
                if let Ok(meta) = fs::symlink_metadata(&p) {
                    if meta.file_type().is_symlink() {
                        continue;
                    }
                    if meta.is_file() {
                        if is_thumb_filter {
                            let file_name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                            if !file_name.starts_with("thumbcache_") && !file_name.ends_with(".db") {
                                continue;
                            }
                        }
                        let file_len = meta.len();
                        match fs::remove_file(&p) {
                            Ok(_) => {
                                freed_bytes += file_len;
                                deleted_files += 1;
                            }
                            Err(_) => {
                                errors += 1;
                            }
                        }
                    } else if meta.is_dir() && !is_thumb_filter {
                        let (sub_freed, sub_del, sub_err) =
                            Self::clean_directory_contents(&p, false);
                        freed_bytes += sub_freed;
                        deleted_files += sub_del;
                        errors += sub_err;

                        let _ = fs::remove_dir(&p);
                    }
                }
            }
        }

        (freed_bytes, deleted_files, errors)
    }

    /// Clean either specific category IDs or all categories if `ids` is None.
    pub fn clean_categories(ids: Option<&[String]>) -> CleanResult {
        let targets = Self::get_target_categories();
        let mut total_freed = 0u64;
        let mut total_files = 0usize;
        let mut total_errors = 0usize;
        let mut cleaned_names = Vec::new();

        println!(
            "{}",
            "==> [Junk Cleaner] Beginning targeted system cleaning...".cyan()
        );

        for cat in targets {
            if let Some(filter_ids) = ids {
                if !filter_ids.iter().any(|id| id == cat.id) {
                    continue;
                }
            }

            if cat.is_recycle_bin {
                let (bin_bytes, bin_count) = Self::query_recycle_bin_stats();
                println!("    [-] Emptying Windows Recycle Bin...");
                let status = silent_cmd("powershell")
                    .args([
                        "-NoProfile",
                        "-NonInteractive",
                        "-Command",
                        "Clear-RecycleBin -Force -ErrorAction SilentlyContinue",
                    ])
                    .output();
                let ok = status.map(|o| o.status.success()).unwrap_or(false);
                if ok {
                    let (after_bytes, after_count) = Self::query_recycle_bin_stats();
                    total_freed += bin_bytes.saturating_sub(after_bytes);
                    total_files += bin_count.saturating_sub(after_count);
                    if after_count > 0 {
                        total_errors += after_count;
                    }
                } else {
                    total_errors += bin_count.max(1);
                }
                cleaned_names.push(cat.name.to_string());
                continue;
            }

            if cat.paths.is_empty() {
                continue;
            }

            println!("    [-] Cleaning {}...", cat.name);
            for path in &cat.paths {
                let (freed, files, errs) =
                    Self::clean_directory_contents(path, cat.is_thumb_filter);
                total_freed += freed;
                total_files += files;
                total_errors += errs;
            }
            cleaned_names.push(cat.name.to_string());
        }

        CleanResult {
            total_freed_bytes: total_freed,
            files_deleted: total_files,
            errors_encountered: total_errors,
            categories_cleaned: cleaned_names,
        }
    }

    /// Clean all junk categories
    pub fn clean_all_junk() -> CleanResult {
        Self::clean_categories(None)
    }

    /// Flush DNS and trim working set memory across running processes via Win32 EmptyWorkingSet
    pub fn boost_memory_and_network() -> MemoryBoostResult {
        let mut sys = System::new_with_specifics(
            RefreshKind::new().with_memory(MemoryRefreshKind::everything()),
        );
        sys.refresh_memory();
        let avail_before = sys.available_memory();

        // 1. Flush DNS cache silently (with Clear-DnsClientCache fallback for non-elevated Windows 11)
        let dns_res = silent_cmd("ipconfig").args(["/flushdns"]).output();
        let (dns_ok, dns_needs_admin) = match dns_res {
            Ok(o) if o.status.success() => (true, false),
            Ok(o) => {
                let out_txt = format!(
                    "{} {}",
                    String::from_utf8_lossy(&o.stdout),
                    String::from_utf8_lossy(&o.stderr)
                )
                .to_ascii_lowercase();
                let needs_elev = out_txt.contains("elevation");
                let ps_ok = silent_cmd("powershell")
                    .args(["-NoProfile", "-NonInteractive", "-Command", "Clear-DnsClientCache"])
                    .output()
                    .map(|p| p.status.success())
                    .unwrap_or(false);
                (ps_ok, needs_elev && !ps_ok)
            }
            Err(_) => {
                let ps_ok = silent_cmd("powershell")
                    .args(["-NoProfile", "-NonInteractive", "-Command", "Clear-DnsClientCache"])
                    .output()
                    .map(|p| p.status.success())
                    .unwrap_or(false);
                (ps_ok, false)
            }
        };

        // 2. Trim working sets for running processes using Win32 EmptyWorkingSet
        let mut processes_trimmed = 0usize;
        #[cfg(windows)]
        {
            const PROCESS_QUERY_INFORMATION: u32 = 0x0400;
            const PROCESS_SET_QUOTA: u32 = 0x0100;

            sys.refresh_processes();
            for pid in sys.processes().keys() {
                let raw_pid = pid.as_u32();
                if raw_pid <= 4 {
                    continue;
                }
                unsafe {
                    let handle =
                        OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_SET_QUOTA, 0, raw_pid);
                    if handle != 0 {
                        if EmptyWorkingSet(handle) != 0 {
                            processes_trimmed += 1;
                        }
                        let _ = CloseHandle(handle);
                    }
                }
            }
        }

        sys.refresh_memory();
        let avail_after = sys.available_memory();
        let freed_bytes = avail_after.saturating_sub(avail_before);
        let freed_mb = freed_bytes / (1024 * 1024);

        let message = if dns_ok {
            format!(
                "DNS cache flushed & {} process working sets trimmed ({} MB RAM reclaimed).",
                processes_trimmed, freed_mb
            )
        } else if dns_needs_admin {
            format!(
                "{} process working sets trimmed ({} MB RAM reclaimed); DNS flush requires Administrator.",
                processes_trimmed, freed_mb
            )
        } else {
            format!(
                "{} process working sets trimmed ({} MB RAM reclaimed); DNS cache flush failed.",
                processes_trimmed, freed_mb
            )
        };

        MemoryBoostResult {
            dns_flushed: dns_ok,
            memory_freed_mb: freed_mb,
            processes_trimmed,
            message,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_calculate_and_clean_dir_stats_with_thumb_filter() {
        let base = std::env::temp_dir().join(format!("winopt_test_cleaner_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("sub")).unwrap();

        fs::write(base.join("thumbcache_32.db"), b"12345").unwrap();
        fs::write(base.join("iconcache.db"), b"123").unwrap();
        fs::write(base.join("keep_me.txt"), b"abcdef").unwrap();
        fs::write(base.join("sub").join("nested.tmp"), b"99").unwrap();

        // Thumb filter should only count thumbcache_* and *.db at top level
        let (size, count) = CleanerManager::calculate_dir_stats(&base, true);
        assert_eq!(count, 2);
        assert_eq!(size, 8);

        let (freed, deleted, errs) = CleanerManager::clean_directory_contents(&base, true);
        assert_eq!(errs, 0);
        assert_eq!(deleted, 2);
        assert_eq!(freed, 8);
        assert!(base.join("keep_me.txt").exists());
        assert!(base.join("sub").join("nested.tmp").exists());

        // Full clean removes remaining files and subdirs while keeping root
        let (freed2, deleted2, errs2) = CleanerManager::clean_directory_contents(&base, false);
        assert_eq!(errs2, 0);
        assert_eq!(deleted2, 2);
        assert_eq!(freed2, 8);
        assert!(base.exists());

        let _ = fs::remove_dir_all(&base);
    }

    #[cfg(windows)]
    #[test]
    fn test_junction_is_skipped_during_scan_and_clean() {
        let base = std::env::temp_dir().join(format!("winopt_test_junc_{}", std::process::id()));
        let outside = std::env::temp_dir().join(format!("winopt_test_junc_target_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let _ = fs::remove_dir_all(&outside);
        fs::create_dir_all(&base).unwrap();
        fs::create_dir_all(&outside).unwrap();

        fs::write(outside.join("precious.txt"), b"do_not_delete").unwrap();
        fs::write(base.join("temp.txt"), b"1234").unwrap();

        let junction_path = base.join("link_to_outside");
        let status = silent_cmd("cmd")
            .args([
                "/c",
                "mklink",
                "/J",
                &junction_path.to_string_lossy(),
                &outside.to_string_lossy(),
            ])
            .status()
            .unwrap();
        assert!(status.success(), "mklink /J should succeed");

        let (size, count) = CleanerManager::calculate_dir_stats(&base, false);
        assert_eq!(count, 1);
        assert_eq!(size, 4);

        let (freed, deleted, errs) = CleanerManager::clean_directory_contents(&base, false);
        assert_eq!(errs, 0);
        assert_eq!(deleted, 1);
        assert_eq!(freed, 4);
        assert!(outside.join("precious.txt").exists(), "Junction target must NOT be deleted!");

        let _ = fs::remove_dir_all(&base);
        let _ = fs::remove_dir_all(&outside);
    }
}

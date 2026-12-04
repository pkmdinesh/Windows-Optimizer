use crate::utils::silent_cmd;
use colored::*;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BloatwareApp {
    pub display_name: String,
    pub package_pattern: String,
    pub description: String,
    pub is_installed: bool,
}

pub struct DebloatManager;

impl DebloatManager {
    pub const PROTECTED_WHITELIST: &'static [&'static str] = &[
        "Microsoft.WindowsStore",
        "Microsoft.DesktopAppInstaller",
        "Microsoft.WindowsTerminal",
        "Microsoft.VCLibs",
        "Microsoft.UI.Xaml",
        "Microsoft.NET.Native",
        "Microsoft.WindowsCalculator",
        "Microsoft.WindowsCamera",
        "Microsoft.ScreenSketch",
    ];

    pub const CURATED_BLOATWARE_LIST: &'static [(&'static str, &'static str, &'static str)] = &[
        ("Cortana", "*Cortana*", "Microsoft Cortana Assistant (Deprecated)"),
        ("Clipchamp Video Editor", "*Clipchamp*", "Pre-installed cloud video editor"),
        ("MSN News", "*BingNews*", "MSN News and feeds app"),
        ("MSN Weather", "*BingWeather*", "MSN Weather app"),
        ("Get Help", "*GetHelp*", "Diagnostic help app"),
        ("Tips & Get Started", "*Getstarted*", "Windows introductory promotional tips"),
        ("Microsoft Solitaire Collection", "*SolitaireCollection*", "Solitaire game with ads"),
        ("Mixed Reality Portal", "*MixedReality.Portal*", "Windows Mixed Reality portal"),
        ("People", "*Microsoft.People*", "Windows contacts app"),
        ("Skype", "*SkypeApp*", "Legacy Skype client"),
        ("Feedback Hub", "*WindowsFeedbackHub*", "Microsoft user survey and feedback telemetry"),
        ("Microsoft Copilot", "*Microsoft.Copilot*", "Pre-installed Windows Copilot web wrapper"),
        ("TikTok Preload", "*TikTok*", "Sponsored TikTok app"),
        ("Disney+ Preload", "*Disney*", "Sponsored Disney+ app"),
        ("Spotify Preload", "*Spotify*", "Sponsored Spotify desktop app"),
    ];

    /// Scans the system for installed bloatware packages by parsing structured JSON from Get-AppxPackage
    pub fn scan_installed_bloatware() -> Vec<BloatwareApp> {
        let script = r#"
        @(Get-AppxPackage | Select-Object -ExpandProperty Name) | ConvertTo-Json -Compress
        "#;

        let output = silent_cmd("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", script])
            .output();

        let mut package_names: Vec<String> = Vec::new();
        if let Ok(out) = output {
            let raw = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if let Ok(val) = serde_json::from_str::<Value>(&raw) {
                match val {
                    Value::Array(arr) => {
                        for item in arr {
                            if let Some(s) = item.as_str() {
                                package_names.push(s.to_lowercase());
                            }
                        }
                    }
                    Value::String(s) => {
                        package_names.push(s.to_lowercase());
                    }
                    _ => {}
                }
            }
        }

        let mut results = Vec::new();
        for (display_name, pattern, desc) in Self::CURATED_BLOATWARE_LIST {
            let clean_pat = pattern.replace('*', "").to_lowercase();
            let is_installed = package_names.iter().any(|pkg| pkg.contains(&clean_pat));

            results.push(BloatwareApp {
                display_name: display_name.to_string(),
                package_pattern: pattern.to_string(),
                description: desc.to_string(),
                is_installed,
            });
        }

        results
    }

    fn wildcard_matches(pattern: &str, text: &str) -> bool {
        let p: Vec<char> = pattern.chars().collect();
        let t: Vec<char> = text.chars().collect();
        let (mut pi, mut ti) = (0usize, 0usize);
        let (mut star_idx, mut match_idx) = (None::<usize>, 0usize);

        while ti < t.len() {
            if pi < p.len() && p[pi] == t[ti] {
                pi += 1;
                ti += 1;
            } else if pi < p.len() && p[pi] == '*' {
                star_idx = Some(pi);
                match_idx = ti;
                pi += 1;
            } else if let Some(si) = star_idx {
                pi = si + 1;
                match_idx += 1;
                ti = match_idx;
            } else {
                return false;
            }
        }
        while pi < p.len() && p[pi] == '*' {
            pi += 1;
        }
        pi == p.len()
    }

    fn validate_package_pattern(pattern: &str) -> Result<(), String> {
        let valid_chars = pattern
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '*' || c == '_' || c == '-');
        let non_wildcard_len = pattern.chars().filter(|&c| c != '*').count();
        if !valid_chars || pattern.is_empty() || non_wildcard_len < 3 {
            return Err("Invalid package pattern.".to_string());
        }

        let pat_lower = pattern.to_lowercase();
        let pat_stripped = pat_lower.replace('*', "");
        for safe in Self::PROTECTED_WHITELIST {
            let safe_lower = safe.to_lowercase();
            let short_name = safe_lower.strip_prefix("microsoft.").unwrap_or(&safe_lower);
            if pat_lower.contains(&safe_lower)
                || Self::wildcard_matches(&pat_lower, &safe_lower)
                || pat_stripped.contains(short_name)
            {
                return Err(format!(
                    "Protection violation: '{}' is a protected system core package.",
                    safe
                ));
            }
        }
        Ok(())
    }

    /// Removes a specific app package safely (enforcing whitelist and sanitizing input)
    pub fn remove_package(pattern: &str) -> Result<String, String> {
        Self::validate_package_pattern(pattern)?;

        let script = format!(
            r#"
            $pkgs = Get-AppxPackage -Name '{}' -ErrorAction SilentlyContinue
            if ($pkgs) {{ $pkgs | Remove-AppxPackage -ErrorAction Stop }}
            $prov = Get-AppxProvisionedPackage -Online -ErrorAction SilentlyContinue | Where-Object {{ $_.DisplayName -like '{}' }}
            if ($prov) {{ $prov | Remove-AppxProvisionedPackage -Online -ErrorAction SilentlyContinue }}
            "#,
            pattern, pattern
        );

        let output = silent_cmd("powershell")
            .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", &script])
            .output()
            .map_err(|e| e.to_string())?;

        if output.status.success() {
            Ok(format!("Successfully removed package matching {}", pattern))
        } else {
            let err = String::from_utf8_lossy(&output.stderr).trim().to_string();
            Err(if err.is_empty() {
                "Failed to remove package (may require Administrator privileges).".to_string()
            } else {
                err
            })
        }
    }

    /// Batch purges all detected safe bloatware
    pub fn purge_all_safe_bloatware() -> Vec<String> {
        let mut actions = Vec::new();
        let scanned = Self::scan_installed_bloatware();

        for app in scanned.into_iter().filter(|a| a.is_installed) {
            println!(
                "{}",
                format!("    [-] Removing {}...", app.display_name).cyan()
            );
            match Self::remove_package(&app.package_pattern) {
                Ok(msg) => actions.push(format!("{}: {}", app.display_name, msg)),
                Err(e) => actions.push(format!("Failed to remove {}: {}", app.display_name, e)),
            }
        }

        actions
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_protected_whitelist_blocks_store() {
        let res = DebloatManager::remove_package("Microsoft.WindowsStore");
        assert!(res.is_err());
        assert!(res.unwrap_err().contains("protected"));
    }

    #[test]
    fn test_protected_whitelist_blocks_wildcards() {
        assert!(DebloatManager::validate_package_pattern("*").is_err());
        assert!(DebloatManager::validate_package_pattern("*Store*").is_err());
        assert!(DebloatManager::validate_package_pattern("Microsoft.*").is_err());
        assert!(DebloatManager::validate_package_pattern("*Calculator*").is_err());
        assert!(DebloatManager::validate_package_pattern("*VCLibs.140*").is_err());
        assert!(DebloatManager::validate_package_pattern("*UI.Xaml.2*").is_err());
        assert!(DebloatManager::validate_package_pattern("*NET.Native.Framework*").is_err());
        assert!(DebloatManager::validate_package_pattern("*Cortana*").is_ok());
        assert!(DebloatManager::validate_package_pattern("*Microsoft.Copilot*").is_ok());
    }

    #[test]
    fn test_rejects_injection_chars() {
        let res = DebloatManager::remove_package("foo; Remove-Item C:\\");
        assert!(res.is_err());
    }
}

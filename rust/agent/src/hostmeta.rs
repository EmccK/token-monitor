use std::sync::OnceLock;

fn run_text(program: &str, args: &[&str]) -> Option<String> {
    let output = std::process::Command::new(program)
        .args(args)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8(output.stdout).ok()
}

fn chassis_kind(values: &[i32]) -> &'static str {
    if values
        .iter()
        .any(|kind| [8, 9, 10, 14, 30, 31, 32].contains(kind))
    {
        "laptop"
    } else if values.iter().any(|kind| [23, 28, 29].contains(kind)) {
        "server"
    } else if values
        .iter()
        .any(|kind| [3, 4, 5, 6, 7, 13, 15, 16, 24].contains(kind))
    {
        "desktop"
    } else {
        "computer"
    }
}

fn kernel_release() -> String {
    run_text("/bin/uname", &["-r"])
        .or_else(|| run_text("uname", &["-r"]))
        .map(|text| text.trim().chars().take(128).collect())
        .unwrap_or_default()
}

fn detect_device_kind(platform: &str) -> &'static str {
    if platform == "darwin" {
        if let Some(text) = run_text(
            "/usr/sbin/system_profiler",
            &["SPHardwareDataType", "-json"],
        ) {
            if let Ok(json) = serde_json::from_str::<serde_json::Value>(&text) {
                let name = json
                    .get("SPHardwareDataType")
                    .and_then(serde_json::Value::as_array)
                    .and_then(|items| items.first())
                    .and_then(|item| item.get("machine_name"))
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("");
                if name.to_ascii_lowercase().contains("macbook") {
                    return "laptop";
                }
                if name.to_ascii_lowercase().contains("mac mini") {
                    return "mini";
                }
                if name.to_ascii_lowercase().contains("mac studio")
                    || name.to_ascii_lowercase().contains("mac pro")
                {
                    return "workstation";
                }
                if name.to_ascii_lowercase().contains("imac") {
                    return "desktop";
                }
            }
        }
        "computer"
    } else if platform == "linux" {
        let release = kernel_release();
        if release.to_ascii_lowercase().contains("microsoft")
            || release.to_ascii_lowercase().contains("wsl")
        {
            return "linux";
        }
        let kind = std::fs::read_to_string("/sys/class/dmi/id/chassis_type")
            .ok()
            .and_then(|text| text.trim().parse::<i32>().ok())
            .map(|value| chassis_kind(&[value]))
            .unwrap_or("computer");
        if kind == "computer" { "linux" } else { kind }
    } else if platform == "win32" {
        if let Some(output) = run_text(
            "powershell.exe",
            &[
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Get-CimInstance Win32_SystemEnclosure | ForEach-Object { $_.ChassisTypes }",
            ],
        ) {
            let values = output
                .split_whitespace()
                .filter_map(|part| part.parse::<i32>().ok())
                .collect::<Vec<_>>();
            return chassis_kind(&values);
        }
        "computer"
    } else {
        "computer"
    }
}

pub fn host_device_kind(platform: &str) -> &'static str {
    static KIND: OnceLock<&'static str> = OnceLock::new();
    KIND.get_or_init(|| detect_device_kind(platform))
}

fn normalize_os_name(value: &str) -> String {
    value.trim().chars().take(64).collect()
}

fn normalize_os_version(value: &str) -> String {
    value.trim().chars().take(128).collect()
}

fn unquote_os_release(value: &str) -> String {
    let raw = value.trim();
    if raw.len() >= 2 && raw.starts_with('"') && raw.ends_with('"') {
        raw[1..raw.len() - 1]
            .replace("\\\"", "\"")
            .replace("\\\\", "\\")
    } else if raw.len() >= 2 && raw.starts_with('\'') && raw.ends_with('\'') {
        raw[1..raw.len() - 1].to_string()
    } else {
        raw.to_string()
    }
}

fn linux_os_info() -> (String, String) {
    let mut values = std::collections::HashMap::new();
    for path in ["/etc/os-release", "/usr/lib/os-release"] {
        if let Ok(text) = std::fs::read_to_string(path) {
            for line in text.lines() {
                if let Some((key, value)) = line.split_once('=') {
                    values.insert(key.to_string(), unquote_os_release(value));
                }
            }
            break;
        }
    }
    let name = normalize_os_name(values.get("NAME").map(String::as_str).unwrap_or(""));
    if !name.is_empty() {
        let pretty =
            normalize_os_version(values.get("PRETTY_NAME").map(String::as_str).unwrap_or(""));
        let pretty_version = if pretty.to_lowercase().starts_with(&name.to_lowercase()) {
            pretty.get(name.len()..).unwrap_or("").trim().to_string()
        } else {
            String::new()
        };
        let distro_version = normalize_os_version(if !pretty_version.is_empty() {
            &pretty_version
        } else {
            values
                .get("VERSION_ID")
                .or_else(|| values.get("VERSION"))
                .map(String::as_str)
                .unwrap_or("")
        });
        let release = if distro_version.is_empty() {
            kernel_release()
        } else {
            String::new()
        };
        return (
            name,
            if !distro_version.is_empty() {
                distro_version
            } else if !release.is_empty() {
                format!("kernel {release}")
            } else {
                String::new()
            },
        );
    }
    let release = kernel_release();
    (
        String::from("Linux"),
        if release.is_empty() {
            String::new()
        } else {
            format!("kernel {release}")
        },
    )
}

fn detect_os_info(platform: &str) -> (String, String) {
    if platform == "darwin" {
        let version = run_text("/usr/bin/sw_vers", &["-productVersion"])
            .map(|text| normalize_os_version(&text))
            .unwrap_or_default();
        (String::from("macOS"), version)
    } else if platform == "linux" {
        linux_os_info()
    } else if platform == "win32" {
        // Registry probing remains a Windows shell concern; keep the same key
        // shape even when the command is unavailable.
        (String::from("Windows"), String::new())
    } else {
        (platform.to_string(), kernel_release())
    }
}

pub fn host_os_info(platform: &str) -> (String, String) {
    static INFO: OnceLock<(String, String)> = OnceLock::new();
    INFO.get_or_init(|| detect_os_info(platform)).clone()
}

pub fn app_version() -> &'static str {
    env!("TOKEN_MONITOR_APP_VERSION")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chassis_rules_match_smbios_groups() {
        assert_eq!(chassis_kind(&[9]), "laptop");
        assert_eq!(chassis_kind(&[23]), "server");
        assert_eq!(chassis_kind(&[3]), "desktop");
        assert_eq!(chassis_kind(&[1]), "computer");
    }

    #[test]
    fn version_is_injected_from_package_manifest() {
        assert!(!app_version().is_empty());
    }
}

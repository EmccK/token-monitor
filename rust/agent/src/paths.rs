use std::collections::HashMap;
use std::path::PathBuf;

pub fn shared_data_dir(env: &HashMap<String, String>, platform: &str, home_dir: &str) -> PathBuf {
    if let Some(dir) = env.get("TOKEN_MONITOR_SHARED_DIR") {
        return PathBuf::from(dir);
    }
    let home = PathBuf::from(home_dir);
    if platform == "darwin" {
        home.join("Library")
            .join("Application Support")
            .join("Token Monitor")
    } else if platform == "win32" {
        env.get("APPDATA")
            .map_or_else(|| home.join("AppData").join("Roaming"), PathBuf::from)
            .join("Token Monitor")
    } else {
        env.get("XDG_CONFIG_HOME")
            .map_or_else(|| home.join(".config"), PathBuf::from)
            .join("Token Monitor")
    }
}

pub fn pid_file_path(data_dir: &std::path::Path) -> PathBuf {
    data_dir.join("agent.pid")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_dir_matches_platform_rules() {
        let env = HashMap::new();
        assert_eq!(
            shared_data_dir(&env, "darwin", "/u"),
            PathBuf::from("/u/Library/Application Support/Token Monitor")
        );
        assert_eq!(
            shared_data_dir(&env, "linux", "/u"),
            PathBuf::from("/u/.config/Token Monitor")
        );
        let mut win = HashMap::new();
        win.insert("APPDATA".to_string(), "C:/Roaming".to_string());
        assert_eq!(
            shared_data_dir(&win, "win32", "C:/u"),
            PathBuf::from("C:/Roaming/Token Monitor")
        );
    }
}

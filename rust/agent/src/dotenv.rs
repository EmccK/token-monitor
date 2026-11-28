use std::path::{Path, PathBuf};

fn find_upward(start: &Path) -> Option<PathBuf> {
    for directory in start.ancestors() {
        let candidate = directory.join(".env");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Rust binary adaptation of the Node development `.env` lookup: a user can
/// run from a project checkout or place a `.env` beside the installed binary.
/// The executable path itself is not walked upward: loading `/usr/local/.env`
/// or `/.env` as a side effect would be surprising. `dotenvy` keeps process
/// environment precedence by not overriding keys that are already set.
pub fn load_dotenv() -> Option<PathBuf> {
    if let Ok(cwd) = std::env::current_dir()
        && let Some(path) = find_upward(&cwd)
    {
        let _ = dotenvy::from_path(&path);
        return Some(path);
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(parent) = exe.parent()
    {
        let path = parent.join(".env");
        if path.is_file() {
            let _ = dotenvy::from_path(&path);
            return Some(path);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_env_upward() {
        let root = std::env::temp_dir().join(format!("tm-dotenv-{}", std::process::id()));
        let nested = root.join("a/b");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(root.join(".env"), "TOKEN_MONITOR_TEST=1\n").unwrap();
        assert_eq!(find_upward(&nested), Some(root.join(".env")));
    }
}

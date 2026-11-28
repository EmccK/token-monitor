use std::path::{Path, PathBuf};

pub struct PidFileGuard {
    path: PathBuf,
}

impl PidFileGuard {
    pub fn register(path: &Path) -> Result<Self, String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        std::fs::write(path, std::process::id().to_string()).map_err(|error| error.to_string())?;
        Ok(Self {
            path: path.to_path_buf(),
        })
    }
}

impl Drop for PidFileGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::pid_file_path;

    #[test]
    fn guard_writes_and_removes_pid_file() {
        let dir =
            std::env::temp_dir().join(format!("token-monitor-agent-pid-{}", std::process::id()));
        let path = pid_file_path(&dir);
        {
            let _guard = PidFileGuard::register(&path).unwrap();
            assert_eq!(
                std::fs::read_to_string(&path).unwrap(),
                std::process::id().to_string()
            );
        }
        assert!(!path.exists());
    }
}

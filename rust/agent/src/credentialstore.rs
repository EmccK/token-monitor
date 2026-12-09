use serde_json::{Map, Value};
use std::fs::OpenOptions;
#[cfg(unix)]
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use crate::random::uuid_v4;

fn object(entries: &[(&str, Value)]) -> Value {
    let mut out = Map::new();
    for (key, value) in entries {
        out.insert((*key).to_string(), value.clone());
    }
    Value::Object(out)
}

fn empty_document() -> Value {
    object(&[
        ("version", Value::from(1)),
        ("credentials", Value::Object(Map::new())),
        ("migrations", Value::Object(Map::new())),
    ])
}

/// Reformat the exact compact `JSON.stringify` output as
/// `JSON.stringify(value, null, 2)` without changing number or string lexemes.
fn pretty2(value: &Value) -> String {
    let compact = jssemantics::stringify(value);
    let chars: Vec<char> = compact.chars().collect();
    let mut out = String::with_capacity(compact.len() + 32);
    let mut indent = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    let write_indent = |out: &mut String, indent: usize| {
        out.push('\n');
        out.push_str(&"  ".repeat(indent));
    };
    for index in 0..chars.len() {
        let ch = chars[index];
        if in_string {
            out.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        match ch {
            '"' => {
                in_string = true;
                out.push('"');
            }
            '{' | '[' => {
                let closing = if ch == '{' { '}' } else { ']' };
                out.push(ch);
                if chars.get(index + 1) == Some(&closing) {
                    // Empty containers stay on one line; the closer is emitted next.
                } else {
                    indent += 1;
                    write_indent(&mut out, indent);
                }
            }
            '}' | ']' => {
                let opening = if ch == '}' { '{' } else { '[' };
                if index > 0 && chars.get(index - 1) == Some(&opening) {
                    out.push(ch);
                } else {
                    indent = indent.saturating_sub(1);
                    write_indent(&mut out, indent);
                    out.push(ch);
                }
            }
            ',' => {
                out.push(',');
                write_indent(&mut out, indent);
            }
            ':' => out.push_str(": "),
            _ => out.push(ch),
        }
    }
    out
}

pub fn write_private_json_atomic(file_path: &Path, value: &Value) -> Result<(), String> {
    let directory = file_path
        .parent()
        .ok_or_else(|| String::from("credential path has no parent"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(directory)
            .map_err(|error| error.to_string())?;
    }
    #[cfg(not(unix))]
    std::fs::create_dir_all(directory).map_err(|error| error.to_string())?;

    let temporary = PathBuf::from(format!(
        "{}.{}.{}.tmp",
        file_path.display(),
        std::process::id(),
        uuid_v4()
    ));
    let mut renamed = false;
    let result = (|| -> Result<(), String> {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options
            .open(&temporary)
            .map_err(|error| error.to_string())?;
        file.write_all(format!("{}\n", pretty2(value)).as_bytes())
            .map_err(|error| error.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            if unsafe { libc::fchmod(file.as_raw_fd(), 0o600) } != 0 {
                return Err(std::io::Error::last_os_error().to_string());
            }
        }
        file.sync_all().map_err(|error| error.to_string())?;
        drop(file);
        std::fs::rename(&temporary, file_path).map_err(|error| error.to_string())?;
        renamed = true;
        #[cfg(unix)]
        {
            let directory_file = File::open(directory).map_err(|error| error.to_string())?;
            directory_file
                .sync_all()
                .map_err(|error| error.to_string())?;
        }
        Ok(())
    })();
    if result.is_err() && !renamed {
        let _ = std::fs::remove_file(&temporary);
    }
    result
}

pub fn read_regular_file_no_follow(file_path: &Path, description: &str) -> Result<String, String> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    let mut file = match options.open(file_path) {
        Ok(file) => file,
        Err(error) => {
            #[cfg(unix)]
            if error.raw_os_error() == Some(libc::ELOOP) {
                return Err(format!("{description} must be a regular file"));
            }
            return Err(error.to_string());
        }
    };
    let metadata = file.metadata().map_err(|error| error.to_string())?;
    if !metadata.file_type().is_file() {
        return Err(format!("{description} must be a regular file"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;
        if unsafe { libc::fchmod(file.as_raw_fd(), 0o600) } != 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
    }
    let mut raw = Vec::new();
    file.read_to_end(&mut raw)
        .map_err(|error| error.to_string())?;
    Ok(String::from_utf8_lossy(&raw).into_owned())
}

fn normalize_document(value: &Value) -> Result<Value, String> {
    let Some(original) = value.as_object() else {
        return Err(String::from("Credential store must contain a JSON object"));
    };
    if value.get("version").and_then(Value::as_f64) != Some(1.0) {
        return Err(format!(
            "Unsupported credential store version: {}",
            jssemantics::string_convert(&value.get("version").cloned().unwrap_or(Value::Null))
        ));
    }
    let mut out = original.clone();
    out.insert(String::from("version"), Value::from(1));
    let credentials = value
        .get("credentials")
        .filter(|item| item.is_object())
        .cloned()
        .unwrap_or_else(|| Value::Object(Map::new()));
    let migrations = value
        .get("migrations")
        .filter(|item| item.is_object())
        .cloned()
        .unwrap_or_else(|| Value::Object(Map::new()));
    out.insert(String::from("credentials"), credentials);
    out.insert(String::from("migrations"), migrations);
    Ok(Value::Object(out))
}

#[cfg(test)]
type WriteFailure = std::sync::Arc<dyn Fn(&Value) -> bool + Send + Sync>;

#[derive(Clone)]
pub struct CredentialStore {
    pub file_path: PathBuf,
    #[cfg(test)]
    write_failure: Option<WriteFailure>,
}

impl CredentialStore {
    pub fn new(file_path: PathBuf) -> Self {
        Self {
            file_path,
            #[cfg(test)]
            write_failure: None,
        }
    }

    #[cfg(test)]
    pub fn with_write_failure(
        file_path: PathBuf,
        write_failure: impl Fn(&Value) -> bool + Send + Sync + 'static,
    ) -> Self {
        Self {
            file_path,
            write_failure: Some(std::sync::Arc::new(write_failure)),
        }
    }

    pub fn read_document(&self) -> Result<Value, String> {
        let raw = match read_regular_file_no_follow(&self.file_path, "Credential store") {
            Ok(raw) => raw,
            Err(error) if error.contains("No such file") || error.contains("os error 2") => {
                return Ok(empty_document());
            }
            Err(error) => return Err(error),
        };
        let parsed: Value = serde_json::from_str(&raw).map_err(|error| error.to_string())?;
        normalize_document(&parsed)
    }

    pub fn write_document(&self, document: &Value) -> Result<Value, String> {
        #[cfg(test)]
        if self
            .write_failure
            .as_ref()
            .is_some_and(|failure| failure(document))
        {
            return Err(String::from("injected credential write failure"));
        }
        // Saving through an existing store first validates the on-disk
        // document; malformed or future-version credentials are never reset.
        if self.file_path.exists() {
            self.read_document()?;
        }
        let normalized = normalize_document(document)?;
        write_private_json_atomic(&self.file_path, &normalized)?;
        Ok(normalized)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tempdir(name: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("tm-credential-store-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn malformed_and_unknown_versions_are_never_rewritten() {
        for contents in [
            "{broken",
            "{\"version\":0,\"credentials\":{},\"migrations\":{}}\n",
            "{\"version\":2,\"credentials\":{},\"migrations\":{}}\n",
        ] {
            let root = tempdir("malformed");
            let file = root.join("agent-sync-credentials.json");
            std::fs::write(&file, contents).unwrap();
            let store = CredentialStore::new(file.clone());
            assert!(store.read_document().is_err());
            assert_eq!(std::fs::read_to_string(&file).unwrap(), contents);
            assert!(store.write_document(&empty_document()).is_err());
            assert_eq!(std::fs::read_to_string(&file).unwrap(), contents);
            let _ = std::fs::remove_dir_all(root);
        }
    }

    #[test]
    fn invalid_utf8_is_malformed_and_never_rewritten() {
        let root = tempdir("invalid-utf8");
        let file = root.join("agent-sync-credentials.json");
        let bytes = [
            b'{', b'"', b'v', b'e', b'r', b's', b'i', b'o', b'n', b'"', b':', 0xff, b'}',
        ];
        std::fs::write(&file, bytes).unwrap();
        let store = CredentialStore::new(file.clone());
        assert!(store.read_document().is_err());
        assert!(store.write_document(&empty_document()).is_err());
        assert_eq!(std::fs::read(&file).unwrap(), bytes);
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn writes_owner_only_json_and_rejects_symlinks() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempdir("private");
        let nested = root.join("private-dir");
        let file = nested.join("agent-sync-credentials.json");
        let store = CredentialStore::new(file.clone());
        let document = store.write_document(&object(&[
            ("version", Value::from(1)),
            ("credentials", object(&[("hub", object(&[]))])),
            ("migrations", Value::Object(Map::new())),
        ]));
        assert!(document.is_ok());
        assert_eq!(
            std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "{\n  \"version\": 1,\n  \"credentials\": {\n    \"hub\": {}\n  },\n  \"migrations\": {}\n}\n"
        );
        let target = root.join("target.json");
        std::fs::write(&target, "{\"version\":1}").unwrap();
        let link = root.join("linked.json");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(read_regular_file_no_follow(&link, "Credential store").is_err());
        let _ = std::fs::remove_dir_all(root);
    }
}

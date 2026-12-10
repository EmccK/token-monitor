use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use serde_json::Value;
use sha2::{Digest, Sha256};
use zstd::stream::raw::{InBuffer, Operation, OutBuffer};

const HEADER_READ_BYTES: usize = 64 * 1024;
const DSH_SESSION_DIR_DEPTH: usize = 2;
const ZSTD_MAGIC: u32 = 0xFD2F_B528;
const DSH_SESSION_TITLE_READ_BYTES: usize = 256 * 1024;
const DSH_SESSION_CONTINUITY_BYTES: u64 = 64 * 1024;
const JS_DATE_RANGE_MS: f64 = 8_640_000_000_000_000.0;

#[derive(Clone, Debug, Default)]
pub struct DshSessionCache {
    files: HashMap<(String, String), DshFileEntry>,
}

#[derive(Clone, Debug)]
struct DshFileEntry {
    file_path: PathBuf,
    created_at: Option<Value>,
    cwd: Option<String>,
    stat_fingerprint: String,
    directory_fingerprint: String,
    session_state: Option<DshSessionState>,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct DshContinuity {
    size: u64,
    hash: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct DshSessionState {
    title: String,
    context_window: f64,
    context_tokens: f64,
    turn_ended: Option<bool>,
    offset: u64,
    size: u64,
    mtime_ms: f64,
    identity: String,
    continuity: Option<DshContinuity>,
}

#[derive(Clone, Debug, Default)]
pub struct DshMetadata {
    pub title: String,
    pub started_at: String,
    pub last_used_at: String,
    pub project_path: Option<String>,
    pub turn_ended: Option<bool>,
    pub context_window: f64,
    pub context_tokens: f64,
}

#[derive(Clone, Debug)]
struct DshHeader {
    id: String,
    created_at: Option<Value>,
    cwd: Option<String>,
}

fn trim_ecma(value: &str) -> &str {
    jssemantics::js_trim(value)
}

fn non_empty(value: &str) -> &str {
    trim_ecma(value)
}

fn join_platform_path(platform: &str, root: &str, part: &str) -> String {
    let separator = if platform == "win32" { '\\' } else { '/' };
    let mut current = non_empty(root).to_string();
    let next = non_empty(part);
    if next.is_empty() {
        return current;
    }
    if current.is_empty() {
        return next.to_string();
    }
    while current.ends_with('\\') || current.ends_with('/') {
        current.pop();
    }
    let next = next.trim_start_matches(['\\', '/']);
    current.push(separator);
    current.push_str(next);
    current
}

fn normalize_posix_path(path: &str) -> String {
    let absolute = path.starts_with('/');
    let trailing = path.len() > 1 && path.ends_with('/');
    let mut parts = Vec::new();
    for part in path.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            if parts.last().is_some_and(|last| *last != "..") {
                parts.pop();
            } else if !absolute {
                parts.push(part);
            }
        } else {
            parts.push(part);
        }
    }
    let mut out = if absolute {
        String::from("/")
    } else {
        String::new()
    };
    out.push_str(&parts.join("/"));
    if out.is_empty() {
        out.push('.');
    }
    if trailing && out.len() > 1 && !out.ends_with('/') {
        out.push('/');
    }
    out
}

fn normalize_win32_path(path: &str) -> String {
    let path = path.replace('/', "\\");
    let trailing = path.len() > 1 && path.ends_with('\\');
    let (prefix, rest) = if let Some(rest) = path.strip_prefix("\\\\") {
        let mut pieces = rest.splitn(2, '\\');
        let server = pieces.next().unwrap_or_default();
        let remainder = pieces.next().unwrap_or_default();
        (format!("\\\\{server}"), remainder.to_string())
    } else if path.len() >= 2 && path.as_bytes()[1] == b':' {
        (
            path[..2].to_string(),
            path[2..].trim_start_matches('\\').to_string(),
        )
    } else {
        (String::new(), path.trim_start_matches('\\').to_string())
    };
    let rooted = !prefix.is_empty() || path.starts_with('\\');
    let mut parts = Vec::new();
    for part in rest.split('\\') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            if parts.last().is_some_and(|last| *last != "..") {
                parts.pop();
            } else if !rooted {
                parts.push(part);
            }
        } else {
            parts.push(part);
        }
    }
    let mut out = prefix;
    if rooted && !out.ends_with('\\') {
        out.push('\\');
    }
    out.push_str(&parts.join("\\"));
    if out.is_empty() {
        out.push('.');
    }
    if trailing && out.len() > 1 && !out.ends_with('\\') {
        out.push('\\');
    }
    out
}

fn normalize_platform_path(path: &str, platform: &str) -> String {
    if platform == "win32" {
        normalize_win32_path(path)
    } else {
        normalize_posix_path(path)
    }
}

fn dsh_home(home: &Path, env: &HashMap<String, String>, platform: &str) -> String {
    if let Some(configured) = env
        .get("DSH_HOME")
        .map(|value| non_empty(value))
        .filter(|value| !value.is_empty())
    {
        return configured.to_string();
    }
    let home_text = home.to_string_lossy();
    let configured_home = non_empty(&home_text);
    let base = if !configured_home.is_empty() {
        configured_home.to_string()
    } else if platform == "win32" {
        env.get("USERPROFILE")
            .map(|value| non_empty(value))
            .filter(|value| !value.is_empty())
            .or_else(|| {
                env.get("HOME")
                    .map(|value| non_empty(value))
                    .filter(|value| !value.is_empty())
            })
            .map(str::to_string)
            .unwrap_or_else(|| {
                let drive = env
                    .get("HOMEDRIVE")
                    .map(|value| non_empty(value))
                    .unwrap_or("");
                let path = env
                    .get("HOMEPATH")
                    .map(|value| non_empty(value))
                    .unwrap_or("");
                join_platform_path(platform, drive, path)
            })
    } else {
        env.get("HOME")
            .map(|value| non_empty(value))
            .unwrap_or("")
            .to_string()
    };
    join_platform_path(platform, &base, ".dsh")
}

pub(crate) fn resolve_dsh_sessions_root(
    home: &Path,
    env: &HashMap<String, String>,
    platform: &str,
) -> PathBuf {
    let sessions = join_platform_path(platform, &dsh_home(home, env, platform), "sessions");
    PathBuf::from(normalize_platform_path(&sessions, platform))
}

fn is_dsh_session_log_name(name: &str) -> bool {
    if name == "session.jsonl" || name == "session.jsonl.zstd" {
        return true;
    }
    let Some(rest) = name.strip_prefix("session.v") else {
        return false;
    };
    let digits = rest.chars().take_while(|ch| ch.is_ascii_digit()).count();
    if digits == 0 {
        return false;
    }
    matches!(&rest[digits..], ".jsonl" | ".jsonl.zstd")
}

fn dsh_session_log_rank(name: &str) -> f64 {
    if !is_dsh_session_log_name(name) {
        return -1.0;
    }
    let Some(rest) = name.strip_prefix("session.v") else {
        return 0.0;
    };
    let digits = rest.chars().take_while(|ch| ch.is_ascii_digit()).count();
    if digits == 0 {
        return 0.0;
    }
    rest[..digits].parse::<f64>().unwrap_or(f64::INFINITY)
}

fn sort_dsh_session_log_names(names: &mut [String]) {
    names.sort_by(|a, b| {
        dsh_session_log_rank(b)
            .partial_cmp(&dsh_session_log_rank(a))
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| jssemantics::utf16_cmp(a, b))
    });
}

pub(crate) fn preferred_dsh_session_file_in_directory(dir: &Path) -> Option<PathBuf> {
    let entries = std::fs::read_dir(dir).ok()?;
    let mut names = entries
        .filter_map(Result::ok)
        .filter(|entry| {
            entry
                .file_type()
                .map(|kind| kind.is_file())
                .unwrap_or(false)
        })
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| is_dsh_session_log_name(name))
        .collect::<Vec<_>>();
    sort_dsh_session_log_names(&mut names);
    names.first().map(|name| dir.join(name))
}

pub(crate) fn dsh_session_files(root: &Path) -> Vec<PathBuf> {
    let mut by_dir = Vec::<(PathBuf, Vec<String>)>::new();
    let mut dir_indexes = HashMap::<PathBuf, usize>::new();
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.filter_map(Result::ok) {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                if depth < DSH_SESSION_DIR_DEPTH {
                    stack.push((entry.path(), depth + 1));
                }
            } else if kind.is_file() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if !is_dsh_session_log_name(&name) {
                    continue;
                }
                let index = *dir_indexes.entry(dir.clone()).or_insert_with(|| {
                    by_dir.push((dir.clone(), Vec::new()));
                    by_dir.len() - 1
                });
                by_dir[index].1.push(name);
            }
        }
    }
    let mut files = Vec::new();
    for (dir, mut names) in by_dir {
        sort_dsh_session_log_names(&mut names);
        files.extend(names.into_iter().map(|name| dir.join(name)));
    }
    files
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct ZstdFrame {
    pub(crate) start: usize,
    pub(crate) end: usize,
}

pub(crate) fn scan_zstd_frames(buffer: &[u8], max_frames: usize) -> Vec<ZstdFrame> {
    let mut frames = Vec::new();
    let mut offset = 0usize;
    while offset < buffer.len() {
        if frames.len() >= max_frames {
            return frames;
        }
        let start = offset;
        if buffer.len() - offset < 4 {
            return frames;
        }
        if u32::from_le_bytes(buffer[offset..offset + 4].try_into().unwrap()) != ZSTD_MAGIC {
            return frames;
        }
        offset += 4;
        if offset == buffer.len() {
            return frames;
        }
        let descriptor = buffer[offset];
        offset += 1;
        if descriptor & 0x18 != 0 {
            return frames;
        }
        let content_size_flag = descriptor >> 6;
        let single_segment = descriptor & 0x20 != 0;
        let checksum = descriptor & 0x04 != 0;
        let dictionary_flag = descriptor & 0x03;
        let dictionary_bytes = if dictionary_flag == 3 {
            4
        } else {
            usize::from(dictionary_flag)
        };
        let content_size_bytes = if content_size_flag == 0 {
            usize::from(single_segment)
        } else {
            1usize << content_size_flag
        };
        let remaining_header_bytes =
            usize::from(!single_segment) + dictionary_bytes + content_size_bytes;
        if buffer.len() - offset < remaining_header_bytes {
            return frames;
        }
        offset += remaining_header_bytes;
        loop {
            if buffer.len() - offset < 3 {
                return frames;
            }
            let block_header = u32::from(buffer[offset])
                | (u32::from(buffer[offset + 1]) << 8)
                | (u32::from(buffer[offset + 2]) << 16);
            offset += 3;
            let last_block = block_header & 1 != 0;
            let block_type = (block_header >> 1) & 0x03;
            let block_size = (block_header >> 3) as usize;
            if block_type == 0x03 {
                return frames;
            }
            let payload_bytes = if block_type == 0x01 { 1 } else { block_size };
            if buffer.len() - offset < payload_bytes {
                return frames;
            }
            offset += payload_bytes;
            if last_block {
                break;
            }
        }
        if checksum {
            if buffer.len() - offset < 4 {
                return frames;
            }
            offset += 4;
        }
        frames.push(ZstdFrame { start, end: offset });
    }
    frames
}

fn decode_exact_zstd_frame(bytes: &[u8]) -> Result<Vec<u8>, ()> {
    zstd::stream::decode_all(bytes).map_err(|_| ())
}

fn decode_zstd_buffer(buffer: &[u8], frames: &[ZstdFrame]) -> (String, usize, bool) {
    let mut text = String::new();
    let mut decoded_end = 0usize;
    for frame in frames {
        let Some(bytes) = buffer.get(frame.start..frame.end) else {
            return (text, decoded_end, true);
        };
        match decode_exact_zstd_frame(bytes) {
            Ok(decoded) => {
                text.push_str(&String::from_utf8_lossy(&decoded));
                decoded_end = frame.end;
            }
            Err(()) => return (text, decoded_end, true),
        }
    }
    (text, decoded_end, false)
}

fn decode_zstd_prefix_flush(input: &[u8]) -> Option<Vec<u8>> {
    let mut decoder = zstd::stream::raw::Decoder::new().ok()?;
    let mut input_buffer = InBuffer::around(input);
    let mut output = Vec::new();
    let mut scratch = vec![0u8; 128 * 1024];
    loop {
        let before_input = input_buffer.pos();
        let written = {
            let mut out = OutBuffer::around(scratch.as_mut_slice());
            if decoder.run(&mut input_buffer, &mut out).is_err() {
                return None;
            }
            let written = out.pos();
            output.extend_from_slice(&out.as_slice()[..written]);
            written
        };
        let input_done = input_buffer.pos() == input.len();
        if written == scratch.len() {
            continue;
        }
        if input_done {
            if written == 0 {
                break;
            }
        } else if input_buffer.pos() == before_input && written == 0 {
            break;
        }
    }
    Some(output)
}

fn decode_zstd_text(buffer: &[u8]) -> (String, usize) {
    let frames = scan_zstd_frames(buffer, usize::MAX);
    let (mut text, decoded_end, stopped_on_error) = decode_zstd_buffer(buffer, &frames);
    if stopped_on_error {
        return (text, decoded_end);
    }
    if decoded_end < buffer.len() {
        let tail = &buffer[decoded_end..];
        if tail.len() >= 4
            && u32::from_le_bytes(tail[..4].try_into().unwrap()) == ZSTD_MAGIC
            && let Some(decoded) = decode_zstd_prefix_flush(tail)
        {
            text.push_str(&String::from_utf8_lossy(&decoded));
        }
    }
    (text, decoded_end)
}

fn decode_session_text(file_path: &Path, buffer: &[u8]) -> String {
    if !file_path.to_string_lossy().ends_with(".jsonl.zstd") {
        return String::from_utf8_lossy(buffer).into_owned();
    }
    decode_zstd_text(buffer).0
}

fn decode_first_frame_text(file_path: &Path, buffer: &[u8]) -> String {
    if !file_path.to_string_lossy().ends_with(".jsonl.zstd") {
        return String::from_utf8_lossy(buffer).into_owned();
    }
    let frames = scan_zstd_frames(buffer, 1);
    let Some(frame) = frames.first() else {
        return String::new();
    };
    decode_zstd_buffer(buffer, std::slice::from_ref(frame)).0
}

fn read_file_head(file_path: &Path, bytes: usize) -> std::io::Result<Vec<u8>> {
    let mut file = File::open(file_path)?;
    let size = file.metadata()?.len();
    let length = usize::try_from(size.min(bytes as u64)).unwrap_or(bytes);
    let mut buffer = vec![0u8; length];
    let read = file.read(&mut buffer)?;
    buffer.truncate(read);
    Ok(buffer)
}

fn split_js_lines(text: &str) -> Vec<&str> {
    text.split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .collect()
}

/// JS `positiveTokenCount`: a finite positive number rounded, anything else 0.
fn positive_token_count(value: Option<&Value>) -> f64 {
    let number = value.map(jssemantics::to_number).unwrap_or(f64::NAN);
    if number.is_finite() && number > 0.0 {
        number.round()
    } else {
        0.0
    }
}

#[derive(Clone, Debug, Default)]
struct DshFold {
    title: String,
    context_window: f64,
    context_tokens: f64,
    turn_ended: Option<bool>,
}

/// JS `foldDshSessionState`: one pass folds the latest title, the context
/// window and its occupancy, and whether the newest turn boundary is an end.
fn fold_dsh_session_state(text: &str, previous: DshFold) -> DshFold {
    let mut state = previous;
    for line in split_js_lines(text) {
        if jssemantics::js_trim(line).is_empty() {
            continue;
        }
        let Ok(event) = serde_json::from_str::<Value>(jssemantics::js_trim(line)) else {
            continue;
        };
        let data = event.get("data");
        match event.get("type").and_then(Value::as_str) {
            Some("session/title") => {
                if let Some(next) = data
                    .and_then(|data| data.get("title"))
                    .and_then(Value::as_str)
                    .filter(|value| !value.is_empty())
                {
                    state.title = next.to_string();
                }
                continue;
            }
            Some("turn/end") => {
                state.turn_ended = Some(true);
                continue;
            }
            Some("turn/start") => {
                state.turn_ended = Some(false);
                continue;
            }
            Some("request/context") => {
                state.context_window =
                    positive_token_count(data.and_then(|data| data.get("contextWindow")));
                state.context_tokens = 0.0;
                continue;
            }
            _ => {}
        }
        let Some(chunk) = data.and_then(|data| data.get("chunk")) else {
            continue;
        };
        if chunk.get("type").and_then(Value::as_str) != Some("usage") {
            continue;
        }
        let usage = chunk.get("usage");
        let occupied = positive_token_count(usage.and_then(|usage| usage.get("inputTokens")))
            + positive_token_count(usage.and_then(|usage| usage.get("outputTokens")));
        if occupied != 0.0 {
            state.context_tokens = occupied;
        }
    }
    state
}

fn parse_dsh_session_header(text: &str) -> Option<DshHeader> {
    let first_line = split_js_lines(text)
        .into_iter()
        .find(|line| !jssemantics::js_trim(line).is_empty())?;
    let header = serde_json::from_str::<Value>(jssemantics::js_trim(first_line)).ok()?;
    if header.get("type").and_then(Value::as_str) != Some("session") {
        return None;
    }
    let id = header.get("id").and_then(Value::as_str)?.to_string();
    let object = header.as_object()?;
    Some(DshHeader {
        id,
        created_at: object.get("createdAt").cloned(),
        cwd: object
            .get("cwd")
            .and_then(Value::as_str)
            .map(str::to_string),
    })
}

fn session_header_from_path(file_path: &Path) -> Option<DshHeader> {
    let id = file_path
        .parent()
        .and_then(Path::file_name)
        .map(|name| name.to_string_lossy().into_owned())?;
    Some(DshHeader {
        id,
        created_at: None,
        cwd: None,
    })
}

fn read_dsh_session_header(file_path: &Path) -> Option<DshHeader> {
    let mut header = read_file_head(file_path, HEADER_READ_BYTES)
        .ok()
        .and_then(|buffer| parse_dsh_session_header(&decode_first_frame_text(file_path, &buffer)));
    if header.is_none() {
        header = std::fs::read(file_path)
            .ok()
            .and_then(|buffer| parse_dsh_session_header(&decode_session_text(file_path, &buffer)));
    }
    header.or_else(|| session_header_from_path(file_path))
}

pub(crate) fn index_dsh_session_headers(
    root: &Path,
) -> HashMap<String, (PathBuf, Option<Value>, Option<String>)> {
    let mut index = HashMap::new();
    for file_path in dsh_session_files(root) {
        let Some(header) = read_dsh_session_header(&file_path) else {
            continue;
        };
        index
            .entry(header.id)
            .or_insert((file_path, header.created_at, header.cwd));
    }
    index
}

fn system_time_ms(time: std::time::SystemTime) -> f64 {
    match time.duration_since(std::time::UNIX_EPOCH) {
        Ok(duration) => {
            duration.as_secs() as f64 * 1000.0 + duration.subsec_nanos() as f64 / 1_000_000.0
        }
        Err(error) => {
            let duration = error.duration();
            -(duration.as_secs() as f64 * 1000.0 + duration.subsec_nanos() as f64 / 1_000_000.0)
        }
    }
}

#[cfg(not(unix))]
fn system_time_ns(time: std::time::SystemTime) -> i128 {
    match time.duration_since(std::time::UNIX_EPOCH) {
        Ok(duration) => {
            duration.as_secs() as i128 * 1_000_000_000 + i128::from(duration.subsec_nanos())
        }
        Err(error) => {
            let duration = error.duration();
            -(duration.as_secs() as i128 * 1_000_000_000 + i128::from(duration.subsec_nanos()))
        }
    }
}

fn directory_stat_fingerprint(dir: &Path) -> String {
    let Ok(metadata) = std::fs::metadata(dir) else {
        return String::new();
    };
    #[cfg(not(unix))]
    let modified = metadata.modified().map(system_time_ns).unwrap_or(0);
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        format!(
            "{}:{}:{}",
            metadata.len(),
            metadata.mtime() * 1_000_000_000 + metadata.mtime_nsec(),
            metadata.ctime() * 1_000_000_000 + metadata.ctime_nsec()
        )
    }
    #[cfg(not(unix))]
    {
        format!("{}:{}:{}", metadata.len(), modified, modified)
    }
}

fn file_identity(_path: &Path, metadata: &std::fs::Metadata) -> String {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        format!("{}:{}", metadata.dev(), metadata.ino())
    }
    #[cfg(windows)]
    {
        let _ = metadata;
        let (volume, index) = crate::fileidentity::volume_file_index(_path).unwrap_or((0, 0));
        format!("{}:{}", volume, index)
    }
    #[cfg(not(any(unix, windows)))]
    {
        String::from(":")
    }
}

fn file_stat_fingerprint(metadata: &std::fs::Metadata) -> String {
    let mtime_ms = metadata.modified().map(system_time_ms).unwrap_or(0.0);
    format!(
        "{}:{}",
        metadata.len(),
        jssemantics::number_to_string(mtime_ms)
    )
}

fn read_at(file: &mut File, buffer: &mut [u8], position: u64) -> std::io::Result<()> {
    file.seek(SeekFrom::Start(position))?;
    file.read_exact(buffer)
}

fn hash_dsh_session_range(
    hash: &mut Sha256,
    file: &mut File,
    start: u64,
    length: u64,
) -> std::io::Result<()> {
    if length == 0 {
        return Ok(());
    }
    let mut buffer =
        vec![0u8; usize::try_from(length).map_err(|_| std::io::Error::other("range too large"))?];
    read_at(file, &mut buffer, start)?;
    hash.update(&buffer);
    Ok(())
}

fn read_dsh_session_continuity(file: &mut File, size: u64) -> std::io::Result<DshContinuity> {
    let mut hash = Sha256::new();
    let head_length = size.min(DSH_SESSION_CONTINUITY_BYTES);
    hash_dsh_session_range(&mut hash, file, 0, head_length)?;
    let tail_start = head_length.max(size.saturating_sub(DSH_SESSION_CONTINUITY_BYTES));
    hash_dsh_session_range(&mut hash, file, tail_start, size - tail_start)?;
    Ok(DshContinuity {
        size,
        hash: format!("{:x}", hash.finalize()),
    })
}

fn dsh_session_continuity_matches(
    file: &mut File,
    previous: &DshSessionState,
    previous_size: u64,
) -> std::io::Result<bool> {
    let Some(continuity) = &previous.continuity else {
        return Ok(false);
    };
    if continuity.size != previous_size {
        return Ok(false);
    }
    read_dsh_session_continuity(file, previous_size).map(|current| current.hash == continuity.hash)
}

fn read_dsh_session_state_inner(
    file_path: &Path,
    previous: Option<&DshSessionState>,
) -> Option<DshSessionState> {
    let metadata = std::fs::metadata(file_path).ok()?;
    let size = metadata.len();
    let mtime_ms = metadata.modified().map(system_time_ms).unwrap_or(0.0);
    let identity = file_identity(file_path, &metadata);
    if let Some(previous) = previous
        && size == previous.size
        && mtime_ms == previous.mtime_ms
        && identity == previous.identity
        && previous.continuity.is_some()
    {
        return Some(previous.clone());
    }

    let previous = previous.cloned().unwrap_or_default();
    let mut file = File::open(file_path).ok()?;
    let append_candidate =
        size > previous.size && identity == previous.identity && previous.offset <= previous.size;
    let append_only = append_candidate
        && dsh_session_continuity_matches(&mut file, &previous, previous.size).ok()?;
    let start = if append_only { previous.offset } else { 0 };
    let mut fold = if append_only {
        DshFold {
            title: previous.title.clone(),
            context_window: previous.context_window,
            context_tokens: previous.context_tokens,
            turn_ended: previous.turn_ended,
        }
    } else {
        DshFold::default()
    };
    let is_zstd = file_path.to_string_lossy().ends_with(".jsonl.zstd");
    let mut position = start;
    let mut consumed = 0u64;
    let mut pending = Vec::<u8>::new();
    let mut stopped_on_error = false;
    while position < size && !stopped_on_error {
        let length =
            usize::try_from((size - position).min(DSH_SESSION_TITLE_READ_BYTES as u64)).ok()?;
        let mut chunk = vec![0u8; length];
        read_at(&mut file, &mut chunk, position).ok()?;
        position += length as u64;
        pending.extend_from_slice(&chunk);
        if is_zstd {
            let frames = scan_zstd_frames(&pending, usize::MAX);
            let (text, decoded_end, stopped) = decode_zstd_buffer(&pending, &frames);
            fold = fold_dsh_session_state(&text, fold);
            consumed = consumed.checked_add(decoded_end as u64)?;
            pending.drain(..decoded_end);
            stopped_on_error = stopped;
        } else if let Some(last_newline) = pending.iter().rposition(|byte| *byte == b'\n') {
            let complete = last_newline + 1;
            let text = String::from_utf8_lossy(&pending[..complete]);
            fold = fold_dsh_session_state(&text, fold);
            consumed = consumed.checked_add(complete as u64)?;
            pending.drain(..complete);
        }
    }
    if is_zstd && !stopped_on_error && !pending.is_empty() {
        let (text, _) = decode_zstd_text(&pending);
        fold = fold_dsh_session_state(&text, fold);
    }
    let continuity = read_dsh_session_continuity(&mut file, size).ok()?;
    Some(DshSessionState {
        title: fold.title,
        context_window: fold.context_window,
        context_tokens: fold.context_tokens,
        turn_ended: fold.turn_ended,
        offset: start + consumed,
        size,
        mtime_ms,
        identity,
        continuity: Some(continuity),
    })
}

fn read_dsh_session_state(file_path: &Path, previous: Option<&DshSessionState>) -> DshSessionState {
    if std::fs::metadata(file_path).is_err() {
        // A failed stat is no evidence about the turn: only the boundary
        // already recorded is carried, never a fresh `false`.
        return DshSessionState {
            turn_ended: previous.and_then(|state| state.turn_ended),
            ..DshSessionState::default()
        };
    }
    match read_dsh_session_state_inner(file_path, previous) {
        Some(state) => state,
        None => previous.cloned().unwrap_or_default(),
    }
}

fn iso_from_ms(ms: f64) -> String {
    if !ms.is_finite() || ms.abs() > JS_DATE_RANGE_MS {
        return String::new();
    }
    crate::archivehelpers::iso_string(ms.trunc() as i64)
}

fn iso_from_header_created_at(value: Option<&Value>) -> String {
    let Some(value) = value else {
        return String::new();
    };
    let ms = jssemantics::to_number(value);
    // The shared JS helper is `isoFromDate(Number(createdAt))`; its `value || ''`
    // trap makes zero/NaN invalid but leaves nonzero negative in-range dates valid.
    if ms == 0.0 || !ms.is_finite() || ms.abs() > JS_DATE_RANGE_MS {
        return String::new();
    }
    iso_from_ms(ms)
}

fn iso_from_file_mtime(metadata: &std::fs::Metadata) -> String {
    metadata
        .modified()
        .map(crate::runtime::iso_from_file_time)
        .unwrap_or_default()
}

pub(crate) fn resolve_dsh_session_metadata(
    session_ids: &[String],
    home: &Path,
    env: &HashMap<String, String>,
    cache: &mut DshSessionCache,
    use_env_roots: bool,
    platform: &str,
) -> HashMap<String, DshMetadata> {
    let empty_env = HashMap::new();
    let effective_env = if use_env_roots { env } else { &empty_env };
    let root = resolve_dsh_sessions_root(home, effective_env, platform);
    let root_key = root.to_string_lossy().into_owned();
    let cache_key = |id: &str| (root_key.clone(), id.to_string());
    let wanted = session_ids.iter().cloned().collect::<HashSet<_>>();
    let unresolved = wanted
        .iter()
        .filter(|id| !cache.files.contains_key(&cache_key(id)))
        .cloned()
        .collect::<Vec<_>>();
    if !unresolved.is_empty() {
        let index = index_dsh_session_headers(&root);
        for (session_id, (indexed_path, created_at, cwd)) in index {
            let key = cache_key(&session_id);
            if cache.files.contains_key(&key) {
                continue;
            }
            let Some(directory) = indexed_path.parent().map(Path::to_path_buf) else {
                continue;
            };
            let directory_fingerprint = directory_stat_fingerprint(&directory);
            let mut entry_path = indexed_path;
            let mut entry_created_at = created_at;
            let mut entry_cwd = cwd;
            if let Some(preferred_path) = preferred_dsh_session_file_in_directory(&directory)
                && preferred_path != entry_path
                && let Some(preferred_header) = read_dsh_session_header(&preferred_path)
                && preferred_header.id == session_id
            {
                entry_path = preferred_path;
                entry_created_at = preferred_header.created_at;
                entry_cwd = preferred_header.cwd;
            }
            let stat_fingerprint = std::fs::metadata(&entry_path)
                .map(|metadata| file_stat_fingerprint(&metadata))
                .unwrap_or_default();
            cache.files.insert(
                key,
                DshFileEntry {
                    file_path: entry_path,
                    created_at: entry_created_at,
                    cwd: entry_cwd,
                    stat_fingerprint,
                    directory_fingerprint,
                    session_state: None,
                },
            );
        }
    }

    let mut result = HashMap::new();
    for session_id in session_ids {
        let key = cache_key(session_id);
        let Some(mut entry) = cache.files.get(&key).cloned() else {
            continue;
        };
        let directory = entry
            .file_path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default();
        let directory_fingerprint = directory_stat_fingerprint(&directory);
        let directory_fingerprint_changed = !directory_fingerprint.is_empty()
            && !entry.directory_fingerprint.is_empty()
            && directory_fingerprint != entry.directory_fingerprint;
        // Windows directory timestamps can stay unchanged inside one collection
        // window, so win32 verifies the preferred generation every tick.
        let directory_fingerprints_reliable = platform != "win32";
        if (directory_fingerprint_changed || !directory_fingerprints_reliable)
            && let Some(preferred_path) = preferred_dsh_session_file_in_directory(&directory)
            && preferred_path != entry.file_path
            && let Some(preferred_header) = read_dsh_session_header(&preferred_path)
            && preferred_header.id == *session_id
        {
            entry = DshFileEntry {
                file_path: preferred_path,
                created_at: preferred_header.created_at,
                cwd: preferred_header.cwd,
                stat_fingerprint: String::new(),
                directory_fingerprint: directory_fingerprint.clone(),
                session_state: None,
            };
            cache.files.insert(key.clone(), entry.clone());
        }
        if !directory_fingerprint.is_empty() && entry.directory_fingerprint != directory_fingerprint
        {
            entry.directory_fingerprint = directory_fingerprint;
            cache.files.insert(key.clone(), entry.clone());
        }

        let metadata = std::fs::metadata(&entry.file_path).ok();
        let mut last_used_at = String::new();
        let mut stat_fingerprint = String::new();
        if let Some(metadata) = &metadata {
            last_used_at = iso_from_file_mtime(metadata);
            stat_fingerprint = file_stat_fingerprint(metadata);
        }
        if entry.created_at.is_none()
            && !stat_fingerprint.is_empty()
            && stat_fingerprint != entry.stat_fingerprint
        {
            if let Some(refreshed) = read_dsh_session_header(&entry.file_path)
                && refreshed.id == *session_id
            {
                entry.created_at = refreshed.created_at;
                entry.cwd = refreshed.cwd;
            }
            entry.stat_fingerprint = stat_fingerprint.clone();
            cache.files.insert(key.clone(), entry.clone());
        }
        let previous_state = entry.session_state.clone();
        let session_state = read_dsh_session_state(&entry.file_path, previous_state.as_ref());
        if Some(&session_state) != previous_state.as_ref() {
            entry.session_state = Some(session_state);
            cache.files.insert(key.clone(), entry.clone());
        }
        let started_at = iso_from_header_created_at(entry.created_at.as_ref());
        if started_at.is_empty() && last_used_at.is_empty() {
            continue;
        }
        result.insert(
            session_id.clone(),
            DshMetadata {
                title: entry
                    .session_state
                    .as_ref()
                    .map(|state| state.title.clone())
                    .unwrap_or_default(),
                started_at: if started_at.is_empty() {
                    last_used_at.clone()
                } else {
                    started_at
                },
                last_used_at: if last_used_at.is_empty() {
                    iso_from_header_created_at(entry.created_at.as_ref())
                } else {
                    last_used_at
                },
                project_path: entry.cwd.clone(),
                turn_ended: entry
                    .session_state
                    .as_ref()
                    .and_then(|state| state.turn_ended),
                context_window: entry
                    .session_state
                    .as_ref()
                    .map(|state| state.context_window)
                    .unwrap_or(0.0),
                context_tokens: entry
                    .session_state
                    .as_ref()
                    .map(|state| state.context_tokens)
                    .unwrap_or(0.0),
            },
        );
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn temp_root(name: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("tm-dshsession-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    fn append_file(file: &Path, bytes: &[u8]) {
        let mut output = std::fs::OpenOptions::new().append(true).open(file).unwrap();
        output.write_all(bytes).unwrap();
    }

    fn zstd_encode_with_checksum(bytes: &[u8]) -> Vec<u8> {
        let mut encoder = zstd::stream::Encoder::new(Vec::new(), 1).unwrap();
        encoder.include_checksum(true).unwrap();
        encoder.write_all(bytes).unwrap();
        encoder.finish().unwrap()
    }

    #[test]
    fn dsh_log_names_rank_and_discovery_prefer_numeric_versions() {
        assert!(is_dsh_session_log_name("session.jsonl"));
        assert!(is_dsh_session_log_name("session.jsonl.zstd"));
        assert!(is_dsh_session_log_name("session.v12.jsonl.zstd"));
        assert!(!is_dsh_session_log_name("session.3.jsonl"));
        assert!(!is_dsh_session_log_name("session.vx.jsonl"));
        let root = temp_root("discovery");
        let dir = root.join("proj/session-1");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("session.jsonl.zstd"), b"").unwrap();
        std::fs::write(dir.join("session.v3.jsonl.zstd"), b"").unwrap();
        std::fs::write(dir.join("session.v12.jsonl"), b"").unwrap();
        assert_eq!(
            preferred_dsh_session_file_in_directory(&dir),
            Some(dir.join("session.v12.jsonl"))
        );
        let files = dsh_session_files(&root);
        assert_eq!(files[0], dir.join("session.v12.jsonl"));
        assert_eq!(files[1], dir.join("session.v3.jsonl.zstd"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn zstd_multi_frame_torn_and_corrupt_follow_js_boundaries() {
        let header =
            zstd::stream::encode_all(&b"{\"type\":\"session\",\"id\":\"s1\"}\n"[..], 1).unwrap();
        let good = zstd::stream::encode_all(
            &b"{\"type\":\"session/title\",\"data\":{\"title\":\"Good\"}}\n"[..],
            1,
        )
        .unwrap();
        let mut bad = zstd::stream::encode_all(
            &b"{\"type\":\"session/title\",\"data\":{\"title\":\"Bad\"}}\n"[..],
            1,
        )
        .unwrap();
        bad[4] |= 0x04;
        bad.extend_from_slice(&[0xde, 0xad, 0xbe, 0xef]);
        let tail_text = concat!(
            "{\"type\":\"session/title\",\"data\":{\"title\":\"Recovered prefix\"}}\n",
            "{\"type\":\"session/title\",\"data\":{\"title\":\"Later tail\"}}\n"
        );
        let tail = zstd_encode_with_checksum(tail_text.as_bytes());
        let torn = tail[..tail.len() - 2].to_vec();
        let mut buffer = [
            header.as_slice(),
            good.as_slice(),
            bad.as_slice(),
            torn.as_slice(),
        ]
        .concat();
        assert_eq!(scan_zstd_frames(&buffer, usize::MAX).len(), 3);
        let text = decode_zstd_text(&buffer).0;
        assert!(text.contains("Good"));
        assert!(!text.contains("Bad"));
        assert!(!text.contains("Recovered prefix"));

        buffer = [header.as_slice(), torn.as_slice()].concat();
        let text = decode_zstd_text(&buffer).0;
        assert!(
            text.contains("Recovered prefix"),
            "a torn final frame still yields its complete decompressed JSONL prefix"
        );
    }

    #[test]
    fn first_frame_is_strict_while_torn_final_frame_recovers_complete_prefix() {
        let line = "{\"type\":\"session/title\",\"data\":{\"title\":\"Recovered\"}}\n";
        let frame = zstd::stream::encode_all(line.as_bytes(), 1).unwrap();
        assert_eq!(
            decode_first_frame_text(Path::new("session.jsonl.zstd"), &frame),
            line
        );
        let torn = frame[..4].to_vec();
        assert_eq!(
            decode_first_frame_text(Path::new("session.jsonl.zstd"), &torn),
            ""
        );
    }

    #[test]
    fn session_state_preserves_exact_title_and_reuses_append_boundary() {
        let root = temp_root("append-title");
        let file = root.join("session.jsonl");
        let long_title = format!("  Renamed{}  ", "x".repeat(120));
        std::fs::write(&file, format!("{}\n", serde_json::json!({"type":"session/title","data":{"title":"Initial","content":"private prompt"}}))).unwrap();
        let first = read_dsh_session_state(&file, None);
        assert_eq!(first.title, "Initial");
        append_file(
            &file,
            format!(
                "{}\n",
                serde_json::json!({"type":"session/title","data":{"title":long_title}})
            )
            .as_bytes(),
        );
        let second = read_dsh_session_state(&file, Some(&first));
        assert!(second.title.starts_with("  Renamed"));
        assert!(second.title.ends_with("  "));
        assert_eq!(second.offset, second.size);
        let serialized = serde_json::to_string(
            &serde_json::json!({"title":second.title,"offset":second.offset}),
        )
        .unwrap();
        assert!(!serialized.contains("private prompt"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn session_state_zstd_append_and_rewrite_reset() {
        let root = temp_root("zstd-append");
        let file = root.join("session.jsonl.zstd");
        let first_frame = zstd::stream::encode_all(
            b"{\"type\":\"session/title\",\"data\":{\"title\":\"Initial\"}}\n".as_slice(),
            1,
        )
        .unwrap();
        std::fs::write(&file, &first_frame).unwrap();
        let first = read_dsh_session_state(&file, None);
        assert_eq!(first.title, "Initial");
        assert_eq!(first.offset, first_frame.len() as u64);
        let second_frame = zstd::stream::encode_all(
            b"{\"type\":\"session/title\",\"data\":{\"title\":\"Updated\"}}\n".as_slice(),
            1,
        )
        .unwrap();
        append_file(&file, &second_frame);
        let second = read_dsh_session_state(&file, Some(&first));
        assert_eq!(second.title, "Updated");
        assert_eq!(
            second.offset,
            (first_frame.len() + second_frame.len()) as u64
        );

        let replacement = zstd::stream::encode_all(
            b"{\"type\":\"session/title\",\"data\":{\"title\":\"Replacement\"}}\n".as_slice(),
            1,
        )
        .unwrap();
        std::fs::write(&file, &replacement).unwrap();
        let rewritten = read_dsh_session_state(&file, Some(&second));
        assert_eq!(rewritten.title, "Replacement");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn header_read_uses_bounded_first_frame_then_full_fallback_and_directory_id() {
        let root = temp_root("header");
        let dir = root.join("proj/session-fallback");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("session.jsonl");
        std::fs::write(&file, "{\"type\":\"session\",\"id\":\"session-fallback\",\"createdAt\":1750000000000,\"cwd\":\"/work/project\"}\n").unwrap();
        let header = read_dsh_session_header(&file).unwrap();
        assert_eq!(header.id, "session-fallback");
        assert_eq!(header.created_at, Some(Value::from(1750000000000i64)));
        assert_eq!(header.cwd.as_deref(), Some("/work/project"));
        std::fs::write(&file, "not json\n").unwrap();
        let header = read_dsh_session_header(&file).unwrap();
        assert_eq!(header.id, "session-fallback");
        assert!(header.created_at.is_none());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn root_env_trim_win32_fallback_and_normalization_follow_js() {
        let home = Path::new("/home/test");
        let env = HashMap::from([(String::from("DSH_HOME"), String::from("  /custom/dsh  "))]);
        assert_eq!(
            resolve_dsh_sessions_root(home, &env, "linux"),
            PathBuf::from("/custom/dsh/sessions")
        );
        let whitespace = HashMap::from([(String::from("DSH_HOME"), String::from(" \u{2003} "))]);
        assert_eq!(
            resolve_dsh_sessions_root(home, &whitespace, "linux"),
            PathBuf::from("/home/test/.dsh/sessions")
        );
        let windows = HashMap::from([
            (String::from("USERPROFILE"), String::from("C:/Users/Test")),
            (String::from("DSH_HOME"), String::from("D:/x//y/../dsh/")),
        ]);
        assert_eq!(
            resolve_dsh_sessions_root(Path::new(""), &windows, "win32"),
            PathBuf::from("D:\\x\\dsh\\sessions")
        );
    }

    #[test]
    fn same_size_rewrite_is_not_misread_as_append() {
        let root = temp_root("same-size-rewrite");
        let file = root.join("session.jsonl");
        let event = |title: &str| {
            serde_json::json!({"type":"session/title","data":{"title":title}}).to_string() + "\n"
        };
        let first_text = event("aaaaaaaa");
        let replacement_text = event("bbbbbbbb");
        assert_eq!(first_text.len(), replacement_text.len());
        std::fs::write(&file, &first_text).unwrap();
        let first = read_dsh_session_state(&file, None);
        assert_eq!(first.title, "aaaaaaaa");
        std::fs::write(&file, &replacement_text).unwrap();
        let second = read_dsh_session_state(&file, Some(&first));
        assert_eq!(second.title, "bbbbbbbb");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn compressed_header_larger_than_bounded_head_uses_full_read_fallback() {
        let root = temp_root("large-header");
        let dir = root.join("proj/large-header");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("session.jsonl.zstd");
        let mut random = 0x9e3779b97f4a7c15u64;
        let alphabet = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
        let large_cwd = (0..180_000)
            .map(|_| {
                random ^= random << 13;
                random ^= random >> 7;
                random ^= random << 17;
                alphabet[(random % alphabet.len() as u64) as usize] as char
            })
            .collect::<String>();
        let line = serde_json::json!({"type":"session","id":"large-header","createdAt":1750000000000_i64,"cwd":large_cwd}).to_string() + "\n";
        let compressed = zstd::stream::encode_all(line.as_bytes(), 1).unwrap();
        assert!(compressed.len() > HEADER_READ_BYTES);
        std::fs::write(&file, compressed).unwrap();
        let header = read_dsh_session_header(&file).unwrap();
        assert_eq!(header.id, "large-header");
        assert_eq!(header.created_at, Some(Value::from(1750000000000_i64)));
        assert_eq!(header.cwd.as_deref(), Some(large_cwd.as_str()));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn header_timestamp_scalar_conversion_and_fallback_follow_shared_js() {
        assert_eq!(iso_from_header_created_at(Some(&Value::from(0))), "");
        assert_eq!(iso_from_header_created_at(Some(&Value::Null)), "");
        assert_eq!(
            iso_from_header_created_at(Some(&Value::from("not-a-number"))),
            ""
        );
        assert_eq!(
            iso_from_header_created_at(Some(&Value::from("1750000000000"))),
            crate::archivehelpers::iso_string(1750000000000)
        );
        assert_eq!(
            iso_from_header_created_at(Some(&Value::from(-1))),
            crate::archivehelpers::iso_string(-1),
            "zero is invalid through the shared `value || \'\'` bug, but negative nonzero dates remain valid JS parity"
        );
    }

    #[test]
    fn resolver_discovers_versions_retries_headers_and_scopes_cache_by_root() {
        let root = temp_root("resolver");
        let home = root.join("home");
        let id = "session-resolve";
        let dir = home.join(".dsh/sessions/proj").join(id);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("session.jsonl");
        std::fs::write(&file, "not json\n").unwrap();
        let env = HashMap::new();
        let mut cache = DshSessionCache::default();
        let ids = vec![id.to_string()];
        let first = resolve_dsh_session_metadata(&ids, &home, &env, &mut cache, true, "linux");
        assert!(first.contains_key(id), "mtime fallback is still an answer");
        std::fs::write(&file, serde_json::json!({"type":"session","id":id,"createdAt":1750000000000_i64,"cwd":"/work/recovered"}).to_string() + "\n").unwrap();
        let second = resolve_dsh_session_metadata(&ids, &home, &env, &mut cache, true, "linux");
        assert_eq!(
            second[id].started_at,
            crate::archivehelpers::iso_string(1750000000000)
        );
        assert_eq!(second[id].project_path.as_deref(), Some("/work/recovered"));

        let versioned = dir.join("session.v3.jsonl");
        std::fs::write(&versioned, serde_json::json!({"type":"session","id":id,"createdAt":1750000000001_i64,"cwd":"/work/versioned"}).to_string() + "\n").unwrap();
        let third = resolve_dsh_session_metadata(&ids, &home, &env, &mut cache, true, "linux");
        assert_eq!(third[id].project_path.as_deref(), Some("/work/versioned"));

        let custom_home = root.join("custom-dsh");
        let env = HashMap::from([(
            String::from("DSH_HOME"),
            custom_home.to_string_lossy().into_owned(),
        )]);
        let custom_session_dir = custom_home.join("sessions/proj").join(id);
        std::fs::create_dir_all(&custom_session_dir).unwrap();
        std::fs::write(
            custom_session_dir.join("session.jsonl"),
            serde_json::json!({"type":"session","id":id,"createdAt":1750000000002_i64,"cwd":"/work/custom"}).to_string() + "\n",
        )
        .unwrap();
        let native = resolve_dsh_session_metadata(&ids, &home, &env, &mut cache, true, "linux");
        assert_eq!(native[id].project_path.as_deref(), Some("/work/custom"));
        let scoped = resolve_dsh_session_metadata(&ids, &home, &env, &mut cache, false, "linux");
        assert_eq!(scoped[id].project_path.as_deref(), Some("/work/versioned"));
        let _ = std::fs::remove_dir_all(root);
    }
}

use std::io::Read;
use std::path::Path;

pub(crate) const MAX_COMPRESSED_BYTES: usize = 32 * 1024 * 1024;
pub(crate) const MAX_DECODED_BYTES: usize = 64 * 1024 * 1024;
pub(crate) const MAX_FRAMES: usize = 4096;
const ZSTD_WINDOW_LOG_MAX: u32 = 26;

pub(crate) fn is_compressed_codex_transcript(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.ends_with(".jsonl.zst"))
}

fn decode_frame(input: &[u8], max_output: usize) -> Result<Vec<u8>, ()> {
    let mut decoder = zstd::stream::read::Decoder::with_buffer(input)
        .map_err(|_| ())?
        .single_frame();
    decoder
        .window_log_max(ZSTD_WINDOW_LOG_MAX)
        .map_err(|_| ())?;
    let mut output = Vec::new();
    {
        use std::io::Read as _;
        let mut limited = decoder.take(max_output as u64 + 1);
        limited.read_to_end(&mut output).map_err(|_| ())?;
    }
    if output.len() > max_output {
        return Err(());
    }
    Ok(output)
}

/// Read a compressed Codex rollout using the strict whole-transcript contract:
/// complete frames only, bounded input/output/frame count, and no torn-tail
/// recovery. Bytes are returned without interpreting transcript content.
pub(crate) fn read_compressed_codex_transcript(path: &Path) -> Result<Vec<u8>, ()> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    let mut file = options.open(path).map_err(|_| ())?;
    let stat = file.metadata().map_err(|_| ())?;
    if !stat.is_file() || stat.len() == 0 || stat.len() > MAX_COMPRESSED_BYTES as u64 {
        return Err(());
    }
    let mut input = vec![0u8; stat.len() as usize];
    file.read_exact(&mut input).map_err(|_| ())?;
    let frames = crate::dshsession::scan_zstd_frames(&input, MAX_FRAMES);
    if frames.is_empty() || frames.last().is_none_or(|frame| frame.end != input.len()) {
        return Err(());
    }
    let mut output = Vec::new();
    for frame in frames {
        if output.len() >= MAX_DECODED_BYTES {
            return Err(());
        }
        let decoded = decode_frame(
            &input[frame.start..frame.end],
            MAX_DECODED_BYTES - output.len(),
        )?;
        output.extend_from_slice(&decoded);
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compressed(bytes: &[u8]) -> Vec<u8> {
        zstd::stream::encode_all(bytes, 1).unwrap()
    }

    fn compressed_with_checksum(bytes: &[u8]) -> Vec<u8> {
        use std::io::Write;
        let mut encoder = zstd::stream::Encoder::new(Vec::new(), 1).unwrap();
        encoder.include_checksum(true).unwrap();
        encoder.write_all(bytes).unwrap();
        encoder.finish().unwrap()
    }

    #[test]
    fn strict_reader_accepts_concatenated_frames_and_rejects_torn_or_trailing_bytes() {
        let first = compressed(b"first\n");
        let second = compressed(b"second\n");
        let root =
            std::env::temp_dir().join(format!("tm-codex-transcript-reader-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("rollout.jsonl.zst");
        let mut combined = first.clone();
        combined.extend_from_slice(&second);
        std::fs::write(&file, &combined).unwrap();
        assert_eq!(
            read_compressed_codex_transcript(&file).unwrap(),
            b"first\nsecond\n"
        );
        std::fs::write(&file, &combined[..combined.len() - 1]).unwrap();
        assert!(read_compressed_codex_transcript(&file).is_err());
        let mut trailing = combined.clone();
        trailing.extend_from_slice(b"corrupt tail");
        std::fs::write(&file, trailing).unwrap();
        assert!(read_compressed_codex_transcript(&file).is_err());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn strict_reader_rejects_content_corruption_empty_input_and_excessive_frames() {
        let root = std::env::temp_dir().join(format!(
            "tm-codex-transcript-corrupt-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("rollout.jsonl.zst");
        std::fs::write(&file, b"").unwrap();
        assert!(read_compressed_codex_transcript(&file).is_err());
        let mut frame = compressed_with_checksum(b"content");
        let last = frame.len() - 1;
        frame[last] ^= 0xff;
        std::fs::write(&file, frame).unwrap();
        assert!(read_compressed_codex_transcript(&file).is_err());
        let tiny = compressed(b"x");
        let mut excessive = Vec::new();
        for _ in 0..(MAX_FRAMES + 1) {
            excessive.extend_from_slice(&tiny);
        }
        std::fs::write(&file, excessive).unwrap();
        assert!(read_compressed_codex_transcript(&file).is_err());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn strict_reader_enforces_input_frame_count_and_decoded_budgets() {
        let root = std::env::temp_dir().join(format!(
            "tm-codex-transcript-budgets-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("rollout.jsonl.zst");
        let oversized = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&file)
            .unwrap();
        oversized
            .set_len((MAX_COMPRESSED_BYTES + 1) as u64)
            .unwrap();
        drop(oversized);
        assert!(read_compressed_codex_transcript(&file).is_err());

        let half = compressed(&vec![0x61; MAX_DECODED_BYTES / 2]);
        let extra = compressed(b"extra");
        let mut combined = half.clone();
        combined.extend_from_slice(&half);
        combined.extend_from_slice(&extra);
        std::fs::write(&file, combined).unwrap();
        assert!(read_compressed_codex_transcript(&file).is_err());
        let _ = std::fs::remove_dir_all(root);
    }
}

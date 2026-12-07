use std::path::{Path, PathBuf};
use tokio::io::AsyncBufReadExt;

/// Marker written when process output exceeds the configured capture limit.
pub const OUTPUT_TRUNCATION_MARKER: &str = "[Output truncated: size limit exceeded]";

/// Build the newline-delimited truncation notice written to output files.
pub fn output_truncation_notice() -> String {
    format!("\n{OUTPUT_TRUNCATION_MARKER}\n")
}

/// A bounded page of output lines together with the snapshot line count.
#[derive(Debug, Clone)]
pub struct LinePage {
    pub lines: Vec<String>,
    pub total_lines: usize,
    pub truncated: bool,
}

/// Read an entire output file with platform-appropriate UTF-8 decoding:
/// - Windows: lossy UTF-8 to tolerate system code-page console output (`cmd.exe`)
/// - Unix: strict UTF-8 with an explicit binary/invalid-UTF-8 error message
async fn read_output_file_to_string(file_path: &Path) -> Result<String, String> {
    #[cfg(target_os = "windows")]
    {
        let bytes = tokio::fs::read(file_path)
            .await
            .map_err(|e| format!("Failed to read file: {e}"))?;
        Ok(String::from_utf8_lossy(&bytes).to_string())
    }

    #[cfg(not(target_os = "windows"))]
    {
        tokio::fs::read_to_string(file_path)
            .await
            .map_err(|e| {
                if e.kind() == std::io::ErrorKind::InvalidData {
                    "Failed to read terminal output: Content appears to be binary or contains invalid UTF-8 characters".to_string()
                } else {
                    format!("Failed to read file: {e}")
                }
            })
    }
}

/// Read a bounded page from the beginning of an output file.
///
/// `offset` is zero-based. The page and `total_lines` are derived during one
/// sequential read, keeping pagination internally consistent while output grows.
pub async fn read_lines_page(
    file_path: &Path,
    offset: usize,
    limit: usize,
) -> Result<LinePage, String> {
    if !file_path.exists() {
        return Ok(LinePage {
            lines: Vec::new(),
            total_lines: 0,
            truncated: false,
        });
    }

    let limit = limit.min(100);

    let file = tokio::fs::File::open(file_path)
        .await
        .map_err(|e| format!("Failed to open file: {e}"))?;
    let mut reader = tokio::io::BufReader::new(file);
    let mut raw_line = Vec::new();
    let mut total_lines = 0;
    let mut truncated = false;
    let mut lines = Vec::with_capacity(limit);

    loop {
        raw_line.clear();
        let bytes_read = reader
            .read_until(b'\n', &mut raw_line)
            .await
            .map_err(|e| format!("Failed to read file: {e}"))?;
        if bytes_read == 0 {
            break;
        }

        if raw_line.last() == Some(&b'\n') {
            raw_line.pop();
        }
        if raw_line.last() == Some(&b'\r') {
            raw_line.pop();
        }

        #[cfg(target_os = "windows")]
        let line = String::from_utf8_lossy(&raw_line).into_owned();

        #[cfg(not(target_os = "windows"))]
        let line = String::from_utf8(raw_line.clone()).map_err(|_| {
            "Failed to read terminal output: Content appears to be binary or contains invalid UTF-8 characters"
                .to_string()
        })?;

        if line == OUTPUT_TRUNCATION_MARKER {
            truncated = true;
        }
        if total_lines >= offset && lines.len() < limit {
            lines.push(line);
        }
        total_lines += 1;
    }

    Ok(LinePage {
        lines,
        total_lines,
        truncated,
    })
}

/// Read last N lines from file (max 100, text only)
/// For large files (>1MB), uses optimized seek-from-end strategy
pub async fn tail_lines(file_path: &PathBuf, n: usize) -> Result<Vec<String>, String> {
    let n = n.min(100); // enforce max

    if !file_path.exists() {
        return Ok(Vec::new());
    }

    // Get file size
    let metadata = tokio::fs::metadata(file_path)
        .await
        .map_err(|e| format!("Failed to get file metadata: {e}"))?;

    let file_size = metadata.len();

    // For small files (< 1MB), read entire file
    if file_size < 1_000_000 {
        let content = read_output_file_to_string(file_path).await?;

        let lines: Vec<String> = content
            .lines()
            .rev()
            .take(n)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .map(|s| s.to_string())
            .collect();

        return Ok(lines);
    }

    // For large files, use optimized approach
    // Read from end in chunks to find last N lines
    use tokio::io::{AsyncReadExt, AsyncSeekExt};

    let mut file = tokio::fs::File::open(file_path)
        .await
        .map_err(|e| format!("Failed to open file: {e}"))?;

    let chunk_size = 8192u64;
    let mut pos = file_size;
    let mut buffer = Vec::new();
    let mut lines = Vec::new();

    while lines.len() < n && pos > 0 {
        let seek_pos = pos.saturating_sub(chunk_size);
        let read_size = (pos - seek_pos) as usize;

        file.seek(std::io::SeekFrom::Start(seek_pos))
            .await
            .map_err(|e| format!("Seek failed: {e}"))?;

        let mut chunk = vec![0u8; read_size];
        file.read_exact(&mut chunk)
            .await
            .map_err(|e| format!("Read failed: {e}"))?;

        buffer.splice(0..0, chunk);

        // Try to parse as UTF-8
        // Windows: Use lossy conversion for non-UTF-8 console output
        // Unix: Use strict UTF-8 validation
        #[cfg(target_os = "windows")]
        let text = String::from_utf8_lossy(&buffer).to_string();

        #[cfg(not(target_os = "windows"))]
        let text_opt = String::from_utf8(buffer.clone()).ok();

        #[cfg(target_os = "windows")]
        {
            let all_lines: Vec<String> = text.lines().map(|s| s.to_string()).collect();
            if all_lines.len() >= n {
                lines = all_lines.into_iter().rev().take(n).collect();
                lines.reverse();
                break;
            }
        }

        #[cfg(not(target_os = "windows"))]
        if let Some(text) = text_opt {
            let all_lines: Vec<String> = text.lines().map(|s| s.to_string()).collect();
            if all_lines.len() >= n {
                lines = all_lines.into_iter().rev().take(n).collect();
                lines.reverse();
                break;
            }
        }

        pos = seek_pos;
    }

    // If we couldn't get enough lines, use what we have
    if lines.is_empty() {
        #[cfg(target_os = "windows")]
        {
            let text = String::from_utf8_lossy(&buffer).to_string();
            lines = text
                .lines()
                .rev()
                .take(n)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .map(|s| s.to_string())
                .collect();
        }

        #[cfg(not(target_os = "windows"))]
        if let Ok(text) = String::from_utf8(buffer) {
            lines = text
                .lines()
                .rev()
                .take(n)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .map(|s| s.to_string())
                .collect();
        }
    }

    Ok(lines)
}

/// Read first N lines from file (max 100, text only)
pub async fn head_lines(file_path: &Path, n: usize) -> Result<Vec<String>, String> {
    let n = n.min(100); // enforce max

    if !file_path.exists() {
        return Ok(Vec::new());
    }

    let content = read_output_file_to_string(file_path).await?;
    let lines: Vec<String> = content.lines().take(n).map(|s| s.to_string()).collect();

    Ok(lines)
}

/// Read lines in range (1-based, inclusive, max 100 lines)
pub async fn read_lines_range(
    file_path: &Path,
    start_line: usize,
    end_line: usize,
) -> Result<Vec<String>, String> {
    if !file_path.exists() {
        return Ok(Vec::new());
    }
    if start_line > end_line {
        return Ok(Vec::new());
    }

    // Safety clamp (max 100 lines to read)
    let count = end_line - start_line + 1;
    if count > 100 {
        return Err("Range too large (max 100 lines)".to_string());
    }

    let content = read_output_file_to_string(file_path).await?;

    // 0-based indexing for stream iter
    let skip = start_line.saturating_sub(1);

    let lines: Vec<String> = content
        .lines()
        .skip(skip)
        .take(count)
        .map(|s| s.to_string())
        .collect();

    Ok(lines)
}

/// Get file size in bytes
pub async fn get_file_size(file_path: &PathBuf) -> u64 {
    tokio::fs::metadata(file_path)
        .await
        .map(|m| m.len())
        .unwrap_or(0)
}

//! Pure character-bigram similarity and closest-similar-block search (#3117).

use super::matcher::line_start_offsets;

/// Maximum bytes of on-disk text attached to a not-found error as a
/// closest-similar snippet, so the error stays small (#3117).
const SIMILAR_SNIPPET_MAX_BYTES: usize = 2000;

/// Minimum average per-line similarity for a candidate block to be shown.
const SIMILAR_BLOCK_MIN_SCORE: f32 = 0.5;

/// If the runner-up window scores within this margin of the best window, the
/// result is ambiguous and no block is shown — the caller keeps the generic
/// recovery text.
const SIMILAR_BLOCK_AMBIGUITY_MARGIN: f32 = 0.05;

/// Upper bound on content lines the similar-block scan will read. Past this
/// the search is skipped and the caller keeps the generic recovery text, so
/// a failed edit on a huge file never blocks (#3117 review G1.1).
const SIMILAR_SEARCH_MAX_CONTENT_LINES: usize = 20_000;

/// Upper bound on scored line pairs per similar-block search (candidate
/// windows × window height). Bounds the scan work regardless of how the file
/// and needle line counts trade off (#3117 review G1.1).
const SIMILAR_SEARCH_MAX_SCORED_LINES: usize = 100_000;

/// Precomputed character-bigram multiset of one trimmed line, so the scan
/// allocates once per line instead of once per scored line pair.
struct LineBigrams<'a> {
    text: &'a str,
    counts: std::collections::HashMap<(char, char), u32>,
    len: usize,
}

fn line_bigrams(line: &str) -> LineBigrams<'_> {
    let mut counts: std::collections::HashMap<(char, char), u32> = std::collections::HashMap::new();
    for bg in line.chars().zip(line.chars().skip(1)) {
        *counts.entry(bg).or_insert(0) += 1;
    }
    let len = counts.values().sum::<u32>() as usize;
    LineBigrams {
        text: line,
        counts,
        len,
    }
}

/// Character-bigram Dice similarity of two precomputed lines, in `[0, 1]`.
/// Cheap and tolerant of identifier renames (`ctypes.memmove` vs
/// `C.memmove`), which the whitespace-normalized matcher cannot reach.
fn bigram_similarity(a: &LineBigrams, b: &LineBigrams) -> f32 {
    if a.len == 0 || b.len == 0 {
        return if a.text == b.text { 1.0 } else { 0.0 };
    }
    let (small, large) = if a.counts.len() <= b.counts.len() {
        (&a.counts, &b.counts)
    } else {
        (&b.counts, &a.counts)
    };
    let mut common = 0u32;
    for (bg, &ca) in small {
        if let Some(&cb) = large.get(bg) {
            common += ca.min(cb);
        }
    }
    2.0 * common as f32 / (a.len + b.len) as f32
}

/// A bounded closest-similar block found in a file that does not contain the
/// needle at all, even after whitespace normalization (#3117).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SimilarBlock {
    pub start_line: usize,
    pub end_line: usize,
    pub exact_text: String,
    pub truncated: bool,
}

/// Line-similarity fallback for the not-found error: slide a window of the
/// needle's line count over the content and score each window by the average
/// per-line [`bigram_similarity`]. Returns the block only when one window is
/// clearly better than the runner-up; ties or near-ties return `None` so the
/// caller does not guess. The snippet is capped at
/// [`SIMILAR_SNIPPET_MAX_BYTES`] at a line boundary.
///
/// Cost bound (#3117 review G1.1): the scan runs only within
/// [`SIMILAR_SEARCH_MAX_CONTENT_LINES`] content lines and
/// [`SIMILAR_SEARCH_MAX_SCORED_LINES`] scored line pairs, and precomputes
/// each line's bigram multiset once — O(content + needle) allocations, and
/// O(1)-allocation per scored comparison past that.
pub(super) fn find_similar_block(content: &str, needle: &str) -> Option<SimilarBlock> {
    if needle.trim().is_empty() || content.is_empty() {
        return None;
    }

    let raw_needle_lines: Vec<&str> = needle.lines().collect();
    let first_non_empty = raw_needle_lines.iter().position(|l| !l.trim().is_empty())?;
    let last_non_empty = raw_needle_lines
        .iter()
        .rposition(|l| !l.trim().is_empty())?;
    let needle_lines: Vec<&str> = raw_needle_lines[first_non_empty..=last_non_empty]
        .iter()
        .map(|l| l.trim())
        .collect();
    let window_len = needle_lines.len();

    let content_lines: Vec<&str> = content.lines().collect();
    if content_lines.len() < window_len {
        return None;
    }

    let windows = content_lines.len() - window_len + 1;
    if content_lines.len() > SIMILAR_SEARCH_MAX_CONTENT_LINES
        || windows.saturating_mul(window_len) > SIMILAR_SEARCH_MAX_SCORED_LINES
    {
        return None;
    }

    let needle_bigrams: Vec<LineBigrams> = needle_lines.iter().map(|l| line_bigrams(l)).collect();
    let content_bigrams: Vec<LineBigrams> = content_lines
        .iter()
        .map(|l| line_bigrams(l.trim()))
        .collect();

    let mut best: Option<(f32, usize)> = None;
    let mut runner_up: f32 = 0.0;
    for i in 0..windows {
        let mut score = 0.0f32;
        for j in 0..window_len {
            score += bigram_similarity(&needle_bigrams[j], &content_bigrams[i + j]);
        }
        score /= window_len as f32;
        match best {
            Some((best_score, _)) if score > best_score => {
                runner_up = best_score;
                best = Some((score, i));
            }
            Some(_) if score > runner_up => runner_up = score,
            Some(_) => {}
            None => best = Some((score, i)),
        }
    }
    let (best_score, start_idx) = best?;
    if best_score < SIMILAR_BLOCK_MIN_SCORE
        || runner_up >= best_score - SIMILAR_BLOCK_AMBIGUITY_MARGIN
    {
        return None;
    }

    let end_idx = start_idx + window_len;
    let line_starts = line_start_offsets(content);
    let start_byte = line_starts[start_idx];
    let last_line_start = line_starts[end_idx - 1];
    let end_byte = last_line_start + content_lines[end_idx - 1].len();
    let mut exact_text = content[start_byte..end_byte].to_string();
    let mut truncated = false;
    if exact_text.len() > SIMILAR_SNIPPET_MAX_BYTES {
        let mut cut = SIMILAR_SNIPPET_MAX_BYTES;
        while cut > 0 && !exact_text.is_char_boundary(cut) {
            cut -= 1;
        }
        if let Some(newline) = exact_text[..cut].rfind('\n') {
            cut = newline;
        }
        exact_text.truncate(cut);
        truncated = true;
    }

    Some(SimilarBlock {
        start_line: start_idx + 1,
        end_line: end_idx,
        exact_text,
        truncated,
    })
}

#[cfg(test)]
mod tests {
    use super::{find_similar_block, SIMILAR_SEARCH_MAX_CONTENT_LINES, SIMILAR_SNIPPET_MAX_BYTES};

    #[test]
    fn find_similar_block_finds_unique_token_mismatch_neighbor() {
        let content = "def get_wall():\n    buf = ctypes.create_unicode_buffer(256)\n    windll.user32.SystemParametersInfoW(0x0073, 0, C.memmove(buf), 0)\n    return buf.value\n";
        let needle = "def get_wall():\n    buf = ctypes.create_unicode_buffer(256)\n    windll.user32.SystemParametersInfoW(0x0073, 0, ctypes.memmove(buf), 0)\n    return buf.value";
        let block = find_similar_block(content, needle).expect("unique token-mismatch block");
        assert_eq!(block.start_line, 1);
        assert_eq!(block.end_line, 4);
        assert_eq!(
            block.exact_text,
            "def get_wall():\n    buf = ctypes.create_unicode_buffer(256)\n    windll.user32.SystemParametersInfoW(0x0073, 0, C.memmove(buf), 0)\n    return buf.value"
        );
        assert!(!block.truncated);
    }

    #[test]
    fn find_similar_block_preserves_crlf_in_exact_text() {
        let content = "alpha = compute(x)\r\nbeta = other(y)\r\n";
        let needle = "alpha = compute(z)\nbeta = other(y)";
        let block = find_similar_block(content, needle).expect("crlf similar block");
        assert_eq!(block.exact_text, "alpha = compute(x)\r\nbeta = other(y)");
        assert!(content.contains(&block.exact_text));
    }

    #[test]
    fn find_similar_block_returns_none_when_ambiguous() {
        let content = "alpha = compute(x)\nguard one\nalpha = compute(x)\nguard two\n";
        let needle = "alpha = comput(x)";
        assert!(find_similar_block(content, needle).is_none());
    }

    #[test]
    fn find_similar_block_returns_none_for_unrelated_text() {
        let content = "fn hello() {}\nfn world() {}\n";
        let needle = "INSERT INTO users VALUES (1, 'x');";
        assert!(find_similar_block(content, needle).is_none());
    }

    #[test]
    fn find_similar_block_snippet_is_length_limited() {
        let line = format!("wallpaper_get({})", "x".repeat(4000));
        let content = format!("{line}\nnext line\n");
        let needle = format!("wallpaper_get({})", "x".repeat(4000));
        let block = find_similar_block(&content, &needle).expect("similar block found");
        assert!(block.truncated);
        assert!(block.exact_text.len() <= SIMILAR_SNIPPET_MAX_BYTES);
    }

    #[test]
    fn find_similar_block_skips_search_above_content_line_cap() {
        // One line past the content-line cap: the scan is skipped even
        // though a near-identical block exists, so a failed edit on a huge
        // file never blocks the handler (#3117 review G1.1).
        let content: String = (0..=SIMILAR_SEARCH_MAX_CONTENT_LINES)
            .map(|i| format!("alpha = compute_{i}(x)\n"))
            .collect();
        let needle = "alpha = compute_0(x)X";
        assert!(find_similar_block(&content, needle).is_none());
    }

    #[test]
    fn find_similar_block_skips_search_above_scored_line_cap() {
        // 10,091 windows of a 10-line needle = 100,910 scored line pairs,
        // just past the cap: skipped before allocating any bigram maps
        // (#3117 review G1.1).
        let content: String = (0..10_100)
            .map(|i| format!("alpha = compute_{i}(x)\n"))
            .collect();
        let needle = (0..10)
            .map(|i| format!("alpha = compute_{i}(x)X\n"))
            .collect::<String>();
        assert!(find_similar_block(&content, &needle).is_none());
    }

    #[test]
    fn find_similar_block_scores_precomputed_bigrams_unchanged_within_budget() {
        // A within-budget multi-line needle still finds the unique block
        // after the precompute refactor (#3117 review G1.1).
        let content: String = (0..300)
            .map(|i| format!("    value_{i} = compute_{i}(arg_{i})  # comment\n"))
            .collect();
        let needle = (150..160)
            .map(|i| format!("    value_{i} = compute_{i}(arg_{i})  # commentX\n"))
            .collect::<String>();
        let block = find_similar_block(&content, needle.trim_end()).expect("similar block");
        assert_eq!(block.start_line, 151);
        assert_eq!(block.end_line, 160);
    }
}

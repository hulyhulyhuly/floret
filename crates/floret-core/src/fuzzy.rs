//! Pure-Rust fuzzy matcher for the command palette and quick switcher.
//!
//! Matches a query as a case-folded Unicode subsequence of a candidate string,
//! rewarding exact matches, exact prefixes, word/camelCase/script boundaries,
//! consecutive runs and shorter candidates. Zero external dependencies.

const SCORE_BASE: i32 = 512;
const SCORE_MATCH: i32 = 16;
const BONUS_EXACT_MATCH: i32 = 40;
const BONUS_EXACT_PREFIX: i32 = 48;
const BONUS_FIRST_CHAR: i32 = 28;
const BONUS_BOUNDARY: i32 = 22;
const BONUS_CAMEL: i32 = 18;
const BONUS_CONSECUTIVE: i32 = 20;
const PENALTY_LEADING: i32 = 2;
const MAX_LEADING_PENALTY: i32 = 24;
const PENALTY_GAP_START: i32 = 4;
const PENALTY_GAP_EXT: i32 = 1;
const MAX_GAP_PENALTY: i32 = 16;

/// Upper bound on `query_len * candidate_len` for exact DP scoring; longer
/// pathological inputs fall back to a linear greedy pass.
const MAX_DP_CELLS: usize = 262_144;

const NEG_INF: i32 = i32::MIN / 4;

/// Scores how well `query` fuzzy-matches `candidate`.
///
/// - An empty (or whitespace-only) query always matches with score `0`.
/// - Returns `None` when the Unicode case-folded characters of `query` do not
///   appear in order in `candidate`.
/// - Non-empty matches return a strictly positive score that rewards exact
///   matches, exact prefixes, word/camelCase/CJK boundaries, consecutive runs,
///   and shorter candidates.
pub fn fuzzy_score(query: &str, candidate: &str) -> Option<i32> {
    let query_trimmed = query.trim();
    if query_trimmed.is_empty() {
        return Some(0);
    }

    let query_chars: Vec<char> = query_trimmed.chars().flat_map(char::to_lowercase).collect();
    if query_chars.is_empty() {
        return Some(0);
    }

    let (cand_chars, bonuses) = fold_candidate(candidate);
    if !is_subsequence(&query_chars, &cand_chars) {
        return None;
    }

    let alignment = if query_chars.len().saturating_mul(cand_chars.len()) <= MAX_DP_CELLS {
        score_dp(&query_chars, &cand_chars, &bonuses)
    } else {
        score_greedy(&query_chars, &cand_chars, &bonuses)
    };

    let prefix_bonus = if cand_chars.starts_with(&query_chars) {
        BONUS_EXACT_PREFIX
    } else {
        0
    };
    let exact_bonus = if prefix_bonus > 0 && cand_chars.len() == query_chars.len() {
        BONUS_EXACT_MATCH
    } else {
        0
    };
    let unmatched = cand_chars.len().saturating_sub(query_chars.len());
    let length_penalty = length_penalty(unmatched);

    let total = SCORE_BASE
        .saturating_add(alignment)
        .saturating_add(prefix_bonus)
        .saturating_add(exact_bonus)
        .saturating_sub(length_penalty);
    Some(total.max(1))
}

/// Folds `candidate` to lowercase Unicode scalars while recording each scalar's
/// word-boundary bonus from the original casing and punctuation.
fn fold_candidate(candidate: &str) -> (Vec<char>, Vec<i32>) {
    let mut chars = Vec::with_capacity(candidate.len());
    let mut bonuses = Vec::with_capacity(candidate.len());
    let mut prev: Option<char> = None;

    for orig in candidate.chars() {
        let bonus = boundary_bonus(prev, orig);
        for (ix, folded) in orig.to_lowercase().enumerate() {
            chars.push(folded);
            bonuses.push(if ix == 0 { bonus } else { 0 });
        }
        prev = Some(orig);
    }

    (chars, bonuses)
}

fn boundary_bonus(prev: Option<char>, curr: char) -> i32 {
    let Some(prev) = prev else {
        return BONUS_FIRST_CHAR;
    };
    if is_separator(prev) {
        return BONUS_BOUNDARY;
    }
    if (prev.is_lowercase() && curr.is_uppercase())
        || (!prev.is_ascii_digit() && curr.is_ascii_digit())
        || (!is_separator(curr) && is_cjk(prev) != is_cjk(curr))
    {
        return BONUS_CAMEL;
    }
    0
}

fn is_separator(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            '-' | '_'
                | '/'
                | '\\'
                | '.'
                | ':'
                | ';'
                | ','
                | '('
                | ')'
                | '['
                | ']'
                | '{'
                | '}'
                | '·'
                | '—'
                | '–'
                | '／'
                | '：'
                | '、'
                | '，'
                | '。'
                | '（'
                | '）'
                | '「'
                | '」'
                | '『'
                | '』'
                | '【'
                | '】'
        )
}

/// Coarse CJK ideograph / Kana / Hangul check so transitions between Latin and
/// CJK scripts (e.g. `"新增Markdown"`) behave like word boundaries.
fn is_cjk(c: char) -> bool {
    matches!(
        c as u32,
        0x3040..=0x30FF // Hiragana & Katakana
            | 0x3400..=0x4DBF // CJK Unified Ideographs Extension A
            | 0x4E00..=0x9FFF // CJK Unified Ideographs
            | 0xAC00..=0xD7AF // Hangul Syllables
            | 0xF900..=0xFAFF // CJK Compatibility Ideographs
            | 0x20000..=0x2A6DF // CJK Extension B
    )
}

fn is_subsequence(needle: &[char], haystack: &[char]) -> bool {
    if needle.len() > haystack.len() {
        return false;
    }
    let mut it = haystack.iter();
    needle.iter().all(|&ch| it.by_ref().any(|&cand| cand == ch))
}

/// Exact O(m * n) dynamic programming with O(n) memory and O(1) gap transitions.
fn score_dp(query: &[char], cand: &[char], bonuses: &[i32]) -> i32 {
    let n = cand.len();
    let mut prev_row = vec![NEG_INF; n];
    let mut curr_row = vec![NEG_INF; n];

    let first = query[0];
    for j in 0..n {
        if cand[j] == first {
            prev_row[j] = SCORE_MATCH + bonuses[j] - leading_penalty(j);
        }
    }

    for &q in &query[1..] {
        curr_row.fill(NEG_INF);
        // `best_gap` tracks the best affine-penalized score from indices `<= j - 2`;
        // `best_far` caps single-gap penalties at `MAX_GAP_PENALTY` so matches
        // across long excerpts stay well-behaved.
        let mut best_gap = NEG_INF;
        let mut best_far = NEG_INF;

        for j in 1..n {
            if j >= 2 {
                let entering = prev_row[j - 2];
                if best_gap != NEG_INF {
                    best_gap -= PENALTY_GAP_EXT;
                }
                if entering != NEG_INF {
                    best_gap = best_gap.max(entering - PENALTY_GAP_START);
                    best_far = best_far.max(entering - MAX_GAP_PENALTY);
                }
            }

            if cand[j] != q {
                continue;
            }

            let mut best = NEG_INF;
            if prev_row[j - 1] != NEG_INF {
                best = prev_row[j - 1] + SCORE_MATCH + BONUS_CONSECUTIVE + bonuses[j];
            }
            let non_consec = best_gap.max(best_far);
            if non_consec != NEG_INF {
                best = best.max(non_consec + SCORE_MATCH + bonuses[j]);
            }
            curr_row[j] = best;
        }

        std::mem::swap(&mut prev_row, &mut curr_row);
    }

    prev_row.into_iter().max().unwrap_or(NEG_INF)
}

/// Linear fallback used only when `query.len() * cand.len() > MAX_DP_CELLS`.
fn score_greedy(query: &[char], cand: &[char], bonuses: &[i32]) -> i32 {
    let mut score = 0;
    let mut prev_match: Option<usize> = None;
    let mut cand_ix = 0;

    for &q in query {
        while cand_ix < cand.len() && cand[cand_ix] != q {
            cand_ix += 1;
        }
        if cand_ix >= cand.len() {
            break;
        }
        score += SCORE_MATCH + bonuses[cand_ix];
        match prev_match {
            None => {
                score -= leading_penalty(cand_ix);
            }
            Some(prev) if prev + 1 == cand_ix => {
                score += BONUS_CONSECUTIVE;
            }
            Some(prev) => {
                let gap = (cand_ix - prev - 1) as i32;
                let penalty =
                    (PENALTY_GAP_START + (gap - 1) * PENALTY_GAP_EXT).min(MAX_GAP_PENALTY);
                score -= penalty;
            }
        }
        prev_match = Some(cand_ix);
        cand_ix += 1;
    }

    score
}

fn leading_penalty(index: usize) -> i32 {
    let steps = index.min((MAX_LEADING_PENALTY / PENALTY_LEADING) as usize) as i32;
    steps * PENALTY_LEADING
}

fn length_penalty(unmatched: usize) -> i32 {
    let linear = unmatched.min(256) as i32;
    let tail = (unmatched.saturating_sub(256) / 8).min(128) as i32;
    linear + tail
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_and_blank_queries_match_with_zero() {
        assert_eq!(fuzzy_score("", ""), Some(0));
        assert_eq!(fuzzy_score("", "New Note"), Some(0));
        assert_eq!(fuzzy_score("   \t ", "設定"), Some(0));
    }

    #[test]
    fn non_subsequences_return_none() {
        assert_eq!(fuzzy_score("a", ""), None);
        assert_eq!(fuzzy_score("xyz", "New Note"), None);
        assert_eq!(fuzzy_score("etn", "note"), None);
        assert_eq!(fuzzy_score("設定檔", "設定"), None);
        assert_eq!(fuzzy_score("longer", "long"), None);
    }

    #[test]
    fn case_insensitive_for_ascii_and_unicode() {
        assert_eq!(fuzzy_score("NOTE", "note"), fuzzy_score("note", "NOTE"));
        assert!(fuzzy_score("üb", "Über").is_some());
        assert!(fuzzy_score("ÜBER", "über").is_some());
        // Turkish dotted capital I expands to multiple lowercase scalars.
        assert!(fuzzy_score("İ", "i\u{307}stanbul").is_some());
    }

    #[test]
    fn works_cleanly_for_cjk_and_mixed_scripts() {
        let exact = fuzzy_score("設定", "設定").expect("exact CJK");
        let prefix = fuzzy_score("設定", "設定視窗").expect("prefix CJK");
        let substring = fuzzy_score("設定", "開啟設定視窗").expect("substring CJK");
        assert!(exact > prefix);
        assert!(prefix > substring);

        let mixed_boundary = fuzzy_score("md", "匯入Markdown").expect("script boundary");
        let mid_word = fuzzy_score("md", "command").expect("mid-word");
        assert!(
            mixed_boundary > mid_word,
            "script boundary 'Markdown' ({mixed_boundary}) should outscore mid-word ({mid_word})"
        );

        let spaced = fuzzy_score("md", "匯入 Markdown…").expect("space boundary");
        assert!(spaced > mid_word);
    }

    #[test]
    fn rewards_exact_match_and_exact_prefix() {
        let exact = fuzzy_score("note", "Note").expect("exact");
        let prefix = fuzzy_score("note", "Notebook").expect("prefix");
        let word_start = fuzzy_score("note", "New Note").expect("word start");
        let mid_word = fuzzy_score("note", "Annotate").expect("mid word");

        assert!(exact > prefix, "{exact} vs {prefix}");
        assert!(prefix > word_start, "{prefix} vs {word_start}");
        assert!(word_start > mid_word, "{word_start} vs {mid_word}");
    }

    #[test]
    fn rewards_word_and_camel_case_boundaries() {
        let word_initials = fuzzy_score("ns", "New Settings").expect("word initials");
        let mid_word = fuzzy_score("ns", "Nonstop").expect("mid word");
        assert!(
            word_initials > mid_word,
            "word boundary ({word_initials}) should beat mid-word ({mid_word})"
        );

        let camel = fuzzy_score("qn", "QuickNote").expect("camelCase");
        let flat = fuzzy_score("qn", "Quickname").expect("flat");
        assert!(
            camel > flat,
            "camelCase boundary ({camel}) should beat mid-word ({flat})"
        );
    }

    #[test]
    fn rewards_consecutive_runs_over_scattered_matches() {
        let consecutive = fuzzy_score("pin", "Unpin").expect("consecutive");
        let scattered = fuzzy_score("pin", "pxixn").expect("scattered");
        assert!(
            consecutive > scattered,
            "consecutive ({consecutive}) should beat scattered ({scattered})"
        );

        // DP picks the word-boundary consecutive run "Settings" rather than
        // greedily matching the earlier "set" inside "Reset".
        let optimal = fuzzy_score("set", "Reset Settings").expect("optimal");
        let mid_only = fuzzy_score("set", "Resetting Here").expect("mid-only");
        assert!(
            optimal > mid_only,
            "DP should prefer later word boundary ({optimal}) over mid-word ({mid_only})"
        );
    }

    #[test]
    fn rewards_shorter_candidates() {
        let short = fuzzy_score("set", "Settings").expect("short");
        let long = fuzzy_score("set", "Settings and Preferences").expect("long");
        assert!(short > long, "{short} vs {long}");

        let short_cjk = fuzzy_score("筆記", "筆記本").expect("short CJK");
        let long_cjk = fuzzy_score("筆記", "筆記本整理指南").expect("long CJK");
        assert!(short_cjk > long_cjk, "{short_cjk} vs {long_cjk}");
    }

    #[test]
    fn trims_surrounding_query_whitespace() {
        assert_eq!(
            fuzzy_score("  dark  ", "Theme: Dark"),
            fuzzy_score("dark", "Theme: Dark")
        );
    }

    #[test]
    fn non_empty_matches_stay_positive_even_for_very_long_candidates() {
        let long = format!("{}needle{}", "x".repeat(2000), "y".repeat(2000));
        let score = fuzzy_score("needle", &long).expect("match");
        assert!(score > 0, "score should stay positive: {score}");

        // Exercises the greedy fallback when query_len * cand_len > MAX_DP_CELLS.
        let big_query = "a".repeat(600);
        let big_cand = format!("{}b{}", "a".repeat(600), "c".repeat(600));
        let fallback_score = fuzzy_score(&big_query, &big_cand).expect("fallback match");
        assert!(fallback_score > 0);
    }
}

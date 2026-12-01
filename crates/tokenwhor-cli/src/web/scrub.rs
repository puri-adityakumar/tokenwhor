//! The sharing redaction, ported 1:1 from `apps/cli/src/web/payload.ts`
//! (`scrubText` + `redactPath`).
//!
//! Session titles can contain home paths, prompt text, and localhost endpoints.
//! Redaction runs on every free-text field.
//!
//! The TS rules are JS regexes. Rather than pull in a regex engine with
//! different semantics, each pattern is hand-compiled into a scanner over
//! `&[char]` with JS's exact character classes (`\w`, `\s`, `\b` are
//! ASCII-defined in non-`u` JS regexes) and JS's greedy-then-backtrack
//! behavior reproduced where it can change the match end. Every rule below
//! cites its source pattern.

// ---------------------------------------------------------------------------
// JS character classes and boundaries (non-`u` regexes: \w, \d, \s are ASCII
// sets plus, for \s, the Unicode space separators).
// ---------------------------------------------------------------------------

/// `\w` = `[A-Za-z0-9_]`.
fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// `\d` = `[0-9]`.
fn is_digit(c: char) -> bool {
    c.is_ascii_digit()
}

/// `[0-9a-f]` under the `i` flag = `is_ascii_hexdigit`.
fn is_hex(c: char) -> bool {
    c.is_ascii_hexdigit()
}

/// JS `\s`: the ASCII whitespace set plus the Unicode space separators
/// (`\u2028`/`\u2029` line terminators and `\ufeff` included; `\u0085` NEL is
/// NOT — unlike Rust's `char::is_whitespace`).
fn is_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

/// `\b` at position `i` of `c`: exactly one side is a word char.
fn word_boundary(c: &[char], i: usize) -> bool {
    let before = i > 0 && is_word(c[i - 1]);
    let after = i < c.len() && is_word(c[i]);
    before != after
}

/// Case-insensitive literal match at `i` (needles here are all ASCII).
fn starts_with_ci(c: &[char], i: usize, needle: &str) -> bool {
    for (off, nc) in needle.chars().enumerate() {
        let p = i + off;
        if p >= c.len() || !c[p].eq_ignore_ascii_case(&nc) {
            return false;
        }
    }
    true
}

/// Case-sensitive literal match at `i` (for the one rule with no `i` flag).
fn starts_with_plain(c: &[char], i: usize, needle: &str) -> bool {
    for (off, nc) in needle.chars().enumerate() {
        let p = i + off;
        if p >= c.len() || c[p] != nc {
            return false;
        }
    }
    true
}

fn chars_of(s: &str) -> Vec<char> {
    s.chars().collect()
}

fn string_of(c: &[char]) -> String {
    c.iter().collect()
}

/// One `/g` replace pass: at each position try `match_at`; on a hit emit the
/// replacement and continue from the match end (JS `lastIndex` semantics),
/// otherwise copy the character through. No pattern here can match empty.
fn replace_all(
    s: &str,
    mut match_at: impl FnMut(&[char], usize) -> Option<(usize, String)>,
) -> String {
    let c = chars_of(s);
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < c.len() {
        match match_at(&c, i) {
            Some((end, replacement)) => {
                out.push_str(&replacement);
                i = end;
            }
            None => {
                out.push(c[i]);
                i += 1;
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// scrubText's rules, in the exact order payload.ts applies them.
// ---------------------------------------------------------------------------

/// `<\/?[a-z_]+(\s+[^>]*)?>/gi` → `' '`. Prompt scaffolding and agent
/// preambles (`<user_input mode="act">`, `</think>`) are not titles.
fn strip_tags(s: &str) -> String {
    replace_all(s, |c, i| {
        if c[i] != '<' {
            return None;
        }
        let mut p = i + 1;
        if p < c.len() && c[p] == '/' {
            p += 1;
        }
        let name_start = p;
        while p < c.len() && (c[p].is_ascii_alphabetic() || c[p] == '_') {
            p += 1;
        }
        if p == name_start {
            return None; // [a-z_]+ needs at least one char
        }
        // Optional `(\s+[^>]*)?`: greedy spaces then everything up to the
        // FIRST '>' (backtracking \s+ cannot move that endpoint).
        if p < c.len() && is_space(c[p]) {
            let mut r = p;
            while r < c.len() && c[r] != '>' {
                r += 1;
            }
            if r < c.len() {
                return Some((r + 1, " ".to_string()));
            }
            // no '>' anywhere after: the optional group cannot complete, and
            // without it '>' would have to sit right here — it is a space.
            return None;
        }
        if p < c.len() && c[p] == '>' {
            return Some((p + 1, " ".to_string()));
        }
        None
    })
}

/// `^\s*(you are|repo|project|goal|main|dev|continue|new session)\b[:\s-]*`
/// (no /g, anchored) → `''`. The alternation order is the TS one.
fn strip_leading_preamble(s: &str) -> String {
    const WORDS: [&str; 8] = [
        "you are",
        "repo",
        "project",
        "goal",
        "main",
        "dev",
        "continue",
        "new session",
    ];
    let c = chars_of(s);
    let mut i = 0;
    while i < c.len() && is_space(c[i]) {
        i += 1;
    }
    for w in WORDS {
        if !starts_with_ci(&c, i, w) {
            continue;
        }
        let after = i + w.chars().count();
        // \b: every alternative ends on a word char, so the next char must
        // not be one (or the string ends).
        if after < c.len() && is_word(c[after]) {
            continue;
        }
        let mut p = after;
        while p < c.len() && (c[p] == ':' || is_space(c[p]) || c[p] == '-') {
            p += 1;
        }
        return string_of(&c[p..]);
    }
    s.to_string()
}

/// `\b(you are|code review|research) (an? )?(agent|subagent)\b[^.\n]{0,60}/gi`
/// → `''`. "You are code review agent #2 of 5" is not a title either.
fn strip_agent_phrases(s: &str) -> String {
    const LEADS: [&str; 3] = ["you are", "code review", "research"];
    const ROLES: [&str; 2] = ["agent", "subagent"];
    replace_all(s, |c, i| {
        if !word_boundary(c, i) {
            return None;
        }
        for lead in LEADS {
            if !starts_with_ci(c, i, lead) {
                continue;
            }
            let mut p = i + lead.chars().count();
            if p >= c.len() || c[p] != ' ' {
                continue; // the literal space between the groups
            }
            p += 1;
            // `(an? )?` — try "an " first (greedy `n?`), then "a ", then none.
            if p + 2 < c.len()
                && c[p].eq_ignore_ascii_case(&'a')
                && c[p + 1].eq_ignore_ascii_case(&'n')
                && c[p + 2] == ' '
            {
                p += 3;
            } else if p + 1 < c.len() && c[p].eq_ignore_ascii_case(&'a') && c[p + 1] == ' ' {
                p += 2;
            }
            for role in ROLES {
                let end_of_role = p + role.chars().count();
                if !starts_with_ci(c, p, role) {
                    continue;
                }
                // \b: the role ends on 't' (a word char), so the next char
                // must not be one. Backtracking past "an? " cannot rescue a
                // failed role (the pre-group position starts with 'a').
                if end_of_role < c.len() && is_word(c[end_of_role]) {
                    continue;
                }
                // `[^.\n]{0,60}` greedy, no anchor after: stop at '.', '\n',
                // end of string, or 60 chars.
                let mut q = end_of_role;
                let mut taken = 0;
                while q < c.len() && c[q] != '.' && c[q] != '\n' && taken < 60 {
                    q += 1;
                    taken += 1;
                }
                return Some((q, String::new()));
            }
        }
        None
    })
}

/// `\bRepo:\s*\S+/gi` → `''`.
fn strip_repo_refs(s: &str) -> String {
    replace_all(s, |c, i| {
        if !word_boundary(c, i) || !starts_with_ci(c, i, "repo") {
            return None;
        }
        let mut p = i + 4;
        if p >= c.len() || c[p] != ':' {
            return None;
        }
        p += 1;
        while p < c.len() && is_space(c[p]) {
            p += 1;
        }
        let start = p;
        while p < c.len() && !is_space(c[p]) {
            p += 1;
        }
        if p == start {
            return None; // \S+ needs one char
        }
        Some((p, String::new()))
    })
}

/// `\b[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}\b/gi` →
/// `'an id'`.
fn redact_uuids(s: &str) -> String {
    replace_all(s, |c, i| {
        if !word_boundary(c, i) {
            return None;
        }
        let mut p = i;
        for (group, len) in [8usize, 4, 4, 4, 12].into_iter().enumerate() {
            if group > 0 {
                if p >= c.len() || c[p] != '-' {
                    return None;
                }
                p += 1;
            }
            let mut n = 0;
            while p < c.len() && is_hex(c[p]) && n < len {
                p += 1;
                n += 1;
            }
            if n != len {
                return None;
            }
        }
        // \b: the last char is hex (a word char), so the next one must not be.
        if p < c.len() && is_word(c[p]) {
            return None;
        }
        Some((p, "an id".to_string()))
    })
}

/// `\b(?:sess|ses|thread|conv|chat|session)[-_][A-Za-z0-9_-]{6,}\b/gi` →
/// `'an id'`. Bare identifier-shaped tokens: one session was titled "from
/// this session continue sess_ad27f430-…" and another was named with a raw
/// UUID — neither is a path, so the path rules alone did not catch them.
fn redact_session_ids(s: &str) -> String {
    const PREFIXES: [&str; 6] = ["sess", "ses", "thread", "conv", "chat", "session"];
    replace_all(s, |c, i| {
        if !word_boundary(c, i) {
            return None;
        }
        for prefix in PREFIXES {
            if !starts_with_ci(c, i, prefix) {
                continue;
            }
            let mut p = i + prefix.chars().count();
            if p >= c.len() || (c[p] != '-' && c[p] != '_') {
                continue;
            }
            p += 1;
            let run_start = p;
            while p < c.len() && (is_word(c[p]) || c[p] == '-') {
                p += 1;
            }
            // The greedy run may end on '-' (in the class, not a word char):
            // \b only holds where the last consumed char is a word char, and
            // the longest such end is the run minus its trailing dashes.
            let mut end = p;
            while end > run_start && c[end - 1] == '-' {
                end -= 1;
            }
            if end - run_start >= 6 {
                return Some((end, "an id".to_string()));
            }
        }
        None
    })
}

/// `\b[0-9a-f]{16,}\b/gi` → `'an id'`.
fn redact_long_hex(s: &str) -> String {
    replace_all(s, |c, i| {
        if !word_boundary(c, i) {
            return None;
        }
        let mut p = i;
        while p < c.len() && is_hex(c[p]) {
            p += 1;
        }
        if p - i < 16 {
            return None;
        }
        // The next char is outside the hex class; it still breaks the \b when
        // it is a word char (g-z, G-Z, _) — backtracking to a shorter run
        // cannot help, every shorter neighbor is a hex (word) char.
        if p < c.len() && is_word(c[p]) {
            return None;
        }
        Some((p, "an id".to_string()))
    })
}

/// `\bfile:\/\/\S+/gi` → `''`.
fn redact_file_urls(s: &str) -> String {
    replace_all(s, |c, i| {
        if !word_boundary(c, i) || !starts_with_ci(c, i, "file://") {
            return None;
        }
        let start = i + 7;
        let mut p = start;
        while p < c.len() && !is_space(c[p]) {
            p += 1;
        }
        if p == start {
            return None;
        }
        Some((p, String::new()))
    })
}

/// `https?:\/\/[^\s)\]}'"]+/gi` → `'a local endpoint'` when the match itself
/// contains a case-SENSITIVE "localhost"/"127.0.0.1", else `'a link'`.
fn redact_urls(s: &str) -> String {
    replace_all(s, |c, i| {
        if !starts_with_ci(c, i, "http") {
            return None;
        }
        let mut p = i + 4;
        if p < c.len() && c[p].eq_ignore_ascii_case(&'s') {
            p += 1;
        }
        if p + 2 >= c.len() || c[p] != ':' || c[p + 1] != '/' || c[p + 2] != '/' {
            return None;
        }
        p += 3;
        let start = p;
        while p < c.len() && !is_space(c[p]) && !matches!(c[p], ')' | ']' | '}' | '\'' | '"') {
            p += 1;
        }
        if p == start {
            return None;
        }
        let matched = string_of(&c[i..p]);
        let replacement = if matched.contains("localhost") || matched.contains("127.0.0.1") {
            "a local endpoint"
        } else {
            "a link"
        };
        Some((p, replacement.to_string()))
    })
}

/// `\b(?:localhost|127\.0\.0\.1)(?::\d+)?(?:\/[^\s)\]}'",;]*)?/gi` →
/// `'a local endpoint'`. Bare endpoints without a scheme.
fn redact_local_endpoints(s: &str) -> String {
    replace_all(s, |c, i| {
        if !word_boundary(c, i) {
            return None;
        }
        if !(starts_with_ci(c, i, "localhost") || starts_with_ci(c, i, "127.0.0.1")) {
            return None;
        }
        let mut p = i + "localhost".len();
        // `(?::\d+)?` — the port only counts with at least one digit.
        if p < c.len() && c[p] == ':' {
            let digits = p + 1;
            let mut q = digits;
            while q < c.len() && is_digit(c[q]) {
                q += 1;
            }
            if q > digits {
                p = q;
            }
        }
        // `(?:\/[^\s)\]}'",;]*)?` — a slash plus its run (which may be empty).
        if p < c.len() && c[p] == '/' {
            p += 1;
            while p < c.len()
                && !is_space(c[p])
                && !matches!(c[p], ')' | ']' | '}' | '\'' | '"' | ',' | ';')
            {
                p += 1;
            }
        }
        Some((p, "a local endpoint".to_string()))
    })
}

/// `(?:~|\/(?:Users|home)\/[\w.-]+)(?:\/[^\s)\]}'",:;]*)*/g` (case-SENSITIVE)
/// → `redactPath(match)`. NOTE: this one has no `i` flag — `/users/...` is not
/// a home path.
fn redact_home_paths(s: &str) -> String {
    replace_all(s, |c, i| {
        let mut p;
        if c[i] == '~' {
            p = i + 1;
        } else if c[i] == '/'
            && (starts_with_plain(c, i + 1, "Users/") || starts_with_plain(c, i + 1, "home/"))
        {
            p = i + 1 + "Users/".len();
            let start = p;
            while p < c.len() && (is_word(c[p]) || c[p] == '.' || c[p] == '-') {
                p += 1;
            }
            if p == start {
                return None; // [\w.-]+ needs one char
            }
        } else {
            return None;
        }
        // `(?:\/[^\s)\]}'",:;])*` — greedy segment run, nothing after it to
        // back out for.
        while p < c.len() && c[p] == '/' {
            p += 1;
            while p < c.len()
                && !is_space(c[p])
                && !matches!(c[p], ')' | ']' | '}' | '\'' | '"' | ',' | ';' | ':')
            {
                p += 1;
            }
        }
        let matched = string_of(&c[i..p]);
        Some((p, redact_path(&matched)))
    })
}

/// `^\s*[\u2014\-\u2013]?\s*\d{4}-\d{2}-\d{2}T[\d:.]+Z?\s*` (anchored, no /g)
/// → `''`. A leading ISO timestamp is not a title.
fn strip_leading_timestamp(s: &str) -> String {
    let c = chars_of(s);
    let mut i = 0;
    while i < c.len() && is_space(c[i]) {
        i += 1;
    }
    if i < c.len() && matches!(c[i], '\u{2014}' | '-' | '\u{2013}') {
        i += 1;
        while i < c.len() && is_space(c[i]) {
            i += 1;
        }
    }
    // `\d{n}` at `from`, returning the end position.
    let digits = |from: usize, n: usize| -> Option<usize> {
        let mut p = from;
        let mut seen = 0;
        while p < c.len() && is_digit(c[p]) && seen < n {
            p += 1;
            seen += 1;
        }
        if seen == n { Some(p) } else { None }
    };
    // `^\s*[\u2014\-\u2013]?\s*\d{4}-\d{2}-\d{2}T`
    let date = digits(i, 4)
        .filter(|&p| p < c.len() && c[p] == '-')
        .and_then(|p| digits(p + 1, 2))
        .filter(|&p| p < c.len() && c[p] == '-')
        .and_then(|p| digits(p + 1, 2))
        .filter(|&p| p < c.len() && c[p] == 'T')
        .map(|p| p + 1);
    let Some(mut p) = date else {
        return s.to_string();
    };
    // `[\d:.]+` — at least one.
    let run = p;
    while p < c.len() && (is_digit(c[p]) || c[p] == ':' || c[p] == '.') {
        p += 1;
    }
    if p == run {
        return s.to_string();
    }
    if p < c.len() && c[p] == 'Z' {
        p += 1;
    }
    while p < c.len() && is_space(c[p]) {
        p += 1;
    }
    string_of(&c[p..])
}

/// `\s{2,}/g` → `' '`.
fn collapse_spaces(s: &str) -> String {
    replace_all(s, |c, i| {
        if !is_space(c[i]) {
            return None;
        }
        let mut p = i;
        while p < c.len() && is_space(c[p]) {
            p += 1;
        }
        if p - i < 2 {
            return None;
        }
        Some((p, " ".to_string()))
    })
}

/// `\s*[.,;:\u2014\-]\s*$/` (anchored end, no /g) → `''`. Scrubbing can leave
/// orphaned punctuation behind ("Repo: x" → "."). Note: no en-dash here —
/// that is only in the leading-timestamp rule.
fn strip_trailing_punct(s: &str) -> String {
    let c = chars_of(s);
    let mut end = c.len();
    while end > 0 && is_space(c[end - 1]) {
        end -= 1;
    }
    if end == 0 || !matches!(c[end - 1], '.' | ',' | ';' | ':' | '\u{2014}' | '-') {
        return s.to_string();
    }
    end -= 1;
    while end > 0 && is_space(c[end - 1]) {
        end -= 1;
    }
    string_of(&c[..end])
}

/// `^\s*[.\u2014\-]\s*/` (anchored start, no /g) → `''`. One leading orphan
/// mark (not `,` or `;` — those only trail).
fn strip_leading_punct(s: &str) -> String {
    let c = chars_of(s);
    let mut i = 0;
    while i < c.len() && is_space(c[i]) {
        i += 1;
    }
    if i < c.len() && matches!(c[i], '.' | '\u{2014}' | '-') {
        i += 1;
        while i < c.len() && is_space(c[i]) {
            i += 1;
        }
        return string_of(&c[i..]);
    }
    s.to_string()
}

/// Strip absolute paths and URLs out of free text (TS `scrubText`,
/// payload.ts:157 — every rule, in the exact order it applies them).
pub fn scrub_text(s: &str) -> String {
    let s = strip_tags(s);
    let s = strip_leading_preamble(&s);
    let s = strip_agent_phrases(&s);
    let s = strip_repo_refs(&s);
    let s = redact_uuids(&s);
    let s = redact_session_ids(&s);
    let s = redact_long_hex(&s);
    let s = redact_file_urls(&s);
    let s = redact_urls(&s);
    let s = redact_local_endpoints(&s);
    let s = redact_home_paths(&s);
    let s = strip_leading_timestamp(&s);
    let s = collapse_spaces(&s);
    let s = strip_trailing_punct(&s);
    let s = strip_leading_punct(&s);
    s.trim_matches(is_space).to_string()
}

/// `/Users/x/Projects/Foo` → `Foo`; `~/.codex/sessions` → `codex`
/// (TS `redactPath`, payload.ts:187).
pub fn redact_path(p: &str) -> String {
    if p.is_empty() {
        return String::new();
    }
    let c = chars_of(p);
    // `^\/(?:Users|home)\/[^/]+\/?$` → '~': a bare home directory is the
    // owner's username and nothing else.
    if c.first() == Some(&'/') {
        for root in ["Users/", "home/"] {
            let root_c: Vec<char> = root.chars().collect();
            if c.len() > 1 + root_c.len()
                && c[1..1 + root_c.len()]
                    .iter()
                    .zip(&root_c)
                    .all(|(a, b)| a == b)
            {
                let rest = &c[1 + root_c.len()..];
                let rest = match rest.last() {
                    Some('/') => &rest[..rest.len() - 1],
                    _ => rest,
                };
                if !rest.is_empty() && !rest.contains(&'/') {
                    return "~".to_string();
                }
            }
        }
    }
    // `clean = p.replace(/^~(?=\/|$)/, '')`
    let body: &[char] = if c.first() == Some(&'~') && (c.len() == 1 || c.get(1) == Some(&'/')) {
        &c[1..]
    } else {
        &c[..]
    };
    // `segs = clean.split('/').filter(Boolean)`
    let segs: Vec<&[char]> = body
        .split(|ch| *ch == '/')
        .filter(|seg| !seg.is_empty())
        .collect();
    if segs.is_empty() {
        return if body.is_empty() {
            "~".to_string()
        } else {
            string_of(body)
        };
    }
    if segs.len() == 1 {
        return string_of(segs[0]);
    }
    let last = segs[segs.len() - 1];
    // `~/.codex/sessions` → the harness dir, not the generic word "sessions"
    if string_of(last) == "sessions" || string_of(last) == "session" || string_of(last) == "history"
    {
        return string_of(segs[segs.len() - 2]);
    }
    string_of(last)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_prompt_scaffolding_tags() {
        assert_eq!(
            strip_tags(r#"<user_input mode="act">ship it</user_input>"#),
            " ship it "
        );
        assert_eq!(strip_tags("</think>done"), " done");
        // a tag that never closes is literal text, not a tag
        assert_eq!(strip_tags("a < b"), "a < b");
        assert_eq!(strip_tags("<3 hearts"), "<3 hearts");
        // the name class is [a-z_]: a digit is not a name char, so <h1> is
        // literal text (verified against TS scrubText)
        assert_eq!(strip_tags("<h1>Title</h1>"), "<h1>Title</h1>");
    }

    #[test]
    fn leading_preamble_words_are_removed_with_their_punctuation() {
        assert_eq!(
            strip_leading_preamble("You are code review agent"),
            "code review agent"
        );
        assert_eq!(
            strip_leading_preamble("Repo: fix the thing"),
            "fix the thing"
        );
        assert_eq!(strip_leading_preamble("  Goal - ship"), "ship");
        assert_eq!(strip_leading_preamble("Continue: work"), "work");
        assert_eq!(strip_leading_preamble("new session - test"), "test");
        // \b: "maintain" is not "main"
        assert_eq!(
            strip_leading_preamble("maintain the loop"),
            "maintain the loop"
        );
        // no match: the word must sit at the start
        assert_eq!(strip_leading_preamble("the repo: x"), "the repo: x");
    }

    #[test]
    fn agent_phrases_go_whole() {
        // the tail [^.\n]{0,60} is greedy: everything after "agent" goes too
        assert_eq!(
            strip_agent_phrases("You are an agent tasked with fixing bugs"),
            ""
        );
        assert_eq!(strip_agent_phrases("code review agent #2 of 5"), "");
        // the 60-char tail stops at a period
        assert_eq!(
            strip_agent_phrases("research agent and then a very long tail that keeps going. next"),
            ". next"
        );
        // no role word: nothing happens
        assert_eq!(strip_agent_phrases("research the bug"), "research the bug");
    }

    #[test]
    fn repo_refs_are_dropped_to_the_next_space() {
        assert_eq!(strip_repo_refs("Repo: /Users/x/y done"), " done");
        // global: a mid-sentence "repo: x" goes too
        assert_eq!(strip_repo_refs("see repo: nothing"), "see ");
        // no colon: not a Repo: label
        assert_eq!(strip_repo_refs("the repo at /x"), "the repo at /x");
    }

    #[test]
    fn uuids_and_identifier_shaped_tokens_become_an_id() {
        assert_eq!(
            redact_uuids("from ad27f430-1234-abcd-ef01-0123456789ab"),
            "from an id"
        );
        // a hex char right after breaks the trailing \b
        assert_eq!(
            redact_uuids("01234567-1234-abcd-ef01-0123456789abc"),
            "01234567-1234-abcd-ef01-0123456789abc"
        );
        assert_eq!(redact_session_ids("thread_abc123XYZ done"), "an id done");
        assert_eq!(redact_session_ids("session-abc123 done"), "an id done");
        assert_eq!(redact_session_ids("conv_abc12 short"), "conv_abc12 short"); // 5 id chars
        // the class includes '-', so a UUID riding a sess_ prefix goes whole
        assert_eq!(
            redact_session_ids("from sess_ad27f430-1234-abcd-ef01-0123456789ab"),
            "from an id"
        );
        // a trailing dash is not part of the id (the \b backtracks off it)
        assert_eq!(redact_session_ids("sess_abcdef- rest"), "an id- rest");
        assert_eq!(redact_long_hex("deadbeefdeadbeef end"), "an id end");
        // "…food" ends in word chars: not an id
        assert_eq!(
            redact_long_hex("abcdefabcdefabcfood"),
            "abcdefabcdefabcfood"
        );
    }

    #[test]
    fn urls_and_endpoints_collapse() {
        assert_eq!(
            redact_urls("see https://example.com/x?y=1 and http://z.io/a"),
            "see a link and a link"
        );
        // the scheme matches case-insensitively, but the localhost test is
        // case-SENSITIVE on the matched text — so LOCALHOST is just a link
        assert_eq!(redact_urls("HTTP://LOCALHOST:1/x"), "a link");
        // and the bare-endpoint rule then takes the host it left behind
        assert_eq!(
            redact_local_endpoints("HTTP://LOCALHOST:1/x"),
            "HTTP://a local endpoint"
        );
        assert_eq!(
            redact_urls("go http://localhost:13107/signup"),
            "go a local endpoint"
        );
        assert_eq!(
            redact_local_endpoints("Test localhost:3000/status and 127.0.0.1"),
            "Test a local endpoint and a local endpoint"
        );
        // a port without digits is not a port
        assert_eq!(
            redact_local_endpoints("localhost: end"),
            "a local endpoint: end"
        );
        assert_eq!(redact_file_urls("open file:///Users/ada/secret"), "open ");
    }

    #[test]
    fn home_paths_reduce_to_base_names() {
        let red = |s: &str| redact_home_paths(s);
        assert_eq!(
            red("Explore /Users/ada/OSS/teapot-cli now"),
            "Explore teapot-cli now"
        );
        assert_eq!(red("inspect /Users/private-user"), "inspect ~");
        assert_eq!(red("in ~/code/dragon-ledger"), "in dragon-ledger");
        // case-sensitive: /users is not a home path
        assert_eq!(red("at /users/ada/x"), "at /users/ada/x");
        // segments stop at , ; :
        assert_eq!(red("at /Users/ada/x, then"), "at x, then");
    }

    #[test]
    fn leading_iso_timestamps_are_not_titles() {
        assert_eq!(
            strip_leading_timestamp("2026-10-26T01:02:03.456Z Fix the parser"),
            "Fix the parser"
        );
        assert_eq!(strip_leading_timestamp("— 2026-10-26T01:02Z done"), "done");
        // no T: not a timestamp
        assert_eq!(
            strip_leading_timestamp("2026-10-26 plain"),
            "2026-10-26 plain"
        );
    }

    #[test]
    fn orphan_punctuation_and_spaces_are_tidied() {
        assert_eq!(collapse_spaces("a  b\t\tc"), "a b c");
        assert_eq!(strip_trailing_punct("a .  "), "a");
        assert_eq!(strip_trailing_punct("a, b."), "a, b");
        assert_eq!(strip_leading_punct("  — hi"), "hi");
        assert_eq!(strip_leading_punct(", leading"), ", leading");
    }

    #[test]
    fn scrub_text_end_to_end() {
        assert_eq!(
            scrub_text(
                "Explore the repo at /Users/ada/OSS/teapot-cli and see http://localhost:13107/signup"
            ),
            "Explore the repo at teapot-cli and see a local endpoint"
        );
        assert_eq!(scrub_text("inspect /Users/private-user"), "inspect ~");
        assert!(!scrub_text("Test localhost:3000/status and 127.0.0.1").contains("localhost"));
        // "<user_input mode=\"act\">ship it" → tag stripped, then trimmed
        assert_eq!(scrub_text("<user_input mode=\"act\">ship it"), "ship it");
        // the leading-preamble rule fires first and strips "Repo: "; the
        // remaining text is a title like any other (verified against TS)
        assert_eq!(scrub_text("Repo: secret-path"), "secret-path");
        // preamble first, THEN agent phrases: "You are " goes via the
        // anchored rule, so the article survives (verified against TS)
        assert_eq!(
            scrub_text("You are an agent tasked with fixing bugs"),
            "an agent tasked with fixing bugs"
        );
    }
}

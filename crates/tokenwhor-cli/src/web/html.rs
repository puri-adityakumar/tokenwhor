//! One self-contained HTML file, ported 1:1 from `apps/cli/src/web/html.ts`
//! (`renderHtml` + `htmlSummary`).
//!
//! The report has to survive being emailed to someone who will open it in six
//! months on a plane, so every byte is inlined: the data as a JSON script
//! tag, the charts as hand-written SVG, the theme as CSS custom properties.
//! There is no `fetch`, so `file://` works and there is nothing to phone home
//! to — the same guarantee the TUI makes.
//!
//! The CSS and JS live in `assets/` and are baked into the binary with
//! `include_str!`. They are verbatim copies of the TS template literals; the
//! only edit is that TS's `${JSON.stringify(TABS)}` / `${JSON.stringify(
//! VIEW_META)}` build-time injections are written out as the literals they
//! produced.

use tokenwhor_core::format::{js_round, to_fixed};

use crate::web::payload::WebPayload;

const CSS: &str = include_str!("assets/report.css");
const JS: &str = include_str!("assets/report.js");

/// HTML-escape for text nodes and attribute values (TS `esc`, html.ts:13).
/// `&` first, or the entities themselves would be re-escaped.
fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// JSON safe to sit inside a `<script>` element (TS `jsonScript`,
/// html.ts:21): escape the characters that could close the tag or the string
/// in old JS engines. serde_json leaves `<`, `>`, `&` and the two line
/// terminators raw, exactly like `JSON.stringify`, so the escaping happens
/// after serialization.
fn json_script(p: &WebPayload) -> String {
    serde_json::to_string(p)
        .expect("the web payload is serializable")
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

/// JS `String.length` is UTF-16 code units — used for the KB figure so the
/// number matches what the TS tool printed.
pub(crate) fn utf16_len(s: &str) -> usize {
    s.chars().map(char::len_utf16).sum()
}

/// The static skeleton of the page (TS `renderHtml`'s template literal,
/// html.ts:929-971) with the dynamic holes as `@@NAME@@` markers. Every
/// newline and indent is the TS one; the assets carry no `@@` sequences.
const SKELETON: &str = concat!(
    "<!doctype html>\n",
    "<html lang=\"en\">\n",
    "<head>\n",
    "<meta charset=\"utf-8\">\n",
    "<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\n",
    "<meta name=\"color-scheme\" content=\"dark light\">\n",
    "<meta name=\"referrer\" content=\"no-referrer\">\n",
    "<title>@@TITLE@@</title>\n",
    "<style>@@CSS@@</style>\n",
    "</head>\n",
    "<body>\n",
    "<header>\n",
    "  <div class=\"wrap\">\n",
    "    <div class=\"hd\">\n",
    "      <h1>token<span>whor</span></h1>\n",
    "      <span class=\"sub\">local usage \u{b7} read-only \u{b7} no network</span>\n",
    "      <span class=\"big\">@@BIG@@</span>\n",
    "    </div>\n",
    "    <nav id=\"nav\" aria-label=\"views\"></nav>\n",
    "  </div>\n",
    "</header>\n",
    "<div class=\"wrap\">\n",
    "  <main>\n",
    "    <h2 id=\"title\" class=\"blurb\" style=\"font:600 18px/1.2 var(--mono);color:var(--fg);margin:0 0 2px\"></h2>\n",
    "    <p id=\"blurb\" class=\"blurb\"></p>\n",
    "    <div class=\"caveat\">\n",
    "      <b>Usage cost @@CAVEAT_COST@@.</b> Harness-reported costs and API-equivalent estimates.\n",
    "      @@UNPRICED@@\n",
    "      @@DATED@@\n",
    "      Reasoning is a subset of output, not additional tokens.\n",
    "    </div>\n",
    "    <div id=\"view\" aria-live=\"polite\"></div>\n",
    "  </main>\n",
    "  <footer>\n",
    "    Generated @@GENERATED@@ from local files by <code>tokenwhor</code>.\n",
    "    @@FOOTER@@\n",
    "    Project names are base names only.\n",
    "  </footer>\n",
    "</div>\n",
    "<script id=\"payload\" type=\"application/json\">@@PAYLOAD@@</script>\n",
    "<script>@@JS@@</script>\n",
    "</body>\n",
    "</html>\n",
);

/// Render the whole report (TS `renderHtml`, html.ts:928).
pub fn render_html(p: &WebPayload) -> String {
    let first_day = p.stats.first_day.as_deref().unwrap_or("");
    let last_day = p.stats.last_day.as_deref().unwrap_or("");
    let title = format!(
        "tokenwhor \u{b7} {} \u{2192} {}",
        esc(first_day),
        esc(last_day)
    );
    let cost = cost_summary(p);
    let big = format!(
        "<b>{}</b> tokens · {}",
        esc(&p.totals.tokens_human),
        esc(&cost)
    );
    let unpriced = if p.totals.unpriced_tokens > 0 {
        format!(
            "{} tokens unpriced ({:.1}%).",
            p.totals.unpriced_tokens,
            p.totals.unpriced_share * 100.0
        )
    } else {
        String::new()
    };
    let dated = if p.stats.day_accuracy < 0.999 {
        // `Math.round((1 - dayAccuracy) * 100)` — a positive value, but keep
        // the JS tie rule explicit.
        let pct = js_round((1.0 - p.stats.day_accuracy) * 100.0);
        format!(" {pct}% of tokens are dated per session rather than per request.")
    } else {
        String::new()
    };
    let footer = format!(
        "{} of {} harnesses had data \u{b7} {} upstreams \u{b7} {} model/upstream pairs \u{b7} {} projects \u{b7} {} sessions.",
        p.stats.harnesses,
        p.probed.total,
        p.stats.upstreams,
        p.stats.models,
        p.stats.projects,
        p.totals.sessions
    );
    SKELETON
        .replace("@@TITLE@@", &title)
        .replace("@@CSS@@", CSS)
        .replace("@@BIG@@", &big)
        .replace("@@CAVEAT_COST@@", &esc(&cost))
        .replace("@@UNPRICED@@", &unpriced)
        .replace("@@DATED@@", &dated)
        .replace("@@GENERATED@@", &esc(&p.generated_at))
        .replace("@@FOOTER@@", &footer)
        .replace("@@JS@@", JS)
        // A session title can itself contain a literal template marker.
        .replace("@@PAYLOAD@@", &json_script(p))
}

fn cost_summary(p: &WebPayload) -> String {
    match (p.totals.cost_usd, p.totals.cost_has_unknown) {
        (None, _) => "unpriced".into(),
        (Some(_), true) => format!("{}+ (known floor)", p.totals.cost_human),
        (Some(_), false) => p.totals.cost_human.clone(),
    }
}

/// One-line share summary (TS `htmlSummary`, html.ts:975).
pub fn html_summary(p: &WebPayload) -> String {
    [
        format!("{} tokens", p.totals.tokens_human),
        format!("{} usage cost", cost_summary(p)),
        format!("{} sessions", p.totals.sessions),
        format!("{} active days", p.stats.active_days),
        format!("{} harnesses", p.stats.harnesses),
        format!("{} upstreams", p.stats.upstreams),
    ]
    .join(" \u{b7} ")
}

/// The KB figure for the `--out` message: `(html.length / 1024).toFixed(0)`
/// in UTF-16 units, like the TS tool.
pub(crate) fn kilobytes(html: &str) -> String {
    to_fixed(utf16_len(html) as f64 / 1024.0, 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn report_distinguishes_a_known_zero_floor_from_an_unpriced_total() {
        let mut p = crate::web::payload::test_support::empty_payload();
        p.totals.cost_has_unknown = true;
        p.totals.unpriced_tokens = 50;
        p.totals.unpriced_share = 0.25;
        let html = render_html(&p);
        assert!(html.contains("Usage cost $0.00+ (known floor)"));
        assert!(html.contains("50 tokens unpriced (25.0%)."));
        p.totals.cost_usd = None;
        let html = render_html(&p);
        assert!(html.contains("Usage cost unpriced."));
    }

    #[test]
    fn esc_covers_the_four_html_characters() {
        assert_eq!(esc("a<b>&\"c\""), "a&lt;b&gt;&amp;&quot;c&quot;");
        // & first: an already-escaped entity round-trips visibly, like TS
        assert_eq!(esc("&amp;"), "&amp;amp;");
    }

    #[test]
    fn json_script_neutralizes_tag_and_terminator_sequences() {
        let mut p = crate::web::payload::test_support::empty_payload();
        p.sessions.push(crate::web::payload::WebSession {
            harness: "zcode".into(),
            title: "</script>\u{2028}x".into(),
            tokens: 1,
            cost_usd: None,
            models: vec![],
            started: None,
        });
        let json = json_script(&p);
        assert!(!json.contains("</script>"));
        assert!(!json.contains('\u{2028}'));
        assert!(json.contains("\\u003c/script\\u003e"));
        // and the escapes are transparent: a JSON parser reads the original
        // string back, exactly what JSON.parse will do in the browser
        let back: Value = serde_json::from_str(&json).expect("round trip");
        assert_eq!(back["sessions"][0]["title"], "</script>\u{2028}x");
    }

    #[test]
    fn session_titles_with_template_markers_survive_html_export() {
        let mut payload = crate::web::payload::test_support::empty_payload();
        payload.sessions.push(crate::web::payload::WebSession {
            harness: "codex".into(),
            title: "Review @@JS@@ in the template".into(),
            tokens: 1,
            cost_usd: None,
            models: vec![],
            started: None,
        });
        let html = render_html(&payload);
        let (_, script) = html
            .split_once(r#"<script id="payload" type="application/json">"#)
            .unwrap();
        let json: Value = serde_json::from_str(script.split_once("</script>").unwrap().0).unwrap();
        assert_eq!(json["sessions"][0]["title"], payload.sessions[0].title);
    }

    #[test]
    fn the_skeleton_has_no_external_references() {
        // self-contained: both scripts inline, no links, no images, no fetch
        let html = render_html(&crate::web::payload::test_support::empty_payload());
        assert!(html.starts_with("<!doctype html>\n<html lang=\"en\">"));
        assert!(html.ends_with("</body>\n</html>\n"));
        assert!(!html.contains("<link"));
        assert!(!html.contains("<img"));
        assert!(!html.contains("<iframe"));
        assert!(!html.contains("src=\"http"));
        assert!(!html.contains("href=\"http"));
        assert!(!html.contains("fetch("));
        assert!(!html.contains("@import"));
        assert!(!html.contains("url("));
        assert_eq!(html.matches("<script").count(), 2);
        assert!(html.contains(r#"<script id="payload" type="application/json">"#));
        // every script is inline: no src attribute on either
        for tag in html.match_indices("<script") {
            let rest = &html[tag.0..html[tag.0..].find('>').unwrap() + tag.0];
            assert!(!rest.contains("src="), "external script: {rest}");
        }
    }
}

//! Markdown and syntax highlighting.

use std::borrow::Cow;
use std::collections::HashSet;
use std::fmt::Write;
use std::sync::LazyLock;

use pulldown_cmark::{CodeBlockKind, CowStr, Event, Options, Parser, Tag, TagEnd, html};
use syntect::html::{ClassStyle, ClassedHTMLGenerator, css_for_theme_with_class_style};
use syntect::parsing::{SyntaxReference, SyntaxSet};
use syntect::util::LinesWithEndings;
use two_face::theme::EmbeddedThemeName;

static SYNTAXES: LazyLock<SyntaxSet> = LazyLock::new(two_face::syntax::extra_newlines);
const STYLE: ClassStyle = ClassStyle::SpacedPrefixed { prefix: "s-" };

/// Highlighting rules for the light and the dark color scheme.
pub static SYNTAX_CSS: LazyLock<String> = LazyLock::new(|| {
    let themes = two_face::theme::extra();
    let css = |t| css_for_theme_with_class_style(themes.get(t), STYLE).unwrap_or_default();
    format!(
        "{}\n@media (prefers-color-scheme: dark) {{\n{}\n}}\n",
        css(EmbeddedThemeName::InspiredGithub),
        css(EmbeddedThemeName::OneHalfDark)
    )
});

pub fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 16);
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(c),
        }
    }
    out
}

fn highlight(code: &str, syntax: &SyntaxReference) -> String {
    // Huge or minified files take forever and nobody reads them for the colors.
    if code.len() > 400_000 || code.lines().any(|l| l.len() > 2000) {
        return escape(code);
    }
    let mut g = ClassedHTMLGenerator::new_with_class_style(syntax, &SYNTAXES, STYLE);
    for line in LinesWithEndings::from(code) {
        if g.parse_html_for_line_which_includes_newline(line).is_err() {
            return escape(code);
        }
    }
    g.finalize()
}

pub fn highlight_file(code: &str, path: &str) -> String {
    let name = path.rsplit('/').next().unwrap_or(path);
    let ext = name.rsplit('.').next().unwrap_or(name);
    let syntax = SYNTAXES
        .find_syntax_by_extension(name)
        .or_else(|| SYNTAXES.find_syntax_by_extension(ext))
        .or_else(|| SYNTAXES.find_syntax_by_first_line(code));
    syntax.map_or_else(|| escape(code), |s| highlight(code, s))
}

/// Where the relative links of a document point to.
#[derive(Clone)]
pub struct Links {
    /// `/r/<repo>/-`
    pub base: String,
    /// Directory of the document inside the repository.
    pub dir: String,
    /// Query string to stay on the same branch, may be empty.
    pub query: String,
}

impl Links {
    fn rewrite(&self, url: &str, image: bool) -> Option<String> {
        let absolute = url.starts_with("//") || url.starts_with('#') || {
            let scheme = url.split(['/', '?', '#']).next().unwrap_or("");
            scheme.contains(':')
        };
        if absolute || url.is_empty() {
            return None;
        }
        let (path, anchor) = url.split_once('#').map_or((url, None), |(p, a)| (p, Some(a)));
        let path = path.split('?').next().unwrap_or(path);
        let mut parts: Vec<&str> = if path.starts_with('/') {
            vec![]
        } else {
            self.dir.split('/').filter(|p| !p.is_empty()).collect()
        };
        for p in path.split('/') {
            match p {
                "" | "." => {}
                ".." => {
                    parts.pop();
                }
                _ => parts.push(p),
            }
        }
        // Paths in documents may or may not be encoded already.
        let path = percent_encoding::percent_decode_str(&parts.join("/")).decode_utf8_lossy().into_owned();
        let kind = if image { "raw" } else { "blob" };
        let mut out = format!("{}/{kind}/{}{}", self.base, crate::views::enc(&path), self.query);
        if let Some(a) = anchor {
            let _ = write!(out, "#{a}");
        }
        Some(out)
    }
}

/// Assistants link to files by their full path. Point those to the file view.
#[derive(Clone)]
pub struct ChatLinks {
    /// Directory of the repository, ending with a slash.
    pub root: String,
    /// `/r/<repo>/-`
    pub base: String,
}

impl ChatLinks {
    fn rewrite(&self, url: &str) -> Option<String> {
        let path = url.strip_prefix("file://").unwrap_or(url);
        let path = percent_encoding::percent_decode_str(path).decode_utf8_lossy();
        let rest = match path.strip_prefix(&self.root) {
            Some(rest) => rest,
            // `src/a.rs` or `a.rs:12`, but not `https:` or `mailto:`
            None if path.starts_with(['/', '#']) || path.starts_with("..") => return None,
            None => {
                let scheme = path.split_once(':').is_some_and(|(s, rest)| {
                    !s.contains(['.', '/']) || rest.starts_with("//")
                });
                if scheme || path.is_empty() {
                    return None;
                }
                path.trim_start_matches("./")
            }
        };
        // `file.rs:12`, `file.rs:12:3` and `file.rs#L12`
        let (file, line) = rest.split_once("#L").or(rest.split_once(':')).unwrap_or((rest, ""));
        let line: String = line.chars().take_while(char::is_ascii_digit).collect();
        let anchor = if line.is_empty() { line } else { format!("#L{line}") };
        Some(format!("{}/blob/{}{anchor}", self.base, crate::views::enc(file)))
    }
}

/// Render a document of a repository to safe HTML.
pub fn document(text: &str, links: &Links) -> String {
    let links = links.clone();
    render(text, true, move |url, image| links.rewrite(url, image))
}

/// Render a chat message to safe HTML. Images are dropped, so that looking at a
/// conversation never loads anything from elsewhere.
pub fn chat(text: &str, links: Option<&ChatLinks>) -> String {
    let links = links.cloned();
    render(text, false, move |url, _| links.as_ref()?.rewrite(url))
}

fn render(
    text: &str,
    document: bool,
    rewrite: impl Fn(&str, bool) -> Option<String> + Send + Sync + 'static,
) -> String {
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_GFM
        | Options::ENABLE_YAML_STYLE_METADATA_BLOCKS;
    let mut events: Vec<Event> = vec![];
    let mut code: Option<(String, String)> = None;
    let mut heading: Option<(usize, String)> = None;
    let mut used = HashSet::new();
    for e in Parser::new_ext(text, options) {
        match e {
            Event::Start(Tag::CodeBlock(kind)) => {
                let lang = match &kind {
                    CodeBlockKind::Fenced(info) => {
                        info.split([',', ' ', '{']).next().unwrap_or("").to_string()
                    }
                    CodeBlockKind::Indented => String::new(),
                };
                code = Some((lang, String::new()));
            }
            Event::End(TagEnd::CodeBlock) => {
                let (lang, body) = code.take().unwrap_or_default();
                let body = SYNTAXES
                    .find_syntax_by_token(&lang)
                    .filter(|_| !lang.is_empty())
                    .map_or_else(|| escape(&body), |s| highlight(&body, s));
                events.push(Event::Html(format!("<pre><code>{body}</code></pre>\n").into()));
            }
            Event::Text(t) if code.is_some() => {
                if let Some((_, body)) = &mut code {
                    body.push_str(&t);
                }
            }
            Event::Start(Tag::Heading { .. }) => {
                heading = Some((events.len(), String::new()));
                events.push(e);
            }
            Event::End(TagEnd::Heading(_)) => {
                if let Some((at, title)) = heading.take()
                    && let Some(Event::Start(Tag::Heading { id, .. })) = events.get_mut(at)
                {
                    let slug = slug(&title);
                    let unique = (0..)
                        .map(|n| if n == 0 { slug.clone() } else { format!("{slug}-{n}") })
                        .find(|s| !used.contains(s))
                        .unwrap_or_default();
                    used.insert(unique.clone());
                    *id = Some(CowStr::from(unique));
                }
                events.push(e);
            }
            // Has to happen before cleaning, which takes `a.rs:12` for an unknown scheme.
            Event::Start(Tag::Link { link_type, dest_url, title, id }) if !document => {
                let dest_url = rewrite(&dest_url, false).map_or(dest_url, CowStr::from);
                events.push(Event::Start(Tag::Link { link_type, dest_url, title, id }));
            }
            // In a chat, tags are something the person typed and not markup.
            Event::Html(t) | Event::InlineHtml(t) if !document => events.push(Event::Text(t)),
            e => {
                if let (Some((_, title)), Event::Text(t) | Event::Code(t)) = (&mut heading, &e) {
                    title.push_str(t);
                }
                events.push(e);
            }
        }
    }
    let mut raw = String::new();
    html::push_html(&mut raw, events.into_iter());

    let mut cleaner = ammonia::Builder::default();
    cleaner
        .add_tags(["input", "section", "picture", "source"])
        .add_tag_attributes("input", ["type", "checked", "disabled"])
        .add_tag_attributes("p", ["align"])
        .add_tag_attributes("div", ["align"])
        .add_tag_attributes("source", ["media", "srcset"])
        .add_tag_attributes("code", ["class"])
        .add_tag_attributes("span", ["class"])
        .add_generic_attributes(["id"])
        .link_rel(Some("noopener noreferrer"))
        .attribute_filter(move |element, attribute, value| {
            let image = matches!((element, attribute), ("img", "src") | ("source", "srcset"));
            let link = document && (image || (element, attribute) == ("a", "href"));
            let new = if link { rewrite(value, image) } else { None };
            Some(new.map_or(Cow::Borrowed(value), Cow::Owned))
        });
    if !document {
        cleaner.rm_tags(["img", "picture", "source"]);
    }
    cleaner.clean(&raw).to_string()
}

/// Same rules as GitHub, so that tables of contents work.
fn slug(title: &str) -> String {
    title
        .trim()
        .to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))
        .map(|c| if c == ' ' { '-' } else { c })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn links() -> Links {
        Links { base: "/r/x/-".into(), dir: "docs".into(), query: "?ref=dev".into() }
    }

    #[test]
    fn links_are_rewritten() {
        let md = "[a](b.md#c) [r](/top.md) ![i](../img/x%20y.png) [w](https://e.org/z) [h](#h)";
        let out = document(md, &links());
        for want in [
            "\"/r/x/-/blob/docs/b.md?ref=dev#c\"",
            "\"/r/x/-/blob/top.md?ref=dev\"",
            "\"/r/x/-/raw/img/x%20y.png?ref=dev\"",
            "\"https://e.org/z\"",
            "\"#h\"",
        ] {
            assert!(out.contains(want), "{want} missing in {out}");
        }
    }

    #[test]
    fn scripts_are_removed() {
        let md = "<script>alert(1)</script><img src=x onerror=alert(1)>\n\n[x](javascript:alert(1))";
        let out = document(md, &links());
        assert!(!out.contains("alert(1)</script>") && !out.contains("onerror"), "{out}");
        assert!(!out.contains("javascript:"), "{out}");
        let chat = chat("a <b>c</b> ![i](https://e.org/i.png)", None);
        assert!(chat.contains("&lt;b&gt;") && !chat.contains("<img"), "{chat}");
    }

    #[test]
    fn chat_links_open_files() {
        let l = ChatLinks { root: "/home/me/x/".into(), base: "/r/x/-".into() };
        let out = chat("[a](/home/me/x/src/a.rs:12) [b](/home/me/other)", Some(&l));
        assert!(out.contains("\"/r/x/-/blob/src/a.rs#L12\""), "{out}");
        assert!(out.contains("\"/home/me/other\""), "{out}");
        let out = chat("[a](b.c:3) [b](./d/e.md) [c](https://e.org/x) [d](mailto:a@e.org)", Some(&l));
        for want in ["/r/x/-/blob/b.c#L3", "/r/x/-/blob/d/e.md", "https://e.org/x", "mailto:a@e.org"] {
            assert!(out.contains(&format!("\"{want}\"")), "{want} missing in {out}");
        }
    }

    #[test]
    fn code_and_headings() {
        let out = document("# Ä b!\n# Ä b!\n```rust\nfn x() {}\n```", &links());
        assert!(out.contains("id=\"ä-b\"") && out.contains("id=\"ä-b-1\""), "{out}");
        assert!(out.contains("<span class=\"s-"), "{out}");
    }
}

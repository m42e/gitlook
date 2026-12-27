//! Claude Code: `~/.claude/projects/<dir>/<session>.jsonl`

use std::path::Path;

use memchr::memmem;
use serde_json::Value;

use super::*;

pub fn list() -> Vec<Session> {
    let files: Vec<PathBuf> = children(&dir_or("CLAUDE_CONFIG_DIR", ".claude").join("projects"))
        .flat_map(|project| children(&project).collect::<Vec<_>>())
        .filter(|f| f.extension().is_some_and(|e| e == "jsonl"))
        .collect();
    crate::scan::parallel(&files, |f| cached(f, || parse(f).into_iter().collect()))
        .into_iter()
        .flatten()
        .collect()
}

fn parse(file: &Path) -> Option<Session> {
    let data = std::fs::read(file).ok()?;
    let (mut title, mut custom, mut prompt) = (None, None, None);
    let mut first: Option<Value> = None;
    for line in data.split(|b| *b == b'\n') {
        let has = |needle: &str| memmem::find(line, needle.as_bytes()).is_some();
        // Only parse the few lines that matter, these files can be large.
        let titled = has(r#""type":"ai-title""#) || has(r#""type":"custom-title""#);
        if !titled && (prompt.is_some() || !has(r#""type":"user""#)) {
            continue;
        }
        let Ok(v) = serde_json::from_slice::<Value>(line) else { continue };
        match v["type"].as_str() {
            Some("ai-title") => title = v["aiTitle"].as_str().map(String::from),
            Some("custom-title") => custom = v["customTitle"].as_str().map(String::from),
            Some("user") if v["isMeta"] != true && v["isSidechain"] != true => {
                prompt = clean_user(&text_of(&v["message"]["content"]));
                first.get_or_insert(v);
            }
            _ => {}
        }
    }
    let first = first?; // Without a prompt nothing happened in this session.
    let needle = br#""timestamp":""#;
    let last = memmem::rfind(&data, needle)
        .and_then(|i| data.get(i + needle.len()..i + needle.len() + 24))
        .map_or(0, |t| parse_time(&String::from_utf8_lossy(t)));
    let started = time_of(&first["timestamp"]);
    Some(Session {
        tool: Tool::Claude,
        id: file.file_stem()?.to_string_lossy().into(),
        title: title_from(&custom.or(title).or(prompt).unwrap_or_default()),
        cwd: first["cwd"].as_str()?.into(),
        started,
        updated: last.max(started),
        branch: first["gitBranch"].as_str().filter(|b| !b.is_empty()).map(String::from),
        remote: None,
        automated: first["entrypoint"].as_str().is_some_and(|e| e.starts_with("sdk")),
        source: file.into(),
    })
}

pub fn transcript(file: &Path) -> Option<Vec<Entry>> {
    let data = std::fs::read(file).ok()?;
    let mut t = Transcript::default();
    for v in json_lines(&data) {
        if v["isMeta"] == true || v["isSidechain"] == true {
            continue;
        }
        let kind = v["type"].as_str().unwrap_or("");
        if kind == "system" && v["subtype"] == "compact_boundary" {
            t.push(Entry::Note("Context compacted".into()));
        }
        if !matches!(kind, "user" | "assistant") || v["isCompactSummary"] == true {
            continue;
        }
        let content = &v["message"]["content"];
        if let Some(s) = content.as_str() {
            if kind == "user" { t.user(s) } else { t.assistant(s) }
        }
        for c in content.as_array().into_iter().flatten() {
            let id = |k: &str| c[k].as_str().unwrap_or("").to_string();
            match c["type"].as_str() {
                Some("text") if kind == "user" => t.user(&text_of(c)),
                Some("text") => t.assistant(&text_of(c)),
                Some("image") => t.push(Entry::Note("Image attached".into())),
                Some("tool_use") => t.call(&id("id"), &id("name"), &c["input"]),
                Some("tool_result") => t.result(&id("tool_use_id"), &text_of(&c["content"])),
                _ => {}
            }
        }
    }
    Some(t.entries)
}

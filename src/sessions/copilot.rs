//! GitHub Copilot CLI: `~/.copilot/session-state/<id>/{workspace.yaml,events.jsonl}`

use std::path::Path;

use super::*;

pub fn list() -> Vec<Session> {
    let dirs: Vec<PathBuf> =
        children(&dir_or("COPILOT_HOME", ".copilot").join("session-state")).collect();
    crate::scan::parallel(&dirs, |d| {
        let info = d.join("workspace.yaml");
        cached(&info, || parse(d, &info).into_iter().collect())
    })
    .into_iter()
    .flatten()
    .collect()
}

/// Value of a top level key. Block scalars yield their first line, which is all
/// that is needed for a title.
fn yaml(text: &str, key: &str) -> Option<String> {
    let mut lines = text.lines();
    let value = lines.find_map(|l| l.strip_prefix(key)?.strip_prefix(':'))?.trim();
    let value = if value.starts_with(['|', '>']) {
        lines.take_while(|l| l.starts_with(' ') || l.is_empty()).find(|l| !l.trim().is_empty())?
    } else if value.starts_with('"') {
        &serde_json::from_str::<String>(value).ok()?
    } else {
        value.trim_matches('\'')
    };
    Some(value.trim().to_string()).filter(|v| !v.is_empty())
}

fn parse(dir: &Path, info: &Path) -> Option<Session> {
    let source = dir.join("events.jsonl");
    if !source.is_file() {
        return None; // opened, but never used
    }
    let text = std::fs::read_to_string(info).ok()?;
    let get = |k: &str| yaml(&text, k);
    let title = get("name").or_else(|| get("summary")).unwrap_or_default();
    let time = |k: &str| get(k).map_or(0, |t| parse_time(&t));
    Some(Session {
        tool: Tool::Copilot,
        id: dir.file_name()?.to_string_lossy().into(),
        title: title_from(&title),
        cwd: get("cwd")?.into(),
        started: time("created_at"),
        updated: time("updated_at").max(time("created_at")),
        branch: get("branch"),
        remote: get("repository").map(|r| match get("host_type").as_deref() {
            Some("github") | None => format!("https://github.com/{r}"),
            _ => r,
        }),
        automated: false,
        source,
    })
}

pub fn transcript(file: &Path) -> Option<Vec<Entry>> {
    let data = std::fs::read(file).ok()?;
    let mut t = Transcript::default();
    for v in json_lines(&data) {
        let d = &v["data"];
        match v["type"].as_str().unwrap_or("") {
            "user.message" => t.user(&text_of(&d["content"])),
            "assistant.message" => {
                t.assistant(&text_of(&d["content"]));
                for c in d["toolRequests"].as_array().into_iter().flatten() {
                    let s = |k: &str| c[k].as_str().unwrap_or("");
                    t.call(s("toolCallId"), s("name"), &c["arguments"]);
                }
            }
            "tool.execution_complete" => {
                let text = text_of(&d["result"]);
                let text = if text.is_empty() { text_of(&d["error"]["message"]) } else { text };
                t.result(d["toolCallId"].as_str().unwrap_or(""), &text);
            }
            "session.compaction_complete" => t.push(Entry::Note("Context compacted".into())),
            _ => {}
        }
    }
    Some(t.entries)
}

#[cfg(test)]
mod tests {
    use super::yaml;

    #[test]
    fn yaml_values() {
        let y = "id: 1\nname: |-\n\n  First: line\n  second\nsummary: \"a \\\"b\\\"\"\ncwd: /x y\nempty:\n";
        assert_eq!(yaml(y, "name").unwrap(), "First: line");
        assert_eq!(yaml(y, "summary").unwrap(), "a \"b\"");
        assert_eq!(yaml(y, "cwd").unwrap(), "/x y");
        assert_eq!(yaml(y, "empty"), None);
    }
}

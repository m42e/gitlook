# gitlook

A small web server to browse a folder full of git repositories on your own machine:
what happened where recently, files, READMEs, history, uncommitted changes, and the
AI coding assistant sessions that belong to each repository.

```sh
cargo install --path .
cd ~/git && gitlook
```

Then open <http://127.0.0.1:4780>. `gitlook --help` lists the options. The `git`
command has to be installed.

## Sessions

Sessions are matched to repositories by the directory they ran in, including linked
worktrees. If that directory is gone, the git remote is used when it was recorded.

| Assistant        | Read from                                                      |
| ---------------- | -------------------------------------------------------------- |
| Claude Code      | `~/.claude/projects`                                           |
| Codex            | `~/.codex/state_*.sqlite` and the session files it refers to   |
| Copilot CLI      | `~/.copilot/session-state`                                     |
| VS Code Chat     | `workspaceStorage` of VS Code, Insiders and VSCodium           |
| OpenCode         | `~/.local/share/opencode/opencode.db`                          |
| Antigravity CLI  | `~/.gemini/antigravity-cli`                                    |

None of these formats are documented, so an update of an assistant can break its
reader. The others keep working. Each one is a small file in `src/sessions`.

## Good to know

- Everything is read-only. Nothing is written to repositories or session files.
- It only listens on `127.0.0.1`. With `--host` others can connect too, there is no
  login. Sessions stay hidden then, unless you add `--expose-sessions`.
- Files are shown as they are on disk. Pick a branch or tag to see that version.
  Ignored files such as `.env` are neither listed nor served.
- Repositories are searched up to 4 levels deep (`--depth`). Hidden folders,
  `node_modules`, `target` and the like are skipped.
- Images in READMEs may be loaded from the internet, images in sessions never are.

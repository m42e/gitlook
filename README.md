# gitlook

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="./docs/overview-dark.png">
  <img alt="gitlook showing the recent commits, uncommitted changes and assistant sessions of several repositories" src="./docs/overview-light.png">
</picture>

A small web server to browse a folder full of git repositories on your own machine:
what happened where recently, files, READMEs, history, uncommitted changes, and the
AI coding assistant sessions that belong to each repository.

```sh
cd ~/git && gitlook
```

Then open <http://127.0.0.1:4780>. `gitlook --help` lists the options. The `git`
command has to be installed.

## Install

Linux and macOS, to `~/.local/bin`:

```sh
curl -fsSL https://raw.githubusercontent.com/m42e/gitlook/main/install.sh | sh
```

Windows, in PowerShell:

```powershell
irm https://raw.githubusercontent.com/m42e/gitlook/main/install.ps1 | iex
```

Both take a version and a directory from the environment variables `GITLOOK_VERSION`
and `GITLOOK_INSTALL_DIR`. There are programs for x64 and ARM on the
[releases page](https://github.com/m42e/gitlook/releases) as well. To build it
yourself, run `cargo install --path .`.

`gitlook self-update` replaces the program with the latest release.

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

## Releasing

Set the version in `Cargo.toml`, build once to update `Cargo.lock`, commit, then:

```sh
git tag v0.1.0 && git push origin main v0.1.0
```

The [workflow](.github/workflows/build.yml) builds and tests on all platforms and
publishes the release if everything passed.

## License

[MIT](LICENSE)

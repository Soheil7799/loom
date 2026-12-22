<h1><picture><source media="(prefers-color-scheme: dark)" srcset="data/logo/wordmark-dark.svg"><img alt="loom" src="data/logo/wordmark-light.svg" height="96"></picture></h1>

A light, keyboard-first home for coding agents, written in Rust with GPUI (Zed's UI framework,
through [libnevis](https://github.com/Soheil7799/libnevis)). Website: [loom.shirvani.dev](https://loom.shirvani.dev).

Each agent is a Claude Code session, driven by loom and shown as a chat, not a terminal.
Agents are grouped by project, and a project may hold several git repos.

![An agent's chat, with the Running list and projects in the sidebar](docs/chat.png)

| | |
|---|---|
| ![Home: the day's todos and schedule, plan usage, who is on what](docs/overview.png) | ![Claude asking a question, answered from the keyboard, with a file open beside it](docs/question.png) |

## Features

| | |
|---|---|
| **Many agents at once** | Each with a status: working, needs you, done, idle, resting. An idle one rests after a while to save memory and wakes when you open it. A cup keeps one awake. |
| **A real chat** | Markdown, code, tool cards, subagents, pictures. Queue messages while Claude works, or steer the running turn (Ctrl+Enter). Questions and permissions are answered from the keyboard. |
| **Home** | A deck of widgets: what needs you first, then agents, jobs, today's schedule, plan limits, tokens, repos, who edits what. Drag, resize, hide and add them; your own commands can be widgets. |
| **Review** | The agent's changes as a diff: comment on a line, revert a hunk, stage, commit. |
| **Worktrees** | An agent can start in a worktree of its own, merged back or removed from its menu. Files named in `.worktreeinclude` come along. |
| **Jobs** | Commands Claude runs for a long time (dev servers, tests, builds) are named jobs in a tray. `!command` in the chat runs one and hands its output to Claude. |
| **Files** | A project tree, an editor, pictures, a git graph, drag and drop. |
| **A board per project** | Cards for what is left to do, kept as Markdown in the project. A card can be given to an agent, or tried by several at once. |
| **A browser for agents** | One per project, with its own profile, shown in the window. Point at an element and send it to the agent. |
| **Finding things** | Past conversations as you type, files by name, and code and notes by meaning (with Ollama, on your machine). |
| **Schedules** | A prompt at a time or on a repeat ("weekdays 9:30", "every 2h"). |
| **Recipes, side questions, suggestions** | Prompts of several steps; a question asked beside the conversation (Ctrl+;); Claude Code's guess at your next message, taken with Tab. |
| **Usage** | Your plan's limits and past use, and a brake that holds agents near a limit you set. |
| **A terminal** | One key away (Ctrl+\`). |
| **It keeps running** | Agents live in loomd, a background service. Closing the window stops it, or leaves them working (Settings → General). |
| **Themes** | Nocturne, Klein, Kingfisher, Emerald and Peony, dark, light or as the desktop is, and your own in `~/.config/loom/themes/`. Persian and right-to-left text work. |

Add-ons, each off until you switch it on, on its own page in Settings:

- **Notes.** Keeps what you tell your agents in a vault of notes, by topic. Scribe, a small
  model (Haiku unless you pick another), files what you said under the right topic, and asks
  first where a topic says so. The Notes view shows the vault, its history and a chat about your
  notes. The vault opens in Obsidian too.
- **Telegram.** Your agents in a Telegram bot of your own: it relays their replies and takes
  your messages, voice, photos and answers. It talks only to the one account you link.
- **Remote.** Your agents on your other computers, over [iroh](https://iroh.computer):
  end-to-end encrypted, no account anywhere. A device pairs by a code in Settings and is added
  only once you confirm it there. On the same network devices connect directly; otherwise
  through a relay that passes only encrypted traffic (n0's public ones, or your own).
- **Speech to text.** Talk instead of typing (Ctrl+Shift+Space): on this computer, with a small
  [tinyasr](https://github.com/dkaraush/tinyasr) model for your languages (73 of them, 30 to
  40 MB each), the words appearing as you speak; or through an OpenAI-style service you set.

## Agents know about loom

Agents get loom's own MCP server (`loom mcp`). Through it they run long commands as jobs in
the tray, wait on them, read their output, and open files for you. The `loom` skill tells
Claude Code when to use these tools.

loom has its own Claude folder, `~/.config/loom/claude`: skills, agents, commands and hooks
that only loom's agents load (`claude` in a terminal doesn't). Settings → Claude lists them,
switches them on and off, and opens them in loom's editor.

## Install

loom runs on Linux, on Wayland or X11.

| Needed | For | Arch | Ubuntu 24.04, Debian 13 |
|---|---|---|---|
| [Claude Code](https://code.claude.com/docs), logged in | the agents; loom uses your login | | |
| A Vulkan driver | drawing the window | `vulkan-icd-loader` and your GPU's (`vulkan-radeon`, `vulkan-intel`, `nvidia-utils`) | `mesa-vulkan-drivers` |
| fontconfig, xkbcommon | text and keys | `fontconfig libxkbcommon` | `libfontconfig1 libxkbcommon0 libxkbcommon-x11-0` |
| git | changes, review, worktrees, notes | `git` | `git` |
| A desktop portal | choosing a folder or a file | `xdg-desktop-portal` and your desktop's backend | the same |
| `notify-send` | desktop notices | `libnotify` | `libnotify-bin` |

| Optional | For |
|---|---|
| Chromium or a browser built on it, Node's `npx` | the agents' browser |
| `Xvfb` | that browser with a screen of its own, without a window on yours |
| [Ollama](https://ollama.com) | finding code and notes by meaning |
| `pw-record` (PipeWire) or `arecord` (ALSA) | dictation |
| `ffmpeg` | voice messages in Telegram |

### From a release

Download `loom-<version>-x86_64-linux.tar.gz` from
[Releases](https://github.com/Soheil7799/loom/releases), unpack it and run `./install.sh` in
it. It is built on Ubuntu 24.04, so it runs there and on anything newer (Debian 13, Fedora 40,
Arch…).

### From source

You need Rust 1.100 or newer, a C compiler, `pkg-config`, Zig 0.17 (it builds the terminal's
engine, Ghostty's libghostty-vt; Arch: `pacman -S zig`, elsewhere `ci/install-zig.sh`), and on
Ubuntu or Debian these headers:

```sh
sudo apt install build-essential pkg-config libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev \
  libx11-xcb-dev libxcb1-dev libfontconfig-dev libfreetype-dev
```

Then run `./install.sh` in a checkout. It builds loom first, with six jobs (`JOBS=` sets another
number). The first build also downloads libghostty-vt's source, checked against its pinned sha256.

### What it installs

`loom`, `loomd` and `loom-remote` into `~/.local/bin`, with a desktop entry and an icon, and
loomd's systemd user service (installed, not enabled: the window starts loomd itself; see
[docs/loomd.md](https://github.com/Soheil7799/loom/blob/main/docs/loomd.md)).

### Upgrade

Install the new version over the old one, the same way. An open window then offers to restart.
Your settings and conversations stay. `CHANGELOG.md` says what changed.

### Uninstall

Close loom, then:

```sh
systemctl --user disable --now loomd 2>/dev/null
rm -f ~/.local/bin/{loom,loomd,loom-remote} ~/.config/systemd/user/loomd.service
rm -f ~/.local/share/applications/dev.shirvani.Loom.desktop
rm -f ~/.local/share/icons/hicolor/*/apps/dev.shirvani.Loom*
```

loom's own data is in four folders: `~/.config/loom` (settings, and loom's own Claude skills),
`~/.local/state/loom` (open agents, schedules, logs, the agents' browser logins),
`~/.local/share/loom` (speech models) and `~/.cache/loom`. Your conversations are Claude Code's, in `~/.claude`, and
your notes are in the vault folder you chose; removing loom touches neither.

### If something is wrong

- **No window appears.** Run `loom` in a terminal. A message about Vulkan means the driver is
  missing: see the table above, and check with `vulkaninfo --summary`.
- **"loom's background service" can't be reached.** Its output is in `~/.local/state/loom/loomd.log`.
- **Agents don't answer.** Run `claude` in a terminal: it has to be installed and logged in.
- **No desktop notices.** Try `notify-send test`.
- **Choosing a folder does nothing.** Install `xdg-desktop-portal` and your desktop's backend for it.

## Use

Start loom from your app launcher or with `loom`. Open a project folder with Ctrl+Shift+N,
then start an agent in it with Ctrl+N.

| Keys | |
|---|---|
| Ctrl+Shift+P | Show Command Palette |
| Ctrl+/ | All the keyboard shortcuts |
| Ctrl+N | New agent, or resume a past conversation |
| Ctrl+K | Go to an agent |
| Ctrl+1…9 | An agent by its place |
| Ctrl+Tab | Next agent |
| Ctrl+E / Ctrl+P | Files panel / find a file |
| Ctrl+J | Run a command in the tray |
| Ctrl+\` | Scratch terminal |
| Ctrl+, | Settings |

Ctrl+B followed by a letter works as in herdr (V split, J/K next/previous, C new agent…).

`loom capture "text"` in a terminal keeps a thought while loom runs: in the notes vault's
Inbox.md when Notes are on, else (or with `--project <folder>`) as a card on the board of the
project you are in.

### Global launcher

`loom launcher` opens a small palette over whatever is in front, even with loom's window
hidden: capture a note, start an agent, go to one, find code by meaning, or open loom. loom
can't take a global key itself on Wayland, so bind `loom launcher` to a key in your desktop's
keyboard settings (Super+Space below; pick any free key):

- GNOME: Settings → Keyboard → View and Customize Shortcuts → Custom Shortcuts, command
  `loom launcher`
- KDE Plasma: System Settings → Keyboard → Shortcuts → Add New → Command or Script,
  command `loom launcher`
- Hyprland: `bind = SUPER, Space, exec, loom launcher`
- Sway: `bindsym $mod+space exec loom launcher`
- niri: `Mod+Space { spawn "loom" "launcher"; }` in `binds { }`

Esc or the same key again closes it. With no loom running, it starts loom first. A note it
closes on before you press Enter is kept as a draft: the next time, "Finish the note" brings
it back. Where a note went (the vault's Inbox.md, or the card on a board) shows in loom's
window.

Settings are kept in `~/.config/loom`.

## Privacy

loom has no telemetry, no account and no update check. This is what leaves your machine, and when:

| What | Where | When |
|---|---|---|
| Your conversations | Anthropic, through Claude Code | always; Scribe and the suggestions use your plan too. Claude Code has telemetry of its own, which Settings can turn off for loom's agents |
| Replies, questions and your answers | Telegram | with the Telegram add-on on |
| The same, end-to-end encrypted | your paired devices, through a relay when they aren't on your network | with Remote on |
| Your recorded voice | the service you set | with speech to text through a service; on this computer, nothing |
| Pieces of your code and notes | the Ollama address you set, by default this machine | with meaning search on |
| A download | Hugging Face | when you pick a speech model |
| A download | npm | when an agent uses its browser through `npx` |
| Web pages | the sites themselves | when an agent uses its browser |

Who may do what on your machine, and what loom does not protect against, is in
[docs/trust.md](https://github.com/Soheil7799/loom/blob/main/docs/trust.md). To report a security
hole: [SECURITY.md](https://github.com/Soheil7799/loom/blob/main/SECURITY.md).

## Syncing your notes

loom doesn't sync the vault itself: use what you already use for files. Obsidian Sync, or
Syncthing, or the Remotely Save plugin with S3 or WebDAV, keep it on your phone too (in
Obsidian). loom sees what a sync changes: an open note reloads, or tells you it changed under
your edits; the conflict copies a sync leaves are listed under Sync conflicts in the Notes
view to settle, and Scribe leaves them alone.

## Contributing

Bug reports are welcome. For a change, please open an issue before you write it, so no work is
wasted. `./ci-check.sh` runs what the release runs: the build, the tests, clippy and cargo-deny,
in a container. What you send in is under loom's licence.

## License

GPL-3.0-or-later (`LICENSE`). Releases up to 0.8.2 were MIT.

Third-party code: the window builds on [libnevis](https://github.com/Soheil7799/libnevis),
which carries Zed's GPUI crates (Apache-2.0) with the patches listed in its `vendor/PATCHES.md`.
The licences of what is built into `loom` are in `data/licenses/`.

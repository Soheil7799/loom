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

- **loomd runs them.** Agents, jobs and bridges live in loomd, loom's core with no window;
  the window is its client and starts it when needed. Closing the window stops loomd, or
  leaves your agents working (Settings → General).
- **Agents first.** Many at once, each with a status (working, needs you, done, idle).
  Idle agents are suspended to save memory and wake when you open them.
- **A sidebar of projects**, with an Open list above them (every live agent, the calm ones dimmed; suspended ones are not in it). Agents can be dragged into any
  order, and a cup keeps one awake. Ctrl+Tab can cycle through the running agents only.
- **A calm home** in a fixed order: what waits on you, what finished while you were away, what runs, today's todos and scheduled prompts, the plan's usage, and who is editing what. Space on a sidebar row peeks at an agent's last reply and answers it in place.
- **A real chat.** Markdown and code blocks, tool cards, subagents, and pasted images.
  Queue messages while Claude works, or steer the running turn with Ctrl+Enter.
  Claude's questions and permission requests are answered from the keyboard.
- **Suggestions.** loom guesses your next message, and Tab fills it in.
- **A job tray.** Commands Claude runs for a long time (dev servers, tests, builds) appear
  there as named jobs. `!command` typed in the chat runs a command (in the agent's scope and
  sandbox) and hands its output to Claude.
- **Files.** A project tree and an editor, with images shown, a git graph, and drag and drop.
- **A scratch terminal**, one key away (Ctrl+\`).
- **Schedules.** Run a prompt at a time or on a repeat ("weekdays 9:30", "every 2h").
- **Add-ons**, each off until you switch it on on its own page in Settings:
  - **Notes.** Keeps what you tell your agents in a vault of notes, by topic. Scribe, a small
    model (Haiku unless you pick another), reads what you said, files it under the right
    topic and asks first where a topic says so. It learns from your answers and from why you
    turned a change down, and a topic can be described in plain words for it to draft. The
    Notes view shows the vault, its history and a chat about your notes. The vault opens in
    Obsidian too.
  - **Telegram.** Your agents in a Telegram bot of your own: it relays their replies and takes
    your messages, voice, photos and answers. It talks only to the one account you link, and
    runs as a process of its own (a [bridge](docs/bridges.md)).
  - **Remote.** Your agents on your other devices, over [iroh](https://iroh.computer):
    end-to-end encrypted, no account anywhere. A device pairs by scanning a QR code in
    Settings, and is added only once you confirm it there. On the same network devices connect
    directly; otherwise through a relay that passes only encrypted traffic (n0's public ones,
    or your own). For now the device is `loom-remote` on another computer; a phone app comes
    later.
  - **Speech to text.** Talk instead of typing (Ctrl+Shift+Space): on this computer, with a
    ~30 MB [tinyasr](https://github.com/dkaraush/tinyasr) model for your languages (75 of
    them), the words appearing as you speak; or through any OpenAI-style transcription
    endpoint you set: Groq, OpenAI, or a local Whisper server.
- **Themes**: loom's own (Nocturne, Klein, Kingfisher, Emerald, Peony), dark or light, or
  following the desktop's. Persian and right-to-left text work.

## Agents know about loom

Agents get loom's own MCP server (`loom mcp`). Through it they run long commands as jobs in
the tray, wait on them, read their output, and open files for you. The `loom` skill tells
Claude Code when to use these tools.

loom has its own Claude folder, `~/.config/loom/claude`: skills, agents, commands and hooks
that only loom's agents load (`claude` in a terminal doesn't). Settings → Claude lists them,
switches them on and off, and opens them in loom's editor.

## Install

loom runs on Linux and needs:

- A Wayland or X11 desktop with a Vulkan driver (Mesa's on most machines), fontconfig and
  xkbcommon
- Claude Code, logged in (loom uses your login)
- git, for the Notes add-on

On Arch: `pacman -S vulkan-icd-loader fontconfig libxkbcommon git` (and your GPU's Vulkan
driver, such as `vulkan-radeon` or `vulkan-intel`). On Ubuntu 24.04 or Debian 13:
`apt install mesa-vulkan-drivers libfontconfig1 libxkbcommon0 libxkbcommon-x11-0 git`.

### From a release

Download `loom-<version>-x86_64-linux.tar.gz` from
[Releases](https://github.com/Soheil7799/loom/releases), unpack it and run `./install.sh` in
it. It is built on Ubuntu 24.04, so it runs there and on anything newer (Debian 13, Fedora 40,
Arch…).

### From source

With Rust and Zig 0.17 installed (Zig builds the terminal's engine, Ghostty's libghostty-vt;
Arch: `pacman -S zig`, elsewhere `ci/install-zig.sh`), run `./install.sh` in a checkout; it
builds loom first (with six jobs; set `JOBS=` for a different number). The first build also
downloads libghostty-vt's source, checked against its pinned sha256.

### What it installs

`loom`, `loomd` and `loom-remote` into `~/.local/bin`, with a desktop entry and an icon, and
loomd's systemd user service (installed, not enabled: the window starts loomd itself; see
`docs/loomd.md`).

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

## Syncing your notes

loom doesn't sync the vault itself: use what you already use for files. Obsidian Sync, or
Syncthing, or the Remotely Save plugin with S3 or WebDAV, keep it on your phone too (in
Obsidian). loom sees what a sync changes: an open note reloads, or tells you it changed under
your edits; the conflict copies a sync leaves are listed under Sync conflicts in the Notes
view to settle, and Scribe leaves them alone.

## License

GPL-3.0-or-later (`LICENSE`). Releases up to 0.8.2 were MIT.

Third-party code: the window builds on [libnevis](https://github.com/Soheil7799/libnevis),
which carries Zed's GPUI crates (Apache-2.0) with the patches listed in its `vendor/PATCHES.md`.
The licences of what is built into `loom` are in `data/licenses/`.

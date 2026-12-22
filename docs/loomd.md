# loomd: loom with no window

`loomd` is loom's core as its own program: the agents (restored as loom left them), their
jobs, the bridges (Telegram, your paired devices) and the core API, with nothing drawn. Every
face of loom is a client of it: loom's window, the phone, the Telegram bot, `loom api` in a terminal.

```mermaid
flowchart LR
    window["loom<br>the window (app, ui)"]
    cli["loom api<br>a terminal"]
    subgraph loomd["loomd (daemon, core)"]
        api["core API<br>(proto)"] --- agents["agents, jobs, notes,<br>schedules, settings"]
    end
    claude["claude<br>one process an agent"]
    mcp["loom mcp<br>an agent's loom tools"]
    telegram["loom bridge telegram"]
    remote["loom-remote (remote, link)"]
    window <-->|socket| api
    cli <-->|socket| api
    agents <-->|stream-json| claude
    claude --> mcp
    mcp -->|socket| api
    api <-->|handed connection| telegram
    api <-->|handed connection| remote
    telegram <--> bot["Telegram"]
    remote <-->|"iroh, encrypted"| device["a paired device"]
```

Seven crates make three programs. `core` holds everything that isn't drawn; `daemon` wraps it as
`loomd`. `app` is the window, on the controls of `ui`. `proto` is what they say to each other,
with the parsing of Markdown, diffs and shortcuts. `remote` is the bridge for paired devices, and
`link` the part of it a device uses.

loom's window starts it (the `loomd` installed beside `loom`) when none runs, and stops it
when it closes, unless Settings → General keeps agents working. Its footer says loomd's
state; an older or newer loomd is restarted from there as the window's version. The
window runs no core of its own: without loomd it has nothing to show.

```sh
loomd                        # until SIGTERM or Ctrl+C
LOOM_APP_ID=… loomd          # another instance's agents and settings, as with loom
```

- **One core per app id.** loomd doesn't start while another core of its app id runs (it
  exits with 3, which its service isn't restarted for): two cores on the same agents would
  fight over them.
- **Stopping** (SIGTERM, Ctrl+C) saves the workspace and stops the agents and their jobs, as
  closing the window does.
- **What the window would show, a UI shows** (`docs/api.md`):
  - files an agent wants you to see or fill in (`loom_open`, `loom_edit`) and its
    `loom_notify` are the `asks` resource: `ask_done` (filled in, or seen), `ask_open` (opens
    the file in your editor here); each also comes as a desktop notification (`notify-send`);
  - the Notes chat: `notes_open` (a new chat, or a past one from `notes_chats`) gives the
    chat's agent, whose conversation is `conversation/<agent>`; `notes_close`;
  - Scribe works as in the window: it reads conversations after their turns, and its
    questions and proposals are the `scribe` resource;
  - schedules: `schedules`, `schedule_new`, `schedule_act`; an agent's mode: `set_mode`;
    its title: `rename`;
  - conversations: an agent's history is readable while it rests; closed ones (`closed`,
    `reopen`), Claude Code's past ones (`past_conversations`, `search_conversations`, `resume`);
  - the bridges' states (`bridges`), pairing a device (`pairing`, `pair_confirm`: the
    window's rights).
- Pictures sent from a bridge: PNG, JPEG, WebP or GIF (made PNG).
- **After upgrading loom, restart loomd** (it restarts the agents' loom tools with it): meaning
  search's vectors file is now compacted now and then, and a process from an older build
  would read the rewritten file wrong.
- Agents' loom tools and the bridges run as the `loom` program installed beside loomd.
- **Who may do what** is as with the window (`docs/trust.md`): loom's window has the
  window's rights (answering agents' questions above all), `loom api` in a terminal the
  CLI's, and the bridges act as themselves.

Opening loom's window starts loomd if none runs: as a transient systemd user service
(`loomd-<app id>`, started again if it crashes; its output in loom's state folder,
`loomd.log`), or as a plain process where there is no systemd.

To have it from login on, rather than with the window, as a systemd user service (then turn
on Settings → General → Keep agents working when the window closes):

```sh
cp data/loomd.service ~/.config/systemd/user/
systemctl --user enable --now loomd       # its output: journalctl --user -u loomd
```

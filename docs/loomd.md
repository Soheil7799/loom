# loomd: loom with no window

`loomd` is loom's core as its own program: the agents (restored as loom left them), their
jobs, the bridges (Telegram, your paired devices) and the core API, with nothing drawn. Every
face of loom is a client of it: loom's window, a web page (`loom api web --open`), the
phone, the Telegram bot, `loom api` in a terminal.

loom's window starts it (the `loomd` installed beside `loom`) when none runs, and stops it
when it closes, unless Settings → General keeps agents working. Its footer says loomd's
state; an older or newer loomd is restarted from there as the window's version. The
window runs no core of its own: without loomd it has nothing to show.

```sh
loomd                        # until SIGTERM or Ctrl+C
loomd --web                  # and a link to the web page, as loom's window would open it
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
    window's rights, so from `loomd --web`'s page).
- Pictures sent from a bridge: PNG, JPEG, WebP or GIF (made PNG).
- Agents' loom tools and the bridges run as the `loom` program installed beside loomd.
- **Who may do what** is as with the window (`docs/trust.md`). With no window, the window's
  rights (answering agents' questions above all) come only through `loomd --web`: it prints
  one link, on its own stderr, to whoever started it; that page is then as the window.
  `loom api web` gives a page the CLI's rights. The bridges act as themselves. Started from a
  systemd unit, loomd's stderr goes to the journal, which your agents can read too: use
  `--web` from a terminal.

The web page is a small one built in, listing the agents; a built UI in `LOOM_WEB_UI` or
`<data dir>/loom/web` (its `index.html` and what it loads) is served instead.

Opening loom's window starts loomd if none runs: as a transient systemd user service
(`loomd-<app id>`, started again if it crashes; its output in loom's state folder,
`loomd.log`), or as a plain process where there is no systemd.

To have it from login on, rather than with the window, as a systemd user service (then turn
on Settings → General → Keep agents working when the window closes):

```sh
cp data/loomd.service ~/.config/systemd/user/
systemctl --user enable --now loomd       # its output: journalctl --user -u loomd
```

(`--web` doesn't belong there: the journal is readable by your agents too. Run
`loom api web --open` for a page, with the CLI's rights.)

# Bridges

Providers are what loom drives (Claude Code under each agent). Bridges are how something
outside loom reaches it: the Telegram bot, the remote bridge (your other devices), perhaps
another chat later.

Each bridge is a process of its own, `loom bridge <name>`. loom starts it while the settings
switch it on, starts it again if it dies (after 2 s, then longer, up to a minute), and stops it
when switched off. When loom closes, the bridge's stdin closes and the bridge ends.

## The interface

Every bridge is one implementation of the `Bridge` trait (`core/src/bridges/mod.rs`), listed
in `bridges::ALL`. loom's core knows a bridge only through it: the host starts, restarts and
stops it, the API serves it and Settings shows it, the same way for each.

Every bridge is off by default: `settings` is none until the user switches it on in loom's
Settings, and loom's settings are all a bridge is configured from (never env vars). A test
holds every bridge in `ALL` to that.

| Method | What loom does with it |
|---|---|
| `name` | `loom bridge <name>`, its API principal, its events' resource `bridge/<name>`, its item's `id` in the API's `bridges` |
| `title` | its name in messages to the user ("The Telegram bridge stopped…") |
| `prepare(settings)` | called on every change of loom's settings, first (the remote bridge makes its key here) |
| `settings(settings)` | what it is started with (the `settings` of the stdin line below), from loom's settings only; none (as for the default settings): it is off and stays stopped |
| `off_state(settings)` | its state in Settings while off: `{"state": "off"}`, or `failed` with `why` |
| `restarts_on` | the settings keys whose change starts it again; any other change is a `settings` event |
| `reads_notes` | whether it may reach the Notes chat and the vault (`notes*`, `note_read`, Notes chats' events); false by default |
| `runs_in_loom` | whether `loom bridge <name>` runs it on loom's own async loop; false: `run` execs a program of its own (the remote bridge) |
| `run(main_loop)` | the process `loom bridge <name>` is: runs in loom on the tokio loop `main_loop` turns, or execs a program of its own |

While it runs, its state in Settings is what it last said (`state`, or the API's
`bridge_state`); loom says `connecting` as it starts and `failed` with `why` when it stops
unasked. The window reads each state as an item of the API's `bridges` (a `ticket` or a
Telegram link `code` in a state goes to the window-only `pairing` resource instead). What a bridge may ask of loom is the
protocol below, the same for every bridge: a new bridge implements the trait, is added to
`ALL`, and adds its settings to loom's settings and its section to the Settings page (which
still finds each bridge's item by its name). Starting, stopping, its state and the protocol
need nothing more. Pairing is the remote bridge's own, not the interface's: the API's
`pairing` and `pair_confirm` serve it alone (see below).

## Starting

loom writes one line on the bridge's stdin:

```json
{"app": "dev.shirvani.Loom", "api_fd": 3, "settings": {…}}
```

- `api_fd`: the file descriptor the bridge's connection to loom's core API is on, already
  made by loom (one end of a socket pair). Who is on that connection loom fixed: this
  bridge, with a bridge's rights (no "Allow for this session", no `!` commands; Telegram
  reads no notes). There is no socket to connect to and no secret: nothing else can act as the
  bridge, so an agent can't answer its own permission requests through it.
- `settings`: this bridge's own settings, its token or key included. They come on this line
  only (the API never carries secrets); a bridge whose settings change is told (`settings`
  event) or started again.

The Telegram bot uses the API itself: `bridges::link` makes the requests and events below
from the API's `agents` and each agent's conversation (a question's `serial` is its entry's
number) and acts by the API's commands. The remote bridge passes its phone's requests on
as they are, through the API's `bridge` command.

## Requests

On the API connection (after `initialize`), the command `bridge`:

```json
{"jsonrpc": "2.0", "id": "r1", "method": "bridge", "params": {"method": "agents", "params": {}}}
```

Its result: `{"ok": …}` or `{"error": "…"}`. The events: follow the resource `bridge/<name>` (`subscribe`);
each event is an item added to it (`upsert`, its `event` field) and taken away at once, so a
snapshot is always empty.

| Method | Params | Answer |
|---|---|---|
| `hello` | | `{settings, agents}`: this bridge's settings and every agent |
| `agents` | | the agents, in the sidebar's order |
| `your_move` | | what agents ask the user to do, not yet done, oldest first: the API's `your_move` items as written (`{id, agent, text, eta, copy, at, done}`, `done` always false), as replies are |
| `send` | `agent`, `text`, `images` (base64, any format) | the agent; `!` commands are refused |
| `save` | `agent`, `name`, `data` (base64) | where it was saved (`<agent folder>/<bridge>-files/`; a Notes chat's: `.loom/files/` in the vault, from its root, until a note links it) |
| `answer` | `agent`, `serial`, `option` | `{answered, agent}`; "allow for this session" is refused |
| `form` | `agent`, `serial`, `do`: `pick` (`field`, `option`), `write` (`text`), `send`, `skip` | `{done, problem, agent}` |
| `stop` | `agent` | the agent |
| `last_reply` | `agent` | its last reply (Markdown), or null |
| `history` | `agent`, `epoch`, `after` | its whole conversation, or what changed since (below) |
| `files` | `agent` | the files it created or changed, newest first: `{path, name, created, exists, size}` |
| `file` | `agent`, `path` | one of those, read-only: `{text, size, truncated}` (up to 512 KiB), or `{binary, size}` |
| `notes` | | the remote bridge only: loom's Notes chat, `{vault, chats: [{session, title, updated, ago, day, mark}], current}`; `vault` null when Notes is off; the list is read again each time (ask again for the newest) |
| `notes_open` | `session` (none: a new chat) | the remote bridge only: that chat open, as if picked in loom; its agent (then `send`, `history`, `answer`… as any agent) |
| `notes_list` | `folder` (`""`: the vault's root) | the remote bridge only: `{vault, folder, entries}`, each `{name, path, kind}` (`folder` with `count`; `note` with `title`, `size`, `modified`; `file` with `size`, `modified`), folders first, then by name |
| `note_read` | `path` | the remote bridge only: `{path, title, text, size, modified, truncated, tags, links: [{target, path}], backlinks: [{path, title}]}`; another file `{path, text, size, modified, truncated}`, or `{path, size, modified, binary}` |
| `notes_search` | `query`, `limit` (30, at most 100) | the remote bridge only: `{results: [{path, title, folder, snippet, modified}]}`, notes with every word, names first, then the newest |
| `usage` | `agent` (optional) | `{account, agent}`: the account's limits `{plan, windows: [{kind, utilization, resetsAt, seenAt}]}` (shared by every agent; `utilization` 0.33 is 33%, `resetsAt` and `seenAt` Unix seconds; Claude Code reports one window at a time, the one closest to its limit, so each kind is as last reported, `seenAt`, until it resets), and that agent's `{used, size, cost}`; null until known |
| `transcribe` | `audio` (base64), `name`, `mime`, `agent` (optional) | the text, with loom's speech-to-text settings (the agent's project's words as a hint) |
| `state` | the bridge's own status | shown in Settings |

An agent is `{id, seq, title, project, status, unseen, busy, questions, notes}` (`notes`: a
Notes chat's agent, project "Notes"; its events go to the remote bridge only). `seq` grows with each
view loom makes: keep the newest. A question is `{serial, title, detail, options, fields,
is_form, writable, summary, blank}`.

### `history`

An agent's conversation as entries, in order:

| `kind` | Fields |
|---|---|
| `user` | `text`, `pictures` (how many came with it) |
| `agent`, `thought` | `text` (Markdown) |
| `tool` | `id`, `title`, `tool` (read, edit, execute…), `status`, `parent` (the task it ran under), `output` (its last 4,000 characters), `exit` |
| `notice` | `text`, `class` (`dim`, `error`…) |
| `turn` | `seconds` the turn took |

The answer is `{epoch, rev, reset, loading, entries}`, each entry with its place `i`. Entries
change as they stream in: send back the `epoch` and `rev` of the last answer as `epoch` and
`after` to get only the entries changed since (empty and 0 the first time). `reset`: drop what
you kept, `entries` are all of it (a new conversation, the agent read back again, or loom
restarted). `loading`: it is being read back (an agent loom restored but no one opened yet is
started by asking); ask again on its next event. Subagents' own conversations are not in it.

### The notes vault

`notes_list`, `note_read` and `notes_search` read the vault Notes uses; with Notes off they
answer "Notes is off in loom (Settings → Add-ons → Notes)." Nothing is ever written. Paths are
the vault's, with `/`. Anything leading out of the vault (`..`, an absolute path, a link pointing
out) answers "That is not in the vault."; a hidden part (`.obsidian`, `.loom`, `.git`…) is never
listed or read. Text stops at 512 KiB (`truncated`). A note's `links` are its `[[targets]]` as
written (no `|alias`, no `#heading`), in order, each once, with the note each one resolves to
(by path, file name or alias, as Obsidian does) or null. Search, titles and backlinks come from
loom's index of the vault, which leaves out the topic files in `Topics/` and sync conflict
copies; a search `snippet` is about 160 characters around the first word found, else the note's
start.

## Events

Subscribe to `bridge/<name>` on the API connection; each event is the `event` field of an
item added to it (the item is taken away at once):

| Event | With |
|---|---|
| `agent` | the agent changed (status, questions…) |
| `asked` | it asks something |
| `done` | its turn ended: `reply`, `took`, `error`, `cancelled` |
| `unsent` | `count` queued messages never went out |
| `failed` | it stopped: `why` |
| `closed` | `agent` (its id) was closed |
| `settings` | this bridge's `settings` changed |

Agent events carry `agent` and `looking`: the user has that agent in front of them in loom, so
a bridge can stay quiet.

Nothing else is reachable. A bridge that needs more is a change to this protocol, reviewed as one.

## The remote bridge

`loom bridge remote` runs `loom-remote bridge`, a program of its own beside loom: it brings
iroh and its async runtime, which loom itself doesn't need. It is an iroh endpoint, its secret
key made by loom when Remote is first switched on and kept in loom's settings. Its settings:

```json
{"key": "…", "relay": "", "devices": [{"id": "…", "name": "…"}], "pairing": null, "debug": false}
```

`relay` empty means n0's public relays. `pairing` is the one-time code while Settings shows
one (ten minutes at most). Its state, shown in Settings:
`{state: "online", id, relay, problem, ticket, candidate, online}`.

Devices speak ALPN `loom/remote/0`. Each request is a bidirectional stream: the device writes
`{"method", "params"}` and finishes its side; the bridge answers `{"ok"}` or `{"error"}` and
finishes. `subscribe` stays open and carries loom's events, one per line.

- **Pairing.** Settings shows a ticket (as a QR code): `loom:` and, in unpadded base64url,
  `{"addr": <the endpoint's address>, "code": "…"}`. The device connects and sends
  `pair {code, name}`; the user sees it in Settings and pairs it or refuses. Only then is it
  added to `devices`, and only then is the answer `ok`.
- **Paired devices** may send `agents`, `your_move`, `send`, `save`, `answer`, `form`, `stop`,
  `last_reply`, `history`, `files`, `file`, `usage`, `notes`, `notes_open`, `notes_list`,
  `note_read`, `notes_search`, `transcribe`
  (passed to loom as they are),
  `subscribe`, and `address` (where the desktop is now, kept by the device to find it next
  time).
- **Anyone else** is dropped as soon as the connection opens, unless a pairing code is
  shown; then `pair` is all it may send. Removing a device in Settings closes its connections.

`loom-remote pair <ticket>`, `agents`, `send`, `answer` and `watch` are such a device on the
command line. Both it and the phone apps are built on `loom-link` (`link/`), the device's
side as a library: `Desktop::pair`, `Desktop::connect`, a method per request, and
`subscribe`. It keeps nothing: the device's key and the desktop's address are the caller's
to store.

A ticket carries the relay and at most three direct addresses (this network's first; never
loopback or link-local), so its QR code stays easy to scan; once connected, `address` gives
the whole one.

# GPUI port: parity checklist

Every user-visible feature of the GTK window, and where the GPUI window (now `loom`) stands on
it. The GTK window is replaced only when every row is `done`, `later` or `dropped`.

Status: `todo`, `wip`, `done`, `later` (after the switch, on purpose), `dropped` (with why).
Ticket: the migration ticket it lands in. Check: how it is shown to work. `control` means a
test-control command (`LOOM_CONTROL`) drives it in a test, `by hand` a visual check under a
test app id, `test` a unit or end-to-end test.

## Shortcuts (from the cheatsheet, Ctrl+/)


### Agents

| Keys | What | Status | Ticket | Check |
|---|---|---|---|---|
| Ctrl+Shift+P | Command palette: every action by name | done | 18 | control (`key:`, `type:`) |
| Ctrl+N | New agent, or resume a past conversation | done | 17 | control (`key:`): a new agent, focused; resuming not tried |
| Ctrl+Shift+N | Open a project folder | wip (the system's folder dialog; not tried headless) | 17 | code |
| Ctrl+K | Go to an agent | done | 18 | control (`key:`, `type:`) |
| Ctrl+Tab / Alt+↓ | Next agent | done | 17 | control (`key:`) |
| Ctrl+Shift+Tab / Alt+↑ | Previous agent | done | 17 | control (`key:`) |
| Ctrl+1…9 | Agent by its place in the sidebar | done | 17 | control (`key:`) |
| Ctrl+Alt+1 / 2 / 3 | The view: Workshop, Notes, Overview (the left strip) | done (GPUI only) | — | control (`key:`) |
| Alt+1…4 | The shown view's tool on the right strip; the shown one again hides its panel | done (GPUI only) | — | control (`key:`) |
| Ctrl+Shift+T | Reopen the last closed agent | done | 17 | control (`key:`) |
| F2 | Rename the agent (or the project, on its page) | done | 17 | control (`key:`) |
| Ctrl+W | Close the agent (the conversation is kept) | done | 17 | control (`key:`) |
| Alt+Shift+↑ / Alt+Shift+↓ | Move the agent up or down | done | 17 | control (`key:`) |

### Notes (while Notes is on)

| Keys | What | Status | Ticket | Check |
|---|---|---|---|---|
| Ctrl+Shift+M | The Notes view, and back to the agents | done | 24 | control (`key:`): the view, its chats and vault |
| Ctrl+N | New chat (in the Notes view) | done | 24 | code (the Notes view's own key) |
| Alt+↑ / Alt+↓ | Previous or next chat (in the Notes view) | done | 24 | code |
| Ctrl+E | Topics and history panel (in the Notes view) | done (Scribe and Topics tabs) | 24 | control (`key`) |

### Chat

| Keys | What | Status | Ticket | Check |
|---|---|---|---|---|
| Enter | Send (while Claude works: queued for when it finishes) | wip (sends; queueing view in 16) | 12 | control (`prompt:`), a real turn |
| Ctrl+Enter | Send now, into the running turn (the queue too) | done | 16 | control (`key:`), a real turn |
| Shift+Enter | New line | done | 12 | unit tests (text input) |
| ↑ / ↓ | Earlier messages you sent | done | 16 | control (`key:`) |
| Esc | Stop the turn (or a ! command) | done | 16 | control (`key:`), a real turn |
| Ctrl+F | Find in the conversation | done | 15 | control (`key:`, `type:`) |
| Page Up / Page Down | Scroll the conversation | done | 15 | control (`key:`) on the bench's 300-message chat |
| Ctrl+↑ / Ctrl+↓ | Your previous / next message | done | 15 | control (`key:`) on the bench's 300-message chat |
| F8 / Shift+F8 | The next / previous question or failure | done | 15 | control (`key:`) on the bench's 300-message chat |
| Ctrl+Home / Ctrl+End | Top / latest | done | 15 | control (`key:`) on the bench's 300-message chat |
| Ctrl+V | Paste an image | wip (pasted pictures go with the next message; not tried: no clipboard in headless tests) | 16 | code |
| /clear | A fresh conversation here | done (typed, as loomd takes it; also in the palette) | 16 | control (`key`) |
| Shift+Tab | Next permission mode | done | 16 | control (`key:`), loomd's mode read back |
| @ | Mention a file | done | 16 | control (`type:`, `key:`) on a real project |
| / | Claude Code's commands | done (the agent's commands once it has started) | 16 | code |
| ! | Run a command; its output goes to Claude when it ends | done | 16 | loomd runs it (core); the window sends the text |
| Ctrl+C | Copy the text selected in the chat | done | 11 | control (`select:`), unit tests |
| Ctrl+L | Back to the input | done | 15 | code |

### Questions and permissions

| Keys | What | Status | Ticket | Check |
|---|---|---|---|---|
| 1…9 (input empty) | Pick an option | done | 14 | control (`fixture:` with questions, `key:`) |
| Alt+1…9 | Pick an option while typing | done | 14 | control (`fixture:` with questions, `key:`) |
| Alt+Y | Allow | done | 14 | control (`fixture:` with questions, `key:`) |
| Alt+N | Deny | done | 14 | control (`fixture:` with questions, `key:`) |
| Alt+Enter | Send the answers to Claude's question | done | 14 | control (`fixture:` with questions, `key:`) |
| Ctrl+I | Questions from every agent | done | 18 | control (`key:`) |

### Split view

| Keys | What | Status | Ticket | Check |
|---|---|---|---|---|
| Ctrl+\\ | The previous agent beside this one, or back to one | done | 18 | control (`key:`) |
| Ctrl+B A | Another agent beside, up to four | done (a grid, two to a row) | | unit tests (`agents/grid.rs`) |
| Ctrl+B Q | Close the focused pane | done | | unit tests (`agents/grid.rs`) |
| Alt+← / Alt+→ | The pane before / after | done (was: swap the two sides) | 18 | unit tests (`agents/grid.rs`) |

### Tray and terminals

| Keys | What | Status | Ticket | Check |
|---|---|---|---|---|
| Ctrl+` | Scratch terminal | done (Ghostty's libghostty-vt, the user's shell in the project, under the chat) | 29 | control (`key`) |
| Ctrl+J | Run a command in the tray | done | 20 | control (`key:`), a real job |
| Ctrl+Shift+J | The jobs panel, shown or hidden | done | 20 | control (`key:`), a real job |
| Ctrl+Shift+X | Clear finished jobs | done | 20 | control (`key:`), a real job |
| Ctrl+Shift+C / Ctrl+Shift+V | Copy / paste in a terminal | done (drag selects; copy takes the selection, or the screen when none; paste bracketed when asked) | 29 | control (`key`) |

### Files

| Keys | What | Status | Ticket | Check |
|---|---|---|---|---|
| Ctrl+P | Find a file in the project | done | 21 | control (`key:`, `type:`) on a real project |
| Ctrl+E | Files panel | done | 21 | control (`key:`), a real turn |
| Ctrl+O | Open a file | done (into the files panel's viewer) | 21 | control (`key`) |
| Ctrl+S | Save (in the editor) | done (a change on disk since it was read: asked once, a second Ctrl+S overwrites) | 30 | control (`key`) |
| Ctrl+F (in the editor) | Find in the file | done (Enter next, Shift+Enter before, wrapping) | 30 | control (`key`) |
| Ctrl+Shift+O | Open the file in another editor (Settings → Advanced) | done (loomd's edit_file) | 21 | control (`key`) |

### Ctrl+B, then (herdr's letters)

| Keys | What | Status | Ticket | Check |
|---|---|---|---|---|
| V | Split | done | 18 | control (`key`) |
| H / L | Pane before / after | done | 18 | control (`key`) |
| A / Q | Add a pane / close it | done | | unit tests (`agents/grid.rs`) |
| J / K | Next / previous agent | done | 18 | control (`key`) |
| C | New agent | done | 18 | control (`key`) |
| X | Close the agent | done | 18 | control (`key`) |
| Z | Zoom | done | 18 | control (`key`) |
| B | Sidebar | done | 18 | control (`key`) |
| D | Send what runs to the background | done | 18 | control (`key`) |
| F | Files | done | 18 | control (`key`) |
| T | Scratch terminal | done | 18 | control (`key`) |
| R | Run a command | done | 18 | control (`key`) |
| G | Find a file | done | 18 | control (`key`) |
| S | Go to an agent | done | 18 | control (`key`) |
| I | Questions | done | 18 | control (`key`) |
| M | Notes view | done | 18 | control (`key`) |

### App

| Keys | What | Status | Ticket | Check |
|---|---|---|---|---|
| Ctrl+, | Settings | done | 22 | control (`key:`) |
| Ctrl+/ | This cheatsheet | done | 18 | control (`key:`) |
| Ctrl+= / Ctrl+- | Bigger / smaller text | done (the chat's text; the composer keeps its size) | 18 | control (`key`) |
| Ctrl+0 | Normal text size | done | 18 | control (`key`) |

## Settings pages (Ctrl+,)

All land in ticket 22 unless noted; checked by hand, and by `control` for what a test reads back.

| Page | Groups | Status | Ticket | Check |
|---|---|---|---|---|
| General | Notifications; Sidebar; Starting and closing; Editor and terminal | wip (switches and choices save at once; not every row yet) | 22 | control (`key:`), read back from loomd |
| Appearance | Colours (theme, dark or light); Text size; Terminal font | wip (switches and choices save at once; not every row yet) | 22 | control (`key:`), read back from loomd |
| Agents | Defaults (permission mode, tool servers); Conversation (thinking, suggestions, compact reminder); Background (suspend, schedules) | wip (switches and choices save at once; not every row yet) | 22 | control (`key:`), read back from loomd |
| Claude | loom's Claude folder: skills, agents, commands, hooks on and off | done (files open in the system's editor until loom has one; drawn, not pressed: Remove edits the user's own Claude settings) | 22 | by hand |
| Add-ons | Notes, Telegram, Remote, Speech to text switches | done (its switches and every setup page; the debug log folder from Advanced) | 22 | code; switches checked on General |
| Notes | Vault folder; Scribe model, effort, daily limit | done (vault folder from the system dialog, Scribe model, effort and daily limit) | 22, 24 | code |
| Telegram | Bot token, linking the account | done (the token pasted from the clipboard, never drawn; the account typed or linked by the code) | 22 | by hand |
| Remote | Devices (pair by QR, confirm, remove); Connection (relay) | wip (written; drawn while off; pairing not tried: it needs the bridge online) | 22 | by hand |
| Speech to text | Service address, key, model, language, test | done (the key pasted from the clipboard, never drawn) | 22 | by hand |
| Advanced | Meaning search; Agent tools (browser, strict sandbox); Troubleshooting (debug log) | wip (its switches; setup pages and the debug log folder not yet) | 22 | code; switches checked on General |

## Features (from the README)

| Feature | Status | Ticket | Check |
|---|---|---|---|
| A client of loomd; starts it when needed; reconnects | done (the footer shows its state; a click restarts an older or newer one, or starts a gone one) | 07 | test |
| Agents with a status (working, needs you, done, idle); suspended agents wake on open | wip (dots live; waking on open is loomd's) | 17 | by hand |
| Sidebar of projects with a Running list; drag to reorder; the cup keeps one awake | wip (Running list, projects fold, ☕ shown, agents reordered by keys or by dragging within a project; projects dragged and the cup's menu not yet) | 17 | control (`key:`), by hand |
| Overview of every agent, with scheduled prompts | done (a home in a fixed order: waiting on you with questions answerable there, since you were away, running agents and jobs, today's todos and scheduled prompts, the plan's usage, who's on what; Schedule… from the palette) | 18 | control (`overview`) |
| Chat: markdown, code blocks, tables, Persian and right-to-left | done | 11 | control (`fixture:` with the bench's Persian chat), by hand |
| Streaming replies | done | 12 | control (`fakestream`): p50 16.67 ms, 0.48 % over 25 ms on the full fixture; a real turn |
| Tool cards and subagents | wip (tool rows, groups, detail, diffs done; the running subagents above the composer, each to open or stop; not seen live: no subagent in the tests) | 13 | control (`fixture:` with tool items, `key:`) |
| Pasted images | wip (attach and send written; not tried) | 16 | code |
| Queue while Claude works; steer the running turn (Ctrl+Enter) | todo | 16 | control (`sendnow`) |
| Questions and permission requests answered from the keyboard | done (a real permission question not seen yet: the test agent wasn't asked) | 14 | control (`fixture:`, `key:`) |
| Suggestions (Tab fills in) | wip (Tab takes `inputs.suggestion`; not seen live) | 16 | by hand |
| Job tray; `!command` in the chat | done (output read-only, no colours yet; pin and terminal input later) | 20 | control (`key:`), a real job |
| Narrow windows: the chat keeps its room, the sidebar steps aside first | done | 18 | control (`resize:`) |
| Files: project tree, images, git graph, drag and drop | wip (tree, changes with diffs and Revert, read-only viewer, pictures, loom_open, Ctrl+P, files dropped on the chat or the tree (copied in, or moved within the project), board cards dragged, the commit graph done; a real drop from a file manager not tried (synthetic platform drops do not reach on_drop); a commit opened from the graph done) | 21 | a real turn; the tree by screenshot |
| File editor | done (loom-ui's code_editor: lines in view drawn, syntax colour, grouped undo, IME; opened from the viewer's Edit, in place of the chat; no multi-caret, folding or LSP) | 30 | by hand |
| Scratch terminal | wip (shell, colours, keys through Ghostty's encoder, resize, scrollback by the wheel; drag to select; wide characters in their two cells; programs that ask for the mouse get it, Shift selects anyway; the wheel scrolls less; a selection stays on its text as output scrolls) | 29 | by hand |
| Schedules | done (made from a card; run now, pause or resume, remove) | 18 | control (`schedule`) |
| Board and history | done (cards move by Alt+←/→ or by dragging them to a lane; resume from the page not tried: no past conversation in the test) | 23 | control (`board:`, `key:`): a card moved, the file changed |
| Notes view: vault, history, Notes chat, Scribe's questions | wip (chats, vault top level, a note read, the Notes chat, Scribe's panel: status, questions, changes to OK, written with Undo; topics with a chat about each. Folders open in the vault list. Teach cards (why not, a rule to keep) and comments on a change written, not tried live (Scribe must run). And the full history page (searched, by topic, by day; not written shown or hidden)) | 24 | control (`key:`) |
| Browser view for agents | done (input forwarding written, not tried on a real page) | 25 | control (`browser:`), a real browser started through loomd |
| Diagrams (SVG, Mermaid) | done | 26 | control (`fixture:` with an SVG and a Mermaid block, `key:` for the toggle) |
| Themes: Nocturne, Klein, Kingfisher, Emerald, Peony; dark or light | todo | 09 | by hand |
| The GTK theme's colours (Appearance → System), read from the GTK theme's CSS as the GTK window does | todo | 22 | by hand |
| Screen reader: every control labelled | wip (AT-SPI: no unnamed control on the chat or settings pages checked; the conversation is a document whose text is the rows' text, text fields read as text; an Orca listen still to do: does a row's name and its text read twice?) | 27 | AT-SPI tree check |
| About window | done | 18 | control (`about`) |
| Desktop notifications | wip (jobs: written, not seen; agents: 18) | 18, 20 | by hand |
| Web page (`loom api web --open`) | done | 01 | served by loomd, not the window |

## Test-control commands (`LOOM_CONTROL`)

The GPUI window takes the same commands where they still mean something, so the end-to-end
tests carry over (ticket 08 sets the file up; each command lands with its feature).
GTK-only ones (widget snapshots, GTK sizes) get a GPUI equivalent or are dropped there.

| Command | Status | Ticket |
|---|---|---|
| `prompt` | done | 08 |
| `submit` | todo | 08 |
| `pluginchanged` | todo | 08 |
| `sendnow` | todo | 08 |
| `latest` | todo | 08 |
| `send` | todo | 08 |
| `attach` | todo | 08 |
| `usage` | todo | 08 |
| `fakecrew` | todo | 08 |
| `fakebg` | todo | 08 |
| `overview` | todo | 08 |
| `noteshistory` | todo | 08 |
| `teach` | todo | 08 |
| `keeprule` | todo | 08 |
| `wfopen` | todo | 08 |
| `wfstop` | todo | 08 |
| `fixnewest` | todo | 08 |
| `unfold` | todo | 08 |
| `rowmenu` | todo | 08 |
| `poptext` | todo | 08 |
| `scribenews` | todo | 08 |
| `about` | todo | 08 |
| `dropline` | todo | 08 |
| `schedule` | todo | 08 |
| `fakeplan` | todo | 08 |
| `fakeuser` | todo | 08 |
| `pressswitch` | todo | 08 |
| `fakereply` | todo | 08 |
| `fakestream` | todo | 08 |
| `fakeform` | todo | 08 |
| `minwidth` | todo | 08 |
| `click` | todo | 08 |
| `state` | todo | 08 |
| `remotestate` | todo | 08 |
| `type` | todo | 08 |
| `plancomment` | todo | 08 |
| `planchanges` | todo | 08 |
| `scrollby` | todo | 08 |
| `overflow` | todo | 08 |
| `tail` | todo | 08 |
| `maximize` | todo | 08 |
| `scrollinfo` | todo | 08 |
| `toast` | todo | 08 |
| `snap` | done (headless gamescope only) | 08 |
| `snapnode` | todo | 08 |
| `snapchat` | todo | 08 |
| `snappop` | todo | 08 |
| `page` | todo | 08 |
| `memory` | todo | 08 |
| `stop` | todo | 08 |
| `aside` | todo | 08 |
| `main` | todo | 08 |
| `squeezed` | todo | 08 |
| `snapall` | todo | 08 |
| `answer` | todo | 08 |
| `sendto` | todo | 08 |
| `pickerfirst` | todo | 08 |
| `findcode` | done | 08 |
| `awayfor` | done | 08 |
| `row` | todo | 08 |
| `agent` | done | 08 |
| `new` | todo | 08 |
| `board` | todo | 08 |
| `name` | todo | 08 |
| `pick` | todo | 08 |
| `project` | todo | 08 |
| `quit` | done | 08 |
| `measure` | todo | 08 |
| `key` | todo | 08 |

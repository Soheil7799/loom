# Who may do what: loom's trust model

loom's core API is a local Unix socket (`$XDG_RUNTIME_DIR/loom/<name>-api.sock`; the folder
is 0700 and the socket 0600). This page says who connects to it, what each may do, and what
it does not protect against.

## The plain truth first

**An agent with unrestricted shell access is you.** Your agents run as your Unix user. With
a shell they can read and write any file you can: loom's settings, Claude Code's settings
and allow-rules, your shell's startup files. No socket rule changes that. The real line is
the permission Claude Code asks before running a command; loom's job is not to hand an
agent a quieter way around that line.

## Who is on the other end

loom decides, when a connection is made; a client never says who it is.

| Principal | Who | How loom knows |
|---|---|---|
| window | loom's own window | the program behind the connection is `loom`, run as the window from the folder loomd runs from |
| agent | an agent's tools, its commands, the jobs it ran in the tray | the connecting process is in that agent's systemd scope, or descends from its process or job |
| bridge | Telegram, a paired phone | started by loom, on a connection loom made and handed to it |
| CLI | anything else of yours (`loom api` in a terminal, a script) | none of the above |

Each agent's process, and each job an agent runs in the tray, starts in a systemd scope of
its own (`loom-<pid>-a<agent>-<n>.scope`, through `systemd-run --user --scope`). A process
can't leave its cgroup by itself, so whatever an agent starts stays known as that agent's,
wherever it moves in the process tree. Without a user systemd, loom goes by the process tree
alone (a debug build started with `LOOM_NO_SCOPES=1` does too; a release build ignores it).
By the tree alone, a loom window that an agent's command started counts as that agent, not as
you: start loom from your desktop or your own terminal.

An agent's loom tools (its MCP server) speak the same API, through one command, `tool`, which
acts as the agent loom found, never as one the caller names.

Other users are turned away. The connecting process is pinned with a pidfd when it
connects, so a process id reused afterwards can't be taken for it.

## What each may do

- **The window:** everything.
- **Bridges:** read and answer agents, without "Allow for this session" and without `!` commands
  (Telegram reads less: no notes and no Notes chat). They read only what `docs/bridges.md`
  lists: no settings, projects or job screens.
- **The CLI:** read everything but the codes that link a device or a Telegram account, and do
  most things (send messages, start and close agents, run jobs, change most settings). It may
  **not**:
  - answer agents' questions, permission questions above all (only a person does that, in
    the window or through a paired bridge);
  - change what may leave this machine: the bridges and pairing, speech to text, meaning
    search (where code and notes are sent), Claude Code's telemetry;
  - change what agents may do: the default permission mode, the strict sandbox, the projects
    you trust, messages between agents, away mode;
  - change a program or command loom runs: the editor, the agents' browser, a worktree's setup
    commands, your Home widgets' commands;
  - keep you from hearing of agents: held or switched off notices, Home's layout;
  - confirm a decision, or decide for Scribe (its OKs, answers and rules write your notes).

  The list itself is `WINDOW_ONLY` in `core/src/settings.rs`.
- **Agents** read the agent list and their own conversation, and no other resource. Through
  loom's tools they do more, always as themselves: run jobs in the tray and read their output,
  read each other's todos, search and read the notes vault (Notes on), send another agent a
  message, schedule a prompt to themselves, drive the project's browser, start a new agent, open
  a file for you, pin a card on Home. Claude Code asks you before each of those that runs or
  starts something, in the modes that ask.

## A project you haven't trusted

A repository can bring its own Claude Code settings that run commands: hooks, an `env` block,
`.mcp.json` servers. Claude Code's terminal asks before using them. loom asks too: until you
trust the project (Trust… on the notice, or in the agent's menu), its agents start with those
turned off. Its `CLAUDE.md` and skills are still read. A project you accepted in Claude Code's
own dialog counts as trusted.

git can run commands from a repository as well. The git that loom runs starts no hook or
fsmonitor of the repository, and refuses to work where the repository's own config names a filter
or a merge driver other than git-crypt's and git-lfs's.

## `!` commands

A message that starts with `!` runs as a shell command in the agent's folder. Only what you
type in loom's window does that, and a scheduled prompt set there. The CLI and bridges send
no `!` command (an agent's own process can pass for the CLI). Text that comes from an agent
or from loom (a prompt it scheduled with `loom_schedule`, the brief of an agent it started or
forked, a `loom_tell`, a recipe's step) reaches Claude as plain text, `!` and all.

Claude Code is told who wrote each message. What you type in the window goes as its user's
(`origin: human`). What no person wrote (an agent's schedule, brief or `loom_tell`, anything
sent through the CLI) goes marked as not the user's (`isSynthetic`), so Claude
and auto mode don't take it as your request or your consent, and a `/command` in it is plain
text (`client_composed`). Sent together with your words, an agent's still runs no `/command`.
loom's own steps (a recipe's, the `/compact` before a rest or a copy) and what you send
through a bridge go as before: a bridge has only your linked account, and still no `!`.

Such a message never goes back into your input, where Enter would run it as yours: Esc,
"Don't continue", taking a queued message back, ↑ and rewinding leave it out (a notice says
so), and only the window may put a `!` command in an input.

The command runs in that agent's systemd scope and, when it is on, under the strict sandbox,
as the agent's own jobs do. So with the strict sandbox on, `!sudo`, `!systemctl --user` and
`!notify-send` fail there (run them in the tray), and a `!loom api …` speaks as that agent.

loom's tools that run what they carry (`loom_run`, `loom_schedule`, `loom_new_agent`,
`loom_tell`) never offer "Allow for this session": Claude Code asks about each call, as it
asks about each Bash command.

## What this does not stop

The CLI is "whatever loom can't place under an agent". With scopes, `setsid`, `nohup`,
`cmd &` and tmux sessions stay placed; what starts a new systemd unit escapes: `systemd-run
--user`, a timer, a cron or `at` job, a script your shell runs later. Without scopes, any
process an agent leaves running on its own escapes too. Such a process is taken for the
CLI. That is why the CLI answers no questions and can't open a way off the
machine: whatever it can do, the agent could already do by editing your files.

The rules for messages between agents (`loom_tell`: no telling a more permissive agent, a
slow pace per pair, no passing on what it was told until you write to it) hold for
`loom_tell` only. An agent can still run `loom api do send` and reach another agent as the
CLI. They keep agents from driving each other by accident or in a loop; they are not a
security boundary. Claude Code's own channel between sessions (`SendMessage` to another
session's inbox) is refused for loom's agents (`crossSessionInbound: refuse`): a `claude`
elsewhere on this machine can't message one.

**The strict sandbox** (Settings → Advanced, off by default) closes the systemd way out:
agents and the jobs they start run under Landlock (`loom sandbox`, Linux with Landlock ABI 9)
and reach no Unix socket but loom's own and the SSH and GPG agents', and no abstract one. No
session bus, no systemd: no new unit. They also lose sudo (no new privileges), `systemctl
--user`, notifications, gsettings, podman and portals; run those in the tray yourself (your
own tray commands are not sandboxed; your `!` commands in an agent's chat are). What still escapes is a file
it edits that something else runs later outside it (your `.bashrc`, a git hook you trigger).
loom's own settings file is one of them: the API takes the switch only from loom's window,
but an agent can still write `"strictSandbox": false` into `settings.json`, which loomd reads
when it next starts. Your Home widgets' commands (`commandWidgets`) are in that file too:
loomd runs them every few minutes, as you and in no agent's scope, under the strict sandbox
when it is on. The same holds for a schedule set in the window, kept in `state.json`
as one whose `!command` runs: an agent can write a forged one there while loomd is down
(it still runs scoped and sandboxed). loom's API socket and the SSH agent are reached by
their sockets alone (`$LOOM_SOCKET`, `$SSH_AUTH_SOCK`), never their folders: loom's holds the
window's own socket, the SSH agent's may be `/tmp` or the runtime folder, with the bus and
X11's socket beside it. A socket made anew (loomd or the SSH agent restarted) is reached by
what starts from then on.

loom knows its window by the program behind the connection (`/proc/<pid>/exe`), read just
after the connection is made. A process of yours that connects, then hands the connection to
a child that becomes `loom` before loom reads it, can pass for the window. That takes a
process loom doesn't place under an agent already: what the strict sandbox keeps agents from
starting.

Release builds ignore the test switches `LOOM_NO_SCOPES`, `LOOM_IDLE_MINUTES` and
`LOOM_STALLED_SECS`. They honour `LOOM_APP_ID`: the window starts loomd with it, and it runs
another instance (`docs/loomd.md`). It chooses which loom (its settings, agents and socket),
not what that loom lets anyone do.

## The agents' browser

Each project's browser is driven through a debugging port on 127.0.0.1. Chromium puts no password
on such a port: **any program on this machine, of any user, that connects to it can drive that
browser** and see what it is logged in to. It has a profile of its own, never yours. On a machine
you share with people you don't trust, don't log in to anything there.

## Meaning search

Off until you switch it on. It sends pieces of your code and notes to the Ollama address in
Settings to be turned into vectors. By default that is this machine. If you set another machine's
address, your code and notes go there, as plain HTTP unless the address says https.

## loomd

The core with no window (`docs/loomd.md`), which the window and every other client connect to. One
core per app id: a second loomd for the same agents doesn't start.

## The audit log

Every command that comes through the socket is written to the state folder
(`~/.local/state/loom/audit.jsonl`): when, the principal, the process id and command line
that sent it, the method, its parameters (cut at 2,000 characters, secret settings such as the bot token
blanked) and whether it was done.
Refused commands are logged too. The file is 0600 and never leaves the machine.

## Tests

A debug build of loom started with `LOOM_TEST_INSTANCE=1` lets the CLI answer questions, so end-to-end tests
can drive it through the socket (`cargo test --test e2e -- --ignored`). This is set when
loom starts, never by a client; a loom started that way hosts none of your agents.

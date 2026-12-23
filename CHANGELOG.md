# Changelog

What changed for someone who uses loom, newest first. A release's page on GitHub shows its
section from here.

## 0.8.5

**The licence changed.** loom is now GPL-3.0-or-later, so that it can build in GPL code, the
on-device speech recognition first. Releases up to 0.8.2 stay MIT.

### New

- **Home is a deck of widgets.** Clock, plan limits, jobs, tokens, repos, who edits what and more.
  Edit Home lets you drag them, resize them, hide them and add others from a catalog. Your own
  commands can be widgets too, and agents can pin cards there. What needs you is always first.
- **Dictation on this computer.** Speech to text needs no service any more: the words appear as
  you speak, from a small model kept on your machine.
- **Allow and Deny from Home**, and Deny with a reason, which Claude is told.
- **Review stages and commits**, and reverting a change can be undone.
- **Worktrees:** a new agent can start in one of its own, and the merged ones are cleaned up
  together.
- **Search past conversations** as you type, and resume one at the message found.
- **Ask a side question** (Ctrl+;) without adding it to the conversation.
- **Select an element** in the agents' browser and send it to the agent.
- **Attach pictures** with a button beside the microphone.
- **Hold notices** for a while and get one summary after.
- **Text size for the whole window.** Ctrl+= and Ctrl+-, or Settings, now grow the sidebar, Home,
  menus and icons with the conversation, not the conversation alone.
- **Usage history** over 30 and 90 days.
- A switch that turns off Claude Code's telemetry for loom's agents.

### Your work is safer

- Leaving a file you edited, for another agent or page, asks before the changes go.
- Text typed but not sent survives closing loom, and so do the pictures attached to it.
- A damaged settings file is kept beside the new one and you are told, instead of being
  replaced with the defaults.
- Lines you wrote by hand on a project's board stay there.
- Long conversations in languages other than English no longer go missing from the history.

### Security

- git run by loom starts no hook, filter or merge driver a project names, and says so when it
  refuses. git-crypt and git-lfs work as before, but for programs a project has git-lfs run.
- `!` commands run only when you type them in loom's window.
- Claude Code is told which messages came from a person and which from another agent.
- Telegram offers Allow only for a command it shows in full.
- Links in files and notes follow the same rules as links in the chat.

### Fixed

- The chat keeps your place when a turn ends while you read further up.
- Taking back a queued message takes that one, with its pictures.
- The palette's selected row stays in view.
- Home fills in at once after a start, and on a first start shows jobs and plan limits as they
  come, not after a restart.
- "Open a project folder" says what is missing when the desktop has no folder picker.
- loom says so when Claude Code isn't installed.
- A screen reader gets the sidebar, the headings, and the figures on Home's cards.
- Colours, focus rings and file icons readable in the light themes.

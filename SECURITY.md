# Security

## Reporting a hole

Please don't open a public issue for it. Use GitHub's private form instead: this repository's
**Security** tab → **Report a vulnerability**. Only the maintainer sees it.

Say what you did, what happened, and which version of loom (Settings → About, or the release's
name). A small way to reproduce it helps more than anything else.

loom is made by one person in their own time, so expect an answer within about a week. You are
named in the changelog for what you found, unless you would rather not be.

## Which versions get fixes

Only the newest release.

## What counts

`docs/trust.md` says who may do what in loom and what it does not protect against. Anything that
gets around what that page promises is worth a report: above all, a way for an agent, a paired
device, a Telegram account that isn't linked, or someone on the network to do more than it says.

An agent you gave a shell can do what you can do. That is the starting point of the page, not a
hole in it.

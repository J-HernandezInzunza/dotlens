# Security

dotlens reads your config files, copies them into a git repo, and writes to your home folder. Config
files often hold tokens, so it's built to keep those out of the repo and to change nothing of yours
unseen.

## What dotlens does and doesn't do

- **Asks before it changes your config files.** It shows what it will write, then waits for a yes (or
  `--yes` on the command line). What an apply, a merge or a track replaces is backed up on your machine
  first.
- **Leaves known secret files out.** `dotlens rules` lists them. Nothing in `dotlens.toml` brings them back.
- **Scans what you share.** Capture leaves out a file with something that looks like a key or token.
  Push scans every line the outgoing commits add, and sends nothing if it finds one. Findings are shown
  with the value masked.
- **Reaches the network only through git**, to talk to your data repo's remote. No telemetry.

A report that any of these doesn't hold is a security issue.

## What it can't do

- **Catch every secret.** The scan knows common token shapes and key names, and misses the rest.
- **Keep the repo's contents from someone who can read it.** Nothing in it is encrypted, so keep it private.
- **Vouch for what another machine pushed.** Shell config and scripts run on your machine. Read the diff
  before you apply it.

## Supported versions

Only the latest release gets fixes. dotlens is in early development.

## Reporting a vulnerability

Don't open a public issue. Report it privately through GitHub:
[Security → Report a vulnerability](https://github.com/J-HernandezInzunza/dotlens/security/advisories/new).

Include what you found, how to reproduce it, and what it exposes. Use made-up config, not your own.

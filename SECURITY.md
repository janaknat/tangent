# Security

## Reporting a vulnerability

Please report it privately: open the repository's **Security** tab and choose
**Report a vulnerability**
(<https://github.com/janaknat/tangent/security/advisories/new>). Don't open a public
issue for it.

Say which version you use (`tangent --version`), your OS, and how to reproduce the
problem. This is a small project, so replies are best effort. Fixes go into the latest
release only.

## What counts

tangent starts agent CLIs that run as you. Especially interesting:

- something running in a folder you haven't trusted
- a command or edit going ahead when the approval mode says it should ask
- a project's `.tangent/config.toml` being able to run a program
- other users on the machine reading your channels or controlling your session

Known limits, not vulnerabilities: read-only Claude and Gemini agents aren't
sandboxed, so an approved shell command can change files, and agents in a trusted
folder load that folder's own settings and hooks.

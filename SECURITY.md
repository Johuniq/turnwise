# Security policy

## Reporting a vulnerability

Please report security issues privately through GitHub's
"Report a vulnerability" feature on the repository's Security tab, not in a
public issue. Include the version (`turnwise --version`), your OS, and steps to
reproduce. You can expect an acknowledgement within a few days.

## Scope and threat model

turnwise runs commands on behalf of an AI agent and rewrites what the agent
sees. The properties we treat as security-relevant:

- **No silent privilege grants.** The hook must not approve commands the user
  has not approved. Auto-approval (`hook.decision = "allow"`) is opt-in and can
  only be set in the user's own config, never in a repository file.
- **No output forgery from untrusted repositories.** A repository's
  `.turnwise.toml` filters are ignored until the user runs `turnwise trust`
  for that exact file content. Error lines are protected from `strip`, `keep`
  and `replace` rules.
- **No file disclosure through context excerpts.** Excerpts are limited to files
  inside the project root after symlink resolution, and exclude dependency
  directories, secret-looking files and binaries.
- **No path traversal through stored-output ids.** Ids are validated as short
  lowercase alphanumerics before any file access.
- **Fail-open hook.** Hook failures must never block or alter a command.

Out of scope: secrets that a wrapped command itself prints or receives as
arguments are stored in the local data directory (owner-only permissions on
Unix) until pruned. Treat that directory like shell history.

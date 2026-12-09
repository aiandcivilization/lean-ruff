# Security Policy

## Supported versions

| Version | Supported |
|---|---|
| 0.2.x | Yes |
| < 0.2 | No |

Security fixes are applied to the latest 0.2.x release.

## Reporting a vulnerability

Use GitHub private vulnerability reporting:

https://github.com/aiandcivilization/lean-ruff/security/advisories/new

Do not open a public issue with exploit details. If private reporting is not
available, open an issue that only says you have a security report and ask for
a private channel.

Include:

- the `lean-ruff --version` output,
- operating system and architecture,
- a minimal reproduction,
- the impact you observed,
- any suggested fix.

You will get an acknowledgement and a status update. Please allow time for a
fix before public disclosure.

## Scope

`lean-ruff` is a local command-line tool.

- It reads Lean source files and local index data.
- It writes files only when `--fix` is passed.
- It executes `lean-math-cli` or `lean-cli` only when `--verify` is passed.
- It makes no network requests at runtime.

The optional verifier is a separate program. Report vulnerabilities in Lean,
Mathlib or `lean-math-cli` to their own projects.

The cache at `.autoresearch/lean_ruff_index.bin` is deserialized with bincode.
Treat a cache file from an untrusted source as untrusted input. Delete it and
rerun; `--no-cache` also ignores it.

## Secrets

Never include tokens, credentials, private source code or full environment
dumps in a report. Redact paths and logs. `lean-ruff` does not need any
credentials to run.

## Dependency reports

Dependency advisories can be checked with:

```bash
cargo audit
```

`cargo audit` is not part of the default CI workflow; install it separately if
you need it.

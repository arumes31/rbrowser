# Security Policy

## Supported Versions

| Version | Supported |
| --- | --- |
| `0.1.x` / `main` | Yes |

## Reporting a Vulnerability

Please **do not** open public issues for security vulnerabilities.

Report vulnerabilities privately through GitHub Security Advisories:

https://github.com/arumes31/rbrowser/security/advisories/new

Include:

- A clear description of the issue and its impact
- Reproduction steps, proof-of-concept HTML/JS, or affected commit hash
- Affected Windows version and build flags (`default` vs `--no-default-features`)

We aim to acknowledge reports within 72 hours and coordinate a fix before public disclosure.

## Known Security Boundaries

- **Add-ons / content scripts**: scripts currently run in the page's JavaScript world (isolated worlds are not yet implemented in Obscura). A per-tab random secret protects privileged add-on bridge calls, but hostile pages can inspect or tamper with page-world prototypes.
- **No process sandbox yet**: tabs are isolated per thread, not per OS sandboxed process. Treat untrusted web content accordingly.
- **Loopback CDP**: the in-process CDP server binds only to `127.0.0.1` on a random port and requires a random per-process bearer token.

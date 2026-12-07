# Security Policy

## Supported Versions

GerberKit is currently in pre-1.0 active development. Security fixes are applied to the `main` branch and included in the latest release.

| Version | Supported |
| :--- | :--- |
| `0.1.x` / `main` | Yes |

---

## Reporting a Vulnerability

Because GerberKit parses untrusted binary and text manufacturing files (Gerber RS-274X/X2/X3, Excellon/XNC, IPC-D-356, `.gbrjob`, `.zip` archives) and processes untrusted geometry on the CPU and GPU, we take parsing safety, memory/resource exhaustion (e.g., zip bombs, degenerate contours, unbounded recursion), and crash bugs seriously.

**Please do not report security vulnerabilities through public GitHub issues.**

Instead, please report them privately using one of the following methods:

1. **GitHub Security Advisories:** Use the **"Report a vulnerability"** button in the repository's **Security** tab (preferred).
2. **Email:** Send a report to **anderswb@gmail.com** with the subject line `[GerberKit Security] <short description>`.

### What to Include

- A description of the vulnerability and its potential impact.
- Minimal reproduction steps or an anonymized proof-of-concept file.
- GerberKit version / commit hash and operating system.

### Response Timeline

- You can expect an acknowledgment within **5 business days**.
- Once confirmed, we will work on a fix and coordinate a disclosure timeline with you before publishing an advisory.

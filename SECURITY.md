# Security Policy

## Scope & Privacy Guarantee
FrameVault is a strictly local Windows desktop utility:
- **No network connections** are opened by the application at runtime.
- **No accounts, cloud uploads, telemetry, analytics, or advertising** exist.
- All configuration (`%APPDATA%\FrameVault\settings.json`), replay segments (`%LOCALAPPDATA%\FrameVault\replay_buffer\`), and recordings remain on the user's local machine.

## Reporting a Vulnerability
Please report security issues privately through GitHub Security Advisories rather than opening a public issue. Include:
- Affected version / commit SHA
- Steps to reproduce
- Impact assessment

Supported version: `1.0.x` (latest release on `main`).

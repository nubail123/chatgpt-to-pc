# Security

## What this gives ChatGPT

`pc-mcp` is an MCP server that lets a ChatGPT connector operate your Windows PC.
While the tunnel is running and the connector is enabled, ChatGPT can:

- Run **unrestricted PowerShell commands** as your signed-in Windows user.
- Read, write, copy, move, delete, and search any file you can access.
- Capture screenshots, read the clipboard, and inspect desktop windows/UI elements.
- Move the mouse, click, type, scroll, send keyboard shortcuts, and launch apps.
- List processes and kill them.
- Send Windows toast notifications and fetch web pages (Scrape).

There is **no approval prompt and no policy gate** inside the server — the control
mode is "relaxed". Do not run it on a machine you do not fully trust or with an
account that has access to data you are not willing to expose to ChatGPT.

## What it does not do

- It does **not** elevate privileges. It runs with your normal user token; UAC
  prompts still require you to approve them on the desktop.
- It does **not** open inbound ports. `tunnel-client` makes outbound connections
  to the OpenAI control plane; the health endpoint listens on `127.0.0.1` only.
- It does **not** sandbox commands, files, or network access.

## Protections and limitations

- Anyone who can use the ChatGPT connector for your tunnel can control the PC
  while it is running, as long as the machine is unlocked and online. Protect
  your ChatGPT account (strong password, MFA), your OpenAI API key, and your
  tunnel id.
- `CONTROL_PLANE_API_KEY` is read from the `CONTROL_PLANE_API_KEY` environment
  variable by `tunnel-client`. Keep it in the user environment or a secret
  manager, never in this repository or in shell logs.
- Treat untrusted content that ChatGPT reads (web pages, emails, documents) as
  a possible prompt-injection vector: a malicious page could try to make the
  model run commands on your PC.
- Remove the connector, stop the watchdog, or run `scripts\uninstall.ps1` when
  you do not need remote control. Lock your workstation when you step away.
- Tool output is capped (about 2 MB per call) and each PowerShell call has a
  timeout, but there is no per-tool audit log. Review `watchdog.log` and enable
  `tunnel-client` logging if you need visibility.

## Reporting a vulnerability

Please report security issues privately through GitHub's "Report a
vulnerability" / Security Advisories feature on this repository. Do not open a
public issue with exploit details.

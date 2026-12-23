# ChatGPT to PC

**Give ChatGPT hands on your Windows PC through OpenAI's MCP tunnel.**

`pc-mcp` is a single-binary Rust [Model Context Protocol](https://modelcontextprotocol.io) server that exposes 20 tools for controlling a Windows desktop: run PowerShell, manage files and apps, take screenshots, drive mouse/keyboard and UI Automation, read the clipboard, manage processes, send notifications, and more. Pair it with OpenAI's `tunnel-client` and you can use those tools directly from a ChatGPT connector — no inbound ports, no admin install, and no extra runtime once compiled.

> **Security first:** this server can run unrestricted PowerShell and control your desktop as your signed-in user. Read [SECURITY.md](SECURITY.md) before connecting it to ChatGPT.

```
ChatGPT connector
      |  outbound tunnel (OpenAI MCP control plane)
      v
tunnel-client run --profile chatgpt-pc
      |  stdio (newline-delimited JSON-RPC)
      v
pc-mcp.exe  -->  PowerShell / .NET / Win32 / UI Automation
```

## Tools

| Tool | What it does |
| --- | --- |
| `ControlStatus` | Reports the control mode ("relaxed": no desktop policy gate). |
| `App` | Launch apps/executables, resize windows, switch to a running window. |
| `DisplayInventory` | Active displays, positions, resolution, work area and DPI metadata. |
| `PowerShell` | Run an unrestricted PowerShell command as the signed-in user (with timeout and output limit). |
| `FileSystem` | Read, write, copy, move, delete, list, search and inspect files. Relative paths resolve from your Desktop. |
| `Snapshot` | Inspect desktop windows and UI Automation elements; optionally attach a screenshot. |
| `Screenshot` | Capture the full desktop or a region as a PNG image. |
| `Click` | Click or hover at coordinates or at a UI element id from the last `Snapshot`. |
| `Type` | Type Unicode text, optionally clear the field first and press Enter. |
| `Scroll` | Scroll vertically or horizontally at a point or element. |
| `Move` | Move the cursor or drag between coordinates. |
| `Shortcut` | Send keyboard shortcuts such as `ctrl+c`, `alt+tab`, `win+r`. |
| `Wait` | Wait a number of seconds. |
| `WaitFor` | Wait for text, an active window, an element, or focus. |
| `Scrape` | Fetch a URL and extract readable page text or raw HTML. |
| `MultiSelect` | Select multiple points or `Snapshot` element ids, optionally Ctrl-clicking. |
| `MultiEdit` | Enter text into multiple fields. |
| `Clipboard` | Read or set the Windows clipboard. |
| `Process` | List processes (by memory, CPU or name) or stop one by name/exact PID. |
| `Notification` | Show a Windows toast notification. |

## Requirements

- Windows 10 or 11 (x64).
- [Rust toolchain](https://rustup.rs) with `cargo` on `PATH` (only needed to build).
- OpenAI's `tunnel-client` on `PATH`. Verify with `tunnel-client --version`; run `tunnel-client help quickstart` for the official install instructions. It is not bundled in this repository.
- An OpenAI organization with **Tunnels** access, a tunnel id (`tunnel_...`), and a Runtime API key with **Tunnels Read + Use**.
- A ChatGPT account/workspace where you can manage connectors.

## Quick start

### 1. Create a tunnel and a Runtime API key

1. Open **Tunnels** — <https://platform.openai.com/settings/organization/tunnels> — create a tunnel and copy its id (`tunnel_...`).
2. Open **Runtime API keys** — <https://platform.openai.com/settings/organization/api-keys> — create a key that can read and use tunnels.
3. Persist the key for your Windows user (never put it in this repo):

```powershell
[Environment]::SetEnvironmentVariable("CONTROL_PLANE_API_KEY", "sk-...", "User")
```

The installer reads the key from that user-level variable. It never stores, logs, or prints the key.

### 2. Clone, build, configure, and enable auto-start

```powershell
git clone https://github.com/nubail123/chatgpt-to-pc.git
cd chatgpt-to-pc
powershell -ExecutionPolicy Bypass -File .\scripts\install.ps1 -TunnelId tunnel_YOUR_TUNNEL_ID
```

`install.ps1` will:

1. Build `target\release\pc-mcp.exe` with Cargo.
2. Create the `tunnel-client` profile `chatgpt-pc` that launches `pc-mcp.exe`.
3. Validate the profile with `tunnel-client doctor`.
4. Copy the hidden watchdog to `%LOCALAPPDATA%\ChatGPT-to-PC\watchdog.ps1`, add a hidden launcher (`ChatGPT to PC.vbs`) to your Startup folder, start it, and wait for `http://127.0.0.1:8080/readyz` to return `200`.

If another `tunnel-client` profile already uses port 8080, choose a different port:

```powershell
powershell -ExecutionPolicy Bypass -File .\scripts\install.ps1 -TunnelId tunnel_YOUR_TUNNEL_ID -HealthPort 8081
```

| Installer option | Meaning |
| --- | --- |
| `-TunnelId <id>` | Tunnel id (`tunnel_...`). Required. |
| `-Profile <name>` | `tunnel-client` profile name. Default `chatgpt-pc`. |
| `-HealthPort <port>` | Local health port on `127.0.0.1`. Default `8080`. |
| `-NoAutoStart` | Skip the Startup watchdog; run `tunnel-client run` yourself. |
| `-SkipBuild` | Reuse an existing `target\release\pc-mcp.exe`. |
| `-Force` | Overwrite an existing profile with the same name. |

### 3. Connect ChatGPT

While the tunnel is running (`Invoke-RestMethod http://127.0.0.1:8080/readyz` responds `ready`):

1. Open **ChatGPT → Settings → Connectors** — <https://chatgpt.com/#settings/Connectors>.
2. Create or refresh the connector for your tunnel. The tunnel must be running while ChatGPT discovers it, and it must stay running for tool calls.
3. In a chat, try:

```text
Use the PowerShell tool to run hostname
```

or:

```text
Take a screenshot and describe what is on my screen.
```

```text
List the five processes using the most memory.
```

```text
Open Notepad and type a short status note, then save it to my Desktop.
```

## Manual setup (without the installer)

```powershell
cargo build --release

tunnel-client init --sample sample_mcp_stdio_local `
  --profile chatgpt-pc `
  --tunnel-id tunnel_YOUR_TUNNEL_ID `
  --mcp-command "'C:/path/to/chatgpt-to-pc/target/release/pc-mcp.exe'" `
  --health-listen-addr 127.0.0.1:8080

tunnel-client doctor --profile chatgpt-pc --explain
tunnel-client run --profile chatgpt-pc
```

Use forward slashes and keep the inner single quotes in `--mcp-command`; `tunnel-client` splits unquoted commands on spaces, so the quotes are required if your repo or user path contains spaces. `tunnel-client init` writes `%APPDATA%\tunnel-client\chatgpt-pc.yaml`; see [`examples/profile.yaml`](examples/profile.yaml) for the expected shape. Check the daemon from another terminal:

```powershell
Invoke-RestMethod http://127.0.0.1:8080/readyz
```

The daemon also serves `/healthz` and `/metrics`.

## Auto-start

When you run `install.ps1` without `-NoAutoStart`, it sets up a hidden per-user watchdog:

- **Launcher:** `%APPDATA%\Microsoft\Windows\Start Menu\Programs\Startup\ChatGPT to PC.vbs` launches PowerShell hidden with no console window.
- **Watchdog:** `%LOCALAPPDATA%\ChatGPT-to-PC\watchdog.ps1` starts `tunnel-client run --profile chatgpt-pc` and keeps it alive:
  - restarts it 10 seconds after it exits;
  - polls `/readyz` every 5 minutes and restarts it after 2 consecutive failures;
  - allows only one watchdog per profile (named mutex);
  - writes to `%LOCALAPPDATA%\ChatGPT-to-PC\watchdog.log` (rotated to `watchdog.log.old` past 5 MB).

You can also run the watchdog yourself from a terminal:

```powershell
powershell -ExecutionPolicy Bypass -File .\scripts\watchdog.ps1 -Profile chatgpt-pc -TunnelClient (Get-Command tunnel-client).Source
```

To stop and remove auto-start:

```powershell
powershell -ExecutionPolicy Bypass -File .\scripts\uninstall.ps1
```

Add `-RemoveProfile` to also delete `%APPDATA%\tunnel-client\chatgpt-pc.yaml`. The repository, build output, and `CONTROL_PLANE_API_KEY` are left untouched. You can also remove the connector in ChatGPT settings.

> Some security suites delete script files that are placed in the Startup folder. If the launcher disappears after a reboot, allow-list this repository's scripts / `ChatGPT to PC.vbs`, or start `tunnel-client run --profile chatgpt-pc` manually.

## Configuration

| Item | Location / value |
| --- | --- |
| `pc-mcp.exe` | `target\release\pc-mcp.exe` |
| `tunnel-client` profile | `%APPDATA%\tunnel-client\chatgpt-pc.yaml` |
| Runtime API key | user environment variable `CONTROL_PLANE_API_KEY` |
| Tunnel id | profile `control_plane.tunnel_id` (or `CONTROL_PLANE_TUNNEL_ID` if you manage config yourself) |
| Health endpoint | `http://127.0.0.1:8080/readyz` (or your `-HealthPort`) |
| Watchdog + logs | `%LOCALAPPDATA%\ChatGPT-to-PC\watchdog.ps1`, `watchdog.log` |
| Startup launcher | `%APPDATA%\Microsoft\Windows\Start Menu\Programs\Startup\ChatGPT to PC.vbs` |

- `pc-mcp` speaks newline-delimited JSON-RPC over stdio and implements MCP `initialize`, `tools/list`, `tools/call`, `ping`, and logging methods. Its server name is `pc-mcp`.
- Tool output is capped at about 2 MB per call; `PowerShell` defaults to a 30-second timeout and 20,000-character output (both adjustable per call via `timeout` and `max_output`).
- `install.ps1` can be re-run after updating the code; pass `-Force` to rebuild the profile, or just run `cargo build --release` (the profile points at the built exe and the watchdog picks up the new binary on restart).

## Project layout

```
.
├── Cargo.toml
├── Cargo.lock
├── src/
│   └── main.rs              # MCP stdio server + 20 Windows tools
├── scripts/
│   ├── install.ps1          # build, create profile, doctor, auto-start
│   ├── watchdog.ps1         # hidden keep-alive + health-check loop
│   └── uninstall.ps1        # stop and remove auto-start
├── examples/
│   └── profile.yaml         # tunnel-client profile reference
├── SECURITY.md
├── LICENSE
└── README.md
```

## Troubleshooting

| Symptom | Fix |
| --- | --- |
| `cargo was not found on PATH` | Install Rust from <https://rustup.rs>, then open a new terminal. |
| `tunnel-client was not found on PATH` | Install OpenAI's `tunnel-client` and reopen your terminal; `tunnel-client help quickstart` has the official steps. |
| `CONTROL_PLANE_API_KEY is not set` | Create a Runtime API key and persist it with `[Environment]::SetEnvironmentVariable("CONTROL_PLANE_API_KEY", "sk-...", "User")`, then open a new terminal. |
| `Health port 8080 is already in use` | Another tunnel-client profile is already listening. Re-run with `-HealthPort 8081` (or stop the other tunnel). |
| `/readyz` never becomes ready | Check `%LOCALAPPDATA%\ChatGPT-to-PC\watchdog.log`; run `tunnel-client run --profile chatgpt-pc` in the foreground to see errors; run `tunnel-client doctor --profile chatgpt-pc --explain`. |
| Connector cannot see the tunnel | Make sure the tunnel is running and `/readyz` is `200` while you open <https://chatgpt.com/#settings/Connectors>; confirm the Runtime API key has Tunnels Read + Use. |
| Auto-start does not run after sign-in | Check that `ChatGPT to PC.vbs` still exists in the Startup folder; some antivirus tools remove Startup scripts. Allow-list it or re-run `install.ps1`. |
| Multiple tunnel profiles | Give each profile a different `-HealthPort`. Only one `tunnel-client` instance should own a port. |

## Development

```powershell
cargo test           # catalog + helper tests
cargo build --release
```

The server is a single `src/main.rs` with one dependency (`serde_json`). Each tool invocation runs a short-lived PowerShell/.NET helper as the signed-in user. No admin privileges are requested.

## Security

See [SECURITY.md](SECURITY.md). In short: anyone who can use the ChatGPT connector can run unrestricted commands and control the desktop as you while the tunnel is running. The server does not elevate privileges, sandbox tools, or ask for approval. Disconnect the connector or run `scripts\uninstall.ps1` when you are not using it.

## License

[MIT](LICENSE). Not affiliated with OpenAI. "ChatGPT", "OpenAI", and `tunnel-client` are the property of their respective owners; `tunnel-client` is a separate OpenAI tool and is not included in this repository.

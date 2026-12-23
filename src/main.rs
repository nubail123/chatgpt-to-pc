use serde_json::{json, Value};
use std::{
    collections::HashMap,
    env,
    fs::{self, OpenOptions},
    io::{self, BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const MAX_OUTPUT: usize = 2_000_000;

#[derive(Default)]
struct ServerState {
    element_points: HashMap<i64, (i32, i32)>,
}

fn b64(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((bytes.len() + 2) / 3 * 4);
    let mut i = 0;
    while i < bytes.len() {
        let a = bytes[i] as u32;
        let b = if i + 1 < bytes.len() {
            bytes[i + 1] as u32
        } else {
            0
        };
        let c = if i + 2 < bytes.len() {
            bytes[i + 2] as u32
        } else {
            0
        };
        let n = (a << 16) | (b << 8) | c;
        out.push(T[((n >> 18) & 63) as usize] as char);
        out.push(T[((n >> 12) & 63) as usize] as char);
        out.push(if i + 1 < bytes.len() {
            T[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if i + 2 < bytes.len() {
            T[(n & 63) as usize] as char
        } else {
            '='
        });
        i += 3;
    }
    out
}

fn ps_encoded(script: &str) -> String {
    let mut utf16 = Vec::with_capacity(script.len() * 2);
    for unit in script.encode_utf16() {
        utf16.extend_from_slice(&unit.to_le_bytes());
    }
    b64(&utf16)
}

fn run_process(
    program: &str,
    args: &[String],
    env_args: Option<&str>,
    timeout_s: u64,
) -> Result<(String, String, i32), String> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(a) = env_args {
        cmd.env("PC_MCP_ARGS", a);
    }
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Could not start {program}: {e}"))?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let out_thread = thread::spawn(move || read_stream(stdout));
    let err_thread = thread::spawn(move || read_stream(stderr));
    let deadline = Instant::now() + Duration::from_secs(timeout_s.max(1));
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(40)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                let out = out_thread.join().unwrap_or_default();
                let err = err_thread.join().unwrap_or_default();
                return Err(format!(
                    "Command timed out after {timeout_s}s. {} {}",
                    trim_output(out),
                    trim_output(err)
                ));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = out_thread.join();
                let _ = err_thread.join();
                return Err(format!("Could not wait for command: {e}"));
            }
        }
    };
    let out = out_thread.join().unwrap_or_default();
    let err = err_thread.join().unwrap_or_default();
    Ok((
        trim_output(out),
        trim_output(err),
        status.code().unwrap_or(-1),
    ))
}

fn read_stream<R: Read>(stream: Option<R>) -> String {
    let mut bytes = Vec::new();
    if let Some(s) = stream {
        let _ = s.take(MAX_OUTPUT as u64 + 1).read_to_end(&mut bytes);
    }
    if bytes.len() > MAX_OUTPUT {
        bytes.truncate(MAX_OUTPUT);
    }
    String::from_utf8_lossy(&bytes)
        .trim_matches('\u{feff}')
        .to_string()
}

fn trim_output(mut s: String) -> String {
    if s.len() > MAX_OUTPUT {
        let half = MAX_OUTPUT / 2;
        let start = s.len().saturating_sub(half);
        s = format!("{}\n...[output trimmed]...\n{}", &s[..half], &s[start..]);
    }
    s
}

fn run_ps(body: &str, args: &Value, timeout_s: u64) -> Result<String, String> {
    let wrapped = format!(
        "$ErrorActionPreference='Stop'; [Console]::OutputEncoding = New-Object System.Text.UTF8Encoding($false); $a = $env:PC_MCP_ARGS | ConvertFrom-Json; {}\n",
        body
    );
    let encoded = ps_encoded(&wrapped);
    let argv = vec![
        "-NoLogo".to_string(),
        "-NoProfile".to_string(),
        "-NonInteractive".to_string(),
        "-STA".to_string(),
        "-EncodedCommand".to_string(),
        encoded,
    ];
    let args_json = serde_json::to_string(args).map_err(|e| e.to_string())?;
    let (out, err, code) = run_process("powershell.exe", &argv, Some(&args_json), timeout_s)?;
    if code != 0 {
        return Err(
            format!("PowerShell exited with code {code}. {} {}", out, err)
                .trim()
                .to_string(),
        );
    }
    Ok(out)
}

fn s<'a>(a: &'a Value, key: &str) -> &'a str {
    a.get(key).and_then(Value::as_str).unwrap_or("")
}
fn b(a: &Value, key: &str, default: bool) -> bool {
    a.get(key).and_then(Value::as_bool).unwrap_or(default)
}
fn n(a: &Value, key: &str, default: i64) -> i64 {
    a.get(key).and_then(Value::as_i64).unwrap_or(default)
}
fn str_value(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        _ => v.to_string(),
    }
}
fn result_text(text: impl Into<String>) -> Vec<Value> {
    vec![json!({"type":"text","text":text.into()})]
}

fn arg_path(raw: &str) -> Result<PathBuf, String> {
    if raw.trim().is_empty() {
        return Err("path is required".into());
    }
    let p = PathBuf::from(raw);
    if p.is_absolute() {
        return Ok(p);
    }
    let desktop = env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Desktop");
    Ok(desktop.join(p))
}

fn wildcard_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    let t: Vec<char> = text.to_lowercase().chars().collect();
    let mut dp = vec![false; t.len() + 1];
    dp[0] = true;
    for ch in p {
        if ch == '*' {
            for j in 1..=t.len() {
                dp[j] = dp[j] || dp[j - 1];
            }
        } else {
            for j in (1..=t.len()).rev() {
                dp[j] = dp[j - 1] && (ch == '?' || ch == t[j - 1]);
            }
            dp[0] = false;
        }
    }
    dp[t.len()]
}

fn copy_dir(source: &Path, dest: &Path) -> Result<(), String> {
    fs::create_dir_all(dest).map_err(|e| e.to_string())?;
    for item in fs::read_dir(source).map_err(|e| e.to_string())? {
        let item = item.map_err(|e| e.to_string())?;
        let src = item.path();
        let dst = dest.join(item.file_name());
        let ty = item.file_type().map_err(|e| e.to_string())?;
        if ty.is_symlink() {
            continue;
        }
        if ty.is_dir() {
            copy_dir(&src, &dst)?;
        } else if ty.is_file() {
            fs::copy(&src, &dst).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

fn search_dir(
    root: &Path,
    pattern: &str,
    found: &mut Vec<String>,
    max: usize,
) -> Result<(), String> {
    if found.len() >= max {
        return Ok(());
    }
    for item in fs::read_dir(root).map_err(|e| e.to_string())? {
        if found.len() >= max {
            break;
        }
        let item = item.map_err(|e| e.to_string())?;
        let path = item.path();
        let ty = item.file_type().map_err(|e| e.to_string())?;
        if ty.is_symlink() {
            continue;
        }
        if wildcard_match(pattern, &item.file_name().to_string_lossy()) {
            found.push(path.display().to_string());
        }
        if ty.is_dir() {
            let _ = search_dir(&path, pattern, found, max);
        }
    }
    Ok(())
}

fn filesystem_tool(a: &Value) -> Result<String, String> {
    let mode = s(a, "mode");
    let path = arg_path(s(a, "path"))?;
    match mode {
        "list" => {
            if !path.is_dir() {
                return Err("Path is not a directory".into());
            }
            let show_hidden = b(a, "show_hidden", false);
            let mut lines = vec![format!("Directory: {}", path.display())];
            let mut entries = fs::read_dir(&path)
                .map_err(|e| e.to_string())?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?;
            entries.sort_by_key(|e| e.file_name().to_string_lossy().to_lowercase());
            for e in entries.into_iter().take(2000) {
                let name = e.file_name().to_string_lossy().to_string();
                if !show_hidden && (name.starts_with('.') || name.starts_with('$')) {
                    continue;
                }
                let ty = e.file_type().map_err(|x| x.to_string())?;
                let size = if ty.is_file() {
                    e.metadata().map(|m| m.len()).unwrap_or(0)
                } else {
                    0
                };
                lines.push(format!(
                    "{} {} {}",
                    if ty.is_dir() {
                        "[DIR ]"
                    } else if ty.is_file() {
                        "[FILE]"
                    } else {
                        "[OTHER]"
                    },
                    name,
                    size
                ));
            }
            Ok(lines.join("\n"))
        }
        "info" => {
            let m = fs::metadata(&path).map_err(|e| e.to_string())?;
            let kind = if m.is_dir() {
                "Directory"
            } else if m.is_file() {
                "File"
            } else {
                "Other"
            };
            Ok(format!(
                "Path: {}\nType: {}\nSize: {} bytes\nRead-only: {}",
                path.display(),
                kind,
                m.len(),
                m.permissions().readonly()
            ))
        }
        "read" => {
            let m = fs::metadata(&path).map_err(|e| e.to_string())?;
            if !m.is_file() {
                return Err("Not a regular file".into());
            }
            let max = n(a, "limit", 400).max(1) as usize;
            let offset = n(a, "offset", 1).max(1) as usize;
            let content =
                fs::read_to_string(&path).map_err(|e| format!("Could not read as UTF-8: {e}"))?;
            let lines: Vec<&str> = content.lines().collect();
            let end = (offset - 1 + max).min(lines.len());
            if offset > lines.len() {
                return Ok(format!(
                    "File: {}\nNo lines at offset {}",
                    path.display(),
                    offset
                ));
            }
            Ok(format!(
                "File: {}\nLines {}-{} of {}:\n{}",
                path.display(),
                offset,
                end,
                lines.len(),
                lines[offset - 1..end].join("\n")
            ))
        }
        "write" => {
            let content = s(a, "content");
            let append = b(a, "append", false);
            let overwrite = b(a, "overwrite", false);
            if path.exists() && !append && !overwrite {
                return Err("File exists; set overwrite=true or append=true".into());
            }
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            let mut opts = OpenOptions::new();
            opts.create(true)
                .write(true)
                .append(append)
                .truncate(!append && overwrite || !path.exists());
            let mut f = opts.open(&path).map_err(|e| e.to_string())?;
            f.write_all(content.as_bytes()).map_err(|e| e.to_string())?;
            Ok(format!(
                "Written to {} ({} bytes)",
                path.display(),
                content.len()
            ))
        }
        "copy" => {
            let dest = arg_path(s(a, "destination"))?;
            if path.is_dir() {
                copy_dir(&path, &dest)?;
            } else {
                if let Some(parent) = dest.parent() {
                    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                }
                fs::copy(&path, &dest).map_err(|e| e.to_string())?;
            }
            Ok(format!("Copied {} to {}", path.display(), dest.display()))
        }
        "move" => {
            let dest = arg_path(s(a, "destination"))?;
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            fs::rename(&path, &dest)
                .map_err(|e| format!("Move failed: {e}. Cross-volume moves are not implicit."))?;
            Ok(format!("Moved {} to {}", path.display(), dest.display()))
        }
        "delete" => {
            if path.is_dir() {
                if !b(a, "recursive", false) {
                    return Err("Directory deletion requires recursive=true".into());
                }
                fs::remove_dir_all(&path).map_err(|e| e.to_string())?;
            } else {
                fs::remove_file(&path).map_err(|e| e.to_string())?;
            }
            Ok(format!("Deleted {}", path.display()))
        }
        "search" => {
            let mut found = Vec::new();
            search_dir(&path, s(a, "pattern"), &mut found, 2000)?;
            Ok(format!(
                "Search results ({}):\n{}",
                found.len(),
                found.join("\n")
            ))
        }
        _ => Err(format!("Unknown FileSystem mode: {mode}")),
    }
}

const INPUT_CSHARP: &str = r#"
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;
public static class PcMcpNative {
  [StructLayout(LayoutKind.Sequential)] public struct POINT { public int X; public int Y; }
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left; public int Top; public int Right; public int Bottom; }
  [StructLayout(LayoutKind.Sequential)] public struct MOUSEINPUT { public int dx; public int dy; public uint mouseData; public uint dwFlags; public uint time; public IntPtr dwExtraInfo; }
  [StructLayout(LayoutKind.Sequential)] public struct KEYBDINPUT { public ushort wVk; public ushort wScan; public uint dwFlags; public uint time; public IntPtr dwExtraInfo; }
  [StructLayout(LayoutKind.Explicit)] public struct INPUT { [FieldOffset(0)] public uint type; [FieldOffset(8)] public MOUSEINPUT mi; [FieldOffset(8)] public KEYBDINPUT ki; }
  public delegate bool EnumWindowsProc(IntPtr hWnd, IntPtr lParam);
  [DllImport("user32.dll")] public static extern uint SendInput(uint nInputs, INPUT[] pInputs, int cbSize);
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int X, int Y);
  [DllImport("user32.dll")] public static extern bool GetCursorPos(out POINT p);
  [DllImport("user32.dll")] public static extern void mouse_event(uint flags, uint dx, uint dy, uint data, UIntPtr extra);
  [DllImport("user32.dll")] public static extern void keybd_event(byte vk, byte scan, uint flags, UIntPtr extra);
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetWindowText(IntPtr hWnd, StringBuilder text, int count);
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumWindowsProc cb, IntPtr lp);
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hWnd);
  [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr hWnd, int cmd);
  [DllImport("user32.dll")] public static extern bool MoveWindow(IntPtr hWnd,int x,int y,int w,int h,bool repaint);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hWnd,out RECT r);
  public static string WindowTitle(IntPtr h) { var b=new StringBuilder(1024); GetWindowText(h,b,b.Capacity); return b.ToString(); }
  public static IntPtr FindWindowContains(string text) {
    IntPtr found=IntPtr.Zero;
    EnumWindows((h,l)=>{ string t=WindowTitle(h); if(t.Length>0 && t.IndexOf(text,StringComparison.OrdinalIgnoreCase)>=0){found=h;return false;} return true;},IntPtr.Zero);
    return found;
  }
  public static void Click(int x,int y,int button,int count) {
    SetCursorPos(x,y);
    uint down=button==1?0x0008u:button==2?0x0020u:0x0002u;
    uint up=button==1?0x0010u:button==2?0x0040u:0x0004u;
    for(int i=0;i<count;i++){mouse_event(down,0,0,0,UIntPtr.Zero);mouse_event(up,0,0,0,UIntPtr.Zero);}
  }
  public static void Unicode(string text) {
    foreach(char ch in text) {
      INPUT[] a=new INPUT[2];
      a[0].type=1; a[0].ki.wScan=ch; a[0].ki.dwFlags=0x0004;
      a[1].type=1; a[1].ki.wScan=ch; a[1].ki.dwFlags=0x0004|0x0002;
      SendInput(2,a,Marshal.SizeOf(typeof(INPUT)));
    }
  }
  public static void Key(int vk,bool down) { keybd_event((byte)vk,0,down?0u:2u,UIntPtr.Zero); }
  public static void Scroll(int x,int y,int delta) { SetCursorPos(x,y); mouse_event(0x0800,0,0,unchecked((uint)delta),UIntPtr.Zero); }
  public static void Drag(int x1,int y1,int x2,int y2,int duration) {
    SetCursorPos(x1,y1); mouse_event(0x0002,0,0,0,UIntPtr.Zero);
    int steps=Math.Max(1,Math.Min(50,duration/15));
    for(int i=1;i<=steps;i++){SetCursorPos(x1+(x2-x1)*i/steps,y1+(y2-y1)*i/steps);System.Threading.Thread.Sleep(Math.Max(1,duration/steps));}
    mouse_event(0x0004,0,0,0,UIntPtr.Zero);
  }
}
"#;

fn ps_with_input(body: &str, args: &Value, timeout: u64) -> Result<String, String> {
    let script = format!(
        "Add-Type -TypeDefinition @'\n{}\n'@\n{}",
        INPUT_CSHARP, body
    );
    run_ps(&script, args, timeout)
}

fn coord(a: &Value, state: &ServerState, key: &str) -> Result<(i32, i32), String> {
    let v = a.get(key).ok_or_else(|| format!("{key} is required"))?;
    if let Some(arr) = v.as_array() {
        if arr.len() >= 2 {
            return Ok((
                arr[0].as_i64().unwrap_or(0) as i32,
                arr[1].as_i64().unwrap_or(0) as i32,
            ));
        }
    }
    if let Some(id) = v.as_i64() {
        return state
            .element_points
            .get(&id)
            .copied()
            .ok_or_else(|| format!("Unknown UI element id {id}; take a fresh Snapshot"));
    }
    if let Some(text) = v.as_str() {
        let parts: Vec<&str> = text
            .trim_matches(|c| c == '[' || c == ']' || c == ' ')
            .split(',')
            .collect();
        if parts.len() >= 2 {
            if let (Ok(x), Ok(y)) = (
                parts[0].trim().parse::<i32>(),
                parts[1].trim().parse::<i32>(),
            ) {
                return Ok((x, y));
            }
        }
    }
    Err(format!(
        "Invalid {key}; expected [x,y] or a Snapshot element id"
    ))
}

fn tool_catalog() -> Value {
    let raw = json!([
      {"name":"ControlStatus","description":"Reports current control mode. This server runs in relaxed mode: no strict desktop policy gate is applied.","inputSchema":{"type":"object","properties":{"release":{"type":"boolean","default":false}}}},
      {"name":"App","description":"Open, start, launch or manage native Windows applications and windows. Modes: launch, launch_executable, resize, switch.","inputSchema":{"type":"object","properties":{"mode":{"type":"string","enum":["launch","launch_executable","resize","switch"],"default":"launch"},"name":{"type":["string","null"]},"executable":{"type":["string","null"]},"args":{"type":["array","string","null"],"items":{"type":"string"}},"cwd":{"type":["string","null"]},"window_loc":{"type":["array","string","null"],"items":{"type":"integer"}},"window_size":{"type":["array","string","null"],"items":{"type":"integer"}}}}},
      {"name":"DisplayInventory","description":"Read active display layout, position, resolution, work area and DPI metadata.","inputSchema":{"type":"object","properties":{}}},
      {"name":"PowerShell","description":"Run an unrestricted PowerShell command as the signed-in Windows user. The command has the same Windows permissions as that user; elevation still requires an elevated process.","inputSchema":{"type":"object","properties":{"command":{"type":"string"},"timeout":{"type":"integer","default":30},"max_output":{"type":"integer","default":20000}},"required":["command"]}},
      {"name":"FileSystem","description":"Read, write, copy, move, delete, search, list and inspect files on accessible local paths. Relative paths resolve from Desktop.","inputSchema":{"type":"object","properties":{"mode":{"type":"string","enum":["read","write","copy","move","delete","list","search","info"]},"path":{"type":"string"},"destination":{"type":["string","null"]},"content":{"type":["string","null"]},"pattern":{"type":["string","null"]},"recursive":{"type":["boolean","string"]},"append":{"type":["boolean","string"]},"overwrite":{"type":["boolean","string"]},"offset":{"type":["integer","null"]},"limit":{"type":["integer","null"]},"encoding":{"type":"string","default":"utf-8"},"show_hidden":{"type":["boolean","string"]}},"required":["mode","path"]}},
      {"name":"Snapshot","description":"Inspect desktop windows and UI Automation elements. Optionally attach a screenshot; use_dom is accepted for host parity.","inputSchema":{"type":"object","properties":{"use_vision":{"type":["boolean","string"]},"use_dom":{"type":["boolean","string"]},"use_annotation":{"type":["boolean","string"]},"use_ui_tree":{"type":["boolean","string"]},"width_reference_line":{"type":["integer","null"]},"height_reference_line":{"type":["integer","null"]},"display":{"type":["array","string","null"],"items":{"type":"integer"}},"region":{"type":["array","string","null"],"items":{"type":"integer"}},"save_path":{"type":["string","null"]}}}},
      {"name":"Screenshot","description":"Capture the virtual desktop or a requested region as a PNG image.","inputSchema":{"type":"object","properties":{"display":{"type":["array","string","null"],"items":{"type":"integer"}},"region":{"type":["array","string","null"],"items":{"type":"integer"}},"save_path":{"type":["string","null"]},"use_annotation":{"type":["boolean","string"]}}}},
      {"name":"Click","description":"Click or hover at coordinates or a UI element id from the last Snapshot.","inputSchema":{"type":"object","properties":{"loc":{"type":["array","string","null"],"items":{"type":"integer"}},"label":{"type":["integer","null"]},"button":{"type":"string","enum":["left","right","middle"],"default":"left"},"clicks":{"type":"integer","default":1}}}},
      {"name":"Type","description":"Type Unicode text, optionally clear the current field and press Enter.","inputSchema":{"type":"object","properties":{"text":{"type":"string"},"loc":{"type":["array","string","null"],"items":{"type":"integer"}},"label":{"type":["integer","null"]},"clear":{"type":["boolean","string"],"default":false},"caret_position":{"type":"string","enum":["start","idle","end"],"default":"idle"},"press_enter":{"type":["boolean","string"],"default":false}},"required":["text"]}},
      {"name":"Scroll","description":"Scroll vertically or horizontally at a point or UI element.","inputSchema":{"type":"object","properties":{"loc":{"type":["array","string","null"],"items":{"type":"integer"}},"label":{"type":["integer","null"]},"type":{"type":"string","enum":["horizontal","vertical"],"default":"vertical"},"direction":{"type":"string","enum":["up","down","left","right"],"default":"down"},"wheel_times":{"type":"integer","default":1}}}},
      {"name":"Move","description":"Move the cursor or drag between screen coordinates.","inputSchema":{"type":"object","properties":{"loc":{"type":["array","string","null"],"items":{"type":"integer"}},"label":{"type":["integer","null"]},"drag":{"type":["boolean","string"],"default":false},"from_loc":{"type":["array","string","null"],"items":{"type":"integer"}},"duration":{"type":["number","integer","string","null"]}}}},
      {"name":"Shortcut","description":"Send a keyboard shortcut, e.g. ctrl+c, alt+tab or win+r.","inputSchema":{"type":"object","properties":{"shortcut":{"type":"string"}},"required":["shortcut"]}},
      {"name":"Wait","description":"Wait for a specified number of seconds.","inputSchema":{"type":"object","properties":{"duration":{"type":"integer"}},"required":["duration"]}},
      {"name":"WaitFor","description":"Wait for a UI condition: text_exists, active_window, element_exists, element_enabled or focused_element.","inputSchema":{"type":"object","properties":{"condition":{"type":"string"},"text":{"type":["string","null"]},"window_name":{"type":["string","null"]},"timeout":{"type":"number","default":10},"interval":{"type":"number","default":0.25},"use_dom":{"type":["boolean","string"],"default":false}},"required":["condition"]}},
      {"name":"Scrape","description":"Fetch a URL and extract readable page text or raw HTML.","inputSchema":{"type":"object","properties":{"url":{"type":"string"},"query":{"type":["string","null"]},"use_dom":{"type":["boolean","string"],"default":false},"use_sampling":{"type":["boolean","string"],"default":true}},"required":["url"]}},
      {"name":"MultiSelect","description":"Select multiple points or Snapshot element ids, optionally using Ctrl-click.","inputSchema":{"type":"object","properties":{"locs":{"type":["array","string","null"]},"labels":{"type":["array","string","null"]},"press_ctrl":{"type":["boolean","string"],"default":true}}}},
      {"name":"MultiEdit","description":"Enter text into multiple fields using coordinates or Snapshot element ids.","inputSchema":{"type":"object","properties":{"locs":{"type":["array","string","null"]},"labels":{"type":["array","string","null"]}}}},
      {"name":"Clipboard","description":"Read or set the real Windows clipboard.","inputSchema":{"type":"object","properties":{"mode":{"type":"string","enum":["get","set"]},"text":{"type":["string","null"]}},"required":["mode"]}},
      {"name":"Process","description":"List or stop Windows processes by name or exact PID.","inputSchema":{"type":"object","properties":{"mode":{"type":"string","enum":["list","kill"]},"name":{"type":["string","null"]},"pid":{"type":["integer","null"]},"sort_by":{"type":"string","enum":["memory","cpu","name"],"default":"memory"},"limit":{"type":"integer","default":20},"force":{"type":["boolean","string"],"default":false}},"required":["mode"]}},
      {"name":"Notification","description":"Send a Windows toast notification.","inputSchema":{"type":"object","properties":{"title":{"type":"string"},"message":{"type":"string"},"app_id":{"type":["string","null"]}},"required":["title","message"]}}
    ]);
    raw
}

fn screenshot_result(a: &Value) -> Result<(String, String), String> {
    let script = r#"
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
$bounds=[System.Windows.Forms.SystemInformation]::VirtualScreen
if($a.region -and $a.region.Count -ge 4){$bounds=New-Object System.Drawing.Rectangle([int]$a.region[0],[int]$a.region[1],[int]($a.region[2]-$a.region[0]),[int]($a.region[3]-$a.region[1]))}
if($bounds.Width -le 0 -or $bounds.Height -le 0){throw 'Invalid capture bounds'}
$bmp=New-Object System.Drawing.Bitmap($bounds.Width,$bounds.Height)
$g=[System.Drawing.Graphics]::FromImage($bmp)
$g.CopyFromScreen($bounds.Left,$bounds.Top,0,0,$bmp.Size)
$ms=New-Object System.IO.MemoryStream
$bmp.Save($ms,[System.Drawing.Imaging.ImageFormat]::Png)
$data=[Convert]::ToBase64String($ms.ToArray())
if($a.save_path){if(Test-Path -LiteralPath $a.save_path){throw 'save_path already exists'};$parent=Split-Path -Parent $a.save_path;if($parent -and !(Test-Path -LiteralPath $parent)){New-Item -ItemType Directory -Path $parent -Force|Out-Null};[IO.File]::WriteAllBytes($a.save_path,$ms.ToArray())}
[pscustomobject]@{width=$bounds.Width;height=$bounds.Height;left=$bounds.Left;top=$bounds.Top;data=$data;save_path=$a.save_path}|ConvertTo-Json -Compress
$g.Dispose();$bmp.Dispose();$ms.Dispose()
"#;
    let raw = run_ps(script, a, 30)?;
    let v: Value = serde_json::from_str(&raw)
        .map_err(|e| format!("Screenshot result parse failed: {e}; output={raw}"))?;
    let data = s(&v, "data").to_string();
    let meta = format!(
        "Captured {}x{} at ({},{}). Saved: {}",
        n(&v, "width", 0),
        n(&v, "height", 0),
        n(&v, "left", 0),
        n(&v, "top", 0),
        s(&v, "save_path")
    );
    Ok((meta, data))
}

fn snapshot_tool(a: &Value, state: &mut ServerState) -> Result<Vec<Value>, String> {
    let script = r#"
Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes
$root=[System.Windows.Automation.AutomationElement]::RootElement
$wins=$root.FindAll([System.Windows.Automation.TreeScope]::Children,[System.Windows.Automation.Condition]::TrueCondition)
$windows=@();$elements=@();$id=1
foreach($w in $wins){
 try{
  $c=$w.Current;$r=$c.BoundingRectangle
  if([string]::IsNullOrWhiteSpace($c.Name) -and $r.Width -le 0){continue}
  $windows+= [pscustomobject]@{name=$c.Name;class=$c.ClassName;processId=$c.ProcessId;x=[int]$r.X;y=[int]$r.Y;width=[int]$r.Width;height=[int]$r.Height}
  if($a.use_ui_tree -ne $false){
   $children=$w.FindAll([System.Windows.Automation.TreeScope]::Descendants,[System.Windows.Automation.Condition]::TrueCondition)
   $limit=[Math]::Min($children.Count,120)
   for($i=0;$i -lt $limit;$i++){
    try{$e=$children.Item($i);$ec=$e.Current;$er=$ec.BoundingRectangle
     if($er.Width -le 0 -or $er.Height -le 0){continue}
     $elements += [pscustomobject]@{id=$id;name=$ec.Name;type=$ec.ControlType.ProgrammaticName;automationId=$ec.AutomationId;class=$ec.ClassName;x=[int]$er.X;y=[int]$er.Y;width=[int]$er.Width;height=[int]$er.Height;centerX=[int]($er.X+$er.Width/2);centerY=[int]($er.Y+$er.Height/2)}
     $id++
    }catch{}
   }
  }
 }catch{}
}
$fg=[System.Windows.Automation.AutomationElement]::FocusedElement
$active='';try{$active=$fg.Current.Name}catch{}
[pscustomobject]@{activeWindow=$active;windowCount=$windows.Count;elementCount=$elements.Count;windows=$windows;elements=$elements;domNote=$(if($a.use_dom){'Browser DOM is not provided by this native UIA build; use the browser automation connector for DOM extraction.'}else{$null})}|ConvertTo-Json -Depth 8 -Compress
"#;
    let raw = run_ps(script, a, 35)?;
    let parsed: Value = serde_json::from_str(&raw)
        .map_err(|e| format!("Snapshot parse failed: {e}; output={raw}"))?;
    state.element_points.clear();
    if let Some(items) = parsed.get("elements").and_then(Value::as_array) {
        for item in items {
            if let (Some(id), Some(x), Some(y)) = (
                item.get("id").and_then(Value::as_i64),
                item.get("centerX").and_then(Value::as_i64),
                item.get("centerY").and_then(Value::as_i64),
            ) {
                state.element_points.insert(id, (x as i32, y as i32));
            }
        }
    }
    let mut content = result_text(serde_json::to_string_pretty(&parsed).unwrap_or(raw));
    if b(a, "use_vision", false) {
        let (meta, data) = screenshot_result(a)?;
        content.push(json!({"type":"image","mimeType":"image/png","data":data}));
        content.insert(0, json!({"type":"text","text":meta}));
    }
    Ok(content)
}

fn app_tool(a: &Value) -> Result<String, String> {
    let mode = s(a, "mode");
    if mode == "launch_executable" {
        let exe = s(a, "executable");
        if exe.is_empty() {
            return Err("executable is required".into());
        }
        let args: Vec<String> = a
            .get("args")
            .and_then(Value::as_array)
            .map(|x| x.iter().map(str_value).collect())
            .unwrap_or_default();
        let mut c = Command::new(exe);
        c.args(args);
        if !s(a, "cwd").is_empty() {
            c.current_dir(s(a, "cwd"));
        }
        #[cfg(windows)]
        c.creation_flags(CREATE_NO_WINDOW);
        let child = c.spawn().map_err(|e| e.to_string())?;
        return Ok(format!("Launched {} (PID {})", exe, child.id()));
    }
    let script = r#"
Add-Type -TypeDefinition @'
using System;using System.Runtime.InteropServices;using System.Text;
public static class AppWin {
 [DllImport("user32.dll")] public static extern bool EnumWindows(Func<IntPtr,IntPtr,bool> cb,IntPtr l);
 [DllImport("user32.dll",CharSet=CharSet.Unicode)] public static extern int GetWindowText(IntPtr h,StringBuilder b,int n);
 [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
 [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h,int c);
 [DllImport("user32.dll")] public static extern bool MoveWindow(IntPtr h,int x,int y,int w,int hgt,bool r);
 public static IntPtr Find(string q){IntPtr hit=IntPtr.Zero;EnumWindows((h,l)=>{var b=new StringBuilder(1024);GetWindowText(h,b,b.Capacity);if(b.Length>0&&b.ToString().IndexOf(q,StringComparison.OrdinalIgnoreCase)>=0){hit=h;return false;}return true;},IntPtr.Zero);return hit;}
}
'@
if($a.mode -eq 'launch'){
 $app=Get-StartApps | Where-Object {$_.Name -like ('*'+$a.name+'*')} | Select-Object -First 1
 if($app){Start-Process ('shell:AppsFolder\'+$app.AppID);'Started Start Menu app '+$app.Name}
 else {Start-Process -FilePath $a.name; 'Started '+$a.name}
}elseif($a.mode -eq 'switch'){
 $h=[AppWin]::Find([string]$a.name);if($h -eq [IntPtr]::Zero){throw 'Window not found'}
 [AppWin]::ShowWindow($h,9)|Out-Null;[AppWin]::SetForegroundWindow($h)|Out-Null;'Focused window '+$a.name
}elseif($a.mode -eq 'resize'){
 $h=[AppWin]::Find([string]$a.name);if($h -eq [IntPtr]::Zero){throw 'Window not found'}
 $loc=@($a.window_loc);$size=@($a.window_size)
 if($size.Count -lt 2){throw 'window_size must be [width,height]'}
 $x=0;$y=0;if($loc.Count -ge 2){$x=[int]$loc[0];$y=[int]$loc[1]}
 [AppWin]::MoveWindow($h,$x,$y,[int]$size[0],[int]$size[1],$true)|Out-Null;'Resized window '+$a.name
}else{throw 'Unknown App mode'}
"#;
    run_ps(script, a, 30)
}

fn display_tool(a: &Value) -> Result<String, String> {
    let script = r#"
Add-Type -AssemblyName System.Windows.Forms
$items=@();$i=0
foreach($s in [System.Windows.Forms.Screen]::AllScreens){
 $b=$s.Bounds;$w=$s.WorkingArea
 $items += [pscustomobject]@{display=$i;deviceName=$s.DeviceName;primary=$s.Primary;bounds=@($b.X,$b.Y,$b.Width,$b.Height);workArea=@($w.X,$w.Y,$w.Width,$w.Height);resolution=@($b.Width,$b.Height);dpi=96;scale=1.0}
 $i++
}
@{result=$items}|ConvertTo-Json -Depth 5 -Compress
"#;
    run_ps(script, a, 20)
}

fn input_tool(name: &str, a: &Value, state: &ServerState) -> Result<String, String> {
    match name {
        "Click" => {
            let (x, y) = if a.get("label").and_then(Value::as_i64).is_some() {
                coord(a, state, "label")?
            } else {
                coord(a, state, "loc")?
            };
            let button = match s(a, "button") {
                "right" => 1,
                "middle" => 2,
                _ => 0,
            };
            let clicks = n(a, "clicks", 1).clamp(0, 10) as i32;
            let body="if($a.clicks -eq 0){[PcMcpNative]::SetCursorPos([int]$a.x,[int]$a.y)|Out-Null}else{[PcMcpNative]::Click([int]$a.x,[int]$a.y,[int]$a.button,[int]$a.clicks)};'Click action sent'";
            ps_with_input(
                body,
                &json!({"x":x,"y":y,"button":button,"clicks":clicks}),
                15,
            )
        }
        "Move" => {
            let (x, y) = if a.get("label").and_then(Value::as_i64).is_some() {
                coord(a, state, "label")?
            } else {
                coord(a, state, "loc")?
            };
            if b(a, "drag", false) {
                let (x1, y1) = coord(a, state, "from_loc")?;
                let duration = a
                    .get("duration")
                    .and_then(Value::as_f64)
                    .unwrap_or(350.0)
                    .clamp(10.0, 3000.0) as i32;
                ps_with_input("[PcMcpNative]::Drag([int]$a.x1,[int]$a.y1,[int]$a.x2,[int]$a.y2,[int]$a.duration);'Drag completed'",&json!({"x1":x1,"y1":y1,"x2":x,"y2":y,"duration":duration}),15)
            } else {
                ps_with_input(
                    "[PcMcpNative]::SetCursorPos([int]$a.x,[int]$a.y)|Out-Null;'Cursor moved'",
                    &json!({"x":x,"y":y}),
                    15,
                )
            }
        }
        "Scroll" => {
            let (x, y) = if a.get("label").and_then(Value::as_i64).is_some() {
                coord(a, state, "label")?
            } else if a.get("loc").is_some() && !a["loc"].is_null() {
                coord(a, state, "loc")?
            } else {
                (0, 0)
            };
            let horizontal = s(a, "type") == "horizontal";
            let direction = s(a, "direction");
            let amount = n(a, "wheel_times", 1).clamp(1, 100) as i32 * 120;
            let delta = if horizontal {
                if direction == "left" {
                    -amount
                } else {
                    amount
                }
            } else if direction == "up" {
                amount
            } else {
                -amount
            };
            ps_with_input(
                "[PcMcpNative]::Scroll([int]$a.x,[int]$a.y,[int]$a.delta);'Scroll sent'",
                &json!({"x":x,"y":y,"delta":delta}),
                15,
            )
        }
        "Type" => {
            let (x, y) = if a.get("label").and_then(Value::as_i64).is_some() {
                coord(a, state, "label")?
            } else if a.get("loc").is_some() && !a["loc"].is_null() {
                coord(a, state, "loc")?
            } else {
                (0, 0)
            };
            let mut body=String::from("if($a.hasPoint){[PcMcpNative]::SetCursorPos([int]$a.x,[int]$a.y)|Out-Null;[PcMcpNative]::Click([int]$a.x,[int]$a.y,0,1)};");
            if b(a, "clear", false) {
                let caret = s(a, "caret_position");
                if caret == "start" {
                    body.push_str("[PcMcpNative]::Key(0x24,$true);[PcMcpNative]::Key(0x10,$true);[PcMcpNative]::Key(0x08,$true);[PcMcpNative]::Key(0x10,$false);[PcMcpNative]::Key(0x08,$false);")
                } else {
                    body.push_str("[PcMcpNative]::Key(0x23,$true);[PcMcpNative]::Key(0x10,$true);[PcMcpNative]::Key(0x08,$true);[PcMcpNative]::Key(0x10,$false);[PcMcpNative]::Key(0x08,$false);")
                }
            }
            body.push_str("[PcMcpNative]::Unicode([string]$a.text);");
            if b(a, "press_enter", false) {
                body.push_str("[PcMcpNative]::Key(0x0D,$true);[PcMcpNative]::Key(0x0D,$false);");
            }
            body.push_str("'Text sent'");
            ps_with_input(
                &body,
                &json!({"x":x,"y":y,"hasPoint":a.get("loc").is_some()||a.get("label").is_some(),"text":s(a,"text")}),
                20,
            )
        }
        "Shortcut" => {
            let shortcut = s(a, "shortcut");
            let keys = parse_shortcut(shortcut)?;
            ps_with_input("foreach($k in $a.keys){[PcMcpNative]::Key([int]$k,$true)};for($i=$a.keys.Count-1;$i -ge 0;$i--){[PcMcpNative]::Key([int]$a.keys[$i],$false)};'Shortcut sent'",&json!({"keys":keys}),15)
        }
        _ => Err(format!("Unsupported input tool {name}")),
    }
}

fn parse_shortcut(raw: &str) -> Result<Vec<u16>, String> {
    let mut out = Vec::new();
    for token in raw.to_lowercase().split('+') {
        let t = token.trim();
        let vk = match t {
            "ctrl" | "control" => 0x11,
            "alt" => 0x12,
            "shift" => 0x10,
            "win" | "windows" => 0x5B,
            "enter" | "return" => 0x0D,
            "tab" => 0x09,
            "esc" | "escape" => 0x1B,
            "space" => 0x20,
            "backspace" => 0x08,
            "delete" | "del" => 0x2E,
            "home" => 0x24,
            "end" => 0x23,
            "up" => 0x26,
            "down" => 0x28,
            "left" => 0x25,
            "right" => 0x27,
            "f1" => 0x70,
            "f2" => 0x71,
            "f3" => 0x72,
            "f4" => 0x73,
            "f5" => 0x74,
            "f6" => 0x75,
            "f7" => 0x76,
            "f8" => 0x77,
            "f9" => 0x78,
            "f10" => 0x79,
            "f11" => 0x7A,
            "f12" => 0x7B,
            _ if t.len() == 1 => {
                let c = t.as_bytes()[0] as char;
                if c.is_ascii_alphabetic() {
                    c.to_ascii_uppercase() as u16
                } else if c.is_ascii_digit() {
                    c as u16
                } else {
                    return Err(format!("Unsupported key {t}"));
                }
            }
            _ => return Err(format!("Unsupported key {t}")),
        };
        out.push(vk);
    }
    if out.is_empty() {
        return Err("shortcut is empty".into());
    }
    Ok(out)
}

fn waitfor_tool(a: &Value) -> Result<String, String> {
    let script = r#"
Add-Type -AssemblyName UIAutomationClient
$deadline=(Get-Date).AddSeconds([double]$a.timeout)
$interval=[Math]::Max(0.05,[double]$a.interval)
$ok=$false;$found=''
do{
 try{
  $root=[System.Windows.Automation.AutomationElement]::RootElement
  $wins=$root.FindAll([System.Windows.Automation.TreeScope]::Descendants,[System.Windows.Automation.Condition]::TrueCondition)
  foreach($e in $wins){try{$name=$e.Current.Name;$enabled=$e.Current.IsEnabled
   switch($a.condition){
    'text_exists' {if($name -like ('*'+$a.text+'*')){$ok=$true;$found=$name}}
    'element_exists' {if($name -like ('*'+$a.text+'*')){$ok=$true;$found=$name}}
    'element_enabled' {if($name -like ('*'+$a.text+'*') -and $enabled){$ok=$true;$found=$name}}
    'active_window' {if($name -like ('*'+$a.window_name+'*')){$ok=$true;$found=$name}}
    'focused_element' {try{$f=[System.Windows.Automation.AutomationElement]::FocusedElement;if($f){$ok=$true;$found=$f.Current.Name}}catch{}}
   }
  }catch{};if($ok){break}}
 }catch{}
 if(!$ok){Start-Sleep -Milliseconds ([int]($interval*1000))}
}while(!$ok -and (Get-Date) -lt $deadline)
if($ok){'Condition met: '+$a.condition+' '+$found}else{throw ('Timed out waiting for '+$a.condition)}
"#;
    run_ps(script, a, (n(a, "timeout", 10).max(2) + 3) as u64)
}

fn scrape_tool(a: &Value) -> Result<String, String> {
    let script = r#"
$r=Invoke-WebRequest -Uri ([string]$a.url) -MaximumRedirection 5 -TimeoutSec 25 -UseBasicParsing
$html=[string]$r.Content
if($a.use_sampling -eq $false){$text=$html}
else{
 $text=[regex]::Replace($html,'(?is)<(script|style|noscript).*?</\1>',' ')
 $text=[regex]::Replace($text,'(?s)<[^>]+>',' ')
 $text=[System.Net.WebUtility]::HtmlDecode($text)
 $text=[regex]::Replace($text,'\s+',' ').Trim()
}
if($a.query){$needle=[string]$a.query;$idx=$text.IndexOf($needle,[StringComparison]::OrdinalIgnoreCase);if($idx -ge 0){$start=[Math]::Max(0,$idx-500);$len=[Math]::Min(5000,$text.Length-$start);$text=$text.Substring($start,$len)}}
$text
"#;
    run_ps(script, a, 35)
}

fn process_tool(a: &Value) -> Result<String, String> {
    let mode = s(a, "mode");
    if mode == "kill" {
        if a.get("pid").and_then(Value::as_i64).is_some() {
            let script="Stop-Process -Id ([int]$a.pid) -Force:([bool]$a.force) -ErrorAction Stop; 'Stopped PID '+$a.pid";
            return run_ps(script, a, 15);
        }
        if !s(a, "name").is_empty() {
            return run_ps("Get-Process -Name ([IO.Path]::GetFileNameWithoutExtension([string]$a.name)) -ErrorAction Stop | Stop-Process -Force:([bool]$a.force); 'Stopped process '+$a.name",a,15);
        }
        return Err("Provide pid or name".into());
    }
    let script = r#"
$p=Get-Process -ErrorAction SilentlyContinue
if($a.name){$p=$p|Where-Object {$_.ProcessName -like ('*'+$a.name+'*')}}
switch($a.sort_by){'cpu' {$p=$p|Sort-Object CPU -Descending};'name' {$p=$p|Sort-Object ProcessName};default {$p=$p|Sort-Object WorkingSet64 -Descending}}
$p=$p|Select-Object -First ([Math]::Max(1,[Math]::Min(200,[int]$a.limit)))
$rows=@();foreach($x in $p){$cpu=0.0;if($x.CPU){$cpu=[Math]::Round($x.CPU,1)};$rows+=('{0,6}  {1,-28} {2,8:N1} MB  CPU={3}' -f $x.Id,$x.ProcessName,($x.WorkingSet64/1MB),$cpu)}
'Processes ('+$rows.Count+' shown):' + [Environment]::NewLine + ($rows -join [Environment]::NewLine)
"#;
    run_ps(script, a, 25)
}

fn clipboard_tool(a: &Value) -> Result<String, String> {
    match s(a, "mode") {
        "get" => run_ps("Get-Clipboard -Raw", a, 15),
        "set" => run_ps(
            "Set-Clipboard -Value ([string]$a.text); 'Clipboard updated'",
            a,
            15,
        ),
        _ => Err("mode must be get or set".into()),
    }
}

fn notification_tool(a: &Value) -> Result<String, String> {
    let script = r#"
$ErrorActionPreference='Stop'
$title=[string]$a.title;$message=[string]$a.message
$xml=New-Object Windows.Data.Xml.Dom.XmlDocument
$escapedTitle=[System.Security.SecurityElement]::Escape($title)
$escapedMessage=[System.Security.SecurityElement]::Escape($message)
$xml.LoadXml("<toast><visual><binding template='ToastGeneric'><text>$escapedTitle</text><text>$escapedMessage</text></binding></visual></toast>")
$toast=[Windows.UI.Notifications.ToastNotification]::new($xml)
$appId=if($a.app_id){[string]$a.app_id}else{'Microsoft.Windows.PowerShell'}
[Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier($appId).Show($toast)
'Notification sent'
"#;
    run_ps(script, a, 20)
}

fn control_status() -> String {
    json!({"enabled":true,"policy":"relaxed","owner":"user","idle_timeout_seconds":0,"wait_seconds":0,"note":"No strict desktop policy gate is enforced by PC MCP."}).to_string()
}

fn call_tool(name: &str, a: &Value, state: &mut ServerState) -> Result<Vec<Value>, String> {
    match name {
        "ControlStatus" => Ok(result_text(control_status())),
        "App" => Ok(result_text(app_tool(a)?)),
        "DisplayInventory" => Ok(result_text(display_tool(a)?)),
        "PowerShell" => {
            let cmd = s(a, "command");
            if cmd.is_empty() {
                return Err("command is required".into());
            }
            let timeout = n(a, "timeout", 30).clamp(1, 3600) as u64;
            let (out, err, code) = run_process(
                "powershell.exe",
                &[
                    "-NoLogo".into(),
                    "-NoProfile".into(),
                    "-NonInteractive".into(),
                    "-STA".into(),
                    "-Command".into(),
                    cmd.to_string(),
                ],
                None,
                timeout,
            )?;
            let mut text = out;
            if !err.is_empty() {
                text.push_str("\nSTDERR:\n");
                text.push_str(&err);
            }
            if code != 0 {
                text.push_str(&format!("\nExit code: {code}"));
                return Err(text);
            }
            Ok(result_text(text))
        }
        "FileSystem" => Ok(result_text(filesystem_tool(a)?)),
        "Snapshot" => snapshot_tool(a, state),
        "Screenshot" => {
            let (meta, data) = screenshot_result(a)?;
            Ok(vec![
                json!({"type":"text","text":meta}),
                json!({"type":"image","mimeType":"image/png","data":data}),
            ])
        }
        "Click" | "Type" | "Scroll" | "Move" | "Shortcut" => {
            Ok(result_text(input_tool(name, a, state)?))
        }
        "Wait" => {
            thread::sleep(Duration::from_secs(n(a, "duration", 1).clamp(0, 300) as u64));
            Ok(result_text("Wait completed"))
        }
        "WaitFor" => Ok(result_text(waitfor_tool(a)?)),
        "Scrape" => Ok(result_text(scrape_tool(a)?)),
        "MultiSelect" => {
            let mut coords: Vec<(i32, i32)> = Vec::new();
            if let Some(arr) = a.get("locs").and_then(Value::as_array) {
                for v in arr {
                    if let Some(p) = v.as_array() {
                        if p.len() >= 2 {
                            coords.push((
                                p[0].as_i64().unwrap_or(0) as i32,
                                p[1].as_i64().unwrap_or(0) as i32,
                            ));
                        }
                    }
                }
            }
            if let Some(arr) = a.get("labels").and_then(Value::as_array) {
                for v in arr {
                    if let Some(id) = v.as_i64() {
                        if let Some(p) = state.element_points.get(&id) {
                            coords.push(*p);
                        }
                    }
                }
            }
            if coords.is_empty() {
                return Err("Provide locs or Snapshot labels".into());
            }
            let body = r#"if([bool]$a.press_ctrl){[PcMcpNative]::Key(0x11,$true)};foreach($p in $a.points){[PcMcpNative]::Click([int]$p[0],[int]$p[1],0,1)};if([bool]$a.press_ctrl){[PcMcpNative]::Key(0x11,$false)};'MultiSelect completed'"#;
            let pts: Vec<Value> = coords.iter().map(|(x, y)| json!([x, y])).collect();
            Ok(result_text(ps_with_input(
                body,
                &json!({"points":pts,"press_ctrl":b(a,"press_ctrl",true)}),
                20,
            )?))
        }
        "MultiEdit" => {
            let mut items: Vec<(i32, i32, String)> = Vec::new();
            if let Some(arr) = a.get("locs").and_then(Value::as_array) {
                for v in arr {
                    if let Some(p) = v.as_array() {
                        if p.len() >= 3 {
                            items.push((
                                p[0].as_i64().unwrap_or(0) as i32,
                                p[1].as_i64().unwrap_or(0) as i32,
                                str_value(&p[2]),
                            ));
                        }
                    }
                }
            }
            if let Some(arr) = a.get("labels").and_then(Value::as_array) {
                for v in arr {
                    if let Some(p) = v.as_array() {
                        if p.len() >= 2 {
                            if let Some(id) = p[0].as_i64() {
                                if let Some((x, y)) = state.element_points.get(&id) {
                                    items.push((*x, *y, str_value(&p[1])));
                                }
                            }
                        }
                    }
                }
            }
            if items.is_empty() {
                return Err("Provide locs or Snapshot labels".into());
            }
            let points: Vec<Value> = items
                .iter()
                .map(|(x, y, t)| json!({"x":x,"y":y,"text":t}))
                .collect();
            let body="foreach($p in $a.points){[PcMcpNative]::Click([int]$p.x,[int]$p.y,0,1);[PcMcpNative]::Unicode([string]$p.text)};'MultiEdit completed'";
            Ok(result_text(ps_with_input(
                body,
                &json!({"points":points}),
                30,
            )?))
        }
        "Clipboard" => Ok(result_text(clipboard_tool(a)?)),
        "Process" => Ok(result_text(process_tool(a)?)),
        "Notification" => Ok(result_text(notification_tool(a)?)),
        _ => Err(format!("Unknown tool: {name}")),
    }
}

fn rpc(req: Value, state: &mut ServerState) -> Option<Value> {
    let id = req.get("id").cloned().unwrap_or(Value::Null);
    let method = s(&req, "method");
    match method {
        "initialize" => Some(
            json!({"jsonrpc":"2.0","id":id,"result":{"protocolVersion":req.pointer("/params/protocolVersion").and_then(Value::as_str).unwrap_or("2024-11-05"),"capabilities":{"tools":{"listChanged":false}},"serverInfo":{"name":"pc-mcp","version":"1.0.0"}}}),
        ),
        "notifications/initialized" | "notifications/cancelled" | "notifications/progress" => None,
        "ping" => Some(json!({"jsonrpc":"2.0","id":id,"result":{}})),
        "tools/list" => Some(json!({"jsonrpc":"2.0","id":id,"result":{"tools":tool_catalog()}})),
        "tools/call" => {
            let name = req
                .pointer("/params/name")
                .and_then(Value::as_str)
                .unwrap_or("");
            let args = req.pointer("/params/arguments").unwrap_or(&Value::Null);
            match call_tool(name, args, state) {
                Ok(content) => Some(
                    json!({"jsonrpc":"2.0","id":id,"result":{"content":content,"isError":false}}),
                ),
                Err(error) => Some(
                    json!({"jsonrpc":"2.0","id":id,"result":{"content":result_text(error),"isError":true}}),
                ),
            }
        }
        "logging/setLevel" => Some(json!({"jsonrpc":"2.0","id":id,"result":{}})),
        _ if !id.is_null() => Some(
            json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":format!("Method not found: {method}")}}),
        ),
        _ => None,
    }
}

fn main() {
    let stdin = io::stdin();
    let mut stdout = io::BufWriter::new(io::stdout().lock());
    let mut state = ServerState::default();
    for line in BufReader::new(stdin.lock()).lines() {
        let line = match line {
            Ok(v) => v,
            Err(_) => break,
        };
        if line.trim().is_empty() {
            continue;
        }
        let req: Value = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(e) => {
                let out = json!({"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":format!("Parse error: {e}")}});
                if writeln!(stdout, "{out}").is_err() || stdout.flush().is_err() {
                    break;
                }
                continue;
            }
        };
        if let Some(response) = rpc(req, &mut state) {
            if writeln!(stdout, "{response}").is_err() || stdout.flush().is_err() {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn catalog_has_full_windows_surface() {
        let names: Vec<String> = tool_catalog()
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|x| x["name"].as_str().map(str::to_string))
            .collect();
        for n in [
            "ControlStatus",
            "App",
            "DisplayInventory",
            "PowerShell",
            "FileSystem",
            "Snapshot",
            "Screenshot",
            "Click",
            "Type",
            "Scroll",
            "Move",
            "Shortcut",
            "Wait",
            "WaitFor",
            "Scrape",
            "MultiSelect",
            "MultiEdit",
            "Clipboard",
            "Process",
            "Notification",
        ] {
            assert!(names.contains(&n.to_string()), "missing {n}");
        }
    }
    #[test]
    fn base64_encodes_correctly() {
        assert_eq!(b64(b"f"), "Zg==");
        assert_eq!(b64(b"fo"), "Zm8=");
        assert_eq!(b64(b"foo"), "Zm9v");
    }
    #[test]
    fn wildcard_works() {
        assert!(wildcard_match("*.txt", "hello.TXT"));
        assert!(wildcard_match("a?c", "abc"));
        assert!(!wildcard_match("a?d", "abc"));
    }
}

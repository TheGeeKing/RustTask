# SnapTask

A task manager for Windows that opens almost instantly, even on a busy machine. Native Win32, written in Rust, with one dependency (`windows-sys`).

## Features

- **Processes**: apps and background processes in trees, with group totals for CPU, memory, I/O and GPU
- **Performance**: 60-second graphs for CPU, memory and GPU
- **Startup**: enable or disable the programs that start at sign-in
- **Details**: every process in a flat, sortable list
- **Services**: view, start and stop
- Search by name, PID or service
- End a process or its whole tree; processes Windows can't run without are refused
- Global hotkey, tray icon and an optional "Start with Windows"
- Follows the Windows light or dark setting

## Build

Needs 64-bit Windows 10 or later and Rust 1.88 or later with the MSVC toolchain.

```powershell
cargo build --release
```

Run the tests with `cargo test`. They only end processes they started themselves.

## Shortcuts

| Keys | Action |
|---|---|
| Win+Shift+Esc | Show or hide (Ctrl+Shift+F12 if another app has it) |
| Ctrl+Tab | Next tab |
| Ctrl+F, or just type | Search |
| Left / Right | Close or open a group |
| Del / Shift+Del | End task / end tree |
| Esc | Clear the search, then hide |

Closing the window keeps SnapTask in the tray. Right-click its icon to exit.

## Limits

- Most services, elevated processes and all-user startup entries need SnapTask to run as administrator.
- I/O counts everything a process reads and writes, not only disk.
- Startup entries of Microsoft Store apps are not listed.

## Options

- `--hidden`: start in the tray
- `--timing`: print how long the first paint took

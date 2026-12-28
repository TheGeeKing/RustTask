# RustTask

A task manager for Windows that opens almost instantly, even on a busy machine. Native Win32, written in Rust, with two dependencies (`windows-sys`, and `minisign-verify` for updates).

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/processes-dark.png">
  <img alt="The Processes tab: a cargo build open as a process tree, with CPU, memory, I/O and GPU usage" src="assets/screenshots/processes-light.png">
</picture>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/performance-dark.png">
  <img alt="The Performance tab: a 60-second CPU graph beside memory, disks, network and GPU" src="assets/screenshots/performance-light.png">
</picture>

<details>
<summary>Details, Services, Startup and Users</summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/details-dark.png">
  <img alt="The Details tab: every process with its PID, user name, usage and description" src="assets/screenshots/details-light.png">
</picture>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/services-dark.png">
  <img alt="The Services tab: services with their PID, status and group" src="assets/screenshots/services-light.png">
</picture>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/startup-dark.png">
  <img alt="The Startup tab: programs that start at sign-in, enabled or disabled" src="assets/screenshots/startup-light.png">
</picture>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/users-dark.png">
  <img alt="The Users tab: what each signed-in user takes up" src="assets/screenshots/users-light.png">
</picture>

</details>

## Features

- **Processes**: apps, background and Windows processes in trees, with status and group totals for CPU, memory, I/O and GPU
- **Performance**: 60-second graphs for CPU (whole or per logical processor), memory, and every disk, network connection and GPU
- **Power**: about how much the PC draws, on its own page of the Performance tab
- **Startup**: enable or disable the programs that start at sign-in
- **Users**: what each signed-in user takes up; disconnect or sign off
- **Details**: every process in a flat, sortable list; set priority and processor affinity
- **Services**: view, start, stop and restart
- Search by name, PID or service
- See the chain of programs that started a process, from its right-click menu
- End a process or its whole tree; processes Windows can't run without are refused
- Create dump files, open file locations and properties, search online, run a new task
- Choice of update speed, always on top, hide when minimized
- Opens with Ctrl+Shift+Esc in place of Task Manager
- Starts with Windows, in the tray
- Follows the Windows light or dark setting
- Updates itself from signed releases

## Updates

Shortly after it starts and then once a day, RustTask asks GitHub for the latest release. It installs a newer one only if its [minisign](https://jedisct1.github.io/minisign/) signature matches the key built into the program, and switches to it at the next start. Options > Update automatically turns this off; Options > Check for updates looks right away. Debug builds never update.

To check a download yourself:

```powershell
minisign -V -p minisign.pub -m rusttask.exe
```

## Build

Needs 64-bit Windows 10 or later and Rust 1.88 or later with the MSVC toolchain.

```powershell
cargo build --release
```

Run the tests with `cargo test`. They only end processes they started themselves. Debug builds keep their own settings and run beside an installed copy.

### Screenshots

The screenshots above use mock data from [src/mock.rs](src/mock.rs). After changing the window, retake them (needs PowerShell 7.6 or later):

```powershell
pwsh scripts/screenshots.ps1
```

Add `-Tab Processes -Theme dark` to retake just that one. To click through the mock data yourself, set `RUSTTASK_MOCK` to `light` or `dark` and run a debug build.

## Shortcuts

| Keys | Action |
|---|---|
| Ctrl+Shift+Esc | Show or hide, in place of Task Manager |
| Win+Shift+Esc | Show or hide (Ctrl+Shift+F12 if another app has it) |
| Ctrl+Tab | Next tab |
| Ctrl+F, or just type | Search |
| Left / Right | Close or open a group |
| F5 | Refresh now |
| Alt+F, Alt+O, Alt+V | Open a menu |
| Del / Shift+Del | End task / end tree |
| Esc | Clear the search, then hide |

Closing the window keeps RustTask in the tray. Right-click its icon to exit.

RustTask takes Ctrl+Shift+Esc while it runs, and adds itself to the programs that start with Windows the first time you open it, unless it is in the temporary folder. Both can be turned off under Options. If you move the program, start it once from its new place, and Windows will start it from there.

## Limits

- Most services, elevated processes and all-user startup entries need RustTask to run as administrator.
- Ctrl+Shift+Esc still opens Task Manager while a program that runs as administrator has the focus, unless RustTask does too. Ctrl+Alt+Del and the taskbar menu always lead to Task Manager.
- I/O counts everything a process reads and writes, not only disk.
- Power is approximate. Graphics cards report theirs through their driver; some, such as Intel's, count only the chip and not the rest of the card. The processor, with any graphics inside it, is measured only where Windows 11 has an energy meter for it; otherwise it is estimated from its name, load and clock speed. Disks count by how busy they are, and the remaining parts with typical figures. A laptop running on battery shows what the battery measures instead, if it does. External screens are not included, nor are cards whose driver reports nothing.
- There is no network column, startup impact or app history: Windows only gives those to administrators.
- Without administrator rights, the user names of system processes stay empty.
- Startup entries of Microsoft Store apps are not listed.
- An update needs write access to the folder RustTask is in. In Program Files, that means running it as administrator.

## Options

- `--hidden`: start in the tray
- `--timing`: print how long the first paint took

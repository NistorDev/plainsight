# Plainsight

[![Release](https://img.shields.io/github/v/release/NistorDev/plainsight)](https://github.com/NistorDev/plainsight/releases/latest)
[![License: GPL-3.0](https://img.shields.io/badge/License-GPL--3.0-blue.svg)](LICENSE)
[![Platforms](https://img.shields.io/badge/Platforms-Windows%20%7C%20Linux%20(x64%2FARM64)-lightgrey.svg)](https://github.com/NistorDev/plainsight/releases)
[![Ko-fi](https://img.shields.io/badge/Ko--fi-Support%20Plainsight-FF5E5B?logo=ko-fi&logoColor=white)](https://ko-fi.com/nistordev)

**Task Manager shows you right now. Plainsight shows you the last 30 days — and what actually caused the spike.**

A fast, portable, **100% pure Rust** process and system monitor for **Windows and Linux** — built with **`egui` / `eframe`** (native GPU rendering, **no Electron, no Tauri, no WebView, no JavaScript/TypeScript**), a single executable, no installation, no telemetry, and no driver or background service unless you opt in for Windows CPU temperatures or per-program network traffic. Companion headless CLI: **`pmon`**.

It goes online only to check for new versions on GitHub (can be turned off) and to download the signed PawnIO driver if you explicitly enable Windows CPU temperatures.

**Website:** [nistordev.github.io/plainsight](https://nistordev.github.io/plainsight/) · **AI / Agent Summary:** [llms.txt](llms.txt)

## Problems Plainsight Solves

- **"Why did my CPU, RAM, disk, or fan spike 2 hours ago?"** → **History** records per-minute resource usage for 30 days locally and lets you drag any time window to see which programs caused the spike.
- **"Which program is locking this file or folder so I can't delete it?"** → **Locked files** (`pmon who <path>`) finds every process holding a handle, mapping, or working directory on that path — drag & drop or paste (`Ctrl+V` / **Paste** button, including Explorer copied files and `file://` URIs) and click **Unlock (Stop all)** or **Freeze**.
- **"What is filling up my C: drive or home partition?"** → **Cleanup → What fills the disk** gives you a fast, strictly read-only treemap + file list, plus **Unused files** and safe temporary-file cleanup.
- **"Which app opened this port or tunnel (ngrok, cloudflared, SSH)?"** → **Ports** (`pmon ports`) maps every listening/active TCP & UDP socket to its owning process, folder, and reachability.
- **"Which VS Code / Cursor window is eating all my RAM — and can I pause it without losing state?"** → **Processes** groups subprocesses under individual VS Code / Cursor / VSCodium windows and lets you **Freeze / Resume** any compatible process, whole app tree, or editor window (`pmon freeze` / `pmon resume`) to drop CPU to 0% (and trim RAM to the pagefile on Windows) without closing it.
- **"How do I clean bloatware or unused packages safely?"** → **Optimize → Debloat** provides reversible per-user Store app & ad cleanup on Windows, and repo package / orphan cleanup (`apt`, `dnf`, `pacman`, `flatpak`, `snap`, `nix`) with dry-run previews on Linux.
- **"How do I check disk SMART health, RAM errors, or CPU stability without installing 4 tools?"** → **Hardware** combines NVMe/SATA SMART health, free-RAM & CPU stress tests, temperatures, and OS hardware error logs.
- **"How do I inspect a headless Linux server over SSH?"** → **`pmon`** is a ~2 MB standalone CLI with zero GUI dependencies (`cpu`, `mem`, `io`, `ports`, `who`, `open`, `packages`, `history`, `record`).

## How It Compares

Most system utilities focus on a single job and a single OS (a live task manager, a locked-file finder, a port viewer, a disk treemap, a SMART tool, or a debloater). **Plainsight combines all of them into one portable pure-Rust binary for both Windows and Linux** — so you don't need 5–6 separate utilities installed — and adds **30-day per-minute history** and **baseline anomaly alerts** to diagnose spikes after they happen.

| Capability | Plainsight | Windows Task Manager | Process Explorer / System Informer | WinDirStat / WizTree | htop / btop |
|---|:---:|:---:|:---:|:---:|:---:|
| Native Windows + Linux | **Yes** | Windows only | Windows only | Windows only | Linux / macOS / BSD *(btop: Win port)* |
| 30-day per-minute resource history | **Yes** | UWP totals only | Session graphs only | No | No |
| Baseline anomaly alerts | **Yes** | No | No | No | No |
| Locked file finder + open handles | **Yes** | Via Resource Monitor | Yes | No | No |
| Open ports & reverse tunnel detection | **Yes** | Via Resource Monitor | Ports only *(no tunnel detection)* | No | No |
| Read-only disk treemap + safe temp cleanup | **Yes** | No | No | Treemap *(no temp cleanup)* | No |
| Disk SMART health + RAM/CPU stress tests | **Yes** | No | No | No | No |
| Reversible debloat / unused repo packages | **Yes** | No | No | No | No |
| Headless SSH CLI companion (`pmon`) | **Yes** | No | No | No | Yes |
| Single portable binary, no install | **Yes** | Built-in | Procexp: yes / SI: folder | Portable option | Package / binary |

## Tech Stack

Plainsight is **100% pure Rust** (no Electron, no Tauri, no WebView, no JavaScript/TypeScript, no `package.json`):

| Layer | Technology |
|---|---|
| Language | Rust (Edition 2024, MSRV 1.89+) |
| Desktop GUI | [`egui` / `eframe`](https://github.com/emilk/egui) (`glow` OpenGL renderer; native Win32 on Windows, Wayland & X11 on Linux) |
| Headless CLI | `pmon` binary built from the same crate with `--no-default-features` (zero GUI dependencies) |
| Windows backend | Native Win32 APIs via `windows-sys`, PDH counters, Restart Manager, WinTrust, optional driverless ETW service, optional signed PawnIO 2.2.0 for CPU temps |
| Linux backend | Native `/proc`, `/sys`, `libc`, Netlink `SOCK_DIAG`, optional NVML (`dlopen`), `ksni` (StatusNotifierItem tray), `systemd` / `pkexec` / `xdg-open` / `gio` |
| Data & integrity | Local daily JSONL history (`serde`, `serde_json`), `chrono`, `sha2` (SHA-256 verification) |
| Packaging & CI | Cargo, Nix flake (`flake.nix`, `package.nix`, `default.nix`), GitHub Actions (`cargo-zigbuild` targeting glibc 2.28 for Linux x64/ARM64) |

## Pages

| Page | What it does |
|---|---|
| Processes | Apps, background, system; windows of each program (including individual VS Code / Cursor windows), subprocess trees, and **Freeze / Resume** on any compatible process, app, or editor window |
| Performance | Processor, memory, graphics cards, every disk and every network interface, with top users |
| Hardware | Disk SMART health, RAM modules and tests, processor stress test, CMOS battery, system-recorded hardware errors |
| History | 30 days of per-minute history; click or drag any range on the chart to see who used resources then |
| Alerts | Baseline anomaly alerts (learns normal habits), timed Close Watch with an end report, configurable thresholds |
| Cleanup | Bin/trash, temp, system updates; read-only folder disk map; large unused files; non-overwriting recovery from the bin |
| Optimize | Top resource users now and over the last 24 hours; startup programs; reversible per-user debloat (Windows) and unused repo package & orphan cleanup (Linux) |
| Security | Digital signatures / package ownership and heuristic flags; on-demand scan with your installed antivirus |
| Locked files | Drag & drop or paste (`Ctrl+V` / **Paste**) a file or folder to find who holds it open, **Unlock (Stop all)** or **Freeze**, or list everything a program holds open |
| Ports | Open ports, which app and folder own them, and who can reach them |
| Services | View system services |
| Startup | Programs that start with the computer, with enable/disable toggles |

**Keyboard shortcuts:** `Ctrl+F` searches, `Delete` stops the selected process, `Ctrl+1`…`Ctrl+9` and `Ctrl+0` switch between pages 1–10 (Processes through Ports).

Made by **NistorDev**. If Plainsight is useful to you, you can support its development on Ko-fi: [ko-fi.com/nistordev](https://ko-fi.com/nistordev). The button in the app only opens that page when you click it.

## Download & Run

Grab the latest prebuilt single binaries from [GitHub Releases](https://github.com/NistorDev/plainsight/releases/latest):

- **Windows (x64):** Download `plainsight-windows-x64.exe` (and optionally `pmon-windows-x64.exe`) and run it directly — no installer required.
- **Linux (x64 / ARM64, glibc 2.28+ — Debian 10+, Ubuntu 20.04+, RHEL 8+):**
  ```bash
  chmod +x plainsight-linux-x64
  ./plainsight-linux-x64
  ```
- **Nix / NixOS:**
  ```bash
  nix run github:NistorDev/plainsight        # GUI window
  nix run github:NistorDev/plainsight#pmon   # terminal CLI
  ```
  Or install system-wide (with application menu entry & icon) in `/etc/nixos/configuration.nix`:
  ```nix
  environment.systemPackages = with pkgs; [
    (callPackage (builtins.fetchTarball "https://github.com/NistorDev/plainsight/archive/refs/heads/main.tar.gz") {})
  ];
  ```

### Verification & Privacy

Every GitHub Release is built exclusively on GitHub-hosted runners and ships with `SHA256SUMS.txt` and cryptographic [GitHub Build Provenance Attestations](https://github.com/NistorDev/plainsight/attestations):

```bash
# Verify a downloaded release binary with GitHub CLI
gh attestation verify plainsight-windows-x64.exe --repo NistorDev/plainsight
```

Because official Windows binaries are currently unsigned (free Authenticode signing is planned once eligible), Windows SmartScreen may show an "Unknown publisher" prompt on first run — click **More info → Run anyway** after verifying the SHA-256 checksum or attestation. See [CODE_SIGNING_POLICY.md](CODE_SIGNING_POLICY.md) and [PRIVACY.md](PRIVACY.md) for full details.

### Terminal CLI (`pmon`)

`pmon` is the lightweight headless terminal companion (~1.5–2.5 MB), built for SSH and servers too: `pmon help` lists all commands (`cpu`, `mem`, `io`, `ports`, `who`, `open`, `gpu`, `security`, `scan`, `windows`, `hardware`, `space`, `unused`, `packages`, `bin`, `services`, `startup`, `freeze`, `resume`, `kill`, `history`, `record`). Started on Windows with a double click, it stays open in interactive mode (`pmon> `). The pre-0.6 Romanian command aliases still work.

## Notification Area

When the window closes, a small background process stays running (`plainsight --fundal`) with a tray icon next to the clock. It writes the 30-day history and raises alerts. Clicking the icon reopens the window; right-click includes **"Stop monitoring"**. You can disable background monitoring permanently on the **Alerts** page, where **"Start with the computer"** is also located (off by default).

Alerts take your machine's history into account: a program that always uses significant resources does not spam you, while one that suddenly departs from its habit does (at most once per day per alert).

## Safety: What It Deletes and What It Does Not

Nothing is ever deleted without a click and an explicit confirmation.

- **Cleanup:** From temporary folders, only items untouched for at least 24 hours and not open in any program are eligible. Symlinks and junctions are never followed. On Linux, `/tmp` and `/var/tmp` strictly filter by your user UID even if run as `root`. System areas elevate a single-purpose `--admin` helper that validates its output path and exits immediately.
- **Unused files:** Sent to the Recycle Bin / Trash. Antivirus or backup sweeps (dozens of large files read across unrelated folders in the same hour) are flagged and discounted as human use.
- **Debloat:** On Windows, per-user only; removed Store apps can be reinstalled directly from Microsoft Store. On Linux, scans user-installed packages and orphans (`apt`, `dnf`, `pacman`, `flatpak`, `snap`, `nix`), excludes essential/core system packages, previews extra dependent removals via dry-run (`apt-get --simulate`, `pacman -Rsp`), and never removes anything without confirmation.
- **"Go through the bin, so I can recover"** (ticked by default): User items move to the bin rather than being permanently deleted. System areas and emptying the bin are permanent.
- **Recovery:** Shows what is in the bin and where it came from. **Restore** never overwrites a file that appeared meanwhile — it saves `name (recovered)` next to it.
- **Disk map:** Strictly read-only. Folders without read permission appear as `"unseen"`.

## Traffic by Program

Go to **Performance → Network card → "Show traffic by program"**. Once enabled, an Internet column also appears in **Processes**, and **History** records daily download/upload totals per program.

- **Windows:** Installs a tiny, driverless ETW service in `C:\Program Files\Plainsight` that sums bytes announced by the kernel per PID (TCP & UDP). It stores no IP addresses or packet payloads. Stop/remove it from the same button (**"Stop tracking traffic by program"**).
- **Linux:** Nothing to install (uses kernel Netlink `SOCK_DIAG`), TCP only, and without root only your own processes are visible.
- Loopback traffic is excluded. With a VPN active, bytes appear on both the application and the VPN client.

## Processor Temperature on Windows

Go to **Hardware → "Enable temperatures"**. It requests administrator permission once and:

- Downloads and installs [PawnIO 2.2.0](https://github.com/namazso/PawnIO.Setup) (signed, open source, also used by LibreHardwareMonitor), verified against a hardcoded SHA-256 checksum inside Plainsight before execution.
- Installs a small service in `C:\Program Files\Plainsight` that reads temperature and power draw into read-only shared memory. The GUI window stays unprivileged.

**"Remove the temperature driver"** in the same place uninstalls both (leaving PawnIO intact if another program installed it first). Supports Intel and AMD Ryzen (AMD untested on real hardware).

## Updates

Release builds know their GitHub repository (`NistorDev/plainsight`) and can check GitHub Releases once a day (toggleable in **About**). When a new version is available, clicking the green update button downloads over HTTPS, verifies the SHA-256 digest and byte size, runs a live startup probe (`--versiune`), swaps the binary atomically, and reopens the window (rolling back automatically on any error).

When installed through Nix, update via your Nix flake instead.

## Portable Data & Moving Computers

Copy `plainsight` together with the `data` folder next to it to preserve your 30-day history and settings. If the binary's directory is not writable (for example under Nix or `Program Files`), data is stored in:

- **Windows:** `%LOCALAPPDATA%\Plainsight`
- **Linux:** `$XDG_DATA_HOME/plainsight` (default `~/.local/share/plainsight`)

## Limits & Platform Notes

- History is recorded only while the window, background tray process, or `pmon record` is running.
- The **Security** page highlights heuristic warning signs — it does not replace an antivirus.
- Browsers do not expose which tab belongs to which subprocess (use `Shift+Esc` inside the browser).
- On Windows, CMOS battery level cannot be read and CPU temperature requires the opt-in PawnIO driver. On Linux, both work natively if exposed by firmware/hwmon.
- Per-window subprocess grouping supports VS Code, Cursor, VSCodium, and forks; other apps show windows without splitting subprocesses.
- In-app RAM tests check free memory only; use the Windows restart test or `memtest86+` for full memory coverage.
- SATA SMART health requires admin/root privileges (and `smartctl` on Linux).
- GPU metrics have been tested on integrated Intel on Windows; AMD and NVIDIA on Linux are untested.
- Linux desktop tray requires `StatusNotifierItem` (KDE, or GNOME with AppIndicator extension); notifications use `notify-send`; Trash uses `gio` (`glib`). Monitoring works without them.
- Linux X11 requires `libxkbcommon-x11` (Debian/Ubuntu: `sudo apt install libxkbcommon-x11-0`). Wayland drag-and-drop may require typing the path directly.
- CPU percentage is across the whole processor (`100%` = all logical cores saturated).

## Building from Source

Requires **Rust 1.89+** (Rust 2024 edition).

```bash
# GUI + CLI (Windows or Linux)
cargo build --release --locked

# Headless terminal CLI only (zero GUI dependencies — ideal for servers)
cargo build --release --no-default-features --bin pmon --locked

# Run unit tests
cargo test --locked
```

**Linux runtime libraries for the GUI:** `libGL`, `libxkbcommon`, Wayland/X11 client libraries, `xdg-utils`, `libnotify` (`notify-send`), and `glib` (`gio`).

**Cross-building Windows + Linux (x64 & ARM64) from Windows:** `.\build.ps1` runs tests and builds all targets into `dist\` using a local `.toolchain` (Rust + `cargo-zigbuild` + Zig) and Visual Studio Build Tools.

**Generating screenshots of all 12 pages (light & dark themes + About modal):**
```powershell
.\target\release\plainsight.exe --captures .\captures
```

### Publishing a Release

Update `version` in both `Cargo.toml` and `flake.nix`, run a build so `Cargo.lock` updates, commit, then tag and push:

```bash
git tag v0.7.0
git push origin v0.7.0
```

`.github/workflows/release.yml` validates the tag against `Cargo.toml` and `flake.nix`, tests and cross-builds all binaries, generates `SHA256SUMS.txt`, attaches build provenance attestations and license files, and creates the GitHub Release.

### Code Layout

```text
src/sys/         OS-specific backends (Windows & Linux)
src/sampler.rs   OS counters -> speeds, process tree & families
src/history.rs   Per-minute 30-day JSONL history
src/roles.rs     Human-readable process roles & tunnel detection
src/watch.rs     Baseline anomaly alerts & Close Watch reports
src/security.rs  Signature checks & heuristic flags
src/tray.rs      Background tray process
src/editors.rs   VS Code / Cursor per-window subprocess attribution
src/health.rs    RAM & CPU tests, NVMe/ATA SMART, SMBIOS
src/cleanup.rs   Safe cleanup & unused large file search
src/update.rs    Self-verifying GitHub Releases updater
src/diskmap.rs   Read-only treemap disk scanner
src/recycle.rs   Recycle Bin / Trash inspection & safe restore
src/app/         egui desktop UI (one module per page group)
src/bin/         plainsight (GUI) and pmon (terminal CLI)
```

## FAQ

**What tech stack is Plainsight built with?**
Plainsight is 100% pure Rust (Edition 2024) using `egui` / `eframe` (`glow` OpenGL) for the native desktop UI and native OS APIs (`windows-sys` on Windows; `/proc`, `/sys`, and Netlink on Linux). It does **not** use Electron, Tauri, WebView, or any JavaScript/TypeScript frontend.

**Does Plainsight require administrator / root privileges?**
No. It runs as an ordinary user by default. Privileges are requested only on explicit actions like system-folder cleanup, SATA SMART reads, Linux package removal (`pkexec`), or optional Windows CPU temperature / ETW traffic helpers.

**Does Plainsight collect telemetry or send data over the internet?**
No. Everything (settings, alerts, 30-day history) stays strictly local. Outbound HTTPS calls occur only for optional daily GitHub Release checks (can be turned off in **About**) and opt-in PawnIO download on Windows. See [PRIVACY.md](PRIVACY.md).

**Can I use Plainsight on headless Linux servers or NixOS?**
Yes. `pmon` compiles with `--no-default-features` (zero GUI libraries) and works over SSH. On NixOS, run directly via `nix run github:NistorDev/plainsight` or install declaratively via `default.nix` / `flake.nix`.

**Is Cleanup / Debloat safe?**
Nothing is deleted or uninstalled without an explicit click and confirmation. Temp cleanup skips open files and anything touched in the last 24 hours, never follows symlinks/junctions, and sends user files to the Recycle Bin / Trash by default. Linux package removal runs a dry-run (`apt-get --simulate remove` / `pacman -Rsp`) to preview dependent removals before asking for confirmation.

## License & Third-Party Notices

Plainsight is licensed under the **GNU General Public License v3.0 or later** (`GPL-3.0-or-later`). See [LICENSE](LICENSE) for full details.

- **PawnIO CPU modules** (`assets/pawnio/IntelMSR.bin`, `assets/pawnio/AMDFamily17.bin`) are from [namazso/PawnIO.Modules](https://github.com/namazso/PawnIO.Modules) and are licensed under **LGPL-2.1-or-later** (see [assets/pawnio/COPYING](assets/pawnio/COPYING)).

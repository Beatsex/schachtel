# Troubleshooting

Install problems, plugin not showing up, crashes. If nothing here helps, open an
[issue form](https://github.com/Beatsex/schachtel/issues/new/choose) and attach what is listed under
"What to attach to a bug report".

## Windows: SmartScreen warns about the installer

The installer is not signed yet. On "Windows protected your PC", click **More info**, then
**Run anyway**.

## macOS: "can't be opened" or "is damaged"

The beta is signed ad-hoc and not notarized by Apple, so Gatekeeper blocks files downloaded from the
internet until the quarantine flag is removed.

- `install.command` refuses to open: right-click it, choose **Open**, then **Open** again.
- The standalone app is blocked on first start: right-click `schachtel.app`, choose **Open**.
- "schachtel is damaged and can't be opened", or a DAW refuses the plugin: clear the flag in Terminal.
  `install.command` does this for you; by hand:

```bash
xattr -dr com.apple.quarantine ~/Library/Audio/Plug-Ins/CLAP/schachtel.clap
xattr -dr com.apple.quarantine ~/Library/Audio/Plug-Ins/VST3/schachtel.vst3
xattr -dr com.apple.quarantine ~/Library/Audio/Plug-Ins/Components/schachtel.component
xattr -dr com.apple.quarantine ~/Applications/schachtel.app
```

Then restart your DAW.

## Plugin is missing after a rescan

Where the files must be:

| Format | Windows | macOS | Linux |
|---|---|---|---|
| CLAP | `C:\Program Files\Common Files\CLAP\schachtel.clap` | `~/Library/Audio/Plug-Ins/CLAP/` | `~/.clap/` |
| VST3 | `C:\Program Files\Common Files\VST3\schachtel.vst3` | `~/Library/Audio/Plug-Ins/VST3/` | not provided |
| Audio Unit | not available | `~/Library/Audio/Plug-Ins/Components/` | not available |

**The VST3 and the Audio Unit load `schachtel.clap` at runtime.** If the CLAP is missing, they do not
load. Keep all of them installed.

Per host:

- **Ableton Live:** Settings → Plug-Ins → turn on "Use VST3 Plug-In System Folders" (and "Use Audio
  Units" on macOS) → Rescan. The plugin is under Plug-Ins → beatsexuell → schachtel. Live loads
  VST3 and AU, not CLAP.
- **FL Studio:** open the Plugin Manager (Options → Manage plugins), check that the VST3 folder is in
  the scan paths, then "Find installed plugins" (a full rescan if needed). CLAP needs FL Studio 2024
  or newer.
- **Logic Pro (Audio Unit):** Logic validates Audio Units on start. Restart Logic; if schachtel is not
  listed, open Logic → Settings → Plug-in Manager and rescan or reset it. You can also run the
  validator yourself: `auval -v aumu Scht Btsx`. Attach its output to a bug report if it fails.
- **Bitwig, Reaper, Studio One:** use the CLAP. Rescan from the plugin settings (Reaper: Preferences →
  Plug-ins → CLAP → Re-scan). Studio One needs 6.5 or newer.
- **Cubase:** VST3. Rescan in Plug-in Manager (Studio → VST Plug-in Manager).

## Crash reports

If your DAW crashes, the operating system usually keeps a report.

**Windows**

- Event Viewer → Windows Logs → Application: look for an "Application Error" entry at the time of the
  crash that names your DAW or `schachtel`.
- Crash dumps (if enabled): `%LOCALAPPDATA%\CrashDumps`.
- Windows Error Reporting files: `%PROGRAMDATA%\Microsoft\Windows\WER\ReportArchive`.

**macOS**

- `~/Library/Logs/DiagnosticReports` holds `.ips` / `.crash` reports named after the app that crashed.
- Console.app → Crash Reports shows the same files.

## Turn on schachtel's log file

schachtel's plugin framework (nih-plug) writes log messages and panic messages through a logger that is
controlled by the `NIH_LOG` environment variable. Per `vendor/nih-plug/src/wrapper/util.rs`, set it to:

- `stderr`: always log to standard error,
- `windbg` (Windows only): log with `OutputDebugString()`, readable in a debugger or a tool such as
  DebugView,
- a file path: output is appended to that file, which is created if necessary.

Without `NIH_LOG`, it logs to standard error (or to the debugger on Windows if one is attached). Release
builds log at Info level. The logger is set up when the plugin loads (CLAP, VST3) or the standalone
starts.

The variable has to exist in the DAW's environment when the DAW starts, so set it first and then launch
the DAW from the same place. Examples:

```bash
# macOS / Linux (Terminal)
NIH_LOG=$HOME/schachtel.log /Applications/YourDAW.app/Contents/MacOS/YourDAW
```

```powershell
# Windows (PowerShell)
$env:NIH_LOG = "$env:USERPROFILE\schachtel.log"
& "C:\Path\To\YourDAW.exe"
```

For the standalone app on macOS, launch its binary the same way:
`NIH_LOG=$HOME/schachtel.log ~/Applications/schachtel.app/Contents/MacOS/schachtel-standalone`.

## What to attach to a bug report

Use the [issue forms](https://github.com/Beatsex/schachtel/issues/new/choose). Please include:

- schachtel version (from the installer or zip name) and plugin format (CLAP, VST3, AU or standalone),
- operating system and version, CPU (Intel, AMD or Apple silicon),
- DAW and version,
- steps to reproduce, and whether it happens with a fresh instance and the Init preset,
- for a crash: the crash report from the section above, and the `NIH_LOG` file if you made one,
- if a preset is involved: the `.schachtel` file.

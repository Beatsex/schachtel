; Inno Setup 6 script for schachtel (Windows x64)
; Build via: scripts\build_windows_installer.ps1

#ifndef AppVersion
  #define AppVersion "0.1.0"
#endif

#define AppName "schachtel"
#define AppPublisher "beatsexuell"
#define AppURL "https://github.com/Beatsex/schachtel"
#define AppExeName "schachtel-standalone.exe"

[Setup]
AppId={{8E9D5C4B-4E12-4F87-9C31-7A6B2D9E4A10}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
AppPublisher={#AppPublisher}
AppPublisherURL={#AppURL}
AppSupportURL={#AppURL}
AppUpdatesURL={#AppURL}
DefaultDirName={autopf}\{#AppName}
DefaultGroupName={#AppName}
DisableProgramGroupPage=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
PrivilegesRequired=admin
OutputDir=..\..\target\installer
OutputBaseFilename=schachtel-setup-{#AppVersion}-x86_64
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern
UninstallDisplayName={#AppName} {#AppVersion}
ChangesAssociations=no

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"
Name: "german"; MessagesFile: "compiler:Languages\German.isl"

[Types]
Name: "full"; Description: "Full installation (VST3, CLAP, Standalone, Import CLI)"
Name: "plugins"; Description: "Plugins only (VST3 + CLAP)"
Name: "custom"; Description: "Custom installation"; Flags: iscustom

[Components]
Name: "vst3"; Description: "VST3 Plugin (C:\Program Files\Common Files\VST3\schachtel.vst3, also installs the CLAP it loads)"; Types: full plugins custom
Name: "clap"; Description: "CLAP Plugin (C:\Program Files\Common Files\CLAP\schachtel.clap)"; Types: full plugins custom
Name: "standalone"; Description: "Standalone Application (schachtel-standalone.exe)"; Types: full custom
Name: "cli"; Description: "Preset Importer CLI (schachtel-import.exe for .vital / .SerumPreset)"; Types: full custom

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Components: standalone; Flags: unchecked

[Files]
; VST3: clap-wrapper builds a single-file .vst3 (a DLL) on Windows by default;
; a bundle directory is handled too, in case the wrapper config changes.
#if DirExists(AddBackslash(SourcePath) + "..\..\target\bundled\schachtel.vst3")
Source: "..\..\target\bundled\schachtel.vst3\*"; DestDir: "{commoncf64}\VST3\schachtel.vst3"; Components: vst3; Flags: ignoreversion recursesubdirs createallsubdirs
#else
Source: "..\..\target\bundled\schachtel.vst3"; DestDir: "{commoncf64}\VST3"; Components: vst3; Flags: ignoreversion
#endif

; CLAP plugin (also installed with the VST3, which loads schachtel.clap at runtime)
Source: "..\..\target\bundled\schachtel.clap"; DestDir: "{commoncf64}\CLAP"; Components: clap or vst3; Flags: ignoreversion

; Standalone executable
Source: "..\..\target\release\schachtel-standalone.exe"; DestDir: "{app}"; Components: standalone; Flags: ignoreversion

; Preset importer CLI
Source: "..\..\target\release\schachtel-import.exe"; DestDir: "{app}"; Components: cli; Flags: ignoreversion

[Icons]
Name: "{group}\{#AppName}"; Filename: "{app}\{#AppExeName}"; Components: standalone
Name: "{group}\{cm:UninstallProgram,{#AppName}}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#AppExeName}"; Components: standalone; Tasks: desktopicon

[Run]
Filename: "{app}\{#AppExeName}"; Description: "{cm:LaunchProgram,{#StringChange(AppName, '&', '&&')}}"; Components: standalone; Flags: nowait postinstall skipifsilent unchecked

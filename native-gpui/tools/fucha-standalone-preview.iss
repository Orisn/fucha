; SPDX-License-Identifier: GPL-3.0-or-later
; This installer owns precisely its two-binary bootstrap pair and program shortcut.
; No changes to legacy MDM, the GPUI preview, browser login data, preferences or downloads.
; Uninstall removes only Fucha's own opt-in browser registration, embedded extension files,
; exact-matching per-user startup value and private restore marker.
#ifndef PreviewVersion
  #error PreviewVersion is required
#endif
#ifndef PayloadDir
  #error PayloadDir is required
#endif
#ifndef SetupOutput
  #error SetupOutput is required
#endif
  #define ProductName "Fucha Standalone Preview"
  #define ProductStem "Fucha-Standalone-Preview"

[Setup]
AppId={{93288535-BED9-49AB-B359-6A9B9B9FA6A6}
AppName={#ProductName}
AppVersion={#PreviewVersion}
AppPublisher=Fucha contributors
AppPublisherURL=https://github.com/Orisn/fucha
AppUpdatesURL=https://github.com/Orisn/fucha/releases
DefaultDirName={localappdata}\Programs\{#ProductName}
UsePreviousAppDir=yes
DisableDirPage=yes
DisableProgramGroupPage=yes
UninstallDisplayName={#ProductName}
UninstallDisplayIcon={app}\fucha-gpui.exe
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
OutputDir={#SetupOutput}
OutputBaseFilename={#ProductStem}-{#PreviewVersion}-windows-x64-setup
Compression=lzma2
SolidCompression=yes
CloseApplications=no
RestartApplications=no

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Files]
Source: "{#PayloadDir}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{autoprograms}\{#ProductName}"; Filename: "{app}\fucha-gpui.exe"; WorkingDir: "{app}"

[UninstallRun]
Filename: "{app}\fucha-gpui.exe"; Parameters: "--fucha-uninstall-cleanup"; Flags: runhidden waituntilterminated skipifdoesntexist

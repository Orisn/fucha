; SPDX-License-Identifier: GPL-3.0-or-later
; This installer owns precisely its two-binary bootstrap pair and program shortcut.
; No changes to legacy MDM, the GPUI preview, browsers, preferences or downloads.
#ifndef PreviewVersion
  #error PreviewVersion is required
#endif
#ifndef PayloadDir
  #error PayloadDir is required
#endif
#ifndef SetupOutput
  #error SetupOutput is required
#endif
#ifdef Rehearsal
  #define ProductName "Fucha Standalone Rehearsal"
  #define ProductStem "Fucha-Standalone-Rehearsal"
#else
  #define ProductName "Fucha Standalone Preview"
  #define ProductStem "Fucha-Standalone-Preview"
#endif

[Setup]
#ifdef Rehearsal
AppId={{9E1F891C-1A0B-4598-85E3-FA01B08A18CE}
#else
AppId={{93288535-BED9-49AB-B359-6A9B9B9FA6A6}
#endif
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

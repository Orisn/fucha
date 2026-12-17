; SPDX-License-Identifier: GPL-3.0-or-later
; GPUI preview only. No legacy MDM/Edge, admin privileges, or user-data removal.
#ifndef PreviewVersion
  #error PreviewVersion is required
#endif
#ifndef PayloadDir
  #error PayloadDir is required
#endif
#ifndef SetupOutput
  #error SetupOutput is required
#endif
#define PreviewName "Fucha GPUI Preview"

[Setup]
AppId={{D47E868A-BADA-457A-86C4-BFAED96DC91F}
AppName={#PreviewName}
AppVersion={#PreviewVersion}
AppPublisher=Fucha contributors
AppPublisherURL=https://github.com/Orisn/fucha
AppUpdatesURL=https://github.com/Orisn/fucha/releases
DefaultDirName={localappdata}\Programs\Fucha GPUI Preview
UsePreviousAppDir=yes
DisableDirPage=yes
DisableProgramGroupPage=yes
UninstallDisplayName={#PreviewName}
UninstallDisplayIcon={app}\fucha-gpui.exe
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
OutputDir={#SetupOutput}
OutputBaseFilename=Fucha-GPUI-Preview-{#PreviewVersion}-windows-x64-setup
Compression=lzma2
SolidCompression=yes
CloseApplications=yes
CloseApplicationsFilter=fucha-gpui.exe
RestartApplications=no

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Files]
Source: "{#PayloadDir}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{autoprograms}\Fucha GPUI Preview"; Filename: "{app}\fucha-gpui.exe"; WorkingDir: "{app}"

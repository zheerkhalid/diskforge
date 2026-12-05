; DiskForge installer (Inno Setup 6). Installs for the current user only: no administrator rights needed.

#ifndef AppVersion
  #define AppVersion "1.0.1"
#endif
; Where cargo put the build (scripts/package.ps1 passes CARGO_TARGET_DIR when it is set).
#ifndef TargetDir
  #define TargetDir "..\target"
#endif

[Setup]
AppId={{05FB2F7F-2710-420F-9DA0-704957867E2D}
AppName=DiskForge
AppVersion={#AppVersion}
AppVerName=DiskForge {#AppVersion}
AppPublisher=Zheer Khalid
AppPublisherURL=https://zheer.dev
AppSupportURL=https://github.com/zheerkhalid/diskforge
AppUpdatesURL=https://github.com/zheerkhalid/diskforge/releases
DefaultDirName={autopf}\DiskForge
DefaultGroupName=DiskForge
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir=..\dist
OutputBaseFilename=DiskForge-Setup
SetupIconFile={#TargetDir}\diskforge.ico
UninstallDisplayIcon={app}\DiskForge.exe
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes
RestartApplications=no
LicenseFile=..\LICENSE
VersionInfoVersion={#AppVersion}
VersionInfoCompany=Zheer Khalid (zheer.dev)
VersionInfoDescription=DiskForge Setup

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; 

[Files]
Source: "{#TargetDir}\release\DiskForge.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion

[Icons]
Name: "{group}\DiskForge"; Filename: "{app}\DiskForge.exe"
Name: "{group}\Uninstall DiskForge"; Filename: "{uninstallexe}"
Name: "{autodesktop}\DiskForge"; Filename: "{app}\DiskForge.exe"; Tasks: desktopicon

[Registry]
; The optional "start with Windows" entry is created by the program itself
; (Settings). Setup never creates it, but removes it on uninstall.
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: none; ValueName: "DiskForge"; Flags: dontcreatekey uninsdeletevalue

[Run]
Filename: "{app}\DiskForge.exe"; Description: "{cm:LaunchProgram,DiskForge}"; Flags: nowait postinstall skipifsilent shellexec

[UninstallRun]
Filename: "{cmd}"; Parameters: "/C taskkill /IM DiskForge.exe /F"; Flags: runhidden; RunOnceId: "KillDiskForge"

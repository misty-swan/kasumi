; Inno Setup script for Kasumi (Windows x86_64)
; Builds a per-user installer (no UAC admin prompt required) with Japanese/English UI,
; optional login autostart, clean upgrade/uninstall process termination, and silent mode.

#ifndef AppVersion
  #define AppVersion "0.3.0"
#endif

[Setup]
AppId={{8E9E7B42-4B3C-4F1D-9A2E-6F8B1C3D5E7A}
AppName=Kasumi
AppVersion={#AppVersion}
AppVerName=Kasumi {#AppVersion}
AppPublisher=Kasumi Contributors
AppPublisherURL=https://github.com/misty-swan/kasumi
AppSupportURL=https://github.com/misty-swan/kasumi/issues
AppUpdatesURL=https://github.com/misty-swan/kasumi/releases
DefaultDirName={localappdata}\Programs\Kasumi
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
OutputDir=..\..\dist
OutputBaseFilename=kasumi-setup-x86_64
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
SetupIconFile=kasumi.ico
UninstallDisplayIcon={app}\kasumi.exe
CloseApplications=yes

[Languages]
Name: "japanese"; MessagesFile: "compiler:Languages\Japanese.isl"
Name: "english"; MessagesFile: "compiler:Default.isl"

[CustomMessages]
japanese.AutoStartTask=Windows 起動時に Kasumi を自動起動する
english.AutoStartTask=Launch Kasumi automatically when Windows starts
japanese.LaunchAfterInstall=インストール完了後に Kasumi を起動する
english.LaunchAfterInstall=Launch Kasumi now

[Tasks]
Name: "autostart"; Description: "{cm:AutoStartTask}"; Flags: checkedonce

[Files]
Source: "..\..\target\release\kasumi.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\README.md"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Kasumi"; Filename: "{app}\kasumi.exe"

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "Kasumi"; ValueData: """{app}\kasumi.exe"" --daemon"; Flags: uninsdeletevalue; Tasks: autostart

[Run]
Filename: "{app}\kasumi.exe"; Description: "{cm:LaunchAfterInstall}"; Flags: nowait postinstall skipifsilent
Filename: "{app}\kasumi.exe"; Parameters: "--daemon"; Flags: nowait runhidden; Check: WizardSilent

[UninstallRun]
Filename: "{sys}\taskkill.exe"; Parameters: "/IM kasumi.exe"; Flags: runhidden; RunOnceId: "StopKasumiGracefulOnUninstall"
Filename: "{sys}\taskkill.exe"; Parameters: "/F /IM kasumi.exe"; Flags: runhidden; RunOnceId: "StopKasumiForceOnUninstall"

[Code]
function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  ResultCode: Integer;
begin
  // Attempt graceful termination first, then force-stop any straggler before replacing kasumi.exe.
  Exec(ExpandConstant('{sys}\taskkill.exe'), '/IM kasumi.exe', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
  Exec(ExpandConstant('{sys}\taskkill.exe'), '/F /IM kasumi.exe', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
  Result := '';
end;

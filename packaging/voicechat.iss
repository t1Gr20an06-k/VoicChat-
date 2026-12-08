#define AppVersion "0.3.4"
#ifdef SmokeTest
  #define InstallId "{{0CD1F255-B266-48E4-B76B-2F3746601C2A}"
  #define InstallName "VoicChat Installer Test"
  #define OutputName "VoicChat-Smoke-" + AppVersion + "-windows-x64"
#else
  #define InstallId "{{F1D39875-2203-4D21-9D10-1D6AD90733EA}"
  #define InstallName "VoicChat"
  #define OutputName "VoicChat-Setup-" + AppVersion + "-windows-x64"
#endif
[Setup]
AppId={#InstallId}
AppName={#InstallName}
AppVersion={#AppVersion}
AppPublisher=VoicChat contributors
AppPublisherURL=https://github.com/t1Gr20an06-k/VoicChat-
DefaultDirName={localappdata}\Programs\{#InstallName}
DefaultGroupName={#InstallName}
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
OutputDir=..\target\dist
OutputBaseFilename={#OutputName}
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
UninstallDisplayIcon={app}\voicechat-client.exe
CloseApplications=yes
RestartApplications=no

[Languages]
Name: "russian"; MessagesFile: "compiler:Languages\Russian.isl"
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "Создать ярлык VoicChat на рабочем столе"; Flags: unchecked

[Files]
Source: "..\target\dist\VoicChat-0.3.4-windows-x64\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{group}\VoicChat"; Filename: "{app}\voicechat-client.exe"; WorkingDir: "{app}"
Name: "{group}\VoicChat — сервер"; Filename: "{app}\voicechat-server.exe"; WorkingDir: "{app}"
Name: "{group}\Инструкция VoicChat"; Filename: "{app}\START-HERE.html"
Name: "{autodesktop}\VoicChat"; Filename: "{app}\voicechat-client.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\voicechat-client.exe"; Description: "Открыть VoicChat"; Flags: nowait postinstall skipifsilent

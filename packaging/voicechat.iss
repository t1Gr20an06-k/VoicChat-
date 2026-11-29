#define AppVersion "0.2.0"
[Setup]
AppId={{F1D39875-2203-4D21-9D10-1D6AD90733EA}
AppName=VoicChat
AppVersion={#AppVersion}
AppPublisher=VoicChat contributors
AppPublisherURL=https://github.com/t1Gr20an06-k/VoicChat-
DefaultDirName={localappdata}\Programs\VoicChat
DefaultGroupName=VoicChat
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
OutputDir=..\target\dist
OutputBaseFilename=VoicChat-Setup-{#AppVersion}-windows-x64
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
Source: "..\target\dist\VoicChat-0.2.0-windows-x64\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{group}\VoicChat"; Filename: "{app}\voicechat-client.exe"; WorkingDir: "{app}"
Name: "{group}\VoicChat — сервер"; Filename: "{app}\voicechat-server.exe"; WorkingDir: "{app}"
Name: "{group}\Инструкция VoicChat"; Filename: "{app}\START-HERE.html"
Name: "{autodesktop}\VoicChat"; Filename: "{app}\voicechat-client.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\voicechat-client.exe"; Description: "Открыть VoicChat"; Flags: nowait postinstall skipifsilent

; Inno Setup script for OpenAudioBooks.
; Build with installer\build.ps1 (uses the version from package.json).

#define MyAppName "OpenAudioBooks"
#define MyAppPublisher "YZhao196"
#define MyAppURL "https://github.com/YZhao196/OpenAudioBooks"
#ifndef MyAppVersion
  #define MyAppVersion "0.0.0"
#endif

[Setup]
AppId={{7F1B6C2E-3A44-4D0E-9C5B-0B6C9A1D2E31}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppVerName={#MyAppName} {#MyAppVersion}
AppPublisher={#MyAppPublisher}
AppPublisherURL={#MyAppURL}
AppSupportURL={#MyAppURL}
AppUpdatesURL={#MyAppURL}/releases
DefaultDirName={localappdata}\Programs\OpenAudioBooks
DefaultGroupName={#MyAppName}
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
OutputDir=..\dist
OutputBaseFilename=OpenAudioBooks-{#MyAppVersion}-setup
SetupIconFile=app.ico
UninstallDisplayIcon={app}\app.ico
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
CloseApplications=no
DisableWelcomePage=no

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "Create a desktop shortcut"; GroupDescription: "Additional icons:"; Flags: unchecked

[Files]
Source: "..\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs; Excludes: "node_modules\*,.venv\*,data\*,.git\*,.claude\*,__pycache__\*,dist\*,installer\*,*.log,.env"
Source: "app.ico"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\{#MyAppName}"; Filename: "{app}\start.cmd"; WorkingDir: "{app}"; IconFilename: "{app}\app.ico"; Comment: "Start the local audiobook reader"
Name: "{group}\Open data folder"; Filename: "{app}"
Name: "{group}\Uninstall {#MyAppName}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\start.cmd"; WorkingDir: "{app}"; IconFilename: "{app}\app.ico"; Tasks: desktopicon

[Run]
Filename: "{app}\start.cmd"; Description: "Start {#MyAppName}"; Flags: postinstall nowait shellexec skipifsilent

[Code]
function InitializeSetup(): Boolean;
begin
  Result := True;
  MsgBox(
    'OpenAudioBooks uses Node.js, Python 3.10–3.12 and ffmpeg. Make sure all three are installed and on your PATH before continuing.' + #13#10#13#10 +
    'Setup then downloads about 1.3 GB of speech packages and voices, so it needs an internet connection and a few minutes.',
    mbInformation, MB_OK);
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  ResultCode: Integer;
begin
  if CurStep = ssPostInstall then
  begin
    WizardForm.StatusLabel.Caption := 'Installing Node and Python dependencies. This can take several minutes…';
    if not Exec(
      'powershell.exe',
      '-NoProfile -ExecutionPolicy Bypass -File "' + ExpandConstant('{app}\install.ps1') + '"',
      ExpandConstant('{app}'),
      SW_SHOWNORMAL,
      ewWaitUntilTerminated,
      ResultCode) then
    begin
      MsgBox('Could not start the dependency setup. Open install.ps1 in the install folder and run it by hand.', mbError, MB_OK);
    end
    else if ResultCode <> 0 then
    begin
      MsgBox('Dependency setup did not finish. See install.log in the install folder, then run install.ps1 again.', mbError, MB_OK);
    end;
  end;
end;

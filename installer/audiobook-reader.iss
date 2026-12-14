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
ExtraDiskSpaceRequired=7000000000

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "models"; Description: "Download the speech models now (optional, about 700 MB, makes the first audiobook start immediately)"; GroupDescription: "Speech models:"
Name: "desktopicon"; Description: "Create a desktop shortcut"; GroupDescription: "Additional icons:"; Flags: unchecked

[Files]
Source: "..\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs; Excludes: "node_modules\*,.venv\*,data\*,.git\*,.github\*,.claude\*,__pycache__\*,dist\*,installer\*,tests\*,*.log,.env"
; pdfjs 4 keeps Node text extraction in legacy/ and the browser build in build/;
; only the bundled viewer, type definitions and source maps are unused.
; @napi-rs/canvas is pdfjs's optional Node renderer; the app renders pages in
; the browser and only extracts text in Node, so it is not bundled.
Source: "..\node_modules\*"; DestDir: "{app}\node_modules"; Flags: ignoreversion recursesubdirs createallsubdirs; Excludes: "@napi-rs\*,pdfjs-dist\image_decoders\*,pdfjs-dist\types\*,pdfjs-dist\web\*,pdfjs-dist\build\*.map,pdfjs-dist\legacy\build\*.map,pdfjs-dist\*.map"
Source: "vendor\node\node.exe"; DestDir: "{app}\runtime\node"; Flags: ignoreversion
Source: "vendor\ffmpeg.exe"; DestDir: "{app}\runtime\ffmpeg"; Flags: ignoreversion
Source: "vendor\python-3.11.9.nupkg"; DestDir: "{app}\runtime"; DestName: "python.nupkg"; Flags: ignoreversion
Source: "app.ico"; DestDir: "{app}"; Flags: ignoreversion

[InstallDelete]
Type: files; Name: "{app}\runtime\python-setup.exe"

[Icons]
Name: "{group}\{#MyAppName}"; Filename: "{app}\start.cmd"; WorkingDir: "{app}"; IconFilename: "{app}\app.ico"; Comment: "Start the local audiobook reader"
Name: "{group}\Open data folder"; Filename: "{app}\data"
Name: "{group}\Uninstall {#MyAppName}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\start.cmd"; WorkingDir: "{app}"; IconFilename: "{app}\app.ico"; Tasks: desktopicon

[Run]
Filename: "{app}\start.cmd"; Description: "Start {#MyAppName}"; Flags: postinstall nowait shellexec skipifsilent

[Code]
function InitializeSetup(): Boolean;
begin
  Result := True;
  MsgBox(
    'OpenAudioBooks includes its own copies of Node, ffmpeg and Python, so nothing else needs to be installed first.' + #13#10#13#10 +
    'Setup then downloads about 1.3 GB of speech packages and voices, plus 700 MB of models if you keep that option ticked. It needs an internet connection and a few minutes.',
    mbInformation, MB_OK);
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  ResultCode: Integer;
  Params: String;
begin
  if CurStep = ssPostInstall then
  begin
    Params := '-NoProfile -ExecutionPolicy Bypass -File "' + ExpandConstant('{app}\install.ps1') + '"';
    if WizardIsTaskSelected('models') then
      Params := Params + ' -PreDownloadModels';

    WizardForm.StatusLabel.Caption := 'Installing Python and the speech packages. This can take several minutes…';
    if not Exec('powershell.exe', Params, ExpandConstant('{app}'), SW_SHOWNORMAL, ewWaitUntilTerminated, ResultCode) then
    begin
      MsgBox('Could not start the dependency setup. Open install.ps1 in the install folder and run it by hand.', mbError, MB_OK);
    end
    else if ResultCode <> 0 then
    begin
      MsgBox('Dependency setup did not finish. See install.log in the install folder, then run install.ps1 again.', mbError, MB_OK);
    end;
  end;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usPostUninstall then
  begin
    if DirExists(ExpandConstant('{app}\data')) then
    begin
      if MsgBox('Also delete your uploaded books, generated audiobooks and settings?',
        mbConfirmation, MB_YESNO) = IDYES then
        DelTree(ExpandConstant('{app}\data'), True, True, True);
    end;
  end;
end;

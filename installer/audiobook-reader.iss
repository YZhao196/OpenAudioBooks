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
Name: "models"; Description: "Download the speech models now (optional, about 700 MB, makes the first audiobook start immediately)"; GroupDescription: "Speech models:"; Flags: unchecked
Name: "desktopicon"; Description: "Create a desktop shortcut"; GroupDescription: "Additional icons:"; Flags: unchecked

[Files]
Source: "..\*"; DestDir: "{app}\runtime\electron\resources\app"; Flags: ignoreversion recursesubdirs createallsubdirs; Excludes: "node_modules,.venv,data,.git,.github,.claude,__pycache__,dist,installer,tests,*.log,.env"
; pdfjs 4 keeps Node text extraction in legacy/ and the browser build in build/;
; only the bundled viewer, type definitions and source maps are unused.
; @napi-rs/canvas is pdfjs's optional Node renderer; the app renders pages in
; the browser and only extracts text in Node, so it is not bundled.
Source: "..\node_modules\*"; DestDir: "{app}\runtime\electron\resources\app\node_modules"; Flags: ignoreversion recursesubdirs createallsubdirs; Excludes: "@napi-rs,electron,@electron,pdfjs-dist\image_decoders,pdfjs-dist\types,pdfjs-dist\web,pdfjs-dist\build\*.map,pdfjs-dist\legacy\build\*.map,pdfjs-dist\*.map"
Source: "vendor\electron\*"; DestDir: "{app}\runtime\electron"; Flags: ignoreversion recursesubdirs createallsubdirs
Source: "vendor\ffmpeg.exe"; DestDir: "{app}\runtime\electron\resources\app\runtime\ffmpeg"; Flags: ignoreversion
Source: "vendor\python-3.11.9.nupkg"; DestDir: "{app}\runtime"; DestName: "python.nupkg"; Flags: ignoreversion
Source: "..\install.ps1"; DestDir: "{app}"; Flags: ignoreversion
Source: "app.ico"; DestDir: "{app}"; Flags: ignoreversion
Source: "app.ico"; DestDir: "{app}\runtime\electron\resources\app"; Flags: ignoreversion

[InstallDelete]
Type: files; Name: "{app}\runtime\python-setup.exe"
Type: filesandordirs; Name: "{app}\runtime\node"

[Icons]
Name: "{group}\{#MyAppName}"; Filename: "{app}\runtime\electron\electron.exe"; WorkingDir: "{app}"; IconFilename: "{app}\app.ico"; Comment: "OpenAudioBooks"
Name: "{group}\Open data folder"; Filename: "{userappdata}\OpenAudioBooks\data"
Name: "{group}\Uninstall {#MyAppName}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\runtime\electron\electron.exe"; WorkingDir: "{app}"; IconFilename: "{app}\app.ico"; Tasks: desktopicon

[Run]
Filename: "{app}\runtime\electron\electron.exe"; Description: "Start {#MyAppName}"; Flags: postinstall nowait skipifsilent

[Code]
function InitializeSetup(): Boolean;
begin
  Result := True;
  SuppressibleMsgBox(
    'OpenAudioBooks includes its own copies of Electron, ffmpeg and Python, so nothing else needs to be installed first.' + #13#10#13#10 +
    'Setup then downloads about 1 GB of speech packages and needs an internet connection. The speech models and fast voices download from the app later, unless you tick the optional pre-download.',
    mbInformation, MB_OK, IDOK);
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
    if ExpandConstant('{param:skipdeps|}') = '1' then
      Params := Params + ' -SkipDependencies';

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
    if DirExists(ExpandConstant('{userappdata}\OpenAudioBooks\data')) then
    begin
      if SuppressibleMsgBox('Also delete your uploaded books, generated audiobooks and settings?',
        mbConfirmation, MB_YESNO, IDNO) = IDYES then
        DelTree(ExpandConstant('{userappdata}\OpenAudioBooks\data'), True, True, True);
    end;
  end;
end;

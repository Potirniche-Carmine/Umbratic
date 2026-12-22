#define Website "https://github.com/Potirniche-Carmine/Umbratic"

[Setup]
AppId=Umbratic.Desktop
AppName=Umbratic
AppVersion={#AppVersion}
AppVerName=Umbratic {#AppVersion}
AppPublisher=Umbratic
AppPublisherURL={#Website}
AppSupportURL={#Website}
AppUpdatesURL={#Website}/releases
AppCopyright=Copyright (c) 2026 Umbratic
VersionInfoVersion={#AppVersion}
VersionInfoProductVersion={#AppVersion}
VersionInfoProductName=Umbratic
VersionInfoCompany=Umbratic
VersionInfoDescription=Umbratic Setup
VersionInfoCopyright=Copyright (c) 2026 Umbratic
; {userpf} is the per-user programs folder, %LOCALAPPDATA%\Programs.
DefaultDirName={userpf}\Umbratic
; The folder page is shown on a first install; a later Setup run reuses the folder.
DisableDirPage=auto
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
MinVersion=10.0.19041
#if Architecture == "arm64"
ArchitecturesAllowed=arm64
#else
ArchitecturesAllowed=x64os
#endif
; In-app updates replace {app}\app as a whole, so the uninstaller lives beside it.
UninstallFilesDir={app}\uninstall
UninstallDisplayName=Umbratic
UninstallDisplayIcon={app}\app\Umbratic\Umbratic.exe
OutputDir={#OutputDirectory}
OutputBaseFilename=Umbratic-windows-{#Architecture}-setup
Compression=lzma2
SolidCompression=yes
SetupIconFile=..\..\apps\windows\Umbratic\Umbratic.ico
; Follows the Windows light or dark app mode.
WizardStyle=modern dynamic
WizardImageFile={#ImageDirectory}\panel-100.png,{#ImageDirectory}\panel-150.png,{#ImageDirectory}\panel-200.png
WizardImageFileDynamicDark={#ImageDirectory}\panel-100.png,{#ImageDirectory}\panel-150.png,{#ImageDirectory}\panel-200.png
WizardSmallImageFile={#ImageDirectory}\tile-100.png,{#ImageDirectory}\tile-150.png,{#ImageDirectory}\tile-200.png
WizardSmallImageFileDynamicDark={#ImageDirectory}\tile-100.png,{#ImageDirectory}\tile-150.png,{#ImageDirectory}\tile-200.png
; Setup's guard against redirected folders passes to what Setup starts, so to Umbratic opened from its last page and to
; every installer Umbratic runs. Codex's sets up folder links of its own and fails under it ("untrusted mount point").
; Setup runs without administrator rights and writes only to the user's own folders, so it has no need of the guard.
#if Ver >= EncodeVer(6, 7, 0)
RedirectionGuard=no
#endif
CloseApplications=yes
RestartApplications=no
#ifdef Sign
; The umbratic sign tool is defined on the ISCC command line; it also signs the uninstaller.
SignTool=umbratic
#endif

[Files]
Source: "{#PackageDirectory}\*"; DestDir: "{app}\app"; Flags: ignoreversion recursesubdirs createallsubdirs; Excludes: "*.pdb,*.appxrecipe"

[Icons]
Name: "{userprograms}\Umbratic"; Filename: "{app}\app\Umbratic\Umbratic.exe"

[Run]
Filename: "{app}\app\Umbratic\Umbratic.exe"; Description: "Open Umbratic"; Flags: nowait postinstall skipifsilent

[UninstallDelete]
; Include files added by in-app updates. These folders contain only the app;
; user data lives separately in %APPDATA%\Umbratic or UMBRATIC_HOME.
Type: filesandordirs; Name: "{app}\app"
Type: filesandordirs; Name: "{app}\app.previous-*"
Type: dirifempty; Name: "{app}"

[Code]
var
  RemoveData: Boolean;
  RemoveRoot: String;

function DataRoot(Param: String): String;
begin
  Result := GetEnv('UMBRATIC_HOME');
  if Result = '' then Result := ExpandConstant('{userappdata}\Umbratic');
  Result := RemoveBackslash(ExpandFileName(Result));
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  App: String;
begin
  Result := '';
  App := ExpandConstant('{app}\app');
  if FileExists(App + '\AppxManifest.xml') and not FileExists(ExpandConstant('{app}\uninstall\unins000.exe')) then
    Result := 'An existing Umbratic installation uses this folder. Update that copy from Umbratic, or remove it before running Setup.'
  // Updates replace the app folder, so the data folder cannot live inside it.
  else if Pos(Lowercase(App) + '\', Lowercase(DataRoot('')) + '\') = 1 then
    Result := 'This folder would contain Umbratic''s data folder. Choose another folder.';
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssPostInstall then
    if not SaveStringToFile(ExpandConstant('{app}\app\Umbratic\umbratic-root.txt'), UTF8Encode(DataRoot('')), False) then
      RaiseException('Could not save the Umbratic data folder path.');
end;

function InstalledDataRoot(): String;
var
  Saved: AnsiString;
begin
  Result := GetEnv('UMBRATIC_HOME');
  if Result = '' then
    if LoadStringFromFile(ExpandConstant('{app}\app\Umbratic\umbratic-root.txt'), Saved) then
      Result := Trim(UTF8Decode(Saved));
  if Result = '' then Result := DataRoot('');
  Result := RemoveBackslash(ExpandFileName(Result));
end;

function IsSeparateDataRoot(Root: String): Boolean;
var
  App, Data: String;
begin
  App := Lowercase(RemoveBackslash(ExpandConstant('{app}'))) + '\';
  Data := Lowercase(Root) + '\';
  Result := (Root <> '') and FileExists(Root + '\umbratic.sqlite') and
    (Pos(App, Data) <> 1) and (Pos(Data, App) <> 1);
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usUninstall then
  begin
    // What Umbratic itself wrote for the user: Launch at login, and the name its notifications show.
    RegDeleteValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Run', 'Umbratic');
    RegDeleteKeyIncludingSubkeys(HKCU, 'Software\Classes\AppUserModelId\Umbratic.Desktop');
    RemoveData := False;
    RemoveRoot := InstalledDataRoot();
    if not UninstallSilent then
      if IsSeparateDataRoot(RemoveRoot) then
        RemoveData := MsgBox('Also delete Umbratic''s settings, channels, and conversation history from this computer?' + #13#10#13#10 +
          'Your project folders and code are kept untouched.', mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES;
  end
  else if (CurUninstallStep = usPostUninstall) and RemoveData then
  begin
    DelTree(RemoveRoot + '\updates', True, True, True);
    DeleteFile(RemoveRoot + '\umbratic.sqlite');
    DeleteFile(RemoveRoot + '\umbratic.sqlite-wal');
    DeleteFile(RemoveRoot + '\umbratic.sqlite-shm');
    RemoveDir(RemoveRoot);
  end;
end;

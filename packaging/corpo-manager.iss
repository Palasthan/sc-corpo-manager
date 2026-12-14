[Setup]
AppId={{34422E5F-E874-4AAA-989D-74510591CBFB}
AppName=Corpo Manager
AppVersion={#AppVersion}
DefaultDirName={localappdata}\Programs\Corpo Manager
DisableDirPage=yes
DisableProgramGroupPage=yes
DisableStartupPrompt=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
SetupMutex=CorpoManagerSetup-34422E5F-E874-4AAA-989D-74510591CBFB
AppMutex=Local\CorpoManagerMineraiOCR
CloseApplications=no
RestartApplications=no
UninstallDisplayIcon={app}\corpo-manager.exe
OutputDir={#PackageDir}
OutputBaseFilename=CorpoManager-{#AppVersion}-windows-x64-setup
SetupIconFile=..\src-gpui\assets\corpo-manager.ico
Compression=lzma2
SolidCompression=yes

[Languages]
Name: "french"; MessagesFile: "compiler:Languages\French.isl"

[InstallDelete]
Type: files; Name: "{app}\assets\intro*.mp4"

[Files]
Source: "..\src-gpui\target\release\corpo-manager.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\src-gpui\assets\intro*.mp4"; DestDir: "{app}\assets"; Flags: ignoreversion
Source: "..\src-gpui\target\release\ocr\MineraiOCR.exe"; DestDir: "{app}\ocr"; Flags: ignoreversion
Source: "..\src-gpui\target\release\ocr\_internal\*"; DestDir: "{app}\ocr\_internal"; Flags: ignoreversion recursesubdirs createallsubdirs
Source: "{#PackageDir}\MicrosoftEdgeWebview2Setup.exe"; Flags: dontcopy

[Icons]
Name: "{userprograms}\Corpo Manager"; Filename: "{app}\corpo-manager.exe"

[Run]
Filename: "{app}\corpo-manager.exe"; Description: "Lancer Corpo Manager"; Flags: nowait postinstall skipifsilent
Filename: "{app}\corpo-manager.exe"; Flags: nowait; Check: IsAppUpdate

[Code]
const
  SyncProcess = $00100000;
  WaitSignaled = 0;
  WebView2Key = 'SOFTWARE\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}';

function OpenProcess(Access: Cardinal; Inherit: Boolean; ProcessId: Cardinal): THandle;
  external 'OpenProcess@kernel32.dll stdcall';
function WaitForSingleObject(Handle: THandle; Milliseconds: Cardinal): Cardinal;
  external 'WaitForSingleObject@kernel32.dll stdcall';
function CloseHandle(Handle: THandle): Boolean;
  external 'CloseHandle@kernel32.dll stdcall';

function UpdatePid: Integer;
begin
  Result := StrToIntDef(ExpandConstant('{param:CORPOUPDATEPID|0}'), 0);
end;

function IsAppUpdate: Boolean;
begin
  Result := (UpdatePid > 0) and WizardSilent;
end;

function RuntimeRegistered(Root: Integer): Boolean;
var
  Version: String;
begin
  Result := RegQueryStringValue(Root, WebView2Key, 'pv', Version)
    and (Version <> '') and (Version <> '0.0.0.0');
end;

function HasWebView2: Boolean;
begin
  Result := RuntimeRegistered(HKLM32) or RuntimeRegistered(HKCU);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Process: THandle;
  WaitResult: Cardinal;
  ExitCode: Integer;
begin
  Result := '';
  if IsAppUpdate then begin
    Process := OpenProcess(SyncProcess, False, UpdatePid);
    if Process <> 0 then begin
      WaitResult := WaitForSingleObject(Process, 15000);
      CloseHandle(Process);
      if WaitResult <> WaitSignaled then begin
        Result := 'Ferme Corpo Manager, puis relance l’installateur.';
        Exit;
      end;
    end;
  end;
  if not HasWebView2 then begin
    ExtractTemporaryFile('MicrosoftEdgeWebview2Setup.exe');
    if not Exec(ExpandConstant('{tmp}\MicrosoftEdgeWebview2Setup.exe'), '/silent /install',
        '', SW_HIDE, ewWaitUntilTerminated, ExitCode) or not HasWebView2 then
      Result := 'WebView2 n’a pas pu être installé. Vérifie ta connexion et relance l’installateur.';
  end;
end;

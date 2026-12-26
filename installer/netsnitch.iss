; Builds the installer. Run package.ps1, which passes the version and icon.
#ifndef Version
  #error Run package.ps1 instead of compiling this directly.
#endif

[Setup]
AppId={{6C0C2D0E-6D0B-4C57-9B0A-0B8E5A1F7D43}
AppName=NetSnitch
AppVersion={#Version}
AppVerName=NetSnitch {#Version}
AppPublisher=Dilukshan
AppPublisherURL=https://github.com/dilukshann7/netsnitch
AppSupportURL=https://github.com/dilukshann7/netsnitch/issues
AppUpdatesURL=https://github.com/dilukshann7/netsnitch/releases
VersionInfoVersion={#Version}
; The service installs itself to this same folder, so there is no choice.
DefaultDirName={commonpf64}\NetSnitch
DisableDirPage=yes
DisableProgramGroupPage=yes
UsePreviousAppDir=no
PrivilegesRequired=admin
; The WinDivert driver is for x64 only.
ArchitecturesAllowed=x64os
ArchitecturesInstallIn64BitMode=x64os
MinVersion=10.0
WizardStyle=modern
SetupIconFile={#Icon}
UninstallDisplayIcon={app}\netsnitch.exe
UninstallDisplayName=NetSnitch
OutputDir=..\dist
OutputBaseFilename=NetSnitch-Setup-{#Version}
Compression=lzma2/max
SolidCompression=yes
CloseApplications=yes
RestartApplications=no

[Tasks]
Name: desktopicon; Description: "Create a &desktop shortcut"; Flags: unchecked

[Files]
; Unpacked to a temporary folder, from where it installs or updates itself.
; It is running as a service, so it cannot simply be overwritten.
Source: "..\dist\NetSnitch\netsnitch-service.exe"; Flags: dontcopy
Source: "..\dist\NetSnitch\WinDivert.dll"; Flags: dontcopy
Source: "..\dist\NetSnitch\WinDivert64.sys"; Flags: dontcopy
Source: "..\dist\NetSnitch\WinDivert-LICENSE.txt"; Flags: dontcopy
Source: "..\dist\NetSnitch\netsnitch.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\dist\NetSnitch\LICENSE.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\dist\NetSnitch\InterTight-LICENSE.txt"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\NetSnitch"; Filename: "{app}\netsnitch.exe"
Name: "{autodesktop}\NetSnitch"; Filename: "{app}\netsnitch.exe"; Tasks: desktopicon

[Run]
; The icon next to the clock. It also puts itself where Windows starts it at
; sign-in, unless it was switched off in the settings.
Filename: "{app}\netsnitch.exe"; Parameters: "--tray"; Flags: nowait runasoriginaluser
; Without administrator rights, like any other start of it.
Filename: "{app}\netsnitch.exe"; Description: "Open NetSnitch"; Flags: nowait postinstall skipifsilent runasoriginaluser

[UninstallDelete]
Type: files; Name: "{app}\netsnitch-service.exe"
Type: files; Name: "{app}\WinDivert.dll"
Type: files; Name: "{app}\WinDivert64.sys"
Type: files; Name: "{app}\WinDivert-LICENSE.txt"
Type: dirifempty; Name: "{app}"

[Code]
{ It uses netsnitch.exe, which could not be replaced or removed otherwise. }
procedure CloseTray;
var
  Window: HWND;
  Tries: Integer;
begin
  for Tries := 1 to 25 do
  begin
    Window := FindWindowByClassName('NetSnitch.Tray');
    if Window = 0 then
      Exit;
    PostMessage(Window, 16 { WM_CLOSE }, 0, 0);
    Sleep(200);
  end;
end;

{ The service first: if it fails, nothing else has been changed yet. }
function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Code: Integer;
  Quiet: String;
begin
  Result := '';
  ExtractTemporaryFile('netsnitch-service.exe');
  ExtractTemporaryFile('WinDivert.dll');
  ExtractTemporaryFile('WinDivert64.sys');
  ExtractTemporaryFile('WinDivert-LICENSE.txt');
  { It explains problems in a message box of its own. }
  if WizardSilent then Quiet := ' --quiet' else Quiet := '';
  if not Exec(ExpandConstant('{tmp}\netsnitch-service.exe'), 'install' + Quiet, '',
      SW_HIDE, ewWaitUntilTerminated, Code) then
    Result := 'The recording service could not be started: ' + SysErrorMessage(Code)
  else if Code <> 0 then
    Result := 'The recording service could not be installed.'
  else
    CloseTray;
end;

procedure CurUninstallStepChanged(Step: TUninstallStep);
var
  Code: Integer;
  Arguments: String;
begin
  if Step <> usUninstall then
    Exit;
  CloseTray;
  RegDeleteValue(HKEY_CURRENT_USER, 'Software\Microsoft\Windows\CurrentVersion\Run', 'NetSnitch');
  Arguments := 'uninstall';
  { Without anyone to ask, what was recorded stays. }
  if UninstallSilent then
    Arguments := Arguments + ' --quiet'
  else if MsgBox('Also delete the usage NetSnitch has recorded, and your rules?' + #13#10#13#10 +
      'Choose No to keep them for the next time you install it.',
      mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES then
    Arguments := Arguments + ' --purge';
  Exec(ExpandConstant('{app}\netsnitch-service.exe'), Arguments, '', SW_HIDE,
    ewWaitUntilTerminated, Code);
end;

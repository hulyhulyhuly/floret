; Installer for Floret on Windows: per user, without administrator rights.
;
; `cargo xtask package` compiles this with Inno Setup 6.7 and passes in:
;   AppVersion      the workspace version, e.g. 1.0.0
;   NumericVersion  the same as four numbers, for the version resource
;   StageDir        the folder with the files to install

#ifndef AppVersion
  #error Build this with "cargo xtask package"
#endif

#define AppUrl "https://github.com/hulyhulyhuly/floret"

[Setup]
; Never change the id: it is how a new version finds the installed one.
AppId={{F8FB052E-92AF-42D3-8489-3E80D0DE50C5}
AppName=Floret
AppVersion={#AppVersion}
AppVerName=Floret {#AppVersion}
AppPublisher=Huly
AppPublisherURL={#AppUrl}
AppSupportURL={#AppUrl}/issues
AppUpdatesURL={#AppUrl}/releases
AppCopyright=Copyright (c) Huly
VersionInfoVersion={#NumericVersion}
VersionInfoProductTextVersion={#AppVersion}
PrivilegesRequired=lowest
DefaultDirName={autopf}\Floret
DisableProgramGroupPage=yes
; Together with the Check in [Icons], this makes /NOICONS work.
AllowNoIcons=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
; Windows 10 1703, the first with icuuc.dll.
MinVersion=10.0.15063
WizardStyle=modern
SetupIconFile=..\..\assets\icons\floret.ico
UninstallDisplayIcon={app}\floret.exe
; Without the version: Floret updates itself in place, and then corrects only
; DisplayVersion.
UninstallDisplayName=Floret
ShowLanguageDialog=auto
Compression=lzma2/ultra64
SolidCompression=yes
; The add-ons are things to do now, not a state to restore: an update must not
; bring back what was switched off in Floret since.
UsePreviousTasks=no
; `floret-cli setup path add` changes PATH.
ChangesEnvironment=yes
; An AI tool may keep floret-cli.exe running for hours, and closing it would cut
; the tool off. [Code] renames programs in use instead. The second line is for
; /CLOSEAPPLICATIONS on the command line, which outranks the first.
CloseApplications=no
CloseApplicationsFilterExcludes=*.exe
RestartApplications=no
; The guard protects elevated installers, which this is not, but Floret would
; inherit it when started from the last page, and then could not follow a
; junction to a notes folder that its user has moved.
RedirectionGuard=no

[Languages]
Name: "en"; MessagesFile: "compiler:Default.isl"
Name: "zh_TW"; MessagesFile: "languages\ChineseTraditional.isl"
Name: "zh_CN"; MessagesFile: "languages\ChineseSimplified.isl"

[Messages]
; The original asks to remove Floret "and all of its components", which sounds
; as if the notes were among them.
en.ConfirmUninstall=Do you want to remove %1 from this computer? Your notes and settings are kept.
zh_TW.ConfirmUninstall=要從這台電腦移除 %1 嗎？您的筆記和設定會保留。
zh_CN.ConfirmUninstall=要从这台电脑移除 %1 吗？您的笔记和设置会保留。

[CustomMessages]
en.TaskGroupShortcuts=Shortcuts:
zh_TW.TaskGroupShortcuts=捷徑：
zh_CN.TaskGroupShortcuts=快捷方式：
en.TaskDesktopIcon=Put an icon on the desktop
zh_TW.TaskDesktopIcon=在桌面上放置圖示
zh_CN.TaskDesktopIcon=在桌面上放置图标
en.TaskGroupAddOns=Add-ons (you can also add or remove them later in Floret):
zh_TW.TaskGroupAddOns=附加功能（之後也可以在 Floret 中加入或移除）：
zh_CN.TaskGroupAddOns=附加功能（之后也可以在 Floret 中添加或移除）：
en.TaskCli=Command line tool: read and change your notes by typing floret-cli in a terminal. Adds Floret's folder to your PATH.
zh_TW.TaskCli=命令列工具：在終端機輸入 floret-cli 就能讀取和修改筆記。會把 Floret 的資料夾加入您的 PATH。
zh_CN.TaskCli=命令行工具：在终端中输入 floret-cli 就能读取和修改笔记。会把 Floret 的文件夹添加到您的 PATH。
en.TaskMcp=MCP server for AI tools: lets the AI tools on this computer read and change your notes. Adds Floret to their settings.
zh_TW.TaskMcp=供 AI 工具使用的 MCP 伺服器：讓這台電腦上的 AI 工具讀取和修改您的筆記。會把 Floret 加入這些工具的設定。
zh_CN.TaskMcp=供 AI 工具使用的 MCP 服务器：让这台电脑上的 AI 工具读取和修改您的笔记。会把 Floret 添加到这些工具的设置。
en.StatusCli=Setting up the command line tool...
zh_TW.StatusCli=正在設定命令列工具...
zh_CN.StatusCli=正在设置命令行工具...
en.StatusMcp=Adding Floret to the AI tools...
zh_TW.StatusMcp=正在把 Floret 加入 AI 工具...
zh_CN.StatusMcp=正在把 Floret 添加到 AI 工具...
en.ForeignFiles=This folder contains files that do not belong to Floret:%n%n%1%n%nPlease choose an empty or a new folder. Uninstalling Floret will delete the files in its folder.
zh_TW.ForeignFiles=這個資料夾裡有不屬於 Floret 的檔案：%n%n%1%n%n請選擇空的或新的資料夾。解除安裝 Floret 時會刪除其資料夾中的檔案。
zh_CN.ForeignFiles=此文件夹中有不属于 Floret 的文件：%n%n%1%n%n请选择空的或新的文件夹。卸载 Floret 时会删除其文件夹中的文件。

[Tasks]
Name: "desktopicon"; Description: "{cm:TaskDesktopIcon}"; GroupDescription: "{cm:TaskGroupShortcuts}"; Flags: unchecked
Name: "cli"; Description: "{cm:TaskCli}"; GroupDescription: "{cm:TaskGroupAddOns}"; Flags: unchecked
Name: "mcp"; Description: "{cm:TaskMcp}"; GroupDescription: "{cm:TaskGroupAddOns}"; Flags: unchecked

[Dirs]
; Also removes a folder that was there before Setup, if nothing is left in it.
Name: "{app}"; Flags: uninsalwaysuninstall

[Files]
Source: "{#StageDir}\floret.exe"; DestDir: "{app}"; Flags: ignoreversion; BeforeInstall: MoveAside('floret.exe')
Source: "{#StageDir}\floret-cli.exe"; DestDir: "{app}"; Flags: ignoreversion; BeforeInstall: MoveAside('floret-cli.exe')
Source: "{#StageDir}\*.txt"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Floret"; Filename: "{app}\floret.exe"; Check: not WizardNoIcons
Name: "{autodesktop}\Floret"; Filename: "{app}\floret.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\floret-cli.exe"; Parameters: "setup path add"; StatusMsg: "{cm:StatusCli}"; Flags: runhidden; Tasks: cli
Filename: "{app}\floret-cli.exe"; Parameters: "setup mcp add"; StatusMsg: "{cm:StatusMcp}"; Flags: runhidden; Tasks: mcp
Filename: "{app}\floret.exe"; Description: "{cm:LaunchProgram,Floret}"; Flags: nowait postinstall skipifsilent

[Code]
const
  { Between a program's name and a timestamp, for a copy moved out of the way. }
  OldMarker = '.old-';
  { Where floret-platform's autostart.rs registers launch at login. }
  RunKey = 'Software\Microsoft\Windows\CurrentVersion\Run';
  RunApprovedKey = 'Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run';
  RunValue = 'floret';

var
  { Programs moved aside by this run: the original paths, and where they are. }
  MovedFrom, MovedTo: TStringList;

function StartsWith(const Prefix, Text: String): Boolean;
begin
  Result := CompareText(Copy(Text, 1, Length(Prefix)), Prefix) = 0;
end;

function OldName(const Name: String): String;
begin
  Result := Name + OldMarker + GetDateTimeString('yyyymmddhhnnss', #0, #0);
end;

{ Runs a program of the installed copy hidden and waits for it. It may be
  missing, damaged or too old to know the option, and none of that may stop
  Setup or Uninstall. }
procedure RunInstalled(const Dir, Name, Params: String);
var
  ExitCode: Integer;
begin
  if not FileExists(Dir + '\' + Name) then
    Exit;
  if Exec(Dir + '\' + Name, Params, Dir, SW_HIDE, ewWaitUntilTerminated, ExitCode) then
    Log(Format('%s %s: exit code %d', [Name, Params, ExitCode]))
  else
    Log(Format('%s %s: %s', [Name, Params, SysErrorMessage(ExitCode)]));
end;

{ Deletes copies moved aside earlier; those still running stay for next time. }
procedure DeleteOldPrograms(const Dir: String);
var
  Found: TFindRec;
begin
  if not FindFirst(Dir + '\floret*' + OldMarker + '*', Found) then
    Exit;
  try
    repeat
      if Found.Attributes and FILE_ATTRIBUTE_DIRECTORY = 0 then
        if not DeleteFile(Dir + '\' + Found.Name) then
          Log('Still in use: ' + Found.Name);
    until not FindNext(Found);
  finally
    FindClose(Found);
  end;
end;

{ Files that a Floret package, its updater or Setup puts into the folder. }
function IsFloretFile(const Name: String): Boolean;
begin
  Result := StartsWith('floret', Name) or StartsWith('.floret-', Name)
    or StartsWith('unins', Name)
    or (CompareText(Name, 'LICENSE.txt') = 0)
    or (CompareText(Name, 'NOTICE.txt') = 0)
    or (CompareText(Name, 'THIRD-PARTY-LICENSES.txt') = 0);
end;

{ Uninstalling deletes every file in the program folder, because an update may
  have added some that Setup does not know. That is only right in a folder that
  is Floret's alone, so Setup insists on one. }
function HasForeignFiles(const Dir: String): Boolean;
var
  Found: TFindRec;
begin
  Result := False;
  { Installed by Setup before, so whatever else is there came with an update. }
  if FileExists(Dir + '\unins000.exe') and FileExists(Dir + '\floret.exe') then
    Exit;
  if not FindFirst(Dir + '\*', Found) then
    Exit;
  try
    repeat
      if (Found.Name <> '.') and (Found.Name <> '..') and not IsFloretFile(Found.Name) then
        Result := True;
    until Result or not FindNext(Found);
  finally
    FindClose(Found);
  end;
end;

{ --- Setup --- }

function InitializeSetup: Boolean;
begin
  MovedFrom := TStringList.Create;
  MovedTo := TStringList.Create;
  Result := True;
end;

function NextButtonClick(CurPageID: Integer): Boolean;
begin
  Result := (CurPageID <> wpSelectDir) or not HasForeignFiles(WizardDirValue);
  if not Result then
    SuppressibleMsgBox(FmtMessage(CustomMessage('ForeignFiles'), [WizardDirValue]),
      mbError, MB_OK, IDOK);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Dir: String;
begin
  Dir := ExpandConstant('{app}');
  { Again, because the page is not always shown (/VERYSILENT /DIR=...). }
  if HasForeignFiles(Dir) then
    Result := FmtMessage(CustomMessage('ForeignFiles'), [Dir])
  else
  begin
    RunInstalled(Dir, 'floret.exe', '--quit');
    Result := '';
  end;
end;

{ Windows can rename a program that is running, but not replace it. Called for
  each program right before its new version is copied. }
procedure MoveAside(const Name: String);
var
  Path, OldPath: String;
begin
  Path := ExpandConstant('{app}\') + Name;
  if not FileExists(Path) then
    Exit;
  OldPath := OldName(Path);
  if RenameFile(Path, OldPath) then
  begin
    MovedFrom.Add(Path);
    MovedTo.Add(OldPath);
  end
  else
    Log('Could not rename ' + Path);
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssPostInstall then
    DeleteOldPrograms(ExpandConstant('{app}'));
end;

{ If Setup failed or was cancelled in between, the old programs come back. }
procedure DeinitializeSetup;
var
  I: Integer;
begin
  if MovedFrom = nil then
    Exit;
  for I := 0 to MovedFrom.Count - 1 do
    if not FileExists(MovedFrom[I]) then
      RenameFile(MovedTo[I], MovedFrom[I]);
end;

{ --- Uninstall --- }

{ Removes the login entry, unless it starts another copy of Floret. }
procedure RemoveAutostart(const Dir: String);
var
  Command: String;
begin
  if RegQueryStringValue(HKCU, RunKey, RunValue, Command)
    and StartsWith('"' + Dir + '\floret.exe"', Command) then
  begin
    RegDeleteValue(HKCU, RunKey, RunValue);
    RegDeleteValue(HKCU, RunApprovedKey, RunValue);
  end;
end;

{ A program still in use cannot be deleted, but it can be moved out of the
  folder if TEMP is on the same drive. If not, it is renamed and stays behind. }
procedure ClearAway(const Dir, Name: String);
var
  Path: String;
begin
  Path := Dir + '\' + Name;
  if not FileExists(Path) or DeleteFile(Path) or RenameFile(Path, GetTempDir + OldName(Name)) then
    Exit;
  Log('Still in use: ' + Path);
  if Pos(OldMarker, Name) = 0 then
    RenameFile(Path, OldName(Path));
end;

{ Every file directly in the folder, and the updater's own folders. Any other
  folder was made by the user, who may keep notes in it (floret --home). }
procedure DeleteProgramFolder(const Dir: String);
var
  Found: TFindRec;
begin
  if FindFirst(Dir + '\*', Found) then
    try
      repeat
        if Found.Attributes and FILE_ATTRIBUTE_DIRECTORY = 0 then
          ClearAway(Dir, Found.Name)
        else if StartsWith('.floret-', Found.Name) then
          DelTree(Dir + '\' + Found.Name, True, True, True);
      until not FindNext(Found);
    finally
      FindClose(Found);
    end;
  RemoveDir(Dir);
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Dir: String;
begin
  Dir := ExpandConstant('{app}');
  if CurUninstallStep = usUninstall then
  begin
    RunInstalled(Dir, 'floret.exe', '--quit');
    RunInstalled(Dir, 'floret-cli.exe', 'setup mcp remove');
    RunInstalled(Dir, 'floret-cli.exe', 'setup path remove');
    RemoveAutostart(Dir);
    ClearAway(Dir, 'floret.exe');
    ClearAway(Dir, 'floret-cli.exe');
  end
  else if CurUninstallStep = usPostUninstall then
    DeleteProgramFolder(Dir);
end;

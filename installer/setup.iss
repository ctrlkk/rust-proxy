#define Client "rust-proxy.exe"
#ifndef AppVersion
  #define AppVersion GetStringFileInfo("..\target\release\rust-proxy.exe", "ProductVersion")
#endif

[Setup]
AppId={{27AD3E29-7927-4E6E-A867-43F1A6F637E3}
AppName=Rust Proxy
AppVersion={#AppVersion}
VersionInfoVersion={#AppVersion}.0
PrivilegesRequired=lowest
DefaultDirName={localappdata}\Programs\RustProxy
DisableDirPage=no
UsePreviousAppDir=yes
DisableProgramGroupPage=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir=..\dist
OutputBaseFilename=RustProxy-{#AppVersion}-setup-x64
SetupIconFile=..\assets\icon.ico
UninstallDisplayIcon={app}\{#Client}
WizardStyle=modern
Compression=lzma2
SolidCompression=yes
CloseApplications=no
RestartApplications=no

[Languages]
Name: "zh"; MessagesFile: "..\assets\ChineseSimplified.isl"
Name: "en"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"

[Files]
Source: "..\target\release\{#Client}"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\target\release\mihomo.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\docs\guide.md"; DestDir: "{app}\docs"; Flags: ignoreversion
Source: "..\docs\Inno-Setup-LICENSE.txt"; DestDir: "{app}\docs"; Flags: ignoreversion

[Icons]
Name: "{userprograms}\Rust Proxy"; Filename: "{app}\{#Client}"
Name: "{userdesktop}\Rust Proxy"; Filename: "{app}\{#Client}"; Tasks: desktopicon

[Run]
Filename: "{app}\{#Client}"; Description: "{cm:LaunchProgram,Rust Proxy}"; Flags: nowait postinstall skipifsilent

[CustomMessages]
zh.Quit=Rust Proxy 正在使用数据目录，可能是便携版。要正常退出并停止代理吗？未保存的编辑会丢失。
en.Quit=Exit Rust Proxy (possibly the portable copy) and stop the proxy? Unsaved edits will be lost.
zh.Busy=请从托盘退出 Rust Proxy，确认数据目录可访问后重试。
en.Busy=Exit Rust Proxy from the tray and check access to the data folder before retrying.
zh.Restore=要从备份恢复应用代理和用户环境变量吗？这可能会重启 OpenCode 服务。遇到冲突将停止恢复并保留剩余备份。
en.Restore=Restore backed-up app proxies and user environment variables? This may restart OpenCode. Conflicts stop restoration and retain remaining backups.
zh.Service=同时卸载系统服务 RustProxyTunnel 并清除其缓存和日志吗？这会影响共用服务的便携版，需要管理员授权。
en.Service=Remove RustProxyTunnel including its cache and logs? This affects portable copies and requires administrator approval.
zh.Clear=删除订阅、脚本、界面设置和流量统计吗？便携版也会失去这些数据。缓存、日志和未恢复的代理备份将保留。
en.Clear=Delete subscriptions, scripts, preferences and traffic history shared with portable copies? Caches, logs and remaining proxy backups will be kept.
zh.Failed=以下操作未完成，请检查设置或重新安装后重试：
en.Failed=Check settings or reinstall to retry the following failed operation:

[Code]
function RunClient(Path, Args: String): Boolean;
var Code: Integer;
begin
  Result := Exec(Path, Args, ExtractFileDir(Path), SW_HIDE, ewWaitUntilTerminated, Code) and (Code = 0);
end;

function Ready(Path: String; Silent: Boolean): Boolean;
begin
  Result := RunClient(Path, '--check-idle');
  if (not Result) and (not Silent) then
    if MsgBox(CustomMessage('Quit'), mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES then
      Result := RunClient(Path, '--shutdown');
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  ExtractTemporaryFile('{#Client}');
  if not Ready(ExpandConstant('{tmp}\{#Client}'), WizardSilent) then
    Result := CustomMessage('Busy');
end;

function InitializeUninstall(): Boolean;
var Path: String;
begin
  Path := ExpandConstant('{app}\{#Client}');
  Result := (not FileExists(Path)) or Ready(Path, UninstallSilent);
  if not Result then
    SuppressibleMsgBox(CustomMessage('Busy'), mbError, MB_OK, IDOK);
end;

procedure Cleanup(Path, Args: String);
begin
  if not RunClient(Path, Args) then
    SuppressibleMsgBox(CustomMessage('Failed') + ' ' + Args, mbError, MB_OK, IDOK);
end;

function Confirm(Key: String): Boolean;
begin
  Result := MsgBox(CustomMessage(Key), mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES;
end;

procedure CurUninstallStepChanged(Step: TUninstallStep);
var Path: String; Backup: TFindRec;
begin
  if Step <> usUninstall then exit;
  Path := ExpandConstant('{app}\{#Client}');
  if not FileExists(Path) then exit;
  Cleanup(Path, '--prepare-uninstall');
  if UninstallSilent then exit;
  if FindFirst(ExpandConstant('{localappdata}\RustProxy\proxy-*.json'), Backup) then begin
    FindClose(Backup);
    if Confirm('Restore') then Cleanup(Path, '--restore-app-proxies');
  end;
  if RunClient(Path, '--service-present') then
    if Confirm('Service') then Cleanup(Path, '--uninstall-service');
  if DirExists(ExpandConstant('{localappdata}\RustProxy')) then
    if Confirm('Clear') then Cleanup(Path, '--clear-preferences');
end;

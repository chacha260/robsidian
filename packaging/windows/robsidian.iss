; Windows のインストーラー（Inno Setup 6）。packaging/package.sh から呼ぶ。
; 自分のユーザーだけに入れるので、管理者の権限は要らない。
; このファイルは、日本語を読めるように BOM 付きの UTF-8 にしておく。

#ifndef Version
  #error /DVersion=0.0.0 のように版を渡してください
#endif

[Setup]
; 同じアプリだと見分けるための番号。変えると、前の版と別のアプリとして入ってしまう
AppId={{7C1D9E52-3A64-4F0B-9B7E-5D2C8A41F6E3}
AppName=Robsidian
AppVersion={#Version}
AppVerName=Robsidian {#Version}
UninstallDisplayName=Robsidian
AppPublisher=chacha260
AppPublisherURL=https://github.com/chacha260/robsidian
VersionInfoVersion={#Version}
PrivilegesRequired=lowest
DefaultDirName={autopf}\Robsidian
DisableProgramGroupPage=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
SourceDir=..\..
OutputDir=.
OutputBaseFilename={#Output}
SetupIconFile=packaging\robsidian.ico
UninstallDisplayIcon={app}\robsidian.exe
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
ChangesEnvironment=yes
; 起動中なら閉じてから入れ替える（閉じるときに、ノートは保存される）
CloseApplications=yes
RestartApplications=no

[Languages]
Name: "ja"; MessagesFile: "compiler:Languages\Japanese.isl"

[Tasks]
Name: "desktopicon"; Description: "デスクトップにアイコンを置く"; Flags: unchecked
Name: "path"; Description: "ターミナルで rob コマンドを使えるようにする（PATH に足す）"; Flags: unchecked

[Files]
Source: "target\release\robsidian.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "target\release\rob.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "README.md"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Robsidian"; Filename: "{app}\robsidian.exe"
Name: "{autodesktop}\Robsidian"; Filename: "{app}\robsidian.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\robsidian.exe"; Description: "Robsidian を起動する"; Flags: nowait postinstall skipifsilent

[UninstallRun]
; 設定で登録した robsidian:// などのリンクを外す
Filename: "{app}\robsidian.exe"; Parameters: "--remove-links"; Flags: runhidden; RunOnceId: "RemoveLinks"

[Code]
const
  EnvKey = 'Environment';

{ PATH から Dir を除いたもの。ほかの項目は、空の項目も含めてそのまま残す }
function WithoutDir(Path, Dir: String): String;
var
  Item: String;
  P: Integer;
  First: Boolean;
begin
  Result := '';
  First := True;
  Path := Path + ';';
  while Path <> '' do
  begin
    P := Pos(';', Path);
    Item := Copy(Path, 1, P - 1);
    Delete(Path, 1, P);
    if CompareText(RemoveBackslash(Item), RemoveBackslash(Dir)) <> 0 then
    begin
      if not First then
        Result := Result + ';';
      Result := Result + Item;
      First := False;
    end;
  end;
end;

procedure ChangePath(Add: Boolean);
var
  Old, Value, Dir: String;
begin
  Dir := ExpandConstant('{app}');
  Old := '';
  if not RegQueryStringValue(HKCU, EnvKey, 'Path', Old) then
    { 値があるのに読めないときは、消してしまわないように何もしない }
    if RegValueExists(HKCU, EnvKey, 'Path') then
      Exit;
  Value := WithoutDir(Old, Dir);
  if Add then
  begin
    { もう入っていれば、順番も変えない }
    if Value <> Old then
      Exit;
    if (Value <> '') and (Value[Length(Value)] <> ';') then
      Value := Value + ';';
    Value := Value + Dir;
  end;
  if Value <> Old then
    RegWriteExpandStringValue(HKCU, EnvKey, 'Path', Value);
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if (CurStep = ssPostInstall) and WizardIsTaskSelected('path') then
    ChangePath(True);
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usPostUninstall then
    ChangePath(False);
end;

; GerberKit Inno Setup 6 Installer Script
; Build from repo root:
;   iscc /DAppVersion=0.1.0 packaging\windows\gerberkit.iss
; Optional override for binary directory:
;   iscc /DAppVersion=0.1.0 /DBinDir=..\..\target\release packaging\windows\gerberkit.iss

#ifndef AppVersion
  #define AppVersion "0.1.0"
#endif

#ifndef BinDir
  #define BinDir "..\..\target\x86_64-pc-windows-msvc\release"
#endif

[Setup]
; Fixed GUID — never change across releases so upgrades overwrite cleanly.
AppId={{8B6E4F3A-9C2D-4E1B-A57F-3D1E8F2C6B94}
AppName=GerberKit
AppVersion={#AppVersion}
AppVerName=GerberKit {#AppVersion}
AppPublisher=Anders Brandt
AppPublisherURL=https://abrandtconsult.dk/gerberkit/
AppSupportURL=https://github.com/anderswb/GerberKit/issues
AppUpdatesURL=https://github.com/anderswb/GerberKit/releases
LicenseFile=..\..\LICENSE
DefaultDirName={autopf}\GerberKit
DisableProgramGroupPage=yes
DisableWelcomePage=no
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
ChangesAssociations=yes
ChangesEnvironment=yes
OutputDir=..\..\dist
OutputBaseFilename=gerberkit-v{#AppVersion}-x86_64-windows-setup
SetupIconFile=..\..\crates\pcb-ui\assets\gerberkit-icon.ico
UninstallDisplayIcon={app}\gerberkit.exe
WizardImageFile=wizard-sidebar-100.bmp,wizard-sidebar-150.bmp,wizard-sidebar-200.bmp
WizardSmallImageFile=wizard-header-100.bmp,wizard-header-150.bmp,wizard-header-200.bmp
WizardImageStretch=yes
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
; Future Authenticode code signing hook:
; SignTool=signtool sign /fd SHA256 /tr http://timestamp.digicert.com /td SHA256 $f

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Types]
Name: "full"; Description: "Full installation (Desktop + pcb-cli)"
Name: "compact"; Description: "Desktop application only"
Name: "custom"; Description: "Custom installation"; Flags: iscustom

[Components]
Name: "core"; Description: "GerberKit Desktop Application"; Types: full compact custom; Flags: fixed
Name: "cli"; Description: "pcb-cli Headless Command-Line Tool"; Types: full custom

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: "assoc_gkproj"; Description: "Associate .gkproj files with GerberKit"; GroupDescription: "File associations:"
Name: "addtopath"; Description: "Add GerberKit install directory to PATH (for pcb-cli)"; GroupDescription: "Command-line tools:"; Components: cli

[Files]
Source: "{#BinDir}\gerberkit.exe"; DestDir: "{app}"; Components: core; Flags: ignoreversion
Source: "..\..\LICENSE"; DestDir: "{app}"; Components: core; Flags: ignoreversion
Source: "..\..\crates\pcb-ui\assets\icons\LICENSE"; DestDir: "{app}"; DestName: "LICENSE-LUCIDE"; Components: core; Flags: ignoreversion
Source: "..\..\README.md"; DestDir: "{app}"; Components: core; Flags: ignoreversion
Source: "{#BinDir}\pcb-cli.exe"; DestDir: "{app}"; Components: cli; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\GerberKit"; Filename: "{app}\gerberkit.exe"
Name: "{autodesktop}\GerberKit"; Filename: "{app}\gerberkit.exe"; Tasks: desktopicon

[Registry]
; HKA maps to HKCU in per-user mode and HKLM in all-users mode.
Root: HKA; Subkey: "Software\Classes\.gkproj"; ValueType: string; ValueName: ""; ValueData: "GerberKit.Project"; Flags: uninsdeletevalue; Tasks: assoc_gkproj
Root: HKA; Subkey: "Software\Classes\GerberKit.Project"; ValueType: string; ValueName: ""; ValueData: "GerberKit Project"; Flags: uninsdeletekey; Tasks: assoc_gkproj
Root: HKA; Subkey: "Software\Classes\GerberKit.Project\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: "{app}\gerberkit.exe,0"; Tasks: assoc_gkproj
Root: HKA; Subkey: "Software\Classes\GerberKit.Project\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\gerberkit.exe"" ""%1"""; Tasks: assoc_gkproj

[Run]
Filename: "{app}\gerberkit.exe"; Description: "{cm:LaunchProgram,GerberKit}"; Flags: nowait postinstall skipifsilent

[Code]
const
  SystemEnvKey = 'SYSTEM\CurrentControlSet\Control\Session Manager\Environment';
  UserEnvKey = 'Environment';

function GetEnvRootKey: Integer;
begin
  if IsAdminInstallMode then
    Result := HKEY_LOCAL_MACHINE
  else
    Result := HKEY_CURRENT_USER;
end;

function GetEnvSubKey: string;
begin
  if IsAdminInstallMode then
    Result := SystemEnvKey
  else
    Result := UserEnvKey;
end;

function PathContainsDir(const PathValue, Dir: string): Boolean;
var
  NormalizedPath, NormalizedDir: string;
begin
  NormalizedPath := ';' + Uppercase(PathValue) + ';';
  NormalizedDir := ';' + Uppercase(RemoveBackslashUnlessRoot(Dir)) + ';';
  Result := (Pos(NormalizedDir, NormalizedPath) > 0) or
            (Pos(';' + Uppercase(AddBackslash(Dir)) + ';', NormalizedPath) > 0);
end;

procedure AddDirToPath(const Dir: string);
var
  RootKey: Integer;
  SubKey, Paths, CleanDir: string;
begin
  RootKey := GetEnvRootKey;
  SubKey := GetEnvSubKey;
  CleanDir := RemoveBackslashUnlessRoot(Dir);

  if not RegQueryStringValue(RootKey, SubKey, 'Path', Paths) then
    Paths := '';

  if PathContainsDir(Paths, CleanDir) then
    Exit;

  if (Length(Paths) > 0) and (Paths[Length(Paths)] <> ';') then
    Paths := Paths + ';';
  Paths := Paths + CleanDir;

  RegWriteExpandStringValue(RootKey, SubKey, 'Path', Paths);
end;

procedure RemoveDirFromPath(const Dir: string);
var
  RootKey: Integer;
  SubKey, Paths, Remaining, Entry, NewPaths, CleanDirUpper: string;
  SepPos: Integer;
begin
  RootKey := GetEnvRootKey;
  SubKey := GetEnvSubKey;

  if not RegQueryStringValue(RootKey, SubKey, 'Path', Paths) then
    Exit;

  CleanDirUpper := Uppercase(RemoveBackslashUnlessRoot(Dir));
  Remaining := Paths;
  NewPaths := '';

  while Length(Remaining) > 0 do
  begin
    SepPos := Pos(';', Remaining);
    if SepPos > 0 then
    begin
      Entry := Copy(Remaining, 1, SepPos - 1);
      Delete(Remaining, 1, SepPos);
    end
    else
    begin
      Entry := Remaining;
      Remaining := '';
    end;

    if (Length(Entry) > 0) and
       (Uppercase(RemoveBackslashUnlessRoot(Entry)) <> CleanDirUpper) then
    begin
      if Length(NewPaths) > 0 then
        NewPaths := NewPaths + ';';
      NewPaths := NewPaths + Entry;
    end;
  end;

  if NewPaths <> Paths then
    RegWriteExpandStringValue(RootKey, SubKey, 'Path', NewPaths);
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if (CurStep = ssPostInstall) and WizardIsTaskSelected('addtopath') then
    AddDirToPath(ExpandConstant('{app}'));
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usPostUninstall then
    RemoveDirFromPath(ExpandConstant('{app}'));
end;

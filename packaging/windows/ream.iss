; The Windows installer of Ream, made with Inno Setup 6:
;   iscc /DVersion=0.10.3 /DBinaries=..\..\target\release packaging\windows\ream.iss
; with /DArch=aarch64 for Windows on ARM.
; It installs for the current user, without administrator rights, unless the
; user chooses all users.

#ifndef Version
  #define Version "0.0.0"
#endif
#ifndef Arch
  #define Arch "x86_64"
#endif
#if Arch == "aarch64"
  #define Allowed "arm64"
#else
  #define Allowed "x64compatible"
#endif
#ifndef Binaries
  #define Binaries "..\..\target\release"
#endif

[Setup]
; Never change this: Windows recognizes updates of Ream by it.
AppId={{A2B4EF3B-0B94-4B2F-9045-84BB04D607B4}
AppName=Ream
AppVersion={#Version}
AppVerName=Ream {#Version}
AppPublisher=Ream developers
AppComments=Editor for LaTeX and Typst
DefaultDirName={autopf}\Ream
DefaultGroupName=Ream
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ChangesAssociations=yes
LicenseFile=..\..\LICENSE
OutputDir=..\..\dist
OutputBaseFilename=Ream-{#Version}-windows-{#Arch}-setup
SetupIconFile=..\..\crates\app\icon\ream.ico
UninstallDisplayIcon={app}\ream.exe
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed={#Allowed}
ArchitecturesInstallIn64BitMode={#Allowed}
CloseApplications=yes

[Tasks]
Name: desktopicon; Description: "{cm:CreateDesktopIcon}"; Flags: unchecked
Name: open; Description: "Open .tex and .typ files with Ream"

[Files]
Source: "{#Binaries}\ream.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Binaries}\ream-node.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"

[Icons]
Name: "{autoprograms}\Ream"; Filename: "{app}\ream.exe"
Name: "{autodesktop}\Ream"; Filename: "{app}\ream.exe"; Tasks: desktopicon

[Registry]
; "Open with" for both kinds, and the default for .typ files, which nothing
; else opens.
Root: HKA; Subkey: "Software\Classes\Ream.Document"; ValueType: string; ValueName: ""; ValueData: "LaTeX or Typst document"; Flags: uninsdeletekey; Tasks: open
Root: HKA; Subkey: "Software\Classes\Ream.Document\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: "{app}\ream.exe,0"; Tasks: open
Root: HKA; Subkey: "Software\Classes\Ream.Document\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\ream.exe"" ""%1"""; Tasks: open
Root: HKA; Subkey: "Software\Classes\.tex\OpenWithProgids"; ValueType: string; ValueName: "Ream.Document"; ValueData: ""; Flags: uninsdeletevalue; Tasks: open
Root: HKA; Subkey: "Software\Classes\.typ\OpenWithProgids"; ValueType: string; ValueName: "Ream.Document"; ValueData: ""; Flags: uninsdeletevalue; Tasks: open
Root: HKA; Subkey: "Software\Classes\.typ"; ValueType: string; ValueName: ""; ValueData: "Ream.Document"; Flags: uninsdeletevalue createvalueifdoesntexist; Tasks: open

[Run]
Filename: "{app}\ream.exe"; Description: "{cm:LaunchProgram,Ream}"; Flags: nowait postinstall skipifsilent
; Ream runs the installer of a new version silently with /update=1, and is
; started again after it.
Filename: "{app}\ream.exe"; Flags: nowait runasoriginaluser; Check: IsUpdate

[Code]
function IsUpdate: Boolean;
begin
  Result := ExpandConstant('{param:update|0}') = '1';
end;

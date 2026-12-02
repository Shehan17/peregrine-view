# Packs the release exe into an MSIX for the Microsoft Store:
# dist/peregrineview_<version>_x64.msix. Run `cargo build --release` first, then
# powershell -File assets/msix/make-msix.ps1
# The package is left unsigned, because the Store signs it. The tools come with
# the Windows SDK, which GitHub's Windows runners already have.
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path "$PSScriptRoot\..\..").Path
$exe = "$root\target\release\peregrineview.exe"
if (-not (Test-Path $exe)) { throw "No release exe yet. Run cargo build --release first." }

# The Store wants four numbers with the last one 0.
$version = (cargo metadata --no-deps --format-version 1 --manifest-path "$root\Cargo.toml" | ConvertFrom-Json).packages[0].version
$work = "$root\target\msix"
$package = "$work\package"
if (Test-Path $package) { Remove-Item -Recurse -Force $package }
New-Item -ItemType Directory -Force $package | Out-Null
Copy-Item $exe "$package\PeregrineView.exe"
Copy-Item -Recurse "$PSScriptRoot\Images" "$package\Images"
$manifest = [System.IO.File]::ReadAllText("$PSScriptRoot\AppxManifest.xml").Replace('$VERSION$', "$version.0")
[System.IO.File]::WriteAllText("$package\AppxManifest.xml", $manifest, (New-Object System.Text.UTF8Encoding $false))
if ($manifest.Contains('FROM-PARTNER-CENTER')) {
    Write-Warning "AppxManifest.xml still has placeholder Partner Center values. The Store will refuse this package."
}

# The newest SDK that has the tools.
$bin = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\10.*" -Directory |
    Where-Object { Test-Path "$($_.FullName)\x64\makeappx.exe" } |
    Sort-Object { [version]$_.Name } | Select-Object -Last 1
if (-not $bin) { throw "makeappx.exe not found. Install the Windows SDK." }
$tools = "$($bin.FullName)\x64"

# resources.pri lets Windows pick the right picture size (the targetsize and
# scale files in Images); without it only the plain file names are used.
& "$tools\makepri.exe" createconfig /cf "$work\priconfig.xml" /dq en-US /pv 10.0.0 /o | Out-Null
if ($LASTEXITCODE -ne 0) { throw "makepri createconfig failed." }
& "$tools\makepri.exe" new /pr $package /cf "$work\priconfig.xml" /mn "$package\AppxManifest.xml" /of "$package\resources.pri" /o | Out-Null
if ($LASTEXITCODE -ne 0) { throw "makepri new failed." }

New-Item -ItemType Directory -Force "$root\dist" | Out-Null
$msix = "$root\dist\peregrineview_$($version)_x64.msix"
& "$tools\makeappx.exe" pack /d $package /p $msix /o | Out-Null
if ($LASTEXITCODE -ne 0) { throw "makeappx pack failed." }
"$msix ($([math]::Round((Get-Item $msix).Length / 1MB, 2)) MB)"

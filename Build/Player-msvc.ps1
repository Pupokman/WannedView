# Run from a Visual Studio x64 Developer PowerShell, or with VS 2022 installed.
# The original GNU/NSIS build remains available through Build.cmd.
param([switch]$Test)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
$oldHome = $env:CARGO_HOME
$oldTarget = $env:CARGO_TARGET_DIR
$oldSdl = $env:SDL_DIR
$oldPath = $env:Path
Push-Location $root
try {
    if (!(Test-Path 'target\cargo-home\config.toml')) {
        python Build\offline.py
        if ($LASTEXITCODE) { throw 'Offline dependency verification failed' }
    }
    $env:CARGO_HOME = "$root\target\cargo-home"
    $env:CARGO_TARGET_DIR = "$root\player\target\msvc"
    $env:SDL_DIR = "$root\target\sdl-msvc"
    $env:Path = "$root\bundle\Media;$oldPath"
    $tools = Get-Command dumpbin.exe -ErrorAction SilentlyContinue
    if (!$tools) {
        $finder = Join-Path ([Environment]::GetFolderPath('ProgramFilesX86')) 'Microsoft Visual Studio\Installer\vswhere.exe'
        $install = & $finder -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
        if (!$install) { throw 'Visual Studio x64 C++ tools required' }
        $tools = Get-ChildItem "$install\VC\Tools\MSVC\*\bin\Hostx64\x64\dumpbin.exe" | Sort-Object FullName -Descending | Select-Object -First 1
    }
    $bin = if ($tools -is [System.IO.FileInfo]) { $tools.DirectoryName } else { Split-Path $tools.Source }
    if (!$bin) { throw 'dumpbin.exe not found' }
    $lib = "$env:SDL_DIR\lib"
    New-Item -ItemType Directory -Force $lib | Out-Null
    $exports = & "$bin\dumpbin.exe" /nologo /exports bundle\Media\SDL2.dll | ForEach-Object {
        if ($_ -match '^\s*\d+\s+\w+\s+\w+\s+(SDL_\w+)') { $Matches[1] }
    }
    if (!$exports -or $LASTEXITCODE) { throw 'Cannot read SDL2 exports' }
    @('LIBRARY SDL2.dll', 'EXPORTS') + $exports | Set-Content "$lib\SDL2.def" -Encoding ascii
    & "$bin\lib.exe" /nologo /def:"$lib\SDL2.def" /out:"$lib\SDL2.lib" /machine:x64
    if ($LASTEXITCODE) { throw 'Cannot build SDL2.lib' }
    $target = 'x86_64-pc-windows-msvc'
    $argsList = @('--manifest-path','player\Cargo.toml','--target',$target,'--lib','--frozen','--release')
    if ($Test) {
        cargo test @argsList
        if ($LASTEXITCODE) { throw 'Player tests failed' }
    }
    cargo build @argsList
    if ($LASTEXITCODE) { throw 'Player build failed' }
    $out = "$env:CARGO_TARGET_DIR\$target\release"
    rustc --target $target player\launcher.rs --edition 2021 -O -C strip=symbols -C panic=abort -o "$out\wannedmedia.exe"
    if ($LASTEXITCODE) { throw 'Launcher build failed' }
    Copy-Item "$out\wvmedia.dll","$out\wannedmedia.exe" -Destination bundle\Media -Force
} finally {
    $env:CARGO_HOME = $oldHome
    $env:CARGO_TARGET_DIR = $oldTarget
    $env:SDL_DIR = $oldSdl
    $env:Path = $oldPath
    Pop-Location
}

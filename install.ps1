# Windows PowerShell 5.1, user-local installation. No registry or global PATH changes.
[CmdletBinding()]
param(
    [switch]$UiOnly,
    [switch]$ModelToolsOnly,
    [switch]$NonInteractive,
    [switch]$NoShortcut,
    [switch]$AcceptTelaLicense,
    [string]$TelaSource
)
$ErrorActionPreference = 'Stop'
Set-Location -LiteralPath $PSScriptRoot
$engine = Join-Path $PSScriptRoot 'engine'
$python = Join-Path $PSScriptRoot '.venv\Scripts\python.exe'
$env:PYTHONUTF8 = '1'
$version = '0.5.26'

function Test-Python313([string]$File, [string[]]$Options = @()) {
    if (-not (Test-Path -LiteralPath $File -PathType Leaf)) { return $false }
    try {
        & $File @Options -I -c 'import sys,venv;sys.exit(0 if sys.version_info[:2]==(3,13) and sys.maxsize>2**32 else 1)' 2>$null
        return ($LASTEXITCODE -eq 0)
    } catch { return $false }
}

function Get-LuminaHash([string]$Path) {
    $sha = [Security.Cryptography.SHA256]::Create()
    $file = [IO.File]::OpenRead($Path)
    try { return [BitConverter]::ToString($sha.ComputeHash($file)).Replace('-', '') }
    finally { $file.Dispose(); $sha.Dispose() }
}

function Install-Archive([string]$Name, [string]$Url, [string]$Hash, [string]$Marker) {
    $dest = Join-Path $engine $Name
    if (Test-Path -LiteralPath $dest) { throw "Incomplete $dest. Move it aside before retrying." }
    $stage = Join-Path $engine ('.setup-' + [guid]::NewGuid().ToString('N'))
    [void][IO.Directory]::CreateDirectory($stage)
    try {
        $zip = Join-Path $stage 'payload.zip'
        $unpack = Join-Path $stage 'unpacked'
        $curl = Join-Path $env:SystemRoot 'System32\curl.exe'
        Write-Host "下载 Downloading $Url"
        $downloaded = $false
        if (Test-Path -LiteralPath $curl) {
            & $curl --disable --fail --location --proto '=https' --proto-redir '=https' --connect-timeout 20 --max-time 1800 --retry 2 --progress-bar --output $zip $Url
            $downloaded = $LASTEXITCODE -eq 0
            if (-not $downloaded) { Write-Warning 'curl failed. Retrying with Windows PowerShell.' }
        }
        if (-not $downloaded) {
            [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
            $ProgressPreference = 'SilentlyContinue'
            Invoke-WebRequest -UseBasicParsing -Uri $Url -TimeoutSec 1800 -OutFile $zip
        }
        $actual = Get-LuminaHash $zip
        if ($actual -ne $Hash) {
            throw "SHA-256 mismatch for $Name. No files installed."
        }
        Add-Type -AssemblyName System.IO.Compression.FileSystem
        $archive = [IO.Compression.ZipFile]::OpenRead($zip)
        try {
            foreach ($entry in $archive.Entries) {
                if ($entry.FullName -match '(^[/\\]|:|(?:^|[/\\])\.\.(?:[/\\]|$))') {
                    throw "Unsafe archive member in $Name."
                }
            }
        } finally { $archive.Dispose() }
        [IO.Compression.ZipFile]::ExtractToDirectory($zip, $unpack)
        $source = $unpack
        if (-not (Test-Path -LiteralPath (Join-Path $source $Marker) -PathType Leaf)) {
            $dirs = @(Get-ChildItem -LiteralPath $unpack -Directory | Where-Object {
                Test-Path -LiteralPath (Join-Path $_.FullName $Marker) -PathType Leaf
            })
            if ($dirs.Count -ne 1) { throw "Unexpected $Name archive structure. Missing $Marker." }
            $source = $dirs[0].FullName
        }
        [IO.Directory]::Move($source, $dest)
    } finally {
        if ((Split-Path -Parent ([IO.Path]::GetFullPath($stage))) -eq $engine) {
            Remove-Item -LiteralPath $stage -Recurse -Force
        }
    }
}

function Install-ModelTools {
    if (-not (Test-Python313 $python)) {
        if (Test-Path -LiteralPath '.venv') { throw 'Invalid .venv. Move it aside and rerun setup.cmd.' }
        $opts = @()
        $base = Join-Path $engine 'python\tools\python.exe'
        if (-not (Test-Python313 $base)) {
            $base = $null
            foreach ($app in 'py.exe','python.exe') {
                $cmd = Get-Command $app -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
                if (-not $cmd -or $cmd.Source -like '*\Microsoft\WindowsApps\*') { continue }
                $opts = @()
                if ($app -eq 'py.exe') { $opts = @('-3.13') }
                if (Test-Python313 $cmd.Source $opts) {
                    $base = $cmd.Source
                    break
                }
            }
        }
        if (-not $base) {
            $opts = @()
            Install-Archive 'python' 'https://api.nuget.org/v3-flatcontainer/python/3.13.17/python.3.13.17.nupkg' 'dce409744b088f94c6e37ba41f8100c384c27e029e843237364c602d30d475e5' 'tools\python.exe'
            $base = Join-Path $engine 'python\tools\python.exe'
        }
        Write-Host "Python 3.13 x64  $base"
        & $base @opts -I -m venv --without-pip .venv
        if ($LASTEXITCODE) { throw 'Could not create Python environment.' }
    }
}

function Install-LuminaUI {
    # Build in the extracted project. The portable fallback never changes user PATH.
    $tools = Join-Path $engine 'rust'
    $rustup = Join-Path $tools 'rustup.exe'
    $toolchain = '1.101.0-x86_64-pc-windows-gnu'
    $env:CARGO_TARGET_DIR = Join-Path $PSScriptRoot 'target'
    $cargo = Get-Command cargo.exe -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($cargo -and -not (Test-Path -LiteralPath $rustup)) {
        Write-Host "使用已有 Cargo。Building with $($cargo.Source)"
        & $cargo.Source build --locked --release --bin lumina
    } else {
        [void][IO.Directory]::CreateDirectory($tools)
        $env:RUSTUP_HOME = Join-Path $tools 'rustup'
        $env:CARGO_HOME = Join-Path $tools 'cargo'
        $digest = '3363f8d4543cb7fc4fccd01acfd3cab48d17d6c2243e4fd8e8cc82db71ad5def'
        if (-not (Test-Path -LiteralPath $rustup)) {
            $url = 'https://static.rust-lang.org/rustup/archive/1.29.4/x86_64-pc-windows-gnu/rustup-init.exe'
            Write-Host "首次编译，下载 Rust 工具链。Downloading Rust for this folder."
            & "$env:SystemRoot\System32\curl.exe" --disable --fail --location --proto '=https' --proto-redir '=https' --retry 2 --output "$rustup.part" $url
            if ($LASTEXITCODE -or (Get-LuminaHash "$rustup.part") -ne $digest) {
                throw 'Rustup download or checksum failed.'
            }
            Move-Item -LiteralPath "$rustup.part" -Destination $rustup
        }
        if ((Get-LuminaHash $rustup) -ne $digest) { throw 'Unexpected rustup binary.' }
        if (-not (Test-Path -LiteralPath "$env:RUSTUP_HOME\toolchains\$toolchain\bin\cargo.exe")) {
            & $rustup toolchain install $toolchain --profile minimal --no-self-update
            if ($LASTEXITCODE) { throw 'Rust toolchain installation failed.' }
        }
        & $rustup run $toolchain cargo build --locked --release --bin lumina
    }
    if ($LASTEXITCODE) { throw 'Rust build failed. Check Cargo, the Windows toolchain and network access.' }
    Copy-Item -LiteralPath 'target\release\lumina.exe' -Destination 'lumina.exe'
}

function Install-LuminaMedia {
    $portable = Join-Path $engine 'ffmpeg\bin'
    if (-not ((Test-Path -LiteralPath "$portable\ffmpeg.exe") -and (Test-Path -LiteralPath "$portable\ffprobe.exe")) -and
        -not ((Get-Command ffmpeg.exe -ErrorAction SilentlyContinue) -and (Get-Command ffprobe.exe -ErrorAction SilentlyContinue))) {
        Install-Archive 'ffmpeg' 'https://github.com/GyanD/codexffmpeg/releases/download/9.1/ffmpeg-9.1-essentials_build.zip' 'b9bbbb3acece000cbeec994f856649354e52c773807841e78908374b24d658fd' 'bin\ffmpeg.exe'
    }
    $name = "tela-v$version"
    $target = Join-Path $engine $name
    if (-not (Test-Path -LiteralPath "$target\bin\tela.exe")) {
        if ($TelaSource) {
            if (Test-Path -LiteralPath $target) { throw "Incomplete $target. Move it aside before retrying." }
            foreach ($item in 'bin\tela.exe','assets','LICENSE') {
                if (-not (Test-Path -LiteralPath (Join-Path $TelaSource $item))) { throw "Missing $item in TelaSource." }
            }
            $stage = Join-Path $engine ('.setup-' + [guid]::NewGuid().ToString('N'))
            [void][IO.Directory]::CreateDirectory($stage)
            try {
                foreach ($item in 'bin','assets','presets','include','lib','LICENSE','LICENSE.LGPL-2.1','THIRD_PARTY_NOTICES.txt') {
                    $file = Join-Path $TelaSource $item
                    if (Test-Path -LiteralPath $file) { Copy-Item -LiteralPath $file -Destination $stage -Recurse }
                }
                [IO.Directory]::Move($stage, $target)
            } finally {
                if ((Test-Path -LiteralPath $stage) -and (Split-Path -Parent ([IO.Path]::GetFullPath($stage))) -eq $engine) {
                    Remove-Item -LiteralPath $stage -Recurse -Force
                }
            }
        } else {
            $driver = 0
            if (Get-Command nvidia-smi.exe -ErrorAction SilentlyContinue) {
                try {
                    $value = & nvidia-smi.exe --query-gpu=driver_version --format=csv,noheader 2>$null | Select-Object -First 1
                    if ($value -match '^(\d+)\.') { $driver = [int]$Matches[1] }
                } catch { Write-Warning 'Could not read the NVIDIA driver version.' }
            }
            if ($driver -ge 580) {
                $variant = 'cu134'
                $hash = '2c7bd3c4231fe8b67dcc29606f2ab6118b900084d6b5ede31d9263126f03fd8e'
            } else {
                if ($driver -lt 570) { Write-Warning 'Check the NVIDIA CUDA driver before rendering.' }
                $variant = 'cu128'
                $hash = 'f951161e9a1dea9ba27caf9b4a82908fda457a89844a6ff51af9736aeae5a25b'
            }
            Install-Archive $name "https://github.com/sfumato-ai/tela/releases/download/v$version/tela-windows-x86_64-$variant.zip" $hash 'bin\tela.exe'
        }
    }
}

if (-not [Environment]::Is64BitOperatingSystem) { throw 'Windows x64 required.' }
if ($ModelToolsOnly) {
    Install-ModelTools
    exit 0
}
Write-Host "Lumina H3  /  $PSScriptRoot"
if (-not $NonInteractive -and -not $UiOnly) {
    $UiOnly = (Read-Host '1 完整安装 Full setup [Enter]   2 仅界面 UI only') -eq '2'
}
if (-not $UiOnly) {
    Write-Host "Tela v$version uses BUSL-1.1 with production restrictions."
    Write-Host "https://github.com/sfumato-ai/tela/blob/v$version/LICENSE"
    if ($TelaSource -or (Test-Path -LiteralPath "$engine\tela-v$version\bin\tela.exe")) {
        Write-Host '复用已有引擎，适用原许可。Existing Tela installation remains subject to its license.'
    } elseif (-not $AcceptTelaLicense) {
        if ($NonInteractive) { throw 'Review the license and specify -AcceptTelaLicense for the download, or use -UiOnly.' }
        if ((Read-Host '接受 Tela 条款并下载？Agree to Tela terms and download? [y/N]') -notin 'y','yes') {
            Write-Host '仅安装界面。UI only.'
            $UiOnly = $true
        }
    }
}
Install-LuminaUI
if (-not $UiOnly) {
    Install-LuminaMedia
    if (-not $NonInteractive) {
        Install-ModelTools
        & $python -X utf8 manage_models.py
        if ($LASTEXITCODE) { Write-Warning '模型未完全配置。Run models.cmd to continue later.' }
    }
}
if (-not $NoShortcut -and -not $NonInteractive -and
    (Read-Host '创建桌面快捷方式？Create desktop shortcut? [Y/n]') -notin 'n','no') {
    $shortcut = Join-Path ([Environment]::GetFolderPath('DesktopDirectory')) 'Lumina H3.lnk'
    if (Test-Path -LiteralPath $shortcut) {
        Write-Warning 'An existing shortcut was left unchanged.'
    } else {
        $lnk = (New-Object -ComObject WScript.Shell).CreateShortcut($shortcut)
        $lnk.TargetPath = Join-Path $PSScriptRoot 'launch.cmd'
        $lnk.WorkingDirectory = $PSScriptRoot
        $lnk.IconLocation = (Join-Path $PSScriptRoot 'lumina.ico') + ',0'
        $lnk.Save()
    }
}
Write-Host '安装完成。双击 launch.cmd 启动。Setup complete. Run launch.cmd.'
exit 0

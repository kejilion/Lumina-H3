# Windows PowerShell 5.1, user-local installation. No registry or global PATH changes.
[CmdletBinding()]
param(
    [switch]$UiOnly,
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
$env:PIP_DISABLE_PIP_VERSION_CHECK = '1'
$version = '0.5.25'

function Test-Python313([string]$File, [string[]]$Options = @()) {
    if (-not (Test-Path -LiteralPath $File -PathType Leaf)) { return $false }
    try {
        & $File @Options -I -c 'import sys,venv;sys.exit(0 if sys.version_info[:2]==(3,13) and sys.maxsize>2**32 else 1)' 2>$null
        return ($LASTEXITCODE -eq 0)
    } catch { return $false }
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
        $sha = [Security.Cryptography.SHA256]::Create()
        $file = [IO.File]::OpenRead($zip)
        try { $actual = [BitConverter]::ToString($sha.ComputeHash($file)).Replace('-', '') }
        finally { $file.Dispose(); $sha.Dispose() }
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

function Install-LuminaUI {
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
        & $base @opts -I -m venv .venv
        if ($LASTEXITCODE) { throw 'Could not create Python environment.' }
    }
    & $python -I -m pip install --only-binary=:all: -r requirements.txt
    if ($LASTEXITCODE) { throw 'Python dependency installation failed.' }
    & $python -X utf8 -c 'import server'
    if ($LASTEXITCODE) { throw 'Lumina import failed.' }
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
                $hash = '615f7e5f58e0d6904fac2bbacbe83673f0e14868e56e6690ee2eb0c481d4b80f'
            } else {
                if ($driver -lt 570) { Write-Warning 'Check the NVIDIA CUDA driver before rendering.' }
                $variant = 'cu128'
                $hash = 'd3484530f6e35c2ceb823e038dd98d5b43aadb5c77b068a321f90b4afaf5d292'
            }
            Install-Archive $name "https://github.com/sfumato-ai/tela/releases/download/v$version/tela-windows-x86_64-$variant.zip" $hash 'bin\tela.exe'
        }
    }
}

if (-not [Environment]::Is64BitOperatingSystem) { throw 'Windows x64 required.' }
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
        & $python -X utf8 manage_models.py
        if ($LASTEXITCODE) { Write-Warning '模型未完全配置。Run manage_models.py to continue later.' }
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

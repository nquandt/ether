# Installs `ether` @VERSION@ for you, with no admin rights:
#   irm @BASE@/get/install.ps1 | iex
# $env:ETHER_DIR changes the folder. Default: %LOCALAPPDATA%\Programs\Ether
& {
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue'
    $sums = @{
        @SUMS@
    }
    $root = 'ether-@VERSION@-x86_64-pc-windows-msvc'
    $sum = $sums["$root.zip"]
    if (-not $sum) { throw 'This release has no program for Windows.' }
    $dir = $env:ETHER_DIR
    if (-not $dir) { $dir = Join-Path $env:LOCALAPPDATA 'Programs\Ether' }
    $tmp = Join-Path ([IO.Path]::GetTempPath()) ('ether-' + [Guid]::NewGuid())
    New-Item -ItemType Directory $tmp | Out-Null
    try {
        Write-Host 'Getting ether @VERSION@ from @BASE@'
        Invoke-WebRequest -UseBasicParsing "@BASE@/get/v@VERSION@/$root.zip" -OutFile "$tmp\ether.zip"
        # .NET, not Get-FileHash and Expand-Archive: Windows PowerShell does not
        # find those when PowerShell 7 started it.
        $sha = [Security.Cryptography.SHA256]::Create()
        $got = $sha.ComputeHash([IO.File]::ReadAllBytes("$tmp\ether.zip"))
        if ([BitConverter]::ToString($got).Replace('-', '') -ne $sum) {
            throw 'The file is not the one of the release (SHA-256). Nothing is installed.'
        }
        Add-Type -AssemblyName System.IO.Compression.FileSystem
        [IO.Compression.ZipFile]::ExtractToDirectory("$tmp\ether.zip", $tmp)
        & "$tmp\$root\ether.exe" update --into $dir --from '@BASE@'
        if ($LASTEXITCODE -ne 0) { throw 'ether is not installed.' }
    } finally {
        Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
    }
}

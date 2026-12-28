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
        if ((Get-FileHash -Algorithm SHA256 "$tmp\ether.zip").Hash -ne $sum) {
            throw 'The file is not the one of the release (SHA-256). Nothing is installed.'
        }
        Expand-Archive "$tmp\ether.zip" $tmp
        & "$tmp\$root\ether.exe" update --into $dir --from '@BASE@'
        if ($LASTEXITCODE -ne 0) { throw 'ether is not installed.' }
    } finally {
        Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
    }
}

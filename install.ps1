# Install gitlook on Windows:
#   irm https://raw.githubusercontent.com/m42e/gitlook/main/install.ps1 | iex
#
# $env:GITLOOK_VERSION      version to install, like v0.1.0 (default: latest)
# $env:GITLOOK_INSTALL_DIR  where to put the program (default: %LOCALAPPDATA%\Programs\gitlook)

function Install-Gitlook {
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue' # makes downloads a lot faster in PowerShell 5
    [Net.ServicePointManager]::SecurityProtocol =
        [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

    $releases = if ($env:GITLOOK_RELEASES) { $env:GITLOOK_RELEASES } else { 'https://github.com/m42e/gitlook/releases' }
    $dir = if ($env:GITLOOK_INSTALL_DIR) { $env:GITLOOK_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA 'Programs\gitlook' }

    # The variable of this process is wrong if PowerShell itself runs emulated.
    $machine = 'HKLM:\SYSTEM\CurrentControlSet\Control\Session Manager\Environment'
    $arch = switch ((Get-ItemProperty $machine).PROCESSOR_ARCHITECTURE) {
        'AMD64' { 'amd64' }
        'ARM64' { 'arm64' }
        default { throw "gitlook: no release for $_" }
    }
    $file = "gitlook-windows-$arch.exe"
    $url = if ($env:GITLOOK_VERSION) {
        "$releases/download/v$($env:GITLOOK_VERSION -replace '^v', '')"
    } else {
        "$releases/latest/download"
    }

    New-Item -ItemType Directory -Force $dir | Out-Null
    $exe = Join-Path $dir 'gitlook.exe'
    $old = Join-Path $dir 'gitlook.old.exe'
    $tmp = Join-Path $dir ".gitlook-install-$PID.exe"
    $sums = "$tmp.sums"
    try {
        Write-Host "Downloading $file ..."
        Invoke-WebRequest -UseBasicParsing "$url/SHA256SUMS" -OutFile $sums
        Invoke-WebRequest -UseBasicParsing "$url/$file" -OutFile $tmp

        $line = Get-Content $sums | Where-Object { ($_ -split '\s+\*?', 2)[1] -eq $file }
        if (-not $line) { throw "gitlook: this release has no checksum for $file" }
        if ((Get-FileHash -Algorithm SHA256 $tmp).Hash -ne ($line -split '\s+')[0]) {
            throw 'gitlook: the download is damaged (wrong checksum)'
        }
        $installed = & $tmp --version
        if ($LASTEXITCODE -ne 0) { throw 'gitlook: the program does not run on this machine' }

        # A running program can't be overwritten, but moved away.
        if (Test-Path $exe) {
            Remove-Item -Force $old -ErrorAction SilentlyContinue
            Move-Item -Force $exe $old
        }
        Move-Item -Force $tmp $exe
        Remove-Item -Force $old -ErrorAction SilentlyContinue
        Write-Host "Installed $installed to $exe"
    } finally {
        Remove-Item -Force $tmp, $sums -ErrorAction SilentlyContinue
    }

    # Read the raw value, to not replace variables like %USERPROFILE% in it for good.
    $key = Get-Item 'HKCU:\Environment'
    $path = $key.GetValue('Path', '', 'DoNotExpandEnvironmentNames')
    if (($path -split ';') -notcontains $dir) {
        $new = (@($path.TrimEnd(';'), $dir) | Where-Object { $_ }) -join ';'
        Set-ItemProperty 'HKCU:\Environment' Path $new -Type ExpandString
        # Setting any variable this way tells running programs about the change.
        [Environment]::SetEnvironmentVariable('GITLOOK_INSTALLING', '1', 'User')
        [Environment]::SetEnvironmentVariable('GITLOOK_INSTALLING', $null, 'User')
        Write-Host "Added $dir to your PATH, open a new terminal to use it."
    }
    if (($env:Path -split ';') -notcontains $dir) { $env:Path += ";$dir" }
    if (-not (Get-Command git -ErrorAction SilentlyContinue)) {
        Write-Host 'Note: gitlook needs git, which was not found.'
    }
}

Install-Gitlook

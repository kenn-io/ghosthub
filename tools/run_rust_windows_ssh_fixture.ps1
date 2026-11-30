param(
    [switch]$AllowUserSshConfig,
    [switch]$InstallOpenSshServer,
    [string]$ControllerPath
)

$ErrorActionPreference = "Stop"

if (-not $AllowUserSshConfig) {
    throw "Win32-OpenSSH resolves config from the account profile. Pass -AllowUserSshConfig in disposable CI environments only."
}

$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$rustDir = Join-Path $repoRoot "rust"
if (-not $ControllerPath) {
    $arch = if ($env:PROCESSOR_ARCHITECTURE -eq "ARM64") { "arm64" } else { "amd64" }
    $ControllerPath = Join-Path $repoRoot ".build\kwt\variants\windows-$arch\kwt"
}
if (-not (Test-Path -LiteralPath $ControllerPath)) {
    throw "Staged native Windows KWT controller not found at $ControllerPath"
}

$sshExe = "C:\Windows\System32\OpenSSH\ssh.exe"
$keygenExe = "C:\Windows\System32\OpenSSH\ssh-keygen.exe"
if (-not (Test-Path -LiteralPath $sshExe) -or -not (Test-Path -LiteralPath $keygenExe)) {
    throw "Windows OpenSSH Client executables not found under C:\Windows\System32\OpenSSH"
}

function Find-Sshd {
    foreach ($candidate in @(
        "C:\Windows\System32\OpenSSH\sshd.exe",
        "C:\Program Files\OpenSSH\sshd.exe"
    )) {
        if (Test-Path -LiteralPath $candidate) {
            return $candidate
        }
    }
    return $null
}

$sshdExe = Find-Sshd
if (-not $sshdExe -and $InstallOpenSshServer) {
    Write-Host "Installing Windows OpenSSH Server optional capability for loopback acceptance..."
    Add-WindowsCapability -Online -Name "OpenSSH.Server~~~~0.0.1.0" | Out-Null
    $sshdExe = Find-Sshd
}
if (-not $sshdExe) {
    throw "OpenSSH Server (sshd.exe) is not installed. Pass -InstallOpenSshServer in disposable CI."
}

$fixtureRoot = Join-Path ([System.IO.Path]::GetTempPath()) ("ghosthub-win-ssh-" + [guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $fixtureRoot -Force | Out-Null

$userSshDir = Join-Path $env:USERPROFILE ".ssh"
$userSshConfig = Join-Path $userSshDir "config"
$hadExistingConfig = Test-Path -LiteralPath $userSshConfig
$existingConfigBytes = if ($hadExistingConfig) { [System.IO.File]::ReadAllBytes($userSshConfig) } else { $null }
$sshdProc = $null

try {
    $hostKey = Join-Path $fixtureRoot "host_key"
    $clientKey = Join-Path $fixtureRoot "client_key"
    $authorizedKeys = Join-Path $fixtureRoot "authorized_keys"
    $knownHosts = Join-Path $fixtureRoot "known_hosts"
    $sshdConfig = Join-Path $fixtureRoot "sshd_config"
    $sshdLog = Join-Path $fixtureRoot "sshd.log"
    $sshdPid = Join-Path $fixtureRoot "sshd.pid"

    $hostGen = Start-Process -FilePath $keygenExe -ArgumentList "-q -t ed25519 -N `"`" -f `"$hostKey`"" -Wait -NoNewWindow -PassThru
    if ($hostGen.ExitCode -ne 0) { throw "ssh-keygen host key failed with exit code $($hostGen.ExitCode)" }
    $clientGen = Start-Process -FilePath $keygenExe -ArgumentList "-q -t ed25519 -N `"`" -f `"$clientKey`"" -Wait -NoNewWindow -PassThru
    if ($clientGen.ExitCode -ne 0) { throw "ssh-keygen client key failed with exit code $($clientGen.ExitCode)" }
    Copy-Item -LiteralPath "$clientKey.pub" -Destination $authorizedKeys -Force

    $listener = [System.Net.Sockets.TcpListener]::new([System.Net.IPAddress]::Loopback, 0)
    $listener.Start()
    $port = $listener.LocalEndpoint.Port
    $listener.Stop()

    @"
Port $port
ListenAddress 127.0.0.1
HostKey "$hostKey"
AuthorizedKeysFile "$authorizedKeys"
StrictModes no
PidFile "$sshdPid"
PasswordAuthentication no
PubkeyAuthentication yes
LogLevel VERBOSE
"@ | Set-Content -LiteralPath $sshdConfig -Encoding ASCII

    New-Item -ItemType Directory -Path $userSshDir -Force | Out-Null
    $alias = "ghosthub-ci-loopback"
    $block = @"
Host $alias
  HostName 127.0.0.1
  Port $port
  User $env:USERNAME
  IdentityFile "$clientKey"
  IdentitiesOnly yes
  UserKnownHostsFile "$knownHosts"
  GlobalKnownHostsFile NUL
"@
    $utf8NoBom = [System.Text.UTF8Encoding]::new($false)
    if ($hadExistingConfig) {
        $existingText = $utf8NoBom.GetString($existingConfigBytes)
        [System.IO.File]::WriteAllText($userSshConfig, ($block + "`r`n`r`n" + $existingText), $utf8NoBom)
    } else {
        [System.IO.File]::WriteAllText($userSshConfig, $block, $utf8NoBom)
    }

    $sshdProc = Start-Process -FilePath $sshdExe -ArgumentList @("-f", $sshdConfig, "-D", "-E", $sshdLog) -PassThru -NoNewWindow
    $deadline = [DateTime]::UtcNow.AddSeconds(10)
    $ready = $false
    while ([DateTime]::UtcNow -lt $deadline) {
        if ($sshdProc.HasExited) {
            $logText = if (Test-Path -LiteralPath $sshdLog) { Get-Content -LiteralPath $sshdLog -Raw } else { "" }
            throw "sshd.exe exited early with code $($sshdProc.ExitCode):`n$logText"
        }
        try {
            $tcp = [System.Net.Sockets.TcpClient]::new()
            $tcp.Connect([System.Net.IPAddress]::Loopback, $port)
            $tcp.Dispose()
            $ready = $true
            break
        } catch {
            Start-Sleep -Milliseconds 100
        }
    }
    if (-not $ready) {
        throw "Timed out waiting for loopback sshd.exe on 127.0.0.1:$port"
    }

    Push-Location $rustDir
    try {
        $env:GHOSTHUB_KWT_CONTROLLER_BUNDLE_TEST = $ControllerPath
        $env:GHOSTHUB_SSH_LEASE_TARGET = $alias
        & cargo test --locked -p ghosthub-host --test kwt_ssh_lease_live -- --ignored --nocapture
        $testExit = $LASTEXITCODE
        if ($testExit -ne 0) {
            if ($sshdProc -and -not $sshdProc.HasExited) {
                Stop-Process -Id $sshdProc.Id -Force -ErrorAction SilentlyContinue
                $sshdProc.WaitForExit(3000) | Out-Null
            }
            if (Test-Path -LiteralPath $sshdLog) {
                Write-Host "Loopback sshd log:"
                Get-Content -LiteralPath $sshdLog | Select-Object -Last 40 | ForEach-Object { Write-Host $_ }
            }
            exit $testExit
        }
    } finally {
        Pop-Location
    }
} finally {
    if ($sshdProc -and -not $sshdProc.HasExited) {
        Stop-Process -Id $sshdProc.Id -Force -ErrorAction SilentlyContinue
    }
    if ($hadExistingConfig) {
        [System.IO.File]::WriteAllBytes($userSshConfig, $existingConfigBytes)
    } elseif (Test-Path -LiteralPath $userSshConfig) {
        Remove-Item -LiteralPath $userSshConfig -Force -ErrorAction SilentlyContinue
    }
    Remove-Item -LiteralPath $fixtureRoot -Recurse -Force -ErrorAction SilentlyContinue
}

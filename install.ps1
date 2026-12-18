# SPDX-License-Identifier: Apache-2.0
#
# Installs `propel` (and its `ppl` alias) on Windows, then the Propel modules named:
#
#   & ([scriptblock]::Create((irm https://raw.githubusercontent.com/propelmc/propel/main/install.ps1))) dev   # or box
#   irm https://raw.githubusercontent.com/propelmc/propel/main/install.ps1 | iex          # propel alone
#
# 1. Downloads propel-x86_64-pc-windows-msvc.exe and the release's SHA256SUMS, and checks the
#    binary against it. With `minisign` on PATH, SHA256SUMS's signature is checked too.
# 2. Puts it in <root>\bin (<root>: $env:PROPEL_HOME, else %LOCALAPPDATA%\propel) as
#    propel.exe, and ppl.exe a copy of it.
# 3. Adds <root>\bin to the user's PATH (in a GitHub Actions job, to $env:GITHUB_PATH).
# 4. Runs `propel install <modules>`.
#
# Environment: PROPEL_HOME (`propel` finds it again from where it is installed, so new shells
# needn't set it), PROPEL_VERSION (a release, default the latest),
# PROPEL_NO_MODIFY_PATH=1 (leave PATH alone), PROPEL_INSTALL_BASE (the release server) and
# PROPEL_INSTALL_PUBKEY (the key SHA256SUMS is checked with), both for tests.

param([Parameter(ValueFromRemainingArguments = $true)][string[]]$Modules = @())

$Repo = 'propelmc/propel'
# Propel's release key (.github/minisign.pub; a test keeps the two equal).
$PubKey = if ($env:PROPEL_INSTALL_PUBKEY) { $env:PROPEL_INSTALL_PUBKEY } else { 'RWT1Uznh1jR5gcQ29DPmp8sloKb5vH1SIYJGImrHURvnh+ochnm10cdg' }

# Thrown, not `exit`: under `irm | iex`, exit would close the user's PowerShell window.
function Fail([string]$Message) {
    throw [System.Exception]::new("propel-install: $Message")
}

function Get-Url([string]$Url, [string]$OutFile) {
    try {
        Invoke-WebRequest -Uri $Url -OutFile $OutFile -UseBasicParsing
    } catch {
        Fail "couldn't download ${Url}: $($_.Exception.Message)"
    }
}

function Install-Propel([string[]]$Modules) {
    # Set here, in the function's scope: under `iex` the script's own scope is the user's session.
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue'
    Set-StrictMode -Version 3
    # Windows PowerShell 5.1 may not offer TLS 1.2 by default, which GitHub requires.
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
    foreach ($m in $Modules) {
        if ($m.StartsWith('-')) { Fail "unknown option $m (usage: install.ps1 [module...])" }
    }

    $Base = if ($env:PROPEL_INSTALL_BASE) { $env:PROPEL_INSTALL_BASE.TrimEnd('/') } else { 'https://github.com' }
    if (-not ($Base.StartsWith('https://') -or $Base -match '^http://(127\.0\.0\.1|localhost):')) {
        Fail "PROPEL_INSTALL_BASE must be an https:// URL"
    }
    # A relative PROPEL_HOME is taken from PowerShell's current location ($PWD), which
    # [IO.Path]::GetFullPath would ignore (the process's directory doesn't follow `cd`).
    $Root = if ($env:PROPEL_HOME) {
        $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($env:PROPEL_HOME)
    } else {
        Join-Path $env:LOCALAPPDATA 'propel'
    }
    $Bin = Join-Path $Root 'bin'

    $Arch = $env:PROCESSOR_ARCHITECTURE
    if ($env:PROCESSOR_ARCHITEW6432) { $Arch = $env:PROCESSOR_ARCHITEW6432 }
    # Windows on Arm runs the x64 build under emulation.
    if ($Arch -ne 'AMD64' -and $Arch -ne 'ARM64') { Fail "Propel doesn't support $Arch processors" }
    $Target = 'x86_64-pc-windows-msvc'
    $File = "propel-$Target.exe"

    $Url = if ($env:PROPEL_VERSION) {
        "$Base/$Repo/releases/download/v$($env:PROPEL_VERSION.TrimStart('v'))"
    } else {
        "$Base/$Repo/releases/latest/download"
    }

    # Plain ASCII glyphs (`ok`, `x`) and no colors, unlike install.sh: Windows PowerShell 5.1
    # reads a BOM-less script as the ANSI code page and its console may not render them.
    [Console]::Error.WriteLine("`n  Propel installer`n")
    $Tmp = Join-Path ([IO.Path]::GetTempPath()) ("propel-install-" + [guid]::NewGuid())
    New-Item -ItemType Directory -Path $Tmp | Out-Null
    try {
        [Console]::Error.WriteLine("  Downloading propel for $Target...")
        $Sums = Join-Path $Tmp 'SHA256SUMS'
        Get-Url "$Url/SHA256SUMS" $Sums
        if (Get-Command minisign -ErrorAction SilentlyContinue) {
            Get-Url "$Url/SHA256SUMS.minisig" "$Sums.minisig"
            & minisign -Vq -P $PubKey -m $Sums | Out-Null
            if ($LASTEXITCODE -ne 0) { Fail "SHA256SUMS's signature doesn't verify with Propel's release key" }
        }
        $Want = $null
        foreach ($line in Get-Content $Sums) {
            $parts = $line -split '\s+', 2
            if ($parts.Count -eq 2 -and $parts[1].TrimStart('*') -eq $File) { $Want = $parts[0].ToLowerInvariant(); break }
        }
        if (-not $Want) { Fail "this release has no build for $Target" }
        $Download = Join-Path $Tmp $File
        Get-Url "$Url/$File" $Download
        $Got = (Get-FileHash -Algorithm SHA256 $Download).Hash.ToLowerInvariant()
        if ($Got -ne $Want) { Fail "the download is corrupt (SHA-256 $Got, expected $Want)" }

        New-Item -ItemType Directory -Force -Path $Bin | Out-Null
        foreach ($name in 'propel.exe', 'ppl.exe') {
            $dest = Join-Path $Bin $name
            # A running propel.exe can't be replaced, but it can be renamed (`propel` removes the .old).
            $old = "$dest.old"
            $moved = $false
            if (Test-Path $dest) {
                Remove-Item -Force $old -ErrorAction SilentlyContinue
                Move-Item -Force $dest $old
                $moved = $true
            }
            try {
                Copy-Item $Download $dest
            } catch {
                # Never leave no propel.exe: put the previous one back.
                Remove-Item -Force $dest -ErrorAction SilentlyContinue
                if ($moved) { Move-Item -Force $old $dest }
                Fail "couldn't write ${dest}: $($_.Exception.Message)"
            }
        }
    } finally {
        Remove-Item -Recurse -Force $Tmp -ErrorAction SilentlyContinue
    }

    $Propel = Join-Path $Bin 'propel.exe'
    $Version = (& $Propel --version) -replace '^propel ', ''
    [Console]::Error.WriteLine("  ok propel $Version in $Bin")

    if ($env:GITHUB_PATH) {
        Add-Content -Path $env:GITHUB_PATH -Value $Bin
    } elseif ($env:PROPEL_NO_MODIFY_PATH -ne '1') {
        # Read and written through the registry: [Environment]'s Path comes back with %VARS%
        # expanded and goes back as REG_SZ, which would freeze the user's REG_EXPAND_SZ entries.
        $Key = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey('Environment')
        try {
            $UserPath = [string]$Key.GetValue('Path', '', [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
            $Entries = @($UserPath -split ';' | Where-Object { $_ })
            if ($Entries -notcontains $Bin) {
                $Key.SetValue('Path', ((@($Bin) + $Entries) -join ';'), [Microsoft.Win32.RegistryValueKind]::ExpandString)
                # Setting a user variable broadcasts WM_SETTINGCHANGE, so new terminals see the PATH.
                [Environment]::SetEnvironmentVariable('PROPEL_INSTALL', '1', 'User')
                [Environment]::SetEnvironmentVariable('PROPEL_INSTALL', $null, 'User')
                [Console]::Error.WriteLine("  Added $Bin to your PATH (open a new terminal to use it)")
            }
        } finally {
            $Key.Dispose()
        }
    }
    if (($env:Path -split ';') -notcontains $Bin) { $env:Path = "$Bin;$env:Path" }

    return $Propel
}

# Run as a file (`powershell -File install.ps1 dev`, the GitHub Action), a failure is the exit
# code; through `iex` or a scriptblock it is $LASTEXITCODE and the window stays. Success never
# exits: under `iex` inside a script (a `shell: pwsh` step) $PSCommandPath is that script's, and
# `exit 0` would end it before its next line.
$AsFile = [bool]$PSCommandPath
$Code = 0
try {
    $Propel = Install-Propel $Modules
    # Not inside the function: its output would be captured instead of reaching the terminal.
    if ($Modules.Count -gt 0) {
        & $Propel install @Modules
        $Code = $LASTEXITCODE
    } else {
        [Console]::Error.WriteLine("`n  Next  propel install dev`n")
    }
} catch {
    $Message = $_.Exception.Message -replace '^propel-install: ', ''
    [Console]::Error.WriteLine("`n  x  $Message`n")
    $Code = 1
}
if ($Code -ne 0) {
    $global:LASTEXITCODE = $Code
    if ($AsFile) { exit $Code }
}

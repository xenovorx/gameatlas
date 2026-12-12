$ErrorActionPreference = "Stop"
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12

$Repo = if ($env:GAMEATLAS_REPO) { $env:GAMEATLAS_REPO } else { "xenovorx/gameatlas" }
$InstallDir = Join-Path $env:LOCALAPPDATA "GameAtlas"
$Target = "x86_64-pc-windows-msvc"

Write-Host "Checking latest GameAtlas release from github.com/$Repo..."
$ProbeUrl = "https://github.com/$Repo/releases/latest/download/_"
$Req = [System.Net.HttpWebRequest]::Create($ProbeUrl)
$Req.Method = "HEAD"
$Req.AllowAutoRedirect = $false
$Resp = $Req.GetResponse()
$Loc = $Resp.Headers["Location"]
$Resp.Close()

if (-not $Loc -or $Loc -notmatch "/releases/download/([^/]+)/") {
    throw "Could not resolve latest release tag from GitHub."
}
$Tag = $Matches[1]
$Asset = "gameatlas-$Tag-$Target.zip"

$Tmp = Join-Path ([System.IO.Path]::GetTempPath()) ("gameatlas-install-" + [System.Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $Tmp | Out-Null

try {
    $ZipPath = Join-Path $Tmp $Asset
    $SumsPath = Join-Path $Tmp "SHA256SUMS"
    Write-Host "Downloading $Asset..."
    Invoke-WebRequest -UseBasicParsing -Uri "https://github.com/$Repo/releases/download/$Tag/$Asset" -OutFile $ZipPath
    Invoke-WebRequest -UseBasicParsing -Uri "https://github.com/$Repo/releases/download/$Tag/SHA256SUMS" -OutFile $SumsPath

    $Expected = $null
    foreach ($Line in Get-Content $SumsPath) {
        if ($Line -match "^([0-9a-fA-F]{64})\s+\*?(.+)$") {
            $Name = Split-Path $Matches[2].Trim() -Leaf
            if ($Name -eq $Asset) {
                $Expected = $Matches[1].ToLowerInvariant()
                break
            }
        }
    }
    if (-not $Expected) { throw "Checksum for $Asset not found in SHA256SUMS." }

    $Actual = (Get-FileHash -Algorithm SHA256 -Path $ZipPath).Hash.ToLowerInvariant()
    if ($Actual -ne $Expected) {
        throw "SHA-256 mismatch for $Asset (expected $Expected, got $Actual)."
    }

    New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
    Expand-Archive -Path $ZipPath -DestinationPath $Tmp -Force
    $ExeDest = Join-Path $InstallDir "gameatlas.exe"
    Get-Process -Name gameatlas -ErrorAction SilentlyContinue | Stop-Process -Force
    if (Test-Path $ExeDest) {
        $Prev = Join-Path $InstallDir "gameatlas.exe.prev"
        Remove-Item -Force -ErrorAction SilentlyContinue $Prev
        Move-Item -Force $ExeDest $Prev
    }
    Copy-Item -Force (Join-Path $Tmp "gameatlas.exe") $ExeDest

    $Shell = New-Object -ComObject WScript.Shell
    $StartMenu = Join-Path $env:APPDATA "Microsoft\Windows\Start Menu\Programs\GameAtlas.lnk"
    $Shortcut = $Shell.CreateShortcut($StartMenu)
    $Shortcut.TargetPath = $ExeDest
    $Shortcut.WorkingDirectory = $InstallDir
    $Shortcut.Description = "GameAtlas companion map server"
    $Shortcut.Save()

    $Startup = Join-Path $env:APPDATA "Microsoft\Windows\Start Menu\Programs\Startup\GameAtlas.lnk"
    $StartupLink = $Shell.CreateShortcut($Startup)
    $StartupLink.TargetPath = $ExeDest
    $StartupLink.Arguments = "--no-browser"
    $StartupLink.WorkingDirectory = $InstallDir
    $StartupLink.Description = "GameAtlas companion map server"
    $StartupLink.Save()

    Write-Host "Installed $ExeDest ($Tag) and added Start Menu + Startup shortcuts."
    Start-Process -FilePath $ExeDest -WorkingDirectory $InstallDir
} finally {
    Remove-Item -Recurse -Force -ErrorAction SilentlyContinue $Tmp
}

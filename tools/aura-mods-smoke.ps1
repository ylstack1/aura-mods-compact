#requires -Version 5.1
<#
AURA mods smoke test.

Runs a short game start (the intro is skipped, the game is stopped after
-Seconds) with the mod layer on and LARP_TRACE_FILES=1, then writes one zip
with the results. No manual clicks in the game are needed.

What it checks:
  - bin\ has aura.exe, vodka.exe, larp.exe, aura_core.dll and D3D12\D3D12Core.dll
  - the [Mods] settings file the engine will read (temporary [Mods] added,
    the original is restored at the end)
  - aura_mods.log: header, active profile, hook install results, proxies,
    plugins, add-on packs, trace lines (every title file request), redirects,
    dlclist lines
  - logs\play.log: known fatal errors from the game start
  - game folder unchanged: size + time (or SHA256 with -FullHash)

The created mod folders (mods\, plugins\) are the normal layout and are kept.
Settings files are restored unless -KeepSettings is given.

Examples:
  # normal check with the aura.exe stub and AUTO profile, 45 seconds
  powershell -ExecutionPolicy Bypass -File tools\aura-mods-smoke.ps1

  # test all three stubs, 20 seconds each
  powershell -ExecutionPolicy Bypass -File tools\aura-mods-smoke.ps1 -AllProfiles -Seconds 20

  # build first, copy the new files into bin\, and test with a test plugin
  powershell -ExecutionPolicy Bypass -File tools\aura-mods-smoke.ps1 -Build -AsiPath C:\path\Test.asi

  # compare full SHA256 of the game folder (slower on a large game folder)
  powershell -ExecutionPolicy Bypass -File tools\aura-mods-smoke.ps1 -FullHash

Send the zip (aura-mods-report-<date>.zip in the AURA folder) back.
#>
param(
    [string]$AppRoot = '',
    [string]$GameDir = '',
    [ValidateSet('aura', 'vodka', 'larp')]
    [string]$Stub = 'aura',
    [ValidateSet('AUTO', 'AURA', 'VODKA', 'LARP')]
    [string]$Profile = 'AUTO',
    [int]$Seconds = 45,
    [switch]$AllProfiles,
    [switch]$FullHash,
    [string]$AsiPath = '',
    [switch]$KeepSettings,
    [switch]$Build
)

$ErrorActionPreference = 'Stop'

function Find-AppRoot {
    param([string]$Given)
    if ($Given) { return (Resolve-Path -LiteralPath $Given).Path }
    if (Test-Path -LiteralPath (Join-Path $PSScriptRoot 'bin\aura.exe')) { return $PSScriptRoot }
    if ((Split-Path -Leaf $PSScriptRoot) -ieq 'bin') { return (Split-Path -Parent $PSScriptRoot) }
    if (Test-Path -LiteralPath (Join-Path (Get-Location) 'bin\aura.exe')) { return (Get-Location).Path }
    throw "Cannot find the AURA folder (the folder with bin\aura.exe). Pass -AppRoot <AURA folder>."
}

function Find-TitleId {
    param([string]$Root)
    $manifest = Join-Path $Root 'MicrosoftGame.config'
    if (-not (Test-Path -LiteralPath $manifest)) { return $null }
    $text = Get-Content -LiteralPath $manifest -Raw -ErrorAction SilentlyContinue
    if ($text -and $text -match '(?is)<TitleId>\s*([A-Za-z0-9_-]{1,32})\s*</TitleId>') {
        return $Matches[1].ToUpperInvariant()
    }
    return $null
}

function Read-IniValue {
    param([string]$Path, [string]$Key)
    if (-not (Test-Path -LiteralPath $Path)) { return $null }
    foreach ($line in Get-Content -LiteralPath $Path) {
        $t = ($line -replace '[;#].*$', '').Trim()
        if (-not $t -or $t.StartsWith('[')) { continue }
        $kv = $t -split '=', 2
        if ($kv.Count -eq 2 -and $kv[0].Trim() -ieq $Key) {
            $v = $kv[1].Trim().Trim('"').Trim("'").Trim()
            if ($v) { return $v }
        }
    }
    return $null
}

# Reads the `$env:LARP_*` lines of the launcher so the test starts the game
# the same way the launcher does (graphics options stay as the user has them).
function Get-LauncherEnv {
    param([string]$Launcher, [string]$Bin, [string]$Here)
    $envs = @{}
    if (-not (Test-Path -LiteralPath $Launcher)) { return $envs }
    foreach ($line in Get-Content -LiteralPath $Launcher) {
        if ($line -notmatch "^\s*\`$env:(LARP_[A-Z0-9_]+)\s*=\s*(.+?)\s*$") { continue }
        $key = $Matches[1]
        $raw = $Matches[2]
        if ($raw -match "^'([^']*)'$") {
            $envs[$key] = $Matches[1] -replace '\$bin', $Bin -replace '\$here', $Here
        } elseif ($raw -match "^Join-Path\s+\`$bin\s+'([^']+)'$") {
            $envs[$key] = Join-Path $Bin $Matches[1]
        } elseif ($raw -match "^Join-Path\s+\`$here\s+'([^']+)'$") {
            $envs[$key] = Join-Path $Here $Matches[1]
        }
    }
    return $envs
}

function Get-Snapshot {
    param([string]$Dir, [switch]$Hash)
    $rows = @()
    $files = Get-ChildItem -LiteralPath $Dir -Recurse -File -ErrorAction SilentlyContinue
    foreach ($f in $files) {
        $rel = $f.FullName.Substring($Dir.Length).TrimStart('\')
        if ($Hash) {
            $h = (Get-FileHash -LiteralPath $f.FullName -Algorithm SHA256).Hash
            $rows += ("{0}|{1}|{2}|{3}" -f $rel, $f.Length, $f.LastWriteTimeUtc.Ticks, $h)
        } else {
            $rows += ("{0}|{1}|{2}" -f $rel, $f.Length, $f.LastWriteTimeUtc.Ticks)
        }
    }
    return ($rows | Sort-Object)
}

function Compare-Snapshots {
    param([string[]]$Before, [string[]]$After)
    $removed = @($Before | Where-Object { $After -notcontains $_ })
    $added = @($After | Where-Object { $Before -notcontains $_ })
    return @{ Removed = $removed; Added = $added }
}

function Test-Run {
    param(
        [string]$Label,
        [string]$StubName,
        [string]$ForcedProfile,
        [int]$RunSeconds,
        [string]$Bin,
        [string]$Here,
        [string]$Title,
        [hashtable]$BaseEnv,
        [string]$ReportDir
    )
    $lines = New-Object System.Collections.Generic.List[string]
    $exe = Join-Path $Bin ($StubName + '.exe')
    $result = @{ Label = $Label; Pass = $true; Problems = @(); TraceLines = 0 }

    $modLog = Join-Path $Here 'aura_mods.log'
    $oldLog = Join-Path $Here 'aura_mods.log.smoke-old'
    if (Test-Path -LiteralPath $modLog) {
        Remove-Item -LiteralPath $oldLog -Force -ErrorAction SilentlyContinue
        Move-Item -LiteralPath $modLog -Destination $oldLog -Force
    }
    $stdout = Join-Path $ReportDir ("run-{0}-stdout.txt" -f $Label)
    $stderr = Join-Path $ReportDir ("run-{0}-stderr.txt" -f $Label)

    # Clear LARP_* from the shell, then set the launcher's values plus trace.
    Get-ChildItem env:LARP_* -ErrorAction SilentlyContinue | ForEach-Object {
        Remove-Item "env:$($_.Name)" -ErrorAction SilentlyContinue
    }
    foreach ($k in $BaseEnv.Keys) { Set-Item -Path "env:$k" -Value $BaseEnv[$k] }
    $env:LARP_TRACE_FILES = '1'

    $args_ = @('run', ('"' + $Title + '"'), '--execute', '--', '-skipToIIS')
    Write-Host ("[{0}] start {1}.exe (profile {2}) for {3} s..." -f $Label, $StubName, $ForcedProfile, $RunSeconds)
    $p = Start-Process -FilePath $exe -ArgumentList $args_ -WorkingDirectory $Here -PassThru -RedirectStandardOutput $stdout -RedirectStandardError $stderr
    $null = $p.Handle
    $deadline = (Get-Date).AddSeconds($RunSeconds)
    while (-not $p.HasExited -and (Get-Date) -lt $deadline) {
        Start-Sleep -Milliseconds 500
    }
    $stoppedByScript = $false
    if (-not $p.HasExited) {
        $stoppedByScript = $true
        & taskkill.exe /PID $p.Id /T /F 2>$null | Out-Null
        for ($i = 0; $i -lt 20 -and -not $p.HasExited; $i++) { Start-Sleep -Milliseconds 500 }
    }
    $exitCode = $null
    if ($p.HasExited) { $exitCode = $p.ExitCode }
    $lines.Add("run $Label: stub=$StubName.exe profile=$ForcedProfile seconds=$RunSeconds stopped_by_script=$stoppedByScript exit=$exitCode")

    Start-Sleep -Milliseconds 500
    if (Test-Path -LiteralPath $modLog) {
        Copy-Item -LiteralPath $modLog -Destination (Join-Path $ReportDir ("aura_mods-{0}.log" -f $Label)) -Force
        $log = Get-Content -LiteralPath $modLog
    } else {
        $log = @()
        $result.Pass = $false
        $result.Problems += 'aura_mods.log was not created'
    }

    $trace = @($log | Where-Object { $_ -match '^trace ' })
    $result.TraceLines = $trace.Count
    $redirects = @($log | Where-Object { $_ -match '^redirect ' })
    $hooksOk = @($log | Where-Object { $_ -match '^hook .*: hook installed$' })
    $hooksBad = @($log | Where-Object { $_ -match '^hook .*: (?!hook installed)' })
    $header = @($log | Where-Object { $_ -match ' mods: stub=' })
    $profileLine = @($log | Where-Object { $_ -match '^profile ' })
    $overlayLine = @($log | Where-Object { $_ -match '^overlay: (not installed|app_root=)' })
    $settingsLine = @($log | Where-Object { $_ -match '^settings file:' })
    $proxies = @($log | Where-Object { $_ -match '^proxy ' })
    $plugins = @($log | Where-Object { $_ -match '^plugin ' })
    $addons = @($log | Where-Object { $_ -match '^addon pack:' })
    $dlclist = @($log | Where-Object { $_ -match '^dlclist:' })
    $warnings = @($log | Where-Object { $_ -match 'warning|fallback|skip overlay|cannot |failed' })

    $lines.Add('  header:      ' + ($(if ($header.Count) { $header[0] } else { '(missing)' })))
    $lines.Add('  settings:    ' + ($(if ($settingsLine.Count) { $settingsLine[0] } else { '(missing)' })))
    $lines.Add('  overlay:     ' + ($(if ($overlayLine.Count) { $overlayLine[0] } else { '(missing)' })))
    $lines.Add('  profile:     ' + ($(if ($profileLine.Count) { ($profileLine -join '; ') } else { '(none)' })))
    $lines.Add(('  hooks:       {0} installed, {1} failed' -f $hooksOk.Count, $hooksBad.Count))
    foreach ($h in $hooksBad) { $lines.Add('    ' + $h) }
    $lines.Add(('  proxies:     {0} line(s)' -f $proxies.Count))
    $lines.Add(('  plugins:     {0} line(s)' -f $plugins.Count))
    $lines.Add(('  addons:      {0} pack(s)' -f $addons.Count))
    $lines.Add(('  redirects:   {0}' -f $redirects.Count))
    $lines.Add(('  dlclist:     {0} line(s)' -f $dlclist.Count))
    $lines.Add(('  trace:       {0} distinct request(s)' -f $trace.Count))
    $lines.Add(('  warnings:    {0} line(s)' -f $warnings.Count))
    foreach ($w in ($warnings | Select-Object -First 10)) { $lines.Add('    ' + $w) }

    if ($header.Count -eq 0) { $result.Pass = $false; $result.Problems += 'no "AURA ... mods:" header in aura_mods.log (mod layer did not start)' }
    if ($overlayLine.Count -eq 0 -or $overlayLine[0] -match 'not installed') {
        $result.Pass = $false
        $result.Problems += 'overlay not installed (see aura_mods.log "overlay:" line)'
    }
    if ($hooksOk.Count -lt 8) {
        $result.Pass = $false
        $result.Problems += ("only {0} of 10 hooks installed" -f $hooksOk.Count)
    }
    if ($trace.Count -eq 0) {
        $lines.Add('  note:        no trace lines; the title may have failed before its first file open (see play.log)')
    }

    # Game log (play.log is written in logs\ by the game).
    $playLog = Join-Path $Here 'logs\play.log'
    if (Test-Path -LiteralPath $playLog) {
        Copy-Item -LiteralPath $playLog -Destination (Join-Path $ReportDir ("play-{0}.log" -f $Label)) -Force
        $play = Get-Content -LiteralPath $playLog -Raw -ErrorAction SilentlyContinue
        if ($play) {
            $playClean = $play -replace '\x1b\[[0-9;]*m', ''
            if ($playClean -match '(?m)^build\s+unknown \(') { $result.Problems += 'game build not supported (build unknown)' }
            if ($playClean -match '(?m)^gpu\s+[^\r\n]*vendor 0x1002') { $result.Problems += 'AMD card with the NVIDIA build' }
            if ($playClean -match 'enhanced barriers|host device: unsupported GPU') { $result.Problems += 'GPU not supported by this build' }
            if ($playClean -match '0x887A0005|device removed') { $result.Problems += 'device removed (0x887A0005)' }
            $bound = @($playClean -split "`r?`n" | Where-Object { $_ -match '^bound\s' })
            $lines.Add(('  game log:    play.log copied, {0} "bound" line(s)' -f $bound.Count))
        }
    } else {
        $lines.Add('  game log:    logs\play.log not found')
    }
    if (-not $stoppedByScript -and $exitCode -ne 0) {
        $result.Problems += ("game exited by itself with code {0} before the time limit" -f $exitCode)
    }
    if ($result.Problems.Count -gt 0) { $result.Pass = $false }

    foreach ($l in $lines) { Write-Host $l }
    if ($result.Pass) { Write-Host ("[{0}] PASS" -f $Label) -ForegroundColor Green }
    else { Write-Host ("[{0}] CHECK: {1}" -f $Label, ($result.Problems -join '; ')) -ForegroundColor Yellow }
    return @{ Lines = $lines; Result = $result }
}

# ---- main ------------------------------------------------------------------

$appRoot = Find-AppRoot $AppRoot
$bin = Join-Path $appRoot 'bin'
$here = $appRoot
$reportDir = Join-Path $appRoot ("aura-mods-report-" + (Get-Date -Format 'yyyyMMdd-HHmmss'))
New-Item -ItemType Directory -Force -Path $reportDir | Out-Null
$reportFile = Join-Path $reportDir 'report.txt'

$report = New-Object System.Collections.Generic.List[string]
function Add-Report([string]$Line) {
    $script:report.Add($Line)
    Add-Content -LiteralPath $script:reportFile -Value $Line -Encoding UTF8
}

Add-Report ("AURA mods smoke test, " + (Get-Date -Format 'yyyy-MM-dd HH:mm:ss'))
Add-Report ("app root:  " + $appRoot)
Add-Report ("windows:   " + [System.Environment]::OSVersion.VersionString)

# Optional build from the repository (tools\..\ is the repository root).
if ($Build) {
    $repo = Split-Path -Parent $PSScriptRoot
    if (-not (Test-Path -LiteralPath (Join-Path $repo 'Cargo.toml'))) {
        throw "-Build needs the script inside the repository tools\ folder (run it from the checkout)."
    }
    Write-Host 'Building aura_core.dll and the three stubs (cargo build --release -p larp -p aura-stubs)...'
    Push-Location $repo
    try {
        & cargo build --release -p larp -p aura-stubs
        if ($LASTEXITCODE -ne 0) { throw "cargo build failed with exit code $LASTEXITCODE" }
    } finally { Pop-Location }
    foreach ($name in @('aura.exe', 'vodka.exe', 'larp.exe', 'aura_core.dll')) {
        $src = Join-Path $repo ('target\release\' + $name)
        if (-not (Test-Path -LiteralPath $src)) { throw "build output missing: $src" }
        Copy-Item -LiteralPath $src -Destination (Join-Path $bin $name) -Force
    }
    Add-Report 'build:     cargo build --release -p larp -p aura-stubs, copied into bin\'
}

# 1. Files in bin\.
$missing = @()
foreach ($name in @('aura.exe', 'vodka.exe', 'larp.exe', 'aura_core.dll')) {
    if (-not (Test-Path -LiteralPath (Join-Path $bin $name))) { $missing += ("bin\" + $name) }
}
if (-not (Test-Path -LiteralPath (Join-Path $bin 'D3D12\D3D12Core.dll'))) { $missing += 'bin\D3D12\D3D12Core.dll' }
if ($missing.Count -gt 0) {
    Add-Report ('FILES MISSING: ' + ($missing -join ', '))
    Write-Host ('Missing files in bin\: ' + ($missing -join ', ')) -ForegroundColor Red
    Write-Host 'Build first: powershell -ExecutionPolicy Bypass -File tools\aura-mods-smoke.ps1 -Build'
    exit 2
}
Add-Report 'files:     aura.exe, vodka.exe, larp.exe, aura_core.dll, D3D12\D3D12Core.dll present'

# 2. Game folder.
if (-not $GameDir) {
    $fromFile = Join-Path $appRoot 'game-dir.txt'
    if (Test-Path -LiteralPath $fromFile) { $GameDir = (Get-Content -LiteralPath $fromFile -TotalCount 1).Trim().Trim('"') }
    if (-not $GameDir) { $GameDir = Read-IniValue (Join-Path $appRoot 'options.ini') 'game_dir' }
    if (-not $GameDir) { $GameDir = $env:LARP_GAME_DIR }
}
if (-not $GameDir) { throw 'No game folder: game-dir.txt, options.ini game_dir, -GameDir or LARP_GAME_DIR is needed.' }
$GameDir = (Resolve-Path -LiteralPath $GameDir).Path
$title = Join-Path $GameDir 'game_scarlett_master.exe'
if (-not (Test-Path -LiteralPath $title)) { throw "No game at $title." }
Add-Report ('game dir:  ' + $GameDir)

# 3. Optional test plugin.
if ($AsiPath) {
    $asiFull = (Resolve-Path -LiteralPath $AsiPath).Path
    $pluginsDir = Join-Path $appRoot 'plugins'
    New-Item -ItemType Directory -Force -Path $pluginsDir | Out-Null
    Copy-Item -LiteralPath $asiFull -Destination (Join-Path $pluginsDir (Split-Path -Leaf $asiFull)) -Force
    Add-Report ('plugin:    copied ' + (Split-Path -Leaf $asiFull) + ' into plugins\')
}

# 4. Settings: the engine reads the first existing file of these three.
$titleId = Find-TitleId $GameDir
$candidates = @()
if ($titleId) { $candidates += (Join-Path $appRoot ("data\" + $titleId + "\settings.ini")) }
$candidates += (Join-Path $appRoot 'settings.ini')
$candidates += (Join-Path $bin 'settings.ini')
$settingsPath = $null
foreach ($c in $candidates) { if (Test-Path -LiteralPath $c) { $settingsPath = $c; break } }
if (-not $settingsPath) { $settingsPath = $candidates[1] }  # <APP_ROOT>\settings.ini
$settingsBackup = $null
$settingsExisted = Test-Path -LiteralPath $settingsPath
if ($settingsExisted) {
    $settingsBackup = Join-Path $reportDir 'settings.ini.bak'
    Copy-Item -LiteralPath $settingsPath -Destination $settingsBackup -Force
    $settingsText = Get-Content -LiteralPath $settingsPath -Raw
    if (-not $settingsText) { $settingsText = '' }
    if (-not $settingsText.EndsWith("`n")) { $settingsText += "`r`n" }
} else {
    $settingsText = ''
    New-Item -ItemType Directory -Force -Path (Split-Path -Parent $settingsPath) | Out-Null
}
$settingsText += "[Mods]`r`nModProfile=$Profile`r`nEnableMods=1`r`nEnablePlugins=1`r`n"
Set-Content -LiteralPath $settingsPath -Value $settingsText -Encoding ASCII -NoNewline
Add-Report ('settings:  ' + $settingsPath + ' ([Mods] ModProfile=' + $Profile + ', EnableMods=1, EnablePlugins=1 added for the test)')

# 5. Game folder snapshot before.
$sw = [System.Diagnostics.Stopwatch]::StartNew()
Write-Host 'Snapshot of the game folder (before)...'
$before = @(Get-Snapshot -Dir $GameDir -Hash:$FullHash)
$snapSeconds = [math]::Round($sw.Elapsed.TotalSeconds, 1)
Add-Report ('before:    snapshot ' + $before.Count + ' files (' + $(if ($FullHash) { 'size+time+SHA256' } else { 'size+time' }) + ') in ' + $snapSeconds + ' s')

# 6. Launcher environment plus the trace switch.
$baseEnv = Get-LauncherEnv -Launcher (Join-Path $bin 'launch-aura.ps1') -Bin $bin -Here $here
$baseEnv['LARP_CACHE_DIR'] = Join-Path $here 'cache'
$baseEnv['LARP_DATA_DIR'] = Join-Path $here 'data'
$baseEnv['LARP_DLSS_PATH'] = Join-Path $bin 'dlss'
$baseEnv['LARP_FSR_PATH'] = Join-Path $bin 'fsr'
$baseEnv['LARP_XESS_PATH'] = Join-Path $bin 'xess'
$baseEnv['LARP_SHADER_REPLACE'] = Join-Path $bin 'shader-replace-softrt'
$baseEnv['LARP_FRAME_RATE'] = '60'

# 7. Runs.
$runs = @()
if ($AllProfiles) {
    foreach ($s in @('aura', 'vodka', 'larp')) { $runs += @{ Label = $s; Stub = $s; Profile = $Profile } }
} else {
    $runs += @{ Label = $Stub; Stub = $Stub; Profile = $Profile }
}

$allPass = $true
$summary = @()
try {
    foreach ($run in $runs) {
        $r = Test-Run -Label $run.Label -StubName $run.Stub -ForcedProfile $run.Profile -RunSeconds $Seconds `
            -Bin $bin -Here $here -Title $title -BaseEnv $baseEnv -ReportDir $reportDir
        foreach ($l in $r.Lines) { Add-Report $l }
        $summary += $r.Result
        if (-not $r.Result.Pass) { $allPass = $false }
    }
} finally {
    # 8. Restore the settings file (unless asked to keep it).
    if (-not $KeepSettings) {
        if ($settingsExisted -and $settingsBackup) {
            Copy-Item -LiteralPath $settingsBackup -Destination $settingsPath -Force
            Add-Report 'settings:  restored from backup'
        } elseif (-not $settingsExisted) {
            Remove-Item -LiteralPath $settingsPath -Force -ErrorAction SilentlyContinue
            Add-Report 'settings:  removed the test settings.ini (none existed before)'
        }
    }
    $env:LARP_TRACE_FILES = $null
}

# 9. Game folder snapshot after.
Write-Host 'Snapshot of the game folder (after)...'
$after = @(Get-Snapshot -Dir $GameDir -Hash:$FullHash)
$diff = Compare-Snapshots -Before $before -After $after
$gameChanged = ($diff.Removed.Count + $diff.Added.Count) -gt 0
Add-Report ('after:     ' + $after.Count + ' files, ' + $diff.Added.Count + ' changed/added, ' + $diff.Removed.Count + ' removed')
foreach ($d in ($diff.Added | Select-Object -First 20)) { Add-Report ('  changed: ' + $d) }
foreach ($d in ($diff.Removed | Select-Object -First 20)) { Add-Report ('  removed: ' + $d) }
Add-Report ('game folder unchanged: ' + $(if ($gameChanged) { 'NO' } else { 'yes' }))

Add-Report ''
Add-Report ('RESULT: ' + $(if ($allPass -and -not $gameChanged) { 'PASS' } else { 'CHECK THE REPORT' }))
foreach ($s in $summary) {
    Add-Report ("  run " + $s.Label + ": trace=" + $s.TraceLines + " pass=" + $s.Pass + $(if ($s.Problems.Count) { " problems=" + ($s.Problems -join '; ') } else { '' }))
}

# 10. Zip the report folder.
$zip = Join-Path $appRoot ((Split-Path -Leaf $reportDir) + '.zip')
if (Test-Path -LiteralPath $zip) { Remove-Item -LiteralPath $zip -Force }
Compress-Archive -Path (Join-Path $reportDir '*') -DestinationPath $zip -Force

Write-Host ''
Write-Host ("Report folder: " + $reportDir)
Write-Host ("Send this file: " + $zip) -ForegroundColor Cyan
if ($allPass -and -not $gameChanged) {
    Write-Host 'RESULT: PASS' -ForegroundColor Green
    exit 0
} else {
    if ($gameChanged) { Write-Host 'WARNING: the game folder changed during the test! See report.txt.' -ForegroundColor Red }
    Write-Host 'RESULT: CHECK THE REPORT (report.txt has the details).' -ForegroundColor Yellow
    exit 1
}

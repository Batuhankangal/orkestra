# Orkestra kaynak ölçümü (MIMARI §9). Windows PowerShell 5.1 ile çalışır.
# Kullanım: powershell -NoProfile -ExecutionPolicy Bypass -File olcum/olc.ps1 [-BinDir target/release] [-Sure 60]
# Yük sınaması yoktur: yalnız boşta ve 3 terminal açıkken ölçülür.
#
# Sayım kuralı (iki taraf için aynı):
#   - Uygulamanın kendi süreçleri: Orkestra için orkestrad.exe, orkestra-desktop.exe ve pencerenin
#     altındaki msedgewebview2.exe ağacı; Orca için yolu AppData\Local\Orca ya da
#     AppData\Local\Programs\orca altında olan bütün süreçler.
#   - Terminal barındırıcıları (conhost.exe, OpenConsole.exe) ayrı satırda sayılır ve toplama girer.
#   - Terminalin içindeki programlar (powershell, cmd, bash, claude, node…) iki tarafta da toplama girmez;
#     onlar kullanıcının işidir ve uygulamadan bağımsızdır.
#   - msedgewebview2.exe adla değil, süreç ağacıyla sayılır (başka uygulamalar da WebView2 kullanır).

param(
    [string]$BinDir = (Join-Path $PSScriptRoot '..\target\release'),
    [int]$Sure = 60,
    [string]$Cikti = (Join-Path $PSScriptRoot ("sonuc-" + (Get-Date -Format 'yyyyMMdd-HHmmss') + ".json"))
)

$ErrorActionPreference = 'Stop'
$BinDir = (Resolve-Path $BinDir).Path
$daemonExe = Join-Path $BinDir 'orkestrad.exe'
$desktopExe = Join-Path $BinDir 'orkestra-desktop.exe'
$cliExe = Join-Path $BinDir 'orkestra.exe'
foreach ($f in @($daemonExe, $desktopExe, $cliExe)) { if (-not (Test-Path $f)) { throw "yok: $f" } }

$home_ = if ($env:ORKESTRA_HOME) { $env:ORKESTRA_HOME } else { Join-Path $env:APPDATA 'Orkestra' }
$cores = [Environment]::ProcessorCount
$terminalHosts = @('conhost.exe', 'OpenConsole.exe')
$appNames = @('orkestrad.exe', 'orkestra-desktop.exe', 'msedgewebview2.exe')

function Get-Procs { Get-CimInstance Win32_Process | Select-Object ProcessId, ParentProcessId, Name, ExecutablePath, WorkingSetSize, PrivatePageCount, UserModeTime, KernelModeTime }

function Get-Tree($all, [int[]]$roots) {
    $ids = New-Object System.Collections.Generic.HashSet[int]
    $queue = New-Object System.Collections.Generic.Queue[int]
    foreach ($r in $roots) { if ($ids.Add($r)) { $queue.Enqueue($r) } }
    while ($queue.Count -gt 0) {
        $p = $queue.Dequeue()
        foreach ($c in ($all | Where-Object { $_.ParentProcessId -eq $p })) { if ($ids.Add([int]$c.ProcessId)) { $queue.Enqueue([int]$c.ProcessId) } }
    }
    , $ids
}

function Select-Side($all, [string]$side) {
    if ($side -eq 'orkestra') {
        $roots = @($all | Where-Object { $_.Name -in @('orkestrad.exe', 'orkestra-desktop.exe') } | ForEach-Object { [int]$_.ProcessId })
        $ids = Get-Tree $all $roots
        $all | Where-Object { $ids.Contains([int]$_.ProcessId) -and (($_.Name -in $appNames) -or ($_.Name -in $terminalHosts)) }
    } else {
        $all | Where-Object { $_.ExecutablePath -and ($_.ExecutablePath -match '\\AppData\\Local\\Orca\\' -or $_.ExecutablePath -match '\\AppData\\Local\\Programs\\orca\\') }
    }
}

function Summarize($rows, [string]$side, [string]$etiket) {
    $groups = $rows | Group-Object name | ForEach-Object {
        [pscustomobject]@{
            name = $_.Name; count = $_.Count
            ws_mb = [math]::Round(($_.Group | Measure-Object ws_mb -Sum).Sum, 1)
            private_mb = [math]::Round(($_.Group | Measure-Object private_mb -Sum).Sum, 1)
            cpu_s = [math]::Round(($_.Group | Measure-Object cpu_s -Sum).Sum, 3)
        }
    }
    [pscustomobject]@{
        etiket = $etiket; side = $side; sure_s = $Sure; zaman = (Get-Date).ToString('s')
        count = @($rows).Count
        ws_mb = [math]::Round(($rows | Measure-Object ws_mb -Sum).Sum, 1)
        private_mb = [math]::Round(($rows | Measure-Object private_mb -Sum).Sum, 1)
        cpu_s = [math]::Round(($rows | Measure-Object cpu_s -Sum).Sum, 3)
        cpu_pct = [math]::Round((($rows | Measure-Object cpu_s -Sum).Sum) / $Sure / $cores * 100, 3)
        gruplar = $groups; surecler = $rows
    }
}

# Measures every side in the SAME window of $Sure seconds (one sleep for all sides).
function Measure-Sides([string[]]$sides, [string]$etiket) {
    $a = Get-Procs
    $first = @{}
    foreach ($p in $a) { $first[[int]$p.ProcessId] = [double]($p.UserModeTime + $p.KernelModeTime) }
    Start-Sleep -Seconds $Sure
    $b = Get-Procs
    $out = @{}
    foreach ($side in $sides) {
        $rows = @()
        foreach ($p in (Select-Side $b $side)) {
            $id = [int]$p.ProcessId
            $cpu = [double]($p.UserModeTime + $p.KernelModeTime)
            $d = if ($first.ContainsKey($id)) { ($cpu - $first[$id]) / 1e7 } else { $cpu / 1e7 }
            $rows += [pscustomobject]@{ pid = $id; name = $p.Name; ws_mb = [math]::Round($p.WorkingSetSize / 1MB, 1); private_mb = [math]::Round($p.PrivatePageCount / 1MB, 1); cpu_s = [math]::Round($d, 3) }
        }
        $out[$side] = Summarize $rows $side $etiket
    }
    $out
}

function Invoke-Cli([string]$id, [string]$json = '{}') {
    # PowerShell 5.1 strips embedded double quotes when calling a native program; escape them.
    $out = & $cliExe run $id --json ($json -replace '"', '\"') 2>&1
    if ($LASTEXITCODE -ne 0) { throw "orkestra run ${id}: $out" }
    ($out -join "`n") | ConvertFrom-Json
}

function Stop-Core {
    if (Test-Path (Join-Path $home_ 'daemon.json')) {
        try { & $cliExe run app.shutdown --json '{\"confirm\":true}' | Out-Null } catch {}
    }
    for ($i = 0; $i -lt 50; $i++) { if (-not (Get-Process orkestrad -ErrorAction SilentlyContinue)) { return }; Start-Sleep -Milliseconds 200 }
    throw 'orkestrad kapanmadı'
}

$sonuc = [ordered]@{ tarih = (Get-Date).ToString('s'); makine_cekirdek = $cores; bin = $BinDir }

# 1) Soğuk açılış: çekirdek kapalı; pencere çekirdeği başlatır. "Kullanılır" anı, arayüzün WebSocket bağlantısı
#    hazır olunca yaptığı ilk settings.list çağrısıdır. app.info işaret olamaz: pencerenin çekirdek yoklaması da
#    app.info'yu user:desktop kimliğiyle çağırır ve arayüz yüklenmeden önce gelir.
Get-Process orkestra-desktop -ErrorAction SilentlyContinue | Stop-Process -Force
Stop-Core
$env:ORKESTRA_DAEMON_EXE = $daemonExe
$t0 = [DateTime]::UtcNow
$desk = Start-Process -FilePath $desktopExe -PassThru
$usable = $null
for ($i = 0; $i -lt 150; $i++) {
    Start-Sleep -Milliseconds 100
    if (-not (Test-Path (Join-Path $home_ 'daemon.json'))) { continue }
    try {
        $ev = Invoke-Cli 'events.list' '{"command_id":"settings.list","limit":20}'
        $hit = $ev.events | Where-Object { $_.actor -eq 'user:desktop' -and ([DateTime]::Parse($_.at).ToUniversalTime() -gt $t0) } | Select-Object -Last 1
        if ($hit) { $usable = [DateTime]::Parse($hit.at).ToUniversalTime(); break }
    } catch {}
}
$sonuc.soguk_acilis_ms = if ($usable) { [math]::Round(($usable - $t0).TotalMilliseconds) } else { $null }
Write-Host "soğuk açılış: $($sonuc.soguk_acilis_ms) ms"

# 2) Çekirdek boşta: pencere kapalı, terminal yok.
Stop-Process -Id $desk.Id -Force
Start-Sleep -Seconds 10
$sonuc.cekirdek_bosta = (Measure-Sides @('orkestra') 'cekirdek-bosta')['orkestra']
Write-Host "çekirdek boşta: $($sonuc.cekirdek_bosta.private_mb) MB özel, $($sonuc.cekirdek_bosta.ws_mb) MB çalışma kümesi, %$($sonuc.cekirdek_bosta.cpu_pct) işlemci"

# 3) Çekirdek + pencere + 3 terminal (powershell, cmd, git-bash) bir projede; Orca aynı dakikada.
$proj = Invoke-Cli 'project.add' ('{"path":' + (ConvertTo-Json ((Resolve-Path (Join-Path $PSScriptRoot '..')).Path)) + '}')
$pid_ = $proj.project.project_id
$ids = @()
foreach ($sh in @('powershell', 'cmd', 'git-bash')) {
    $t = Invoke-Cli 'terminal.open' ('{"shell":"' + $sh + '","project_id":"' + $pid_ + '","title":"olcum-' + $sh + '"}')
    $ids += $t.terminal.id
}
$desk = Start-Process -FilePath $desktopExe -PassThru
Start-Sleep -Seconds 15
$m = Measure-Sides @('orkestra', 'orca') 'cekirdek+pencere+3-terminal'
$sonuc.orkestra_3_terminal = $m['orkestra']
$sonuc.orca_ayni_dakika = $m['orca']
$sonuc.cekirdek_3_terminal = [pscustomobject]@{
    private_mb = [math]::Round((($sonuc.orkestra_3_terminal.surecler | Where-Object { $_.name -eq 'orkestrad.exe' }) | Measure-Object private_mb -Sum).Sum, 1)
    ws_mb = [math]::Round((($sonuc.orkestra_3_terminal.surecler | Where-Object { $_.name -eq 'orkestrad.exe' }) | Measure-Object ws_mb -Sum).Sum, 1)
}
Write-Host "Orkestra (3 terminal): $($sonuc.orkestra_3_terminal.private_mb) MB özel, $($sonuc.orkestra_3_terminal.ws_mb) MB çalışma kümesi"
Write-Host "Orca: $($sonuc.orca_ayni_dakika.private_mb) MB özel, $($sonuc.orca_ayni_dakika.ws_mb) MB çalışma kümesi"

# Temizlik: ölçüm terminalleri ve projesi kapatılır, pencere kapanır.
foreach ($i in $ids) { Invoke-Cli 'terminal.close' ('{"terminal_id":' + $i + ',"confirm":true}') | Out-Null }
Invoke-Cli 'project.remove' ('{"project_id":"' + $pid_ + '"}') | Out-Null
Stop-Process -Id $desk.Id -Force -ErrorAction SilentlyContinue
Stop-Core

$sonuc | ConvertTo-Json -Depth 6 | Out-File -FilePath $Cikti -Encoding utf8
Write-Host "yazıldı: $Cikti"

$ErrorActionPreference = 'Stop'
$exe = (Resolve-Path 'target/release/RuiLaunch.exe').Path
$report = New-Item 'qa-results' -ItemType Directory -Force
$env:LOCALAPPDATA = Join-Path $report.FullName 'fixture'
New-Item $env:LOCALAPPDATA -ItemType Directory -Force | Out-Null
$diag = Join-Path $env:LOCALAPPDATA 'RuiLaunch/load.csv'
if (Test-Path $diag) { throw 'Use an empty fixture directory' }
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class WindowCheck {
  [DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr w, uint msg, UIntPtr param, IntPtr data);
  [DllImport("user32.dll")] public static extern IntPtr GetDlgItem(IntPtr w, int id);
}
'@
$p = Start-Process -FilePath $exe -PassThru
try {
  if (!$p.WaitForInputIdle(20000)) { throw 'Did not enter GUI message loop' }
  $until = (Get-Date).AddSeconds(18)
  do {
    Start-Sleep -Milliseconds 250
    $p.Refresh()
    if ($p.HasExited) { throw 'Launcher exited at startup' }
  } while ($p.MainWindowHandle -eq 0 -and (Get-Date) -lt $until)
  $hwnd = $p.MainWindowHandle
  if (!$hwnd -or $p.MainWindowTitle -notmatch 'RuiLaunch' -or !$p.Responding) { throw 'No responsive launcher' }
  101..113 | ForEach-Object {
    if ([WindowCheck]::GetDlgItem($hwnd,$_) -eq [IntPtr]::Zero) { throw "Missing control $_" }
  }
  $title=$p.MainWindowTitle
  $rss=$p.WorkingSet64
  $again=Start-Process -FilePath $exe -PassThru
  if (!$again.WaitForExit(8000)) { $again.Kill(); throw 'Duplicate window' }
  if (![WindowCheck]::PostMessageW($hwnd,273,[UIntPtr]109,[IntPtr]::Zero)) { throw "Cannot choose instance" }
  1..4 | ForEach-Object { if (![WindowCheck]::PostMessageW($hwnd,273,[UIntPtr]112,[IntPtr]::Zero)) { throw "Cannot choose renderer" } }
  1..4 | ForEach-Object { if (![WindowCheck]::PostMessageW($hwnd,273,[UIntPtr]107,[IntPtr]::Zero)) { throw "Cannot choose profile" } }
  if (![WindowCheck]::PostMessageW($hwnd,273,[UIntPtr]106,[IntPtr]::Zero)) { throw 'Diagnostics dispatch failed' }
  $limit = (Get-Date).AddSeconds(65)
  do { Start-Sleep -Milliseconds 700; $p.Refresh() } while (!(Test-Path $diag) -and (Get-Date) -lt $limit -and !$p.HasExited)
  if (!(Test-Path $diag)) { throw 'No monitor output' }
  $rows=@(Import-Csv $diag)
  $text = Join-Path $env:LOCALAPPDATA 'RuiLaunch/result.txt'
  if (!(Test-Path $text) -or (Get-Content $text -Raw) -notmatch '90 FPS') {throw 'Expected summary report'}
  foreach ($metric in 'disk_latency_ms','pagefile_pct','cpu_perf_pct','pages_input_sec','shared_gpu_mb','thread_id','thread_pct','vm_pid','cpu_0_pct') {
    if ($metric -notin $rows[0].PSObject.Properties.Name) { throw "Missing $metric" }
  }
  foreach ($column in 'cpu_mhz','page_reads_per_sec') {
    if ($column -notin $rows[0].PSObject.Properties.Name) { throw "Missing $column" }
    $values = @($rows | Where-Object { $_.$column -ne '' })
    if (@($values | Where-Object { $_.$column -notmatch '^[0-9]+$' }).Count) { throw "Invalid $column" }
    Write-Output "$column samples $($values.Count)"
  }
  if ($rows.Count -ne 30 -or $rows[-1].second -ne '30' -or [int]$rows[-1].available_mb -lt 1) {throw 'Invalid monitor readings'}
  if ($rows[0].mumu_instance -ne '1' -or 'windows_ac_best' -notin $rows[0].PSObject.Properties.Name) { throw 'Incorrect instance or missing AC diagnostics' }
  if ($rows[0].target_fps -ne '90' -or $rows[0].focus_at_start -ne '0' -or $rows[0].mumu_vm_status -ne 'no_manager') {throw 'Expected inactive Focus and selected 90 FPS without process readings'}
  foreach ($column in 'mumu_renderer','mumu_vsync','mumu_fps_cap','mumu_dynamic_fps','mumu_cpu_percent','mumu_working_set_mb','mumu_busiest_gpu_engine_percent','mumu_above_normal') {
    if ($column -notin $rows[0].PSObject.Properties.Name) { throw "Missing $column" }
    if (@($rows | Where-Object { ![string]::IsNullOrEmpty($_.$column) }).Count) { throw "Spurious $column without MuMu" }
  }
  if (!$p.Responding) { throw 'Window froze' }
  $logical = @($rows | Where-Object { $_.max_logical_cpu_percent -match '^([0-9]{1,2}|100)$' -and $_.logical_cpu_id -match '^[0-9]+$' })
  if ($logical.Count -lt 1) {throw 'No logical CPU data'}
  $summary = [ordered]@{title=$title;windows=$true;controls=13;working_set_bytes=$rss;duplicate_prevented=$true;samples=$rows.Count;real_mumu_tested=$false}
  $summary | ConvertTo-Json | Tee-Object -FilePath (Join-Path $report.FullName 'result.json')
} finally {
  if (!$p.HasExited) {
    $null=$p.CloseMainWindow()
    if (!$p.WaitForExit(8000)) { $p.Kill(); throw 'Window did not close normally' }
  }
}

# Runs only closed, benign instances of this script, never a provider or the
# preview executable. Uses the very same pipe/timeout code as check-native.
param([string]$Child='', [string]$Proof='')
$ErrorActionPreference='Stop'
function Self-Path { (Get-Process -Id $PID).Path }
if ($Child) {
  $out=[Console]::OpenStandardOutput(); $err=[Console]::OpenStandardError()
  switch -CaseSensitive ($Child) {
    'both' {$out.WriteByte(65);$err.WriteByte(66);exit 23}
    'at-limit' {$a=[byte[]]::new(65536);[Array]::Fill[byte]($a,65);$out.Write($a,0,$a.Length);$err.Write($a,0,$a.Length);exit 11}
    'over-out' {$a=[byte[]]::new(65537);$out.Write($a,0,$a.Length);exit 12}
    'over-err' {$a=[byte[]]::new(65537);$err.Write($a,0,$a.Length);exit 13}
    'bad-out' {$out.WriteByte(255);exit 14}
    'bad-err' {$err.WriteByte(255);exit 15}
    'slow' {[IO.File]::WriteAllText((Join-Path $Proof 'root.pid'),[string]$PID);[Threading.Thread]::Sleep(30000);exit 16}
    'hold-writers' {
      # A different process retains the inherited two writers AFTER the
      # direct child exits. Its lifetime has a hard fallback of 12 seconds.
      [IO.File]::WriteAllText((Join-Path $Proof 'held'),'ready')
      $clock=[Diagnostics.Stopwatch]::StartNew()
      while ($clock.ElapsedMilliseconds -lt 12000 -and ![IO.File]::Exists((Join-Path $Proof 'release'))) {[Threading.Thread]::Sleep(25)}
      [IO.File]::WriteAllText((Join-Path $Proof 'done'),'done');exit 0
    }
    'exit-with-writers' {
      $start=[Diagnostics.ProcessStartInfo]::new();$start.FileName=Self-Path;$start.UseShellExecute=$false
      $start.RedirectStandardInput=$true # inherit both stdout and stderr handles
      foreach ($v in @('-NoLogo','-NoProfile','-NonInteractive','-File',$PSCommandPath,'-Child','hold-writers','-Proof',$Proof)) {$start.ArgumentList.Add($v)}
      $childProc=[Diagnostics.Process]::Start($start)
      try {
        $clock=[Diagnostics.Stopwatch]::StartNew()
        while ($clock.ElapsedMilliseconds -lt 8000 -and ![IO.File]::Exists((Join-Path $Proof 'held'))) {[Threading.Thread]::Sleep(25)}
        if (![IO.File]::Exists((Join-Path $Proof 'held'))) {exit 90}
      } finally {$childProc.Dispose()}
      exit 27
    }
    default {exit 91}
  }
}
. (Join-Path $PSScriptRoot 'smoke-evidence.ps1')
. (Join-Path $PSScriptRoot 'preview-capture.ps1')
$count=0
function Demand($ok,[string]$name) {
  if ($ok -isnot [bool] -or !$ok) {throw "Real controlled-process regression: $name"}; $script:count++
}
function Demand-Capture($ok,[string]$name,$r) {
  if ($ok -isnot [bool] -or !$ok) {
    if (Test-CaptureEnvelope $r) {
      $code=if ($null -eq $r.Code) {'unavailable'} else {[string]$r.Code}
      Write-Host "DIAGNOSTIC S1 controlled capture exit=$code failed=$($r.CaptureFailed) fault=$($r.CaptureFault) termination=$($r.Termination) stdout_chars=$($r.Out.Length) stderr_chars=$($r.Err.Length)"
    } else {Write-Host 'DIAGNOSTIC S1 controlled capture envelope invalid'}
  }
  Demand $ok $name
}

function Probe([string]$mode,[int]$run=60000,[int]$drain=5000) {
  Invoke-BoundedPreviewProcess (Self-Path) @('-NoLogo','-NoProfile','-NonInteractive','-File',$PSCommandPath,'-Child',$mode,'-Proof',$dir) $run $drain 5000
}
function Is-Failure($r,[string]$fault) { (Test-CaptureEnvelope $r) -and $r.CaptureFailed -and $r.CaptureFault -ceq $fault -and $r.Out.Length -eq 0 -and $r.Err.Length -eq 0 }
$dir=Join-Path ([IO.Path]::GetTempPath()) ('awb-s1-capture-'+[guid]::NewGuid().ToString('N'))
[IO.Directory]::CreateDirectory($dir)|Out-Null
try {
  $r=Probe 'both'
  Demand-Capture ((Test-CompleteCapture $r) -and $r.Code -eq 23 -and $r.Out -ceq 'A' -and $r.Err -ceq 'B') 'real nonzero exit/two channels' $r
  $r=Probe 'at-limit'
  Demand-Capture ((Test-CompleteCapture $r) -and $r.Code -eq 11 -and $r.Out -ceq ('A'*65536) -and $r.Err -ceq ('A'*65536)) 'both channels concurrently at exact ceiling' $r
  foreach ($row in @(@('over-out','stdout_limit'),@('over-err','stderr_limit'))) {
    $r=Probe $row[0]
    Demand-Capture ((Is-Failure $r $row[1]) -and (Test-Integer $r.Code) -and $r.Termination -cin @('exited','kill_reaped')) $row[1] $r
  }
  foreach ($row in @(@('bad-out','stdout_encoding',14),@('bad-err','stderr_encoding',15))) {
    $r=Probe $row[0]
    Demand-Capture ((Is-Failure $r $row[1]) -and $r.Code -eq $row[2] -and $r.Termination -ceq 'exited') $row[1] $r
  }
  $r=Invoke-BoundedPreviewProcess (Join-Path $dir 'absent-preview-executable') @() 5000 100 500
  Demand-Capture ((Is-Failure $r 'launch') -and $null -eq $r.Code -and $r.Termination -ceq 'not_started') 'known launch failure without invented exit' $r
  $watch=[Diagnostics.Stopwatch]::StartNew(); $r=Probe 'slow' 5000 100
  Demand-Capture ((Is-Failure $r 'timeout') -and (Test-Integer $r.Code) -and $r.Termination -ceq 'kill_reaped' -and $watch.ElapsedMilliseconds -lt 15000) 'deadline plus bounded reap' $r
  $childId=[int][IO.File]::ReadAllText((Join-Path $dir 'root.pid'))
  $alive=$false
  try {$cp=[Diagnostics.Process]::GetProcessById($childId);try {$alive=!$cp.HasExited} finally {$cp.Dispose()}} catch [ArgumentException] {}
  Demand (!$alive) 'timed-out direct child is no longer live'
  try {
    $r=Probe 'exit-with-writers' 20000 120
    Demand-Capture ((Is-Failure $r 'pipe_timeout') -and $r.Code -eq 27 -and $r.Termination -ceq 'exited' -and
            [IO.File]::Exists((Join-Path $dir 'held')) -and ![IO.File]::Exists((Join-Path $dir 'done'))) 'held writer cannot lose observed root exit or block reader' $r
  } finally {
    [IO.File]::WriteAllText((Join-Path $dir 'release'),'stop')
    $watch=[Diagnostics.Stopwatch]::StartNew()
    while ([IO.File]::Exists((Join-Path $dir 'held')) -and ![IO.File]::Exists((Join-Path $dir 'done')) -and $watch.ElapsedMilliseconds -lt 15000) {[Threading.Thread]::Sleep(30)}
  }
  Demand ([IO.File]::Exists((Join-Path $dir 'done'))) 'test-owned inherited writer released'
} finally {
  # This unique fixture directory is ours; no application/profile roots.
  [IO.Directory]::Delete($dir,$true)
}
Write-Output "Portable S1 bounded process capture: $count passed (controlled subprocesses only)"

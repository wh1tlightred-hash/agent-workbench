# Synthetic QA-only subprocess reader. Bound retained bytes on BOTH channels
# before decoding. No process output, exception, file path or environment is
# printed here. Only Invoke-Preview is used by the native acceptance gate.
function Invoke-BoundedPreviewProcess([string]$file,[string[]]$argList,
                                      [int]$runMs=60000,[int]$drainMs=5000,[int]$reapMs=5000) {
  if ($runMs -lt 1) {throw 'Invalid capture bound'}
  if ($runMs -gt 60000 -or $drainMs -lt 1 -or $drainMs -gt 5000 -or $reapMs -lt 1 -or $reapMs -gt 5000) {throw 'Invalid capture bound'}
  $cap=65536
  $start=[Diagnostics.ProcessStartInfo]::new()
  $start.FileName=$file; $start.UseShellExecute=$false
  $start.RedirectStandardOutput=$true; $start.RedirectStandardError=$true
  foreach ($item in $argList) {$start.ArgumentList.Add($item)}
  $result=[pscustomobject]@{Code=$null;Out='';Err='';CaptureFailed=$true;CaptureFault='launch';Termination='not_started'}
  $p=$null; $pipes=$null; $started=$false; $stop=[Threading.CancellationTokenSource]::new()
  try {
    $p=[Diagnostics.Process]::Start($start); if ($null -eq $p) {return $result}
    $started=$true; $result.CaptureFault='process_io'; $result.Termination='unconfirmed'
    $clock=[Diagnostics.Stopwatch]::StartNew(); $seenExit=-1L
    $pipes=[IO.Stream[]]::new(2); $buffers=[byte[][]]::new(2); $pending=[Threading.Tasks.Task[]]::new(2)
    $size=[int[]]::new(2); $done=[bool[]]::new(2); $names=@('stdout','stderr')
    $pipes[0]=$p.StandardOutput.BaseStream; $pipes[1]=$p.StandardError.BaseStream
    for ($i=0;$i -lt 2;$i++) {
      $result.CaptureFault=$names[$i]+'_io'
      $buffers[$i]=[byte[]]::new($cap+1)
      $pending[$i]=$pipes[$i].ReadAsync($buffers[$i],0,$cap+1,$stop.Token)
    }
    while ($true) {
      # An exit/EOF not yet observed when its deadline expires is not proof
      # of timely completion, even if the child exits during cleanup.
      if ($seenExit -lt 0 -and $clock.ElapsedMilliseconds -ge $runMs) {$result.CaptureFault='timeout';throw 'Child deadline'}
      if ($seenExit -ge 0 -and $clock.ElapsedMilliseconds-$seenExit -ge $drainMs) {$result.CaptureFault='pipe_timeout';throw 'Pipe drain deadline'}
      $result.CaptureFault='process_io'
      if ($seenExit -lt 0 -and $p.HasExited) {
        # HasExited is the observation; independently wait for both EOFs.
        $seenExit=$clock.ElapsedMilliseconds; $result.Code=$p.ExitCode; $result.Termination='exited'
      }
      for ($i=0;$i -lt 2;$i++) {
        $result.CaptureFault=$names[$i]+'_io'
        if ($done[$i] -or !$pending[$i].IsCompleted) {continue}
        $n=$pending[$i].GetAwaiter().GetResult()
        if ($n -eq 0) {$done[$i]=$true;continue}
        $size[$i]+=$n
        if ($size[$i] -gt $cap) {$result.CaptureFault=$names[$i]+'_limit';throw 'Channel limit'}
        $pending[$i]=$pipes[$i].ReadAsync($buffers[$i],$size[$i],$cap+1-$size[$i],$stop.Token)
      }
      if ($seenExit -ge 0 -and $done[0] -and $done[1]) {break}
      [Threading.Thread]::Sleep(5)
    }
    $utf8=[Text.UTF8Encoding]::new($false,$true)
    $result.CaptureFault='stdout_encoding'; $outText=$utf8.GetString($buffers[0],0,$size[0])
    $result.CaptureFault='stderr_encoding'; $errText=$utf8.GetString($buffers[1],0,$size[1])
    $result.Out=$outText; $result.Err=$errText; $result.CaptureFault='none'; $result.CaptureFailed=$false
  } catch {
    # Never return partial data. A failure retains the original typed cause
    # plus independently observed root-exit/cleanup status. No automatic retry.
    if ($started) {
      $requested=$false
      try {
        if ($p.HasExited) {
          # The root's exit already occurred. No second wait may invalidate it.
          $result.Code=$p.ExitCode; $result.Termination='exited'
        } else {
          try {$p.Kill($true); $requested=$true} catch {} # Can race natural exit.
          if ($p.WaitForExit($reapMs) -or $p.HasExited) {
            $result.Code=$p.ExitCode
            $result.Termination=if ($requested) {'kill_reaped'} else {'exited'}
          }
        }
      } catch {} # No observed exit => Code stays null and termination unconfirmed.
    }
  } finally {
    try {$stop.Cancel()} catch {}
    if ($null -ne $pipes) {foreach ($pipe in $pipes) {if ($null -ne $pipe) {try {$pipe.Dispose()} catch {}}}}
    if ($null -ne $p) {try {$p.Dispose()} catch {}}
    $stop.Dispose()
  }
  return $result
}
function Invoke-Preview([string]$file,[string[]]$argList) {
  Invoke-BoundedPreviewProcess $file $argList
}

# Side-effect-free gates. These predicates never invoke a process; check-native.ps1
# supplies actual captures except when explicitly exercising a negative control.
function Test-OpaqueId($value) {
  $value -is [string] -and $value -cmatch '\A[0-9a-f]{32}\z'
}
function Test-Fields($row,[string[]]$names) {
  if ($null -eq $row) {return $false}
  (($row.PSObject.Properties.Name|Sort-Object) -join ',') -ceq (($names|Sort-Object) -join ',')
}
function Read-Record([string]$text) {
  if ($text.Length -gt 65536 -or $text -cnotmatch '\A(\{[^\r\n]+\})\r?\n?\z') {throw 'Expected exactly one bounded JSON object'}
  $row = ConvertFrom-Json -InputObject $Matches[1] -Depth 32
  if ($row.version -ne 1 -or $row.mode -cne 'synthetic') {throw 'Unsupported checked reply'}
  return $row
}
function Read-Ticket([string]$stderr,$row) {
  $t=Read-Record $stderr
  if (!(Test-Fields $t @('action','version','mode','base_id','workspace_id')) -or
      $t.action -cne 'inspection_ticket' -or !(Test-OpaqueId $t.base_id) -or !(Test-OpaqueId $t.workspace_id) -or
      $t.base_id -cne $row.base_id -or $t.workspace_id -cne $row.workspace_id) {throw 'Opaque pre-dispatch inspection ticket missing or changed'}
  return $t
}
function Test-DigestMismatch($capture,[string]$member) {
  if ($capture.Code -ne 4 -or $capture.Err.Length -ne 0) {return $false}
  try {$r=Read-Record $capture.Out} catch {return $false}
  (Test-Fields $r @('version','mode','action','stage','reason','member')) -and $r.action -ceq 'refused' -and
    $r.stage -ceq 'preflight_digest' -and $r.reason -ceq 'digest_mismatch' -and $r.member -ceq $member
}
function Test-MalformedState($view,[string]$dispatch) {
  if (!(Test-OpaqueId $dispatch) -or $view.dispatch_count -ne 1 -or $view.active_slots -ne 1 -or @($view.runs).Count -ne 1) {return $false}
  $w = $view.runs[0]
  $w.job_id -eq 1 -and $w.dispatch_id -ceq $dispatch -and $w.phase.phase -ceq 'unknown' -and
    $w.phase.reason -ceq 'protocol_violation' -and $null -eq $w.event_sha256 -and $null -eq $w.predecessor
}
function Test-MalformedEvidence($r) {
  $r.action -ceq 'malformed' -and $r.parser_rejection -ceq 'malformed_event_json' -and
    ($r.worker_root_exit_observed -is [bool] -and $r.worker_root_exit_observed) -and
    ($r.worker_spawn_observed -is [bool] -and $r.worker_spawn_observed) -and
    ($r.reviewer_spawn_observed -is [bool] -and !$r.reviewer_spawn_observed) -and
    $null -eq $r.worker_output -and $null -eq $r.review_verdict -and (Test-MalformedState $r.view $r.worker_dispatch_id)
}
function Test-CompletedPair($v) {
  if ($v.dispatch_count -ne 2 -or $v.active_slots -ne 0 -or @($v.runs).Count -ne 2) {return $false}
  $w=@($v.runs|Where-Object job_id -eq 1); $r=@($v.runs|Where-Object job_id -eq 2)
  if ($w.Count -ne 1 -or $r.Count -ne 1) {return $false}
  $w=$w[0]; $r=$r[0]
  (Test-OpaqueId $w.dispatch_id) -and (Test-OpaqueId $r.dispatch_id) -and $w.dispatch_id -cne $r.dispatch_id -and
    $w.phase.phase -ceq 'terminal' -and $r.phase.phase -ceq 'terminal' -and
    $w.phase.outcome.kind -ceq 'completed' -and $r.phase.outcome.kind -ceq 'completed' -and
    $w.event_sha256 -cmatch '\A[0-9a-f]{64}\z' -and $r.event_sha256 -cmatch '\A[0-9a-f]{64}\z' -and
    $null -eq $w.predecessor -and $r.predecessor -ceq $w.dispatch_id
}
function Test-SameView($a,$b) {
  (ConvertTo-Json -InputObject $a -Depth 20 -Compress) -ceq (ConvertTo-Json -InputObject $b -Depth 20 -Compress)
}
function Read-CheckpointUncertainty($capture) {
  $failure=Read-Record $capture.Out; $ticket=Read-Ticket $capture.Err $failure
  if ($capture.Code -ne 6 -or !(Test-Fields $failure @('version','mode','action','stage','reason','next','base_id','workspace_id')) -or
      $failure.action -cne 'uncertain' -or $failure.stage -cne 'after_dispatch_attempt' -or $failure.next -cne 'inspect_only' -or
      $failure.reason -cne 'final_checkpoint_guard_rejected') {throw 'Failed final checkpoint was not classified as post-attempt uncertainty'}
  return $ticket
}

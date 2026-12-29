# Closed evidence rules. No process launch or filesystem access here.
function Test-Integer($v) { ($v -is [int] -or $v -is [long]) }
function Test-Token($v,[string[]]$tokens) { $v -is [string] -and [Array]::IndexOf($tokens,$v) -ge 0 }
function Test-Boolean($v,[bool]$expected) { $v -is [bool] -and $v -eq $expected }
function Test-OpaqueId($value) { $value -is [string] -and $value -cmatch '\A[0-9a-f]{32}\z' }
function Test-Hash($value) { $value -is [string] -and $value -cmatch '\A[0-9a-f]{64}\z' }
function Test-Names([string[]]$actual,[string[]]$expected) {
  if ($actual.Count -ne $expected.Count) {return $false}
  $known=[Collections.Generic.HashSet[string]]::new($expected,[StringComparer]::Ordinal)
  foreach ($n in $actual) {if (!$known.Remove($n)) {return $false}}
  return ($known.Count -eq 0)
}
function Test-Fields($row,[string[]]$names) {
  $row -is [pscustomobject] -and (Test-Names @($row.PSObject.Properties.Name) $names)
}
function Test-CaptureEnvelope($c) {
  $fields=@('Code','Out','Err','CaptureFailed','CaptureFault','Termination')
  if ($c -is [Collections.IDictionary]) {$ok=Test-Names @($c.Keys) $fields} else {$ok=Test-Fields $c $fields}
  if (!$ok -or $c.CaptureFailed -isnot [bool] -or $c.Out -isnot [string] -or $c.Err -isnot [string]) {return $false}
  if (!$c.CaptureFailed) {
    return ($c.Out.Length -le 65536 -and $c.Err.Length -le 65536 -and [Text.Encoding]::UTF8.GetByteCount($c.Out) -le 65536 -and
            [Text.Encoding]::UTF8.GetByteCount($c.Err) -le 65536 -and (Test-Integer $c.Code) -and (Test-Token $c.CaptureFault 'none') -and (Test-Token $c.Termination 'exited'))
  }
  if ($c.Out.Length -ne 0 -or $c.Err.Length -ne 0 -or
      !(Test-Token $c.CaptureFault @('launch','process_io','stdout_io','stderr_io','stdout_limit','stderr_limit','stdout_encoding','stderr_encoding','timeout','pipe_timeout'))) {return $false}
  if ($c.CaptureFault -ceq 'launch') {return ($null -eq $c.Code -and (Test-Token $c.Termination 'not_started'))}
  if (Test-Token $c.Termination 'unconfirmed') {return ($null -eq $c.Code)}
  return ((Test-Integer $c.Code) -and (Test-Token $c.Termination @('exited','kill_reaped')))
}
function Test-CompleteCapture($c) { (Test-CaptureEnvelope $c) -and (Test-Boolean $c.CaptureFailed $false) }
function Assert-UniqueJson([System.Text.Json.JsonElement]$el) {
  if ($el.ValueKind -eq [System.Text.Json.JsonValueKind]::Object) {
    # Names are decoded here, BEFORE PowerShell materializes properties. A case
    # alias is unsafe for PowerShell member access even when legal in JSON.
    $names=[Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
    foreach ($p in $el.EnumerateObject()) {
      if ($p.Name -cnotmatch '\A[a-z][a-z0-9_]{0,63}\z' -or $p.Name -cin @('psobject','psbase','psextended','psadapted','pstypenames')) {throw 'Invalid JSON property'}
      if (!$names.Add($p.Name)) {throw 'Ambiguous JSON property'}
      Assert-UniqueJson $p.Value
    }
  } elseif ($el.ValueKind -eq [System.Text.Json.JsonValueKind]::Array) {
    foreach ($item in $el.EnumerateArray()) {Assert-UniqueJson $item}
  }
}
function Read-Record([string]$text) {
  if ($text.Length -gt 65536 -or $text -cnotmatch '\A(\{[^\r\n]+\})(?:\r?\n)?\z') {throw 'Expected exactly one bounded JSON object'}
  $json=$Matches[1]; $doc=$null
  try {
    $options=[System.Text.Json.JsonDocumentOptions]::new(); $options.MaxDepth=32
    $doc=[System.Text.Json.JsonDocument]::Parse($json,$options)
    Assert-UniqueJson $doc.RootElement
    $row=ConvertFrom-Json -InputObject $json -Depth 32 -ErrorAction Stop
  } catch {throw 'Invalid or ambiguous bounded JSON record'} finally {if ($null -ne $doc) {$doc.Dispose()}}
  if ($row -isnot [pscustomobject] -or !(Test-Integer $row.version) -or $row.version -ne 1 -or !(Test-Token $row.mode 'synthetic')) {throw 'Unsupported checked reply'}
  return $row
}
function Read-AnnouncedTicket([string]$text) {
  $t=Read-Record $text
  if (!(Test-Fields $t @('action','version','mode','base_id','workspace_id')) -or !(Test-Token $t.action 'inspection_ticket') -or
      !(Test-OpaqueId $t.base_id) -or !(Test-OpaqueId $t.workspace_id)) {throw 'Invalid opaque inspection ticket'}
  return $t
}
function Read-Ticket([string]$stderr,$row) {
  $t=Read-AnnouncedTicket $stderr
  if (!(Test-OpaqueId $row.base_id) -or !(Test-OpaqueId $row.workspace_id) -or
      $t.base_id -cne $row.base_id -or $t.workspace_id -cne $row.workspace_id) {throw 'Opaque pre-dispatch inspection ticket missing or changed'}
  return $t
}
function Test-DigestMismatch($capture,[string]$member) {
  if (!(Test-CompleteCapture $capture) -or $capture.Code -ne 4 -or $capture.Err.Length -ne 0) {return $false}
  try {$r=Read-Record $capture.Out} catch {return $false}
  (Test-Fields $r @('version','mode','action','stage','reason','member')) -and (Test-Token $r.action 'refused') -and
    (Test-Token $r.stage 'preflight_digest') -and (Test-Token $r.reason 'digest_mismatch') -and (Test-Token $r.member $member)
}
function Test-Phase($p) {
  $unknown=@('no_final','protocol_violation','exit_mismatch','cancelled_unconfirmed','timed_out','interrupted','transport_error')
  if (Test-Token $p.phase @('reserved','launch_committed','running','stopping')) {return (Test-Fields $p @('phase'))}
  if (Test-Token $p.phase 'unknown') {return ((Test-Fields $p @('phase','reason')) -and (Test-Token $p.reason $unknown))}
  if (!(Test-Fields $p @('phase','outcome')) -or !(Test-Token $p.phase 'terminal')) {return $false}
  $o=$p.outcome
  if (Test-Token $o.kind @('completed','stopped','cancelled_before_launch')) {return (Test-Fields $o @('kind'))}
  if (!(Test-Fields $o @('kind','reason'))) {return $false}
  ((Test-Token $o.kind 'abandoned_unknown') -and (Test-Token $o.reason $unknown)) -or
    ((Test-Token $o.kind 'failed') -and (Test-Token $o.reason @('agent_error','process_error','refused','invalid_result')))
}
function Test-Counts($v) {
  if (!(Test-Fields $v @('dispatch_count','active_slots','runs')) -or
      !(Test-Integer $v.dispatch_count) -or $v.dispatch_count -lt 0 -or $v.dispatch_count -gt 2 -or
      !(Test-Integer $v.active_slots) -or $v.active_slots -lt 0 -or $v.active_slots -gt 1 -or
      $v.runs -isnot [array] -or $v.runs.Count -gt 2) {return $false}
  if ($v.dispatch_count -gt $v.runs.Count) {return $false} # committed is a subset of all rows
  $held=0; $jobs=[Collections.Generic.HashSet[int]]::new(); $ids=[Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
  foreach ($r in $v.runs) {
    if (!(Test-Fields $r @('job_id','dispatch_id','phase','event_sha256','predecessor')) -or
        !(Test-Integer $r.job_id) -or $r.job_id -notin @(1,2) -or !(Test-OpaqueId $r.dispatch_id) -or
        !$jobs.Add($r.job_id) -or !$ids.Add($r.dispatch_id) -or !(Test-Phase $r.phase) -or
        ($null -ne $r.event_sha256 -and !(Test-Hash $r.event_sha256)) -or
        ($null -ne $r.predecessor -and !(Test-OpaqueId $r.predecessor))) {return $false}
    if ($r.phase.phase -cne 'terminal') {$held++}
  }
  return ($held -eq $v.active_slots)
}
function Test-MalformedState($view,$dispatch) {
  if (!(Test-OpaqueId $dispatch) -or !(Test-Counts $view) -or $view.dispatch_count -ne 1 -or $view.active_slots -ne 1 -or $view.runs.Count -ne 1) {return $false}
  $w=$view.runs[0]
  $w.job_id -eq 1 -and $w.dispatch_id -ceq $dispatch -and (Test-Token $w.phase.phase 'unknown') -and
    (Test-Token $w.phase.reason 'protocol_violation') -and $null -eq $w.event_sha256 -and $null -eq $w.predecessor
}
function Test-MalformedEvidence($r) {
  # The native malformed reply intentionally OMITS both output and verdict.
  (Test-Fields $r @('version','mode','action','base_id','workspace_id','worker_dispatch_id','parser_rejection','worker_root_exit_observed','worker_spawn_observed','reviewer_spawn_observed','view')) -and
    (Test-OpaqueId $r.base_id) -and (Test-OpaqueId $r.workspace_id) -and (Test-Token $r.action 'malformed') -and
    (Test-Token $r.parser_rejection 'malformed_event_json') -and (Test-Boolean $r.worker_root_exit_observed $true) -and
    (Test-Boolean $r.worker_spawn_observed $true) -and (Test-Boolean $r.reviewer_spawn_observed $false) -and (Test-MalformedState $r.view $r.worker_dispatch_id)
}
function Test-CompletedPair($v) {
  if (!(Test-Counts $v) -or $v.dispatch_count -ne 2 -or $v.active_slots -ne 0 -or $v.runs.Count -ne 2) {return $false}
  $w=$v.runs|Where-Object job_id -eq 1; $r=$v.runs|Where-Object job_id -eq 2
  if ($null -eq $w -or $null -eq $r) {return $false}
  (Test-Token $w.phase.phase 'terminal') -and (Test-Token $r.phase.phase 'terminal') -and
    (Test-Token $w.phase.outcome.kind 'completed') -and (Test-Token $r.phase.outcome.kind 'completed') -and
    (Test-Hash $w.event_sha256) -and (Test-Hash $r.event_sha256) -and
    $null -eq $w.predecessor -and (Test-OpaqueId $r.predecessor) -and $r.predecessor -ceq $w.dispatch_id
}
function Test-PairEvidence($r,[string]$verdict) {
  if (!(Test-Fields $r @('version','mode','action','base_id','workspace_id','worker_spawn_observed','reviewer_spawn_observed',
        'worker_root_exit_observed','reviewer_root_exit_observed','worker_dispatch_id','reviewer_dispatch_id','worker_output','worker_artifact_sha256','review_verdict','view')) -or
      !(Test-OpaqueId $r.base_id) -or !(Test-OpaqueId $r.workspace_id) -or !(Test-Token $r.action 'pair') -or
      !(Test-Boolean $r.worker_spawn_observed $true) -or !(Test-Boolean $r.reviewer_spawn_observed $true) -or
      !(Test-Boolean $r.worker_root_exit_observed $true) -or !(Test-Boolean $r.reviewer_root_exit_observed $true) -or
      !(Test-CompletedPair $r.view) -or !(Test-OpaqueId $r.worker_dispatch_id) -or !(Test-OpaqueId $r.reviewer_dispatch_id) -or !(Test-Hash $r.worker_artifact_sha256)) {return $false}
  $w=$r.view.runs|Where-Object job_id -eq 1; $rev=$r.view.runs|Where-Object job_id -eq 2
  $v=$r.review_verdict; $p=$v.producer; $k=$v.reviewed_artifact
  if (!(Test-Fields $v @('reviewed_artifact','producer','producer_launch_sha256','producer_event_sha256','reviewed_sha256','verdict','reason')) -or
      !(Test-Fields $p @('workspace_epoch','project_id','goal_id','run_id','job_id','member_id','step','attempt','dispatch_id','work_sha256')) -or
      !(Test-Fields $k @('run_id','job_id','attempt','name')) -or !(Test-Token $v.verdict $verdict)) {return $false}
  if ($verdict -ceq 'pass') {$reason='expected_marker';$output='WORKBENCH_SYNTHETIC_OK'}
  elseif ($verdict -ceq 'fail') {$reason='marker_mismatch';$output='WORKBENCH_SYNTHETIC_NEEDS_REVIEW'} else {return $false}
  (Test-Token $r.worker_output $output) -and (Test-Token $v.reason $reason) -and
    $r.worker_dispatch_id -ceq $w.dispatch_id -and $r.reviewer_dispatch_id -ceq $rev.dispatch_id -and
    (Test-Token $p.workspace_epoch $r.workspace_id) -and (Test-Token $p.project_id 'pair-project') -and
    (Test-Token $p.goal_id 'pair-goal') -and (Test-Token $p.run_id 'pair-run') -and (Test-Token $p.member_id 'worker') -and (Test-Token $p.step 'work') -and
    (Test-Integer $p.job_id) -and $p.job_id -eq 1 -and (Test-Integer $p.attempt) -and $p.attempt -eq 1 -and
    (Test-Token $p.dispatch_id $w.dispatch_id) -and (Test-Hash $p.work_sha256) -and (Test-Hash $v.producer_launch_sha256) -and
    (Test-Token $v.producer_event_sha256 $w.event_sha256) -and (Test-Token $v.reviewed_sha256 $r.worker_artifact_sha256) -and
    (Test-Token $k.run_id 'pair-run') -and (Test-Integer $k.job_id) -and $k.job_id -eq 1 -and
    (Test-Integer $k.attempt) -and $k.attempt -eq 1 -and (Test-Token $k.name 'result.txt')
}
function Test-SameView($a,$b) {
  (ConvertTo-Json -InputObject $a -Depth 20 -Compress) -ceq (ConvertTo-Json -InputObject $b -Depth 20 -Compress)
}
function Test-DiagnosticStep($step,[string]$scope) {
  $pre=@('Pins','Identity','Graph','BundleHost','FixtureMetadata','FixtureHashRead','SupervisorMetadata','SupervisorHashRead','BaseCreate','WorkspaceCreate','InitialOwner','LedgerCreate','InitialCheckpoint','PublishMarker','VerifyMarker','SessionWorkspace','SessionOwner','SessionRecover','Catalog','Ticket','WorkerAdmission','WorkerReserve')
  $post=@('WorkerReserve','WorkerActivate','WorkerBegin','WorkerSettlement','WorkerEvidence','ArtifactPublish','ArtifactRead','Handoff','ReviewerAdmission','ReviewerReserve','ReviewerActivate','ReviewerBegin','ReviewerSettlement','ReviewerEvidence','Status','FinalCheckpoint')
  $inspection=@('Pins','Identity','Graph','InspectBase','SessionWorkspace','SessionOwner','SessionRecover','Status','FinalCheckpoint')
  switch -CaseSensitive ($scope) {
    'pre' {return (Test-Token $step $pre)}
    'post' {return (Test-Token $step $post)}
    'inspection' {return (Test-Token $step $inspection)}
    default {return $false}
  }
}
function Test-DiagnosticFault($fault) {
  Test-Token $fault @('checkpoint_guard_rejected','connector_invalid_fixture','connector_wrong_descriptor','connector_invalid_envelope',
    'connector_cancelled','connector_timed_out','connector_spawn','connector_unsupported','connector_input','connector_read','connector_output_limit',
    'connector_diagnostic_limit','connector_protocol','connector_malformed_event_json','connector_cleanup_unconfirmed','store_unsupported',
    'store_invalid_id','store_unsafe_path','store_unsafe_acl','store_exists','store_missing','store_invalid_data','store_pin_mismatch','store_io',
    'store_publication_uncertain','owner_busy','owner_unsafe_path','owner_io','ledger_storage','ledger_stale_revision','ledger_corrupt_store',
    'ledger_foreign_store','ledger_other','io_not_found','io_permission_denied','io_other','checked_refusal')
}
function Read-PreflightRefusal($capture) {
  if (!(Test-CompleteCapture $capture) -or $capture.Code -ne 3 -or $capture.Out -isnot [string]) {throw 'Expected checked pre-dispatch refusal'}
  $r=Read-Record $capture.Out
  if (!(Test-Fields $r @('version','mode','action','stage','reason','step','fault')) -or
      !(Test-Token $r.action 'refused') -or !(Test-Token $r.stage 'pre_dispatch') -or !(Test-Token $r.reason 'preflight_refused') -or
      !(Test-DiagnosticStep $r.step 'pre') -or !(Test-DiagnosticFault $r.fault)) {throw 'Invalid checked pre-dispatch diagnostic'}
  # An announcement can precede refusal at admission or at the first
  # reserve guard. Such a refusal must never confer inspection authority.
  if ($r.step -cin @('WorkerAdmission','WorkerReserve')) {
    $null=Read-AnnouncedTicket $capture.Err
  } elseif ($r.step -ceq 'Ticket' -and $capture.Err.Length -gt 0) {
    $null=Read-AnnouncedTicket $capture.Err
  } elseif ($capture.Err.Length -ne 0) {throw 'Unexpected preflight stderr'}
  return $r
}
function Test-FixtureRefusal($capture,[string]$control) {
  try {$r=Read-PreflightRefusal $capture} catch {return $false}
  if ($capture.Err.Length -ne 0) {return $false}
  if ($control -ceq 'missing') {return ($r.step -ceq 'FixtureMetadata' -and $r.fault -ceq 'io_not_found')}
  if ($control -ceq 'empty') {return ($r.step -ceq 'FixtureHashRead' -and $r.fault -ceq 'connector_invalid_fixture')}
  return $false
}
function Test-Unsupported($capture,[string]$kind) {
  if (!(Test-CompleteCapture $capture) -or $capture.Code -ne 2 -or $capture.Out.Length -ne 0) {return $false}
  if ($kind -ceq 'off') {$line='unsupported: Windows synthetic-pair preview is OFF'}
  elseif ($kind -ceq 'command') {$line='unsupported: explicit fixed synthetic QA command required'}
  else {return $false}
  [StringComparer]::Ordinal.Equals($capture.Err,($line+[char]10)) -or [StringComparer]::Ordinal.Equals($capture.Err,($line+[char]13+[char]10))
}
function Read-Uncertainty($capture) {
  if (!(Test-CompleteCapture $capture) -or $capture.Code -ne 6 -or $capture.Out -isnot [string] -or $capture.Err -isnot [string]) {throw 'Expected checked post-attempt uncertainty'}
  $failure=Read-Record $capture.Out
  if (!(Test-Fields $failure @('version','mode','action','stage','reason','next','base_id','workspace_id','step','fault')) -or
      !(Test-Token $failure.action 'uncertain') -or !(Test-Token $failure.stage 'after_dispatch_attempt') -or !(Test-Token $failure.next 'inspect_only') -or
      !(Test-Token $failure.reason @('inspect_required','final_checkpoint_guard_rejected')) -or
      !(Test-DiagnosticStep $failure.step 'post') -or !(Test-DiagnosticFault $failure.fault)) {throw 'Invalid checked post-attempt diagnostic'}
  if ($failure.reason -ceq 'final_checkpoint_guard_rejected') {
    if ($failure.step -cne 'FinalCheckpoint' -or $failure.fault -cne 'checkpoint_guard_rejected') {throw 'Unbound checkpoint evidence'}
  } elseif ($failure.fault -ceq 'checkpoint_guard_rejected') {throw 'Unbound checkpoint failure'}
  $null=Read-Ticket $capture.Err $failure
  return $failure
}
function Read-CheckpointUncertainty($capture) {
  $failure=Read-Uncertainty $capture
  if ($failure.reason -cne 'final_checkpoint_guard_rejected') {throw 'Failed final checkpoint was not classified as post-attempt uncertainty'}
  return $failure
}
function Read-InspectIdentity($r,$ticket) {
  if (!(Test-Fields $r @('version','mode','action','spawned_now','base_id','workspace_id','view')) -or !(Test-Counts $r.view) -or !(Test-Token $r.action 'inspect') -or !(Test-Boolean $r.spawned_now $false) -or
      !(Test-OpaqueId $r.base_id) -or !(Test-OpaqueId $r.workspace_id) -or
      $r.base_id -cne $ticket.base_id -or $r.workspace_id -cne $ticket.workspace_id) {throw 'Wrong recovery identity or fresh launch'}
  return $r
}
function Read-InspectionFailure($capture) {
  if (!(Test-CompleteCapture $capture) -or $capture.Code -ne 5 -or $capture.Out -isnot [string] -or $capture.Err -isnot [string] -or $capture.Err.Length -ne 0) {throw 'Expected checked inspection refusal'}
  $r=Read-Record $capture.Out
  if (!(Test-Fields $r @('version','mode','action','reason','spawned_now','step','fault')) -or
      !(Test-Token $r.action 'inspect_failed') -or !(Test-Token $r.reason 'checked_inspection_unavailable') -or !(Test-Boolean $r.spawned_now $false) -or
      !(Test-DiagnosticStep $r.step 'inspection') -or !(Test-DiagnosticFault $r.fault)) {throw 'Invalid inspection diagnostic'}
  return $r
}
function Write-InspectionSummary($r,$ticket) {
  $null=Read-InspectIdentity $r $ticket
  if (!(Test-Counts $r.view)) {throw 'Invalid inspection counts'}
  $lines=[Collections.Generic.List[string]]::new()
  foreach($run in $r.view.runs){
    if (!(Test-Integer $run.job_id) -or $run.job_id -notin @(1,2) -or !(Test-OpaqueId $run.dispatch_id) -or
        !(Test-Token $run.phase.phase @('reserved','launch_committed','running','stopping','terminal','unknown'))) {throw 'Invalid inspection run'}
    $phase=$run.phase.phase; $reason='none'
    if ($phase -ceq 'unknown'){
      if (!(Test-Token $run.phase.reason @('no_final','protocol_violation','exit_mismatch','cancelled_unconfirmed','timed_out','interrupted','transport_error'))) {throw 'Invalid unknown reason'}
      $reason=$run.phase.reason
    } elseif ($phase -ceq 'terminal'){
      if (!(Test-Token $run.phase.outcome.kind @('cancelled_before_launch','completed','failed','stopped','abandoned_unknown'))) {throw 'Invalid terminal reason'}
      $reason=$run.phase.outcome.kind
    }
    # Only validated scalars; never echo the original object or fixture text.
    $lines.Add("job=$($run.job_id) dispatch=$($run.dispatch_id) phase=$phase reason=$reason")
  }
  Write-Host "DIAGNOSTIC S1 recovery no_spawn dispatch_count=$($r.view.dispatch_count) held_slots=$($r.view.active_slots) run_count=$($r.view.runs.Count)"
  foreach($line in $lines){Write-Host "DIAGNOSTIC S1 recovered $line"}
}

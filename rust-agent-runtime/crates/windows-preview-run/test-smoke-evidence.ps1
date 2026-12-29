# Portable acceptance-predicate regression controls ONLY. No subprocess,
# provider, native Windows behavior or actual fixture execution is asserted.
$ErrorActionPreference='Stop'
. (Join-Path $PSScriptRoot 'smoke-evidence.ps1')
$count=0
function Assert-True($ok,[string]$name) {
  if ($ok -isnot [bool] -or !$ok) {throw "Acceptance predicate regression: $name"}
  $script:count++
}
function Must-Throw([scriptblock]$block) {
  try {$null=&$block} catch {return $true}
  return $false
}
function Json($obj) { ConvertTo-Json -InputObject $obj -Depth 20 -Compress }
function Copy-Row($obj) { ConvertFrom-Json -InputObject (Json $obj) -Depth 20 }
$dispatch='a'*32; $base='b'*32; $workspace='c'*32; $other='d'*32
$row=Copy-Row @{
  version=1; mode='synthetic'; action='malformed'; base_id=$base; workspace_id=$workspace;
  parser_rejection='malformed_event_json'; worker_spawn_observed=$true; worker_root_exit_observed=$true;
  reviewer_spawn_observed=$false; worker_dispatch_id=$dispatch;
  view=@{dispatch_count=1;active_slots=1;runs=@(@{job_id=1;dispatch_id=$dispatch;predecessor=$null;
    phase=@{phase='unknown';reason='protocol_violation'};event_sha256=$null})}
}
Assert-True (Test-MalformedEvidence $row) 'exact parser observation'
foreach($reason in @('timed_out','interrupted','transport_error')) {
  $alt=Copy-Row $row; $alt.view.runs[0].phase.reason=$reason
  Assert-True (!(Test-MalformedEvidence $alt)) "wrong durable reason $reason"
}
$alt=Copy-Row $row; $alt.parser_rejection='transport_protocol'
Assert-True (!(Test-MalformedEvidence $alt)) 'missing parser provenance'
$alt=Copy-Row $row; $alt.worker_root_exit_observed=$false
Assert-True (!(Test-MalformedEvidence $alt)) 'missing root exit'
$alt=Copy-Row $row; $alt.view.active_slots=0
Assert-True (!(Test-MalformedEvidence $alt)) 'released unknown slot'
$alt=Copy-Row $row; $alt.worker_spawn_observed='true'
Assert-True (!(Test-MalformedEvidence $alt)) 'text is not spawn evidence'
Assert-True (!(Test-MalformedState $row.view $other)) 'changed dispatch'
$alt=Copy-Row $row; $alt.view.dispatch_count=2
Assert-True (!(Test-MalformedEvidence $alt)) 'redispatch'
Assert-True (!(Test-SameView $row.view $alt.view)) 'recovered view mismatch'
$hash=Copy-Row @{version=1;mode='synthetic';action='refused';stage='preflight_digest';reason='digest_mismatch';member='fixture'}
$hc=@{CaptureFailed=$false;CaptureFault='none';Termination='exited';Code=4;Out=(Json $hash);Err=''}
Assert-True (Test-DigestMismatch $hc 'fixture') 'exact comparison'
Assert-True (!(Test-DigestMismatch $hc 'supervisor')) 'wrong bundle member'
foreach($code in @(0,2,3,5,6)) {
  $alt=$hc.Clone();$alt.Code=$code
  Assert-True (!(Test-DigestMismatch $alt 'fixture')) "wrong exit $code"
}
$alt=$hc.Clone(); $h=Copy-Row $hash; $h.stage='post_dispatch'; $alt.Out=Json $h
Assert-True (!(Test-DigestMismatch $alt 'fixture')) 'later enrollment refusal'
$alt=$hc.Clone(); $h=Copy-Row $hash; $h.reason='open_failed'; $alt.Out=Json $h
Assert-True (!(Test-DigestMismatch $alt 'fixture')) 'unrelated failure'
$alt=$hc.Clone(); $h=Copy-Row $hash; $h|Add-Member NoteProperty 'private_path' 'must-not-pass';$alt.Out=Json $h
Assert-True (!(Test-DigestMismatch $alt 'fixture')) 'unexpected private field'
$t=@{version=1;mode='synthetic';action='inspection_ticket';base_id=$base;workspace_id=$workspace}
$f=@{version=1;mode='synthetic';action='uncertain';stage='after_dispatch_attempt';reason='final_checkpoint_guard_rejected';next='inspect_only';base_id=$base;workspace_id=$workspace;step='FinalCheckpoint';fault='checkpoint_guard_rejected'}
$cap=@{CaptureFailed=$false;CaptureFault='none';Termination='exited';Code=6;Out=(Json $f);Err=(Json $t)}
$recovered=Read-CheckpointUncertainty $cap
Assert-True ($recovered.base_id -ceq $base -and $recovered.workspace_id -ceq $workspace) 'checked checkpoint ticket'
$alt=$cap.Clone(); $alt.Code=3
Assert-True (Must-Throw {Read-CheckpointUncertainty $alt}) 'ordinary refusal is not checkpoint failure'
$alt=$cap.Clone(); $ff=$f.Clone(); $ff.reason='inspect_required';$ff.fault='ledger_storage';$alt.Out=Json $ff
$ordinary=Read-Uncertainty $alt
Assert-True ($ordinary.step -ceq 'FinalCheckpoint' -and $ordinary.reason -ceq 'inspect_required' -and $ordinary.fault -ceq 'ledger_storage' -and (Must-Throw {Read-CheckpointUncertainty $alt})) 'valid ordinary uncertainty is independently refused by checkpoint gate'
$alt=$cap.Clone();$tt=$t.Clone();$tt.workspace_id=$other;$alt.Err=Json $tt
Assert-True (Must-Throw {Read-CheckpointUncertainty $alt}) 'swapped diagnostic locators'
$alt=$cap.Clone();$alt.Err=''
Assert-True (Must-Throw {Read-CheckpointUncertainty $alt}) 'missing diagnostic ticket'
$alt=$cap.Clone();$alt.Err=(Json $t)+[Environment]::NewLine+(Json $t)
Assert-True (Must-Throw {Read-CheckpointUncertainty $alt}) 'duplicate diagnostic tickets'
Write-Output "Portable synthetic observation controls: $count passed (no native execution)"

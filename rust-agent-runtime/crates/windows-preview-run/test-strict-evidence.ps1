# Strict R4 wire/transport controls. All captures and IDs here are inert fixtures.
# The inspect counter is a stub: no native executable, storage or provider is opened.
$ErrorActionPreference='Stop'
. (Join-Path $PSScriptRoot 'smoke-evidence.ps1')
$tok=$null; $err=$null
$ast=[Management.Automation.Language.Parser]::ParseFile((Join-Path $PSScriptRoot 'check-native.ps1'),[ref]$tok,[ref]$err)
if ($err.Count) {throw 'Native acceptance syntax'}
foreach ($name in @('Stop-UnexpectedNative','Read-Run','Read-Inspect','Assert-Unsupported')) {
  $fn=$ast.Find({param($n) $n -is [Management.Automation.Language.FunctionDefinitionAst] -and $n.Name -ceq $name},$true)
  if (!$fn) {throw 'Missing native acceptance function'}; . ([scriptblock]::Create($fn.Extent.Text))
}
$count=0
function Need($ok,[string]$name) {if ($ok -isnot [bool] -or !$ok) {throw "Strict evidence control: $name"}; $script:count++}
function Throws([scriptblock]$b) {try {$null=&$b} catch {return $true};return $false}
function Json($obj) {ConvertTo-Json -InputObject $obj -Depth 24 -Compress}
function Copy-Row($obj) {ConvertFrom-Json -InputObject (Json $obj) -Depth 24}
function Cap($code,[string]$out,[string]$err) {
  @{Code=$code;Out=$out;Err=$err;CaptureFailed=$false;CaptureFault='none';Termination='exited'}
}
function Invoke-Preview([string]$file,[string[]]$argList) {
  if ($argList[0] -ceq '--inspect-synthetic-pair') {$script:inspects++;return $script:storedCap}
  $script:runs++;return $script:runCap
}
function Observe($capture,$inspection) {
  $script:runCap=$capture;$script:storedCap=$inspection;$script:runs=0;$script:inspects=0;$script:failure=$null
  $log=@(& {try {$null=Read-Run 'inert' '--run-synthetic-pair'} catch {$script:failure=$_.Exception.Message}} 6>&1) -join [char]10
  if ($script:runs -ne 1 -or $script:inspects -gt 1 -or $log.Contains('SENTINEL_PRIVATE') -or $log -cmatch '(?m)^PASS ') {throw 'Unsafe diagnostic control'}
  @{Failed=($null -ne $script:failure);Inspects=$script:inspects;Log=$log}
}
$b='b'*32;$s='c'*32;$w='a'*32;$v='d'*32;$h='e'*64;$z='f'*64
$ticket=@{version=1;mode='synthetic';action='inspection_ticket';base_id=$b;workspace_id=$s}
$unc=@{version=1;mode='synthetic';action='uncertain';stage='after_dispatch_attempt';reason='inspect_required';next='inspect_only';base_id=$b;workspace_id=$s;step='FinalCheckpoint';fault='ledger_storage'}
$dig=@{version=1;mode='synthetic';action='refused';stage='preflight_digest';reason='digest_mismatch';member='fixture'}
$pre=@{version=1;mode='synthetic';action='refused';stage='pre_dispatch';reason='preflight_refused';step='FixtureMetadata';fault='io_not_found'}
$run1=@{job_id=1;dispatch_id=$w;phase=@{phase='terminal';outcome=@{kind='completed'}};event_sha256=$h;predecessor=$null}
$run2=@{job_id=2;dispatch_id=$v;phase=@{phase='terminal';outcome=@{kind='completed'}};event_sha256=$z;predecessor=$w}
$view=@{dispatch_count=2;active_slots=0;runs=@($run1,$run2)}
$stored=@{version=1;mode='synthetic';action='inspect';base_id=$b;workspace_id=$s;spawned_now=$false;view=$view}
$producer=@{workspace_epoch=$s;project_id='pair-project';goal_id='pair-goal';run_id='pair-run';job_id=1;member_id='worker';step='work';attempt=1;dispatch_id=$w;work_sha256=$h}
$rv=@{reviewed_artifact=@{run_id='pair-run';job_id=1;attempt=1;name='result.txt'};producer=$producer;producer_launch_sha256=$h;producer_event_sha256=$h;reviewed_sha256=$h;verdict='pass';reason='expected_marker'}
$pair=@{version=1;mode='synthetic';action='pair';base_id=$b;workspace_id=$s;worker_spawn_observed=$true;reviewer_spawn_observed=$true;worker_root_exit_observed=$true;reviewer_root_exit_observed=$true;worker_dispatch_id=$w;reviewer_dispatch_id=$v;worker_output='WORKBENCH_SYNTHETIC_OK';worker_artifact_sha256=$h;review_verdict=$rv;view=$view}
$uc=Cap 6 (Json $unc) (Json $ticket);$sc=Cap 0 (Json $stored) ''
# Raw duplicate names (including an escaped spelling) on each side. Values
# deliberately identical; tests do not generate a usable alternative locator.
foreach ($which in @('Out','Err')) {
  foreach ($key in @('base_id','\u0062ase_id','BASE_ID')) {
    $copy=$uc.Clone()
    $copy[$which]=$copy[$which].Insert(1,('"'+$key+'":"'+$b+'",'))
    $r=Observe $copy $sc
    Need ($r.Failed -and $r.Inspects -eq 0 -and $r.Log.Contains('no inspection')) "ambiguous $which / $key"
  }
}
$copy=Cap 4 ((Json $dig).Insert(1,'"member":"fixture",')) ''
Need (!(Test-DigestMismatch $copy 'fixture')) 'duplicate digest member'
$nested='{"version":1,"mode":"synthetic","extra":[{"a":1,"\u0061":1}]}'
Need (Throws {Read-Record $nested}) 'decoded duplicate inside array of objects'
Need (Throws {Read-Record '{"version":1,"mode":"synthetic",}'}) 'strict JSON no trailing comma'
Need (Throws {Read-Record ('{"version":1,"mode":"synthetic"}'+[char]13)}) 'no unpaired CR'
foreach ($flag in @('missing','array','text','null','case','extra')) {
  $c=$uc.Clone()
  switch ($flag) {
    'missing' {$c.Remove('CaptureFailed')}
    'array' {$c.CaptureFailed=@($false)}
    'text' {$c.CaptureFailed='false'}
    'null' {$c.CaptureFailed=$null}
    'case' {$c.Remove('CaptureFailed');$c['capturefailed']=$false}
    'extra' {$c['extra']='SENTINEL_PRIVATE'}
  }
  $r=Observe $c $sc
  Need ($r.Failed -and $r.Inspects -eq 0 -and !(Test-CompleteCapture $c)) "no authority from capture flag $flag"
}
$c=$uc.Clone();$c.CaptureFailed=$true;$c.CaptureFault='timeout';$c.Termination='unconfirmed';$c.Code=$null;$c.Out='';$c.Err=''
$r=Observe $c $sc;Need ($r.Failed -and $r.Inspects -eq 0 -and (Test-CaptureEnvelope $c)) 'explicitly unknown root exit is not success'
$r=Observe (Cap 0 (Json $pair) (Json $ticket)) $sc
Need (!$r.Failed -and $r.Inspects -eq 0) 'closed positive pair schema'
$neg=Copy-Row $pair;$neg.worker_output='WORKBENCH_SYNTHETIC_NEEDS_REVIEW';$neg.review_verdict.verdict='fail';$neg.review_verdict.reason='marker_mismatch'
Need (Test-PairEvidence $neg 'fail') 'closed negative-verdict schema'
foreach ($path in @('pair','verdict','producer','artifact','run','phase','outcome')) {
  $r=Copy-Row $pair
  $obj=switch ($path) {
    'pair' {$r};'verdict' {$r.review_verdict};'producer' {$r.review_verdict.producer}
    'artifact' {$r.review_verdict.reviewed_artifact};'run' {$r.view.runs[0]};'phase' {$r.view.runs[0].phase};'outcome' {$r.view.runs[0].phase.outcome}
  }
  $obj|Add-Member NoteProperty extra 'SENTINEL_PRIVATE'
  Need (!(Test-PairEvidence $r 'pass')) "closed schema $path"
}
$j=(Json $pair).Replace('"reviewed_sha256":',('"reviewed_sha256":"'+$h+'","reviewed_sha256":'))
$r=Observe (Cap 0 $j (Json $ticket)) $sc
Need ($r.Failed -and $r.Inspects -eq 0) 'nested duplicated digest cannot qualify as successful run'
$r=Copy-Row $pair;$r.review_verdict.producer.dispatch_id=@($w)
Need (!(Test-PairEvidence $r 'pass')) 'producer scalar types'
$r=Copy-Row $pair;$r.review_verdict.producer_event_sha256=$z
Need (!(Test-PairEvidence $r 'pass')) 'producer event checked against worker ledger'
$r=Copy-Row $pair;$r.worker_output='SENTINEL_PRIVATE'
Need (!(Test-PairEvidence $r 'pass')) 'fixed public worker text'
foreach ($where in @('spawn casing','extra top','null predecessor missing','null digest missing','unknown nested fields','unexpected summary scalar','duplicate key')) {
  $row=Copy-Row $stored
  $row.view.runs=@($row.view.runs[0]);$row.view.dispatch_count=1;$row.view.active_slots=1
  $row.view.runs[0].phase=Copy-Row @{phase='unknown';reason='timed_out'};$row.view.runs[0].event_sha256=$null
  $j=switch ($where) {
    'spawn casing' {(Json $row).Replace('"spawned_now":','"SPAWNED_NOW":') }
    'extra top' {$row|Add-Member NoteProperty extra 1;Json $row}
    'null predecessor missing' {$row.view.runs[0].PSObject.Properties.Remove('predecessor');Json $row}
    'null digest missing' {$row.view.runs[0].PSObject.Properties.Remove('event_sha256');Json $row}
    'unknown nested fields' {$row.view.runs[0].phase|Add-Member NoteProperty unexpected 1;Json $row}
    'unexpected summary scalar' {$row.view.runs[0].phase.reason=@('timed_out');Json $row}
    'duplicate key' {(Json $row).Insert(1,'"spawned_now":false,')}
  }
  $r=Observe $uc (Cap 0 $j '')
  Need ($r.Failed -and $r.Inspects -eq 1 -and $r.Log.Contains('single recovery attempt failed') -and !$r.Log.Contains('recovery no_spawn')) "refuse inspect success: $where"
}
$cs=Cap 3 (Json $pre) ''
Need ((Test-FixtureRefusal $cs 'missing') -and !(Test-FixtureRefusal $cs 'empty')) 'missing fixture metadata exact only'
$x=Copy-Row $pre;$x.step='FixtureHashRead';$x.fault='connector_invalid_fixture';$ce=Cap 3 (Json $x) ''
Need ((Test-FixtureRefusal $ce 'empty') -and !(Test-FixtureRefusal $ce 'missing')) 'empty hash read exact only'
foreach ($item in @(@('Pins','checked_refusal'),@('FixtureMetadata','connector_invalid_fixture'),@('FixtureHashRead','io_not_found'))) {
  $x=Copy-Row $pre;$x.step=$item[0];$x.fault=$item[1];$c=Cap 3 (Json $x) ''
  Need (!(Test-FixtureRefusal $c 'missing') -and !(Test-FixtureRefusal $c 'empty')) 'unrelated visit or wrong fault cannot substitute'
}
foreach ($step in @('WorkerAdmission','WorkerReserve')) {
  $x=Copy-Row $pre;$x.step=$step;$x.fault='checked_refusal';$cc=Cap 3 (Json $x) (Json $ticket)
  $r=Observe $cc $sc
  Need ($r.Failed -and $r.Inspects -eq 0 -and $r.Log.Contains("step=$step") -and !(Test-FixtureRefusal $cc 'missing')) 'post-ticket pre-reservation refusal, no inspection'
  $cc.Err=(Json $ticket).Insert(1,'"action":"inspection_ticket",')
  Need (Throws {Read-PreflightRefusal $cc}) 'ambiguous announced ticket rejected'
}
$line='unsupported: explicit fixed synthetic QA command required';$lf=[char]10;$crlf=([string][char]13)+[char]10
foreach ($ending in @([string]$lf,$crlf)) {Need (Test-Unsupported (Cap 2 '' ($line+$ending)) 'command') 'exact platform line ending'}
foreach ($err in @($line,($line+$lf+'SENTINEL_PRIVATE'+$lf),($line+$lf+$lf),('unsupported: anything'+$lf),('unsupported: Windows synthetic-pair preview is OFF'+$lf))) {
  Need (!(Test-Unsupported (Cap 2 '' $err) 'command')) 'no alternate or trailing stderr'
}
Need ((Test-Unsupported (Cap 2 '' ('unsupported: Windows synthetic-pair preview is OFF'+$lf)) 'off')) 'exact default-off rather than generic command'
$ordinary=Read-Uncertainty $uc
Need ($ordinary.reason -ceq 'inspect_required' -and $ordinary.step -ceq 'FinalCheckpoint' -and $ordinary.fault -ceq 'ledger_storage' -and (Throws {Read-CheckpointUncertainty $uc})) 'separate valid ordinary checkpoint control'
$script:runs=0;$script:inspects=0;$script:runCap=$uc
$noAuth=Throws {Assert-Unsupported 'inert' @('not-a-command') 'command' 6>$null}
Need ($noAuth -and $script:inspects -eq 0) 'negative control cannot inspect or pass on distinct valid exit 6'
Need (!(Test-Unsupported (Cap 2 '' ($line+[char]173+$lf)) 'command')) 'ordinally exact unsupported, no ignored Unicode'
Need (!(Test-CompleteCapture (Cap 0 ('x'*65537) ''))) 'no injected unbounded capture'
Need (!(Test-CompleteCapture (Cap 0 (([string][char]233)*40000) ''))) 'raw limit is bytes not UTF-16 units'
$vc=Copy-Row $view;$vc.active_slots=1
Need (!(Test-Counts $vc)) 'reported holds match nonterminal rows'
$vc=Copy-Row $view;$vc.runs=@();$vc.active_slots=0
Need (!(Test-Counts $vc)) 'commits cannot exceed durable rows'
Write-Output "Portable S1 strict record controls: $count passed (inert fixtures only)"

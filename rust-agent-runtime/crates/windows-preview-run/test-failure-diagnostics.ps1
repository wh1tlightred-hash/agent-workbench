# Portable regression of the exact Read-Run/Read-Inspect failure branches.
# Captures below are explicitly injected. No native process or agent is run.
$ErrorActionPreference='Stop'
. (Join-Path $PSScriptRoot 'smoke-evidence.ps1')
$toks=$null;$errors=$null
$ast=[Management.Automation.Language.Parser]::ParseFile((Join-Path $PSScriptRoot 'check-native.ps1'),[ref]$toks,[ref]$errors)
if($errors.Count){throw 'Acceptance script syntax error'}
foreach($name in @('Stop-UnexpectedNative','Read-Run','Read-Inspect')) {
  $fn=$ast.Find({param($n) $n -is [Management.Automation.Language.FunctionDefinitionAst] -and $n.Name -ceq $name},$true)
  if(!$fn){throw 'Acceptance function absent'}
  . ([scriptblock]::Create($fn.Extent.Text))
}
$count=0
function Check($ok,[string]$name){if($ok -isnot [bool] -or !$ok){throw "Failure diagnostic control: $name"}; $script:count++}
function Json($obj){ConvertTo-Json -InputObject $obj -Depth 15 -Compress}
function Copy-Row($obj){ConvertFrom-Json -InputObject (Json $obj) -Depth 15}
$base='b'*32;$ws='c'*32;$dispatch='d'*32
$ticket=@{version=1;mode='synthetic';action='inspection_ticket';base_id=$base;workspace_id=$ws}
$pre=@{version=1;mode='synthetic';action='refused';stage='pre_dispatch';reason='preflight_refused';step='WorkspaceCreate';fault='store_unsafe_acl'}
$pin=@{version=1;mode='synthetic';action='refused';stage='preflight_digest';reason='digest_mismatch';member='fixture'}
$uncertain=@{version=1;mode='synthetic';action='uncertain';stage='after_dispatch_attempt';reason='inspect_required';base_id=$base;workspace_id=$ws;next='inspect_only';step='WorkerEvidence';fault='connector_timed_out'}
$stored=@{version=1;mode='synthetic';action='inspect';base_id=$base;workspace_id=$ws;spawned_now=$false;view=@{dispatch_count=1;active_slots=1;runs=@(@{job_id=1;dispatch_id=$dispatch;phase=@{phase='unknown';reason='timed_out'};event_sha256=$null;predecessor=$null})}}
$goodInspect=@{CaptureFailed=$false;CaptureFault='none';Termination='exited';Code=0;Out=(Json $stored);Err=''}
$goodUncertain=@{CaptureFailed=$false;CaptureFault='none';Termination='exited';Code=6;Out=(Json $uncertain);Err=(Json $ticket)}
$secret='DO_NOT_LEAK_C:\private\sentinel'
# Exact production callsites under test; inject only process capture.
function Invoke-Preview([string]$file,[string[]]$argList){
 if($argList[0] -ceq '--run-synthetic-pair'){
   $script:runs++
   if($script:injectRunException){throw $secret}
   return $script:injectedRun
 }
 if($argList[0] -ceq '--inspect-synthetic-pair'){
   $script:inspects++
   if($argList.Count -ne 3 -or $argList[1] -cne $base -or $argList[2] -cne $ws){throw 'Wrong inspect arguments'}
   if($script:injectInspectException){throw $secret}
   return $script:injectedInspect
 }
 throw 'Unexpected process command'
}
function Try-Run($inputCapture,$inspectionCapture,[bool]$runException=$false,[bool]$inspectException=$false){
 $script:injectedRun=$inputCapture;$script:injectedInspect=$inspectionCapture
 $script:injectRunException=$runException;$script:injectInspectException=$inspectException
 $script:runs=0;$script:inspects=0
 $script:failure=$null;$script:returned=$false
 $messages=@(& {
   try {$null=Read-Run 'fixed-preview.exe' '--run-synthetic-pair';$script:returned=$true}
   catch {$script:failure=$_.Exception.Message}
 } 6>&1)
 $log=($messages|ForEach-Object{[string]$_}) -join "`n"
 if ($script:returned -or !$script:failure -or $script:runs -ne 1 -or $script:inspects -gt 1 -or
     ($log+$script:failure).Contains($secret) -or $log -cmatch '(?m)^PASS S1') {throw 'Failure escaped, retried, leaked, or passed'}
 [pscustomobject]@{Log=$log;Failure=$script:failure;Inspects=$script:inspects}
}
function Check-Failed($got,[int]$code,[int]$calls,[string]$contains) {
 Check ($got.Failure.EndsWith("(exit=$code)") -and $got.Log.Contains("native exit=$code") -and $got.Inspects -eq $calls -and $got.Log.Contains($contains)) "exit $code / inspect $calls / $contains"
}
Check-Failed (Try-Run @{CaptureFailed=$false;CaptureFault='none';Termination='exited';Code=3;Out=(Json $pre);Err=''} $goodInspect) 3 0 'step=WorkspaceCreate fault=store_unsafe_acl'
Check-Failed (Try-Run @{CaptureFailed=$false;CaptureFault='none';Termination='exited';Code=4;Out=(Json $pin);Err=''} $goodInspect) 4 0 'member=fixture'
Check-Failed (Try-Run @{CaptureFailed=$false;CaptureFault='none';Termination='exited';Code=4;Out=$secret;Err=$secret} $goodInspect) 4 0 'unvalidated digest'
Check-Failed (Try-Run @{CaptureFailed=$false;CaptureFault='none';Termination='exited';Code=3;Out=$secret;Err=$secret} $goodInspect) 3 0 'unvalidated refusal'
$got=Try-Run $goodUncertain $goodInspect
Check-Failed $got 6 1 "inspection_ticket base_id=$base workspace_id=$ws"
Check ($got.Log.Contains("recovered job=1 dispatch=$dispatch phase=unknown reason=timed_out") -and $got.Log.Contains('dispatch_count=1 held_slots=1')) 'bounded typed recovery summary'
$got=Try-Run $goodUncertain @{CaptureFailed=$false;CaptureFault='none';Termination='exited';Code=5;Out=(Json @{version=1;mode='synthetic';action='inspect_failed';reason='checked_inspection_unavailable';spawned_now=$false;step='SessionRecover';fault='ledger_storage'});Err=''}
Check-Failed $got 6 1 'single recovery attempt failed'
Check ($got.Log.Contains('inspect exit=5') -and $got.Log.Contains('step=SessionRecover fault=ledger_storage')) 'actual inspect failure retained'
Check-Failed (Try-Run $goodUncertain $goodInspect $false $true) 6 1 'single recovery attempt failed'
$alt=$goodUncertain.Clone();$alt.Err=$secret
Check-Failed (Try-Run $alt $goodInspect) 6 0 'unvalidated uncertainty or ticket'
$alt=$goodUncertain.Clone();$x=Copy-Row $ticket;$x.workspace_id='e'*32;$alt.Err=Json $x
Check-Failed (Try-Run $alt $goodInspect) 6 0 'no inspection'
$alt=$goodUncertain.Clone();$alt.Err=(Json $ticket)+"`n"+(Json $ticket)
Check-Failed (Try-Run $alt $goodInspect) 6 0 'no inspection'
$alt=$goodUncertain.Clone();$alt.Err='';$alt.Out=$secret
Check-Failed (Try-Run $alt $goodInspect) 6 0 'no inspection'
foreach($field in @('version','mode','action','stage','reason','base_id','workspace_id','next','step','fault')){
 $x=Copy-Row $uncertain;$orig=$x.$field;$x.$field=@($orig)
 $alt=$goodUncertain.Clone();$alt.Out=Json $x
 Check-Failed (Try-Run $alt $goodInspect) 6 0 'no inspection'
}
foreach($field in @('version','mode','action','base_id','workspace_id')){
 $x=Copy-Row $ticket;$orig=$x.$field;$x.$field=@($orig)
 $alt=$goodUncertain.Clone();$alt.Err=Json $x
 Check-Failed (Try-Run $alt $goodInspect) 6 0 'no inspection'
}
foreach($field in @('version','mode','action','stage','reason','member')){
 $x=Copy-Row $pin;$orig=$x.$field;$x.$field=@($orig,$orig)
 $cap=@{CaptureFailed=$false;CaptureFault='none';Termination='exited';Code=4;Out=(Json $x);Err=''}
 Check (!(Test-DigestMismatch $cap 'fixture')) "digest wrong scalar $field"
}
foreach($field in @('version','mode','action','stage','reason','step','fault')){
 $x=Copy-Row $pre;$orig=$x.$field;$x.$field=@($orig)
 Check-Failed (Try-Run @{CaptureFailed=$false;CaptureFault='none';Termination='exited';Code=3;Out=(Json $x);Err=''} $goodInspect) 3 0 'unvalidated refusal'
}
$x=Copy-Row $uncertain;$x.fault=$secret;$alt=$goodUncertain.Clone();$alt.Out=Json $x
Check-Failed (Try-Run $alt $goodInspect) 6 0 'no inspection'
$x=Copy-Row $stored;$x.base_id='e'*32
Check-Failed (Try-Run $goodUncertain @{CaptureFailed=$false;CaptureFault='none';Termination='exited';Code=0;Out=(Json $x);Err=''}) 6 1 'single recovery attempt failed'
$x=Copy-Row $stored;$x.view.runs[0].phase.reason=@('timed_out')
Check-Failed (Try-Run $goodUncertain @{CaptureFailed=$false;CaptureFault='none';Termination='exited';Code=0;Out=(Json $x);Err=''}) 6 1 'single recovery attempt failed'
Check-Failed (Try-Run @{CaptureFailed=$false;CaptureFault='none';Termination='exited';Code=199;Out=$secret;Err=$secret} $goodInspect) 199 0 'unclassified child exit'
$got=Try-Run $goodUncertain $goodInspect $true
Check ($got.Failure -ceq 'Native synthetic invocation failed (exit unavailable)' -and $got.Inspects -eq 0) 'native exception redacted'
foreach($value in @('6',@(6,6))){
 $alt=$goodUncertain.Clone();$alt.Code=$value;$got=Try-Run $alt $goodInspect
 Check ($got.Failure -ceq 'Native synthetic capture malformed' -and $got.Inspects -eq 0) 'code not an integer scalar'
}
$alt=$goodUncertain.Clone();$alt.CaptureFailed=$true;$alt.CaptureFault='stdout_io';$alt.Out='';$alt.Err=''
$got=Try-Run $alt $goodInspect
Check ($got.Failure -ceq 'Native synthetic capture failed: stdout_io termination=exited (exit=6)' -and $got.Inspects -eq 0) 'incomplete capture retains code and rejects ticket'
$got=Try-Run $goodUncertain @{CaptureFailed=$true;CaptureFault='stdout_io';Termination='exited';Code=5;Out='';Err=''}
Check-Failed $got 6 1 'inspect capture failed exit=5'
Check (!(Test-DigestMismatch @{CaptureFailed=$true;CaptureFault='stdout_io';Termination='exited';Code=4;Out='';Err=''} 'fixture')) 'digest cannot use incomplete capture'
Write-Output "Portable S1 failure diagnostics: $count passed (injected captures only)"

# Run only on a disposable native Windows worker, from the repository root.
# No installation, credential or provider is involved. Pin each compilation
# step separately so the parent cannot accidentally enroll a freshly relinked binary.
# Requires preinstalled native Rust 1.101.0 and its locked dependencies.
# The restricted LocalAppData QA roots contain only the known fixture and
# journal. Do not sweep/delete existing roots or normal application profiles.
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
. (Join-Path $PSScriptRoot 'smoke-evidence.ps1')
. (Join-Path $PSScriptRoot 'preview-capture.ps1')
$arch='x86_64-pc-windows-msvc'
$tool='+1.101.0'
if ((& rustc $tool -vV) -notcontains "host: $arch") {throw 'Native x64 MSVC required'}
if ($env:RUNNER_ENVIRONMENT -ceq 'github-hosted') {
  # Descendant created by the exact test-only driver must still satisfy the
  # owner policy. This is read-only; the native storage API checks it again.
  $identity=[Security.Principal.WindowsIdentity]::GetCurrent()
  $threadIdentity=[Security.Principal.WindowsIdentity]::GetCurrent($true)
  try {
    if ($null -ne $threadIdentity -or $null -eq $identity.Owner -or !$identity.Owner.Equals($identity.User)) {throw 'Hosted native script owner context refused'}
  } finally {
    $identity.Dispose()
    if ($null -ne $threadIdentity) {$threadIdentity.Dispose()}
  }
  Write-Host 'PASS S1 hosted native script owner context'
}

$base='rust-agent-runtime/crates'
$m="$base/windows-preview-run/Cargo.toml"
$c="$base/connector/Cargo.toml"
$a="$base/windows-supervisor/Cargo.toml"
$private="$base/windows-private-store/Cargo.toml"
$target=Join-Path ([IO.Path]::GetTempPath()) ("awb-pair-check-"+[guid]::NewGuid().ToString('N'))
$bundle=Join-Path $target 'bundle'
[IO.Directory]::CreateDirectory($bundle) | Out-Null
$previousTarget=$env:CARGO_TARGET_DIR
$previousFixture=$env:AWB_FIXED_MOCK_AGENT_SHA256
$previousSupervisor=$env:AWB_FIXED_WIN_SUPERVISOR_SHA256
function Build-Target($manifest,$name,$where,$features) {
  $env:CARGO_TARGET_DIR=Join-Path $target $where
  if($features){& cargo $tool build --locked --offline --target $arch --manifest-path $manifest --features $features --bin $name}
  else{& cargo $tool build --locked --offline --target $arch --manifest-path $manifest --bin $name}
  if($LASTEXITCODE -ne 0){throw "Build failed: $name"}
}
function Built($name){ Join-Path $env:CARGO_TARGET_DIR "$arch/debug/$name.exe" }
function Digest($p){(Get-FileHash -LiteralPath $p -Algorithm SHA256).Hash.ToLowerInvariant()}
# The failure branch never returns a successful result, including when
# diagnostic inspection succeeds. Only a matched, validated exit-6 ticket
# can cause exactly one fresh inspection; no run command is retried.
function Stop-UnexpectedNative([string]$file,$cap,[bool]$allowInspect=$false) {
  if (!(Test-CaptureEnvelope $cap)) {throw 'Native synthetic capture malformed'}
  if ($cap.CaptureFailed) {
    $exit=if ($null -eq $cap.Code) {'unavailable'} else {[string]$cap.Code}
    throw "Native synthetic capture failed: $($cap.CaptureFault) termination=$($cap.Termination) (exit=$exit)"
  }
  Write-Host "DIAGNOSTIC S1 native exit=$($cap.Code)"
  if ($cap.Code -eq 3) {
    try {
      $r=Read-PreflightRefusal $cap
      Write-Host "DIAGNOSTIC S1 stage=$($r.stage) reason=$($r.reason) step=$($r.step) fault=$($r.fault)"
    } catch {Write-Host 'DIAGNOSTIC S1 unvalidated refusal record'}
  } elseif ($cap.Code -eq 4) {
    if (Test-DigestMismatch $cap 'fixture') {Write-Host 'DIAGNOSTIC S1 stage=preflight_digest reason=digest_mismatch member=fixture'}
    elseif (Test-DigestMismatch $cap 'supervisor') {Write-Host 'DIAGNOSTIC S1 stage=preflight_digest reason=digest_mismatch member=supervisor'}
    else {Write-Host 'DIAGNOSTIC S1 unvalidated digest record'}
  } elseif ($cap.Code -eq 6) {
    $ticket=$null
    try {$ticket=Read-Uncertainty $cap} catch {Write-Host 'DIAGNOSTIC S1 unvalidated uncertainty or ticket; no inspection'}
    if ($null -ne $ticket -and $allowInspect) {
      Write-Host "DIAGNOSTIC S1 stage=$($ticket.stage) reason=$($ticket.reason) step=$($ticket.step) fault=$($ticket.fault)"
      Write-Host "DIAGNOSTIC S1 inspection_ticket base_id=$($ticket.base_id) workspace_id=$($ticket.workspace_id)"
      try {
        $recovered=Read-Inspect $file $ticket
        Write-InspectionSummary $recovered $ticket
      } catch {Write-Host 'DIAGNOSTIC S1 single recovery attempt failed; no retry'}
    } elseif ($null -ne $ticket) {Write-Host 'DIAGNOSTIC S1 unexpected uncertainty in negative control; no inspection'}
  } else {Write-Host 'DIAGNOSTIC S1 unclassified child exit; no inspection'}
  throw "Native synthetic run did not succeed (exit=$($cap.Code))"
}
function Read-Run([string]$file,[string]$op) {
  try {$cap=Invoke-Preview $file @($op)} catch {throw 'Native synthetic invocation failed (exit unavailable)'}
  if (!(Test-CompleteCapture $cap) -or $cap.Code -ne 0) {Stop-UnexpectedNative $file $cap $true}
  $r=Read-Record $cap.Out
  $valid=switch -CaseSensitive ($op) {
    '--run-synthetic-pair' {Test-PairEvidence $r 'pass'}
    '--run-synthetic-review-rejection' {Test-PairEvidence $r 'fail'}
    '--run-synthetic-malformed' {Test-MalformedEvidence $r}
    default {$false}
  }
  if ($valid -isnot [bool] -or !$valid) {throw 'Invalid checked native success'}
  $null=Read-Ticket $cap.Err $r
  return $r
}
function Read-Inspect([string]$file,$ticket) {
  if (!(Test-OpaqueId $ticket.base_id) -or !(Test-OpaqueId $ticket.workspace_id)) {throw 'Invalid checked inspection locators'}
  try {$c=Invoke-Preview $file @('--inspect-synthetic-pair',$ticket.base_id,$ticket.workspace_id)}
  catch {throw 'Checked inspection invocation failed (exit unavailable)'}
  if (!(Test-CaptureEnvelope $c)) {throw 'Checked inspection capture malformed'}
  if ($c.CaptureFailed) {
    $exit=if ($null -eq $c.Code) {'unavailable'} else {[string]$c.Code}
    Write-Host "DIAGNOSTIC S1 inspect capture failed exit=$exit fault=$($c.CaptureFault) termination=$($c.Termination)"
    throw 'Inspection capture failed'
  }
  if ($c.Code -ne 0 -or $c.Err.Length -ne 0) {
    Write-Host "DIAGNOSTIC S1 inspect exit=$($c.Code)"
    if ($c.Code -eq 5) {
      try {
        $r=Read-InspectionFailure $c
        Write-Host "DIAGNOSTIC S1 inspect reason=$($r.reason) step=$($r.step) fault=$($r.fault)"
      } catch {Write-Host 'DIAGNOSTIC S1 unvalidated inspection refusal'}
    }
    throw 'Inspection failed or emitted a dispatch ticket'
  }
  return (Read-InspectIdentity (Read-Record $c.Out) $ticket)
}
function Assert-Unsupported([string]$file,[string[]]$argList,[string]$kind) {
  $cap=Invoke-Preview $file $argList
  if (!(Test-Unsupported $cap $kind)) {Stop-UnexpectedNative $file $cap}
}

try {
  & (Join-Path $PSScriptRoot 'test-smoke-evidence.ps1')
  & (Join-Path $PSScriptRoot 'test-failure-diagnostics.ps1')
  & (Join-Path $PSScriptRoot 'test-preview-capture.ps1')
  & (Join-Path $PSScriptRoot 'test-strict-evidence.ps1')
  $env:AWB_FIXED_MOCK_AGENT_SHA256=$null; $env:AWB_FIXED_WIN_SUPERVISOR_SHA256=$null
  foreach($manifest in @($m,$a,$c,$private)){& cargo $tool fetch --locked --manifest-path $manifest --target $arch; if($LASTEXITCODE){throw 'Dependency fetch failed'}}
  # Test-only diagnostics under the checked child owner, separate random
  # empty private base. This never replaces the real enrolled pair gate.
  if ($env:RUNNER_ENVIRONMENT -ceq 'github-hosted') {
    $env:CARGO_TARGET_DIR=Join-Path $target 'base-probe'
    & cargo $tool test --locked --offline --target $arch --manifest-path $private --features windows-private-store --lib -- --ignored --exact win::hosted_base_acl_probe --test-threads=1 --nocapture --color never
    if($LASTEXITCODE){throw 'Hosted base ACL stage probe failed'}
  }
  Build-Target $m 'awb-win-preview-run' 'default' $null
  Assert-Unsupported (Built 'awb-win-preview-run') @('--run-synthetic-pair') 'off'
  Build-Target $c 'awb-mock-agent' 'fixture' $null
  Copy-Item -LiteralPath (Built 'awb-mock-agent') -Destination $bundle
  $env:AWB_FIXED_MOCK_AGENT_SHA256=Digest (Join-Path $bundle 'awb-mock-agent.exe')
  Build-Target $a 'awb-win-synthetic-supervisor' 'helper' 'windows-supervisor'
  Copy-Item -LiteralPath (Built 'awb-win-synthetic-supervisor') -Destination $bundle
  $env:AWB_FIXED_WIN_SUPERVISOR_SHA256=Digest (Join-Path $bundle 'awb-win-synthetic-supervisor.exe')
  Build-Target $m 'awb-win-preview-run' 'parent' 'windows-pair-preview'
  Copy-Item -LiteralPath (Built 'awb-win-preview-run') -Destination $bundle
  $exe=Join-Path $bundle 'awb-win-preview-run.exe'
  & cargo $tool clippy --locked --offline --target $arch --manifest-path $m --all-targets --all-features -- -D warnings
  if($LASTEXITCODE){throw 'Strict native clippy failed'}
  & cargo $tool test --locked --offline --target $arch --manifest-path $m --all-targets --all-features
  if($LASTEXITCODE){throw 'Native parser unit tests failed'}
  Assert-Unsupported $exe @() 'command'
  Assert-Unsupported $exe @('--inspect-synthetic-pair','..','../..') 'command'
  Assert-Unsupported $exe @('--run-synthetic-checkpoint-refusal') 'command'
  foreach($item in @(@('--run-synthetic-pair','pass'),@('--run-synthetic-review-rejection','fail'))){
    $r=Read-Run $exe $item[0]
    $stored=Read-Inspect $exe $r
    if (!(Test-SameView $stored.view $r.view)){throw 'A fresh process did not recover the exact recorded pair'}
    if($item[1] -ceq 'pass'){Write-Host 'PASS S1 native positive pair and same-dispatch inspect'}
    else{Write-Host 'PASS S1 native negative verdict and same-dispatch inspect'}
  }
  $bad=Read-Run $exe '--run-synthetic-malformed'
  if (!(Test-MalformedEvidence $bad)) {throw 'The event parser did not reject actual malformed JSON with the required durable reason'}
  $check=Read-Inspect $exe $bad
  if (!(Test-MalformedState $check.view $bad.worker_dispatch_id) -or !(Test-SameView $bad.view $check.view)) {
    throw 'Changed dispatch identity, reason, held slot, or view after restart'
  }
  # Substitution controls: neither a spawned worker that timed out nor a
  # generic protocol rejection without parser provenance qualifies.
  $copy=$bad|ConvertTo-Json -Depth 20|ConvertFrom-Json -Depth 20
  $copy.view.runs[0].phase.reason='timed_out'
  if(Test-MalformedEvidence $copy){throw 'Timeout incorrectly satisfied parser gate'}
  $copy.view.runs[0].phase.reason='protocol_violation'; $copy.parser_rejection='transport_protocol'
  if(Test-MalformedEvidence $copy){throw 'Non-parser refusal incorrectly satisfied parser gate'}
  Write-Host 'PASS S1 native parser rejection and held-slot inspect'

  $wrong=Join-Path $target 'wrong-install';[IO.Directory]::CreateDirectory($wrong)|Out-Null
  Copy-Item -LiteralPath $exe -Destination $wrong
  Copy-Item -LiteralPath (Join-Path $bundle 'awb-win-synthetic-supervisor.exe') -Destination $wrong
  $wrongExe=Join-Path $wrong 'awb-win-preview-run.exe'; $wrongFixture=Join-Path $wrong 'awb-mock-agent.exe'
  # Missing file and an empty (unhashable) file are actual preflight errors,
  # but neither may produce the digest-comparison marker or an inspect ticket.
  foreach($control in @('missing','empty')){
    if ($control -ceq 'empty'){[IO.File]::WriteAllBytes($wrongFixture,[byte[]]@())}
    $res=Invoke-Preview $wrongExe @('--run-synthetic-pair')
    if (!(Test-FixtureRefusal $res $control)) {Stop-UnexpectedNative $wrongExe $res}
  }
  [IO.File]::WriteAllText($wrongFixture,'benign mismatched bytes')
  $mismatch=Invoke-Preview $wrongExe @('--run-synthetic-pair')
  if (!(Test-DigestMismatch $mismatch 'fixture') -or (Test-DigestMismatch $mismatch 'supervisor')) {Stop-UnexpectedNative $wrongExe $mismatch}
  if((Digest (Join-Path $bundle 'awb-mock-agent.exe')) -cne $env:AWB_FIXED_MOCK_AGENT_SHA256 -or
     (Digest (Join-Path $bundle 'awb-win-synthetic-supervisor.exe')) -cne $env:AWB_FIXED_WIN_SUPERVISOR_SHA256) {throw 'Enrolled executable changed'}
  Write-Host 'PASS S1 native digest mismatch and unrelated-refusal controls'

  # A separate opt-in fixture build can reject only the final checked
  # AfterCheckpoint guard, after real synthetic worker + reviewer commits.
  $fault=Join-Path $target 'checkpoint-control'; [IO.Directory]::CreateDirectory($fault)|Out-Null
  foreach($name in @('awb-mock-agent.exe','awb-win-synthetic-supervisor.exe')){Copy-Item -LiteralPath (Join-Path $bundle $name) -Destination $fault}
  Build-Target $m 'awb-win-preview-run' 'parent' 'checkpoint-refusal-fixture'
  Copy-Item -LiteralPath (Built 'awb-win-preview-run') -Destination $fault
  $capture=Invoke-Preview (Join-Path $fault 'awb-win-preview-run.exe') @('--run-synthetic-checkpoint-refusal')
  try {$ticket=Read-CheckpointUncertainty $capture} catch {Stop-UnexpectedNative $exe $capture}
  # Use the ordinary build, not the fault-enabled executable, with only the
  # two pre-dispatch locators. Inspect twice; neither may dispatch or retry.
  $one=Read-Inspect $exe $ticket; $two=Read-Inspect $exe $ticket
  if (!(Test-CompletedPair $one.view) -or !(Test-CompletedPair $two.view) -or !(Test-SameView $one.view $two.view)) {throw 'Checkpoint recovery changed or redispatched an existing run'}
  Write-Host 'PASS S1 native checkpoint refusal and no-redispatch inspect'
} finally {
  $env:CARGO_TARGET_DIR=$previousTarget
  $env:AWB_FIXED_MOCK_AGENT_SHA256=$previousFixture
  $env:AWB_FIXED_WIN_SUPERVISOR_SHA256=$previousSupervisor
}

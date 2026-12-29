# Run only on a disposable native Windows worker, from the repository root.
# No installation, credential or provider is involved. Pin each compilation
# step separately so the parent cannot accidentally enroll a freshly relinked binary.
# Requires preinstalled native Rust 1.101.0 and its locked dependencies.
# The restricted LocalAppData QA roots contain only the known fixture and
# journal. Do not sweep/delete existing roots or normal application profiles.
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
. (Join-Path $PSScriptRoot 'smoke-evidence.ps1')
$arch='x86_64-pc-windows-msvc'
$tool='+1.101.0'
if ((& rustc $tool -vV) -notcontains "host: $arch") {throw 'Native x64 MSVC required'}
$base='rust-agent-runtime/crates'
$m="$base/windows-preview-run/Cargo.toml"
$c="$base/connector/Cargo.toml"
$a="$base/windows-supervisor/Cargo.toml"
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
# Keep diagnostic tickets separate from results. No underlying local path is
# printed even on failure. Reads/whole-process waits are explicitly bounded.
function Invoke-Preview([string]$file,[string[]]$argList) {
  $start=[Diagnostics.ProcessStartInfo]::new()
  $start.FileName=$file; $start.UseShellExecute=$false
  $start.RedirectStandardOutput=$true; $start.RedirectStandardError=$true
  foreach($item in $argList){$start.ArgumentList.Add($item)}
  $proc=[Diagnostics.Process]::Start($start)
  try {
    $out=$proc.StandardOutput.ReadToEndAsync(); $err=$proc.StandardError.ReadToEndAsync()
    if(!$proc.WaitForExit(60000)){$proc.Kill($true);throw 'Native preview did not return'}
    if(!$out.Wait(5000) -or !$err.Wait(5000)){throw 'Native preview pipes did not finish'}
    [pscustomobject]@{Code=$proc.ExitCode;Out=$out.Result;Err=$err.Result}
  } finally {$proc.Dispose()}
}
function Read-Run([string]$file,[string]$op) {
  $cap=Invoke-Preview $file @($op)
  if ($cap.Code -ne 0) {throw 'Native synthetic run did not succeed'}
  $r=Read-Record $cap.Out
  $null=Read-Ticket $cap.Err $r
  return $r
}
function Read-Inspect([string]$file,$ticket) {
  $c=Invoke-Preview $file @('--inspect-synthetic-pair',$ticket.base_id,$ticket.workspace_id)
  if ($c.Code -ne 0 -or $c.Err.Length -ne 0) {throw 'Inspection failed or emitted a dispatch ticket'}
  $r=Read-Record $c.Out
  if ($r.action -cne 'inspect' -or $r.spawned_now -isnot [bool] -or $r.spawned_now -or
      $r.base_id -cne $ticket.base_id -or $r.workspace_id -cne $ticket.workspace_id) {throw 'Wrong recovery identity or fresh launch'}
  return $r
}
function Assert-Unsupported([string]$file,[string[]]$argList) {
  $cap=Invoke-Preview $file $argList
  if ($cap.Code -ne 2 -or $cap.Out.Length -ne 0 -or !$cap.Err.StartsWith('unsupported:')) {throw 'Expected unsupported before dispatch'}
}
try {
  & (Join-Path $PSScriptRoot 'test-smoke-evidence.ps1')
  $env:AWB_FIXED_MOCK_AGENT_SHA256=$null; $env:AWB_FIXED_WIN_SUPERVISOR_SHA256=$null
  foreach($manifest in @($m,$a,$c)){& cargo $tool fetch --locked --manifest-path $manifest --target $arch; if($LASTEXITCODE){throw 'Dependency fetch failed'}}
  Build-Target $m 'awb-win-preview-run' 'default' $null
  Assert-Unsupported (Built 'awb-win-preview-run') @('--run-synthetic-pair')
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
  Assert-Unsupported $exe @()
  Assert-Unsupported $exe @('--inspect-synthetic-pair','..','../..')
  Assert-Unsupported $exe @('--run-synthetic-checkpoint-refusal')
  foreach($item in @(@('--run-synthetic-pair','pass'),@('--run-synthetic-review-rejection','fail'))){
    $r=Read-Run $exe $item[0]
    if ($r.action -cne 'pair' -or !$r.worker_spawn_observed -or !$r.reviewer_spawn_observed -or
        !$r.worker_root_exit_observed -or !$r.reviewer_root_exit_observed -or !(Test-CompletedPair $r.view) -or
        $r.review_verdict.verdict -cne $item[1]) {throw 'Actual two-role synthetic evidence missing'}
    $w=$r.view.runs|Where-Object job_id -eq 1; $v=$r.view.runs|Where-Object job_id -eq 2
    if ($r.worker_dispatch_id -cne $w.dispatch_id -or $r.reviewer_dispatch_id -cne $v.dispatch_id -or
        $r.review_verdict.producer.dispatch_id -cne $w.dispatch_id -or
        $r.worker_artifact_sha256 -cnotmatch '\A[0-9a-f]{64}\z' -or $r.worker_artifact_sha256 -cne $r.review_verdict.reviewed_sha256) {throw 'Two role identity/handoff not proved'}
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
    $refusal=Read-Record $res.Out
    if ($res.Code -ne 3 -or $res.Err.Length -ne 0 -or $refusal.action -cne 'refused' -or $refusal.stage -cne 'pre_dispatch' -or
        $refusal.reason -cne 'preflight_refused' -or (Test-DigestMismatch $res 'fixture')) {throw 'Operational failure substituted for digest mismatch'}
  }
  [IO.File]::WriteAllText($wrongFixture,'benign mismatched bytes')
  $mismatch=Invoke-Preview $wrongExe @('--run-synthetic-pair')
  if (!(Test-DigestMismatch $mismatch 'fixture') -or (Test-DigestMismatch $mismatch 'supervisor')) {throw 'Wrong fixture digest was not rejected at the comparison itself'}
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
  $ticket=Read-CheckpointUncertainty $capture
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

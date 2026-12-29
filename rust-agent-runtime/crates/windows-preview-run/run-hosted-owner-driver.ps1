# Hosted-only outer test supervisor. Logs are fixed QA build/test evidence,
# never real agent output. The underlying preview's 64KiB capture is unchanged.
$ErrorActionPreference='Stop'
$PSNativeCommandUseErrorActionPreference=$true
if ($env:RUNNER_ENVIRONMENT -cne 'github-hosted' -or $env:RUNNER_OS -cne 'Windows') {throw 'Hosted Windows QA driver required'}
. (Join-Path $PSScriptRoot 'hosted-owner-evidence.ps1')
& (Join-Path $PSScriptRoot 'test-hosted-owner-evidence.ps1')
$dir=Join-Path $env:RUNNER_TEMP 'awb-s1-native-evidence'
if (!(Test-Path -LiteralPath $dir -PathType Container)) {throw 'Missing fresh hosted evidence directory'}
$target=Join-Path $env:RUNNER_TEMP ('awb-s1-owner-driver-'+[guid]::NewGuid().ToString('N'))
$manifest='rust-agent-runtime/crates/windows-preview-run/Cargo.toml'
$prev=$env:CARGO_TARGET_DIR
$proc=$null;$started=$false
try {
  $env:CARGO_TARGET_DIR=$target
  $env:AWB_S1_HOSTED_OWNER_CHILD=$null
  $env:AWB_WINDOWS_PRIVATE_STORE_TEST_PARENT_TOKEN_ID=$null
  & cargo +1.101.0 fetch --locked --target x86_64-pc-windows-msvc --manifest-path $manifest
  if ($LASTEXITCODE) {throw 'Hosted driver dependency fetch failed'}
  # Cargo exits before the self driver can invoke the fixed native script,
  # which builds its own independent targets. No cargo self-lock/reentry.
  & cargo +1.101.0 test --locked --offline --target x86_64-pc-windows-msvc --manifest-path $manifest --features windows-pair-preview --test hosted_owner_driver --no-run
  if ($LASTEXITCODE) {throw 'Hosted driver compilation failed'}
  $bin=Join-Path $target 'x86_64-pc-windows-msvc/debug/deps'
  $candidates=@(Get-ChildItem -LiteralPath $bin -File -Filter 'hosted_owner_driver-*.exe')
  if ($candidates.Count -ne 1 -or $candidates[0].Name -cnotmatch '\Ahosted_owner_driver-[0-9a-f]+\.exe\z') {throw 'Expected one exact newly-built hosted driver'}
  $stdout=Join-Path $dir 'owner-driver-stdout.log'; $stderr=Join-Path $dir 'owner-driver-stderr.log'
  if ((Test-Path -LiteralPath $stdout) -or (Test-Path -LiteralPath $stderr)) {throw 'Expected fresh owner driver logs'}
  # Independent, bounded hosted-only test process-tree lifetime. Fixed argv,
  # no caller path/command. File logs are only trusted QA compiler/test logs;
  # actual preview captures retain their stricter independent byte ceilings.
  $clock=[Diagnostics.Stopwatch]::StartNew()
  $proc=Start-Process -FilePath $candidates[0].FullName -ArgumentList @('--ignored','--exact','actual_hosted_owner_driver','--nocapture','--test-threads=1') -WindowStyle Hidden -RedirectStandardOutput $stdout -RedirectStandardError $stderr -PassThru
  $started=$true
  $limit=8388608
  while (!$proc.HasExited) {
    Assert-HostedDriverDeadline $clock.ElapsedMilliseconds
    if ((Get-Item -LiteralPath $stdout).Length -gt $limit -or (Get-Item -LiteralPath $stderr).Length -gt $limit) {throw 'Hosted owner driver log limit'}
    [Threading.Thread]::Sleep(200)
  }
  # Observation after the last polling sleep must itself be before the cutoff.
  Assert-HostedDriverDeadline $clock.ElapsedMilliseconds
  $code=$proc.ExitCode
  if ((Get-Item -LiteralPath $stdout).Length -gt $limit -or (Get-Item -LiteralPath $stderr).Length -gt $limit) {throw 'Hosted owner driver log limit'}
  # Preserve separately archived logs and exact intact whole-line evidence.
  Get-Content -LiteralPath $stdout
  Get-Content -LiteralPath $stderr
  if ($code -ne 0) {throw "Hosted owner driver failed (exit=$code)"}
} finally {
  if ($started) {
    try {
      if (!$proc.HasExited) {
        try {$proc.Kill($true)} catch {}
        if (!$proc.WaitForExit(5000) -and !$proc.HasExited) {Write-Host 'DIAGNOSTIC S1 hosted driver root cleanup unconfirmed'}
      }
    } finally {$proc.Dispose()}
  }
  $env:CARGO_TARGET_DIR=$prev
  # No sweep of existing or unverified directories; hosted runner disposal
  # is the final containment boundary if tree cleanup cannot be observed.
}

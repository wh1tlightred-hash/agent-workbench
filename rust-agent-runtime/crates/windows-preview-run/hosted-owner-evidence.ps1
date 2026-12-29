# Pure hosted gate predicates; no process, storage, token or account access.
function Test-HostedOwnerEvidence([string]$native) {
  $roles=@{}
  foreach ($role in @('negative','positive')) {
    $pattern='(?m)^DIAGNOSTIC S1 hosted owner case='+$role+' original_owner_matches=(true|false) thread_token=false\r?$'
    $observations=[regex]::Matches($native,$pattern)
    if ($observations.Count -ne 1) {return $false}
    $roles[$role]=$observations[0].Groups[1].Value -ceq 'true'
  }
  # Positive normalization can prove its own genuine denial, but never
  # substitute for the separate negative child that independently denied.
  if ([regex]::Matches($native,'(?m)^AWB_NATIVE_OWNER_MISMATCH_UNAVAILABLE[^\r\n]*\r?$').Count -ne 0) {return $false}
  if ([regex]::Matches($native,'(?m)^PASS S1 hosted genuine owner denial role=negative\r?$').Count -ne 1) {return $false}
  $positiveCount=if ($roles.positive) {0} else {1}
  if ([regex]::Matches($native,'(?m)^PASS S1 hosted genuine owner denial role=positive\r?$').Count -ne $positiveCount) {return $false}
  if ([regex]::Matches($native,'(?m)^AWB_NATIVE_OWNER_MISMATCH_DENIED\r?$').Count -ne (1+$positiveCount)) {return $false}
  return $true
}
function Test-HostedTestResults([string]$native) {
  # Pinned libtest complete timing suffix, not merely a result prefix.
  $pattern='(?m)^test result: ok\. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in [0-9]+\.[0-9]{2}s\r?$'
  [regex]::Matches($native,$pattern).Count -eq 4
}
function Assert-HostedDriverDeadline([long]$elapsedMs) {
  if ($elapsedMs -lt 0 -or $elapsedMs -ge 1320000) {throw 'Hosted owner driver deadline'}
}

# Exact pure predicates + injected polling observation. No process launches,
# token operations or real hosted acceptance.
$ErrorActionPreference='Stop'
. (Join-Path $PSScriptRoot 'hosted-owner-evidence.ps1')
$count=0
function Require($ok,[string]$name) {
  if ($ok -isnot [bool] -or !$ok) {throw "Hosted evidence control: $name"}; $script:count++
}
function Lines([string[]]$rows) {$rows -join [char]10}
$neg='PASS S1 hosted genuine owner denial role=negative'
$pos='PASS S1 hosted genuine owner denial role=positive'
$raw='AWB_NATIVE_OWNER_MISMATCH_DENIED'
$unavailable='AWB_NATIVE_OWNER_MISMATCH_UNAVAILABLE: controlled observation'
$n='DIAGNOSTIC S1 hosted owner case=negative original_owner_matches=true thread_token=false'
$p='DIAGNOSTIC S1 hosted owner case=positive original_owner_matches=false thread_token=false'
$matching=$p.Replace('matches=false','matches=true')
$both=Lines @($n,$p,$neg,$pos,$raw,$raw)
$one=Lines @($n,$matching,$neg,$raw)
Require (Test-HostedOwnerEvidence $both) 'separate negative and original positive genuine denials'
Require (Test-HostedOwnerEvidence $one) 'matching positive leaves only negative denial'
Require (Test-HostedOwnerEvidence ($both.Replace([string][char]10,([string][char]13+[char]10)))) 'CRLF owner evidence'
Require (!(Test-HostedOwnerEvidence (Lines @($n,$p,$unavailable,$pos,$raw)))) 'mixed unavailable negative and genuine positive must not substitute'
Require (!(Test-HostedOwnerEvidence (Lines @($n,$p,$pos,$raw,$raw)))) 'missing independent role'
Require (!(Test-HostedOwnerEvidence ($both+[char]10+$neg))) 'duplicate role'
Require (!(Test-HostedOwnerEvidence ($one+[char]10+$pos))) 'matching positive may not claim alternate denial'
Require (!(Test-HostedOwnerEvidence (Lines @($n,$p,$neg,$raw,$raw)))) 'original positive mismatch needs its own denial'
Require (!(Test-HostedOwnerEvidence ($both+[char]10+$raw))) 'extra global denial is inconsistent'
Require (!(Test-HostedOwnerEvidence ($both+[char]10+$n))) 'duplicate original observation'
Require (!(Test-HostedOwnerEvidence ($both+[char]10+$unavailable))) 'all unavailable records fail closed'
Require (!(Test-HostedOwnerEvidence ($both.Replace('role=negative','role=Negative')))) 'role spelling exact'
$line='test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s'
$valid=Lines @($line,$line.Replace('0.00s','12.34s'),$line.Replace('0.00s','1.20s'),$line)
Require (Test-HostedTestResults $valid) 'four complete lines with variable pinned timing'
Require (Test-HostedTestResults ($valid.Replace([string][char]10,([string][char]13+[char]10)))) 'CRLF complete results'
Require (!(Test-HostedTestResults ($valid -replace '; finished in [0-9]+\.[0-9]{2}s',';'))) 'truncated results'
Require (!(Test-HostedTestResults ($valid -replace 's(?=\r?$|\n)','s unrelated suffix'))) 'arbitrary suffix'
Require (!(Test-HostedTestResults ($valid.Replace('12.34s','12.3s')))) 'timing format malformed'
Require (!(Test-HostedTestResults (Lines @($line,$line,$line)))) 'not four'
Require (!(Test-HostedTestResults ($valid+[char]10+$line))) 'five duplicates'
# Execute exact acceptance poll and immediately following deadline statement
# with deterministic synthetic HasExited/clock observations. Neither walltime
# nor actual Windows execution is claimed by this fixture.
$t=$null; $e=$null
$ast=[Management.Automation.Language.Parser]::ParseFile((Join-Path $PSScriptRoot 'run-hosted-owner-driver.ps1'),[ref]$t,[ref]$e)
if ($e.Count) {throw 'Hosted driver syntax'}
$block=$ast.Find({param($x)$x -is [Management.Automation.Language.TryStatementAst] -and $x.Body.Statements.Where({$_ -is [Management.Automation.Language.WhileStatementAst]}).Count -eq 1},$true)
if (!$block) {throw 'Hosted driver polling block absent'}
$loop=@($block.Body.Statements|Where-Object {$_ -is [Management.Automation.Language.WhileStatementAst]})
$items=@($block.Body.Statements);$idx=[Array]::IndexOf($items,$loop[0]);$next=$items[$idx+1]
if ($next.Extent.Text -cne 'Assert-HostedDriverDeadline $clock.ElapsedMilliseconds') {throw 'No immediate post-exit deadline gate'}
$observedBlock=[scriptblock]::Create($loop[0].Extent.Text+[char]10+$next.Extent.Text)
function Get-Item {param([string]$LiteralPath) [pscustomobject]@{Length=0}}
function Observe-Exit([long]$observed) {
  $script:polls=0;$script:obs=$observed
  $proc=[pscustomobject]@{}
  $proc|Add-Member ScriptProperty HasExited { $script:polls++; $script:polls -gt 1 }
  $clock=[pscustomobject]@{}
  $clock|Add-Member ScriptProperty ElapsedMilliseconds {if ($script:polls -eq 1){1319999L}else{$script:obs}}
  $stdout='inert';$stderr='inert';$limit=8388608
  try {$null=&$observedBlock;return $true} catch {
    if ($_.Exception.Message -cne 'Hosted owner driver deadline') {throw}
    return $false
  }
}
Require (Observe-Exit 1319999) 'exit observed immediately before deadline'
Require (!(Observe-Exit 1320000)) 'exit first observed at deadline'
Require (!(Observe-Exit 1320040)) 'exit during final sleep first observed late'
Write-Output "Portable S1 hosted owner gate controls: $count passed (inert evidence and observations only)"

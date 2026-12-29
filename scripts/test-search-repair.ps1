# Windows PowerShell 5.1. Exercise the actual installer policy, never its elevated worker.
param([string]$AssemblyPath = (Join-Path $PSScriptRoot '..\target\dist\WinRust-Dock-Setup.exe'))
$ErrorActionPreference = 'Stop'
$asm = [Reflection.Assembly]::Load([IO.File]::ReadAllBytes((Get-Item -LiteralPath $AssemblyPath).FullName))
$type = $asm.GetType('SwitchDock', $true)
$flags = [Reflection.BindingFlags]'Static,NonPublic'
$plan = $type.GetMethod('PlanSearchRepair', $flags)
$check = $type.GetMethod('MatchesLegacyBlock', $flags)
$prefix = $type.GetField('JournalPrefix', $flags).GetRawConstantValue()
$record = $prefix + '-'
$valid = [string[]]@('svc|WSearch|delayed-auto', $record)
function Assert-SearchPlan($expected, $exact, $lines, $start, $delay, $disabled) {
    $actual = $plan.Invoke($null, [object[]]@($exact, $lines, $start, $delay, $disabled))
    if (![object]::Equals($actual, $expected)) { throw "Unexpected plan '$actual', expected '$expected'" }
}
Assert-SearchPlan 'delayed-auto' $true $valid $null $false $true
Assert-SearchPlan '' $true $valid $null $false $false
Assert-SearchPlan $null $false $valid $null $false $true
Assert-SearchPlan $null $true $null $null $false $true
Assert-SearchPlan $null $true ([string[]]@($prefix+'REG_SZ|custom')) 2 $true $true
Assert-SearchPlan $null $true ([string[]]@('svc|WSearch|auto')) 2 $true $true
Assert-SearchPlan $null $true ([string[]]@($record,$record)) $null $false $true
Assert-SearchPlan '' $true ([string[]]@($record,'svc|WSearch|disabled')) $null $false $true
Assert-SearchPlan '' $true ([string[]]@($record,'svc|WSearch|unknown')) $null $false $true
Assert-SearchPlan 'auto' $true $null 2 $false $true
Assert-SearchPlan 'delayed-auto' $true $null 2 $true $true
Assert-SearchPlan 'demand' $true $null 3 $false $true
Assert-SearchPlan '' $true $null 4 $false $true
foreach ($value in 'cmd.exe /c exit', 'other', 'cmd.exe /c exit extra', '') {
    $ok = $check.Invoke($null, [object[]]@($value,[Microsoft.Win32.RegistryValueKind]::String))
    if ($ok -ne ($value -ceq 'cmd.exe /c exit')) { throw 'Wrong block signature match' }
    if ($check.Invoke($null, [object[]]@($value,[Microsoft.Win32.RegistryValueKind]::ExpandString))) {
        throw 'Wrong registry type accepted'
    }
}
'PASS 13 migration plans, 8 signature checks'
$local = $type.GetMethod('ReadSearchPlan', $flags).Invoke($null, $null)
if ($null -eq $local) { 'Read-only local check: no matched repair' }
elseif ($local -eq '') { 'Read-only local check: unblock only' }
else { "Read-only local check: unblock, recorded WSearch mode $local" }

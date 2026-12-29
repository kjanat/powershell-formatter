# Opt-in only. Never accept source code or a file path from the caller.
[CmdletBinding()]
param([switch] $Refresh)

Set-StrictMode -Version 3
$ErrorActionPreference = 'Stop'
$WarningPreference = 'Stop'
$pin = [IO.File]::ReadAllText("$PSScriptRoot/../powershell-oracle/fixtures/VERSION").Trim()
if ($PSVersionTable.PSVersion.ToString() -cne $pin) { throw "Execution fixtures require PowerShell $pin" }
$manifest = [IO.File]::ReadAllText("$PSScriptRoot/manifest.json") | ConvertFrom-Json -AsHashtable -DateKind String
$timeout = $manifest.timeoutMs
if ($timeout -isnot [long] -or $timeout -lt 1 -or $timeout -gt 60000) { throw 'Invalid timeoutMs' }

# Only the fixed worker is passed as a command. The source and pipeline
# inputs are data from the dedicated manifest, never command-line text.
$worker = {
    $ErrorActionPreference = 'Stop'
    $WarningPreference = 'Stop'
    Set-StrictMode -Version 3
    [Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
    $culture = [cultureinfo]::GetCultureInfo($env:ORACLE_CULTURE)
    [cultureinfo]::CurrentCulture = $culture
    [cultureinfo]::CurrentUICulture = $culture
    $env:PSModulePath = "$PSHOME/Modules"
    Add-Type -Path $env:ORACLE_CAPTURE
    $example = $env:ORACLE_EXAMPLE | ConvertFrom-Json -AsHashtable -DateKind String
    $result = [Capture]::new().Run($example.source, [string[]]$example.input)
    [Console]::WriteLine((ConvertTo-Json -InputObject $result -Compress -Depth 100))
}

function Invoke-Example($Name, $Example) {
    $info = [Diagnostics.ProcessStartInfo]::new([Environment]::ProcessPath)
    foreach ($arg in '-NoLogo', '-NoProfile', '-NonInteractive', '-Command', $worker.ToString()) {
        $info.ArgumentList.Add($arg)
    }
    $info.UseShellExecute = $false
    $info.RedirectStandardOutput = $true
    $info.RedirectStandardError = $true
    $info.StandardOutputEncoding = [Text.Encoding]::UTF8
    # No inherited module search path or user configuration in the worker.
    $info.Environment.Clear()
    foreach ($key in 'SystemRoot', 'WINDIR', 'TEMP', 'TMP', 'TMPDIR') {
        $value = [Environment]::GetEnvironmentVariable($key)
        if ($value) { $info.Environment[$key] = $value }
    }
    $info.Environment['ORACLE_CAPTURE'] = "$PSScriptRoot/Capture.cs"
    $info.Environment['ORACLE_CULTURE'] = $manifest.culture
    $info.Environment['ORACLE_EXAMPLE'] = ConvertTo-Json -InputObject $Example -Compress
    $dir = [IO.Directory]::CreateTempSubdirectory('pwsh-execution-')
    $info.WorkingDirectory = $dir.FullName
    $info.Environment['HOME'] = $dir.FullName
    $info.Environment['USERPROFILE'] = $dir.FullName
    $process = [Diagnostics.Process]::new()
    $process.StartInfo = $info
    try {
        [void]$process.Start()
        $stdout = $process.StandardOutput.ReadToEndAsync()
        $stderr = $process.StandardError.ReadToEndAsync()
        if (!$process.WaitForExit($timeout)) {
            $process.Kill($true)
            $process.WaitForExit()
            throw "$Name exceeded $timeout ms"
        }
        if ($process.ExitCode -ne 0 -or $stderr.Result.Length) {
            throw "$Name failed with exit $($process.ExitCode) $($stderr.Result)"
        }
        $result = $stdout.Result | ConvertFrom-Json -AsHashtable -DateKind String
        if ($result.records -isnot [array] -or !$result.termination.kind) { throw "$Name missing result" }
        return $result
    } finally {
        $process.Dispose()
        $dir.Delete($true)
    }
}

$cases = [ordered]@{}
foreach ($entry in $manifest.cases.GetEnumerator()) {
    $example = $entry.Value
    if ($entry.Key -cnotmatch '^[a-z][a-z0-9-]*$' -or $example.source -isnot [string] -or
        $example.input -isnot [array] -or @($example.input.Where({ $_ -isnot [string] })).Count) {
        throw "Invalid execution case $($entry.Key)"
    }
    $cases[$entry.Key] = [ordered]@{
        source = $example.source
        input = $example.input
        result = Invoke-Example $entry.Key $example
    }
}
$snapshot = [ordered]@{ version = $pin; culture = $manifest.culture; cases = $cases }
$json = (ConvertTo-Json -InputObject $snapshot -Depth 100).Replace("`r`n", "`n") + "`n"
$path = "$PSScriptRoot/oracle.json"
if ($Refresh) {
    [IO.File]::WriteAllText($path, $json)
} elseif (![string]::Equals([IO.File]::ReadAllText($path), $json, [StringComparison]::Ordinal)) {
    throw 'Execution snapshot differs. Review the manifest and pin before refreshing.'
}
Write-Host "PowerShell $pin verified $($cases.Count) execution cases"

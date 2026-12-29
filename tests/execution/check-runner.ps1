# Opt-in supervisor and publisher regressions. Only fixed probes run here.
Set-StrictMode -Version 3
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false
Add-Type -Path "$PSScriptRoot/Worker.cs"
Add-Type -Path "$PSScriptRoot/Capture.cs"
. "$PSScriptRoot/Publish.ps1"

function New-Probe([scriptblock] $Probe) {
	$info = [Diagnostics.ProcessStartInfo]::new([Environment]::ProcessPath)
	$info.UseShellExecute = $false
	$info.RedirectStandardOutput = $true
	$info.RedirectStandardError = $true
	foreach ($arg in '-NoLogo', '-NoProfile', '-NonInteractive', '-Command', $Probe.ToString()) {
		$info.ArgumentList.Add($arg)
	}
	return $info
}

function Test-Deadline([scriptblock] $Probe, [int] $Limit, [bool] $Exited, [string] $ChildFile) {
	$info = New-Probe $Probe
	if ($ChildFile) { $info.Environment['PROBE_CHILD_FILE'] = $ChildFile }
	$clock = [Diagnostics.Stopwatch]::StartNew()
	try {
		[void][Worker]::Run($info, 'probe', $Limit)
		throw 'worker unexpectedly finished'
	}
	catch {
		$failure = $_.Exception
		while ($failure -and $failure -isnot [TimeoutException]) { $failure = $failure.InnerException }
		if (!$failure -or $failure.Data['exited'] -ne $Exited) { throw }
	}
	if ($clock.ElapsedMilliseconds -gt $Limit + 3000) { throw 'exceeded cleanup budget' }
	if ([IO.Directory]::Exists($info.WorkingDirectory)) { throw 'working directory leaked' }
}

Test-Deadline { Start-Sleep -Seconds 10 } 500 $false
$childFile = [IO.Path]::GetTempFileName()
try {
	Test-Deadline {
		# The worker exits immediately. Its child inherits both pipes.
		$child = [Diagnostics.ProcessStartInfo]::new([Environment]::ProcessPath)
		$child.UseShellExecute = $false
		$child.WorkingDirectory = [IO.Path]::GetTempPath()
		foreach ($a in '-NoProfile', '-NonInteractive', '-Command', 'Start-Sleep -Seconds 8') {
			$child.ArgumentList.Add($a)
		}
		$process = [Diagnostics.Process]::Start($child)
		[IO.File]::WriteAllText($env:PROBE_CHILD_FILE, $process.Id)
	} 2500 $true $childFile
	if ([Worker]::PrivateGroup) {
		$childId = [int][IO.File]::ReadAllText($childFile)
		if ($childId -le 0) { throw 'missing child PID' }
		# PID 1 may not immediately reap a dead orphan in containers.
		$clock = [Diagnostics.Stopwatch]::StartNew()
		while ($true) {
			$status = Get-Content "/proc/$childId/status" -Raw -ErrorAction SilentlyContinue
			if (!$status -or $status -match '(?m)^State:\s+Z') { break }
			if ($clock.ElapsedMilliseconds -gt 1000) { throw 'worker child survived timeout' }
			Start-Sleep -Milliseconds 20
		}
	}
}
finally { [IO.File]::Delete($childFile) }

# Fail the worker and its cleanup independently. Remove only the private
# scratch directory that this probe received from the supervisor.
$broken = New-Probe {
	$scratch = [IO.DirectoryInfo]::new([Environment]::CurrentDirectory)
	if ($scratch.FullName -cne $env:HOME -or $scratch.Name -notlike 'pwsh-execution-*') { exit 8 }
	[Environment]::CurrentDirectory = [IO.Path]::GetTempPath()
	$scratch.Delete($true)
	exit 7
}
try {
	[void][Worker]::Run($broken, 'primary', 10000)
	throw 'failed worker unexpectedly succeeded'
}
catch {
	$cause = $_.Exception.GetBaseException()
	if ($cause.Message -notmatch 'primary failed with exit 7' -or !$cause.Data['cleanup']) { throw }
}

$capture = [Capture]::new()
$first = $capture.Run('1', @())
try {
	[void]$capture.Run('2', @())
	throw 'capture reused'
}
catch { if ($_.Exception.Message -notmatch 'single-use') { throw } }
if ($first.records.Count -ne 1) { throw 'first capture mutated' }
try {
	[void][Capture]::new().Run('[System.Collections.Generic.Dictionary[string,int]]::new()', @())
	throw 'unknown dictionary accepted'
}
catch { if ($_.Exception.Message -notmatch 'Unsupported dictionary') { throw } }

$dir = [IO.Directory]::CreateTempSubdirectory('execution-publication-')
try {
	$path = [IO.Path]::Combine($dir.FullName, 'oracle.json')
	$recording = [IO.File]::ReadAllText("$PSScriptRoot/oracle.json")
	[IO.File]::WriteAllText($path, 'previous')
	$invalid = $recording.Replace('"Hashtable"', '"Dictionary`2"')
	if ($invalid -ceq $recording) { throw 'missing dictionary fixture' }
	try {
		Publish-Recording $path $invalid 2>$null
		throw 'invalid recording accepted'
	}
	catch { if ($_.Exception.Message -notmatch 'Rust rejected') { throw } }
	if ([IO.File]::ReadAllText($path) -cne 'previous') { throw 'previous recording lost' }
	if ($dir.GetFiles().Length -ne 1) { throw 'candidate leaked' }
	Publish-Recording $path $recording
	if ([IO.File]::ReadAllText($path) -cne $recording) { throw 'valid recording lost' }
}
finally { $dir.Delete($true) }
Write-Host 'Worker deadlines, capture ownership and atomic refresh passed'

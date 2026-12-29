# Opt-in supervisor and publisher regressions. Only fixed probes run here.
param([switch] $LifecycleOnly)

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
	$info.Environment['PROBE_PRIVATE'] = 'no'
	if ($ChildFile) { $info.Environment['PROBE_CHILD_FILE'] = $ChildFile }
	$clock = [Diagnostics.Stopwatch]::StartNew()
	try {
		[void][Worker]::Run($info, 'probe', $Limit, "$PSScriptRoot/Worker.cs")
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

function Assert-Stopped([string] $ChildFile) {
	$childId = [int][IO.File]::ReadAllText($ChildFile)
	if ($childId -le 0) { throw 'missing child PID' }
	$clock = [Diagnostics.Stopwatch]::StartNew()
	while ($true) {
		$child = Get-Process -Id $childId -ErrorAction SilentlyContinue
		if (!$child -or $child.HasExited) { return }
		# A terminated process in a Linux container can await reaping by PID 1.
		if ($IsLinux) {
			$status = Get-Content "/proc/$childId/status" -Raw -ErrorAction SilentlyContinue
			if ($status -match '(?m)^State:\s+Z') { return }
		}
		if ($clock.ElapsedMilliseconds -gt 2000) { throw "process $childId survived cleanup" }
		Start-Sleep -Milliseconds 25
	}
}

$childFile = [IO.Path]::GetTempFileName()
try {
	Test-Deadline {
		[IO.File]::WriteAllText($env:PROBE_CHILD_FILE, $PID)
		Start-Sleep -Seconds 30
	} 8000 $false $childFile
	Assert-Stopped $childFile

	# A descendant that inherits the output handles keeps both reads pending
	# after exit. A descendant with private pipes must also die on success.
	foreach ($privatePipes in $false, $true) {
		[IO.File]::WriteAllText($childFile, '')
		$spawn = {
			$child = [Diagnostics.ProcessStartInfo]::new([Environment]::ProcessPath)
			$child.UseShellExecute = $false
			$child.RedirectStandardInput = $true
			$child.RedirectStandardOutput = $env:PROBE_PRIVATE -eq 'yes'
			$child.RedirectStandardError = $child.RedirectStandardOutput
			if ($IsWindows -and $child.RedirectStandardOutput) {
				# CreateProcess can also inherit the original pipe handles
				# even when .NET supplies a new pair for stdout and stderr.
				Add-Type -Name ProbeHandles -Namespace Oracle -MemberDefinition @'
[System.Runtime.InteropServices.DllImport("kernel32.dll")]
public static extern System.IntPtr GetStdHandle(int id);
[System.Runtime.InteropServices.DllImport("kernel32.dll")]
public static extern bool SetHandleInformation(System.IntPtr handle, uint mask, uint flags);
'@
				foreach ($id in -11, -12) {
					$handle = [Oracle.ProbeHandles]::GetStdHandle($id)
					if (![Oracle.ProbeHandles]::SetHandleInformation($handle, 1, 0)) { exit 9 }
				}
			}
			$child.WorkingDirectory = [IO.Path]::GetTempPath()
			foreach ($a in '-NoProfile', '-NonInteractive', '-Command', 'Start-Sleep -Seconds 30') {
				$child.ArgumentList.Add($a)
			}
			$process = [Diagnostics.Process]::Start($child)
			[IO.File]::WriteAllText($env:PROBE_CHILD_FILE, $process.Id)
			[Console]::WriteLine('done')
		}
		if ($privatePipes) {
			$info = New-Probe $spawn
			$info.Environment['PROBE_PRIVATE'] = 'yes'
			$info.Environment['PROBE_CHILD_FILE'] = $childFile
			$text = [Worker]::Run($info, 'success', 15000, "$PSScriptRoot/Worker.cs")
			if ($text.Trim() -cne 'done') { throw 'worker output lost' }
		}
		else { Test-Deadline $spawn 8000 $true $childFile }
		Assert-Stopped $childFile
	}
}
finally { [IO.File]::Delete($childFile) }

# Fail the worker and its cleanup independently. Remove only the private
# scratch directory that this probe received from the supervisor.
$broken = New-Probe {
	$scratch = [IO.DirectoryInfo]::new($env:HOME)
	if ($scratch.Name -notlike 'pwsh-execution-*' -or $scratch.Name -cne [IO.DirectoryInfo]::new([Environment]::CurrentDirectory).Name) { exit 8 }
	[Environment]::CurrentDirectory = [IO.Path]::GetTempPath()
	$scratch.Delete($true)
	exit 7
}
try {
	[void][Worker]::Run($broken, 'primary', 10000, "$PSScriptRoot/Worker.cs")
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

if ($LifecycleOnly) {
	Write-Host 'Worker containment, deadlines and capture ownership passed'
	return
}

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

# Check the inventory without running a compiler or the execution runner.
$ErrorActionPreference = 'Stop'
& "$PSScriptRoot/generate-runtime.ps1" -Check
$root = [IO.Path]::GetFullPath("$PSScriptRoot/../..")
$copy = [IO.Directory]::CreateTempSubdirectory('runtime-pin-test-').FullName
try {
	$inventory = 'tests/powershell-oracle/runtime-provenance.json'
	$files = @((Get-Content "$root/$inventory" -Raw | ConvertFrom-Json -AsHashtable).sha256.Keys)
	foreach ($path in $files + @($inventory)) {
		[void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName("$copy/$path"))
		[IO.File]::Copy("$root/$path", "$copy/$path")
	}
	$runner = "$copy/tests/powershell-oracle/generate-runtime.ps1"
	foreach ($path in 'crates/pwsh-engine/tests/managed/Fixture.cs', 'crates/pwsh-runtime/src/operation.rs') {
		[IO.File]::AppendAllText("$copy/$path", 'drift')
		try {
			& $runner -Check
			throw "Accepted drift in $path"
		}
		catch {
			if (!$_.Exception.Message.StartsWith('Stale PowerShell runtime artifacts') -or
				!$_.Exception.Message.Contains($path)) { throw }
		}
		[IO.File]::Copy("$root/$path", "$copy/$path", $true)
	}
	# A Renovate pin change must reach every standalone generator before any writes.
	[IO.File]::WriteAllText("$copy/tests/powershell-oracle/fixtures/VERSION", '0.0.0')
	foreach ($path in $files.Where({ $_ -like '*/generate*.ps1' })) {
		try {
			& "$copy/$path"
			throw "Ignored the changed PowerShell pin in $path"
		}
		catch {
			if (!$_.Exception.Message.StartsWith('Expected PowerShell 0.0.0 ')) { throw }
		}
	}
}
finally { [IO.Directory]::Delete($copy, $true) }
# Even with the right shell, reject an unexpected runtime library, culture or zone.
foreach ($probe in @(
		, @('ORACLE_DOTNET', 'system', 'Use make runtime-oracles')
		, @('ORACLE_ICU', '0.0', 'Expected the pinned')
		, @('ORACLE_TZDATA', '0', 'Expected ')
		, @('ORACLE_ZONE', 'Invalid/Zone', 'Expected ')
		, @('ORACLE_CULTURE', 'invalid', 'Expected culture')
	)) {
	$key, $invalid, $message = $probe
	$original = [Environment]::GetEnvironmentVariable($key)
	try {
		[Environment]::SetEnvironmentVariable($key, $invalid)
		$null = & "$PSScriptRoot/require-version.ps1"
		throw "Accepted mismatched $key"
	}
	catch {
		if (!$_.Exception.Message.StartsWith($message)) { throw }
	}
	finally { [Environment]::SetEnvironmentVariable($key, $original) }
}

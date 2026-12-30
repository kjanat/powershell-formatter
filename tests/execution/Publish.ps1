# The candidate and destination share a filesystem. Never truncate the live file.
function Publish-Recording([string] $Path, [string] $Json, [ValidateSet('validate-execution', 'validate-operands')][string] $Validator = 'validate-execution') {
	$candidate = "$Path.$([guid]::NewGuid()).tmp"
	try {
		[IO.File]::WriteAllText($candidate, $Json)
		$crate = "$PSScriptRoot/../../crates/pwsh-engine/Cargo.toml"
		& cargo run --quiet --locked --offline --manifest-path $crate --example $Validator -- $candidate
		if ($LASTEXITCODE -ne 0) { throw 'Rust rejected the staged execution snapshot' }
		[IO.File]::Move($candidate, $Path, $true)
	}
	catch {
		$primary = $_
		try { [IO.File]::Delete($candidate) }
		catch { $primary.Exception.Data['cleanup'] = $_.Exception }
		throw $primary
	}
}

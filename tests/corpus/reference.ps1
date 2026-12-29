# Called only for explicit regeneration or replay. The driver sends verified
# input paths as data, one per line. ParseInput never invokes the scripts.
Set-StrictMode -Version 3
$ErrorActionPreference = 'Stop'
$oracle = "$PSScriptRoot/../powershell-oracle"
$pin = [IO.File]::ReadAllText("$oracle/fixtures/VERSION").Trim()
if ($PSVersionTable.PSVersion.ToString() -ne $pin) {
    throw "Corpus fixtures require the shared PowerShell pin ($pin)"
}
while ($null -ne ($relative = [Console]::ReadLine())) {
    if ($relative -notmatch '^(files|reductions)/[a-z0-9][a-z0-9._-]*\.ps(m|d)?1$') {
        throw "Invalid input path: $relative"
    }
    $path = "$PSScriptRoot/$relative"
    $json = & "$oracle/dump-tokens.ps1" -Path $path -IncludeOffsets
    # Only cases with errors need diagnostic IDs. Preserve the shared token
    # projection and keep localized diagnostic messages out of the snapshot.
    $result = ConvertFrom-Json -InputObject $json -DateKind String
    $ids = @()
    if ($result.errors) {
        $tokens = $null
        $errors = $null
        $source = [IO.File]::ReadAllText($path)
        [void][System.Management.Automation.Language.Parser]::ParseInput($source, [ref]$tokens, [ref]$errors)
        $ids = @($errors | ForEach-Object ErrorId)
        if ($ids.Count -ne $result.errors) { throw "Unstable diagnostics in $relative" }
    }
    $result.errors = $ids
    [Console]::WriteLine(($result | ConvertTo-Json -Depth 5 -Compress))
    # Preserve the pinned projection verbatim, including nulls and empty arrays.
    [Console]::WriteLine((& "$oracle/dump-ast.ps1" -Path $path))
}

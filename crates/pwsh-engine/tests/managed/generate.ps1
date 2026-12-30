using namespace Microsoft.CodeAnalysis
using namespace Microsoft.CodeAnalysis.CSharp

# Offline tests consume the emitted images. Regenerate only with PowerShell 7.7.1.
$ErrorActionPreference = 'Stop'
if ($PSVersionTable.PSVersion.ToString() -ne '7.7.1') { throw 'Requires PowerShell 7.7.1' }
[MetadataReference[]]$references = foreach ($file in 'System.Runtime', 'System.Collections', 'System.Console') {
	[MetadataReference]::CreateFromFile("$PSHOME/ref/$file.dll")
}
foreach ($name in 'Arithmetic', 'Fixture') {
	$kind = if ($name -eq 'Fixture') { 'ConsoleApplication' } else { 'DynamicallyLinkedLibrary' }
	$options = [CSharpCompilationOptions]::new([OutputKind]$kind).WithDeterministic($true).WithOptimizationLevel('Release')
	$source = [IO.File]::ReadAllText("$PSScriptRoot/$name.cs").Replace("`r`n", "`n")
	$tree = [CSharpSyntaxTree]::ParseText($source)
	$compilation = [CSharpCompilation]::Create($name, [SyntaxTree[]]@($tree), $references, $options)
	$stream = [IO.MemoryStream]::new()
	try {
		$result = $compilation.Emit($stream)
		if (!$result.Success) { throw ($result.Diagnostics -join "`n") }
		$path = "$PSScriptRoot/$name.dll"
		[IO.File]::WriteAllBytes($path, $stream.ToArray())
		$references += [MetadataReference]::CreateFromFile($path)
	}
	finally { $stream.Dispose() }
}

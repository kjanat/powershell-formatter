# Declaration parsing and host context

`pwsh_ast::parse` builds syntax from the supplied text. It keeps type names,
paths and member names symbolic. In particular, `using module` and
`using assembly` retain the requested names even if the files are absent.
PowerShell can consult the host when validating those requests. Rust
does not infer success or failure of that lookup. Command discovery,
module imports, type resolution and DSC schema discovery are outside the
parser.

The `decl-*` [oracle inputs](../tests/powershell-oracle/ast/inputs)
compare public fields, flags, ordered children, UTF-16 positions and
diagnostics against PowerShell 7.7.1. They also cover misplaced directives,
unsupported aliases, restricted data sections and incomplete declarations.
The parser checks literal data command allowlists. It leaves variable-based
lists unresolved. Complete restricted-language validation and method
control-flow analysis remain outside this grammar.

An instance constructor includes a base invocation before its written body.
An implicit call has a zero extent. A static constructor has no such call.
PowerShell visits a method's parameters and body through a nested function
definition. Its public method properties expose the same children directly.

## Context-dependent syntax

The default grammar follows the pinned Linux environment without DSC.
It reports the configuration parser error, retains later statements and
treats unregistered command-style keywords as ordinary commands.
Legacy workflows retain their function and block nodes along with the
unsupported-workflow diagnostic.

The [Linux configuration fixture](../tests/powershell-oracle/ast/linux) is
checked offline on every platform and regenerated under both test cultures
on Linux. PowerShell produces different output on Windows and macOS.

A caller with explicit metadata can opt into a configuration kind and
command-style dynamic keywords for one parse.

```rust
use pwsh_ast::{ConfigurationType, ParseContext, parse_with_context};

let context = ParseContext {
    configuration: Some(ConfigurationType::Resource),
    dynamic_keywords: &["Node", "Sample"],
};
let result = parse_with_context(
    "configuration Example { Node localhost { Sample -Name 'value' } }",
    context,
);
assert!(result.errors.is_empty());
```

This models syntax only. It does not validate resource properties or run
keyword callbacks. [Context tests](../crates/pwsh-ast/tests/context.rs)
check the resulting child roles. The live traversal audit constructs
`ConfigurationDefinitionAst` and `DynamicKeywordStatementAst` with the
[public PowerShell constructors](../tests/powershell-oracle/audit-traversal.ps1)
and records their origin as `constructed`. They do not count as default
runspace parse evidence.

## Verify isolation

The offline [directives test](../crates/pwsh-ast/tests/directives.rs)
uses unresolved paths and a command name. On Linux with Python 3 and
`strace`, run `tests/powershell-oracle/check-no-resolution.sh` to check
the test process and its threads for file lookups of those names,
connections and child executables. Only Rust receives the probe text.

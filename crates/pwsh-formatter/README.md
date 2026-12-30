# pwsh-formatter

`pwsh-formatter` is a standalone PowerShell formatting library that reproduces
PSScriptAnalyzer's `Invoke-Formatter` behavior without PowerShell, runspaces, or
the .NET runtime.

## Usage

```rust
use pwsh_formatter::{FormatOptions, format};

let result = format("if($value){'yes'}", &FormatOptions::default());
assert!(result.diagnostics.is_empty());
println!("{}", result.text);
```

The formatter is deterministic and idempotent. Strings, here-strings, and
comments are protected, and unsafe transformations fall back to the original
input with diagnostics.

Rust hosts can call `format_with_limits(source, &options, limits)` with a
`ParseLimits` value to restrict input bytes, delimiter nesting or collected
diagnostics. These limits are optional and default to unlimited. A byte or
depth overflow preserves the original text and sets `formatted` to false.
The diagnostic budget includes formatter notices. Check
`diagnostics_truncated` to detect omitted messages. To combine parser
budgets with a command catalog or an edit range, use
`format_with_context(source, &options, catalog, range, limits)`. The
budgets apply to the complete file and to verification passes.

Optional crate features:

- `serde` (default) enables serializable configuration and JSON helpers.
- `schema` enables JSON Schema generation for formatter options.

See the [project README](../../README.md) for CLI, dprint, and WebAssembly usage.

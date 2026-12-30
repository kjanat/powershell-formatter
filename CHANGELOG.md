# Changelog

## Unreleased

### pwsh-ast

- **Breaking change** — `TypeName` now exposes `components` for array element types, generic bases and type arguments.
  Add `components: None` to struct literals for simple names. Use `Some(Box::new(TypeComponents { base, arguments }))` for compound names.
- Assembly qualifiers propagate through array and generic base types. Generic arguments retain their own qualifiers.
- Parsed type paths are limited to 64 names, including the leaf. Cloning, debug formatting and dropping manually constructed types use iterative walks, even for deeper trees.
- The parser preserves flags and arguments in incomplete switch headers and reports a trailing backtick as `IncompleteString`.
- Preserve integer precision and decimal scale in numeric module requirements.

### pwsh-runtime

- Add an opt-in PowerShell execution oracle and offline Rust checks for typed output, stream order and termination.
- Add inline values, shared arrays and dictionaries, retained host roots and cycle collection.
- Index dictionary keys and retain the original instant across repeated local times, including changes between two standard offsets.

### pwsh-engine

- Execute dictionary assignments, positional function calls, returns and throws with a cancellable output sink.
- Bind direct and captured method calls by parameter type. Add native reflection, date, culture, enum and serialization adapters.
- Preserve the type of each `[ref]` capture across reassignment while keeping the underlying variable shared.

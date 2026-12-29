# Changelog

## Unreleased

### pwsh-ast

- **Breaking change** — `TypeName` now exposes `components` for array element types, generic bases and type arguments.
  Add `components: None` to struct literals for simple names. Use `Some(Box::new(TypeComponents { base, arguments }))` for compound names.
- Assembly qualifiers propagate through array and generic base types. Generic arguments retain their own qualifiers.
- Parsed type paths are limited to 64 names, including the leaf. Cloning, debug formatting and dropping manually constructed types use iterative walks, even for deeper trees.
- The parser preserves flags and arguments in incomplete switch headers and reports a trailing backtick as `IncompleteString`.

### pwsh-runtime

- Add an opt-in PowerShell execution oracle and offline Rust checks for typed output, stream order and termination.
- Add inline values, shared arrays and dictionaries, retained host roots and cycle collection.

### pwsh-engine

- Execute dictionary assignments, positional function calls, returns and throws with a cancellable output sink.

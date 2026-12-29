# Changelog

## Unreleased

### pwsh-ast

- **Breaking change** — `TypeName` now exposes `components` for array element types, generic bases and type arguments.
  Add `components: None` to struct literals for simple names. Use `Some(Box::new(TypeComponents { base, arguments }))` for compound names.
- Assembly qualifiers propagate through array and generic base types. Generic arguments retain their own qualifiers.
- Parsed type paths are limited to 64 names, including the leaf. Cloning, debug formatting and dropping manually constructed types use iterative walks, even for deeper trees.
- The parser preserves flags and arguments in incomplete switch headers and reports a trailing backtick as `IncompleteString`.

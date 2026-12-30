# Changelog

## Unreleased

### pwsh-parser and pwsh-formatter

- Remove fixed nesting and unclosed delimiter reporting caps. Configure input size, nesting and retained diagnostics with `ParseLimits`. Index UTF-16 positions once, including for nested cursors.
- **Breaking change** — Parse and format results expose whether diagnostics were suppressed. Check the completion status before treating an empty diagnostic list as success.
- Expose `Operator::ALL` to enumerate every scanner operator kind in declaration order.

### pwsh-ast

- Accept jagged array types beyond PowerShell's 200-layer check. Hosts can set `ParseLimits::type_depth`. Report `ArrayHasTooManyDimensions` for a single array of rank greater than 32.

- **Breaking change** — `TypeName` now exposes `components` for array element types, generic bases and type arguments.
  Add `components: None` to struct literals for simple names. Use `Some(Box::new(TypeComponents { base, arguments }))` for compound names.
- Assembly qualifiers propagate through array and generic base types. Generic arguments retain their own qualifiers.
- **Breaking change** — `TypeName` shares spelling across components. Use `.into()` for `name`, `full_name` and the value inside `assembly_name`.
- **Breaking change** — `ExpandableStringExpression.value` and type names use `AstText`. Read with `.as_str()` and construct with `.into()`. Nested string substitutions reuse the original source.
- Parse grammar and type paths on heap worklists. Hosts can configure input byte, grammar depth and type depth budgets with `parse_with_limits`. Cloning, debug formatting and dropping types use iterative walks.
- The parser preserves flags and arguments in incomplete switch headers and reports a trailing backtick as `IncompleteString`.
- Preserve integer precision and decimal scale in numeric module requirements.

### pwsh-runtime

- **Breaking change** — `SerializationInfo::object_type`, `SerializationField::declared` and the corresponding frame APIs use `TypeRef` to preserve constructed types and calling conventions.

- **Breaking change** — Construct function pointers with `ReturnType`, `ParameterType` and `CallingConvention`. For generics, pass a `DefinitionId` and validated `GenericArgument` values. Assembly identity and parameter names come from the pinned catalogue. Use `TypeModifier` and `TypeModifiers` for compound types.
- **Breaking change** — Use `SignatureElement::new` to create a checked array element. Its signature determines nullability and covariance. The store predicate receives the frame, value and full element signature.
- Use `pwsh_runtime::static_types` to check known CLR signatures and generic constraints at compile time. Dynamic binding uses the same generated metadata.

- Add per-session `ExecutionLimits` for aggregate native heap bytes, collection growth, string length, BigInteger magnitude, function depth and dispatch steps. Native budgets default to unlimited.
- **Breaking change** — Add `Metadata::closed_owner` to preserve shared generic arguments in interface maps. Use `closed_owner: None` for other metadata literals.
- Measure native storage with `Session::heap_bytes()` and `Frame::heap_bytes()`, including retained results and shared type graphs.
- Remove the 1,024-parameter inference cutoff. Configure managed type binding by input bytes, longest path and total nodes with `Session::set_managed_binding_limits`.
- Configure engine source parsing with `Session::set_parse_limits` or `CompiledScript::parse_with_limits`.
- **Breaking change** — Add `Value::TypeSignature` to share nested reflection types and defer formatting until a string is requested.

- **Breaking change** — Add `Value::BigInteger` for arbitrary-width integers, including dictionary keys.

- Load managed PE images and interpret CIL in Rust, with session-owned static fields, managed objects and execution limits.
- Share jagged array type names across casts and constructors. The session heap counts each shared allocation once.
- Check closed array element types before `CopyTo`, including empty copies. Preserve successful writes if a later element fails a downcast.
- **Breaking change** — Handle `EnumValue::Unnamed` when matching CLR enum values. Array copies can transfer bits outside the declared domain.
- Store bound operations and native enum values as typed Rust variants. Validate flag combinations at conversion.
- Use system ICU on Unix and Windows, with Windows NLS support. Sessions inherit the host culture, UI language and time zone.
- Retain each dictionary’s comparer for equality and hashing across insertions, lookups and index promotion.
- Pin the environment for fixture generation and record its provenance. Compare PowerShell and Rust separately on ICU 72.1 and 76.1.
- Add an opt-in PowerShell execution oracle and offline Rust checks for typed output, stream order and termination.
- Add inline values, shared arrays and dictionaries, retained host roots and cycle collection.
- Index dictionary keys and retain the original instant across repeated local times, including changes between two standard offsets.

### pwsh-engine

- **Breaking change** — Replace `Error::CallDepth` with `Error::ResourceLimit`. Report the exhausted resource, host limit and source span.
- Remove the fixed 256-scope and 1,048,576-unit execution ceilings. Stream nested captures and avoid repeated traversal of shared collections that yield no values.

- Bind BigInteger literals and numeric strings in arithmetic and comparison operators.

- Implement array concatenation and repetition, dictionary addition and PowerShell operand conversion errors. Check typed results and diagnostics against 8,022 pinned operator cases.

- Call registered managed types, constructors, generic methods, properties and retained receivers from PowerShell.
- Build indexed reflection tables at compile time, cache argument metadata and reuse UTF-16 buffers.
- Execute dictionary assignments, positional function calls, returns and throws with a cancellable output sink.
- Bind direct and captured method calls by parameter type. Add native reflection, date, culture, enum and serialization adapters.
- Preserve the type of each `[ref]` capture across reassignment while keeping the underlying variable shared.
- Compile reusable scripts with scalar arithmetic, comparisons, ranges and conditional branches.
- Filter collections with comparison operators and preserve collected output when a nested call exits.

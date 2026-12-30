# PowerShell values

A single-threaded Rust host owns a `Session`. A `Frame` borrows it for one run.
The runtime provides value storage and managed execution. The engine parses and evaluates PowerShell.

```rust
use pwsh_runtime::Object;
use pwsh_runtime::Order;
use pwsh_runtime::Session;
use pwsh_runtime::Value;

fn main() -> Result<(), pwsh_runtime::Error> {
    let mut session = Session::default();
    let returned = {
        let mut frame = session.frame();
        let a = frame.dictionary(Order::Unordered);
        let b = a;
        frame.set(b, "answer", Value::Int32(42))?;
        frame.set(a, "self", Value::Object(a))?;
        frame.retain(Value::Object(a))?
    };
    let Value::Object(id) = *returned.value() else {
        unreachable!()
    };
    let Object::Dictionary(map) = session.inspect(id)? else {
        unreachable!()
    };
    assert_eq!(map.get("Answer"), Some(&Value::Int32(42)));
    let key = Value::String("ANSWER".into());
    assert_eq!(map.get_key(session.key(&key)), Some(&Value::Int32(42)));
    drop(returned);
    session.collect();
    assert_eq!(session.live_objects(), 0);
    Ok(())
}
```

## Native member calls

A bound member stores its generated `Operation` and receiver. Native enum
arguments use `Value::from(StringComparison::Ordinal)` or a checked
`TryFrom<i32>` conversion on the enum or flag type in `pwsh_runtime::enums`.
The engine builds static reflection tables and lookup indexes from the pinned
metadata at compile time. The binder caches argument types for one invocation.
String adapters borrow raw UTF-16, keep short conversions inline and reuse
larger temporary buffers on the current thread.

### Type signatures

A `TypeRef` is a named type or a shared `TypeSignature`. The generated
`static_types` module checks known CLR types, arity, argument positions and
generic constraints at compile time. Repeated children share storage within
one construction. A function's calling convention is part of its identity.

```rust
use pwsh_runtime::static_types::{FunctionPointer, Int32, List, Unmanaged, Void};
type Callback = FunctionPointer<Void, (List<Int32>,), 1, Unmanaged>;
let callback = Callback::signature();
assert!(callback.unmanaged());
assert_eq!(callback.to_string(), "System.Void(System.Collections.Generic.List`1[System.Int32])");
```

For script or host input, extract a type with `TypeRef::try_from(value)`.
Convert it to a `ReturnType`, `ParameterType` or `GenericArgument` for the
intended position. These conversions resolve names and derive the assembly
from pinned metadata. `GenericBinding::new` checks the whole argument list
against a `DefinitionId`, including constraints that refer to other slots.
`TypeSignature::generic` combines binding and construction. Open parameters
retain their declaring metadata even when they display the same name.
Use `TypeModifiers::builder()` for a typed modifier chain or parse CLR text
at the input boundary. A by-reference modifier ends the chain.

`SerializationInfo::object_type` and `SerializationField::declared` retain
`TypeRef` directly. For a vector with a constructed element type, use
`Array::element_signature()` to inspect the element and `Array::type_signature()`
to obtain the array type. The short name from `Array::element_type()` alone
cannot distinguish generic arguments or function pointer calling conventions.
Use `SignatureElement::new` with a closed signature and a host assignment
predicate. The signature determines nullability and covariance. The runtime
checks session ownership before calling the predicate on each non-null store,
including writes through aliases and clones.

```rust
use pwsh_runtime::{CallingConvention, ParameterType, ReturnType, TypeId, TypeRef, TypeSignature, Value};

let result = ReturnType::try_from(TypeRef::from(TypeId::VOID)).unwrap();
let parameter = TypeRef::try_from(Value::Type("System.Int32".into())).unwrap();
let parameter = ParameterType::try_from(parameter).unwrap();
let signature = TypeSignature::function_pointer(result, vec![parameter], CallingConvention::Managed);
assert_eq!(signature.to_string(), "System.Void(System.Int32)");
assert_eq!(signature.parameters().len(), 1);
assert!(TypeRef::try_from(Value::Null).is_err());
```

## Equality and identity

- `Output` models one emission opportunity. `None` emits nothing and
  `Some(Value::Null)` emits a null record. Assigning a pipeline with no
  success records stores `Value::AutomationNull`. Reading that value back
  into the pipeline emits nothing, even when it came through an array.
- Scalars live inline. Equality requires the same variant. Floats use Rust
  IEEE comparisons and decimals compare sign, coefficient and scale exactly.
  Immutable strings share storage and compare by case-sensitive contents.
  PowerShell operator coercion belongs to the evaluator.
- `DateTime::new` checks the range of 100 ns ticks. Sessions capture
  the system zone on first use. Unix reads zoneinfo using `TZ`, `TZDIR`
  or `/etc/localtime`. Windows reads the current dynamic time zone and
  its historical transition rules. An unavailable zone defaults to UTC.
  Hosts can call `Session::set_time_zone` with `TimeZone::fixed(minutes)`
  or `TimeZone::new(initial, transitions)`. Each transition pairs an
  increasing UTC tick count with a `ZoneOffset` in minutes east of UTC and
  a daylight-saving flag. The initial offset applies before the first
  transition, even for an instant immediately before year 1. Use
  `TimeZone::default()` to select UTC. Partial dates and time-only strings
  use the current day in that zone. Set `Session::set_clock(Some(instant))`
  for reproducible parsing across midnight or year boundaries.
- Parsing an explicit offset or `Z` checks the resulting local wall clock
  and retains `DateTimeKind::Local`. A missing zone stays unspecified.
  In an overlap, the local value retains the offset needed to recover its
  original instant, even when both offsets use standard time. The offset
  is checked against the active zone after arithmetic or zone changes.
  CLR equality and hashing use wall
  ticks alone. See the [year 1 examples](../../docs/powershell-quirks.md#8-the-first-calendar-day-depends-on-the-local-offset).
- `CultureInfo` shares format objects across aliases. A writable copy
  owns independent formats. `Frame::cached_culture` returns the shared
  read-only instance for a canonical name until `clear_culture_cache`.
  Unix uses ICU's default locale with a Core Foundation fallback on macOS.
  Windows reads the user locale and preferred UI language separately.
  `Session::set_culture("tr-TR")` overrides both. Use `Session::set_ui_culture`
  to change just the UI language. An empty name selects the invariant
  culture. A captured comparer retains its creation culture.
- Linux and BSD load system ICU at runtime. Linux honors
  `DOTNET_ICU_VERSION_OVERRIDE`. macOS uses `libicucore`. Windows uses
  system ICU when available and Windows NLS otherwise. Set
  `DOTNET_SYSTEM_GLOBALIZATION_USENLS=1` before startup to request NLS.
  `icu_version()` identifies the loaded ICU build. Names, ordinal casing,
  linguistic ordering and short dates use the native backend.
  The engine retains generated data for numeric patterns, calendar layouts,
  month names and other culture metadata. Where native services are
  unavailable it uses checked-in mappings and ICU4X collation. See [the two recorded runs](../../docs/oracles.md#host-behavior).
- Arrays, dictionaries, live collection views and bound members
  compare by identity. Copying a handle aliases the same object. Debug output
  prints handles at edges, so a cycle never triggers recursive formatting.
- `Frame::array` creates a heterogeneous `Object[]`. `Frame::typed_array`
  checks dimensions and element types before installing a zero-based array.
  Rectangular arrays have row-major storage. Jagged arrays hold references
  to child arrays, which can be null or shared. The evaluator converts
  writes to the actual element type before calling `Frame::replace`.
- Dictionary keys retain their type. Use `map.get_key(frame.key(&candidate))`
  or `session.key` to supply the heap for boxed values. A `DictionaryEntry`
  compares by its key and value, including exact string case within the pair.
  `Session::equals` walks nested entries iteratively and detects cycles.
  Reference objects in either field compare by identity. Numeric keys of
  different types remain distinct. Within one type, decimal trailing zeros
  compare equal and NaNs compare equal. Null keys are invalid.
  Each dictionary retains its comparer for its lifetime, including across
  cloning and promotion to a hash index. The CLR parameterless constructors
  compare strings case-sensitively. Both literal forms use ordinal
  case-insensitive comparison. Use `Frame::dictionary_with_comparer` for
  explicit policies. The ordinal ignore-case comparer uses single-character Unicode uppercase
  mappings without normalization, expansion or culture-specific collation.
  Valid UTF-16 pairs participate as a single character. Unpaired surrogates
  compare by their exact code unit. Dotless `ı` and long `ſ` remain distinct
  from ASCII `I` and `S`. Unordered dictionaries preserve the original spelling.
  In an ordered dictionary, assigning by key updates the spelling in the
  ordered list. Assigning by integer position keeps it unchanged.
  Dictionary `CopyTo` reads the original spelling from the lookup table.
  The keys and values views enumerate the visible list.
  Only ordered dictionaries promise insertion order. Small dictionaries scan up
  to eight scalar keys. Larger dictionaries and those with object keys use a
  hash index over the stored pairs. Identity keys use the handle. Mutable
  boxed entries retain the hash of their first non-null field at insertion.
  Changing that field can make a stored key unreachable until it is restored
  or reinserted. Ordered insertion and removal shift subsequent positions.
  A detached ordered list keeps its own index, separate from the lookup table.
- `SerializationInfo` indexes names by case-sensitive UTF-16 contents. Each
  field keeps its declared type separately from its payload. Enumerators
  share an insertion-order snapshot until the next write. The collector
  follows payloads in the live object, snapshots and individual entries.
- `StreamingContext` compares state and the identity of the optional
  payload. The evaluator records a variable cell's generation and write
  version when boxing an inline variable for this constructor. Two
  independent scalar literals create separate boxes.

## Ownership and collection

A temporary arena can cheaply discard a run's scratch data, but a returned
graph would need copying or would pin the arena. Instead, the session owns
reusable slots. A handle carries an index and a fresh process-wide generation.
Moving the slot buffer preserves identity. Access, mutation and root registration
reject foreign and expired handles. Generation exhaustion stops allocation
before any ID repeats.

Plain handles are weak. Allocation never triggers collection. For a long run,
call `Frame::collect` at a safe point with every live script root, including
temporaries and parameters from suspended calls. Omitting a root can invalidate it.
Dropping the frame on return, error, cancellation or unwinding collects with
no script roots. A host should use `Frame::retain` for escaping values, including
any session variables it wants to keep between runs.

A `Retained` object holds a reference-counted root token. The slot holds a weak
token and container edges hold only handles. Cloning the root extends its lifetime.
After the last root drops, use `Session::collect` or wait for the next frame exit.
Dropping the session invalidates even retained object handles. Scalars and strings
remain usable independently. Retained aliases of the same scalar payload
share a weak registration in their originating session. This lets a host
enable heap metering after retaining a result.

Reference counting the edges would leak cycles. The collector iteratively marks
reachable objects once, then sweeps unmarked slots, releasing their payloads.
Time scales with the slot high-water mark, roots and reachable edges. Slot and
work buffers retain capacity for reuse. A run without intermediate collections
can grow until frame exit.

## Measurements

```sh
cargo test --locked --offline -p pwsh-runtime -p pwsh-engine -- --nocapture
cargo bench --locked --offline -p pwsh-runtime --bench values
```

On x86-64 Linux with Rust 1.101, Divan reported zero allocations for
construction, cloning and equality across the 13 inline variants tested. Cloning
and comparing a shared string also allocated nothing. Constructing the
control string `answer` allocated once (24 bytes).

| Layout        | Bytes |
| ------------- | ----: |
| Value         |    24 |
| Handle        |    16 |
| Retained      |    32 |
| Object        |    32 |
| Optional slot |    56 |

Sizes exclude payload buffers and root tokens and depend on compiler and target.

The `borrowed_entry_search` benchmark looks for the last integer key and value
in an ordered list. Divan reported zero allocations per search at 1, 64 and
1,024 entries. The iterator borrows the pairs and stops at the first match.
Comparing nested boxed entries can allocate a worklist and a set of visited pairs.

The `dictionary_lookup`, `boxed_key_lookup` and `detached_ordered_update`
benchmarks time string and boxed-entry probes and a replacement in prebuilt
dictionaries. The `dictionary_build` benchmark includes allocation, insertion
of distinct integer keys and teardown.
Each runs at 1, 64, 1,024 and 8,192 entries. These are eight-sample Divan
medians on the same x86-64 Linux host, with the same benchmark applied to
the baseline at `b9f3f8e`.

| Operation               | Entries | Baseline |  Indexed |
| ----------------------- | ------: | -------: | -------: |
| String lookup           |       1 | 14.87 ns | 17.26 ns |
| String lookup           |   8,192 | 67.91 µs | 65.90 ns |
| Detached ordered update |       1 | 43.97 ns | 88.98 ns |
| Detached ordered update |   8,192 | 135.5 µs |   126 ns |
| Build with integer keys |   8,192 | 271.7 ms | 635.1 µs |

Peak allocation for the 8,192-key build grew from 393.4 KB to 680.2 KB.
The hash table and stored fingerprints trade memory for faster repeated
access. The one-key measurements include the cost of choosing the small
dictionary path.

The two storage benchmarks each build a set of two-array cycles and return a
reference to the first pair. The temporary arena uses plain indices. Keeping
that index valid pins the entire arena. The session uses tagged values and
traces from the retained handle. Timings include setup and teardown with a
fresh store per iteration.

| Dead pairs | Arena median | Session median | Arena arrays kept | Session arrays kept |
| ---------: | -----------: | -------------: | ----------------: | ------------------: |
|          0 |      39.1 ns |         194 ns |                 2 |                   2 |
|         64 |      4.09 µs |        8.47 µs |               130 |                   2 |
|      1,024 |      67.5 µs |         179 µs |             2,050 |                   2 |

The arena was faster and had a lower peak allocation at 1,024 dead pairs
(115 KB versus 313 KB). Session tracing lets a host keep an escaping graph
and release the other payloads without copying objects or breaking aliases.
Slot capacity remains available for reuse.

The steady-state test uses one session for 10,000 dictionary and array cycles.
Each retained pair occupied two slots. Every release and collection left zero
live objects, and the slot count stayed at two.

## Native execution

`pwsh_engine::run` parses the script and uses a frame for the run. The output
sink receives retained records and can cancel the entire call stack by
returning `ControlFlow::Break(())`. Thrown objects stay rooted while the error
is held. Between statements the engine collects at 64 occupied slots, then
at twice the surviving count with a minimum of 64. It supplies object locals
from every active scope, including suspended callers.

A bound method keeps its receiver alive through a traced edge. A host can
retain a method after its script returns and call `pwsh_engine::invoke_bound`
in the same session. Void calls return `None`. A returned null has its own
retained value. Arguments from another session or stale slots are rejected.

Each `[ref]` capture has its own identity and retains the variable's type
at capture. All captures share one traced cell. A retained reference can keep
the value alive after scope exit. Writing a boxed dictionary entry through a
reference copies the box for a session variable and retains it for a function
local, even when the reference escapes.

A cursor keeps its source and current item reachable. A range retains its parent list
and checks its version before access. Ordered dictionary views share the
backing list. A shallow list copy shares boxed entries, while assigning an
entry to a variable copies its key and value. Removing a box from the last
list releases that edge without invalidating a retained copy.

### Host budgets

Set native execution budgets on the session. A compiled script can run with
different policies in different sessions. Each field defaults to `None`
(unlimited by the host). `Some(0)` permits zero. The numbers below are an
example policy a host might choose.

```rust
use pwsh_runtime::{ExecutionLimits, Session};

let mut session = Session::default();
session.set_execution_limits(ExecutionLimits {
    heap_bytes: Some(16 * 1024 * 1024),
    collection_items: Some(50_000),
    string_units: Some(250_000),
    big_integer_bits: Some(16_384),
    call_depth: Some(100),
    steps: Some(500_000),
});
assert_eq!(session.execution_limits().call_depth, Some(100));
session.set_execution_limits(ExecutionLimits::default());
```

| Field              | What counts                                                                                                                                                                                             |
| ------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `heap_bytes`       | Aggregate native storage across active script scopes, session objects, cached cultures and retained results.                                                                                            |
| `collection_items` | Elements in one materialization, including captured pipeline records, entries in a dictionary and total new slots across one jagged array construction or cast. Replacing an entry costs no extra slot. |
| `string_units`     | UTF-16 code units per string. A supplementary character uses two.                                                                                                                                       |
| `big_integer_bits` | Magnitude bits per BigInteger. The sign costs no extra bit and zero uses none.                                                                                                                          |
| `call_depth`       | Active PowerShell function calls. A pipeline stage alone uses no call slot.                                                                                                                             |
| `steps`            | Interpreter dispatches at cancellation points, reset for each script execution. A dispatch can evaluate a whole expression or call a method.                                                            |

A breach stops the run with `pwsh_engine::Error::ResourceLimit`. The error
identifies the resource, configured limit and source span. A retained method
uses the current value budgets when invoked. Values already delivered to
the host and mutations completed before the error remain visible.

A streamed range can produce many records without allocating an array.
Use `CompiledScript::execute_until` for cancellation, or stop at the sink.

#### What the heap budget measures

Use `Session::heap_bytes()` between runs and `Frame::heap_bytes()` in a sink.
To measure active scopes without imposing a smaller ceiling, set
`heap_bytes` to `Some(usize::MAX)`. With metering disabled the frame reports
only session storage and the current output field separator.
The engine checks the combined charge during script execution and bound
method calls. Lowering a limit leaves existing values intact. If those values
already exceed the new limit, release retained results and call
`Session::collect()`, clear unneeded culture cache entries or raise the limit
before running more code. With metering enabled the engine collects
unreachable objects at dispatch points, including cycles.

The charge includes occupied slots, container backing storage including
spare vector capacity, variable tables, captured records and live operands.
Aliases share the charge for their payload. Strings use the larger of UTF-8
and UTF-16 storage for text, and BigIntegers use their significant machine
words. A shared type graph costs one charge per distinct node. Materializing
its expanded name costs the resulting string size. A zero budget still
permits streaming inline scalars.

This is a logical byte count. Free slots, collector and accounting metadata,
temporary Rust scratch buffers, parsed and compiled code, host allocations
and external library memory fall outside it. Direct host frame operations
can allocate independently. Their session objects count on the next run.
Use process controls for a hard memory ceiling.

### Parsing and binding

Source parsing and managed type binding each have independent, optional
budgets. All fields default to `None`. A zero limit permits zero use of
that resource. For example, a host can set the following policy.

```rust
use pwsh_ast::ParseLimits;
use pwsh_runtime::{ManagedBindingLimits, Session};

let mut session = Session::default();
session.set_parse_limits(ParseLimits {
    input_bytes: Some(1_000_000),
    grammar_depth: Some(256),
    type_depth: Some(128),
});
session.set_managed_binding_limits(ManagedBindingLimits {
    input_bytes: Some(16_384),
    depth: Some(128),
    nodes: Some(512),
});
```

The engine applies the session's parse limits before it emits any records
from a source string. Use `CompiledScript::parse_with_limits` when compiling
separately. Reusing compiled code skips parsing. The standalone AST parser
offers `pwsh_ast::parse_with_limits`. A grammar depth counts nested productions,
including string substitutions. A type depth counts the longest path through
generic arguments and arrays, including the leaf.

Managed binding counts UTF-8 bytes and type nodes across the names in a
binding operation. A lookup counts the name it receives, including a canonical
CLR name when the engine looks up a property of a type. With assemblies
loaded, an unsuccessful managed lookup also consumes its lookup budget
before falling back to native types. Siblings contribute to the node count independently
and share the same depth. Use `Frame::try_managed_type_name` and
`Frame::try_managed_full_name` to distinguish a binding limit from a lookup
miss. The engine reports either kind of budget failure as
`Error::ResourceLimit`. Changing these budgets leaves VM instruction and
call limits unchanged.

The structural parser and formatter have separate `ParseLimits` for input
bytes, open delimiters and retained diagnostics. They have no default cap.

### Bounds that remain

- CLR representability still applies. Arrays have at most 32 dimensions and
  `Array::MAX_LENGTH` slots. Strings have at most `0x3fff_ffdf` UTF-16 units.
  Numeric format precision accepts at most 999,999,999. These checks are
  independent of the session policy.
- For jagged arrays, each layer has its own rank. The source parser
  [accepts types beyond PowerShell's 200-layer check](../../docs/powershell-quirks.md#jagged-array-depth).
  The optional host type depth budget applies across layers.
- The collection trigger and the UTF-16 scratch buffer cache affect reuse
  and retention. Values larger than a cache slot still work.
- Managed calls have separate interpreter budgets configured below.

## Managed assemblies

A host registers trusted PE images with `Session::load_assembly`. The session
resolves dependencies from those images by simple assembly name. Register
each dependency before calling code that needs it. Duplicate assembly names
and conflicting public type names are rejected. The session owns the metadata,
static fields and initialization state until it is dropped.

```rust
use pwsh_runtime::{ManagedError, Session, Value};

fn run_example(image: &[u8]) -> Result<Option<Value>, ManagedError> {
    let mut session = Session::default();
    let name = session.load_assembly(image)?;
    let result = session.frame().run_entry_point(&name, &["hello", "world"])?;
    let console = session.take_managed_console();
    assert_eq!(String::from_utf16_lossy(&console).trim_end(), "hello2");
    Ok(result)
}

let image = include_bytes!("../pwsh-engine/tests/managed/Fixture.dll");
assert_eq!(run_example(image).unwrap(), Some(Value::Int32(7)));
```

After registration, scripts evaluated by `pwsh_engine::run` can use the public
types by name. These calls use the same session as the entry point.

```powershell
$c = [Example.Counter]::new(2)
$c.Twice(5)                        # 9
$c.Step = 7
$apply = $c.Apply
$apply.Invoke(3)                   # 10
[Example.Demo]::Identity[int](17)  # 17
```

`Frame::invoke_managed` accepts a type or instance, method name, optional
generic type names and argument values. Use `Frame::retain` before returning
an object across a frame boundary. Console output is buffered separately as
UTF-16. Drain it with `Session::take_managed_console`. A void result emits no
pipeline record. A managed null returns `Some(Value::Null)`.

The Rust crates `hao` and `hao-vm` decode ECMA-335 metadata and execute CIL.
The interpreter handles branching, virtual and interface dispatch, closed
generic calls, static initialization and exception handlers. Framework
methods run through Rust implementations. The host supplies the session clock,
local offset, processor count, platform newline and random GUID bytes.
`Session::set_managed_limits` controls instruction count, call depth, array
length and interpreter allocation budget per call. The console buffer is
capped at the configured heap byte limit.

An assembly can also encode types directly in its metadata. The pinned
dependencies have independent limits on that path. In a C# probe with
`typeof(int[][]...).ToString()`, `hao-vm` 0.0.7 could name 32 vector layers
and returned an unsupported operation at 33. A pass-through method still
worked at 63. At 64 layers plus the element type, the `hao` 0.0.27 signature
reader rejected the image with `Recursion limit reached.` These checks
are internal to the dependencies. The session's binding budget controls
the type names supplied by the host or script.

Use trusted images. The interpreter limits do not sandbox the process.
Native imports, filesystem access and installed framework probing are disabled.
A call outside the interpreter's implemented instructions, framework methods
or value conversions returns a managed error. Check errors before using results.
Changes made before an exception, including array writes, can remain visible.

The session tracks CIL instances, arrays, delegates, streams and mutable
collections. At collection it follows references from static fields and live
PowerShell handles, then disconnects unreachable cycles. Calls share one
PowerShell handle for aliases of an exported object. Typed arrays synchronize
by identity on each crossing, including exceptional returns.

The [integration tests](../pwsh-engine/tests/managed.rs) use two small compiled
images. Rebuild them from the adjacent C# sources with `make runtime-oracles`.
See [Upgrading PowerShell](../../docs/oracles.md#upgrading-powershell) for the shared pin and full refresh. Ordinary tests use the
checked-in images directly with no PowerShell or .NET installation.

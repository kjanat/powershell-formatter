# PowerShell values

A single-threaded Rust host owns a `Session`. A `Frame` borrows it for one run.
This crate supplies storage. Parsing and evaluation live outside the value layer.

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

## Equality and identity

- `Output` models one emission opportunity. `None` emits nothing and
  `Some(Value::Null)` emits a null record. Assigning a pipeline with no
  success records stores `Value::AutomationNull`. Reading that value back
  into the pipeline emits nothing, even when it came through an array.
- Scalars live inline. Equality requires the same variant. Floats use Rust
  IEEE comparisons and decimals compare sign, coefficient and scale exactly.
  Immutable strings share storage and compare by case-sensitive contents.
  PowerShell operator coercion belongs to the evaluator.
- `DateTime::new` checks the range of 100 ns ticks. The execution host
  uses UTC for local time. An explicit offset or `Z` converts to local time
  and retains `DateTimeKind::Local`. A missing zone stays unspecified.
  Storage preserves the kind. CLR equality and hashing use ticks alone.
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
  String keys use single-character Unicode uppercase
  mappings without normalization, expansion or culture-specific collation.
  Valid UTF-16 pairs participate as a single character. Unpaired surrogates
  compare by their exact code unit. Dotless `ı` and long `ſ` remain distinct
  from ASCII `I` and `S`. Unordered dictionaries preserve the original spelling.
  In an ordered dictionary, assigning by key updates the spelling in the
  ordered list. Assigning by integer position keeps it unchanged.
  Dictionary `CopyTo` reads the original spelling from the lookup table.
  The keys and values views enumerate the visible list.
  Both forms use linear lookup. Only ordered dictionaries promise insertion order.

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
remain usable independently.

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
| Object        |    40 |
| Optional slot |    64 |

Sizes exclude payload buffers and root tokens and depend on compiler and target.

The `borrowed_entry_search` benchmark looks for the last integer key and value
in an ordered list. Divan reported zero allocations per search at 1, 64 and
1,024 entries. The iterator borrows the pairs and stops at the first match.
Comparing nested boxed entries can allocate a worklist and a set of visited pairs.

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

A variable passed by `[ref]` shares a traced cell with the caller. A retained
reference can keep the value alive after the variable leaves scope. A cursor
keeps its source and current item reachable. A range retains its parent list
and checks its version before access. Ordered dictionary views share the
backing list. A shallow list copy shares boxed entries, while assigning an
entry to a variable copies its key and value. Removing a box from the last
list releases that edge without invalidating a retained copy.

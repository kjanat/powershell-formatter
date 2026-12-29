# PowerShell values

A single-threaded Rust host owns a [Session]. A [Frame] borrows it for one run.
This crate supplies storage. Parsing and evaluation live outside the value layer.

```rust
use pwsh_runtime::{Object, Order, Session, Value};

let mut session = Session::default();
let returned = {
    let mut frame = session.frame();
    let a = frame.dictionary(Order::Unordered);
    let b = a;
    frame.set(b, "answer", Value::Int32(42))?;
    frame.set(a, "self", Value::Object(a))?;
    frame.retain(Value::Object(a))?
};
let Value::Object(id) = *returned.value() else { unreachable!() };
let Object::Dictionary(map) = session.inspect(id)? else { unreachable!() };
assert_eq!(map.get("Answer"), Some(&Value::Int32(42)));
drop(returned);
session.collect();
assert_eq!(session.live_objects(), 0);
# Ok::<(), pwsh_runtime::Error>(())
```

## Equality and identity

- [Output] models one emission opportunity. `None` emits nothing and
  `Some(Value::Null)` emits a null record.
- Scalars live inline. Equality requires the same variant. Floats use Rust
  IEEE comparisons and decimals compare sign, coefficient and scale exactly.
  Immutable strings share storage and compare by case-sensitive contents.
  PowerShell operator coercion belongs to the evaluator.
- Fixed-length, heterogeneous arrays and string-key dictionaries compare by
  identity. Copying a handle aliases the same object. Debug output prints
  handles at edges, so a cycle never triggers recursive formatting.
- Dictionary lookup compares characters using single-character Unicode uppercase
  mappings without normalization or expansion. This is a limited case policy,
  with no culture-specific collation. Updates preserve the first spelling.
  Both forms use linear lookup. Only ordered dictionaries promise insertion order.

## Ownership and collection

A temporary arena can cheaply discard a run's scratch data, but a returned
graph would need copying or would pin the arena. Instead, the session owns
reusable slots. A handle carries an index and a fresh process-wide generation.
Moving the slot buffer preserves identity. Access, mutation and root registration
reject foreign and expired handles. Generation exhaustion stops allocation
before any ID repeats.

Plain handles are weak. Allocation never triggers collection. For a long run,
call [Frame::collect] at a safe point with every live script root, including
temporaries and parameters from suspended calls. Omitting a root can invalidate it.
Dropping the frame on return, error, cancellation or unwinding collects with
no script roots. A host should use [Frame::retain] for escaping values, including
any session variables it wants to keep between runs.

A [Retained] object holds a reference-counted root token. The slot holds a weak
token and container edges hold only handles. Cloning the root extends its lifetime.
After the last root drops, use [Session::collect] or wait for the next frame exit.
Dropping the session invalidates even retained object handles. Scalars and strings
remain usable independently.

Reference counting the edges would leak cycles. The collector iteratively marks
reachable objects once, then sweeps unmarked slots, releasing their payloads.
Time scales with the slot high-water mark, roots and reachable edges. Slot and
work buffers retain capacity for reuse. A run without intermediate collections
can grow until frame exit.

## Measurements

```sh
cargo test --locked --offline -p pwsh-runtime steady_state -- --nocapture
cargo bench --locked --offline -p pwsh-runtime --bench values
```

On x86-64 Linux with Rust 1.101, Divan measured zero allocations per Int32
clone and equality check. Constructing the control string allocated once
(24 bytes). Value occupied 24 bytes, Handle 16, Retained 32, Object 32 and
each optional slot 48, excluding payload buffers and root tokens. These sizes
depend on the target and compiler.

Across 10,000 iterations in one session, a retained dictionary and array
referencing each other occupied two slots. Every release and collection left
zero live objects, and the slot count stayed at two. The test measures slot reuse.

use divan::AllocProfiler;
use divan::Bencher;
use divan::black_box;
use pwsh_runtime::Decimal;
use pwsh_runtime::Session;
use pwsh_runtime::Value;

#[global_allocator]
static ALLOC: AllocProfiler = AllocProfiler::system();

fn main() {
    divan::main();
}

macro_rules! scalar {
    ($name:ident, $expr:expr) => {
        mod $name {
            use super::*;

            #[divan::bench]
            fn construct() -> Value {
                $expr
            }

            #[divan::bench]
            fn copy(bencher: Bencher) {
                let value = construct();
                bencher.bench_local(|| black_box(&value).clone());
            }

            #[divan::bench]
            fn equal(bencher: Bencher) {
                let a = construct();
                let b = construct();
                bencher.bench_local(|| black_box(&a) == black_box(&b));
            }
        }
    };
}

scalar!(null, Value::Null);
scalar!(boolean, Value::Boolean(black_box(true)));
scalar!(byte, Value::Byte(black_box(42)));
scalar!(sbyte, Value::SByte(black_box(42)));
scalar!(int16, Value::Int16(black_box(42)));
scalar!(uint16, Value::UInt16(black_box(42)));
scalar!(int32, Value::Int32(black_box(42)));
scalar!(uint32, Value::UInt32(black_box(42)));
scalar!(int64, Value::Int64(black_box(42)));
scalar!(uint64, Value::UInt64(black_box(42)));
scalar!(single, Value::Single(black_box(1.25)));
scalar!(double, Value::Double(black_box(1.25)));
scalar!(
    decimal,
    Value::Decimal(Decimal::new(black_box([125, 0, 0]), false, 2).unwrap())
);
scalar!(string, Value::String(black_box("answer").into()));

// Identical lifetimes: one two-array cycle escapes alongside N dead pairs.
// An arena retains all arrays while a returned index is in use. The session
// traces the returned handle and frees the other payloads at frame exit.
#[divan::bench(args = [0, 64, 1024])]
fn pinned_arena(pairs: usize) {
    let mut arena = Vec::new();
    for _ in 0..=pairs {
        let i = arena.len();
        arena.push(vec![i + 1]);
        arena.push(vec![i]);
    }
    let returned = black_box((arena, 0usize));
    assert_eq!(returned.0.len(), 2 * (pairs + 1));
}

#[divan::bench(args = [0, 64, 1024])]
fn traced_session(pairs: usize) {
    let mut session = Session::default();
    let mut frame = session.frame();
    let mut returned = None;
    for _ in 0..=pairs {
        let a = frame.array(vec![Value::Null]).unwrap();
        let b = frame.array(vec![Value::Object(a)]).unwrap();
        frame.replace(a, 0, Value::Object(b)).unwrap();
        if returned.is_none() {
            returned = Some(frame.retain(Value::Object(a)).unwrap());
        }
    }
    drop(frame);
    assert_eq!(session.live_objects(), 2);
    drop(black_box(returned));
}

#[divan::bench(args = [1, 64, 1024])]
fn borrowed_entry_search(bencher: Bencher, count: usize) {
    let mut session = Session::default();
    let mut frame = session.frame();
    let dictionary = frame.dictionary(pwsh_runtime::Order::Ordered);
    for i in 0..count {
        frame
            .set_key(dictionary, Value::Int32(i as i32), Value::Int32(1))
            .unwrap();
    }
    let entries = frame
        .view(dictionary, pwsh_runtime::ViewKind::Entries)
        .unwrap();
    let query = Value::Object(
        frame
            .entry(Value::Int32(count as i32 - 1), Value::Int32(1))
            .unwrap(),
    );
    bencher.bench_local(|| {
        frame
            .list_matches(entries, black_box(&query))
            .unwrap()
            .position(std::convert::identity)
    });
}

#[divan::bench(args = [1, 64, 1024, 8192])]
fn dictionary_lookup(bencher: Bencher, count: usize) {
    let mut session = Session::default();
    let mut frame = session.frame();
    let h = frame.dictionary(pwsh_runtime::Order::Unordered);
    for i in 0..count {
        frame
            .set(h, &format!("item{i}"), Value::Int32(i as i32))
            .unwrap();
    }
    let pwsh_runtime::Object::Dictionary(d) = frame.inspect(h).unwrap() else {
        unreachable!()
    };
    let key = format!("ITEM{}", count - 1);
    assert_eq!(d.get(&key), Some(&Value::Int32(count as i32 - 1)));
    bencher.bench_local(|| d.get(black_box(&key)));
}

#[divan::bench(args = [1, 64, 1024, 8192])]
fn dictionary_build(count: usize) {
    let mut session = Session::default();
    let mut frame = session.frame();
    let h = frame.dictionary(pwsh_runtime::Order::Unordered);
    for i in 0..count {
        frame
            .set_key(h, Value::Int32(i as i32), Value::Null)
            .unwrap();
    }
    black_box(frame.inspect(h).unwrap());
}

#[divan::bench(args = [1, 64, 1024, 8192])]
fn detached_ordered_update(bencher: Bencher, count: usize) {
    let mut session = Session::default();
    let mut frame = session.frame();
    let h = frame.dictionary(pwsh_runtime::Order::Ordered);
    for i in 0..count {
        frame
            .set(h, &format!("item{i}"), Value::Int32(i as i32))
            .unwrap();
    }
    let key = Value::String(format!("ITEM{}", count - 1).into());
    frame.set_key(h, key.clone(), Value::Null).unwrap();
    bencher.bench_local(|| {
        frame
            .set_key(h, black_box(key.clone()), Value::Null)
            .unwrap()
    });
}

#[divan::bench(args = [1, 64, 1024, 8192])]
fn boxed_key_lookup(bencher: Bencher, count: usize) {
    let mut session = Session::default();
    let mut frame = session.frame();
    let h = frame.dictionary(pwsh_runtime::Order::Unordered);
    for i in 0..count {
        let key = frame.entry(Value::Int32(i as i32), Value::Null).unwrap();
        frame
            .set_key(h, Value::Object(key), Value::Boolean(true))
            .unwrap();
    }
    let probe = Value::Object(
        frame
            .entry(Value::Int32(count as i32 - 1), Value::Null)
            .unwrap(),
    );
    let pwsh_runtime::Object::Dictionary(d) = frame.inspect(h).unwrap() else {
        unreachable!()
    };
    assert_eq!(d.get_key(frame.key(&probe)), Some(&Value::Boolean(true)));
    bencher.bench_local(|| d.get_key(frame.key(black_box(&probe))));
}

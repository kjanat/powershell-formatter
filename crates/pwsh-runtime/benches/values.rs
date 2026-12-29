use divan::AllocProfiler;
use divan::black_box;
use pwsh_runtime::Value;

#[global_allocator]
static ALLOC: AllocProfiler = AllocProfiler::system();

fn main() {
    divan::main();
}

#[divan::bench]
fn scalar_copy() -> Value {
    black_box(&Value::Int32(42)).clone()
}

#[divan::bench]
fn scalar_equal() -> bool {
    black_box(Value::Int32(42)) == black_box(Value::Int32(42))
}

#[divan::bench]
fn string_control() -> Value {
    Value::String(black_box("answer").into())
}

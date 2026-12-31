use pwsh_engine::Error;
use pwsh_engine::Resource;
use pwsh_runtime::ExecutionLimits;
use pwsh_runtime::Session;
use pwsh_runtime::Value;
use std::ops::ControlFlow::Continue;

fn evaluate(source: &str, bits: Option<u64>) -> Result<Vec<Value>, Error> {
    let mut session = Session::default();
    if let Some(limit) = bits {
        session.set_execution_limits(ExecutionLimits {
            big_integer_bits: Some(limit),
            ..Default::default()
        });
    }
    let mut values = Vec::new();
    let flow = pwsh_engine::run(&mut session, source, |record| {
        values.push(record.value().clone());
        Continue(())
    })?;
    assert_eq!(flow, Continue(()));
    Ok(values)
}

fn assert_limit(source: &str, bits: u64) {
    let Error::ResourceLimit {
        resource: Resource::BigIntegerBits,
        limit,
        span,
    } = evaluate(source, Some(bits)).unwrap_err()
    else {
        panic!("expected BigInteger bit limit for {source}")
    };
    assert_eq!(limit, bits);
    assert_eq!(span.text(source), source);
}

#[test]
fn default_session_allows_more_than_a_megabit() {
    // Twenty squarings of two yield 2^(2^20). Inspect the binary magnitude
    // directly so the test never has to format hundreds of thousands of digits.
    let source = format!(
        "$x = 2n; {} $x; $x -eq $x; 0 -eq $x",
        "$x = $x * $x;".repeat(20)
    );
    let values = evaluate(&source, None).unwrap();
    let [
        Value::BigInteger(n),
        Value::Boolean(true),
        Value::Boolean(false),
    ] = values.as_slice()
    else {
        panic!("expected a BigInteger and two scalar comparisons")
    };
    assert_eq!(n.bits(), 1_048_577);
    assert_eq!(n.trailing_zeros(), Some(1_048_576));
}

#[test]
fn product_limit_checks_the_exact_magnitude() {
    // Both 5*3 and 6*3 multiply a three-bit value by a two-bit value.
    // Only the second product needs a fifth bit.
    let actual = evaluate("5n * 3n; -5n * 3n; 15n * 0n; 0n * 15n", Some(4)).unwrap();
    assert_eq!(actual, evaluate("15n; -15n; 0n; 0n", None).unwrap());
    assert_limit("6n * 3n", 4);
    assert_limit("-6n * 3n", 4);
    assert_limit("15n * 15n", 4);
}

#[test]
fn other_operators_check_results_and_allow_zero() {
    let actual = evaluate("15n - 15n; 15n + -15n; 15n / 2; 15n % 2", Some(4)).unwrap();
    assert_eq!(actual, evaluate("0n; 0n; 7n; 1n", None).unwrap());
    assert_limit("15n + 1", 4);
    assert_limit("-8n - 8n", 4);
    assert_limit("16 / 1n", 4);
    assert_eq!(
        evaluate("0n * 0n; 0n * 42", Some(0)).unwrap(),
        evaluate("0n; 0n", None).unwrap()
    );
    assert_limit("0n + 1", 0);
}

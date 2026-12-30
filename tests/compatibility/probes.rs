//! Fixed Rust-only probes. Parser, formatter and corpus fixtures never reach
//! the execution engine. A returned type is an observation, not a parity claim.
use super::Outcome;
use pwsh_engine::Error;
use pwsh_engine::Event;
use pwsh_formatter::FormatOptions;
use pwsh_formatter::format;
use pwsh_parser::Operator;
use pwsh_runtime::Object;
use pwsh_runtime::Session;
use pwsh_runtime::Value;
use serde_json::json;
use std::collections::BTreeMap;
use std::ops::ControlFlow;
use std::path::Path;

fn example(op: Operator) -> String {
    use Operator::*;
    match op {
        AndAnd => "echo 1 && echo 2",
        OrOr => "echo 1 || echo 2",
        Ampersand => "& { 1 }",
        Pipe => "1 | ForEach-Object { $_ }",
        Comma => "1,2",
        MinusMinus => "$x = 2; $x--",
        PlusPlus => "$x = 2; $x++",
        DotDot => "1..2",
        ColonColon => "[int]::MaxValue",
        Dot => "'abc'.Length",
        Exclaim => "!$true",
        Multiply => "2 * 3",
        Divide => "6 / 2",
        Rem => "5 % 2",
        Plus => "1 + 2",
        Minus => "2 - 1",
        Equals => "$x = 2; $x",
        PlusEquals => "$x = 2; $x += 1",
        MinusEquals => "$x = 2; $x -= 1",
        MultiplyEquals => "$x = 2; $x *= 2",
        DivideEquals => "$x = 2; $x /= 2",
        RemainderEquals => "$x = 2; $x %= 2",
        Redirection => "echo 1 2>&1",
        RedirectInStd => "echo < input",
        Format => "'x{0}' -f 1",
        Not => "-not $true",
        Bnot => "-bnot 1",
        Join => "'a','b' -join ','",
        Is => "1 -is [int]",
        IsNot => "1 -isnot [int]",
        As => "1 -as [int]",
        Colon | QuestionMark => "$true ? 1 : 2",
        QuestionQuestionEquals => "$x ??= 1",
        QuestionQuestion => "$null ?? 1",
        QuestionDot => "${x}?.Length",
        QuestionLBracket => "${x}?[0]",
        _ => return format!("2 -{} 1", op.name().to_ascii_lowercase()),
    }
    .into()
}

// Preserve left/right order and include value-sensitive alternatives for
// strings and numbers. These expressions are deliberately small and pure.
const OPERANDS: &[(&str, &str)] = &[
    ("Null", "$null"),
    ("Boolean", "$true"),
    ("SByte", "1y"),
    ("Byte", "1uy"),
    ("Int16", "1s"),
    ("UInt16", "1us"),
    ("Int32", "2"),
    ("Negative", "(-1)"),
    ("Zero", "0"),
    ("UInt32", "2u"),
    ("Int64", "2L"),
    ("UInt64", "2ul"),
    ("Single", "[single]1.5"),
    ("Double", "1.5"),
    ("Decimal", "1.5d"),
    ("Char", "[char]'A'"),
    ("Text", "'a'"),
    ("Digits", "'2'"),
    ("Array", "(1,2)"),
    ("Hashtable", "@{a=1}"),
    ("Ordered", "[ordered]@{a=1}"),
];

fn observe(session: &mut Session, source: &str) -> String {
    let mut output = vec![];
    let result = pwsh_engine::execute(session, source, &[], |frame, event| {
        let ty = match event {
            Event::Success(value) => match value.value() {
                Value::Null => "Null",
                Value::Object(handle) => match frame.inspect(*handle).unwrap() {
                    Object::Array(_) => "Array",
                    Object::Dictionary(_) => "Dictionary",
                    other => panic!("{source}: unexpected object {other:?}"),
                },
                value => value
                    .scalar_type()
                    .unwrap_or_else(|| panic!("{source}: unexpected value {value:?}")),
            },
            Event::Error(_) => "Error",
            other => panic!("{source}: unexpected event {other:?}"),
        };
        output.push(ty);
        ControlFlow::Continue(())
    });
    match result {
        Ok(ControlFlow::Continue(())) if output.is_empty() => "Silent".into(),
        Ok(ControlFlow::Continue(())) if output.contains(&"Error") => "Error".into(),
        Ok(ControlFlow::Continue(())) if output.len() == 1 => output[0].into(),
        Ok(ControlFlow::Continue(())) => "Multiple".into(),
        Err(Error::Unsupported(_)) => "Unsupported".into(),
        Err(Error::Parse(_)) => "Invalid".into(),
        other => panic!("{source}: unexpected result {other:?}"),
    }
}

fn operator(session: &mut Session, op: Operator, source: &str) -> serde_json::Value {
    let scanned = pwsh_parser::tokenize(source);
    let token = scanned
        .tokens
        .iter()
        .find(|t| t.operator(source) == Some(op))
        .unwrap_or_else(|| panic!("{op:?} missing from {source}"));
    let spelling = token.span.text(source);
    let parsed = pwsh_ast::parse(source).is_valid();
    let options = FormatOptions::default();
    let formatted = format(source, &options);
    let stable = formatted.formatted && {
        let again = format(&formatted.text, &options);
        again.formatted && again.text == formatted.text
    };
    let result = observe(session, source);
    json!({"kind":op.name(),"spelling":spelling,"source":source,"parsed":parsed,
        "format":if !formatted.formatted {"Skipped"} else if stable {"Stable"} else {"Unstable"},
        "result":result})
}

pub(super) fn report(dir: &Path, native: &BTreeMap<&str, Outcome>) {
    let mut session = Session::default();
    let mut operators = vec![];
    for &op in Operator::ALL {
        let source = example(op);
        operators.push(operator(&mut session, op, &source));
        // Unprefixed comparison operators share a kind with their -i spellings.
        if let Some(word) = source.strip_prefix("2 -i") {
            operators.push(operator(&mut session, op, &format!("2 -{word}")));
        }
    }
    for (op, source) in [
        (Operator::Plus, "+ (2)"),
        (Operator::Minus, "- (2)"),
        (Operator::PlusPlus, "$x = 2; ++$x"),
        (Operator::MinusMinus, "$x = 2; --$x"),
        (Operator::Join, "-join ('a','b')"),
        (Operator::Isplit, "-split 'a b'"),
    ] {
        operators.push(operator(&mut session, op, source));
    }
    let mut unary = BTreeMap::new();
    for op in ["+", "-", "!", "-not"] {
        let row: Vec<_> = OPERANDS
            .iter()
            .map(|(_, value)| observe(&mut session, &format!("{op} ({value})")))
            .collect();
        unary.insert(op, row);
    }
    let mut grids = BTreeMap::new();
    for op in [
        "+", "-", "*", "/", "%", "..", "-eq", "-ne", "-lt", "-le", "-gt", "-ge", "-ceq", "-cne",
        "-clt", "-cle", "-cgt", "-cge",
    ] {
        let mut rows = vec![];
        for (_, left) in OPERANDS {
            let mut row = vec![];
            for (_, right) in OPERANDS {
                let source = format!("({left}) {op} ({right})");
                let result = observe(&mut session, &source);
                assert_ne!(result, "Invalid", "{source}");
                row.push(result);
            }
            rows.push(row);
        }
        grids.insert(op, rows);
    }
    let cases: BTreeMap<_, _> = native
        .iter()
        .map(|(id, outcome)| {
            (
                *id,
                match outcome {
                    Outcome::Match => "match",
                    Outcome::Mismatch(_) => "mismatch",
                    Outcome::Unimplemented => "unimplemented",
                },
            )
        })
        .collect();
    let data = json!({"operators":operators,"operands":OPERANDS,"unary":unary,"grids":grids,"cases":cases});
    std::fs::write(dir.join("engine.json"), serde_json::to_vec(&data).unwrap()).unwrap();
}

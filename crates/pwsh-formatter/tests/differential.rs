//! Live checks use only the PowerShell parser. They never run sample programs.
#[path = "../../../tests/powershell-oracle/compare.rs"]
mod projection;
#[path = "../../../tests/powershell-oracle/token_categories.rs"]
mod token_categories;
#[path = "differential/upstream.rs"]
mod upstream;
use pwsh_formatter::FormatOptions;
use pwsh_formatter::format;
use serde_json::Value;
use std::io::BufRead;
use std::io::BufReader;
use std::io::Write;
use std::process::Child;
use std::process::ChildStdout;
use std::process::Command;
use std::process::Stdio;

struct Reference {
    child: Child,
    reader: BufReader<ChildStdout>,
}

impl Reference {
    fn start() -> Self {
        Self::worker("pwsh", &["../../tests/powershell-oracle/reference.ps1"])
    }

    fn worker(executable: &str, args: &[&str]) -> Self {
        let mut child = Command::new(executable)
            .args(["-NoProfile", "-NonInteractive", "-File"])
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let reader = BufReader::new(child.stdout.take().unwrap());
        Self { child, reader }
    }

    fn read(&mut self) -> Value {
        let mut line = String::new();
        if self.reader.read_line(&mut line).unwrap() == 0 {
            panic!(
                "PowerShell probe exited early: {}",
                self.child.wait().unwrap()
            );
        }
        serde_json::from_str(&line).expect("invalid PowerShell response")
    }

    fn project(&mut self, source: &str) -> Value {
        let input = self.child.stdin.as_mut().unwrap();
        writeln!(input, "{}", serde_json::to_string(source).unwrap()).unwrap();
        let result = self.read();
        assert_eq!(result["source"], source);
        result
    }

    fn parse(&mut self, source: &str) -> Value {
        let mut result = self.project(source);
        let mut stream = self.read();
        result["normalized"] = stream["tokens"].take();
        result
    }
}

impl Drop for Reference {
    fn drop(&mut self) {
        drop(self.child.stdin.take());
        let _ = self.child.wait();
    }
}

// Formatting moves source coordinates. Keep every other AST field, including
// names, literal values, operators, child order and recovery flags.
fn without_positions(value: &mut Value) {
    match value {
        Value::Array(items) => items.iter_mut().for_each(without_positions),
        Value::Object(fields) => {
            fields.remove("extent");
            fields.remove("ErrorPosition");
            fields.values_mut().for_each(without_positions);
        }
        _ => {}
    }
}

fn check_format(
    reference: &mut Reference,
    source: &str,
    mut before: Value,
) -> Result<(), (&'static str, String)> {
    let opts = FormatOptions::default();
    let result = format(source, &opts);
    if result != format(source, &opts) {
        return Err(("nondeterministic output", result.text));
    }
    if !result.formatted && result.text != source {
        return Err(("declined input changed", result.text));
    }
    if format(&result.text, &opts).text != result.text {
        return Err(("second pass changed output", result.text));
    }
    let mut after = reference.parse(&result.text);
    for (field, reason) in [("errors", "diagnostics changed"), ("ast", "syntax changed")] {
        without_positions(&mut before[field]);
        without_positions(&mut after[field]);
        projection::compare(field, &before[field], &after[field])
            .map_err(|detail| (reason, detail))?;
    }
    Ok(())
}

#[test]
#[ignore = "run make oracle-audit"]
fn syntax_and_recovery_survive_formatting() {
    let mut reference = Reference::start();
    for source in [
        "$x=2+3*4",
        "Write-Output 2+2",
        "Write-Output (2+2)",
        "1..5 | ForEach-Object { $_ * 2 }",
        "if ($x) {",
        "$(",
        "[Foo()]",
        "function f(",
    ] {
        let before = reference.parse(source);
        check_format(&mut reference, source, before)
            .unwrap_or_else(|(reason, detail)| panic!("{reason}: {detail} on {source:?}"));
    }
}

// A fixed algorithm and integer widths keep each seed portable across targets.
struct Generator(u64);

impl Generator {
    fn choose(&mut self, values: &[&'static str]) -> &'static str {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1);
        values[(self.0 >> 32) as usize % values.len()]
    }

    fn expression(&mut self, depth: usize) -> String {
        if depth == 0 {
            return self.choose(&["1", "2", "42", "$x", "$y", "7"]).to_owned();
        }
        let left = self.expression(depth - 1);
        let op = self.choose(&["+", "-", "*", "-eq"]);
        let right = self.expression(depth - 1);
        format!("({left} {op} {right})")
    }

    fn program(&mut self, index: usize) -> String {
        let expr = self.expression(1 + index / 8 % 3);
        let arg = self.choose(&["2+2", "1..5", "'é🎉'", "$x"]);
        match index % 8 {
            0 => format!("$x={expr}"),
            1 => format!("Write-Output {arg}"),
            2 => format!("Write-Output {expr} | Out-String"),
            3 => format!("if {expr} {{ Write-Output {arg} }}"),
            4 => format!("$x=@({expr},1)"),
            5 => format!("Write-Output ({expr}"),
            6 => format!("if {expr} {{"),
            _ => format!("$x = {expr} +"),
        }
    }
}

fn token_diff(source: &str, before: &Value) -> Option<(&'static str, String)> {
    let utf16 = |offset| source[..offset].encode_utf16().count() as u64;
    let actual: Vec<_> = pwsh_parser::tokenize(source)
        .tokens
        .iter()
        .filter_map(|t| {
            token_categories::normalize(t.kind)
                .map(|k| (k, t.text(source), utf16(t.span.start), utf16(t.span.end)))
        })
        .collect();
    let expected: Vec<_> = before["normalized"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| {
            (
                t["k"].as_str().unwrap(),
                t["t"].as_str().unwrap(),
                t["start"].as_u64().unwrap(),
                t["end"].as_u64().unwrap(),
            )
        })
        .collect();
    for i in 0..actual.len().max(expected.len()) {
        if actual.get(i) != expected.get(i) {
            return Some((
                "token stream",
                format!(
                    "token {i}, Rust {:?}, PowerShell {:?}",
                    actual.get(i),
                    expected.get(i)
                ),
            ));
        }
    }
    None
}

fn mismatch(
    reference: &mut Reference,
    source: &str,
    invalid: Option<bool>,
) -> Option<(&'static str, String)> {
    let before = reference.parse(source);
    if let Some(invalid) = invalid {
        assert_eq!(
            !before["errors"].as_array().unwrap().is_empty(),
            invalid,
            "generator classification for {source:?}"
        );
    }
    if let Some(diff) = token_diff(source, &before) {
        return Some(diff);
    }
    check_format(reference, source, before).err()
}

// Bounded delta debugging over Unicode scalar values. Never promote a
// smaller example that fails for a different reason.
fn reduce(source: &str, mut reproduces: impl FnMut(&str) -> bool) -> String {
    let mut chars: Vec<_> = source.chars().collect();
    let mut width = chars.len() / 2;
    let mut remaining = 128;
    while width > 0 && remaining > 0 {
        let mut start = 0;
        while start + width <= chars.len() && remaining > 0 {
            let end = start + width;
            let candidate: String = chars[..start].iter().chain(&chars[end..]).collect();
            remaining -= 1;
            if reproduces(&candidate) {
                chars.drain(start..end);
            } else {
                start += 1;
            }
        }
        width /= 2;
    }
    chars.into_iter().collect()
}

const SEED: u64 = 771;
const CASES: usize = 96;

#[test]
fn generation_and_reduction_are_reproducible() {
    let corpus = || {
        let mut generator = Generator(SEED);
        (0..CASES).map(|i| generator.program(i)).collect::<Vec<_>>()
    };
    assert_eq!(corpus(), corpus());
    assert_eq!(reduce("🎉 bad 2+2 tail", |s| s.contains("2+2")), "2+2");
}

fn case_seed() -> u64 {
    std::env::var("PWSH_CASE_SEED").map_or(SEED, |v| v.parse().unwrap())
}

#[test]
#[ignore = "run make oracle-audit"]
fn generated_scanner_and_formatter_parity() {
    let seed = case_seed();
    let mut generator = Generator(seed);
    let mut reference = Reference::start();
    for index in 0..CASES {
        let source = generator.program(index);
        if let Some((class, detail)) = mismatch(&mut reference, &source, Some(index % 8 >= 5)) {
            let minimal = reduce(&source, |candidate| {
                mismatch(&mut reference, candidate, None).is_some_and(|m| m.0 == class)
            });
            panic!(
                "seed {seed}, case {index}, {class}: {detail}\nsource {source:?}\nreduced {minimal:?}"
            );
        }
    }
}

#[test]
#[ignore = "run make oracle-audit"]
fn reducer_preserves_a_token_mismatch() {
    let mut reference = Reference::start();
    // Simulate a scanner that reports the wrong category for integer 42.
    let mut fails = |s: &str| {
        let mut fixture = reference.parse(s);
        let tokens = fixture["normalized"].as_array_mut().unwrap();
        let Some(token) = tokens.iter_mut().find(|t| t["t"] == "42") else {
            return false;
        };
        token["k"] = Value::from("word");
        token_diff(s, &fixture).is_some()
    };
    let original = "$x = (42 + 1)";
    assert!(fails(original));
    assert_eq!(reduce(original, &mut fails), "42");
}

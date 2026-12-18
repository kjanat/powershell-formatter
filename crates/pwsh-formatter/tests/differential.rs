//! Live checks use only the PowerShell parser. They never run sample programs.
use pwsh_formatter::{FormatOptions, format};
use serde_json::Value;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdout, Command, Stdio};

struct Reference {
    child: Child,
    reader: BufReader<ChildStdout>,
}

impl Reference {
    fn start() -> Self {
        let mut child = Command::new("pwsh")
            .args([
                "-NoProfile",
                "-File",
                "../../tests/powershell-oracle/reference.ps1",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let reader = BufReader::new(child.stdout.take().unwrap());
        Self { child, reader }
    }

    fn parse(&mut self, source: &str) -> Value {
        let input = self.child.stdin.as_mut().unwrap();
        writeln!(input, "{}", serde_json::to_string(source).unwrap()).unwrap();
        let mut line = String::new();
        self.reader.read_line(&mut line).unwrap();
        let result: Value = serde_json::from_str(&line)
            .unwrap_or_else(|e| panic!("PowerShell response for {source:?}: {e}"));
        assert_eq!(result["source"], source);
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
) -> Result<(), &'static str> {
    let opts = FormatOptions::default();
    let result = format(source, &opts);
    if result != format(source, &opts) {
        return Err("nondeterministic output");
    }
    if !result.formatted && result.text != source {
        return Err("declined input changed");
    }
    if format(&result.text, &opts).text != result.text {
        return Err("second pass changed output");
    }
    let mut after = reference.parse(&result.text);
    for (field, reason) in [("errors", "diagnostics changed"), ("ast", "syntax changed")] {
        without_positions(&mut before[field]);
        without_positions(&mut after[field]);
        if before[field] != after[field] {
            return Err(reason);
        }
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
            .unwrap_or_else(|reason| panic!("{reason}: {source:?}"));
    }
}

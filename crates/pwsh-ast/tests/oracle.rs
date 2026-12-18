//! The default tests read checked-in data. Only the explicit audit uses fresh fixtures.
use pwsh_ast::{LineIndex, NodeKind, Position};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

const ROOT: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../tests/powershell-oracle/ast"
);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Fixture {
    source: String,
    ast: Value,
    tokens: Vec<Value>,
    errors: Vec<Value>,
}

fn read(name: &str) -> Fixture {
    read_at(Path::new(ROOT), name)
}

fn read_at(root: &Path, name: &str) -> Fixture {
    let path = root.join(format!("fixtures/{name}.json"));
    let data = fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    serde_json::from_slice(&data).unwrap_or_else(|e| panic!("{name}: {e}"))
}

// Compare projected trees without treating absent fields as explicit nulls.
fn compare(path: &str, expected: &Value, actual: &Value) -> Result<(), String> {
    match (expected, actual) {
        (Value::Object(a), Value::Object(b)) => {
            for (key, value) in a {
                let field = format!("{path}.{key}");
                compare(
                    &field,
                    value,
                    b.get(key).ok_or_else(|| format!("{field}: missing"))?,
                )?;
            }
            if let Some(extra) = b.keys().find(|k| !a.contains_key(*k)) {
                return Err(format!("{path}.{extra}: unexpected"));
            }
        }
        (Value::Array(a), Value::Array(b)) => {
            for (i, (left, right)) in a.iter().zip(b).enumerate() {
                compare(&format!("{path}[{i}]"), left, right)?;
            }
            if a.len() != b.len() {
                return Err(format!(
                    "{path}: expected {} items, got {}",
                    a.len(),
                    b.len()
                ));
            }
        }
        _ if expected != actual => {
            return Err(format!("{path}: expected {expected}, got {actual}"));
        }
        _ => {}
    }
    Ok(())
}

#[test]
fn mismatch_identifies_exact_field() {
    let expected = read("arithmetic").ast;
    let mut actual = expected.clone();
    actual["fields"]["EndBlock"]["fields"]["Statements"][0]["fields"]["Operator"] =
        json!("PlusEquals");
    assert_eq!(
        compare("ast", &expected, &actual).unwrap_err(),
        r#"ast.fields.EndBlock.fields.Statements[0].fields.Operator: expected "Equals", got "PlusEquals""#
    );
    assert!(compare("ast", &json!({"Child":null}), &json!({})).is_err());
    assert!(compare("ast", &json!([]), &Value::Null).is_err());
}

fn inventory() -> Value {
    serde_json::from_slice(&fs::read(Path::new(ROOT).join("inventory.json")).unwrap()).unwrap()
}

#[test]
fn rust_kinds_match_public_inventory() {
    let inventory = inventory();
    let names = inventory.as_object().unwrap().keys().collect::<Vec<_>>();
    let mut rust = NodeKind::ALL
        .iter()
        .map(|kind| kind.name())
        .collect::<Vec<_>>();
    rust.sort_unstable();
    assert_eq!(names.len(), 63);
    assert_eq!(names, rust);
}

#[derive(Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Extent {
    start: usize,
    end: usize,
    start_line: u32,
    start_column: u32,
    end_line: u32,
    end_column: u32,
}

impl Extent {
    // Recovery can emit multiple EOF tokens, including inside interpolation.
    // Incomplete-input diagnostics can also point to a synthetic EOF position.
    fn verify_eof(&self, source: &str, lines: &LineIndex) {
        let end = lines.position(source, source.len());
        let extra = self
            .start
            .checked_sub(source.encode_utf16().count())
            .unwrap();
        assert!(matches!(extra, 1 | 2));
        assert_eq!(self.start, self.end);
        assert_eq!((self.start_line, self.end_line), (end.line, end.line));
        assert_eq!(self.start_column, end.column + extra as u32);
        assert_eq!(self.end_column, self.start_column);
    }

    fn verify(&self, source: &str, lines: &LineIndex) {
        // PowerShell uses an all-zero sentinel for implicit nodes without source.
        if self == &Self::default() {
            return;
        }
        assert!(self.start <= self.end);
        for (offset, line, column) in [
            (self.start, self.start_line, self.start_column),
            (self.end, self.end_line, self.end_column),
        ] {
            let position = Position { line, column };
            let byte = lines.offset(source, position);
            assert_eq!(lines.position(source, byte), position);
            assert_eq!(source[..byte].encode_utf16().count(), offset);
        }
    }
}

fn check(value: &Value, inventory: &Value, source: &str, lines: &LineIndex) {
    match value {
        Value::Array(items) => {
            for item in items {
                check(item, inventory, source, lines);
            }
        }
        Value::Object(obj) => {
            if let Some(fields) = obj.get("fields") {
                let kind = value["kind"].as_str().unwrap();
                let schema = inventory[kind]
                    .as_object()
                    .unwrap_or_else(|| panic!("unknown {kind}"));
                assert!(
                    fields.as_object().unwrap().keys().eq(schema.keys()),
                    "{kind}: {fields}"
                );
                assert!(value["extent"].is_object());
            }
            if obj.contains_key("startLine") {
                Extent::deserialize(value).unwrap().verify(source, lines);
            }
            for (key, child) in obj {
                if key == "extent"
                    && (value["kind"] == "EndOfInput" || value["incompleteInput"] == true)
                {
                    let extent = Extent::deserialize(child).unwrap();
                    if value["kind"] == "EndOfInput" || extent.start > source.encode_utf16().count()
                    {
                        extent.verify_eof(source, lines);
                    } else {
                        extent.verify(source, lines);
                    }
                } else {
                    check(child, inventory, source, lines);
                }
            }
        }
        _ => {}
    }
}

fn stems(root: &Path, dir: &str, extension: &str) -> BTreeSet<String> {
    fs::read_dir(root.join(dir))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|ext| ext == extension))
        .map(|p| p.file_stem().unwrap().to_str().unwrap().to_owned())
        .collect()
}

#[test]
fn offline_fixtures_match_inputs_fields_and_utf16_positions() {
    verify_fixtures(Path::new(ROOT), false);
}

#[test]
#[ignore = "generated by make oracle-audit"]
fn extended_oracle_audit() {
    let root = std::env::var_os("PWSH_AUDIT_DIR").expect("run make oracle-audit");
    verify_fixtures(Path::new(&root), true);
}

fn verify_fixtures(root: &Path, audit: bool) {
    let inventory = inventory();
    let inputs = stems(root, "inputs", "ps1");
    assert_eq!(inputs, stems(root, "fixtures", "json"));
    if audit {
        assert!(inputs.len() >= 576, "extended corpus was truncated");
        println!("Checking {} live PowerShell inputs", inputs.len());
    }
    for name in inputs {
        eprintln!("checking {name}");
        let fixture = read_at(root, &name);
        let source = fs::read_to_string(root.join(format!("inputs/{name}.ps1"))).unwrap();
        // Match File.ReadAllText, which consumes one leading UTF-8 signature.
        let source = source.strip_prefix('\u{feff}').unwrap_or(&source);
        assert_eq!(fixture.source, source, "{name}");
        let lines = LineIndex::new(source);
        assert_eq!(fixture.ast["kind"], "ScriptBlockAst");
        check(&fixture.ast, &inventory, source, &lines);
        assert_eq!(fixture.tokens.last().unwrap()["kind"], "EndOfInput");
        for token in &fixture.tokens {
            assert!(token["kind"].is_string() && token["flags"].is_string());
            check(token, &inventory, source, &lines);
        }
        for error in &fixture.errors {
            assert!(error["id"].is_string() && error["incompleteInput"].is_boolean());
            check(error, &inventory, source, &lines);
        }
    }
}

#[test]
fn command_arguments_interpolation_and_recovery() {
    let argument = read("argument");
    let command = &argument.ast["fields"]["EndBlock"]["fields"]["Statements"][0]["fields"]["PipelineElements"]
        [0];
    let elements = command["fields"]["CommandElements"].as_array().unwrap();
    assert_eq!(elements.len(), 2);
    compare(
        "argument",
        &json!({"StringConstantType":"BareWord", "Value":"2+2"}),
        &elements[1]["fields"],
    )
    .unwrap();

    let interpolation = read("interpolation");
    let nested = interpolation.tokens[0]["nested"].as_array().unwrap();
    let kinds: Vec<_> = nested.iter().map(|t| t["kind"].as_str().unwrap()).collect();
    assert_eq!(
        kinds,
        ["DollarParen", "Number", "Plus", "Variable", "RParen"]
    );

    for (name, id, incomplete) in [
        ("incomplete", "MissingEndCurlyBrace", true),
        ("recovery", "ExpectedValueExpression", false),
    ] {
        let errors = read(name).errors;
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0]["id"], id);
        assert_eq!(errors[0]["incompleteInput"], incomplete);
        assert!(errors[0]["extent"].is_object());
    }
}

#[test]
fn unexpected_attribute_retains_the_attribute_in_the_error_node() {
    let fixture = read("unexpected-attribute");
    assert_eq!(fixture.errors.len(), 1);
    let diagnostic = &fixture.errors[0];
    assert_eq!(diagnostic["id"], "UnexpectedAttribute");
    assert_eq!(diagnostic["incompleteInput"], false);
    let error = fixture
        .ast
        .pointer("/fields/EndBlock/fields/Statements/0/fields/PipelineElements/0/fields/Expression")
        .unwrap();
    assert_eq!(error["kind"], "ErrorExpressionAst");
    assert_eq!(error["extent"], diagnostic["extent"]);
    // 7.5.2 emitted the same error ID but lost the attribute during recovery.
    let nested = error["fields"]["NestedAst"]
        .as_array()
        .expect("UnexpectedAttribute must retain the attribute in NestedAst");
    assert_eq!(nested.len(), 1);
    assert_eq!(nested[0]["kind"], "AttributeAst");
    assert_eq!(nested[0]["fields"]["TypeName"]["name"], "Foo");
    assert_eq!(nested[0]["extent"], error["extent"]);
}

#[test]
fn recovery_preserves_repeated_and_nested_eof_tokens() {
    for name in ["incomplete-module", "incomplete-namespace"] {
        let fixture = read(name);
        let offsets: Vec<_> = fixture
            .tokens
            .iter()
            .filter(|t| t["kind"] == "EndOfInput")
            .map(|t| t["extent"]["start"].as_u64().unwrap())
            .collect();
        let end = fixture.source.encode_utf16().count() as u64;
        assert_eq!(offsets, [end + 1, end + 2]);
    }
    let fixture = read("incomplete-interpolation");
    let nested = fixture.tokens[0]["nested"]
        .as_array()
        .unwrap()
        .last()
        .unwrap();
    assert_eq!(nested["kind"], "EndOfInput");
    assert!(
        fixture
            .errors
            .iter()
            .any(|e| e["id"] == "MissingEndParenthesisInSubexpression"
                && e["incompleteInput"] == true
                && e["extent"] == nested["extent"])
    );
}

#[test]
fn projection_preserves_empty_null_and_large_integers() {
    let ast = read("precision").ast;
    assert_eq!(ast["fields"]["Attributes"], json!([]));
    assert_eq!(ast.pointer("/fields/BeginBlock"), Some(&Value::Null));
    let value = ast.pointer("/fields/EndBlock/fields/Statements/0/fields/PipelineElements/0/fields/Expression/fields/Value").unwrap();
    assert_eq!(value, &json!({"type":"Int64","value":"9007199254740993"}));
}

#[test]
#[should_panic(expected = "assertion `left == right` failed")]
fn rejects_corrupt_position() {
    let mut fixture = read("arithmetic");
    fixture.ast["extent"]["startColumn"] = json!(2);
    check(
        &fixture.ast,
        &inventory(),
        &fixture.source,
        &LineIndex::new(&fixture.source),
    );
}

#[test]
#[should_panic(expected = "ScriptBlockAst:")]
fn rejects_missing_nullable_field() {
    let mut fixture = read("arithmetic");
    fixture.ast["fields"]
        .as_object_mut()
        .unwrap()
        .remove("BeginBlock");
    check(
        &fixture.ast,
        &inventory(),
        &fixture.source,
        &LineIndex::new(&fixture.source),
    );
}

//! PRs verify the pinned probe against committed fixtures. Weekly jobs
//! feed the same sources to a second, explicitly selected executable.
use super::CASES;
use super::Generator;
use super::Reference;
use super::case_seed;
use super::projection::compare;
use super::reduce;
use serde_json::Value;
use serde_json::json;
use std::collections::BTreeMap;
use std::env;
use std::fs;

const ROOT: &str = "../../tests/powershell-oracle";
const FIELDS: [&str; 4] = ["ast", "errors", "tokens", "trace"];

fn probe(executable: &str) -> (Reference, Value) {
    let mut worker = Reference::worker(executable, &[&format!("{ROOT}/dump-ast.ps1"), "-Probe"]);
    let metadata = worker.read();
    assert!(metadata["inventory"].is_object());
    (worker, metadata)
}

fn fixtures(pin: &mut Reference) -> BTreeMap<String, String> {
    let mut cases = BTreeMap::new();
    for entry in fs::read_dir(format!("{ROOT}/ast/fixtures")).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_stem().unwrap().to_str().unwrap();
        let fixture: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        let source = fixture["source"].as_str().unwrap();
        let mut actual = pin.project(source);
        let trace = actual.as_object_mut().unwrap().remove("trace").unwrap();
        assert_eq!(trace["rows"][0]["kind"], "ScriptBlockAst");
        compare(name, &fixture, &actual).unwrap();
        cases.insert(format!("fixture-{name}"), source.to_owned());
    }
    assert!(!cases.is_empty());
    cases
}

#[test]
#[ignore = "run make oracle-audit"]
fn parser_behavior() {
    let (mut pin, mut baseline) = probe("pwsh");
    let version = fs::read_to_string(format!("{ROOT}/fixtures/VERSION")).unwrap();
    assert_eq!(baseline["version"], version.trim());
    let mut cases = fixtures(&mut pin);
    let Some(executable) = env::var_os("PWSH_CANDIDATE") else {
        return;
    };

    let (mut other, mut candidate) = probe(executable.to_str().unwrap());
    let inventory = compare("inventory", &baseline["inventory"], &candidate["inventory"]).err();
    let seed = case_seed();
    let mut generator = Generator(seed);
    for index in 0..CASES {
        cases.insert(format!("generated-{index}"), generator.program(index));
    }
    for input in baseline["cases"].take().as_array().unwrap() {
        cases.insert(
            input["Name"].as_str().unwrap().to_owned(),
            input["Source"].as_str().unwrap().to_owned(),
        );
    }
    for metadata in [&mut baseline, &mut candidate] {
        let fields = metadata.as_object_mut().unwrap();
        fields.remove("inventory");
        fields.remove("cases");
    }

    let mut changes = BTreeMap::new();
    for (name, source) in &cases {
        let before = pin.project(source);
        let after = other.project(source);
        for field in FIELDS {
            if before[field] == after[field] {
                continue;
            }
            let examples = changes.entry(field).or_insert_with(Vec::new);
            let difference = compare(field, &before[field], &after[field]).unwrap_err();
            examples.push(json!({"case": name, "difference": difference}));
        }
    }
    // Bound reduction work even when many cases change. Keep a witness
    // in the same projection for each affected category.
    for (field, examples) in &mut changes {
        let source = &cases[examples[0]["case"].as_str().unwrap()];
        let reduced = reduce(source, |s| {
            pin.project(s)[*field] != other.project(s)[*field]
        });
        let expected = pin.project(&reduced);
        let actual = other.project(&reduced);
        examples[0]["source"] = json!(source);
        examples[0]["reduced"] = json!(reduced);
        examples[0]["reducedDifference"] =
            json!(compare(field, &expected[*field], &actual[*field]).unwrap_err());
        eprintln!("{}: {}", field, examples[0]);
    }
    let report = json!({
        "baseline": baseline, "candidate": candidate, "seed": seed,
        "cases": cases.len(), "inventory": inventory, "changes": changes
    });
    fs::write(
        env::var("PWSH_DRIFT_REPORT").unwrap(),
        serde_json::to_vec_pretty(&report).unwrap(),
    )
    .unwrap();
    assert!(
        inventory.is_none() && changes.is_empty(),
        "PowerShell parser drift"
    );
}

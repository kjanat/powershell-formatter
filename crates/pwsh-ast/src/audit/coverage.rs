//! Evidence from successfully replayed PowerShell traces. A reference parse
//! exercises Rust traversal, never the (separate) Rust source grammar.
use super::NodeKind;
use super::Trace;
use serde::Deserialize;
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::fmt::Write;
use std::fs;
use std::path::Path;

const ORACLE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/powershell-oracle");

#[path = "../../../../tests/powershell-oracle/compare.rs"]
pub(super) mod projection;

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Origin {
    Valid,
    Malformed,
    Constructed,
}

#[derive(Default, Serialize)]
struct Evidence {
    valid: BTreeSet<String>,
    malformed: BTreeSet<String>,
    constructed: BTreeSet<String>,
    parsed: BTreeSet<String>,
    recovered: BTreeSet<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Baseline {
    issue: u16,
    valid: usize,
    malformed: usize,
    constructed: usize,
    #[serde(default)]
    parsed: usize,
    #[serde(default)]
    recovered: usize,
}

type Floors = BTreeMap<String, Baseline>;

#[derive(Serialize)]
struct Feature {
    /// The minimum evidence necessary for this class in the pinned release.
    production: &'static str,
    issue: String,
    modeled: String,
    traversed: &'static str,
    parsed: &'static str,
    recovered: &'static str,
    evidence: Evidence,
}

#[derive(Serialize)]
pub(super) struct Matrix {
    upstream_version: String,
    features: BTreeMap<String, Feature>,
}

impl Matrix {
    pub(super) fn new() -> Self {
        let oracle = Path::new(ORACLE);
        let inventory: BTreeMap<String, serde_json::Value> =
            serde_json::from_slice(&fs::read(oracle.join("ast/inventory.json")).unwrap()).unwrap();
        let baseline = baseline();
        let mut features = BTreeMap::new();
        for kind in NodeKind::ALL {
            let id = kind.name();
            let issue = baseline
                .get(id)
                .unwrap_or_else(|| panic!("unreviewed feature {id}"))
                .issue;
            assert!(issue > 0, "missing implementation issue for {id}");
            features.insert(
                id.to_owned(),
                Feature {
                    production: match id {
                        "ConfigurationDefinitionAst" | "DynamicKeywordStatementAst" => "context",
                        "ErrorExpressionAst" | "ErrorStatementAst" | "BlockStatementAst" => {
                            "recovery"
                        }
                        _ => "source",
                    },
                    issue: format!("{}/issues/{issue}", env!("CARGO_PKG_REPOSITORY")),
                    modeled: format!("tests/powershell-oracle/ast/inventory.json#/{id}"),
                    traversed: "untested",
                    parsed: "untested",
                    recovered: "untested",
                    evidence: Evidence::default(),
                },
            );
        }
        assert_eq!(
            features.keys().collect::<Vec<_>>(),
            inventory.keys().collect::<Vec<_>>(),
            "NodeKind vs public AST inventory"
        );
        Self {
            upstream_version: fs::read_to_string(oracle.join("fixtures/VERSION"))
                .unwrap()
                .trim()
                .into(),
            features,
        }
    }

    /// Only matching source projections can establish Rust grammar coverage.
    /// A mismatch is a failed check even if no baseline case exists yet.
    pub(super) fn record(
        &mut self,
        case: &str,
        trace: &Trace,
        projections: Option<(&Value, &Value)>,
    ) -> Result<(), String> {
        if let Some((reference, rust)) = projections {
            let Some(errors) = reference["errors"].as_array() else {
                return Err(format!("{case}: missing diagnostics"));
            };
            if !reference["ast"].is_object()
                || matches!(trace.origin, Origin::Constructed)
                || errors.is_empty() != matches!(trace.origin, Origin::Valid)
            {
                return Err(format!("{case}: projection and trace origin disagree"));
            }
            projection::compare(case, reference, rust)?;
        }
        for row in &trace.rows {
            let f = self.features.get_mut(&row.kind).unwrap();
            match trace.origin {
                Origin::Valid => {
                    f.evidence.valid.insert(case.into());
                    if projections.is_some() {
                        f.evidence.parsed.insert(case.into());
                    }
                    f.parsed = status(&f.evidence.parsed);
                    f.traversed = "verified";
                }
                Origin::Malformed => {
                    f.evidence.malformed.insert(case.into());
                    if projections.is_some() {
                        f.evidence.recovered.insert(case.into());
                    }
                    f.recovered = status(&f.evidence.recovered);
                    f.traversed = "verified";
                }
                Origin::Constructed => {
                    f.evidence.constructed.insert(case.into());
                    if f.traversed == "untested" {
                        f.traversed = "constructed-only";
                    }
                }
            }
        }
        Ok(())
    }

    fn check(&self, floors: &Floors) -> Vec<String> {
        let mut errors = vec![];
        for (id, floor) in floors {
            let Some(feature) = self.features.get(id) else {
                errors.push(format!("{id} is no longer modeled"));
                continue;
            };
            let cases = &feature.evidence;
            if feature.traversed == "untested" {
                errors.push(format!("{id} has no traversal evidence"));
            }
            for (origin, required, actual) in [
                ("valid", floor.valid, cases.valid.len()),
                ("malformed", floor.malformed, cases.malformed.len()),
                ("constructed", floor.constructed, cases.constructed.len()),
                ("parsed", floor.parsed, cases.parsed.len()),
                ("recovered", floor.recovered, cases.recovered.len()),
            ] {
                if actual < required {
                    errors.push(format!(
                        "{id} lost {origin} traces ({required} -> {actual})"
                    ));
                }
            }
        }
        errors
    }

    // Counts alone cannot establish parity. Fail even on a new opportunity
    // that has no minimum in the previous release's baseline.
    fn check_production(&self) -> Vec<String> {
        let mut errors = vec![];
        for (id, feature) in &self.features {
            let verified = match feature.production {
                "source" => feature.parsed == "verified",
                "recovery" => feature.recovered == "verified",
                "context" => feature.traversed == "constructed-only",
                _ => false,
            };
            if !verified {
                errors.push(format!("{id}: missing {} evidence", feature.production));
            }
            if feature.parsed == "unsupported" || feature.recovered == "unsupported" {
                errors.push(format!("{id}: source category lacks a matching projection"));
            }
        }
        errors
    }

    fn markdown(&self) -> String {
        let mut md = format!(
            "# PowerShell {} syntax compatibility\n\n",
            self.upstream_version
        );
        md.push_str("Counts are distinct PowerShell traces replayed in Rust. Constructed-only rows use hand-built reference trees. Unsupported means no Rust parse has matched that reference category. Untested means no such case was observed.\n\n");
        md.push_str("| Feature | Issue | Modeled | Production | Traversed | Parsed | Recovered | Valid | Malformed | Constructed |\n|---|---|---|---|---|---|---|---:|---:|---:|\n");
        for (id, f) in &self.features {
            let issue = f.issue.rsplit('/').next().unwrap();
            writeln!(
                md,
                "| {id} | [#{issue}]({}) | yes | {} | {} | {} | {} | {} | {} | {} |",
                f.issue,
                f.production,
                f.traversed,
                f.parsed,
                f.recovered,
                f.evidence.valid.len(),
                f.evidence.malformed.len(),
                f.evidence.constructed.len()
            )
            .unwrap();
        }
        md
    }

    pub(super) fn write_report(self, out: &Path) {
        let mut errors = self.check(&baseline());
        errors.extend(self.check_production());
        assert!(errors.is_empty(), "{}", errors.join("\n"));
        fs::create_dir(out).unwrap();
        fs::write(
            out.join("matrix.json"),
            serde_json::to_vec_pretty(&self).unwrap(),
        )
        .unwrap();
        fs::write(out.join("matrix.md"), self.markdown()).unwrap();
    }
}

fn status(matched: &BTreeSet<String>) -> &'static str {
    if matched.is_empty() {
        "unsupported"
    } else {
        "verified"
    }
}

fn baseline() -> Floors {
    serde_json::from_slice(&fs::read(Path::new(ORACLE).join("ast/syntax-baseline.json")).unwrap())
        .unwrap()
}

fn trace(origin: Origin) -> Trace {
    let mut trace: Trace = serde_json::from_value(serde_json::json!({
        "origin": "valid",
        "rows": [{"kind":"ScriptBlockAst", "omitted":[]}],
        "all": [0], "skip": [0]
    }))
    .unwrap();
    trace.origin = origin;
    trace
}

#[test]
fn evidence_distinguishes_construction_replay_and_grammar() {
    let mut m = Matrix::new();
    m.record("manual", &trace(Origin::Constructed), None)
        .unwrap();
    let row = &m.features["ScriptBlockAst"];
    assert_eq!(row.traversed, "constructed-only");
    assert_eq!(row.parsed, "untested");
    m.record("valid", &trace(Origin::Valid), None).unwrap();
    let row = &m.features["ScriptBlockAst"];
    assert_eq!(row.traversed, "verified");
    assert_eq!(row.parsed, "unsupported");
    assert_eq!(row.recovered, "untested");
    assert!(
        m.check_production()
            .iter()
            .any(|e| e == "ScriptBlockAst: missing source evidence")
    );

    let reference = serde_json::json!({"ast":{"kind":"ScriptBlockAst"}, "errors":[{"id":"X"}]});
    let invalid = trace(Origin::Malformed);
    let mut actual = reference.clone();
    actual["errors"][0]["id"] = "Y".into();
    let error = m
        .record("bad", &invalid, Some((&reference, &actual)))
        .unwrap_err();
    assert!(error.contains("bad.errors[0].id"), "{error}");
    let row = &m.features["ScriptBlockAst"];
    assert!(row.evidence.recovered.is_empty());
    m.record("fixed", &invalid, Some((&reference, &reference)))
        .unwrap();
    assert_eq!(m.features["ScriptBlockAst"].recovered, "verified");
    assert_eq!(m.features["ScriptBlockAst"].parsed, "unsupported");
}

#[test]
fn ratchet_catches_removed_features_and_lost_evidence() {
    let mut m = Matrix::new();
    let mut floors = Floors::from([(
        "ScriptBlockAst".into(),
        Baseline {
            issue: 19,
            valid: 1,
            malformed: 0,
            constructed: 0,
            parsed: 0,
            recovered: 0,
        },
    )]);
    m.record("manual", &trace(Origin::Constructed), None)
        .unwrap();
    assert_eq!(
        m.check(&floors),
        ["ScriptBlockAst lost valid traces (1 -> 0)"]
    );
    m.record("case", &trace(Origin::Valid), None).unwrap();
    assert!(m.check(&floors).is_empty());
    floors.get_mut("ScriptBlockAst").unwrap().parsed = 1;
    assert_eq!(
        m.check(&floors),
        ["ScriptBlockAst lost parsed traces (1 -> 0)"]
    );
    m.features.remove("ScriptBlockAst");
    assert_eq!(m.check(&floors), ["ScriptBlockAst is no longer modeled"]);
}

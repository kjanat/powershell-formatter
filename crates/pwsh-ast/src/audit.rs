//! Replay live AstVisitor2 and AstSearcher traces. Only node identity, child
//! roles and traversal are under test here. Source and scalars use placeholders.
use crate::*;
use serde::Deserialize;
use std::collections::HashMap;
use std::path::Path;

mod coverage;
mod expressions;

#[derive(Deserialize)]
struct Trace {
    origin: coverage::Origin,
    rows: Vec<Row>,
    all: Vec<usize>,
    skip: Vec<usize>,
}

#[derive(Deserialize)]
struct Row {
    kind: String,
    parent: Option<usize>,
    role: Option<String>,
    omitted: Vec<String>,
}

#[derive(Default)]
pub(crate) struct Roles(HashMap<String, Vec<NodeId>>);

impl Roles {
    pub(crate) fn take<T: FromRole>(&mut self, field: &str) -> T {
        // PowerShell uses PascalCase, Rust uses snake_case.
        let mut ids = self.0.remove(&field.replace('_', "")).unwrap_or_default();
        ids.reverse(); // populated by a reverse pre-order walk
        T::from_role(ids)
    }
}

pub(crate) trait FromRole {
    fn from_role(ids: Vec<NodeId>) -> Self;
}

impl FromRole for NodeId {
    fn from_role(ids: Vec<NodeId>) -> Self {
        let [id] = ids.as_slice() else {
            panic!("expected exactly one child, got {ids:?}")
        };
        *id
    }
}

impl<T: FromRole> FromRole for Option<T> {
    fn from_role(ids: Vec<NodeId>) -> Self {
        (!ids.is_empty()).then(|| T::from_role(ids))
    }
}

impl FromRole for Vec<NodeId> {
    fn from_role(ids: Vec<NodeId>) -> Self {
        ids
    }
}

impl FromRole for Vec<Clause> {
    fn from_role(ids: Vec<NodeId>) -> Self {
        let (pairs, rest) = ids.as_chunks::<2>();
        assert!(rest.is_empty());
        pairs
            .iter()
            .map(|&[condition, body]| Clause { condition, body })
            .collect()
    }
}

impl FromRole for Vec<KeyValue> {
    fn from_role(ids: Vec<NodeId>) -> Self {
        let (pairs, rest) = ids.as_chunks::<2>();
        assert!(rest.is_empty());
        pairs
            .iter()
            .map(|&[key, value]| KeyValue { key, value })
            .collect()
    }
}

impl FromRole for Vec<ErrorFlag> {
    fn from_role(ids: Vec<NodeId>) -> Self {
        ids.into_iter()
            .map(|id| ErrorFlag {
                name: String::new(),
                token: SyntaxToken::placeholder(),
                argument: Some(id),
            })
            .collect()
    }
}

pub(crate) trait Placeholder {
    fn placeholder() -> Self;
}

impl<T> Placeholder for Option<T> {
    fn placeholder() -> Self {
        None
    }
}

macro_rules! placeholders {
    ($($ty:ty => $value:expr),* $(,)?) => {
        $(impl Placeholder for $ty { fn placeholder() -> Self { $value } })*
    }
}

placeholders! {
    bool => false,
    String => String::new(),
    AstText => AstText::default(),
    Vec<std::ops::Range<usize>> => Vec::new(),
    Span => Span::default(),
    BlockKind => BlockKind::End,
    UsingKind => UsingKind::Namespace,
    ConfigurationType => ConfigurationType::Resource,
    InvocationOperator => InvocationOperator::Unknown,
    StringConstantType => StringConstantType::BareWord,
    RedirectionStream => RedirectionStream::Output,
    SwitchFlags => SwitchFlags::empty(),
    TypeAttributes => TypeAttributes::empty(),
    MemberAttributes => MemberAttributes::empty(),
    SyntaxToken => SyntaxToken { kind: String::new(), extent: Span::default() },
    Constant => Constant { type_name: String::new(), value: String::new() },
    TypeName => TypeName {
        extent: Span::default(), name: AstText::default(), full_name: AstText::default(),
        assembly_name: None, is_generic: false, array_rank: None, components: None,
    },
}

fn replay(trace: &Trace) {
    // Parents precede children in the reference trace. Build bottom-up, then
    // use the recorded visit indices to compare identities even for siblings
    // of the same kind at the same source position.
    let mut builder = Builder::new("");
    let mut roles: Vec<_> = trace.rows.iter().map(|_| Roles::default()).collect();
    let mut ids = Vec::new();
    for (index, row) in trace.rows.iter().enumerate().rev() {
        // A marker for each omitted subtree makes accidental visits observable.
        for role in &row.omitted {
            let marker = builder
                .add(Span::default(), Node::ErrorExpression { nested_ast: None })
                .unwrap();
            roles[index]
                .0
                .entry(role.to_ascii_lowercase())
                .or_default()
                .push(marker);
        }
        let node = Node::from_audit(&row.kind, &mut roles[index]);
        assert!(roles[index].0.is_empty(), "unmapped role on {}", row.kind);
        let id = builder.add(Span::default(), node).unwrap();
        if let Some(parent) = row.parent {
            assert!(parent < index);
            let role = row.role.as_ref().unwrap().to_ascii_lowercase();
            roles[parent].0.entry(role).or_default().push(id);
        } else {
            assert_eq!(index, 0);
        }
        ids.push(id);
    }
    ids.reverse();
    let tree = builder.finish(ids[0]).unwrap();
    for (row, &id) in trace.rows.iter().zip(&ids) {
        assert_eq!(tree[id].kind().name(), row.kind, "replayed node kind");
        assert_eq!(tree.parent(id), row.parent.map(|index| ids[index]));
        for &child in tree.children(id) {
            assert_eq!(tree.parent(child), Some(id));
        }
    }
    let mut expected = ids.iter();
    let result = tree.visit(tree.root(), Nested::Enter, |id, _| {
        assert_eq!(
            Some(&id),
            expected.next(),
            "visitor order at {}",
            tree[id].kind().name()
        );
        Visit::Continue
    });
    assert!(result.is_continue() && expected.next().is_none());

    for (mode, matches) in [(Nested::Enter, &trace.all), (Nested::Skip, &trace.skip)] {
        let mut expected = matches.iter();
        // A predicate that never matches observes every search callback.
        let found = tree.find(tree.root(), mode, |node| {
            let index = *expected.next().expect("extra search callback");
            assert!(
                std::ptr::eq(node, &tree[ids[index]]),
                "{mode:?} search order at {index}"
            );
            false
        });
        assert!(found.is_none() && expected.next().is_none());
        assert_eq!(
            tree.find(tree.root(), mode, |_| true),
            matches.first().map(|&i| ids[i])
        );
    }
}

#[test]
#[ignore = "generated by make oracle-audit"]
fn traversal_oracle_audit() {
    let root = std::env::var_os("PWSH_AUDIT_DIR").expect("run make oracle-audit");
    let mut coverage = coverage::Matrix::new();
    let mut count = 0;
    for file in std::fs::read_dir(Path::new(&root).join("trees")).unwrap() {
        let path = file.unwrap().path();
        eprintln!("checking {}", path.display());
        let trace: Trace = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        replay(&trace);
        let case = path.file_stem().unwrap().to_str().unwrap();
        let pair = expressions::pair(case);
        coverage
            .record(
                case,
                &trace,
                pair.as_ref().map(|(reference, actual)| (reference, actual)),
            )
            .unwrap();
        count += 1;
    }
    assert!(count >= 609, "truncated visitor corpus");
    coverage.write_report(&Path::new(&root).join("report"));
}

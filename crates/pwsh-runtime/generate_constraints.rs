//! Translate CLR interface constraints once. Rust trait implementations
//! and the script binder consume the same receiver and sibling positions.
use super::CatalogType;
use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::Path;

pub enum Witness<'a> {
    Receiver,
    Slot(usize),
    Named(&'a str),
}

pub fn requirements<'a>(t: &CatalogType<'a>, index: usize) -> Vec<(&'a str, Vec<usize>)> {
    t.parameters[index]
        .constraints
        .split('|')
        .filter(|s| !s.is_empty() && !matches!(*s, "System.ValueType" | "System.Delegate"))
        .map(|constraint| {
            let (family, slots) = if constraint == t.name {
                (t.name, (0..t.parameters.len()).collect::<Vec<_>>())
            } else {
                let (family, body) = constraint
                    .strip_suffix(']')
                    .and_then(|c| c.split_once('['))
                    .unwrap_or_else(|| panic!("unsupported constraint {constraint} on {}", t.name));
                (
                    family,
                    body.split(',')
                        .map(|arg| {
                            t.parameters
                                .iter()
                                .position(|p| p.name == arg)
                                .unwrap_or_else(|| panic!("unknown parameter {arg} on {}", t.name))
                        })
                        .collect(),
                )
            };
            assert_eq!(slots.first(), Some(&index), "expected a self interface");
            (family, slots)
        })
        .collect()
}

// The first argument must be this very type. Other positions may repeat
// the receiver, refer to one of its arguments, or specify an exact type.
pub fn implementations<'a>(
    t: &CatalogType<'a>,
    types: &[CatalogType<'a>],
    required: &BTreeSet<String>,
) -> Vec<(&'a str, Vec<Witness<'a>>)> {
    let mut result = Vec::new();
    for iface in t.interfaces.split('|') {
        let Some((family, body)) = iface.strip_suffix(']').and_then(|s| s.split_once('[')) else {
            continue;
        };
        if !required.contains(family) {
            continue;
        }
        let mut args = vec![Witness::Receiver];
        if let Some(closed) = types.iter().find(|ty| ty.name == iface) {
            let mut operands = closed.arguments.split('|');
            if operands.next() != Some(t.name) {
                continue;
            }
            args.extend(operands.map(|s| {
                if s == t.name {
                    Witness::Receiver
                } else {
                    Witness::Named(s)
                }
            }));
        } else if t.definition_index.is_some() {
            let receiver = format!("{}[{}]", t.name, t.arguments.replace('|', ","));
            let Some(mut tail) = body.strip_prefix(&receiver) else {
                continue;
            };
            while !tail.is_empty() {
                tail = tail.strip_prefix(',').expect("expected interface argument");
                if let Some(rest) = tail.strip_prefix(&receiver) {
                    args.push(Witness::Receiver);
                    tail = rest;
                } else {
                    let (arg, rest) = tail.split_at(tail.find(',').unwrap_or(tail.len()));
                    args.push(
                        t.parameters
                            .iter()
                            .position(|p| p.name == arg)
                            .map_or(Witness::Named(arg), Witness::Slot),
                    );
                    tail = rest;
                }
            }
        } else {
            panic!("missing implemented interface {iface}");
        }
        result.push((family, args));
    }
    result
}

pub fn generate(types: &[CatalogType<'_>], out_dir: &Path) {
    let idx = |name: &str| {
        types
            .iter()
            .position(|t| t.name == name)
            .unwrap_or_else(|| panic!("unresolved constraint operand {name}"))
    };
    let definition = |name: &str, arity: usize| {
        let t = &types[idx(name)];
        assert!(t.is_interface);
        assert_eq!(t.arity, arity);
        t.definition_index.unwrap()
    };
    let mut required = BTreeSet::new();
    let mut out = String::from("static REQUIREMENTS: &[&[&[Requirement]]] = &[\n");
    for t in types.iter().filter(|t| t.definition_index.is_some()) {
        out.push_str("&[");
        for i in 0..t.parameters.len() {
            out.push_str("&[");
            for (family, slots) in requirements(t, i) {
                required.insert(family.to_owned());
                write!(
                    out,
                    "Requirement(DefinitionId::ALL[{}], &{slots:?}),",
                    definition(family, slots.len())
                )
                .unwrap();
            }
            out.push_str("],");
        }
        out.push_str("],\n");
    }
    out.push_str("];\nstatic IMPLEMENTATIONS: &[&[Implementation]] = &[\n");
    for t in types {
        out.push_str("&[");
        if t.definition.is_empty() || t.definition_index.is_some() {
            for (family, args) in implementations(t, types, &required) {
                write!(
                    out,
                    "Implementation(DefinitionId::ALL[{}], &[",
                    definition(family, args.len())
                )
                .unwrap();
                for arg in args {
                    match arg {
                        Witness::Receiver => out.push_str("Operand::Receiver,"),
                        Witness::Named(s) => {
                            write!(out, "Operand::Named(TypeId::ALL[{}]),", idx(s)).unwrap()
                        }
                        Witness::Slot(i) => write!(out, "Operand::Slot({i}),").unwrap(),
                    }
                }
                out.push_str("]),");
            }
        }
        out.push_str("],\n");
    }
    out.push_str("];\n");
    std::fs::write(out_dir.join("constraints.rs"), out).unwrap();
}

// GetInterfaces contains the inherited interfaces too. Substitute each
// constraint's formal parameters once, including concrete sibling slots
// such as the Boolean result of IComparisonOperators<T,T,Boolean>.
pub fn guarantees(
    out: &mut String,
    types: &[CatalogType<'_>],
    params: &[super::GenericParam<'_>],
    index: usize,
) {
    let mut proofs = BTreeSet::new();
    for constraint in super::parts(params[index].constraints) {
        let (family, body) = constraint
            .strip_suffix(']')
            .and_then(|s| s.split_once('['))
            .map_or((constraint, None), |(family, s)| (family, Some(s)));
        let Some(d) = types
            .iter()
            .find(|t| t.name == family && t.definition_index.is_some())
        else {
            assert!(body.is_none(), "unresolved constraint {constraint}");
            continue;
        };
        let slots = if let Some(body) = body {
            body.split(',')
                .map(|s| {
                    params
                        .iter()
                        .position(|p| p.name == s)
                        .expect("constraint slot")
                })
                .collect::<Vec<_>>()
        } else {
            (0..params.len()).collect()
        };
        assert_eq!(slots.len(), d.arity);
        let variable = |i: usize| format!("ProofOperand::Variable({i})");
        proofs.insert((
            d.definition_index.unwrap(),
            slots.iter().copied().map(variable).collect::<Vec<_>>(),
        ));
        for iface in super::parts(d.interfaces) {
            let Some((family, args)) = iface.strip_suffix(']').and_then(|s| s.split_once('['))
            else {
                continue;
            };
            let Some(base) = types
                .iter()
                .find(|t| t.name == family && t.definition_index.is_some())
            else {
                continue;
            };
            let args = args
                .split(',')
                .map(|name| {
                    if let Some(i) = d.parameters.iter().position(|p| p.name == name) {
                        return variable(slots[i]);
                    }
                    let i = types
                        .iter()
                        .position(|t| t.name == name)
                        .unwrap_or_else(|| panic!("unknown interface operand {name} in {iface}"));
                    format!("ProofOperand::Named(TypeId({i}))")
                })
                .collect::<Vec<_>>();
            assert_eq!(args.len(), base.arity);
            proofs.insert((base.definition_index.unwrap(), args));
        }
    }
    out.push_str("&[");
    for (d, args) in proofs {
        write!(
            out,
            "ParameterProof(DefinitionId({d}),&[{}]),",
            args.join(",")
        )
        .unwrap();
    }
    out.push(']');
}

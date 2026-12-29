//! CLR name decomposition, generic arguments and assignability. The shape
//! of an array, pointer, or constructed generic type follows its operands.
use super::*;

pub(super) fn element(name: &str) -> Option<&str> {
    if let Some(base) = name.strip_suffix(['*', '&']) {
        return Some(base);
    }
    let (base, suffix) = name.strip_suffix(']')?.rsplit_once('[')?;
    (suffix == "*" || suffix.bytes().all(|b| b == b',')).then_some(base)
}
pub(super) fn rank(name: &str) -> Option<usize> {
    let base = element(name)?;
    name.ends_with(']')
        .then(|| name[base.len()..].matches(',').count() + 1)
}
pub(super) fn base(name: &str) -> &str {
    if rank(name).is_some() {
        "System.Array"
    } else {
        catalog::lookup(name).map_or("", |t| t.base)
    }
}
pub(super) fn generic(name: &str) -> &str {
    name.split_once("[[").map_or(name, |(s, _)| s)
}
// A generic parameter has no AssemblyQualifiedName. Its owner and index
// uniquely identify it even when several type definitions use the name T.
pub(super) struct Parameter {
    pub owner: &'static Type,
    pub parameter: &'static catalog::GenericParameter,
    pub index: usize,
}
pub(super) fn parameter(name: &str) -> Option<Parameter> {
    let (index, owner) = name.strip_prefix('!')?.split_once(':')?;
    let owner = catalog::lookup(owner)?;
    let index = index.parse().ok()?;
    Some(Parameter {
        owner,
        parameter: owner.parameters.get(index)?,
        index,
    })
}
pub(in crate::members) fn parameter_name(name: &str) -> Option<&'static str> {
    parameter(name).map(|p| p.parameter.name)
}

pub(super) fn generic_arguments(name: &str) -> Vec<Value> {
    if let Some(t) = catalog::lookup(name) {
        if t.name == t.definition {
            return (0..t.parameters.len())
                .map(|i| ty(&format!("!{i}:{}", t.name)))
                .collect();
        }
        return parts(t.arguments).map(ty).collect();
    }
    let Some((_, body)) = name.strip_suffix(']').and_then(|n| n.split_once('[')) else {
        return Vec::new();
    };
    let mut args = Vec::new();
    let mut depth = 0usize;
    let mut start = 0;
    for (i, c) in body.char_indices() {
        match c {
            '[' => {
                if depth == 0 {
                    start = i + 1
                }
                depth += 1;
            }
            ']' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    let text = &body[start..i];
                    let text = text
                        .strip_suffix("@C")
                        .or_else(|| text.strip_suffix("@P"))
                        .unwrap_or(text);
                    args.push(ty(text));
                }
            }
            _ => {}
        }
    }
    args
}
pub(super) fn simple(name: &str) -> &str {
    generic(name).rsplit(['.', '+']).next().unwrap()
}
pub(super) fn interfaces(name: &str) -> Cow<'static, str> {
    if let Some(t) = catalog::lookup(name) {
        return t.interfaces.into();
    }
    if let Some(inner) = element(name)
        && rank(name).is_some()
    {
        let mut names = catalog::lookup("System.Array")
            .unwrap()
            .interfaces
            .to_owned();
        if name.ends_with("[]") && !inner.ends_with('*') {
            for family in [
                "IList",
                "ICollection",
                "IEnumerable",
                "IReadOnlyList",
                "IReadOnlyCollection",
            ] {
                names.push_str(&format!(
                    "|System.Collections.Generic.{family}`1[[{inner}@C]]"
                ));
            }
        }
        return Cow::Owned(names);
    }
    "".into()
}
pub(super) fn can_widen(input: &str, target: &str) -> bool {
    let primitive = |n: &str| const_flag(n, "ISPRIMITIVE") == Some(true);
    primitive(input) && primitive(target) && invoke::can_widen(simple(input), simple(target))
}
pub(super) fn subtype(candidate: &str, parent: &str) -> bool {
    let mut current = base(candidate);
    while !current.is_empty() {
        if current == parent {
            return true;
        }
        current = base(current);
    }
    parent == "System.Object" && candidate != "System.Object"
}
pub(in crate::members) fn assignable(candidate: &str, target: &str) -> bool {
    if candidate.ends_with(['*', '&', ')']) {
        return candidate == target;
    }
    if candidate == target
        || subtype(candidate, target)
        || parts(&interfaces(candidate)).any(|s| s == target)
    {
        return true;
    }
    // SZ arrays can satisfy a rank-one variable-bound array contract,
    // but not vice versa. Peel matching dimensions without recursing on
    // user-supplied jagged array types.
    let (mut candidate, mut target) = (candidate, target);
    while let (Some(a), Some(b)) = (element(candidate), element(target))
        && rank(candidate).is_some()
        && rank(candidate) == rank(target)
        && (!target.ends_with("[]") || candidate.ends_with("[]"))
    {
        if a == b {
            return true;
        }
        if let (Some(a), Some(b)) = (a.strip_prefix("System."), b.strip_prefix("System."))
            && pwsh_runtime::Array::same_storage(a, b)
        {
            return true;
        }
        if a.ends_with(['*', '&', ')']) || const_flag(a, "ISVALUETYPE") == Some(true) {
            return false;
        }
        if subtype(a, b) || parts(&interfaces(a)).any(|s| s == b) {
            return true;
        }
        (candidate, target) = (a, b);
    }
    false
}
pub(super) fn const_flag(name: &str, key: &str) -> Option<bool> {
    if !catalog::is_flag(key) {
        return None;
    }
    if let Some(t) = catalog::lookup(name) {
        return t.flag(key);
    }
    if parameter(name).is_some() {
        return Some(matches!(
            key,
            "ISGENERICPARAMETER"
                | "ISGENERICTYPEPARAMETER"
                | "CONTAINSGENERICPARAMETERS"
                | "ISVISIBLE"
                | "ISPUBLIC"
                | "ISCLASS"
                | "ISAUTOLAYOUT"
                | "ISANSICLASS"
                | "ISSECURITYCRITICAL"
        ));
    }
    if generic(name) != name
        && element(name).is_none()
        && let Some(t) = catalog::lookup(generic(name))
    {
        return match key {
            "ISCONSTRUCTEDGENERICTYPE" => Some(true),
            "ISGENERICTYPEDEFINITION" | "CONTAINSGENERICPARAMETERS" | "ISTYPEDEFINITION" => {
                Some(false)
            }
            _ => t.flag(key),
        };
    }
    let array = rank(name).is_some();
    let pointer = name.ends_with('*');
    let byref = name.ends_with('&');
    let function = name.ends_with(')');
    let compound = array || pointer || byref || function;
    Some(match key {
        "ISARRAY" => array,
        "ISSZARRAY" => array && name.ends_with("[]"),
        "ISVARIABLEBOUNDARRAY" => array && !name.ends_with("[]"),
        "ISPOINTER" => pointer,
        "ISBYREF" => byref,
        "HASELEMENTTYPE" => array || pointer || byref,
        "ISFUNCTIONPOINTER" => function,
        "ISUNMANAGEDFUNCTIONPOINTER" => function && name.starts_with("unmanaged "),
        "ISGENERICTYPE" | "ISCONSTRUCTEDGENERICTYPE" => !compound && name.contains("[["),
        "ISSEALED" | "ISSERIALIZABLE" => array,
        "ISTYPEDEFINITION" => !compound && !name.contains("[["),
        "ISCLASS" | "ISVISIBLE" | "ISPUBLIC" | "ISAUTOLAYOUT" | "ISANSICLASS"
        | "ISSECURITYCRITICAL" => true,
        _ => false,
    })
}
pub(super) fn assembly(name: &str) -> &'static str {
    let mut n = name;
    while let Some(e) = element(n) {
        n = e
    }
    catalog::lookup(n)
        .or_else(|| catalog::lookup(generic(n)))
        .map_or_else(
            || {
                if n.starts_with("System.Management.Automation.") {
                    &crate::members::catalog::AUTOMATION[2..]
                } else {
                    &crate::members::catalog::CORE[2..]
                }
            },
            |t| t.assembly,
        )
}

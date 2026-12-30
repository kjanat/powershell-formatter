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
        member_table(name).map_or("", |t| t.base)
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
// Method-owned parameters have a different identity from parameters
// on the containing type, even when the source names are equal.
pub(super) struct MethodParameter {
    pub member: &'static catalog::Member,
    pub index: usize,
    pub name: &'static str,
}

pub(super) fn method_parameters(m: &catalog::Member) -> impl Iterator<Item = &'static str> {
    let names = (m.generic != 0)
        .then(|| m.text.split_once(m.name))
        .flatten()
        .and_then(|(_, suffix)| suffix.strip_prefix('['))
        .and_then(|args| args.split_once("]("))
        .map_or("", |(params, _)| params);
    names.split(',').filter(|s| !s.is_empty())
}

pub(super) fn method_parameter(name: &str) -> Option<MethodParameter> {
    let (index, rest) = name.strip_prefix("!!")?.split_once(':')?;
    let (token, owner) = rest.split_once(':')?;
    let member = catalog::lookup(owner)?.member(token.parse().ok()?)?;
    let index = index.parse().ok()?;
    let name = method_parameters(member).nth(index)?;
    Some(MethodParameter {
        member,
        index,
        name,
    })
}

pub(in crate::members) fn parameter_name(name: &str) -> Option<&'static str> {
    parameter(name)
        .map(|p| p.parameter.name)
        .or_else(|| method_parameter(name).map(|p| p.name))
}

pub(super) fn generic_arguments(name: &str) -> Vec<Value> {
    collect_arguments(name, ty)
}

pub(super) fn generic_argument_refs(name: &str) -> Option<Vec<TypeRef>> {
    collect_arguments(name, type_ref)
}

fn collect_arguments<T, C: FromIterator<T>>(name: &str, resolve: impl Fn(&str) -> T) -> C {
    if let Some(t) = catalog::lookup(name) {
        if t.name == t.definition {
            return (0..t.parameters.len())
                .map(|i| resolve(&format!("!{i}:{}", t.name)))
                .collect();
        }
        return parts(t.arguments).map(resolve).collect();
    }
    generics::type_arguments(name)
        .into_iter()
        .map(resolve)
        .collect()
}
pub(super) fn root(mut name: &str) -> &str {
    while let Some(inner) = element(name) {
        name = inner;
    }
    name
}

pub(super) fn simple(name: &str) -> &str {
    generic(name).rsplit(['.', '+']).next().unwrap()
}

pub(super) fn simple_name(name: &str) -> String {
    let inner = root(name);
    format!(
        "{}{}",
        parameter_name(inner).unwrap_or_else(|| simple(inner)),
        &name[inner.len()..]
    )
}

// A compound type lives in the module of its element. A constructed
// generic lives in the module of the definition, independent of arguments.
fn defining_type(name: &str) -> Option<&'static Type> {
    let name = root(name);
    catalog::lookup(generic(name))
        .or_else(|| parameter(name).map(|p| p.owner))
        .or_else(|| method_parameter(name).and_then(|p| catalog::lookup(p.member.declaring)))
}

pub(super) fn module(name: &str) -> &'static str {
    defining_type(name).map_or_else(
        || {
            if root(name).starts_with("System.Management.Automation.") {
                "System.Management.Automation.dll"
            } else {
                "System.Private.CoreLib.dll"
            }
        },
        |t| t.module,
    )
}

// The member table of a runtime-created type comes from its generic
// definition or, for arrays, from System.Array.
pub(super) fn member_table(name: &str) -> Option<&'static Type> {
    if rank(name).is_some() {
        catalog::lookup("System.Array")
    } else if element(name).is_some() {
        None
    } else {
        catalog::lookup(name).or_else(|| catalog::lookup(generic(name)))
    }
}

pub(super) const VECTOR_INTERFACES: [&str; 5] = [
    "System.Collections.Generic.IList`1",
    "System.Collections.Generic.ICollection`1",
    "System.Collections.Generic.IEnumerable`1",
    "System.Collections.Generic.IReadOnlyList`1",
    "System.Collections.Generic.IReadOnlyCollection`1",
];

// CLR vectors satisfy a rank-one variable-bound array contract, but
// variable-bound arrays cannot be used where a vector is required.
pub(super) fn array_elements<'a, 'b>(
    source: &'a str,
    target: &'b str,
) -> Option<(&'a str, &'b str)> {
    if rank(source)? != rank(target)? || target.ends_with("[]") && !source.ends_with("[]") {
        return None;
    }
    Some((element(source)?, element(target)?))
}

pub(super) fn vector_argument(target: &str) -> Option<&str> {
    if !VECTOR_INTERFACES.contains(&generic(target)) {
        return None;
    }
    let args = generics::type_arguments(target);
    match args.as_slice() {
        [arg] => Some(*arg),
        _ => None,
    }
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
            for family in VECTOR_INTERFACES {
                names.push_str(&encode(&format!(
                    "|{family}[[{inner}, {}]]",
                    assembly(inner)
                )));
            }
        }
        return Cow::Owned(names);
    }
    generics::interfaces(name).map_or(Cow::Borrowed(""), Cow::Owned)
}
pub(super) fn can_widen(input: &str, target: &str) -> bool {
    let primitive = |n: &str| const_flag(n, Property::IsPrimitive) == Some(true);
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
    let mut alternatives = Vec::new();
    if direct_match(candidate, target, &mut alternatives) {
        return true;
    }
    while let Some(mut pending) = alternatives.pop() {
        while let Some((source, expected)) = pending.pop() {
            let mut next = Vec::new();
            if !direct_match(&source, &expected, &mut next) {
                for mut checks in next {
                    checks.extend_from_slice(&pending);
                    alternatives.push(checks);
                }
                break;
            }
            if pending.is_empty() {
                return true;
            }
        }
    }
    false
}

pub(super) fn same_array_storage(a: &str, b: &str) -> bool {
    a.strip_prefix("System.")
        .zip(b.strip_prefix("System."))
        .is_some_and(|(a, b)| pwsh_runtime::Array::same_storage(a, b))
}

fn direct_match(
    mut candidate: &str,
    mut target: &str,
    choices: &mut Vec<generics::Checks>,
) -> bool {
    // SZ arrays can satisfy a rank-one variable-bound array contract,
    // but not vice versa. Peel matching dimensions without recursing on
    // user-supplied jagged array types.
    loop {
        if candidate.ends_with(['*', '&', ')']) {
            return candidate == target;
        }
        // A boxed T also satisfies Nullable<T>. This conversion does not
        // extend to arrays or to the arguments of variant interfaces.
        if generic(target) == "System.Nullable`1"
            && generics::type_arguments(target).as_slice() == [candidate]
        {
            return true;
        }
        if subtype(candidate, target)
            || generics::variant(candidate, target, false, choices)
            || parts(&interfaces(candidate))
                .any(|s| generics::variant(s, target, candidate.ends_with("[]"), choices))
        {
            return true;
        }
        let Some((a, b)) = array_elements(candidate, target) else {
            return false;
        };
        if a == b || same_array_storage(a, b) {
            return true;
        }
        if const_flag(a, Property::IsValueType) == Some(true) {
            return false;
        }
        (candidate, target) = (a, b);
    }
}
pub(super) fn contains_parameters(name: &str) -> bool {
    let mut pending = vec![root(name)];
    while let Some(t) = pending.pop() {
        if parameter_name(t).is_some()
            || catalog::lookup(t).is_some_and(|def| def.name == def.definition)
        {
            return true;
        }
        if t.contains("[[") {
            pending.extend(generics::type_arguments(t).into_iter().map(root));
        }
    }
    false
}
pub(super) fn const_flag(name: &str, key: Property) -> Option<bool> {
    let flag = catalog::flag_bit(key)?;
    if let Some(t) = catalog::lookup(name) {
        return Some(t.flag(flag));
    }
    if key == Property::ContainsGenericParameters {
        return Some(contains_parameters(name));
    }
    if parameter_name(name).is_some() {
        if matches!(
            key,
            Property::IsGenericTypeParameter | Property::IsGenericMethodParameter
        ) {
            return Some(
                (key == Property::IsGenericMethodParameter) == method_parameter(name).is_some(),
            );
        }
        return Some(matches!(
            key,
            Property::IsGenericParameter
                | Property::IsVisible
                | Property::IsPublic
                | Property::IsClass
                | Property::IsAutoLayout
                | Property::IsAnsiClass
                | Property::IsSecurityCritical
        ));
    }
    if generic(name) != name
        && element(name).is_none()
        && let Some(t) = catalog::lookup(generic(name))
    {
        return match key {
            Property::IsConstructedGenericType => Some(true),
            Property::IsGenericTypeDefinition | Property::IsTypeDefinition => Some(false),
            _ => Some(t.flag(flag)),
        };
    }
    let array = rank(name).is_some();
    let pointer = name.ends_with('*');
    let byref = name.ends_with('&');
    let function = name.ends_with(')');
    let compound = array || pointer || byref || function;
    Some(match key {
        Property::IsArray => array,
        Property::IsSZArray => array && name.ends_with("[]"),
        Property::IsVariableBoundArray => array && !name.ends_with("[]"),
        Property::IsPointer => pointer,
        Property::IsByRef => byref,
        Property::HasElementType => array || pointer || byref,
        Property::IsFunctionPointer => function,
        Property::IsUnmanagedFunctionPointer => function && name.starts_with("unmanaged "),
        Property::IsGenericType | Property::IsConstructedGenericType => {
            !compound && name.contains("[[")
        }
        Property::IsSealed | Property::IsSerializable => array,
        Property::IsTypeDefinition => !compound && !name.contains("[["),
        Property::IsClass
        | Property::IsVisible
        | Property::IsPublic
        | Property::IsAutoLayout
        | Property::IsAnsiClass
        | Property::IsSecurityCritical => true,
        _ => false,
    })
}
pub(in crate::members) fn assembly(name: &str) -> &'static str {
    defining_type(name).map_or_else(
        || {
            if root(name).starts_with("System.Management.Automation.") {
                &crate::members::catalog::AUTOMATION[2..]
            } else {
                &crate::members::catalog::CORE[2..]
            }
        },
        |t| t.assembly,
    )
}

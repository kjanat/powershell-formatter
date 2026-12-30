//! CLR name decomposition, generic arguments and assignability. The shape
//! of an array, pointer, or constructed generic type follows its operands.
use super::*;

pub(super) fn element(name: &str) -> Option<&str> {
    TypeModifier::split_last(name).map(|(base, _)| base)
}
pub(super) fn rank(name: &str) -> Option<usize> {
    TypeModifier::split_last(name)?
        .1
        .array_rank()
        .map(ArrayRank::get)
}
fn parameter_info(name: &str) -> Option<&'static pwsh_runtime::ParameterInfo> {
    if let Some(p) = parameter(name) {
        return p.owner.id.as_definition()?.parameters().get(p.index);
    }
    method_parameter(name).map(|p| p.parameter)
}
pub(super) fn base(name: &str) -> &str {
    if rank(name).is_some() {
        "System.Array"
    } else if let Some(p) = parameter_info(name) {
        p.class_constraint
            .map_or("System.Object", pwsh_runtime::TypeId::encoded_name)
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
    pub parameter: &'static pwsh_runtime::ParameterInfo,
}

pub(super) fn method_parameters(m: &catalog::Member) -> impl Iterator<Item = &'static str> {
    (m.generic != 0)
        .then(|| pwsh_runtime::TypeId::lookup(m.declaring))
        .flatten()
        .and_then(|id| id.method_parameters(m.token))
        .unwrap_or_default()
        .iter()
        .map(|p| p.name)
}

pub(super) fn method_parameter(name: &str) -> Option<MethodParameter> {
    let (index, rest) = name.strip_prefix("!!")?.split_once(':')?;
    let (token, owner) = rest.split_once(':')?;
    let owner = catalog::lookup(owner)?;
    let token = token.parse().ok()?;
    let index = index.parse().ok()?;
    Some(MethodParameter {
        member: owner.member(token)?,
        index,
        parameter: owner.id.method_parameters(token)?.get(index)?,
    })
}

pub(in crate::members) fn parameter_name(name: &str) -> Option<&'static str> {
    parameter(name)
        .map(|p| p.parameter.name)
        .or_else(|| method_parameter(name).map(|p| p.parameter.name))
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
        .or_else(|| catalog::find(generic(name)))
}

fn assembly_id(name: &str) -> Option<AssemblyId> {
    // A named value can carry a non-default assembly when two pinned
    // types share the same CLR full name.
    if let Some((ty, assembly)) = name.split_once(", ")
        && let Some(id) = AssemblyId::lookup(assembly)
        && pwsh_runtime::TypeId::lookup_in(root(ty), id).is_some()
    {
        return Some(id);
    }
    pwsh_runtime::TypeId::lookup(generic(root(name)))
        .or_else(|| defining_type(name).map(|t| t.id))
        .map(pwsh_runtime::TypeId::assembly)
}

pub(super) fn owner_assembly(closed: Option<&TypeSignature>, name: &str) -> Option<AssemblyId> {
    closed
        .map(TypeSignature::assembly)
        .or_else(|| assembly_id(name))
}

pub(super) fn module(name: &str) -> Option<&'static str> {
    assembly_id(name).map(AssemblyId::module)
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

// A vector may be assigned to a rank-one general array. The converse
// is not guaranteed because the lower bound may differ from zero.
pub(super) fn compatible_arrays(source: TypeModifier, target: TypeModifier) -> bool {
    source.array_rank().is_some()
        && source.array_rank() == target.array_rank()
        && (target != TypeModifier::Vector || source == TypeModifier::Vector)
}

pub(super) fn array_elements<'a, 'b>(
    source: &'a str,
    target: &'b str,
) -> Option<(&'a str, &'b str)> {
    let (a, source) = TypeModifier::split_last(source)?;
    let (b, target) = TypeModifier::split_last(target)?;
    compatible_arrays(source, target).then_some((a, b))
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

pub(super) fn interfaces(name: &str, signature: Option<&TypeSignature>) -> Cow<'static, str> {
    if let Some(t) = catalog::lookup(name) {
        return t.interfaces.into();
    }
    if let Some((inner, modifier)) = TypeModifier::split_last(name)
        && modifier.array_rank().is_some()
    {
        let mut names = catalog::lookup("System.Array")
            .unwrap()
            .interfaces
            .to_owned();
        if modifier == TypeModifier::Vector && !inner.ends_with('*') {
            if signature.is_some() {
                // Substitute the actual edge in inherited_type. A function
                // pointer element has no name that can be assembly qualified.
                for family in VECTOR_INTERFACES {
                    names.push_str(&format!("|{family}[T]"));
                }
            } else if let Some(owner) = assembly(inner) {
                for family in VECTOR_INTERFACES {
                    names.push_str(&encode(&format!("|{family}[[{inner}, {owner}]]")));
                }
            }
        }
        return Cow::Owned(names);
    }
    if let Some(p) = parameter_info(name) {
        let mut names = Vec::new();
        for class in p
            .constraints
            .iter()
            .filter_map(|s| pwsh_runtime::TypeId::lookup(s))
            .filter(|t| !t.is_interface())
        {
            for &interface in class.interfaces() {
                if !names.contains(&interface) {
                    names.push(interface);
                }
            }
        }
        if !names.is_empty() {
            return Cow::Owned(names.join("|"));
        }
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
            || parts(&interfaces(candidate, None))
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
pub(super) fn modifier_flag(modifier: Option<TypeModifier>, key: Property) -> Option<bool> {
    Some(match key {
        Property::IsArray => modifier.and_then(TypeModifier::array_rank).is_some(),
        Property::IsSZArray => modifier == Some(TypeModifier::Vector),
        Property::IsVariableBoundArray => matches!(modifier, Some(TypeModifier::Array(_))),
        Property::IsPointer => modifier == Some(TypeModifier::Pointer),
        Property::IsByRef => modifier == Some(TypeModifier::ByRef),
        Property::HasElementType => modifier.is_some(),
        _ => return None,
    })
}

pub(super) fn const_flag(name: &str, key: Property) -> Option<bool> {
    let flag = catalog::flag_bit(key)?;
    if let Some(t) = catalog::lookup(name) {
        return Some(t.flag(flag));
    }
    if key == Property::ContainsGenericParameters {
        return Some(contains_parameters(name));
    }
    if let Some((flags, method)) = parameter(name)
        .map(|p| (p.parameter.flags, false))
        .or_else(|| method_parameter(name).map(|p| (p.parameter.flags, true)))
    {
        if matches!(key, Property::IsValueType | Property::IsClass) {
            let value =
                flags.contains(pwsh_runtime::enums::GenericParameterAttributes::NON_NULLABLE_VALUE);
            return Some((key == Property::IsValueType) == value);
        }
        if matches!(
            key,
            Property::IsGenericTypeParameter | Property::IsGenericMethodParameter
        ) {
            return Some((key == Property::IsGenericMethodParameter) == method);
        }
        return Some(matches!(
            key,
            Property::IsGenericParameter
                | Property::IsVisible
                | Property::IsPublic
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
    let modifier = TypeModifier::split_last(name).map(|(_, m)| m);
    if let Some(flag) = modifier_flag(modifier, key) {
        return Some(flag);
    }
    let array = modifier.and_then(TypeModifier::array_rank).is_some();
    let function = name.ends_with(')');
    let compound = modifier.is_some() || function;
    Some(match key {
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
pub(super) fn assembly(name: &str) -> Option<&'static str> {
    assembly_id(name).map(AssemblyId::name)
}

#[test]
fn same_full_name_in_distinct_assemblies_preserves_metadata_identity() {
    use pwsh_runtime::TypeId;
    let name = "System.Text.ValueStringBuilder";
    let uri = TypeId::lookup("System.Uri").unwrap().assembly();
    let core = TypeRef::from(TypeId::lookup_in(name, AssemblyId::CORE).unwrap());
    let other = TypeRef::from(TypeId::lookup_in(name, uri).unwrap());
    assert!(metadata_definition(&core) != metadata_definition(&other));
    let qualified = Value::from(other.with_modifier(TypeModifier::Pointer).unwrap());
    let Value::Type(name) = &qualified else {
        panic!("expected named type")
    };
    assert_eq!(module(name), Some(uri.module()));
    assert_eq!(TypeRef::try_from(qualified).unwrap().assembly(), Ok(uri));
    assert_eq!(assembly("System.Management.Automation.DoesNotExist"), None);
    assert_eq!(assembly("System.DoesNotExist"), None);
}

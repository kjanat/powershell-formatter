//! Closed generic types use the CLR's assembly-qualified argument syntax.
//! Catalogue constraints and variance flags belong to the generic definition.
use super::*;

use pwsh_runtime::GenericArgument;
use pwsh_runtime::TypeRef;
use pwsh_runtime::TypeSignature;
use pwsh_runtime::enums::GenericParameterAttributes as Attributes;

// Split at commas outside nested argument lists and array ranks.
pub(super) fn arguments(text: &str) -> impl Iterator<Item = &str> {
    let mut depth = 0usize;
    text.split(move |c| match c {
        '[' => {
            depth += 1;
            false
        }
        ']' => {
            depth = depth.saturating_sub(1);
            false
        }
        ',' => depth == 0,
        _ => false,
    })
    .map(str::trim)
}

pub(super) fn type_arguments(name: &str) -> Vec<&str> {
    let Some((_, body)) = name.strip_suffix(']').and_then(|n| n.split_once('[')) else {
        return Vec::new();
    };
    if element(name).is_some() {
        return Vec::new();
    }
    arguments(body)
        .filter_map(|arg| {
            let text = arg.strip_prefix('[')?.strip_suffix(']')?;
            text.strip_suffix("@C")
                .or_else(|| text.strip_suffix("@P"))
                .or_else(|| arguments(text).next())
        })
        .collect()
}

pub(super) fn constructed(definition: &str, args: &[impl AsRef<str>]) -> String {
    let entries = args
        .iter()
        .map(|arg| {
            let n = arg.as_ref();
            format!("[{n}, {}]", assembly(n))
        })
        .collect::<Vec<_>>()
        .join(",");
    encode(&format!("{definition}[{entries}]")).into_owned()
}

fn value_type(name: &str) -> bool {
    const_flag(name, Property::IsValueType) == Some(true)
        || parameter(name)
            .is_some_and(|p| p.parameter.flags.contains(Attributes::NON_NULLABLE_VALUE))
}

// A struct may be boxed when assigned directly to object or an interface.
// Variance requires a reference conversion, even through a shared signature.
fn value_type_ref(ty: &TypeRef) -> bool {
    match ty {
        TypeRef::Named(name) => value_type(name),
        TypeRef::Signature(s) => s.suffix().is_empty() && s.definition().is_some_and(value_type),
    }
}

fn satisfies(param: &catalog::GenericParameter, arg: &str, definition: &str, result: &str) -> bool {
    let flags = param.flags;
    if !flags.contains(Attributes::ALLOW_BY_REF_LIKE)
        && const_flag(arg, Property::IsByRefLike) == Some(true)
    {
        return false;
    }
    let value = value_type(arg);
    if flags.contains(Attributes::REFERENCE) && value
        || flags.contains(Attributes::NON_NULLABLE_VALUE)
            && (!value || generic(arg) == "System.Nullable`1")
    {
        return false;
    }
    if flags.contains(Attributes::DEFAULT_CONSTRUCTOR)
        && !value
        && !parameter(arg)
            .is_some_and(|p| p.parameter.flags.contains(Attributes::DEFAULT_CONSTRUCTOR))
        && !member_table(arg).is_some_and(|t| {
            t.members()
                .any(|m| m.name == ".ctor" && m.mask & 16 != 0 && m.parameters.is_empty())
        })
    {
        return false;
    }
    parts(param.constraints).all(|constraint| {
        // A self-referential interface (e.g. INumber<TSelf>) constrains
        // the argument to implement the precise constructed interface.
        if constraint == "System.ValueType" && value {
            return true;
        }
        let target = if constraint == definition {
            result
        } else {
            constraint
        };
        // TSelf on the open definition only promises that definition's
        // original argument list. Substituting different siblings changes
        // the constraint even when the interface name stays the same.
        if let Some(p) = parameter(arg)
            && parts(p.parameter.constraints).any(|s| s == target)
        {
            return true;
        }
        assignable(arg, target)
    })
}

// Branching constructions can refer to the same previous type in several
// positions. Keep typed edges, including through subsequent unary wrappers.
pub(super) fn signature(definition: &str, args: Vec<TypeRef>, suffix: &str) -> TypeRef {
    let args = args
        .into_iter()
        .map(signature_child)
        .map(|ty| GenericArgument {
            assembly: assembly(ty.defining_name()),
            ty,
        })
        .collect();
    TypeRef::Signature(TypeSignature::generic(definition.into(), args).with_suffix(suffix))
}

// Normalize literal and reflected closed types to the same representation
// as MakeGenericType. Existing catalogue entries are already interned.
pub(super) fn shared(name: &str) -> Option<TypeRef> {
    if !name.contains("],[") || catalog::lookup(root(name)).is_some() {
        return None;
    }
    let mut work = vec![(name, false)];
    let mut values = Vec::new();
    while let Some((text, finish)) = work.pop() {
        let inner = root(text);
        let definition = generic(inner);
        let args = type_arguments(inner);
        if args.is_empty() || catalog::lookup(inner).is_some() {
            values.push(TypeRef::Named(expand_type(text).into()));
        } else if finish {
            let start = values.len().checked_sub(args.len())?;
            if args.len() > 1
                || values[start..]
                    .iter()
                    .any(|v| matches!(v, TypeRef::Signature(_)))
            {
                let children = values.split_off(start);
                values.push(signature(definition, children, &text[inner.len()..]));
            } else {
                values.truncate(start);
                values.push(TypeRef::Named(expand_type(text).into()));
            }
        } else {
            work.push((text, true));
            work.extend(args.into_iter().rev().map(|arg| (arg, false)));
        }
    }
    values.pop()
}

// Interface templates come from the catalogue. Their arguments are
// definition parameters or concrete types, e.g. TSelf,TSelf,System.Boolean.
// Substitute the actual values directly so shared children stay shared.
fn inherited(s: &TypeSignature, template: &str) -> Option<TypeRef> {
    if s.suffix().is_empty()
        && let Some(d) = catalog::lookup(s.definition()?)
        && let Some(i) = d.parameters.iter().position(|p| p.name == template)
    {
        return s.parameter(i).cloned();
    }
    let (family, params) = template.strip_suffix(']')?.split_once('[')?;
    if let Some(element) = s.suffix().strip_suffix("[]") {
        return Some(signature(
            family,
            vec![TypeRef::Signature(s.with_suffix(element))],
            "",
        ));
    }
    let def = catalog::lookup(s.definition()?)?;
    let args = arguments(params)
        .map(|name| {
            def.parameters
                .iter()
                .position(|p| p.name == name)
                .and_then(|i| s.parameter(i))
                .cloned()
                .or_else(|| type_ref(name))
        })
        .collect::<Option<_>>()?;
    Some(signature(family, args, ""))
}

pub(super) fn inherited_type(receiver: &Value, template: &str) -> Value {
    if let Value::TypeSignature(s) = receiver
        && let Some(value) = inherited(s, template)
    {
        return value.into();
    }
    ty(template)
}

// Peel only the array shape. Expanding the underlying signature here
// would duplicate shared generic arguments just to compare ranks.
fn named_target(s: &TypeSignature, mut target: &str) -> bool {
    let mut suffix = s.suffix();
    while rank(suffix).is_some() {
        if target == "System.Array" || assignable("System.Array", target) {
            return true;
        }
        if let Some((source_element, target_element)) = array_elements(suffix, target) {
            (suffix, target) = (source_element, target_element);
        } else if let Some(source_element) = suffix.strip_suffix("[]")
            && let Some(target_element) = vector_argument(target)
        {
            (suffix, target) = (source_element, target_element);
        } else {
            return false;
        }
    }
    suffix.is_empty()
        && s.definition().is_some_and(|d| {
            (s.suffix().is_empty() || !value_type(d))
                && (subtype(d, target)
                    || catalog::lookup(d)
                        .is_some_and(|def| parts(def.interfaces).any(|i| i == target)))
        })
}

fn matching_modifiers(mut source: &str, mut target: &str) -> bool {
    while source != target {
        let Some(elements) = array_elements(source, target) else {
            return false;
        };
        (source, target) = elements;
    }
    true
}

// Normalize the closed name on either side of a mixed comparison.
// Contravariant parameters reverse the direction of assignability.
fn closed_signature(name: &str) -> Option<TypeRef> {
    let name = encode(name);
    let inner = root(&name);
    let definition = generic(inner);
    if definition == inner {
        return None;
    }
    Some(signature(
        definition,
        generic_argument_refs(inner)?,
        &name[inner.len()..],
    ))
}

pub(in crate::members) fn type_assignable(source: TypeRef, target: TypeRef) -> bool {
    let mut pending = vec![(source, target)];
    while let Some((source, target)) = pending.pop() {
        if source == target {
            continue;
        }
        match (&source, &target) {
            (_, TypeRef::Signature(b))
                if b.definition() == Some("System.Nullable`1")
                    && b.suffix().is_empty()
                    && b.parameter(0) == Some(&source) => {}
            (TypeRef::Named(a), TypeRef::Named(b)) if assignable(&encode(a), &encode(b)) => {}
            (TypeRef::Signature(s), TypeRef::Named(t)) if named_target(s, &encode(t)) => {}
            (TypeRef::Signature(_), TypeRef::Named(t)) => {
                let Some(closed) = closed_signature(t) else {
                    return false;
                };
                pending.push((source, closed));
            }
            (TypeRef::Named(s), TypeRef::Signature(_)) => {
                let Some(closed) = closed_signature(s) else {
                    return false;
                };
                pending.push((closed, target));
            }
            (TypeRef::Signature(a), TypeRef::Signature(b))
                if b.suffix().is_empty()
                    && b.definition()
                        .is_some_and(|d| VECTOR_INTERFACES.contains(&d))
                    && b.parameters().len() == 1
                    && let Some(parameter) = b.parameter(0)
                    && let Some(element) = a.suffix().strip_suffix("[]") =>
            {
                let element = TypeRef::Signature(a.with_suffix(element));
                if &element == parameter {
                    continue;
                }
                if value_type_ref(&element) || value_type_ref(parameter) {
                    return false;
                }
                pending.push((element, parameter.clone()));
            }
            (TypeRef::Signature(a), TypeRef::Signature(b))
                if matching_modifiers(a.suffix(), b.suffix()) =>
            {
                if a.with_suffix("") == b.with_suffix("") {
                    continue;
                }
                // Matching array ranks do not permit boxing the innermost
                // element to one of its implemented interfaces.
                if !a.suffix().is_empty() && a.definition().is_some_and(value_type) {
                    return false;
                }
                let Some(def) = a.definition().and_then(catalog::lookup) else {
                    return false;
                };
                if a.definition() != b.definition() {
                    let Some(interface) = parts(def.interfaces)
                        .find(|i| {
                            i.split_once('[')
                                .is_some_and(|(family, _)| Some(family) == b.definition())
                        })
                        .and_then(|i| inherited(&a.with_suffix(""), i))
                    else {
                        return false;
                    };
                    pending.push((interface, TypeRef::Signature(b.with_suffix(""))));
                    continue;
                }
                if a.parameters().len() != def.parameters.len()
                    || b.parameters().len() != def.parameters.len()
                {
                    return false;
                }
                for ((left, right), p) in a.parameters().zip(b.parameters()).zip(def.parameters) {
                    if left == right {
                        continue;
                    }
                    if value_type_ref(left) || value_type_ref(right) {
                        return false;
                    }
                    match p.flags.intersection(Attributes::VARIANCE_MASK) {
                        Attributes::COVARIANT => pending.push((left.clone(), right.clone())),
                        Attributes::CONTRAVARIANT => pending.push((right.clone(), left.clone())),
                        _ => return false,
                    }
                }
            }
            _ => return false,
        }
    }
    true
}

const ARITY: &str = "The number of generic arguments provided doesn't equal the arity of the generic type definition. (Parameter 'typeArguments')";

pub(super) fn invoke(
    frame: &Frame<'_>,
    call: &Call<'_>,
    definition: Option<&Type>,
) -> Result<Value, Error> {
    let args = call.args;
    if matches!(args, [Value::Null | Value::AutomationNull]) {
        return Err(call.null("typeArguments"));
    }
    let elements = match args {
        [Value::Object(h)] if let Ok(Object::Array(a)) = frame.inspect(*h) => Some(&a[..]),
        _ => None,
    };
    // A scalar enum or Char can bind to the Type[] length constructor.
    // Its elements are all null, so only the length is needed here.
    let null_count = match args {
        [v @ (Value::Enum(..) | Value::Char(_))] => number(v),
        [Value::Metadata(m)]
            if catalog::lookup(&m.type_name).is_some_and(|t| t.underlying.is_some()) =>
        {
            Some(m.token)
        }
        _ => None,
    };
    let values = elements.unwrap_or(args);
    let mut children = Vec::new();
    if null_count.is_none() {
        for value in values {
            if matches!(value, Value::Null | Value::AutomationNull) {
                continue;
            }
            let converted =
                types::convert_type(frame, value.clone(), call.span).map_err(|err| {
                    let params = if elements.is_some() { &args[0] } else { value };
                    call.parameter_conversion(frame, params, elements.is_some(), err)
                })?;
            let arg = TypeRef::try_from(converted).map_err(|_| call.null("typeArguments"))?;
            children.push(arg);
        }
    }
    let Some(def) = definition.filter(|t| t.name == t.definition) else {
        return Err(call.error("InvalidOperationException",format!("{} is not a GenericTypeDefinition. MakeGenericType may only be called on a type for which Type.IsGenericTypeDefinition is true.", call.name)));
    };
    let count = null_count.map_or(values.len(), |n| n as usize);
    if count != def.parameters.len() {
        return Err(call.error("ArgumentException", ARITY));
    }
    if null_count.is_some() || children.len() != count {
        return Err(call.error("ArgumentNullException", "Value cannot be null."));
    }
    crate::limits::materialized_items::<GenericArgument>(frame, count, call.span)?;
    let invalid = match make(def, children, "") {
        Ok(ty) => return Ok(ty.into()),
        Err(invalid) => invalid,
    };
    // Only the rejected argument needs its expanded display text. A valid
    // function pointer array can contain an arbitrarily large shared DAG.
    let display = match &invalid.ty {
        TypeRef::Named(name) => display_type(name),
        TypeRef::Signature(s) => {
            crate::limits::materialized_string(frame, s.units(), call.span)?;
            s.to_string()
        }
    };
    let detail = if let Some(index) = invalid.constraint {
        let names = parts(def.arguments).collect::<Vec<_>>().join(",");
        let kind = if matches!(&invalid.ty, TypeRef::Named(name) if parameter(name).is_some()) {
            "type parameter"
        } else {
            "type"
        };
        format!(
            "GenericArguments[{index}], '{display}', on '{}[{names}]' violates the constraint of {kind} '{}'.",
            def.name, def.parameters[index].name
        )
    } else {
        format!("The type '{display}' may not be used as a type argument.")
    };
    Err(call.error("ArgumentException", detail))
}

struct InvalidArgument {
    ty: TypeRef,
    constraint: Option<usize>,
}

// Both callers check arity before construction. Catalogue constraints use
// the outer name and modifiers, while graph edges retain the exact child.
fn make(def: &Type, args: Vec<TypeRef>, suffix: &str) -> Result<TypeRef, InvalidArgument> {
    let mut names = Vec::with_capacity(args.len());
    for ty in &args {
        let name = match ty {
            TypeRef::Named(name) => encode(name),
            TypeRef::Signature(s) => match s.definition() {
                Some(def) => Cow::Owned(format!("{def}{}", s.suffix())),
                // A function pointer has no CLR FullName. Its array shape
                // is a valid argument, but the bare function pointer is not.
                None => Cow::Borrowed(s.suffix()),
            },
        };
        if name.is_empty() || name == "System.Void" || name.ends_with(['*', '&', ')']) {
            return Err(InvalidArgument {
                ty: ty.clone(),
                constraint: None,
            });
        }
        names.push(name);
    }
    if names.iter().enumerate().all(|(index, name)| {
        parameter(name).is_some_and(|p| p.index == index && p.owner.name == def.name)
    }) {
        return Ok(TypeRef::Named(format!("{}{suffix}", def.name).into()));
    }
    let mut result = constructed(def.name, &names);
    for (index, (arg, param)) in names.iter().zip(def.parameters).enumerate() {
        if !satisfies(param, arg, def.name, &result) {
            return Err(InvalidArgument {
                ty: args[index].clone(),
                constraint: Some(index),
            });
        }
    }
    if args.iter().any(|arg| matches!(arg, TypeRef::Signature(_)))
        || args.len() > 1 && catalog::lookup(&result).is_none()
    {
        return Ok(signature(def.name, args, suffix));
    }
    result.push_str(suffix);
    Ok(TypeRef::Named(expand_type(&result).into()))
}

// Resolve script forms such as Nullable[int] against the same catalogue
// and constraints as MakeGenericType. Use an explicit stack for nesting.
pub(super) fn literal(name: &str) -> Option<Value> {
    enum Step<'a> {
        Resolve(&'a str),
        Construct(&'static Type, &'a str),
    }
    let mut work = vec![Step::Resolve(name)];
    let mut results = Vec::new();
    while let Some(step) = work.pop() {
        match step {
            Step::Resolve(text) => {
                let mut root = text;
                while let Some((inner, _)) = pwsh_runtime::split_array_type(root) {
                    root = inner;
                }
                let Some((prefix, body)) = root.strip_suffix(']').and_then(|s| s.split_once('['))
                else {
                    if text == name || text.contains('[') && text == root {
                        return None;
                    }
                    let value = types::literal(text, Span::default()).ok()?;
                    results.push(TypeRef::try_from(value).ok()?);
                    continue;
                };
                let params: Vec<_> = arguments(body).collect();
                let def = catalog::find(&format!("{}`{}", prefix.trim(), params.len()))?;
                if def.parameters.len() != params.len() {
                    return None;
                }
                work.push(Step::Construct(def, &text[root.len()..]));
                work.extend(params.into_iter().rev().map(Step::Resolve));
            }
            Step::Construct(def, suffix) => {
                let start = results.len().checked_sub(def.parameters.len())?;
                let arguments = results.split_off(start);
                results.push(make(def, arguments, suffix).ok()?);
            }
        }
    }
    results.pop().map(Value::from)
}

// Generic definitions list inherited interfaces in terms of T, TSelf,
// etc. Substitute actual arguments when no closed catalogue entry exists.
pub(super) fn interfaces(name: &str) -> Option<String> {
    let def = catalog::lookup(generic(name))?;
    let args = type_arguments(name);
    if args.is_empty() || args.len() != def.parameters.len() {
        return None;
    }
    let substitution = Substitution::new(name);
    let interfaces = parts(def.interfaces)
        .map(|t| substitution.resolve(t))
        .collect::<Vec<_>>();
    Some(interfaces.join("|"))
}

// Each candidate interface contributes a conjunction of argument checks.
// Defer those checks to the caller so even types built by repeated calls
// to MakeGenericType consume no native stack per level of nesting.
pub(super) type Checks = Vec<(String, String)>;
pub(super) fn variant(actual: &str, target: &str, vector: bool, choices: &mut Vec<Checks>) -> bool {
    if actual == target {
        return true;
    }
    let name = generic(actual);
    if name == actual || name != generic(target) {
        return false;
    }
    let Some(def) = catalog::lookup(name) else {
        return false;
    };
    let a = type_arguments(actual);
    let b = type_arguments(target);
    if a.is_empty() || a.len() != def.parameters.len() || b.len() != a.len() {
        return false;
    }
    let mut checks = Checks::new();
    for ((a, b), param) in a.into_iter().zip(b).zip(def.parameters) {
        // SZ arrays expose their signed/unsigned storage compatibility
        // through their generic interfaces. Generic values stay invariant.
        if a == b || vector && same_array_storage(a, b) {
            continue;
        }
        if value_type(a) || value_type(b) {
            return false;
        }
        let pair = match param.flags.intersection(Attributes::VARIANCE_MASK) {
            Attributes::COVARIANT => (a, b),
            Attributes::CONTRAVARIANT => (b, a),
            // CLR SZ arrays additionally support reference covariance
            // through IList<T> and ICollection<T>. Ordinary lists do not.
            _ if vector => (a, b),
            _ => return false,
        };
        checks.push((pair.0.to_owned(), pair.1.to_owned()));
    }
    if checks.is_empty() {
        return true;
    }
    choices.push(checks);
    false
}

// Type.ToString omits assembly qualification even for arguments outside
// CoreLib. Walk the shape iteratively, preserving element-type suffixes.
pub(in crate::members) fn generic_display(name: &str) -> Option<String> {
    enum Part<'a> {
        Type(&'a str),
        Literal(&'a str),
    }
    if !name.contains("[[") && !name.starts_with('!') && !root(name).contains('`') {
        return None;
    }
    let mut out = String::new();
    let mut work = vec![Part::Type(name)];
    while let Some(part) = work.pop() {
        let name = match part {
            Part::Type(name) => name,
            Part::Literal(text) => {
                out.push_str(text);
                continue;
            }
        };
        let inner = root(name);
        let suffix = &name[inner.len()..];
        if let Some(param) = parameter_name(inner) {
            out.push_str(param);
            out.push_str(suffix);
            continue;
        }
        let args = if inner.contains("[[") {
            type_arguments(inner)
        } else if let Some(t) = catalog::lookup(inner).filter(|t| t.name == t.definition) {
            parts(t.arguments).collect()
        } else {
            Vec::new()
        };
        if args.is_empty() {
            out.push_str(name);
            continue;
        }
        out.push_str(generic(inner));
        out.push('[');
        work.push(Part::Literal(suffix));
        work.push(Part::Literal("]"));
        for (i, arg) in args.into_iter().enumerate().rev() {
            work.push(Part::Type(arg));
            if i != 0 {
                work.push(Part::Literal(","));
            }
        }
    }
    Some(out)
}

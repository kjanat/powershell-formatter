//! Closed generic types use the CLR's assembly-qualified argument syntax.
//! Catalogue constraints and variance flags belong to the generic definition.
use super::*;

use pwsh_runtime::DefinitionId;
use pwsh_runtime::GenericArgument;
use pwsh_runtime::GenericBinding;
use pwsh_runtime::SignatureError;
use pwsh_runtime::TypeId;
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

pub(super) fn constructed(definition: &str, args: &[impl AsRef<str>]) -> Option<String> {
    let entries = args
        .iter()
        .map(|arg| {
            let n = arg.as_ref();
            Some(format!("[{n}, {}]", assembly(n)?))
        })
        .collect::<Option<Vec<_>>>()?
        .join(",");
    Some(encode(&format!("{definition}[{entries}]")).into_owned())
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
        TypeRef::Signature(s) => {
            s.modifiers().is_empty() && s.definition_id().is_some_and(DefinitionId::is_value_type)
        }
    }
}

// Substitution and MakeGenericType both use the same validated edges.
pub(super) fn signature(
    definition: &str,
    args: Vec<TypeRef>,
    suffix: TypeModifiers,
) -> Option<TypeRef> {
    let definition = DefinitionId::lookup(definition)?;
    let args = args
        .into_iter()
        .map(GenericArgument::try_from)
        .collect::<Result<_, _>>()
        .ok()?;
    let sig = TypeSignature::generic(definition, args).ok()?;
    Some(TypeRef::Signature(sig.with_modifiers(suffix)?))
}

// Normalize literal and reflected closed types to the same representation
// as MakeGenericType. Existing catalogue entries are already interned.
pub(super) fn shared(name: &str) -> Option<TypeRef> {
    if !name.contains("[[") || name.starts_with('!') || catalog::lookup(root(name)).is_some() {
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
            let children = values.split_off(start);
            values.push(signature(
                definition,
                children,
                text[inner.len()..].parse::<TypeModifiers>().ok()?,
            )?);
        } else {
            work.push((text, true));
            work.extend(args.into_iter().rev().map(|arg| (arg, false)));
        }
    }
    values.pop()
}

// Recurse only into finite catalogue templates, never into a substituted
// argument. For example, Dictionary<K,V> implements IEnumerable<KeyValuePair<K,V>>.
fn inherited(s: &TypeSignature, template: &str) -> Option<TypeRef> {
    if s.modifiers().is_vector() {
        return signature(
            template.strip_suffix("[T]")?,
            vec![TypeRef::Signature(s.element_type()?)],
            TypeModifiers::default(),
        );
    }
    let def = s.definition_id()?;
    let base = root(template);
    let modifiers = template[base.len()..].parse::<TypeModifiers>().ok()?;
    if let Some(i) = def.parameters().iter().position(|p| p.name == base) {
        let argument = s.parameter(i)?;
        return if modifiers.is_empty() {
            Some(argument.clone())
        } else {
            argument.with_modifiers(modifiers).ok()
        };
    }
    if !base.contains("[[")
        && let Some((family, params)) = base.strip_suffix(']').and_then(|b| b.split_once('['))
    {
        // A self interface can mention its receiver in several slots.
        if family == def.name() && arguments(params).eq(def.parameters().iter().map(|p| p.name)) {
            return Some(TypeRef::Signature(s.with_modifiers(modifiers)?));
        }
        let args = arguments(params)
            .map(|name| inherited(s, name))
            .collect::<Option<_>>()?;
        return signature(family, args, modifiers);
    }
    type_ref(template)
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
    for &source in s.modifiers().as_slice().iter().rev() {
        if source.array_rank().is_none() {
            return false;
        }
        if target == "System.Array" || assignable("System.Array", target) {
            return true;
        }
        if let Some((inner, modifier)) = TypeModifier::split_last(target)
            && compatible_arrays(source, modifier)
        {
            target = inner;
        } else if source == TypeModifier::Vector
            && let Some(inner) = vector_argument(target)
        {
            target = inner;
        } else {
            return false;
        }
    }
    s.definition().is_some_and(|d| {
        (s.modifiers().is_empty() || !value_type(d))
            && (subtype(d, target)
                || catalog::lookup(d).is_some_and(|def| parts(def.interfaces).any(|i| i == target)))
    })
}

fn matching_modifiers(source: &[TypeModifier], target: &[TypeModifier]) -> bool {
    source.len() == target.len()
        && source
            .iter()
            .zip(target)
            .all(|(&a, &b)| a == b || compatible_arrays(a, b))
}

// Normalize the closed name on either side of a mixed comparison.
// Contravariant parameters reverse the direction of assignability.
pub(super) fn closed_signature(name: &str) -> Option<TypeRef> {
    let name = encode(name);
    let inner = root(&name);
    let definition = generic(inner);
    if definition == inner {
        return None;
    }
    signature(
        definition,
        generic_argument_refs(inner)?,
        name[inner.len()..].parse::<TypeModifiers>().ok()?,
    )
}

// A vector may implement the target interface beneath compatible outer
// layers. Peel those layers together, copying the remaining prefix once.
// An interior pointer fixes its pointee and prevents this conversion.
fn vector_element(ty: &TypeRef, target: &TypeModifiers) -> Option<TypeRef> {
    let outer = target.as_slice();
    if let Some((_, inner)) = outer.split_last()
        && inner.contains(&TypeModifier::Pointer)
    {
        return None;
    }
    match ty {
        TypeRef::Named(n) => {
            let mut name = n.as_ref();
            for &expected in outer.iter().rev() {
                let (base, actual) = TypeModifier::split_last(name)?;
                if actual != expected && !compatible_arrays(actual, expected) {
                    return None;
                }
                name = base;
            }
            type_ref(name.strip_suffix("[]")?)
        }
        TypeRef::Signature(s) => {
            let source = s.modifiers().as_slice();
            let (remaining, wrappers) = source.split_at(source.len().checked_sub(outer.len())?);
            let prefix = remaining.strip_suffix(&[TypeModifier::Vector])?;
            if !matching_modifiers(wrappers, outer) {
                return None;
            }
            let modifiers = TypeModifiers::try_from(prefix.to_vec()).ok()?;
            Some(TypeRef::Signature(s.with_modifiers(modifiers)?))
        }
    }
}

// Array.Copy checks the element types even when the range is empty.
// Boxing, unboxing and reference downcasts are checked again on each store.
// A possible interface conversion can also succeed for individual items.
pub(in crate::members) fn copy_compatible(source: TypeRef, target: TypeRef) -> bool {
    fn interface(ty: &TypeRef) -> bool {
        match ty {
            TypeRef::Named(_) => ty.catalog_id().is_some_and(TypeId::is_interface),
            TypeRef::Signature(s) => {
                s.modifiers().is_empty()
                    && s.definition_id()
                        .is_some_and(|id| id.type_id().is_interface())
            }
        }
    }
    if source == target {
        return true;
    }
    match (value_type_ref(&source), value_type_ref(&target)) {
        // Widening and signed pairs are handled by the numeric copy path.
        // T and Nullable<T> have different storage despite assignability.
        (true, true) => false,
        (true, false) => type_assignable(source, target),
        (false, true) => type_assignable(target, source),
        (false, false) => {
            interface(&source)
                || interface(&target)
                || type_assignable(source.clone(), target.clone())
                || type_assignable(target, source)
        }
    }
}

pub(in crate::members) fn type_assignable(source: TypeRef, target: TypeRef) -> bool {
    // Every queued obligation must hold. The same ordered pair can recur
    // through several variant slots. Normalize names before memoizing so
    // conversion of an interned name to its graph cannot discharge a check.
    let mut seen = std::collections::HashSet::new();
    let mut pending = vec![(source, target)];
    while let Some((source, target)) = pending.pop() {
        if source == target {
            continue;
        }
        if let (TypeRef::Signature(a), TypeRef::Signature(b)) = (&source, &target)
            && !seen.insert((a.clone(), b.clone()))
        {
            continue;
        }
        match (&source, &target) {
            (_, TypeRef::Signature(b))
                if b.definition() == Some("System.Nullable`1")
                    && b.modifiers().is_empty()
                    && b.parameter(0) == Some(&source) => {}
            (TypeRef::Named(a), TypeRef::Named(b)) if assignable(&encode(a), &encode(b)) => {}
            (TypeRef::Signature(s), TypeRef::Named(t)) if named_target(s, &encode(t)) => {}
            (TypeRef::Signature(_), TypeRef::Named(t)) => {
                let Some(closed) = closed_signature(t) else {
                    return false;
                };
                pending.push((source, closed));
            }
            (_, TypeRef::Signature(b))
                if b.definition()
                    .is_some_and(|d| VECTOR_INTERFACES.contains(&d))
                    && let Some(parameter) = b.parameter(0)
                    && let Some(element) = vector_element(&source, b.modifiers()) =>
            {
                if &element == parameter
                    || matches!((&element,parameter),
                    (TypeRef::Named(a),TypeRef::Named(b)) if same_array_storage(a,b))
                {
                    continue;
                }
                if value_type_ref(&element) || value_type_ref(parameter) {
                    return false;
                }
                pending.push((element, parameter.clone()));
            }
            (TypeRef::Named(s), TypeRef::Signature(b)) => {
                // A boxed scalar can implement a closed interface even
                // though its own type has no generic definition.
                if let Some(id) = b.catalog_id()
                    && assignable(&encode(s), id.encoded_name())
                {
                    continue;
                }
                let Some(closed) = closed_signature(s) else {
                    return false;
                };
                pending.push((closed, target));
            }
            (TypeRef::Signature(a), TypeRef::Signature(b))
                if matching_modifiers(a.modifiers().as_slice(), b.modifiers().as_slice()) =>
            {
                let same_base = a.without_modifiers() == b.without_modifiers();
                // Only an outermost pointer allows variance. An interior
                // pointer fixes its entire pointee, including array bounds.
                if let Some((_, inner)) = a.modifiers().as_slice().split_last()
                    && let Some(i) = inner.iter().rposition(|m| *m == TypeModifier::Pointer)
                    && (!same_base || inner[..i] != b.modifiers().as_slice()[..i])
                {
                    return false;
                }
                if same_base {
                    continue;
                }
                // Matching array ranks do not permit boxing the innermost
                // element to one of its implemented interfaces.
                if !a.modifiers().is_empty()
                    && a.definition_id().is_some_and(DefinitionId::is_value_type)
                {
                    return false;
                }
                let Some(def) = a.definition_id() else {
                    return false;
                };
                if Some(def) != b.definition_id() {
                    let Some(interface) = def
                        .type_id()
                        .interfaces()
                        .iter()
                        .copied()
                        .find(|i| {
                            i.split_once('[')
                                .is_some_and(|(family, _)| Some(family) == b.definition())
                        })
                        .and_then(|i| inherited(&a.without_modifiers(), i))
                    else {
                        return false;
                    };
                    pending.push((interface, TypeRef::Signature(b.without_modifiers())));
                    continue;
                }
                if a.parameters().len() != def.arity() || b.parameters().len() != def.arity() {
                    return false;
                }
                for ((left, right), p) in a.parameters().zip(b.parameters()).zip(def.parameters()) {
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
    definition: Option<DefinitionId>,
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
    let Some(def) = definition else {
        return Err(call.error("InvalidOperationException",format!("{} is not a GenericTypeDefinition. MakeGenericType may only be called on a type for which Type.IsGenericTypeDefinition is true.", call.name)));
    };
    let count = null_count.map_or(values.len(), |n| n as usize);
    if count != def.arity() {
        return Err(call.error("ArgumentException", ARITY));
    }
    if null_count.is_some() || children.len() != count {
        return Err(call.error("ArgumentNullException", "Value cannot be null."));
    }
    crate::limits::materialized_items::<GenericArgument>(frame, count, call.span)?;
    let invalid = match make(def, children) {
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
        let names = def.type_id().arguments().join(",");
        let kind = if matches!(&invalid.ty, TypeRef::Named(name) if parameter_name(name).is_some())
        {
            "type parameter"
        } else {
            "type"
        };
        format!(
            "GenericArguments[{index}], '{display}', on '{}[{names}]' violates the constraint of {kind} '{}'.",
            def.name(),
            def.parameters()[index].name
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

// Keep shared arguments intact. The catalogue indexes closed applications
// by definition and child IDs, including nested generic types.
fn make(def: DefinitionId, args: Vec<TypeRef>) -> Result<TypeRef, InvalidArgument> {
    let invalid = |constraint: Option<usize>| InvalidArgument {
        ty: constraint
            .and_then(|i| args.get(i))
            .cloned()
            .unwrap_or_else(|| TypeRef::from(def.type_id())),
        constraint,
    };
    let children = args
        .iter()
        .map(|ty| {
            GenericArgument::try_from(ty.clone()).map_err(|_| InvalidArgument {
                ty: ty.clone(),
                constraint: None,
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    let binding = GenericBinding::new(def, children).map_err(|err| {
        invalid(match err {
            SignatureError::Constraint { index } => Some(index),
            _ => None,
        })
    })?;
    let sig = TypeSignature::from(binding);
    if args.iter().enumerate().all(|(index, ty)| {
        matches!(ty,TypeRef::Named(name) if parameter(name).is_some_and(|p| p.index == index && p.owner.id == def.type_id()))
    }) {
        return Ok(TypeRef::from(def.type_id()));
    }
    if let Some(t) = sig.catalog_id().and_then(catalog::by_id) {
        return Ok(t.id.into());
    }
    Ok(TypeRef::Signature(sig))
}

// Resolve script forms such as Nullable[int] against the same catalogue
// and constraints as MakeGenericType. Use an explicit stack for nesting.
pub(super) fn literal(name: &str, span: Span) -> Result<Value, Error> {
    let unsupported = || Error::Unsupported(span);
    enum Step<'a> {
        Resolve(&'a str),
        Construct(DefinitionId, TypeModifiers),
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
                        return Err(unsupported());
                    }
                    let value = types::literal(text, span)?;
                    results.push(TypeRef::try_from(value).map_err(|_| unsupported())?);
                    continue;
                };
                let params: Vec<_> = arguments(body).collect();
                let def = TypeId::find(&format!("{}`{}", prefix.trim(), params.len()))
                    .and_then(TypeId::as_definition)
                    .ok_or_else(unsupported)?;
                if def.arity() != params.len() {
                    return Err(unsupported());
                }
                work.push(Step::Construct(
                    def,
                    text[root.len()..]
                        .parse::<TypeModifiers>()
                        .map_err(|_| unsupported())?,
                ));
                work.extend(params.into_iter().rev().map(Step::Resolve));
            }
            Step::Construct(def, modifiers) => {
                let start = results
                    .len()
                    .checked_sub(def.arity())
                    .ok_or_else(unsupported)?;
                let arguments = results.split_off(start);
                let element = make(def, arguments).map_err(|_| unsupported())?;
                results.push(types::array_literal(element, modifiers, span)?);
            }
        }
    }
    results.pop().map(Value::from).ok_or_else(unsupported)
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

//! Closed generic types use the CLR's assembly-qualified argument syntax.
//! Catalogue constraints and variance flags belong to the generic definition.
use super::*;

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
fn signature(definition: &str, args: Vec<Value>, suffix: &str) -> Option<Value> {
    let mut open = false;
    let mut assemblies = Vec::with_capacity(args.len());
    for v in &args {
        let name = match v {
            Value::Type(name) => {
                open |= contains_parameters(name);
                name
            }
            Value::TypeSignature(s) => {
                open |= s.open();
                s.definition()?
            }
            _ => return None,
        };
        assemblies.push(assembly(name));
    }
    let sig = pwsh_runtime::TypeSignature::generic(definition.into(), args, assemblies, open)?;
    Some(Value::TypeSignature(sig.with_suffix(suffix)))
}

// Normalize literal and reflected closed types to the same representation
// as MakeGenericType. Existing catalogue entries are already interned.
pub(super) fn shared(name: &str) -> Option<Value> {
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
            values.push(Value::Type(expand_type(text).into()));
        } else if finish {
            let start = values.len().checked_sub(args.len())?;
            if args.len() > 1
                || values[start..]
                    .iter()
                    .any(|v| matches!(v, Value::TypeSignature(_)))
            {
                let children = values.split_off(start);
                values.push(signature(definition, children, &text[inner.len()..])?);
            } else {
                values.truncate(start);
                values.push(Value::Type(expand_type(text).into()));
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
fn inherited(s: &pwsh_runtime::TypeSignature, template: &str) -> Option<Value> {
    if s.suffix().is_empty()
        && let Some(d) = catalog::lookup(s.definition()?)
        && let Some(i) = d.parameters.iter().position(|p| p.name == template)
    {
        return s.parameters().get(i).cloned();
    }
    let (family, params) = template.strip_suffix(']')?.split_once('[')?;
    if let Some(element) = s.suffix().strip_suffix("[]") {
        return signature(
            family,
            vec![Value::TypeSignature(s.with_suffix(element))],
            "",
        );
    }
    let def = catalog::lookup(s.definition()?)?;
    let args = arguments(params)
        .map(|name| {
            def.parameters
                .iter()
                .position(|p| p.name == name)
                .and_then(|i| s.parameters().get(i))
                .cloned()
                .unwrap_or_else(|| ty(name))
        })
        .collect();
    signature(family, args, "")
}

pub(super) fn inherited_type(receiver: &Value, template: &str) -> Value {
    if let Value::TypeSignature(s) = receiver
        && let Some(value) = inherited(s, template)
    {
        return value;
    }
    ty(template)
}

// Peel only the array shape. Expanding the underlying signature here
// would duplicate shared generic arguments just to compare ranks.
fn named_target(s: &pwsh_runtime::TypeSignature, mut target: &str) -> bool {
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

pub(super) fn signature_assignable(source: &Value, target: &Value) -> bool {
    let mut pending = vec![(source.clone(), target.clone())];
    while let Some((source, target)) = pending.pop() {
        if source == target {
            continue;
        }
        match (&source, &target) {
            (Value::Type(a), Value::Type(b)) if assignable(&encode(a), &encode(b)) => {}
            (Value::TypeSignature(s), Value::Type(t)) if named_target(s, &encode(t)) => {}
            // A named target such as IEnumerable<object> can be variant
            // with an interface closed over a shared argument.
            (Value::TypeSignature(_), Value::Type(t)) => {
                let name = encode(t);
                let inner = root(&name);
                if generic(inner) == inner {
                    return false;
                }
                let Some(closed) = signature(
                    generic(inner),
                    generic_arguments(inner),
                    &name[inner.len()..],
                ) else {
                    return false;
                };
                pending.push((source, closed));
            }
            (Value::TypeSignature(a), Value::TypeSignature(b))
                if b.suffix().is_empty()
                    && b.definition()
                        .is_some_and(|d| VECTOR_INTERFACES.contains(&d))
                    && let [parameter] = b.parameters()
                    && let Some(element) = a.suffix().strip_suffix("[]") =>
            {
                pending.push((
                    Value::TypeSignature(a.with_suffix(element)),
                    parameter.clone(),
                ));
            }
            (Value::TypeSignature(a), Value::TypeSignature(b))
                if matching_modifiers(a.suffix(), b.suffix()) =>
            {
                if a.with_suffix("") == b.with_suffix("") {
                    continue;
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
                    pending.push((interface, Value::TypeSignature(b.with_suffix(""))));
                    continue;
                }
                if a.parameters().len() != def.parameters.len()
                    || b.parameters().len() != def.parameters.len()
                {
                    return false;
                }
                for ((left, right), p) in a
                    .parameters()
                    .iter()
                    .zip(b.parameters())
                    .zip(def.parameters)
                {
                    if left == right {
                        continue;
                    }
                    if [left, right]
                        .iter()
                        .any(|v| matches!(v,Value::Type(name) if value_type(name)))
                    {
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
    if args == [Value::Null] {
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
    let mut names = Vec::new();
    if null_count.is_none() {
        for value in elements.unwrap_or(args) {
            if *value == Value::Null {
                names.push(None);
                continue;
            }
            if let Value::TypeSignature(signature) = value {
                if let Some(def) = signature.definition() {
                    names.push(Some(format!("{def}{}", signature.suffix())));
                } else {
                    crate::limits::materialized_string(frame, signature.units(), call.span)?;
                    names.push(Some(signature.to_string()));
                }
                continue;
            }
            let arg = type_arg(value).ok_or_else(|| {
                let (v, target) = if elements.is_some() {
                    (&args[0], "System.Type[]")
                } else {
                    (value, "System.Type")
                };
                call.conversion(frame, v, "typeArguments", target)
            })?;
            names.push(Some(arg));
        }
    }
    let Some(def) = definition.filter(|t| t.name == t.definition) else {
        return Err(call.error("InvalidOperationException",format!("{} is not a GenericTypeDefinition. MakeGenericType may only be called on a type for which Type.IsGenericTypeDefinition is true.", call.name)));
    };
    let count = null_count.map_or(names.len(), |n| n as usize);
    if count != def.parameters.len() {
        return Err(call.error("ArgumentException", ARITY));
    }
    if null_count.is_some() || names.iter().any(Option::is_none) {
        return Err(call.error("ArgumentNullException", "Value cannot be null."));
    }
    let names = names.into_iter().flatten().collect::<Vec<_>>();
    let name = make(def, &names).map_err(|detail| call.error("ArgumentException", detail))?;
    let values = elements.unwrap_or(args);
    if values
        .iter()
        .any(|v| matches!(v, Value::TypeSignature(s) if s.definition().is_some()))
    {
        let children = values
            .iter()
            .zip(names)
            .map(|(value, name)| match value {
                Value::TypeSignature(_) => value.clone(),
                _ => ty(&name),
            })
            .collect();
        return signature(def.name, children, "").ok_or_else(|| call.missing());
    }
    Ok(ty(&name))
}

pub(super) fn make(def: &Type, args: &[String]) -> Result<String, String> {
    if args.len() != def.parameters.len() {
        return Err(ARITY.into());
    }
    for arg in args {
        if arg == "System.Void" || arg.ends_with(['*', '&', ')']) {
            return Err(format!(
                "The type '{}' may not be used as a type argument.",
                display_type(&expand_type(arg))
            ));
        }
    }
    if args.iter().enumerate().all(|(index, name)| {
        parameter(name).is_some_and(|p| p.index == index && p.owner.name == def.name)
    }) {
        return Ok(def.name.to_owned());
    }
    let result = constructed(def.name, args);
    for (index, (arg, param)) in args.iter().zip(def.parameters).enumerate() {
        if !satisfies(param, arg, def.name, &result) {
            let names = parts(def.arguments).collect::<Vec<_>>().join(",");
            let kind = if parameter(arg).is_some() {
                "type parameter"
            } else {
                "type"
            };
            return Err(format!(
                "GenericArguments[{index}], '{}', on '{}[{names}]' violates the constraint of {kind} '{}'.",
                display_type(&expand_type(arg)),
                def.name,
                param.name
            ));
        }
    }
    Ok(result)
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
                    results.push(type_arg(&value)?);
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
                let mut result = make(def, &results[start..]).ok()?;
                result.push_str(suffix);
                results.truncate(start);
                results.push(result);
            }
        }
    }
    Some(ty(&results.pop()?))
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

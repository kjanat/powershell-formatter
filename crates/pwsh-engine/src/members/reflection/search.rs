//! Member selection follows the adapter's selected overload and CLR
//! BindingFlags. A null result is distinct from an ambiguous lookup.
use super::*;

pub(super) const IGNORE_CASE: i32 = 1;
const DECLARED: i32 = 2;
const INSTANCE: i32 = 4;
pub(super) const STATIC: i32 = 8;
const PUBLIC: i32 = 16;
const NON_PUBLIC: i32 = 32;
const FLATTEN: i32 = 64;
pub(super) const DEFAULT: i32 = INSTANCE | STATIC | PUBLIC;
const ALL_DECLARED: i32 = DEFAULT | NON_PUBLIC | DECLARED;

fn category(name: &str) -> Option<(i32, &'static str)> {
    Some(match name {
        "CONSTRUCTOR" => (1, "Reflection.ConstructorInfo"),
        "EVENT" => (2, "Reflection.EventInfo"),
        "FIELD" => (4, "Reflection.FieldInfo"),
        "METHOD" => (8, "Reflection.MethodInfo"),
        "PROPERTY" => (16, "Reflection.PropertyInfo"),
        "NESTEDTYPE" => (128, "Type"),
        "MEMBER" | "DEFAULTMEMBER" => (191, "Reflection.MemberInfo"),
        _ => return None,
    })
}

// The CLR synthesizes accessors and constructors per array shape. These
// members share a nil MethodDef token and are absent from System.Array.
pub(super) const ARRAY_TOKEN: i32 = 0x06000000;
struct Query<'a> {
    kinds: i32,
    flags: i32,
    name: Option<&'a str>,
    types: Option<&'a [String]>,
    generic: Option<i32>,
    wildcard: bool,
}
impl Query<'_> {
    fn matches(&self, name: &str) -> bool {
        let Some(request) = self.name else {
            return true;
        };
        let prefix = self.wildcard && request.ends_with('*');
        let request = if prefix {
            &request[..request.len() - 1]
        } else {
            request
        };
        let actual = if prefix {
            name.get(..request.len()).unwrap_or(name)
        } else {
            name
        };
        if self.flags & IGNORE_CASE != 0 {
            actual.eq_ignore_ascii_case(request)
        } else {
            actual == request
        }
    }
    fn synthesized(&self, owner: &str, filter_attr: Option<i32>) -> Vec<Value> {
        let mut out = Vec::new();
        let Some(rank) = rank(owner) else { return out };
        if self.flags & (PUBLIC | INSTANCE) != PUBLIC | INSTANCE
            || self.generic.is_some_and(|n| n != 0)
        {
            return out;
        }
        let inner = element(owner).unwrap();
        let display = if const_flag(inner, "ISPRIMITIVE") == Some(true) {
            simple(inner)
        } else {
            inner
        };
        let mut add = |name: &str, result: &str, count: usize| {
            let ctor = name == ".ctor";
            let kind = if ctor { 1 } else { 8 };
            // CLR array accessors are public instance methods. The
            // constructors also carry MethodAttributes.RTSpecialName.
            let attributes = if ctor { 0x1006 } else { 6 };
            if self.kinds & kind == 0
                || !self.matches(name)
                || filter_attr.is_some_and(|bits| !attributes_match(kind, attributes, bits))
            {
                return;
            }
            let set = name == "Set";
            if let Some(types) = self.types
                && (types.len() != count + usize::from(set)
                    || types[..count].iter().any(|t| t != "System.Int32")
                    || set && types[count] != inner)
            {
                return;
            }
            let mut params = vec!["Int32"; count];
            if set {
                params.push(display)
            }
            let signature = format!("{result} {name}({})", params.join(", "));
            let class = if ctor {
                "System.Reflection.RuntimeConstructorInfo"
            } else {
                "System.Reflection.RuntimeMethodInfo"
            };
            out.push(metadata(
                class,
                &signature,
                Some(name),
                Some(owner),
                ARRAY_TOKEN,
            ));
        };
        add("Get", display, rank);
        add("Set", "Void", rank);
        add("Address", &format!("{display}&"), rank);
        add(".ctor", "Void", rank);
        if owner.ends_with("[]") {
            let mut nested = inner;
            let mut count = 1;
            while let Some(next) = nested.strip_suffix("[]") {
                count += 1;
                add(".ctor", "Void", count);
                nested = next;
            }
        } else {
            add(".ctor", "Void", rank * 2)
        }
        out
    }
}

pub(super) fn array_member(owner: &str, name: &str) -> Option<Value> {
    Query {
        kinds: 1 | 8,
        flags: ALL_DECLARED,
        name: Some(name),
        types: None,
        generic: None,
        wildcard: false,
    }
    .synthesized(owner, None)
    .into_iter()
    .next()
}

pub(super) fn declared(
    frame: &mut Frame<'_>,
    name: &str,
    plural: &str,
    span: Span,
) -> Result<Value, Error> {
    let Some((kind, element)) = category(
        plural
            .trim_end_matches('S')
            .replace("PROPERTIE", "PROPERTY")
            .as_str(),
    ) else {
        return Err(Error::Unsupported(span));
    };
    let mut entries = Query {
        kinds: kind,
        flags: ALL_DECLARED,
        name: None,
        types: None,
        generic: None,
        wildcard: false,
    }
    .synthesized(name, None);
    entries.extend(
        catalog::lookup(name)
            .into_iter()
            .flat_map(Type::members)
            .filter(|m| m.kind & kind != 0 && m.declaring == name)
            .map(|m| member_value(name, m)),
    );
    if kind == 128 {
        sequence(frame, MetadataSequence::DeclaredNestedTypes, entries, span)
    } else {
        array(frame, element, entries, span)
    }
}

pub(super) fn check_modifiers(
    frame: &Frame<'_>,
    call: &Call<'_>,
    value: &Value,
) -> Result<(), Error> {
    match value {
        Value::Null => Ok(()),
        Value::Object(h) if matches!(frame.inspect(*h),Ok(Object::Array(a)) if a.is_empty()) => {
            Ok(())
        }
        Value::Int32(n) if *n > 0 => Ok(()),
        Value::String(_) => Err(call.missing()),
        _ => Err(call.conversion(
            frame,
            value,
            "modifiers",
            "System.Reflection.ParameterModifier[]",
        )),
    }
}

pub(super) fn flags(value: &Value, ty: &str) -> Option<i32> {
    if let Value::String(s) = value
        && let Some(n) = static_value(ty, s)
    {
        return number(&n);
    }
    let bits = number(value)?;
    let mask = catalog::lookup(ty)?
        .variants
        .iter()
        .fold(0, |mask, (_, flag)| mask | flag);
    (bits & !mask == 0).then_some(bits)
}

// MemberFilter.FilterAttribute checks access flags as an exact access
// mode and the remaining supported method/field flags as a subset.
fn attributes_match(kind: i32, attributes: i32, requested: i32) -> bool {
    let supported = match kind {
        1 | 8 => 0x10 | 0x20 | 0x40 | 0x400 | 0x800,
        4 => 0x10 | 0x20 | 0x40 | 0x80 | 0x2000,
        _ => return false,
    };
    let access = requested & 7;
    (access == 0 || access == attributes & 7)
        && attributes & requested & supported == requested & supported
}

pub(super) fn visible(m: &catalog::Member, name: &str, flags: i32) -> bool {
    if flags & m.mask & (PUBLIC | NON_PUBLIC) == 0 {
        return false;
    }
    if m.kind == 128 {
        return m.declaring == name;
    }
    if flags & m.mask & (STATIC | INSTANCE) == 0 {
        return false;
    }
    if m.declaring != name
        && (flags & DECLARED != 0
            || m.mask & 128 != 0
            || m.mask & STATIC != 0 && flags & FLATTEN == 0)
    {
        return false;
    }
    true
}

pub(super) fn find(
    frame: &mut Frame<'_>,
    call: &Call<'_>,
    params: &[Param],
) -> Result<Value, Error> {
    let name = call.name;
    let method = call.method;
    let plural = method.ends_with('s');
    let mut flags_mask = if method.starts_with("GetDeclared") {
        ALL_DECLARED
    } else {
        DEFAULT
    };
    let stem = method
        .trim_start_matches("Get")
        .trim_start_matches("Declared")
        .trim_start_matches("Find")
        .trim_end_matches('s');
    let stem = if stem == "Propertie" {
        "Property"
    } else {
        stem
    };
    let (mut kinds, element) =
        category(&stem.to_ascii_uppercase()).ok_or_else(|| call.missing())?;
    let mut requested = None;
    let mut filter_attr = None;
    let mut filter_name = None;
    let mut expected = None;
    let mut generic = None;
    let mut types = None;
    for (param, v) in params.iter().zip(call.args) {
        match param {
            Param::BindingFlags => {
                flags_mask = flags(v, "System.Reflection.BindingFlags").ok_or_else(|| {
                    call.conversion(frame, v, "bindingAttr", "System.Reflection.BindingFlags")
                })?
            }
            Param::MemberTypes => {
                kinds = flags(v, "System.Reflection.MemberTypes").ok_or_else(|| {
                    call.conversion(frame, v, "type", "System.Reflection.MemberTypes")
                })?
            }
            Param::String => {
                requested = Some(data::scalar_string(v).ok_or_else(|| call.null("name"))?)
            }
            Param::TypeArray => {
                types = Some(names(frame, v).ok_or_else(|| {
                    if arguments(frame, v).contains(&Value::Null) || *v == Value::Null {
                        call.null("types")
                    } else {
                        call.conversion(frame, v, "types", "System.Type[]")
                    }
                })?)
            }
            Param::Type if *v != Value::Null => {
                expected = Some(
                    type_arg(v)
                        .ok_or_else(|| call.conversion(frame, v, "returnType", "System.Type"))?,
                )
            }
            Param::Int => {
                let n = number(v).ok_or_else(|| call.missing())?;
                if n < 0 {
                    return Err(call.error("ArgumentOutOfRangeException",format!("genericParameterCount ('{n}') must be a non-negative value. (Parameter 'genericParameterCount')\nActual value was {n}.")));
                }
                generic = Some(n)
            }
            Param::CallingConventions => {
                flags(v, "System.Reflection.CallingConventions").ok_or_else(|| {
                    call.conversion(
                        frame,
                        v,
                        "callConvention",
                        "System.Reflection.CallingConventions",
                    )
                })?;
            }
            Param::ParameterModifierArray => check_modifiers(frame, call, v)?,
            Param::Binder if *v != Value::Null => {
                return Err(call.conversion(frame, v, "binder", "System.Reflection.Binder"));
            }
            Param::MemberFilter if *v != Value::Null => {
                let invalid =
                    || call.conversion(frame, v, "filter", "System.Reflection.MemberFilter");
                let Value::Metadata(m) = v else {
                    return Err(invalid());
                };
                let criteria = call.args.last().unwrap();
                match m.name.as_deref() {
                    Some("FilterName" | "FilterNameIgnoreCase") => {
                        let Value::String(s) = criteria else {
                            return Err(call.error(
                                "InvalidFilterCriteriaException",
                                "A String must be provided for the filter criteria.",
                            ));
                        };
                        filter_name = Some(m.name.as_deref() == Some("FilterNameIgnoreCase"));
                        requested = Some(s.trim().to_owned());
                    }
                    Some("FilterAttribute") => {
                        let Value::Int32(n) = criteria else {
                            return Err(call.error(
                                "InvalidFilterCriteriaException",
                                "An Int32 must be provided for the filter criteria.",
                            ));
                        };
                        filter_attr = Some(*n);
                    }
                    _ => return Err(invalid()),
                }
            }
            _ => {}
        }
    }
    let query = Query {
        kinds,
        flags: match filter_name {
            Some(true) => flags_mask | IGNORE_CASE,
            Some(false) => flags_mask & !IGNORE_CASE,
            None => flags_mask,
        },
        name: requested.as_deref(),
        types: types.as_deref(),
        generic,
        wildcard: method == "GetMember" || filter_name.is_some(),
    };
    let mut generated = if method == "GetDefaultMembers" {
        Vec::new()
    } else {
        query.synthesized(name, filter_attr)
    };
    let mut best = usize::MAX;
    let mut found = Vec::new();
    let t = member_table(name);
    for m in t.into_iter().flat_map(Type::members) {
        if m.kind & kinds == 0
            || filter_attr.is_some_and(|bits| !attributes_match(m.kind, m.attributes, bits))
            || !visible(m, name, flags_mask)
            || method == "GetDefaultMembers" && m.mask & 64 == 0
            || generic.is_some_and(|n| m.generic != n)
            || expected.as_deref().is_some_and(|n| n != m.result)
        {
            continue;
        }
        if !query.matches(m.name) {
            continue;
        }
        if let Some(types) = &types {
            if parts(m.parameters).count() != types.len() {
                continue;
            }
            let mut score = 0;
            let good = types
                .iter()
                .zip(parts(m.parameters))
                .all(|(input, target)| {
                    if input == target {
                        return true;
                    }
                    if flags_mask & 65536 != 0 {
                        return false;
                    }
                    if can_widen(input, target) {
                        score += 1;
                        true
                    } else if assignable(input, target) {
                        score += if target == "System.Object" { 3 } else { 2 };
                        true
                    } else {
                        false
                    }
                });
            if !good || score > best {
                continue;
            }
            if score < best {
                found.clear();
                best = score
            }
        }
        found.push(m);
    }
    if plural || method == "GetMember" {
        // MemberInfo[] groups methods before constructors.
        let mut constructors = generated.split_off(generated.partition_point(
            |v| matches!(v,Value::Metadata(m) if m.name.as_deref()!=Some(".ctor")),
        ));
        let methods = found.partition_point(|m| m.kind == 8);
        generated.extend(found[..methods].iter().map(|m| member_value(name, m)));
        generated.append(&mut constructors);
        generated.extend(found[methods..].iter().map(|m| member_value(name, m)));
        if method == "GetDeclaredMethods" {
            return sequence(
                frame,
                MetadataSequence::DeclaredMethods,
                generated,
                call.span,
            );
        }
        return array(frame, element, generated, call.span);
    }
    if generated.len() > 1 {
        return Err(call.error(
            "AmbiguousMatchException",
            format!("Ambiguous match found for '{name}'."),
        ));
    }
    if let Some(value) = generated.pop() {
        return Ok(value);
    }
    match found.as_slice() {
        [] => Ok(Value::Null),
        [m] => Ok(member_value(name, m)),
        [first, ..] => Err(call.error(
            "AmbiguousMatchException",
            format!(
                "Ambiguous match found for '{} {}'.",
                first.declaring, first.text
            ),
        )),
    }
}

//! Type.InvokeMember uses the CLR default binder for the inner call. PowerShell
//! argument conversion applies to the outer call only.
use super::search::DEFAULT;
use super::search::flags;
use super::search::visible;
use super::*;
use pwsh_runtime::enums::BindingFlags as Binding;
use pwsh_runtime::enums::NativeEnum;

mod statics;

const PUT_DISP: Binding = Binding::PUT_DISP_PROPERTY.union(Binding::PUT_REF_DISP_PROPERTY);
const ACCESS: Binding = PUT_DISP
    .union(Binding::INVOKE_METHOD)
    .union(Binding::CREATE_INSTANCE)
    .union(Binding::GET_FIELD)
    .union(Binding::SET_FIELD)
    .union(Binding::GET_PROPERTY)
    .union(Binding::SET_PROPERTY);
const LOOKUP: Binding = DEFAULT
    .union(Binding::NON_PUBLIC)
    .union(Binding::DECLARED_ONLY)
    .union(Binding::IGNORE_CASE)
    .union(Binding::FLATTEN_HIERARCHY);

impl Call<'_> {
    fn bad_flags(&self, message: &str) -> Error {
        self.error(
            "ArgumentException",
            format!("{message} (Parameter 'bindingFlags')"),
        )
    }
    fn invocation_flags(&self, mode: &Value) -> Result<Binding, Error> {
        let mut f = flags::<Binding>(mode).ok_or_else(|| {
            invoke::conversion_error(
                mode,
                "Reflection.BindingFlags",
                self.method.name(),
                "invokeAttr",
                self.span,
            )
        })?;
        if !f.intersects(ACCESS) {
            return Err(self.bad_flags("Must specify binding flags describing the invoke operation required (BindingFlags.InvokeMethod CreateInstance GetField SetField GetProperty SetProperty)."));
        }
        if !f.intersects(LOOKUP) {
            f = f | if f.contains(Binding::CREATE_INSTANCE) {
                DEFAULT.without(Binding::STATIC)
            } else {
                DEFAULT
            }
        }
        if f.intersects(PUT_DISP) {
            f = f | Binding::SET_PROPERTY
        }
        if f.contains(Binding::CREATE_INSTANCE)
            && f.intersects(ACCESS.without(Binding::CREATE_INSTANCE))
        {
            return Err(
                self.bad_flags("Cannot specify both CreateInstance and another access type.")
            );
        }
        for (a, b, detail) in [
            (
                Binding::GET_FIELD,
                Binding::SET_FIELD,
                "Cannot specify both Get and Set on a field.",
            ),
            (
                Binding::GET_PROPERTY,
                Binding::SET_PROPERTY,
                "Cannot specify both Get and Set on a property.",
            ),
            (
                Binding::GET_FIELD,
                Binding::SET_PROPERTY,
                "Cannot specify both GetField and SetProperty.",
            ),
            (
                Binding::SET_FIELD,
                Binding::GET_PROPERTY,
                "Cannot specify both SetField and GetProperty.",
            ),
            (
                Binding::SET_PROPERTY,
                Binding::INVOKE_METHOD,
                "Cannot specify Set on a property and Invoke on a method.",
            ),
            (
                Binding::SET_FIELD,
                Binding::INVOKE_METHOD,
                "Cannot specify Set on a field and Invoke on a method.",
            ),
        ] {
            if f.contains(a) && f.contains(b) {
                return Err(self.bad_flags(detail));
            }
        }
        Ok(f)
    }

    fn named_parameters(&self, frame: &Frame<'_>, argc: usize) -> Result<Vec<String>, Error> {
        let (culture, names) = match self.args {
            [_, _, _, _, _] => return Ok(Vec::new()),
            [_, _, _, _, _, culture] => (culture, &Value::Null),
            [_, _, _, _, _, modifiers, culture, names] => {
                search::check_modifiers(frame, self, modifiers)?;
                (culture, names)
            }
            _ => return Err(self.missing()),
        };
        // ParameterModifier[] is for COM interop. The default CLR binder
        // ignores it for these managed types. CultureInfo is converted at
        // the PS boundary but never enables string-to-number coercion.
        match culture {
            Value::Null | Value::Culture(_) => {}
            Value::String(s)
                if s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')) => {}
            v if v.integer_as::<i32>().is_some_and(calendar::known_lcid) => {}
            v => {
                let text = data::scalar_string(v).unwrap_or_default();
                return Err(invoke::conversion_error(
                    &string(text),
                    "Globalization.CultureInfo",
                    self.method.name(),
                    "culture",
                    self.span,
                ));
            }
        }
        let names = arguments(frame, names);
        if names.len() > argc {
            return Err(self.error("ArgumentException","Named parameter array cannot be bigger than argument array. (Parameter 'namedParams')"));
        }
        let mut seen = std::collections::HashSet::new();
        let mut converted = Vec::with_capacity(names.len());
        for v in names {
            let s = data::scalar_string(&v).ok_or_else(|| self.missing())?;
            crate::limits::text(frame, &s, self.span)?;
            if !seen.insert(s.clone()) {
                return Err(self.error(
                    "IndexOutOfRangeException",
                    "Index was outside the bounds of the array.",
                ));
            }
            converted.push(s)
        }
        Ok(converted)
    }

    fn missing_member(&self, request: &str, create: bool) -> Error {
        let detail = if create {
            format!("Constructor on type '{}' not found.", self.name)
        } else {
            format!("Method '{}.{request}' not found.", self.name)
        };
        self.error("MissingMethodException", detail)
    }
    fn check_target(
        &self,
        frame: &Frame<'_>,
        target: &Value,
        owner: &TypeRef,
        member: &catalog::Member,
    ) -> Result<(), Error> {
        if *target == Value::Null {
            return Err(self.error("TargetException", "Non-static method requires a target."));
        }
        let actual = runtime_type(frame, target, self.span)?;
        // A method inherited from Object or Array can be invoked on a
        // different subtype. A declaration on this receiver must keep its
        // closed arguments even when the member table uses its definition.
        let declaring = if declared_on(member, self.name) {
            Some(owner.clone())
        } else {
            let closed = match owner {
                TypeRef::Signature(sig) => Some(sig),
                TypeRef::Named(_) => None,
            };
            Substitution::new(self.name).member_type(member.declaring, member, closed)
        };
        if declaring.is_some_and(|ty| type_assignable(actual, ty)) {
            return Ok(());
        }
        let ty = type_name(frame, target, self.span)?;
        Err(self.error(
            "TargetException",
            format!(
                "Object type {} does not match target type {ty}.",
                member.declaring
            ),
        ))
    }
    // A reflected invocation reports InvokeMember as the outer method.
    fn wrap_member_error(&self, err: Error) -> Error {
        if let Error::Invocation { id, message, .. } = &err
            && let Some((_, detail)) = message.split_once(" argument(s): \"")
            && let Some(detail) = detail.strip_suffix('"')
        {
            return self.error(id, detail);
        }
        err
    }
}

struct Candidate<'a> {
    member: &'a catalog::Member,
    parameters: Cow<'static, str>,
    // Source argument index for each parameter in declaration order.
    order: Vec<usize>,
    score: usize,
    expanded: bool,
}

fn rank_argument(input: Option<&str>, target: &str) -> Option<usize> {
    let Some(input) = input else {
        return Some(usize::from(target == "System.Object"));
    };
    if input == target {
        return Some(0);
    }
    if can_widen(input, target) {
        return Some(1);
    }
    if target == "System.Object" {
        return Some(3);
    }
    assignable(input, target).then_some(2)
}
impl<'a> Candidate<'a> {
    fn bind(
        member: &'a catalog::Member,
        substitution: &Substitution<'_>,
        types: &[Option<String>],
        named: &[String],
        flags: Binding,
    ) -> Option<Self> {
        let count = types.len();
        let parameters = substitution.parameters(member);
        let params: Vec<_> = parts(&parameters).collect();
        if (member.variadic && count < params.len().saturating_sub(1))
            || count < member.required
            || (count > params.len() && !member.variadic)
            || (count < params.len()
                && !member.variadic
                && !flags.contains(Binding::OPTIONAL_PARAM_BINDING))
        {
            return None;
        }
        let mut order: Vec<_> = (0..count).collect();
        if !named.is_empty() {
            order.fill(usize::MAX);
            for (i, key) in named.iter().enumerate() {
                let pos = parts(member.names).position(|n| n == key)?;
                *order.get_mut(pos)? = i
            }
            for (slot, i) in order
                .iter_mut()
                .filter(|n| **n == usize::MAX)
                .zip(named.len()..count)
            {
                *slot = i
            }
        }
        let mut score = 0;
        let mut expanded = false;
        for (i, &source) in order.iter().enumerate() {
            let input = types[source].as_deref();
            let ty = if member.variadic && i >= params.len().checked_sub(1)? {
                let array = params.last()?;
                if count == params.len() && rank_argument(input, array).is_some() {
                    array
                } else {
                    expanded = true;
                    array.strip_suffix("[]")?
                }
            } else {
                params[i]
            };
            score += rank_argument(input, ty)?;
        }
        if member.variadic && count < params.len() {
            expanded = true
        }
        if expanded {
            score += 4
        }
        Some(Self {
            member,
            parameters,
            order,
            score,
            expanded,
        })
    }
    fn arguments(
        &self,
        frame: &mut Frame<'_>,
        values: &[Value],
        types: &[Option<String>],
        span: Span,
    ) -> Result<Vec<Value>, Error> {
        let mut args = Vec::with_capacity(values.len());
        let params: Vec<_> = parts(&self.parameters).collect();
        for (i, &source) in self.order.iter().enumerate() {
            let mut value = values[source].clone();
            let ty = if self.expanded && i + 1 >= params.len() {
                params
                    .last()
                    .and_then(|n| n.strip_suffix("[]"))
                    .ok_or(Error::Unsupported(span))?
            } else {
                params[i]
            };
            if let Some(input) = types[source].as_deref() {
                if input != ty && can_widen(input, ty) {
                    value = data::convert(frame, ty, value, span)?
                }
            } else if let Some(default) =
                Value::default_for(ty.strip_prefix("System.").unwrap_or(ty))
            {
                value = default;
            }
            args.push(value)
        }
        if self.expanded {
            let element = params
                .last()
                .and_then(|n| n.strip_suffix("[]"))
                .ok_or(Error::Unsupported(span))?;
            let items = args.split_off(params.len() - 1);
            let element = element.strip_prefix("System.").unwrap_or(element);
            crate::limits::typed_array(frame, element, 1, items.len(), span)?;
            let array = frame
                .typed_array(element, vec![items.len()], items)
                .map_err(|_| Error::Unsupported(span))?;
            args.push(Value::Object(array));
        }
        Ok(args)
    }
}

pub(super) fn invoke_member(
    frame: &mut Frame<'_>,
    call: &Call<'_>,
    receiver: &TypeRef,
) -> Result<Output, Error> {
    let [request, mode, binder, target, provided, ..] = call.args else {
        return Err(call.missing());
    };
    if *binder != Value::Null {
        return Err(call.missing());
    }
    let flags = call.invocation_flags(mode)?;
    let args = arguments(frame, provided);
    let named = call.named_parameters(frame, args.len())?;
    let owner = call.name;
    let ty = member_table(owner);
    let substitution = Substitution::new(owner);
    let create = flags.contains(Binding::CREATE_INSTANCE);
    let request = data::scalar_string(request).ok_or_else(|| call.missing())?;
    crate::limits::text(frame, &request, call.span)?;
    let request = if create {
        ".ctor"
    } else if request.is_empty() || request == "[DISPID=0]" {
        ty.into_iter()
            .flat_map(Type::members)
            .find(|m| m.mask & 64 != 0)
            .map_or("ToString", |m| m.name)
    } else {
        &request
    };
    let missing = || call.missing_member(request, create);
    let matches = |m: &catalog::Member| {
        visible(m, owner, flags)
            && if flags.contains(Binding::IGNORE_CASE) {
                m.name.eq_ignore_ascii_case(request)
            } else {
                m.name == request
            }
    };
    if flags.intersects(Binding::GET_FIELD | Binding::SET_FIELD) {
        if flags.contains(Binding::SET_FIELD) && *provided == Value::Null {
            return Err(call.null("providedArgs"));
        }
        if let Some(field) = ty
            .into_iter()
            .flat_map(|ty| ty.candidates(Some(request)))
            .find(|m| m.kind == 4 && matches(m))
        {
            if flags.contains(Binding::SET_FIELD) {
                if args.len() != 1 {
                    return Err(call
                        .bad_flags("Only the field value can be specified to set a field value."));
                }
                return Err(call.error("FieldAccessException", "Cannot set a constant field."));
            }
            if !args.is_empty() {
                return Err(call.bad_flags("No arguments can be provided to Get a field value."));
            }
            if field.mask & Binding::STATIC.bits() != 0 {
                return statics::field(call, field).map(Some);
            }
            call.check_target(frame, target, receiver, field)?;
            return super::super::property(
                frame,
                target,
                field.name,
                &identifier(field.name),
                call.span,
            );
        }
        if !flags.intersects(ACCESS.without(Binding::GET_FIELD | Binding::SET_FIELD)) {
            return Err(call.error(
                "MissingFieldException",
                format!("Field '{owner}.{request}' not found."),
            ));
        }
    }
    if create
        && args.is_empty()
        && flags.contains(DEFAULT.without(Binding::STATIC))
        && const_flag(owner, Property::IsValueType) == Some(true)
    {
        if let Some(value) = Value::default_for(owner.strip_prefix("System.").unwrap_or(owner)) {
            return Ok(Some(value));
        }
        return types::construct(frame, owner, "new", &[], call.span).map(Some);
    }
    let inputs = args
        .iter()
        .map(|v| {
            if *v == Value::Null {
                Ok(None)
            } else {
                type_name(frame, v, call.span).map(|name| Some(encode(&name).into_owned()))
            }
        })
        .collect::<Result<Vec<_>, Error>>()?;
    let getter = (flags.contains(Binding::GET_PROPERTY)).then(|| format!("get_{request}"));
    let setter = (flags.contains(Binding::SET_PROPERTY)).then(|| format!("set_{request}"));
    let names = [
        (create || flags.contains(Binding::INVOKE_METHOD)).then_some(request),
        getter.as_deref(),
        setter.as_deref(),
    ];
    let candidates = names.into_iter().flatten().flat_map(|name| {
        ty.into_iter()
            .flat_map(move |ty| ty.candidates(Some(name)))
            .filter(move |m| {
                m.kind == if create { 1 } else { 8 }
                    && visible(m, owner, flags)
                    && (flags.contains(Binding::IGNORE_CASE) || m.name == name)
            })
    });
    let mut viable =
        candidates.filter_map(|m| Candidate::bind(m, &substitution, &inputs, &named, flags));
    let mut best = viable.next().ok_or_else(missing)?;
    let mut ambiguous = false;
    for candidate in viable {
        if candidate.score < best.score {
            best = candidate;
            ambiguous = false;
        } else if candidate.score == best.score && candidate.parameters != best.parameters {
            // Null has no runtime type. When two unrelated parameter types
            // accept it, CLR reports ambiguity instead of picking by order.
            let narrower = |a: &Candidate<'_>, b: &Candidate<'_>| {
                parts(&a.parameters)
                    .zip(parts(&b.parameters))
                    .all(|(a, b)| assignable(a, b) || can_widen(a, b))
            };
            if narrower(&candidate, &best) {
                best = candidate;
                ambiguous = false;
            } else if !narrower(&best, &candidate) {
                ambiguous = true
            }
        }
    }
    if ambiguous {
        return Err(call.error(
            "AmbiguousMatchException",
            format!(
                "Ambiguous match found for '{} {}'.",
                best.member.declaring,
                substitution.signature(best.member)
            ),
        ));
    }
    let member = best.member;
    let mut args = best.arguments(frame, &args, &inputs, call.span)?;
    let result = if create {
        statics::create(frame, call, &args)
    } else if member.mask & Binding::STATIC.bits() != 0 {
        statics::invoke(frame, call, member, &args)
    } else {
        call.check_target(frame, target, receiver, member)?;
        // The adapter converts ordinary PowerShell null to the empty
        // string. Preserve actual CLR null across this second dispatch.
        for (arg, param) in args.iter_mut().zip(parts(&best.parameters)) {
            if *arg == Value::Null && param == "System.String" {
                *arg = Value::NullString
            }
        }
        if let catalog::Adapter::Getter(key) = member.adapter
            && args.is_empty()
            && let Some(value) =
                super::super::property(frame, target, key, &identifier(key), call.span)?
        {
            return Ok(Some(value));
        }
        if matches!(target, Value::Type(_)) && member.adapter == catalog::Adapter::InvokeMember {
            return Err(missing());
        }
        let name = if lookup_method(frame, target, member.name).is_some() {
            member.name
        } else if let catalog::Adapter::Getter(key) = member.adapter {
            key
        } else {
            return Err(missing());
        };
        invoke::invoke(frame, target.clone(), name, &args, call.span)
    };
    result.map_err(|e| call.wrap_member_error(e))
}

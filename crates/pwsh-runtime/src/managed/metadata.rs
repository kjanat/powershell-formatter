use super::*;

// A closed host signature can contain any number of TypeSpec links.
// Neither recursively format those entries nor build a string per subtree.
fn render(ty: Sig, method: Option<&Method>, rt: Option<&Images>) -> String {
    enum Event {
        Type(Sig),
        Text(&'static str),
        Rank(u32),
        Assembly(String),
    }
    use Event::*;
    let mut out = String::new();
    let mut work = vec![Type(ty)];
    while let Some(event) = work.pop() {
        let sig = match event {
            Text(text) => {
                out.push_str(text);
                continue;
            }
            Rank(rank) => {
                out.push('[');
                out.push_str(&",".repeat(rank.saturating_sub(1).min(31) as usize));
                out.push(']');
                continue;
            }
            Assembly(name) => {
                out.push_str(", ");
                out.push_str(&name);
                out.push(']');
                continue;
            }
            Type(sig) => sig,
        };
        match sig {
            Sig::Primitive(p) if method.is_some() && p != P::Object => out.push_str(p.keyword()),
            Sig::Primitive(p) => {
                out.push_str("System.");
                out.push_str(p.clr_name().unwrap_or("Void"));
            }
            Sig::Class(TypeDefOrRef::TypeSpec(t)) | Sig::ValueType(TypeDefOrRef::TypeSpec(t)) => {
                work.push(Type(t.get().signature.clone()))
            }
            Sig::Class(t) | Sig::ValueType(t) => {
                let name = t.full_name();
                if method.is_some() {
                    out.push_str(&name);
                } else {
                    out.push_str(&name.replace('/', "+"));
                }
            }
            Sig::SzArray(item) => {
                work.push(Text("[]"));
                work.push(Type(*item));
            }
            Sig::Array { element, shape } => {
                work.push(Rank(shape.rank));
                work.push(Type(*element));
            }
            Sig::GenericInst { generic, args } => {
                work.push(Text("]"));
                for (i, arg) in args.into_iter().enumerate().rev() {
                    if let Some(rt) = rt {
                        work.push(Assembly(assembly(rt, &arg)));
                    }
                    work.push(Type(arg));
                    if rt.is_some() {
                        work.push(Text("["));
                    }
                    if i != 0 {
                        work.push(Text(if method.is_some() { ", " } else { "," }));
                    }
                }
                work.push(Text("["));
                if method.is_some()
                    && let Sig::Class(t) | Sig::ValueType(t) = generic.as_ref()
                    && !matches!(t, TypeDefOrRef::TypeSpec(_))
                {
                    out.push_str(t.full_name().split('`').next().unwrap());
                } else {
                    work.push(Type(*generic));
                }
            }
            Sig::MVar(i) => out.push_str(
                &method
                    .and_then(|m| m.generic_params.get(i as usize))
                    .map(|p| p.get().name.clone())
                    .unwrap_or_else(|| format!("!!{i}")),
            ),
            Sig::Var(i) => out.push_str(
                &method
                    .and_then(|m| m.declaring_type.upgrade())
                    .and_then(|t| {
                        t.get()
                            .generic_params
                            .get(i as usize)
                            .map(|p| p.get().name.clone())
                    })
                    .unwrap_or_else(|| format!("!{i}")),
            ),
            Sig::ByRef(t) => {
                if method.is_some() {
                    out.push_str("[ref] ");
                } else {
                    work.push(Text("&"));
                }
                work.push(Type(*t));
            }
            Sig::Ptr(t) => {
                work.push(Text("*"));
                work.push(Type(*t));
            }
            Sig::Modified { ty, .. } | Sig::Pinned(ty) => work.push(Type(*ty)),
            Sig::FnPtr(_) => out.push_str("System.IntPtr"),
        }
    }
    out
}

pub(super) fn runtime_name(ty: &Sig) -> String {
    render(ty.clone(), None, None)
}

fn definition(method: &Entry<Method>, qualifier: &str, types: &[Sig]) -> String {
    let method = method.get();
    let m = &*method;
    let generic = if m.generic_params.is_empty() {
        String::new()
    } else {
        format!(
            "[{}]",
            m.generic_params
                .iter()
                .map(|p| p.get().name.clone())
                .collect::<Vec<_>>()
                .join(", ")
        )
    };
    let label = |ty: &Sig| render(ty.instantiate(types, &[]), Some(m), None);
    let args = m
        .signature
        .params
        .iter()
        .enumerate()
        .map(|(i, t)| format!("{} {}", label(t), m.param_name(i)))
        .collect::<Vec<_>>()
        .join(", ");
    let prefix = if m.is_static() { "static " } else { "" };
    format!(
        "{prefix}{} {qualifier}{}{generic}({args})",
        label(&m.signature.ret),
        m.name
    )
}

impl Target {
    pub(super) fn definitions(&self, name: &str) -> Vec<String> {
        let mut out = self
            .methods(name)
            .iter()
            .map(|m| definition(m, "", &self.types))
            .collect::<Vec<_>>();
        if self.instance.is_none() {
            return out;
        }
        if out.is_empty()
            && let Some(fallback) = self.fallback(name)
        {
            out.push(fallback.definition().to_owned());
        }
        let mut pending = vec![self.ty.clone()];
        let mut seen = Vec::new();
        while let Some(ty) = pending.pop() {
            if seen.contains(&ty) {
                continue;
            }
            seen.push(ty.clone());
            let t = ty.get();
            if t.is_interface() {
                let prefix = format!("{}.", t.name);
                for m in &t.methods {
                    if same_name(&m.get().name, name) && !m.get().is_static() {
                        out.push(definition(m, &prefix, &self.types))
                    }
                }
            }
            pending.extend(
                t.extends
                    .iter()
                    .filter_map(TypeDefOrRef::resolve_definition),
            );
            pending.extend(
                t.interfaces
                    .iter()
                    .filter_map(|i| i.interface.resolve_definition()),
            );
        }
        out
    }
}

#[derive(Clone, Copy)]
pub(super) enum ObjectMethod {
    GetType,
    ToString,
    Equals,
}
impl ObjectMethod {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::GetType => "GetType",
            Self::ToString => "ToString",
            Self::Equals => "Equals",
        }
    }
    fn definition(self) -> &'static str {
        match self {
            Self::GetType => "type GetType()",
            Self::ToString => "string ToString()",
            Self::Equals => "bool Equals(System.Object obj)",
        }
    }
    pub(super) fn invoke(self, target: &Target, receiver: &Value, args: &[Value]) -> Result<Value> {
        let name = || closed_name(&target.ty, &target.types, None).into();
        match (self, args) {
            (Self::GetType, []) => Ok(Value::Type(name())),
            (Self::ToString, []) => Ok(Value::String(name())),
            (Self::Equals, [other]) => Ok(Value::Boolean(receiver == other)),
            _ => Err(ManagedError::NoOverload(self.name().into())),
        }
    }
}

impl Target {
    pub(super) fn fallback(&self, name: &str) -> Option<ObjectMethod> {
        self.instance.as_ref()?;
        [
            ObjectMethod::GetType,
            ObjectMethod::ToString,
            ObjectMethod::Equals,
        ]
        .into_iter()
        .find(|m| same_name(name, m.name()))
    }
}

// Type.ToString prints unqualified arguments. Type.FullName brackets each
// argument and adds its assembly identity, including nested instantiations.
pub(super) fn closed_name(ty: &Entry<TypeDef>, args: &[Sig], rt: Option<&Images>) -> String {
    if args.is_empty() {
        return ty.get().full_name().replace('/', "+");
    }
    render(
        Sig::generic_class(TypeDefOrRef::TypeDef(ty.clone()), args.to_vec()),
        None,
        rt,
    )
}

fn assembly(rt: &Images, sig: &Sig) -> String {
    let mut ty = sig.clone();
    loop {
        ty = match ty {
            Sig::SzArray(t)
            | Sig::Array { element: t, .. }
            | Sig::GenericInst { generic: t, .. } => *t,
            Sig::Class(TypeDefOrRef::TypeSpec(t)) | Sig::ValueType(TypeDefOrRef::TypeSpec(t)) => {
                t.get().signature.clone()
            }
            _ => break,
        };
    }
    if let Some(t) = ty.type_def_or_ref() {
        let name = t.full_name();
        for module in rt.0.values() {
            if module.find_type_by_full_name(&name).is_some()
                && let Some(manifest) = &module.assembly
            {
                let a = manifest.get();
                let culture = if a.culture.is_empty() {
                    "neutral"
                } else {
                    a.culture.as_str()
                };
                return format!(
                    "{}, Version={}, Culture={culture}, PublicKeyToken={}",
                    a.name,
                    a.version,
                    public_key_token(&a.public_key)
                );
            }
        }
    }
    crate::conversion::CORE_ASSEMBLY.into()
}

// ECMA-335 assembly identity uses the last eight SHA-1 bytes in reverse
// order. This is a display identifier and does not verify a signature.
fn public_key_token(key: &[u8]) -> String {
    use sha1::Digest;
    use sha1::Sha1;
    if key.is_empty() {
        return "null".into();
    }
    let digest = Sha1::digest(key);
    let tail = digest.last_chunk::<8>().expect("SHA-1 has 20 bytes");
    format!("{:016x}", u64::from_le_bytes(*tail))
}

fn has_token(sig: &Sig) -> bool {
    let mut work = vec![sig];
    while let Some(ty) = work.pop() {
        match ty {
            Sig::Class(TypeDefOrRef::TypeSpec(_)) | Sig::ValueType(TypeDefOrRef::TypeSpec(_)) => {
                return true;
            }
            Sig::GenericInst { args, .. } => work.extend(args),
            Sig::SzArray(t) | Sig::ByRef(t) | Sig::Ptr(t) | Sig::Array { element: t, .. } => {
                work.push(t)
            }
            _ => {}
        }
    }
    false
}

// hao-vm's reflection intrinsics treat a TypeSpec used as a child token
// as an unnamed class. Expose one level for child queries and walk tokens
// iteratively for names and equality. Ordinary VM metadata stays in the VM.
pub(super) fn reflection(
    method: hao::prelude::well_known::WellKnownMethod,
    stack: &[Vm],
    images: &Images,
) -> Option<(usize, Vm)> {
    use hao::prelude::well_known::MemberInfoMethod;
    use hao::prelude::well_known::ObjectMethod as Object;
    use hao::prelude::well_known::SystemType;
    use hao::prelude::well_known::TypeMethod as T;
    use hao::prelude::well_known::WellKnownMethod as W;
    use hao_vm::RuntimeType;

    if let [.., Vm::Type(target), value] = stack {
        let required = target.sig();
        if method == W::Type(T::IsInstanceOfType)
            && let Some(matches) = vm_types::instance(value, required)
        {
            return Some((2, Vm::I32(i32::from(matches))));
        }
        if let Vm::Type(actual) = value
            && method == W::Type(T::IsAssignableFrom)
            && (matches!(required, Sig::SzArray(_) | Sig::GenericInst { .. })
                || has_token(actual.sig()))
        {
            return Some((
                2,
                Vm::I32(i32::from(vm_types::assignable(actual.sig(), required))),
            ));
        }
    }
    let [.., Vm::Type(ty)] = stack else {
        return None;
    };
    let sig = ty.sig();
    if let W::Type(T::op_Equality | T::op_Inequality | T::EqualsType | T::EqualsObject)
    | W::Object(Object::EqualsObj | Object::ReferenceEquals) = method
    {
        let [.., Vm::Type(other), _] = stack else {
            return None;
        };
        if !has_token(sig) && !has_token(other.sig()) {
            return None;
        }
        let equal = bridge::same_signature(sig, other.sig());
        return Some((
            2,
            Vm::I32(i32::from(equal != (method == W::Type(T::op_Inequality)))),
        ));
    }
    if !has_token(sig) && !(method == W::Type(T::GetFullName) && !ty.type_args().is_empty()) {
        return None;
    }
    let result = match method {
        W::Type(T::ToString) | W::Object(Object::ToString) => Vm::Str(runtime_name(sig).into()),
        W::Type(T::GetFullName) => Vm::Str(render(sig.clone(), None, Some(images)).into()),
        W::Type(T::GetName | T::GetNamespace) | W::MemberInfo(MemberInfoMethod::GetName) => {
            let mut ty = binding::expand(sig);
            let mut arrays = 0;
            while let Sig::SzArray(t) = ty {
                ty = binding::expand(&t);
                arrays += 1;
            }
            let ty = RuntimeType::of(ty)?;
            if method == W::Type(T::GetNamespace) {
                Vm::Str(ty.namespace()?.into())
            } else {
                Vm::Str(format!("{}{}", ty.name()?, "[]".repeat(arrays)).into())
            }
        }
        W::Type(T::GetElementType) => {
            Vm::Type(RuntimeType::of(binding::expand(ty.element()?.sig()))?)
        }
        W::Type(T::GetGenericArguments) if !ty.type_args().is_empty() => {
            let types = ty
                .type_args()
                .iter()
                .map(|arg| RuntimeType::of(binding::expand(arg)).map(Vm::Type))
                .collect::<Option<Vec<_>>>()?;
            Vm::array(
                Some(RuntimeType::of_system(SystemType::Type).sig().clone()),
                types,
            )
        }
        _ => return None,
    };
    Some((1, result))
}

#[cfg(test)]
mod tests {
    use super::public_key_token;

    #[test]
    fn assembly_tokens_match_dotnet_assembly_name() {
        // AssemblyName.SetPublicKey and GetPublicKeyToken on the ECMA key.
        let ecma_key = [0, 0, 0, 0, 0, 0, 0, 0, 4, 0, 0, 0, 0, 0, 0, 0];
        assert_eq!(public_key_token(&ecma_key), "b77a5c561934e089");
        assert_eq!(public_key_token(&[]), "null");
    }
}

use super::*;

fn display(ty: &Sig, m: &Method) -> String {
    match ty {
        Sig::Primitive(P::Object) => "System.Object".into(),
        Sig::Primitive(p) => p.keyword().into(),
        Sig::Class(t) | Sig::ValueType(t) => t.full_name(),
        Sig::SzArray(item) => format!("{}[]", display(item, m)),
        Sig::Array { element, shape } => format!(
            "{}[{}]",
            display(element, m),
            ",".repeat(shape.rank.saturating_sub(1).min(31) as usize)
        ),
        Sig::GenericInst { generic, args } => format!(
            "{}[{}]",
            display(generic, m).split('`').next().unwrap(),
            args.iter()
                .map(|t| display(t, m))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Sig::MVar(i) => m
            .generic_params
            .get(*i as usize)
            .map(|p| p.get().name.clone())
            .unwrap_or_else(|| format!("!!{i}")),
        Sig::Var(i) => m
            .declaring_type
            .upgrade()
            .and_then(|t| {
                t.get()
                    .generic_params
                    .get(*i as usize)
                    .map(|p| p.get().name.clone())
            })
            .unwrap_or_else(|| format!("!{i}")),
        Sig::ByRef(t) => format!("[ref] {}", display(t, m)),
        Sig::Ptr(t) => format!("{}*", display(t, m)),
        Sig::Modified { ty, .. } | Sig::Pinned(ty) => display(ty, m),
        Sig::FnPtr(_) => "System.IntPtr".into(),
    }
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
    let label = |ty: &Sig| display(&ty.instantiate(types, &[]), m);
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
pub(super) fn closed_name(ty: &Entry<TypeDef>, args: &[Sig], rt: Option<&Runtime>) -> String {
    constructed(ty.get().full_name().replace('/', "+"), args, rt)
}

fn constructed(mut name: String, args: &[Sig], rt: Option<&Runtime>) -> String {
    if !args.is_empty() {
        name.push('[');
        for (i, arg) in args.iter().enumerate() {
            if i != 0 {
                name.push(',');
            }
            let label = runtime_name(arg, rt);
            if let Some(runtime) = rt {
                name.push('[');
                name.push_str(&label);
                name.push_str(", ");
                name.push_str(&assembly(runtime, arg));
                name.push(']');
            } else {
                name.push_str(&label);
            }
        }
        name.push(']');
    }
    name
}

fn runtime_name(sig: &Sig, rt: Option<&Runtime>) -> String {
    match sig {
        Sig::Primitive(p) => format!("System.{}", p.clr_name().unwrap_or("Void")),
        Sig::Class(t) | Sig::ValueType(t) => t.full_name().replace('/', "+"),
        Sig::GenericInst { generic, args } => constructed(runtime_name(generic, rt), args, rt),
        Sig::SzArray(element) => format!("{}[]", runtime_name(element, rt)),
        Sig::Array { element, shape } => format!(
            "{}[{}]",
            runtime_name(element, rt),
            ",".repeat(shape.rank.saturating_sub(1).min(31) as usize)
        ),
        Sig::MVar(i) => format!("!!{i}"),
        Sig::Var(i) => format!("!{i}"),
        Sig::ByRef(t) => format!("{}&", runtime_name(t, rt)),
        Sig::Ptr(t) => format!("{}*", runtime_name(t, rt)),
        Sig::Modified { ty, .. } | Sig::Pinned(ty) => runtime_name(ty, rt),
        Sig::FnPtr(_) => "System.IntPtr".into(),
    }
}

fn assembly(rt: &Runtime, sig: &Sig) -> String {
    let mut ty = sig;
    while let Sig::SzArray(t)
    | Sig::Array { element: t, .. }
    | Sig::GenericInst { generic: t, .. } = ty
    {
        ty = t;
    }
    if let Some(t) = ty.type_def_or_ref() {
        let name = t.full_name();
        for module in rt.images.0.values() {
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

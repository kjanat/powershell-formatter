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
                    if m.get().name.eq_ignore_ascii_case(name) && !m.get().is_static() {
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

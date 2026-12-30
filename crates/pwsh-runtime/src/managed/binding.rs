//! Host-supplied names need not have passed through the PowerShell parser.
use super::*;
use hao::dotnet::entries::TypeSpec;
use hao::dotnet::entries::WeakEntry;
use std::cell::RefCell;

/// Independent limits on a single managed binding operation. None is
/// unlimited, Some(0) permits zero. These do not change managed VM limits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ManagedBindingLimits {
    /// Longest path, counting the leaf and each generic or array wrapper.
    pub depth: Option<usize>,
    /// Total type nodes across the receiver and argument type names.
    pub nodes: Option<usize>,
    /// Total UTF-8 bytes of supplied type names, including delimiters.
    pub input_bytes: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ManagedBindingResource {
    Depth,
    Nodes,
    InputBytes,
}

impl Session {
    /// Configure subsequent host and script managed type bindings.
    pub fn set_managed_binding_limits(&mut self, limits: ManagedBindingLimits) {
        self.managed.binding_limits = limits;
    }

    pub fn managed_binding_limits(&self) -> ManagedBindingLimits {
        self.managed.binding_limits
    }
}

// TypeSig owns its array element and generic arguments recursively. Retain
// each constructed child as an ECMA-335 TypeSpec token instead. This keeps
// cloning, hashing and dropping VM instantiations shallow. Entries compare by
// identity, so equal closed children must share a token across calls.
#[derive(Default)]
pub(super) struct Specs {
    entries: HashMap<Sig, Entry<TypeSpec>>,
    order: Vec<WeakEntry<TypeSpec>>,
}

impl Specs {
    #[cfg(test)]
    pub(super) fn is_empty(&self) -> bool {
        self.order.is_empty() && self.entries.is_empty()
    }

    pub(super) fn token(&mut self, sig: Sig) -> Sig {
        let value = match &sig {
            Sig::GenericInst { generic, .. } => matches!(**generic, Sig::ValueType(_)),
            Sig::SzArray(_) => false,
            _ => return sig,
        };
        let entry = self.entries.entry(sig).or_insert_with_key(|sig| {
            let spec = Entry::new(TypeSpec {
                signature: sig.clone(),
                custom_attributes: vec![],
            });
            self.order.push(spec.downgrade());
            spec
        });
        let ty = TypeDefOrRef::TypeSpec(entry.clone());
        if value {
            Sig::ValueType(ty)
        } else {
            Sig::Class(ty)
        }
    }

    // Parents are created after their children. Remove the pool's handle
    // first, then retain only tokens still referenced by live VM state.
    pub(super) fn sweep(&mut self, start: usize) {
        let start = start.min(self.order.len());
        for token in self.order[start..].iter().rev() {
            let entry = token.upgrade().expect("interned token");
            let (sig, owned) = self
                .entries
                .remove_entry(&entry.get().signature)
                .expect("interned signature");
            drop((entry, owned));
            if let Some(live) = token.upgrade() {
                self.entries.insert(sig, live);
            }
        }
        let mut keep = start;
        for i in start..self.order.len() {
            if self.order[i].upgrade().is_some() {
                self.order.swap(keep, i);
                keep += 1;
            }
        }
        self.order.truncate(keep);
        if keep == 0 {
            self.entries.shrink_to_fit();
            self.order.shrink_to_fit();
        }
    }
}

impl Drop for Specs {
    fn drop(&mut self) {
        // Detach every edge while the pool still roots every child.
        for spec in self.entries.values() {
            spec.get_mut().signature = Sig::VOID;
        }
    }
}

pub(super) fn expand(sig: &Sig) -> Sig {
    match sig {
        Sig::Class(TypeDefOrRef::TypeSpec(spec)) | Sig::ValueType(TypeDefOrRef::TypeSpec(spec)) => {
            spec.get().signature.clone()
        }
        _ => sig.clone(),
    }
}

pub(super) struct Binding {
    limits: ManagedBindingLimits,
    bytes: usize,
    nodes: usize,
    specs: Rc<RefCell<Specs>>,
    start: usize,
}

impl Drop for Binding {
    fn drop(&mut self) {
        self.specs.borrow_mut().sweep(self.start);
    }
}

impl Runtime {
    pub(super) fn binding(&self) -> Binding {
        Binding {
            limits: self.binding_limits,
            bytes: 0,
            nodes: 0,
            specs: self.specs.clone(),
            start: self.specs.borrow().order.len(),
        }
    }
}

fn primitive(folded: &str) -> Option<P> {
    let simple = folded.strip_prefix("SYSTEM.").unwrap_or(folded);
    match simple {
        "INT" => Some(P::I4),
        "UINT" => Some(P::U4),
        "SHORT" => Some(P::I2),
        "USHORT" => Some(P::U2),
        "LONG" => Some(P::I8),
        "ULONG" => Some(P::U8),
        "BOOL" => Some(P::Boolean),
        "FLOAT" => Some(P::R4),
        _ => [
            P::I1,
            P::U1,
            P::I2,
            P::U2,
            P::I4,
            P::U4,
            P::I8,
            P::U8,
            P::Boolean,
            P::Char,
            P::R4,
            P::R8,
            P::String,
            P::Object,
        ]
        .into_iter()
        .find(|p| p.clr_name().is_some_and(|n| n.eq_ignore_ascii_case(simple))),
    }
}

fn check(resource: ManagedBindingResource, limit: Option<usize>, value: usize) -> Result<()> {
    if let Some(limit) = limit
        && value > limit
    {
        return Err(ManagedError::BindingLimit { resource, limit });
    }
    Ok(())
}

impl Binding {
    fn depth(&self, depth: usize) -> Result<()> {
        check(ManagedBindingResource::Depth, self.limits.depth, depth)
    }

    fn node(&mut self, depth: usize) -> Result<()> {
        self.depth(depth)?;
        self.nodes = self.nodes.saturating_add(1);
        check(ManagedBindingResource::Nodes, self.limits.nodes, self.nodes)
    }

    pub(super) fn target(&mut self, rt: &Runtime, name: &str) -> Result<Target> {
        let (def, types) = match self.parse(rt, name, true)? {
            Sig::GenericInst { generic, args } => (*generic, args.iter().map(expand).collect()),
            ty => (ty, vec![]),
        };
        let (Sig::Class(TypeDefOrRef::TypeDef(ty)) | Sig::ValueType(TypeDefOrRef::TypeDef(ty))) =
            def
        else {
            return Err(ManagedError::UnknownType(name.into()));
        };
        Ok(Target {
            ty,
            types,
            instance: None,
        })
    }

    pub(super) fn signature(&mut self, rt: &Runtime, name: &str) -> Result<Sig> {
        self.parse(rt, name, false)
    }

    fn parse(&mut self, rt: &Runtime, name: &str, receiver: bool) -> Result<Sig> {
        self.bytes = self.bytes.saturating_add(name.len());
        check(
            ManagedBindingResource::InputBytes,
            self.limits.input_bytes,
            self.bytes,
        )?;
        struct Open<'a> {
            base: &'a str,
            args: Vec<Sig>,
            height: usize,
        }
        let unknown = || ManagedError::UnknownType(name.into());
        let mut pending = Vec::new();
        let mut rest = name;
        'argument: loop {
            let end = rest.find(['[', ']', ',']).unwrap_or(rest.len());
            let base = rest[..end].trim();
            if base.is_empty() {
                return Err(unknown());
            }
            self.node(pending.len() + 1)?;
            rest = &rest[end..];
            if let Some(tail) = rest.strip_prefix('[')
                && !tail.starts_with(']')
            {
                pending.push(Open {
                    base,
                    args: vec![],
                    height: 0,
                });
                rest = tail;
                continue;
            }

            let key = key(base);
            let mut ty = if !(receiver && pending.is_empty())
                && let Some(p) = primitive(&key)
            {
                Sig::Primitive(p)
            } else {
                let def = rt
                    .types
                    .get(&key)
                    .filter(|t| t.get().generic_params.is_empty())
                    .ok_or_else(unknown)?;
                Sig::of_type(&TypeDefOrRef::TypeDef(def.clone()))
            };
            let mut height = 1;
            loop {
                while let Some(tail) = rest.strip_prefix("[]") {
                    height += 1;
                    self.node(pending.len() + height)?;
                    ty = Sig::sz_array(self.specs.borrow_mut().token(ty));
                    rest = tail;
                }
                rest = rest.trim_start();
                let Some(parent) = pending.last_mut() else {
                    return if rest.is_empty() {
                        Ok(ty)
                    } else {
                        Err(unknown())
                    };
                };
                parent.args.push(ty);
                parent.height = parent.height.max(height);
                if let Some(tail) = rest.strip_prefix(',') {
                    rest = tail;
                    continue 'argument;
                }
                rest = rest.strip_prefix(']').ok_or_else(unknown)?;
                let Open {
                    base,
                    args,
                    height: child_height,
                } = pending.pop().unwrap();
                height = child_height + 1;
                let mut def = super::key(base);
                if !def.contains('`') || !rt.types.contains_key(&def) {
                    def = format!("{def}`{}", args.len());
                }
                let def = rt
                    .types
                    .get(&def)
                    .filter(|t| t.get().generic_params.len() == args.len())
                    .ok_or_else(unknown)?;
                let inst = Instantiation::new(args, vec![]);
                if !bridge::constraints(&def.get().generic_params, &inst.type_args, &inst) {
                    return Err(unknown());
                }
                let mut specs = self.specs.borrow_mut();
                ty = Sig::GenericInst {
                    generic: Box::new(Sig::of_type(&TypeDefOrRef::TypeDef(def.clone()))),
                    args: inst
                        .type_args
                        .into_iter()
                        .map(|arg| specs.token(arg))
                        .collect(),
                };
            }
        }
    }
}

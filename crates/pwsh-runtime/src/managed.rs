//! Session-local ECMA-335 assemblies. The host supplies the PE images, including
//! dependencies. Resolving an assembly never searches the host filesystem.
mod bridge;
mod console;
mod environment;
mod heap;
mod metadata;
#[cfg(test)]
mod tests;
use super::Frame;
use super::Handle;
use super::Object;
use super::Output;
use super::Session;
use super::Value;
use hao::Module;
use hao::dotnet::entries::AssemblyRef;
use hao::dotnet::entries::Entry;
use hao::dotnet::entries::Method;
use hao::dotnet::entries::TypeDef;
use hao::dotnet::entries::TypeDefOrRef;
use hao::dotnet::module::resolver::AssemblyLoadResult;
use hao::dotnet::module::resolver::AssemblyResolver;
use hao::dotnet::signature::PrimitiveType as P;
use hao::dotnet::signature::TypeSig as Sig;
use hao::sync::Shared;
use hao_vm::Host;
use hao_vm::Instantiation;
use hao_vm::LoadedDependencies;
use hao_vm::ObjectBuilder;
use hao_vm::Run;
use hao_vm::StaticStore;
use hao_vm::Value as Vm;
pub use hao_vm::VmLimits as ManagedLimits;
use hao_vm::VmOptions;
use std::collections::HashMap;
use std::fmt;
use std::rc::Rc;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManagedError {
    Image(String),
    Duplicate(String),
    UnknownType(String),
    NoEntryPoint(String),
    NoOverload(String),
    Conversion(String),
    Ambiguous(String),
    Unsupported(String),
    Exception(String),
    Limit(String),
    Stale,
}

impl fmt::Display for ManagedError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Image(s) => write!(f, "Invalid managed image {s}"),
            Self::Duplicate(s) => write!(f, "Duplicate managed definition {s}"),
            Self::UnknownType(s) => write!(f, "Unknown managed type {s}"),
            Self::NoEntryPoint(s) => write!(f, "No managed entry point in {s}"),
            Self::Conversion(s) => write!(f, "Cannot convert argument to {s}"),
            Self::NoOverload(s) => write!(f, "No applicable managed overload for {s}"),
            Self::Ambiguous(s) => write!(f, "Ambiguous managed overload for {s}"),
            Self::Unsupported(s) => write!(f, "Unsupported managed operation {s}"),
            Self::Exception(s) => write!(f, "Managed exception {s}"),
            Self::Limit(s) => write!(f, "Managed execution limit exceeded ({s})"),
            Self::Stale => f.write_str("Invalid managed receiver"),
        }
    }
}
impl std::error::Error for ManagedError {}
type Result<T> = std::result::Result<T, ManagedError>;

enum Payload {
    Instance(hao_vm::value::Object),
    Method { receiver: Value, name: Rc<str> },
}
pub struct ManagedObject(Payload);
impl ManagedObject {
    pub fn type_name(&self) -> String {
        match &self.0 {
            Payload::Instance(o) => {
                let o = o.borrow();
                metadata::closed_name(&o.ty, &o.type_args, None)
            }
            Payload::Method { .. } => "System.Management.Automation.PSMethod".into(),
        }
    }
    pub(super) fn account(&self, usage: &mut crate::HeapUsage) {
        // Instances are charged by the managed interpreter. The adapter
        // for a bound method keeps a native receiver and member name.
        if let Payload::Method { receiver, name } = &self.0 {
            usage.value(receiver);
            usage.text(name);
        }
    }

    pub fn receiver(&self) -> Option<&Value> {
        match &self.0 {
            Payload::Method { receiver, .. } => Some(receiver),
            Payload::Instance(_) => None,
        }
    }
}
impl fmt::Debug for ManagedObject {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.type_name())
    }
}

#[derive(Default)]
struct Images(HashMap<String, Shared<Module>>);
impl fmt::Debug for Images {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_set().entries(self.0.keys()).finish()
    }
}
impl AssemblyResolver for &Images {
    fn load(&mut self, reference: &AssemblyRef) -> hao::error::Result<AssemblyLoadResult> {
        Ok(self
            .0
            .get(&reference.name.to_ascii_lowercase())
            .map_or(AssemblyLoadResult::Ignore, |m| {
                AssemblyLoadResult::Loaded(m.clone())
            }))
    }
}
impl Drop for Images {
    fn drop(&mut self) {
        for image in self.0.values() {
            image.release_dependencies();
        }
    }
}

#[derive(Default)]
pub(super) struct Runtime {
    images: Images,
    console: console::Console,
    types: HashMap<String, Entry<TypeDef>>,
    statics: StaticStore,
    limits: ManagedLimits,
    heap: heap::Heap,
    objects: HashMap<*const (), Handle>,
    arrays: HashMap<Handle, hao_vm::Array>,
}

fn same_name(a: &str, b: &str) -> bool {
    a.chars()
        .map(super::ordinal_uppercase)
        .eq(b.chars().map(super::ordinal_uppercase))
}

fn key(name: &str) -> String {
    name.chars().map(super::ordinal_uppercase).collect()
}
fn bad_image(err: hao::error::HaoError) -> ManagedError {
    ManagedError::Image(err.to_string())
}
impl Session {
    /// Register a trusted assembly for this session. Returns its simple name.
    /// The default interpreter has no native library or filesystem provider.
    pub fn load_assembly(&mut self, image: &[u8]) -> Result<String> {
        let module = Shared::new(Module::from_bytes(image).map_err(bad_image)?);
        let name = module
            .assembly
            .as_ref()
            .ok_or_else(|| ManagedError::Image("missing assembly manifest".into()))?
            .get()
            .name
            .clone();
        let id = name.to_ascii_lowercase();
        let runtime = &mut self.managed;
        if runtime.images.0.contains_key(&id) {
            return Err(ManagedError::Duplicate(name));
        }
        let mut types = HashMap::new();
        let mut pending = module.types.clone();
        while let Some(ty) = pending.pop() {
            let t = ty.get();
            if !t.is_visible() {
                continue;
            }
            pending.extend(t.nested_types.iter().cloned());
            let full = t.full_name().replace('/', "+");
            if runtime.types.contains_key(&key(&full))
                || types.insert(key(&full), ty.clone()).is_some()
            {
                return Err(ManagedError::Duplicate(full));
            }
        }
        runtime.images.0.insert(id, module);
        for image in runtime.images.0.values() {
            image
                .load_dependencies(&mut &runtime.images)
                .map_err(bad_image)?;
        }
        runtime.types.extend(types);
        Ok(name)
    }

    /// Configure instruction, call depth, array length and allocation limits
    /// for each subsequent interpreter run. The undrained UTF-16 console
    /// buffer has a separate byte cap equal to `limits.heap_bytes`.
    /// These limits do not govern loading metadata or binding arguments.
    pub fn set_managed_limits(&mut self, limits: ManagedLimits) {
        self.managed.limits = limits
    }
}

struct Target {
    ty: Entry<TypeDef>,
    instance: Option<hao_vm::value::Object>,
    types: Vec<Sig>,
}
impl Target {
    fn methods(&self, name: &str) -> Vec<Entry<Method>> {
        let mut result = Vec::new();
        let mut owner = Some(self.ty.clone());
        let mut seen = Vec::new();
        while let Some(t) = owner {
            if seen.contains(&t) {
                break;
            }
            seen.push(t.clone());
            let t = t.get();
            for m in &t.methods {
                let method = m.get();
                if method.is_public()
                    && method.is_static() == self.instance.is_none()
                    && same_name(&method.name, name)
                    && !result
                        .iter()
                        .any(|it: &Entry<Method>| it.get().signature == method.signature)
                {
                    result.push(m.clone());
                }
            }
            if name == ".ctor" {
                break;
            }
            owner = t
                .extends
                .as_ref()
                .and_then(TypeDefOrRef::resolve_definition);
        }
        result
    }
}
impl Runtime {
    fn signature(&self, name: &str) -> Result<Sig> {
        self.signature_at(name, 0)
    }

    // Host type names can bypass pwsh-ast. Match its longest type path
    // (docs/syntax-coverage.md), counting the leaf and each array or generic
    // wrapper. Sibling arguments do not add to each other's recursion depth.
    fn signature_at(&self, name: &str, depth: usize) -> Result<Sig> {
        const MAX_TYPE_DEPTH: usize = 64;
        if depth >= MAX_TYPE_DEPTH {
            return Err(ManagedError::UnknownType(name.into()));
        }
        if let Some(inner) = name.strip_suffix("[]") {
            return Ok(Sig::SzArray(Box::new(self.signature_at(inner, depth + 1)?)));
        }
        // A constructed generic cannot be a primitive. Avoid retaining
        // copies of its entire argument list at each recursive call.
        let folded = if name.contains('[') {
            String::new()
        } else {
            key(name)
        };
        let simple = folded.strip_prefix("SYSTEM.").unwrap_or(&folded);
        let prim = match simple {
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
        };
        if let Some(p) = prim {
            return Ok(Sig::Primitive(p));
        }
        let target = self.target_at(name, depth)?;
        let sig = Sig::of_type(&TypeDefOrRef::TypeDef(target.ty));
        Ok(if target.types.is_empty() {
            sig
        } else {
            Sig::GenericInst {
                generic: Box::new(sig),
                args: target.types,
            }
        })
    }

    fn target(&self, name: &str) -> Result<Target> {
        self.target_at(name, 0)
    }

    fn target_at(&self, name: &str, depth: usize) -> Result<Target> {
        let (def, types) =
            if let Some((base, args)) = name.strip_suffix(']').and_then(|s| s.split_once('[')) {
                let mut nesting = 0usize;
                let mut types = Vec::new();
                for arg in args.split(|c| {
                    match c {
                        '[' => nesting += 1,
                        ']' => nesting = nesting.saturating_sub(1),
                        ',' if nesting == 0 => return true,
                        _ => {}
                    }
                    false
                }) {
                    types.push(self.signature_at(arg.trim(), depth + 1)?);
                }
                let base = key(base);
                let def = if self.types.contains_key(&base) && base.contains('`') {
                    base
                } else {
                    format!("{base}`{}", types.len())
                };
                (def, types)
            } else {
                (key(name), vec![])
            };
        let ty = self
            .types
            .get(&def)
            .filter(|t| t.get().generic_params.len() == types.len())
            .ok_or_else(|| ManagedError::UnknownType(name.into()))?;
        if !bridge::constraints(
            &ty.get().generic_params,
            &types,
            &Instantiation::new(types.clone(), vec![]),
        ) {
            return Err(ManagedError::UnknownType(name.into()));
        }
        Ok(Target {
            ty: ty.clone(),
            types,
            instance: None,
        })
    }

    fn execute(
        &mut self,
        method: &Entry<Method>,
        args: &[Vm],
        inst: Instantiation,
        env: &environment::Environment,
    ) -> Result<Option<Vm>> {
        let intrinsics = heap::TracingIntrinsics(hao_vm::DefaultIntrinsics {
            env,
            io: None,
            resources: None,
        });
        let machine = self.console.machine(self.limits.heap_bytes);
        let options = VmOptions {
            vm: Some(&machine),
            init_types: true,
            limits: self.limits,
            host: Host {
                intrinsics: &intrinsics,
                external: Some(&LoadedDependencies::LIBRARIES),
                debug: Some(&self.heap),
                ..Host::default()
            },
            ..VmOptions::default()
        };
        let (value, report) = Run::method(method)
            .args(args)
            .options(options)
            .statics(&mut self.statics)
            .instantiation(inst)
            .reported()
            .map_err(|e| ManagedError::Unsupported(e.to_string()))?;
        if self.console.1.get() {
            return Err(ManagedError::Limit("console output".into()));
        }
        if env.failed.get() {
            return Err(ManagedError::Unsupported("Guid.NewGuid".into()));
        }
        if let Some(limit) = report.limit_hit {
            return Err(ManagedError::Limit(format!("{limit:?}")));
        }
        if let Some(call) = report.unmodeled_calls.first() {
            return Err(ManagedError::Unsupported(call.to_string()));
        }
        if let Some(exc) = report.thrown {
            return Err(ManagedError::Exception(exc));
        }
        if let Some(warning) = report.warnings.first() {
            return Err(ManagedError::Unsupported(warning.to_string()));
        }
        if report.stop.is_some()
            || report.stopped
            || report.missing.is_some()
            || report.not_modeled.is_some()
            || matches!(value, Some(Vm::Unknown))
        {
            return Err(ManagedError::Unsupported(
                report
                    .stop
                    .map_or_else(|| method.get().name.clone(), |s| s.to_string()),
            ));
        }
        Ok(value)
    }
}
impl Frame<'_> {
    pub fn has_managed_type(&self, name: &str) -> bool {
        !self.session.managed.types.is_empty() && self.session.managed.target(name).is_ok()
    }

    /// Canonical CLR type name with closed arguments, as returned by Type.ToString.
    pub fn managed_type_name(&self, name: &str) -> Option<String> {
        if self.session.managed.types.is_empty() {
            return None;
        }
        let target = self.session.managed.target(name).ok()?;
        Some(metadata::closed_name(&target.ty, &target.types, None))
    }

    /// Type.FullName includes assembly identities for closed generic arguments.
    pub fn managed_full_name(&self, name: &str) -> Option<String> {
        let rt = &self.session.managed;
        let target = rt.target(name).ok()?;
        Some(metadata::closed_name(&target.ty, &target.types, Some(rt)))
    }

    pub fn is_managed(&self, receiver: &Value) -> bool {
        matches!(receiver,Value::Object(h) if matches!(self.inspect(*h),Ok(Object::Managed(_))))
    }

    fn managed_target(&self, receiver: &Value) -> Result<Target> {
        match receiver {
            Value::Type(name) => self.session.managed.target(name),
            Value::Object(h)
                if let Ok(Object::Managed(m)) = self.inspect(*h)
                    && let Payload::Instance(o) = &m.0 =>
            {
                let state = o.borrow();
                Ok(Target {
                    ty: state.ty.clone(),
                    instance: Some(o.clone()),
                    types: state.type_args.clone(),
                })
            }
            _ => Err(ManagedError::Stale),
        }
    }

    /// Execute the assembly's CLI entry point, including non-public Main.
    pub fn run_entry_point(&mut self, assembly: &str, args: &[&str]) -> Result<Output> {
        let method = self
            .session
            .managed
            .images
            .0
            .get(&assembly.to_ascii_lowercase())
            .and_then(|m| m.entry_point.clone())
            .ok_or_else(|| ManagedError::NoEntryPoint(assembly.into()))?;
        let sig = method.get().signature.clone();
        let arguments = match sig.params.as_slice() {
            [] => vec![],
            [Sig::SzArray(elem)] if **elem == Sig::STRING => vec![Vm::array(
                Some(Sig::STRING),
                args.iter().map(|s| Vm::Str((*s).into())).collect(),
            )],
            _ => return Err(ManagedError::NoOverload("Main".into())),
        };
        self.execute_method(&method, arguments, Instantiation::default())
    }

    pub fn managed_member(&mut self, receiver: Value, name: &str) -> Result<Value> {
        if let Value::Object(h) = receiver
            && let Ok(Object::Managed(m)) = self.inspect(h)
            && let Payload::Method {
                name: method,
                receiver: bound,
            } = &m.0
        {
            return Ok(if name.eq_ignore_ascii_case("Name") {
                Value::String(method.clone())
            } else if name.eq_ignore_ascii_case("IsInstance") {
                Value::Boolean(true)
            } else if name.eq_ignore_ascii_case("TypeNameOfValue") {
                Value::String("System.Management.Automation.PSMethod".into())
            } else if name.eq_ignore_ascii_case("OverloadDefinitions") {
                let definitions = self.managed_target(bound)?.definitions(method);
                Value::Object(self.string_collection(definitions))
            } else if name.eq_ignore_ascii_case("Value") {
                receiver
            } else if name.eq_ignore_ascii_case("MemberType") {
                Value::from(super::MemberKind::Method)
            } else {
                Value::Null
            });
        }
        let target = self.managed_target(&receiver)?;
        let getter = format!("get_{name}");
        if !target.methods(&getter).is_empty() {
            return self
                .invoke_managed(&receiver, &getter, &[], &[])?
                .ok_or(ManagedError::Stale);
        }
        let name = if let Some(method) = target.methods(name).into_iter().next() {
            Rc::from(method.get().name.as_str())
        } else if let Some(fallback) = target.fallback(name) {
            Rc::from(fallback.name())
        } else {
            return Ok(
                if target.instance.is_some() && matches!(key(name).as_str(), "COUNT" | "LENGTH") {
                    Value::Int32(1)
                } else {
                    Value::Null
                },
            );
        };
        Ok(Value::Object(self.allocate(Object::Managed(Box::new(
            ManagedObject(Payload::Method { receiver, name }),
        )))))
    }

    /// Call a public static member on a Type, an instance member, or a bound Invoke.
    /// Host-supplied type names follow the parser's maximum of 64 nodes
    /// along each path, including the leaf and each generic or array suffix.
    /// The number of sibling arguments is determined by the definition.
    pub fn invoke_managed(
        &mut self,
        receiver: &Value,
        name: &str,
        generic: &[&str],
        args: &[Value],
    ) -> Result<Output> {
        self.invoke_managed_with(receiver, name, generic, args, &[], &|_, value, _| {
            Some(value.clone())
        })
    }

    /// Apply syntax constraints before overload selection and the caller's
    /// PowerShell coercions only after a unique method has been selected.
    pub fn invoke_managed_with(
        &mut self,
        receiver: &Value,
        name: &str,
        generic: &[&str],
        args: &[Value],
        casts: &[Option<&str>],
        convert: &impl Fn(&mut Self, &Value, &str) -> Option<Value>,
    ) -> Result<Output> {
        if let Value::Object(h) = receiver
            && let Ok(Object::Managed(m)) = self.inspect(*h)
            && let Payload::Method {
                receiver,
                name: method,
            } = &m.0
        {
            if !name.eq_ignore_ascii_case("Invoke") {
                return Err(ManagedError::NoOverload(name.into()));
            }
            let (receiver, method) = (receiver.clone(), method.clone());
            let expanded;
            let args = if let [Value::Object(h)] = args
                && let Ok(Object::Array(a)) = self.inspect(*h)
                && a.assignable_to("Object[]")
            {
                expanded = a.to_vec();
                &expanded
            } else {
                args
            };
            return self.invoke_managed_with(&receiver, &method, generic, args, &[], convert);
        }
        let mut target = self.managed_target(receiver)?;
        let constructor = target.instance.is_none() && name.eq_ignore_ascii_case("new");
        if constructor {
            if target
                .ty
                .get()
                .flags
                .contains(hao::dotnet::flags::TypeAttributes::Abstract)
            {
                return Err(ManagedError::NoOverload(name.into()));
            }
            let Vm::Object(obj) = ObjectBuilder::new(target.ty.clone()).build() else {
                unreachable!()
            };
            obj.borrow_mut().type_args.clone_from(&target.types);
            target.instance = Some(obj);
        } else if name.starts_with('.') {
            return Err(ManagedError::NoOverload(name.into()));
        }
        let name = if constructor { ".ctor" } else { name };
        let method_types = generic
            .iter()
            .map(|s| self.session.managed.signature(s))
            .collect::<Result<Vec<_>>>()?;
        if generic.is_empty()
            && let Some(fallback) = target.fallback(name)
            && target.methods(name).is_empty()
        {
            return fallback.invoke(&target, receiver, args).map(Some);
        }
        let (method, inst) = self.select_method(&target, name, &method_types, args, casts)?;
        let mut arguments = Vec::with_capacity(args.len() + 1);
        if let Some(instance) = &target.instance {
            arguments.push(Vm::Object(instance.clone()))
        }
        for (value, param) in args.iter().zip(&method.get().signature.params) {
            let ty = inst.resolve(param);
            let converted;
            let value = if let Some(name) = bridge::conversion_name(&ty)
                && name != "Object"
            {
                if matches!(value, Value::NullString) && name != "String" {
                    return Err(ManagedError::Conversion(name));
                }
                converted = convert(self, value, &name)
                    .ok_or_else(|| ManagedError::Conversion(name.clone()))?;
                &converted
            } else {
                value
            };
            arguments.push(self.import(value, &ty)?);
        }
        let output = self.execute_method(&method, arguments, inst)?;
        if constructor {
            return Ok(Some(self.export_object(target.instance.unwrap())));
        }
        Ok(output)
    }

    fn execute_method(
        &mut self,
        method: &Entry<Method>,
        args: Vec<Vm>,
        inst: Instantiation,
    ) -> Result<Output> {
        let ret = inst.resolve(&method.get().signature.ret);
        let mut mirrors = self.refresh_arrays(&args)?;
        let utc = self
            .utc_ticks()
            .ok_or_else(|| ManagedError::Unsupported("host clock".into()))?;
        let env = environment::Environment {
            utc,
            offset: self.time_zone().at_utc(utc).ticks(),
            failed: std::cell::Cell::new(false),
        };
        let result = self.session.managed.execute(method, &args, inst, &env);
        let mut pending = bridge::Exports::default();
        let export = result
            .as_ref()
            .ok()
            .and_then(Option::as_ref)
            .map(|v| self.export(v, &ret, &mut pending));
        if let Some(Ok(Value::Object(h))) = &export {
            mirrors.push(*h)
        }
        let sync = self.sync_arrays(mirrors, pending);
        result?;
        sync?;
        if ret == Sig::VOID {
            return Ok(None);
        }
        let value = export.ok_or_else(|| ManagedError::Unsupported(method.get().name.clone()))?;
        value.map(Some)
    }
}

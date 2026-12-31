//! Keep CIL operands and host-supplied generic arguments interoperable.
use super::*;
use hao::dotnet::entries::MemberRefParent;
use hao::dotnet::entries::TypeSpec;
use hao::dotnet::il::Instruction;
use hao::dotnet::il::MemberToken;
use hao::dotnet::il::OpCode;
use hao::dotnet::il::Operand;
use hao_vm::Ctx;
use hao_vm::Emulator;
use hao_vm::Step;
use hao_vm::interp::builtin_step;
use std::cell::OnceCell;
use std::cell::RefCell;

#[derive(Clone)]
pub(super) struct Operands {
    specs: Rc<RefCell<binding::Specs>>,
    members: Rc<RefCell<Members>>,
}

impl Operands {
    pub(super) fn new(specs: Rc<RefCell<binding::Specs>>) -> Self {
        Self {
            specs,
            members: Rc::default(),
        }
    }

    pub(super) fn machine(&self) -> hao_vm::Vm {
        let mut vm = hao_vm::Vm::full();
        let invalid = Rc::new(OnceCell::new());
        for opcode in [OpCode::Castclass, OpCode::Unbox_Any, OpCode::Isinst] {
            let invalid = invalid.clone();
            vm = vm.override_op(opcode, move |insn, emu, ctx| cast(insn, emu, ctx, &invalid));
        }
        // The console adapter delegates ordinary Call instructions to step.
        for opcode in [
            OpCode::Ldsfld,
            OpCode::Ldsflda,
            OpCode::Stsfld,
            OpCode::Callvirt,
            OpCode::Newobj,
        ] {
            let operands = self.clone();
            vm = vm.override_op(opcode, move |insn, emu, ctx| operands.step(insn, emu, ctx));
        }
        vm
    }

    pub(super) fn step(
        &self,
        insn: &Instruction,
        emu: &mut Emulator,
        ctx: &mut Ctx<'_, '_>,
    ) -> Step {
        let member =
            self.members
                .borrow_mut()
                .resolve(insn, ctx.generics, &mut self.specs.borrow_mut());
        builtin_step(member.as_ref().unwrap_or(insn), emu, ctx)
    }
}

// The VM keys static fields and type initializers by the declaring type's argument signatures.
// CIL may spell the exact same construction inline. Intern its constructed
// children in postorder, just like the host binder.
fn normalize(sig: Sig, specs: &mut binding::Specs) -> Sig {
    enum Work {
        Visit(Sig),
        Array,
        Generic(Box<Sig>, usize),
    }
    let mut work = vec![Work::Visit(sig)];
    let mut done = vec![];
    while let Some(step) = work.pop() {
        match step {
            Work::Visit(Sig::GenericInst { generic, args }) => {
                work.push(Work::Generic(generic, args.len()));
                work.extend(args.into_iter().rev().map(Work::Visit));
            }
            Work::Visit(Sig::SzArray(t)) => {
                work.push(Work::Array);
                work.push(Work::Visit(*t));
            }
            Work::Visit(ty) => done.push(ty),
            Work::Array => {
                let elem = specs.token(done.pop().unwrap());
                done.push(Sig::sz_array(elem));
            }
            Work::Generic(generic, count) => {
                let args = done
                    .drain(done.len() - count..)
                    .map(|arg| specs.token(arg))
                    .collect();
                done.push(Sig::GenericInst { generic, args });
            }
        }
    }
    done.pop().unwrap()
}

#[derive(Default)]
struct Members(HashMap<(MemberToken, Vec<Sig>), MemberToken>);
impl Members {
    fn resolve(
        &mut self,
        insn: &Instruction,
        inst: &Instantiation,
        specs: &mut binding::Specs,
    ) -> Option<Instruction> {
        use hao::dotnet::entries::MethodDefOrRef;
        let Operand::Token(token) = &insn.operand else {
            return None;
        };
        let member = match token {
            MemberToken::MemberRef(m) => m.clone(),
            MemberToken::MethodSpec(spec) => {
                let MethodDefOrRef::MemberRef(m) = &spec.get().method else {
                    return None;
                };
                m.clone()
            }
            _ => return None,
        };
        let m = member.get();
        let MemberRefParent::TypeSpec(owner) = &m.parent else {
            return None;
        };
        let Sig::GenericInst { generic, args } = inst.resolve(&owner.get().signature) else {
            return None;
        };
        // External BCL members have no in-session static owner.
        generic.type_def_or_ref()?.resolve_definition()?;
        let normalized: Vec<_> = args
            .iter()
            .map(|arg| normalize(arg.clone(), specs))
            .collect();
        if args == normalized {
            return None;
        }
        let token = self
            .0
            .entry((token.clone(), normalized))
            .or_insert_with_key(|(token, args)| {
                let mut member = m.clone();
                member.parent = MemberRefParent::TypeSpec(Entry::new(TypeSpec {
                    signature: Sig::GenericInst {
                        generic,
                        args: args.clone(),
                    },
                    custom_attributes: vec![],
                }));
                if let MemberToken::MethodSpec(spec) = token {
                    let mut spec = spec.get().clone();
                    spec.method = MethodDefOrRef::MemberRef(Entry::new(member));
                    MemberToken::MethodSpec(Entry::new(spec))
                } else {
                    MemberToken::MemberRef(Entry::new(member))
                }
            });
        Some(Instruction::new(insn.opcode, Operand::Token(token.clone())))
    }
}

fn reference(ty: &Sig) -> bool {
    match ty {
        Sig::GenericInst { generic, .. } => matches!(**generic, Sig::Class(_)),
        Sig::Primitive(P::String | P::Object)
        | Sig::Class(_)
        | Sig::SzArray(_)
        | Sig::Array { .. } => true,
        _ => false,
    }
}

// CLI array compatibility uses the reduced element type, unlike primitive
// assignment or generic argument identity (ECMA-335 I.8.7.1).
fn reduced(p: P) -> P {
    match p {
        P::U1 => P::I1,
        P::U2 => P::I2,
        P::U4 => P::I4,
        P::U8 => P::I8,
        P::U => P::I,
        p => p,
    }
}

fn family(ty: &Sig) -> Option<Entry<TypeDef>> {
    ty.type_def_or_ref()?.resolve_definition()
}

// Project all inherited implementations of a generic family with their
// receiver arguments substituted. The same interface may occur more than
// once with different arguments.
fn implementations(ty: Sig, family_id: &Entry<TypeDef>) -> Vec<Vec<Sig>> {
    let mut work = vec![ty];
    let mut seen = Vec::new();
    let mut result = Vec::new();
    while let Some(ty) = work.pop() {
        let Some(def) = family(&ty) else {
            continue;
        };
        let args = match ty {
            Sig::GenericInst { args, .. } => args,
            _ => vec![],
        };
        if &def == family_id {
            result.push(args);
            continue;
        }
        if seen.iter().any(|(t, a)| *t == def && *a == args) {
            continue;
        }
        seen.push((def.clone(), args.clone()));
        let def = def.get();
        for parent in def
            .extends
            .iter()
            .chain(def.interfaces.iter().map(|i| &i.interface))
        {
            work.push(Sig::of_type(parent).instantiate(&args, &[]));
        }
    }
    result
}

pub(super) fn assignable(actual: &Sig, required: &Sig) -> bool {
    use hao::dotnet::flags::GenericParamFlags as Flags;
    let mut choices = vec![vec![(actual.clone(), required.clone())]];
    'choice: while let Some(mut work) = choices.pop() {
        while let Some((a, b)) = work.pop() {
            if a == b {
                continue;
            }
            let (a, b) = (binding::expand(&a), binding::expand(&b));
            if a == b || b == Sig::OBJECT {
                continue;
            }
            if let (Sig::SzArray(x), Sig::SzArray(y)) = (&a, &b) {
                if let (Sig::Primitive(x), Sig::Primitive(y)) = (&**x, &**y)
                    && reduced(*x) == reduced(*y)
                {
                    continue;
                }
                if reference(x) && reference(y) {
                    work.push(((**x).clone(), (**y).clone()));
                    continue;
                }
                if bridge::same_signature(x, y) {
                    continue;
                }
                continue 'choice;
            }
            let Sig::GenericInst { args, .. } = &b else {
                if bridge::assignable(&a, &b) {
                    continue;
                }
                continue 'choice;
            };
            let Some(def) = family(&b) else {
                if bridge::same_signature(&a, &b) {
                    continue;
                }
                continue 'choice;
            };
            let candidates = implementations(a, &def);
            let def = def.get();
            let mut first = None;
            'candidate: for types in candidates {
                if types.len() != args.len() || args.len() != def.generic_params.len() {
                    continue;
                }
                let mut next = Vec::new();
                for ((x, y), p) in types.into_iter().zip(args).zip(&def.generic_params) {
                    if x == *y {
                        continue;
                    }
                    let flags = p.get().flags;
                    if reference(&x) && reference(y) && flags.contains(Flags::Covariant) {
                        next.push((x, y.clone()));
                    } else if reference(&x) && reference(y) && flags.contains(Flags::Contravariant)
                    {
                        next.push((y.clone(), x));
                    } else if !bridge::same_signature(&x, y) {
                        continue 'candidate;
                    }
                }
                if first.is_none() {
                    first = Some(next);
                } else {
                    next.extend(work.iter().cloned());
                    choices.push(next);
                }
            }
            let Some(first) = first else {
                continue 'choice;
            };
            work.extend(first);
        }
        return true;
    }
    false
}

pub(super) fn instance(value: &Vm, required: &Sig) -> Option<bool> {
    let value = match value {
        Vm::Boxed(b) => &b.value,
        _ => value,
    };
    if !matches!(required, Sig::GenericInst { .. } | Sig::SzArray(_)) {
        return None;
    }
    let actual = match value {
        Vm::Object(o) => {
            let o = o.borrow();
            let ty = Sig::of_type(&TypeDefOrRef::TypeDef(o.ty.clone()));
            if o.type_args.is_empty() {
                ty
            } else {
                Sig::GenericInst {
                    generic: Box::new(ty),
                    args: o.type_args.clone(),
                }
            }
        }
        Vm::Array(array) if matches!(required, Sig::SzArray(_)) => {
            Sig::sz_array(array.borrow().elem.clone()?)
        }
        _ => return None,
    };
    Some(assignable(&actual, required))
}

fn cast(
    insn: &Instruction,
    emu: &mut Emulator,
    ctx: &mut Ctx<'_, '_>,
    invalid: &OnceCell<Option<(Module, Instruction)>>,
) -> Step {
    if let Operand::Token(MemberToken::TypeSpec(spec)) = &insn.operand
        && let Some(value) = emu.stack.last()
    {
        let ty = ctx.generics.resolve(&spec.get().signature);
        if insn.opcode == OpCode::Unbox_Any
            && matches!(&ty,Sig::GenericInst{generic,..} if matches!(**generic,Sig::ValueType(_)))
        {
            return builtin_step(insn, emu, ctx);
        }
        if let Some(matches) = instance(value, &ty) {
            if matches {
                return Step::Advance;
            }
            if insn.opcode == OpCode::Isinst {
                emu.pop();
                emu.push(Vm::Null);
                return Step::Advance;
            }
            // The VM doesn't expose its exception factory. Run the actual
            // BCL constructor on this frame and let its handlers process
            // the throw. Keep the metadata owning the imported token alive.
            let Some((_, ctor)) = invalid.get_or_init(|| {
                use hao::prelude::ModuleKind;
                use hao::prelude::TargetRuntime;
                use hao::prelude::well_known::InvalidCastExceptionMethod;
                let mut module = Module::new(
                    "ManagedBinding",
                    ModuleKind::Dll,
                    TargetRuntime::NetCore(11),
                );
                let ctor = module
                    .import_well_known_method(InvalidCastExceptionMethod::New)
                    .ok()?;
                Some((module, Instruction::newobj(ctor)))
            }) else {
                return Step::Bail;
            };
            emu.pop();
            return match builtin_step(ctor, emu, ctx) {
                Step::Advance => Step::Throw(emu.pop()),
                result => result,
            };
        }
    }
    builtin_step(insn, emu, ctx)
}

//! Managed console writes are separate from pipeline success records.
//! Handle the exact static Console signatures at the call instruction.
//! Leave all other calls to the normal CIL dispatcher.
use super::*;
use hao::dotnet::il::MemberToken;
use hao::dotnet::il::OpCode;
use hao::dotnet::il::Operand;
use hao_vm::Step;
use hao_vm::Vm as Machine;
use std::borrow::Cow;
use std::cell::Cell;
use std::cell::RefCell;

#[derive(Default, Clone)]
pub(super) struct Console(Rc<RefCell<Vec<u16>>>, pub(super) Rc<Cell<bool>>);

impl Session {
    /// Drain Console.Write and Console.WriteLine in execution order.
    pub fn take_managed_console(&mut self) -> Vec<u16> {
        self.managed.console.0.take()
    }
}

fn text(v: &Vm, p: P) -> Option<String> {
    Some(match (v, p) {
        (Vm::I32(n), P::Boolean) => if *n == 0 { "False" } else { "True" }.into(),
        (Vm::I32(n), P::I4) => n.to_string(),
        (Vm::I32(n), P::U4) => (*n as u32).to_string(),
        (Vm::I64(n), P::I8) => n.to_string(),
        (Vm::I64(n), P::U8) => (*n as u64).to_string(),
        (Vm::F64(n, _), P::R4) => crate::invariant_single(*n as f32),
        (Vm::F64(n, _), P::R8) => crate::invariant_double(*n),
        _ => return None,
    })
}

impl Console {
    pub(super) fn machine(&self, limit: usize, operands: vm_types::Operands) -> Machine {
        let output = self.0.clone();
        let overflow = self.1.clone();
        overflow.set(false);
        let machine = operands.machine();
        machine.override_op(OpCode::Call, move |insn, emu, ctx| {
            if let Operand::Token(token @ MemberToken::MemberRef(_)) = &insn.operand
                && let Some(TypeDefOrRef::TypeRef(owner)) = token.declaring_type()
                && owner.get().name == "Console"
                && owner.get().namespace == "System"
                && owner
                    .get()
                    .assembly()
                    .is_some_and(|a| matches!(a.get().name.as_str(), "System.Console" | "mscorlib"))
                && let Some(line) = match token.name().as_str() {
                    "Write" => Some(false),
                    "WriteLine" => Some(true),
                    _ => None,
                }
                && let Some(Some(param)) = token.with_method_sig(|s| match s.params.as_slice() {
                    [] if line => Some(P::Void),
                    [Sig::Primitive(p)] => Some(*p),
                    _ => None,
                })
            {
                let v = emu.peek();
                let units: Cow<'_, [u16]> = match (&v, param) {
                    (_, P::Void) | (Vm::Null, P::String | P::Object) => Cow::Borrowed(&[]),
                    (Vm::Str(s), P::String | P::Object) => Cow::Borrowed(s.units()),
                    (Vm::I32(n), P::Char) => Cow::Owned(vec![*n as u16]),
                    _ if let Some(s) = text(&v, param) => Cow::Owned(s.encode_utf16().collect()),
                    _ => return operands.step(insn, emu, ctx),
                };
                let newline: &[u16] = if !line {
                    &[]
                } else if cfg!(windows) {
                    &[13, 10]
                } else {
                    &[10]
                };
                let mut sink = output.borrow_mut();
                let count = units.len() + newline.len();
                if count > (limit / 2).saturating_sub(sink.len())
                    || sink.try_reserve_exact(count).is_err()
                {
                    overflow.set(true);
                    return Step::Bail;
                }
                if param != P::Void {
                    emu.pop();
                }
                sink.extend_from_slice(&units);
                sink.extend_from_slice(newline);
                return Step::Advance;
            }
            operands.step(insn, emu, ctx)
        })
    }
}

//! Keep reference-bearing CIL storage in a session arena until a safepoint.
//! Break dead edges while all nodes are still owned, including native
//! collection cycles, so teardown of a long linked list stays iterative.
use super::*;
use hao_vm::DebugAction;
use hao_vm::DebugHook;
use hao_vm::Native;
use hao_vm::NativeObject;
use std::cell::RefCell;
use std::collections::HashSet;

#[derive(Default)]
pub(super) struct Heap(RefCell<HashMap<*const (), Vm>>);

fn address<T: NativeObject>(n: &Native) -> Option<*const ()> {
    n.with::<T, _>(|v| std::ptr::from_ref(v).cast())
}

pub(super) fn identity(v: &Vm) -> Option<*const ()> {
    match v {
        Vm::Object(o) => Some(Rc::as_ptr(o).cast()),
        Vm::Array(a) => Some(Rc::as_ptr(a).cast()),
        Vm::Native(n) => address::<hao_vm::List>(n)
            .or_else(|| address::<hao_vm::Dictionary>(n))
            .or_else(|| address::<hao_vm::HashSet>(n))
            .or_else(|| address::<hao_vm::Stack>(n))
            .or_else(|| address::<hao_vm::Queue>(n))
            .or_else(|| address::<hao_vm::interp::Delegate>(n))
            .or_else(|| address::<hao_vm::ByteStream>(n))
            .or_else(|| address::<Enumerator>(n)),
        _ => None,
    }
}

pub(super) fn reachable<'a>(roots: impl Iterator<Item = &'a Vm>) -> HashSet<*const ()> {
    let mut live = HashSet::new();
    walk(roots, &mut live, |_| {});
    live
}

fn walk<'a>(
    roots: impl Iterator<Item = &'a Vm>,
    live: &mut HashSet<*const ()>,
    mut visit: impl FnMut(*const ()),
) {
    let mut work = Vec::new();
    let enqueue = |work: &mut Vec<Vm>, v: &Vm| {
        if matches!(
            v,
            Vm::Object(_) | Vm::Array(_) | Vm::Native(_) | Vm::Boxed(_)
        ) {
            work.push(v.clone())
        }
    };
    for root in roots {
        enqueue(&mut work, root)
    }
    while let Some(v) = work.pop() {
        if let Some(id) = identity(&v) {
            if !live.insert(id) {
                continue;
            }
            visit(id);
        }
        match v {
            Vm::Object(o) => {
                for (_, v) in o.borrow().fields() {
                    enqueue(&mut work, v)
                }
            }
            Vm::Array(a) => {
                for v in &a.borrow().items {
                    enqueue(&mut work, v)
                }
            }
            Vm::Native(n) => {
                n.with::<Enumerator, _>(|e| {
                    enqueue(&mut work, &e.source);
                    for v in &e.snapshot {
                        enqueue(&mut work, v);
                    }
                });
                n.with::<hao_vm::interp::Delegate, _>(|d| {
                    enqueue(&mut work, &d.target);
                    for v in &d.invocation_list {
                        enqueue(&mut work, v)
                    }
                });
                n.with::<hao_vm::ByteStream, _>(|s| enqueue(&mut work, &Vm::Array(s.buf.clone())));
                n.with::<hao_vm::Dictionary, _>(|d| {
                    for (k, v) in d.entries() {
                        enqueue(&mut work, k);
                        enqueue(&mut work, v);
                    }
                });
                if let Some(items) = n.collection(|c| c.items()) {
                    for v in items {
                        enqueue(&mut work, &v)
                    }
                }
            }
            Vm::Boxed(b) => enqueue(&mut work, &b.value),
            _ => {}
        }
    }
}

impl Runtime {
    // Crossing from a managed root to an exported object must also keep the
    // PowerShell handle alive. Its array may carry writes since the last call.
    pub(crate) fn trace(
        &self,
        receiver: Option<&ManagedObject>,
        live: &mut HashSet<*const ()>,
        mut visit: impl FnMut(Handle),
    ) {
        if self.objects.is_empty() {
            return;
        }
        let mut mark = |id| {
            if let Some(&h) = self.objects.get(&id) {
                visit(h)
            }
        };
        match receiver {
            None => walk(self.statics.iter().map(|(_, _, v)| v), live, &mut mark),
            Some(ManagedObject(Payload::Instance(o))) => {
                walk(std::iter::once(&Vm::Object(o.clone())), live, &mut mark)
            }
            _ => {}
        }
    }
}

impl Heap {
    pub(super) fn register(&self, v: &Vm) {
        if let Some(id) = identity(v) {
            self.0.borrow_mut().entry(id).or_insert_with(|| v.clone());
        }
    }

    fn collect(&mut self, live: &HashSet<*const ()>) {
        let nodes = self.0.get_mut();
        for (id, node) in nodes.iter() {
            if live.contains(id) {
                continue;
            }
            match node {
                Vm::Array(a) => a.borrow_mut().items.clear(),
                Vm::Object(o) => {
                    let mut obj = o.borrow_mut();
                    let fields = obj
                        .fields()
                        .iter()
                        .map(|(f, _)| f.clone())
                        .collect::<Vec<_>>();
                    for f in fields {
                        obj.store(&f, Vm::Null)
                    }
                }
                Vm::Native(n) => {
                    fn reset<T: NativeObject + Default>(n: &Native) {
                        n.with_mut::<T, _>(|value| *value = T::default());
                    }
                    n.with_mut::<hao_vm::interp::Delegate, _>(|d| {
                        d.target = Vm::Null;
                        d.invocation_list.clear();
                    });
                    n.with_mut::<Enumerator, _>(|e| {
                        e.source = Vm::Null;
                        e.snapshot.clear();
                    });
                    reset::<hao_vm::List>(n);
                    reset::<hao_vm::Dictionary>(n);
                    reset::<hao_vm::HashSet>(n);
                    reset::<hao_vm::Stack>(n);
                    reset::<hao_vm::Queue>(n);
                }
                _ => unreachable!(),
            }
        }
        nodes.retain(|id, _| live.contains(id))
    }
}
impl DebugHook for Heap {
    fn step(&self, frame: &mut hao_vm::Frame<'_>) -> DebugAction {
        if frame.pc == 0 {
            for arg in frame.emu.args() {
                self.register(arg)
            }
        }
        if let Some(top) = frame.emu.stack.last() {
            self.register(top)
        }
        DebugAction::Continue
    }
}

impl Session {
    pub(crate) fn collect_managed(&mut self) {
        if self.managed.heap.0.borrow().is_empty() {
            self.managed.specs.borrow_mut().sweep(0);
            return;
        }
        let valid = |h: &Handle| {
            self.slots
                .get(h.index)
                .and_then(Option::as_ref)
                .is_some_and(|s| s.generation == h.generation)
        };
        self.managed.objects.retain(|_, h| valid(h));
        self.managed.arrays.retain(|h, _| valid(h));
        let live = {
            let nodes = self.managed.heap.0.borrow();
            let exported = self.managed.objects.keys().filter_map(|id| nodes.get(id));
            reachable(exported.chain(self.managed.statics.iter().map(|(_, _, v)| v)))
        };
        self.managed.heap.collect(&live);
        self.managed.specs.borrow_mut().sweep(0);
    }
    /// Tracked CIL objects, collections and arrays awaiting a safepoint.
    pub fn managed_allocations(&self) -> usize {
        self.managed.heap.0.borrow().len()
    }
}
impl Drop for Runtime {
    fn drop(&mut self) {
        self.statics = StaticStore::new();
        self.arrays.clear();
        self.heap.collect(&HashSet::new());
    }
}

// The VM's native enumerators keep their source and snapshot private. Wrap
// the result where both edges are available and leave iteration to the VM.
// In particular, mutations must still invalidate list enumerators, while
// array enumerators must see writes through aliases.
#[derive(Debug)]
struct Enumerator {
    inner: Native,
    source: Vm,
    snapshot: Vec<Vm>,
}
impl NativeObject for Enumerator {
    fn type_name(&self) -> &'static str {
        "Enumerator"
    }
}

use hao::prelude::well_known::IDisposableMethod;
use hao::prelude::well_known::IEnumerableMethod;
use hao::prelude::well_known::IEnumerableTMethod;
use hao::prelude::well_known::IEnumeratorMethod;
use hao::prelude::well_known::IEnumeratorTMethod;
use hao::prelude::well_known::ListEnumeratorMethod;
use hao::prelude::well_known::ListTMethod;
use hao::prelude::well_known::WellKnownField;
use hao::prelude::well_known::WellKnownMethod;
use hao_vm::DefaultIntrinsics;
use hao_vm::Intrinsic;
use hao_vm::IntrinsicCall;
use hao_vm::Intrinsics;

pub(super) struct TracingIntrinsics<'a>(pub(super) DefaultIntrinsics<'a>, pub(super) &'a Images);

impl Intrinsics for TracingIntrinsics<'_> {
    fn call(&self, method: WellKnownMethod, call: &mut IntrinsicCall<'_>) -> Intrinsic {
        use WellKnownMethod as W;
        if let Some((count, result)) = metadata::reflection(method, &call.emu.stack, self.1) {
            call.emu.stack.truncate(call.emu.stack.len() - count);
            return Intrinsic::Value(result);
        }
        let receiver = || {
            let value = call.emu.peek();
            call.emu.load_through(&value).unwrap_or(value)
        };
        match method {
            W::ListT(ListTMethod::GetEnumerator)
            | W::IEnumerableT(IEnumerableTMethod::GetEnumerator)
            | W::IEnumerable(IEnumerableMethod::GetEnumerator) => {
                let source = receiver();
                let snapshot = match &source {
                    Vm::Array(_) => Vec::new(),
                    Vm::Native(n) if let Some(values) = n.collection(|c| c.items()) => values,
                    _ => return self.0.call(method, call),
                };
                let result = self.0.call(method, call);
                let value = match result {
                    Intrinsic::Applied => call.emu.pop(),
                    Intrinsic::Value(v) => v,
                    other => return other,
                };
                let Vm::Native(inner) = value else {
                    return Intrinsic::Value(value);
                };
                Intrinsic::Value(Vm::Native(Native::new(Enumerator {
                    inner,
                    source,
                    snapshot,
                })))
            }
            W::IEnumerator(IEnumeratorMethod::MoveNext | IEnumeratorMethod::GetCurrent)
            | W::IEnumeratorT(IEnumeratorTMethod::GetCurrent)
            | W::IDisposable(IDisposableMethod::Dispose)
            | W::ListEnumerator(
                ListEnumeratorMethod::MoveNext
                | ListEnumeratorMethod::GetCurrent
                | ListEnumeratorMethod::Dispose,
            ) => {
                if let Vm::Native(n) = receiver()
                    && let Some(inner) = n.with::<Enumerator, _>(|e| e.inner.clone())
                {
                    call.emu.pop();
                    call.emu.push(Vm::Native(inner));
                }
                self.0.call(method, call)
            }
            _ => self.0.call(method, call),
        }
    }

    fn construct(&self, method: WellKnownMethod, call: &mut IntrinsicCall<'_>) -> Intrinsic {
        self.0.construct(method, call)
    }

    fn static_field(&self, field: WellKnownField) -> Intrinsic {
        self.0.static_field(field)
    }
}

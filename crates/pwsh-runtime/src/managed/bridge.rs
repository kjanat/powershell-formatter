use super::*;
use hao_vm::value::Boxed;
use hao_vm::value::BoxedType;
use hao_vm::value::FloatWidth;
use std::collections::HashSet;

// New arrays need provisional identities so a cycle can point back to an
// unfinished array. Only publish these mappings once all stores validate.
#[derive(Default)]
pub(super) struct Exports {
    handles: HashMap<*const (), Handle>,
    arrays: HashMap<Handle, hao_vm::Array>,
}

fn primitive(value: &Value) -> Result<P> {
    Ok(match value {
        Value::Boolean(_) => P::Boolean,
        Value::Byte(_) => P::U1,
        Value::SByte(_) => P::I1,
        Value::Char(_) => P::Char,
        Value::Int16(_) => P::I2,
        Value::UInt16(_) => P::U2,
        Value::Int32(_) => P::I4,
        Value::UInt32(_) => P::U4,
        Value::Int64(_) => P::I8,
        Value::UInt64(_) => P::U8,
        Value::Single(_) => P::R4,
        Value::Double(_) => P::R8,
        Value::String(_) | Value::Utf16(_) | Value::NullString => P::String,
        _ => return Err(ManagedError::Unsupported("scalar argument".into())),
    })
}

fn unsupported(ty: &Sig) -> ManagedError {
    ManagedError::Unsupported(metadata::runtime_name(ty))
}

// A signature from a method template may embed a constructed argument
// directly where a host signature names the same argument by TypeSpec.
pub(super) fn same_signature(a: &Sig, b: &Sig) -> bool {
    if a == b {
        return true;
    }
    let mut work = vec![(a.clone(), b.clone())];
    while let Some((a, b)) = work.pop() {
        if a == b {
            continue;
        }
        match (binding::expand(&a), binding::expand(&b)) {
            (Sig::SzArray(a), Sig::SzArray(b)) => work.push((*a, *b)),
            (
                Sig::GenericInst {
                    generic: x,
                    args: a,
                },
                Sig::GenericInst {
                    generic: y,
                    args: b,
                },
            ) if a.len() == b.len() => {
                work.extend(a.into_iter().zip(b));
                work.push((*x, *y));
            }
            (Sig::Class(x), Sig::Class(y)) | (Sig::ValueType(x), Sig::ValueType(y))
                if x.resolve_definition()
                    .is_some_and(|def| Some(def) == y.resolve_definition()) => {}
            (a, b) if a == b => (),
            _ => return false,
        }
    }
    true
}

fn infer(param: &Sig, actual: &Sig, types: &mut [Option<Sig>]) -> Option<()> {
    let mut work = vec![(param, actual.clone())];
    while let Some((param, actual)) = work.pop() {
        match (param, binding::expand(&actual)) {
            (Sig::MVar(i), ty) => {
                let slot = types.get_mut(*i as usize)?;
                if slot.as_ref().is_some_and(|t| !same_signature(t, &ty)) {
                    return None;
                }
                *slot = Some(ty);
            }
            (Sig::SzArray(p), Sig::SzArray(a)) => work.push((p, *a)),
            (Sig::GenericInst { args: p, .. }, Sig::GenericInst { args: a, .. }) => {
                work.extend(p.iter().zip(a))
            }
            _ => {}
        }
    }
    Some(())
}

// Assignment for type constraints never allows numeric widening.
pub(super) fn assignable(actual: &Sig, required: &Sig) -> bool {
    if same_signature(actual, required) || *required == Sig::OBJECT {
        return true;
    }
    let Sig::Class(p) = required else {
        return false;
    };
    let Some(a) = actual.type_def_or_ref() else {
        return false;
    };
    let mut pending = vec![a.clone()];
    let mut seen = Vec::new();
    while let Some(ty) = pending.pop() {
        if ty == *p
            || ty
                .resolve_definition()
                .is_some_and(|d| Some(d) == p.resolve_definition())
        {
            return true;
        }
        if seen.contains(&ty) {
            continue;
        }
        if let Some(t) = ty.resolve_definition() {
            let t = t.get();
            pending.extend(t.extends.iter().cloned());
            pending.extend(t.interfaces.iter().map(|i| i.interface.clone()));
        }
        seen.push(ty);
    }
    false
}

use crate::conversion::NULL_TO_VALUE;
use crate::conversion::NUMERIC_IMPLICIT;
use crate::conversion::Param;
use crate::conversion::RANKS;

fn scalar(ty: Option<&Sig>) -> Option<Param> {
    let p = match ty {
        None => return Some(Param::Null),
        Some(Sig::Primitive(p)) => p,
        _ => return None,
    };
    Some(match p {
        P::Boolean => Param::Bool,
        P::Char => Param::Char,
        P::I1 => Param::SByte,
        P::U1 => Param::Byte,
        P::I2 => Param::Short,
        P::U2 => Param::UShort,
        P::I4 => Param::Int,
        P::U4 => Param::UInt,
        P::I8 => Param::Long,
        P::U8 => Param::ULong,
        P::R4 => Param::Float,
        P::R8 => Param::Double,
        P::String => Param::String,
        P::Object => Param::Object,
        _ => return None,
    })
}
pub(super) fn conversion_name(ty: &Sig) -> Option<String> {
    let mut ty = ty.clone();
    let mut arrays = 0;
    loop {
        match ty {
            Sig::Primitive(p) => return Some(format!("{}{}", p.clr_name()?, "[]".repeat(arrays))),
            Sig::SzArray(elem) => {
                ty = binding::expand(&elem);
                arrays += 1;
            }
            _ => return None,
        }
    }
}
fn rank(actual: Option<&Sig>, param: &Sig) -> u16 {
    if let (Some(src), Some(dst)) = (scalar(actual), scalar(Some(param))) {
        return RANKS[src as usize][dst as usize];
    }
    match actual {
        Some(a) if same_signature(a, param) => crate::conversion::IDENTITY,
        Some(Sig::SzArray(a)) if let Sig::SzArray(b) = param => {
            if **b == Sig::OBJECT && matches!(**a, Sig::STRING | Sig::Class(_) | Sig::SzArray(_)) {
                crate::conversion::ASSIGNABLE
            } else {
                crate::conversion::UNRELATED_ARRAYS
            }
        }
        Some(a) if assignable(a, param) => crate::conversion::ASSIGNABLE,
        None if matches!(
            param,
            Sig::Class(_) | Sig::SzArray(_) | Sig::GenericInst { .. }
        ) =>
        {
            crate::conversion::NULL_TO_REF
        }
        _ => 0,
    }
}

// Compare argument votes in position order, as for the generated overloads.
fn prefer(a: &[(u16, Sig)], b: &[(u16, Sig)]) -> std::cmp::Ordering {
    let (mut score, mut specificity) = (0i64, 0i64);
    for (i, ((rx, x), (ry, y))) in a.iter().zip(b).enumerate() {
        let weight = (a.len() - i) as i64;
        score += weight * rx.cmp(ry) as i64;
        if *rx.min(ry) >= NULL_TO_VALUE && (*rx >= NUMERIC_IMPLICIT) == (*ry >= NUMERIC_IMPLICIT) {
            let direction = if *rx >= NUMERIC_IMPLICIT { 1 } else { -1 };
            specificity += direction * weight * rank(Some(x), y).cmp(&rank(Some(y), x)) as i64;
        }
    }
    score.cmp(&0).then(specificity.cmp(&0))
}

impl Frame<'_> {
    fn actual(&self, value: &Value, binding: &mut Binding) -> Result<Option<Sig>> {
        Ok(Some(match value {
            Value::Null | Value::AutomationNull => return Ok(None),
            Value::NullString => Sig::STRING,
            Value::Object(h) => match self.inspect(*h).map_err(|_| ManagedError::Stale)? {
                Object::Array(a) if a.dimensions().len() == 1 => Sig::SzArray(Box::new(
                    binding.signature(&self.session.managed, a.element_type())?,
                )),
                Object::Managed(m) if let Payload::Instance(o) = &m.0 => {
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
                _ => return Err(ManagedError::Unsupported("object argument".into())),
            },
            _ => Sig::Primitive(primitive(value)?),
        }))
    }

    pub(super) fn select_method(
        &self,
        target: &Target,
        name: &str,
        explicit: &[Sig],
        args: &[Value],
        casts: &[Option<&str>],
        binding: &mut Binding,
    ) -> Result<(Entry<Method>, Instantiation)> {
        let actual = args
            .iter()
            .map(|v| self.actual(v, binding))
            .collect::<Result<Vec<_>>>()?;
        let constraints_by_slot = casts
            .iter()
            .map(|name| match name {
                Some(s) => match binding.signature(&self.session.managed, s) {
                    Ok(ty) => Ok(Some(ty)),
                    Err(ManagedError::UnknownType(_)) => Ok(None),
                    Err(error) => Err(error),
                },
                None => Ok(None),
            })
            .collect::<Result<Vec<_>>>()?;
        let mut constrained = false;
        let mut choices = Vec::new();
        for m in target.methods(name) {
            let method = m.get();
            let sig = &method.signature;
            // A signature can claim an arbitrary arity. Allocate inference
            // slots only for GenericParam rows actually present on the method.
            let count = method.generic_params.len();
            if sig.generic_param_count as usize != count || sig.params.len() != actual.len() {
                continue;
            }
            let types = if count == explicit.len() {
                explicit.to_vec()
            } else if explicit.is_empty() {
                let mut inferred = vec![None; count];
                if !sig.params.iter().zip(&actual).all(|(p, a)| {
                    a.as_ref()
                        .is_none_or(|a| infer(p, a, &mut inferred).is_some())
                }) {
                    continue;
                }
                let Some(inferred) = inferred.into_iter().collect::<Option<Vec<_>>>() else {
                    continue;
                };
                inferred
            } else {
                continue;
            };
            let inst = Instantiation::new(target.types.clone(), types);
            if !constraints(&method.generic_params, &inst.method_args, &inst) {
                continue;
            }
            if let Some(ranks) = sig
                .params
                .iter()
                .zip(&actual)
                .map(|(p, a)| {
                    let ty = inst.resolve(p);
                    let rank = rank(a.as_ref(), &ty);
                    (rank != 0).then_some((rank, ty))
                })
                .collect::<Option<Vec<_>>>()
            {
                let exact = constraints_by_slot
                    .iter()
                    .zip(&ranks)
                    .all(|(c, (_, ty))| c.as_ref().is_none_or(|t| same_signature(t, ty)));
                if constrained && !exact {
                    continue;
                }
                if exact && !constrained {
                    choices.clear();
                    constrained = true
                }
                choices.push((ranks, count, m.clone(), inst));
            }
        }
        let mut best = choices.iter().filter(|(ranks, n, ..)| {
            !choices
                .iter()
                .any(|(r, m, ..)| prefer(r, ranks).is_gt() || (r == ranks && m < n))
        });
        let Some((_, _, method, inst)) = best.next() else {
            return Err(ManagedError::NoOverload(name.into()));
        };
        if best.next().is_some() {
            return Err(ManagedError::Ambiguous(name.into()));
        }
        Ok((method.clone(), inst.clone()))
    }

    pub(super) fn import(&mut self, value: &Value, ty: &Sig) -> Result<Vm> {
        if matches!(value, Value::NullString)
            || matches!(value, Value::Null | Value::AutomationNull)
                && !matches!(ty,Sig::Primitive(p) if *p!=P::Object)
        {
            return Ok(Vm::Null);
        }
        if matches!(ty, &Sig::STRING | &Sig::OBJECT) {
            match value {
                Value::String(s) => return Ok(Vm::Str(s.as_ref().into())),
                Value::Utf16(s) => return Ok(Vm::Str(hao_vm::VmString::from_units(s.clone()))),
                _ => {}
            }
        }
        let number = match value {
            Value::Null | Value::AutomationNull => 0,
            Value::Utf16(s) if *ty == Sig::Primitive(P::Char) && s.len() == 1 => {
                return Ok(Vm::I32(i32::from(s[0])));
            }
            Value::Boolean(_) | Value::Double(_) | Value::Single(_)
                if *ty == Sig::Primitive(P::Char) =>
            {
                return Err(ManagedError::Conversion("Char".into()));
            }
            Value::String(s) if *ty == Sig::BOOL => return Ok(Vm::I32(i32::from(!s.is_empty()))),
            Value::String(s) if *ty == Sig::Primitive(P::Char) => {
                let mut chars = s.encode_utf16();
                let c = chars.next().ok_or_else(|| unsupported(ty))?;
                if chars.next().is_some() {
                    return Err(unsupported(ty));
                }
                return Ok(Vm::I32(i32::from(c)));
            }
            Value::String(s) => {
                let s = s.trim();
                if s.is_empty() {
                    0
                } else if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
                    i128::from_str_radix(hex, 16).map_err(|_| unsupported(ty))?
                } else if let Ok(n) = s.parse::<i128>() {
                    n
                } else {
                    return self
                        .import(&Value::Double(s.parse().map_err(|_| unsupported(ty))?), ty);
                }
            }
            Value::Object(h) => match self.inspect(*h).map_err(|_| ManagedError::Stale)? {
                Object::Managed(m) if let Payload::Instance(o) = &m.0 => {
                    return Ok(Vm::Object(o.clone()));
                }
                Object::Array(a) => {
                    let elem = self
                        .session
                        .managed
                        .binding()
                        .signature(&self.session.managed, a.element_type())?;
                    let array = self.session.managed.arrays.entry(*h).or_insert_with(|| {
                        Rc::new(std::cell::RefCell::new(hao_vm::value::ArrayData::new(
                            Some(elem),
                            vec![],
                        )))
                    });
                    let v = Vm::Array(array.clone());
                    self.session.managed.heap.register(&v);
                    self.session
                        .managed
                        .objects
                        .insert(Rc::as_ptr(array).cast(), *h);
                    return Ok(v);
                }
                _ => return Err(unsupported(ty)),
            },
            Value::Boolean(v) => i128::from(*v),
            Value::Byte(v) => i128::from(*v),
            Value::SByte(v) => i128::from(*v),
            Value::Char(v) | Value::UInt16(v) => i128::from(*v),
            Value::Int16(v) => i128::from(*v),
            Value::Int32(v) => i128::from(*v),
            Value::UInt32(v) => i128::from(*v),
            Value::Int64(v) => i128::from(*v),
            Value::UInt64(v) => i128::from(*v),
            Value::Single(n) => f64::from(*n).round_ties_even() as i128,
            Value::Double(n) => n.round_ties_even() as i128,
            _ => return Err(unsupported(ty)),
        };
        let boxed = *ty == Sig::OBJECT;
        let p = if boxed {
            primitive(value)?
        } else if let Sig::Primitive(p) = ty {
            *p
        } else {
            return Err(unsupported(ty));
        };
        if !matches!(p, P::R4 | P::R8 | P::Boolean | P::String)
            && (matches!(value,Value::Single(n) if !n.is_finite())
                || matches!(value,Value::Double(n) if !n.is_finite()))
        {
            return Err(unsupported(ty));
        }
        let raw = match p {
            P::String => {
                let text = match value {
                    Value::Null | Value::AutomationNull => String::new(),
                    Value::Single(n) => crate::powershell_single(*n),
                    Value::Double(n) => crate::powershell_double(*n),
                    Value::Boolean(b) => if *b { "True" } else { "False" }.into(),
                    Value::Char(c) => return Ok(Vm::Str(hao_vm::VmString::from_units(vec![*c]))),
                    _ => number.to_string(),
                };
                Vm::Str(text.as_str().into())
            }
            P::Boolean => Vm::I32(i32::from(match value {
                Value::Double(n) => *n != 0.,
                Value::Single(n) => *n != 0.,
                _ => number != 0,
            })),
            P::I8 => Vm::I64(i64::try_from(number).map_err(|_| unsupported(ty))?),
            P::U8 => Vm::I64(u64::try_from(number).map_err(|_| unsupported(ty))? as i64),
            P::R4 | P::R8 => {
                let n = match value {
                    Value::Single(n) => f64::from(*n),
                    Value::Double(n) => *n,
                    _ => number as f64,
                };
                if p == P::R4 {
                    Vm::F64(n as f32 as f64, FloatWidth::R4)
                } else {
                    Vm::F64(n, FloatWidth::R8)
                }
            }
            P::I4 => Vm::I32(i32::try_from(number).map_err(|_| unsupported(ty))?),
            P::U4 => Vm::I32(u32::try_from(number).map_err(|_| unsupported(ty))? as i32),
            P::I2 => Vm::I32(i16::try_from(number).map_err(|_| unsupported(ty))?.into()),
            P::U2 | P::Char => Vm::I32(u16::try_from(number).map_err(|_| unsupported(ty))?.into()),
            P::I1 => Vm::I32(i8::try_from(number).map_err(|_| unsupported(ty))?.into()),
            P::U1 => Vm::I32(u8::try_from(number).map_err(|_| unsupported(ty))?.into()),
            _ => return Err(unsupported(ty)),
        };
        Ok(if boxed {
            Vm::Boxed(Rc::new(Boxed {
                ty: BoxedType::Primitive(p),
                value: raw,
            }))
        } else {
            raw
        })
    }

    pub(super) fn export_object(&mut self, obj: hao_vm::value::Object) -> Value {
        let id = Rc::as_ptr(&obj).cast();
        self.session.managed.heap.register(&Vm::Object(obj.clone()));
        if let Some(&h) = self.session.managed.objects.get(&id) {
            return Value::Object(h);
        }
        let h = self.allocate(Object::Managed(Box::new(ManagedObject(Payload::Instance(
            obj,
        )))));
        self.session.managed.objects.insert(id, h);
        Value::Object(h)
    }

    pub(super) fn export(&mut self, v: &Vm, ty: &Sig, pending: &mut Exports) -> Result<Value> {
        Ok(match (v, ty) {
            (Vm::Null, _) => Value::Null,
            (Vm::Str(s), _) => Value::from_utf16(s.units()),
            (Vm::I32(n), Sig::Primitive(p)) => match p {
                P::Boolean => Value::Boolean(*n != 0),
                P::Char => Value::Char(*n as u16),
                P::I1 => Value::SByte(*n as i8),
                P::U1 => Value::Byte(*n as u8),
                P::I2 => Value::Int16(*n as i16),
                P::U2 => Value::UInt16(*n as u16),
                P::I4 => Value::Int32(*n),
                P::U4 => Value::UInt32(*n as u32),
                _ => return Err(unsupported(ty)),
            },
            (Vm::I64(n), Sig::Primitive(P::I8)) => Value::Int64(*n),
            (Vm::I64(n), Sig::Primitive(P::U8)) => Value::UInt64(*n as u64),
            (Vm::F64(n, _), Sig::Primitive(P::R4)) => Value::Single(*n as f32),
            (Vm::F64(n, _), Sig::Primitive(P::R8)) => Value::Double(*n),
            (Vm::Boxed(b), _) if let BoxedType::Primitive(p) = b.ty => {
                self.export(&b.value, &Sig::Primitive(p), pending)?
            }
            (Vm::Object(o), _) => self.export_object(o.clone()),
            (Vm::Array(a), _) => {
                let id = Rc::as_ptr(a).cast();
                if let Some(&h) = self
                    .session
                    .managed
                    .objects
                    .get(&id)
                    .or_else(|| pending.handles.get(&id))
                {
                    return Ok(Value::Object(h));
                }
                // An object[] signature may actually return a covariant string[].
                // Preserve the concrete array's element checks on both sides.
                let elem = if let Some(elem) = a.borrow().elem.clone() {
                    elem
                } else if let Sig::SzArray(e) = ty {
                    let elem = e.as_ref().clone();
                    a.borrow_mut().elem = Some(elem.clone());
                    elem
                } else {
                    return Err(unsupported(ty));
                };
                let name = match &elem {
                    Sig::Primitive(p) => p.clr_name(),
                    _ => None,
                }
                .ok_or_else(|| unsupported(ty))?;
                let len = a.borrow().items.len();
                let default = Value::default_for(name).ok_or_else(|| unsupported(ty))?;
                let h = self
                    .typed_array(name, vec![len], vec![default; len])
                    .map_err(|_| unsupported(ty))?;
                self.session.managed.heap.register(v);
                pending.handles.insert(id, h);
                pending.arrays.insert(h, a.clone());
                Value::Object(h)
            }
            _ => return Err(unsupported(ty)),
        })
    }

    // Mirror once per array identity, including aliased and cyclic Object[].

    pub(super) fn refresh_arrays(&mut self, args: &[Vm]) -> Result<Vec<Handle>> {
        let rt = &self.session.managed;
        if rt.arrays.is_empty() {
            return Ok(vec![]);
        }
        let roots = args.iter().chain(rt.statics.iter().map(|(_, _, v)| v));
        let mut work = heap::reachable(roots)
            .into_iter()
            .filter_map(|id| rt.objects.get(&id).copied())
            .filter(|h| rt.arrays.contains_key(h))
            .collect::<Vec<_>>();
        let mut seen = HashSet::new();
        let mut pending = Vec::new();
        while let Some(h) = work.pop() {
            if !seen.insert(h) {
                continue;
            }
            let a = self.session.managed.arrays[&h].clone();
            let elem = a.borrow().elem.clone().ok_or(ManagedError::Stale)?;
            let Ok(Object::Array(items)) = self.inspect(h) else {
                return Err(ManagedError::Stale);
            };
            let items = items.to_vec();
            let mut values = Vec::with_capacity(items.len());
            for item in items {
                let v = self.import(&item, &elem)?;
                if let Value::Object(h) = item
                    && matches!(v, Vm::Array(_))
                {
                    work.push(h)
                }
                values.push(v);
            }
            pending.push((a, values));
        }
        // Commit after every element converts. No partial updates on failure.
        for (a, values) in pending {
            a.borrow_mut().items = values
        }
        Ok(seen.into_iter().collect())
    }
    pub(super) fn sync_arrays(
        &mut self,
        mut work: Vec<Handle>,
        mut pending: Exports,
    ) -> Result<()> {
        let mut updates = Vec::new();
        let mut seen = HashSet::new();
        while let Some(h) = work.pop() {
            if !seen.insert(h) {
                continue;
            }
            let Some(a) = self
                .session
                .managed
                .arrays
                .get(&h)
                .or_else(|| pending.arrays.get(&h))
                .cloned()
            else {
                continue;
            };
            let data = a.borrow();
            let ty = data.elem.as_ref().ok_or(ManagedError::Stale)?;
            let Ok(Object::Array(mirror)) = self.inspect(h) else {
                return Err(ManagedError::Stale);
            };
            if mirror.len() != data.items.len() || mirror.sequence().is_some() {
                return Err(unsupported(ty));
            }
            let element = mirror.element_type().to_owned();
            let mut items = Vec::with_capacity(data.items.len());
            for v in &data.items {
                let item = self.export(v, ty, &mut pending)?;
                self.validate_element(&element, &item)
                    .map_err(|_| unsupported(ty))?;
                if let Value::Object(child) = item
                    && matches!(v, Vm::Array(_))
                {
                    work.push(child)
                }
                items.push(item);
            }
            updates.push((h, items));
        }
        // No calls can invalidate the checked handles or change their lengths
        // between staging and this commit.
        for (h, items) in updates {
            let Object::Array(a) = &mut self.slot_mut(h).expect("validated array").object else {
                unreachable!()
            };
            a.items = items.into_boxed_slice();
        }
        self.session.managed.objects.extend(pending.handles);
        self.session.managed.arrays.extend(pending.arrays);
        Ok(())
    }
}

fn primitive_interface(actual: &Sig, required: &Sig) -> bool {
    let Some(ty) = scalar(Some(actual)) else {
        return false;
    };
    let (interface, args) = match required {
        Sig::GenericInst { generic, args } => (generic.as_ref(), args.as_slice()),
        t => (t, &[][..]),
    };
    let Some(TypeDefOrRef::TypeRef(reference)) = interface.type_def_or_ref() else {
        return false;
    };
    let reference = reference.get();
    if !reference
        .assembly()
        .is_some_and(|a| a.get().is_base_class_library())
    {
        return false;
    }
    let Some(args) = args
        .iter()
        .map(|t| scalar(Some(t)))
        .collect::<Option<Vec<_>>>()
    else {
        return false;
    };
    crate::conversion::implements(ty, &reference.full_name(), &args)
}

pub(super) fn constraints(
    params: &[Entry<hao::dotnet::entries::GenericParam>],
    types: &[Sig],
    inst: &Instantiation,
) -> bool {
    use hao::dotnet::flags::GenericParamFlags as Flags;
    use hao::dotnet::flags::TypeAttributes;
    params.iter().all(|param| {
        let p = param.get();
        let Some(ty) = types.get(usize::from(p.number)) else {
            return false;
        };
        let base = match ty {
            Sig::GenericInst { generic, .. } => generic.as_ref(),
            ty => ty,
        };
        let reference = matches!(
            base,
            Sig::Primitive(P::String | P::Object) | Sig::SzArray(_) | Sig::Class(_)
        );
        if p.flags.contains(Flags::ReferenceTypeConstraint) && !reference
            || p.flags.contains(Flags::NotNullableValueTypeConstraint) && reference
        {
            return false;
        }
        if reference && p.flags.contains(Flags::DefaultConstructorConstraint) && *ty != Sig::OBJECT
        {
            let Some(def) = base
                .type_def_or_ref()
                .and_then(TypeDefOrRef::resolve_definition)
            else {
                return false;
            };
            let t = def.get();
            if t.flags.contains(TypeAttributes::Abstract)
                || !t.methods.iter().any(|m| {
                    let m = m.get();
                    m.is_public() && m.name == ".ctor" && m.signature.params.is_empty()
                })
            {
                return false;
            }
        }
        p.constraints.iter().all(|c| {
            if c.constraint.full_name() == "System.ValueType" {
                return !reference;
            }
            let required = inst.resolve(&Sig::of_type(&c.constraint));
            assignable(ty, &required) || primitive_interface(ty, &required)
        })
    })
}

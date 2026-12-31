use super::*;
use pwsh_runtime::enums::EnumKind;

const SINGLE: &str = "Only single dimensional arrays are supported for the requested action.";
const CAST: &str = "At least one element in the source array could not be cast down to the destination array type.";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    Array,
    List,
    StringCollection,
    Dictionary,
    OrderedView,
}

impl Call<'_> {
    pub(super) fn values(&self, frame: &mut Frame<'_>, h: Handle) -> Result<Vec<Value>, Error> {
        match frame.inspect(h).map_err(|e| self.runtime(e))? {
            Object::Array(a) => Ok(a.to_vec()),
            Object::StringCollection(items) => Ok(items.iter().cloned().map(Value::from).collect()),
            Object::View(v) if v.kind != ViewKind::Entries => Ok(enumerate_view(frame, *v)),
            Object::View(_) | Object::List(_) => {
                self.check_boxes(frame, h)?;
                frame.list_boxes(h).map_err(|e| self.runtime(e))
            }
            Object::Dictionary(map) => {
                // Snapshot the table before allocating the destination's
                // independent DictionaryEntry boxes in the same frame.
                let bytes = pwsh_runtime::Session::slot_bytes() + size_of::<(Value, Value)>();
                crate::limits::heap(
                    frame,
                    bytes.saturating_mul(map.lookup_entries().len()),
                    self.span,
                )?;
                let pairs = map.lookup_entries().cloned().collect::<Vec<_>>();
                pairs
                    .into_iter()
                    .map(|(k, v)| {
                        frame
                            .entry(k, v)
                            .map(Value::Object)
                            .map_err(|e| self.runtime(e))
                    })
                    .collect()
            }
            _ => Err(self.invalid_interface(frame, &Value::Object(h), "c", "ICollection")),
        }
    }

    pub(super) fn copy(&self, frame: &mut Frame<'_>) -> Result<Output, Error> {
        let mut element = "Object".to_owned();
        let mut source_type = None;
        let mut rank = 1;
        let src = match frame.inspect(self.h).map_err(|e| self.runtime(e))? {
            Object::Array(a) => {
                element = a.element_type().to_owned();
                source_type = Some(a.element_type_ref());
                rank = a.dimensions().len();
                Source::Array
            }
            Object::StringCollection(_) => Source::StringCollection,
            Object::View(v) if v.kind == ViewKind::Entries => Source::List,
            Object::View(v) if matches!(frame.inspect(v.dictionary),Ok(Object::Dictionary(d)) if d.order()==Order::Ordered) => {
                Source::OrderedView
            }
            Object::Dictionary(_) | Object::View(_) => Source::Dictionary,
            Object::List(_) => Source::List,
            _ => return Err(Error::Unsupported(self.span)),
        };
        let values = self.values(frame, self.h)?;
        let mut range = 0..values.len();
        let dictionary = matches!(src, Source::Dictionary | Source::OrderedView);
        let param = if matches!(src, Source::Dictionary | Source::List) {
            "arrayIndex"
        } else {
            "index"
        };
        let (target, index) = match self.args {
            [dst] => (dst, 0),
            [dst, index] => {
                if src == Source::Array
                    && let Some(n) = data::integer(index)
                    && i64::try_from(n).is_ok()
                    && i32::try_from(n).is_err()
                {
                    return Err(self.bounds("index", "Arrays larger than 2GB are not supported."));
                }
                (dst, self.int(index, param)?)
            }
            [from, dst, index, count] => {
                let i = self.int(from, "index")?;
                let n = self.int(count, "count")?;
                if i < 0 {
                    return Err(self.bad_value("sourceIndex", i, "greater than or equal to '0'"));
                }
                if n < 0 {
                    return Err(self.bad_value("length", n, "a non-negative value"));
                }
                range = i as usize..i as usize + n as usize;
                if range.end > values.len() {
                    return Err(self.fail("ArgumentException", OFFSET));
                }
                (dst, self.int(index, "arrayIndex")?)
            }
            _ => return Err(Error::Unsupported(self.span)),
        };
        if *target == Value::Null {
            return Err(self.null(if dictionary {
                "array"
            } else {
                "destinationArray"
            }));
        }
        // Public Collection<string>.CopyTo binds to string[]. An object[]
        // argument is converted to a temporary array before any writes.
        let target_type = if src == Source::StringCollection {
            "String[]"
        } else {
            "Array"
        };
        let destination=data::convert(frame,target_type,target.clone(),self.span)
            .map_err(|e|{
                if let Error::Invocation{message,..}=e {
                    let actual=type_name(frame,target,self.span).unwrap_or_default();
                    return Error::Invocation{
                        id:"MethodArgumentConversionInvalidCastArgument",span:self.span,
                        message:format!(r#"Cannot convert argument "array", with value: "{actual}", for "CopyTo" to type "System.{target_type}": "{message}""#)
                    }
                }
                e
            })?;
        let Value::Object(dest) = destination else {
            return Err(Error::Unsupported(self.span));
        };
        let Ok(Object::Array(a)) = frame.inspect(dest) else {
            return Err(Error::Unsupported(self.span));
        };
        let (ty, len, dims) = (a.element_type().to_owned(), a.len(), a.dimensions().len());
        if dims != 1 {
            let msg = match src {
                Source::OrderedView => "Array was not a one-dimensional array.".into(),
                Source::Array => SINGLE.to_owned(),
                _ => format!("{SINGLE} (Parameter 'array')"),
            };
            return Err((self.exception)("ArgumentException", msg));
        }
        if rank != 1 {
            return Err(self.fail(
                "RankException",
                "The specified arrays must have the same number of dimensions.",
            ));
        }
        if index < 0 {
            if dictionary {
                return Err(self.bad_value(param, index, "a non-negative value"));
            }
            return Err(self.bad_value("destinationIndex", index, "greater than or equal to '0'"));
        }
        let offset = index as usize;
        if offset + range.len() > len && src != Source::OrderedView {
            let detail = if dictionary {
                "Destination array is not long enough to copy all the items in the collection. Check array index and length."
            } else {
                "Destination array was not long enough. Check the destination index, length, and the array's lower bounds. (Parameter 'destinationArray')"
            };
            return Err(self.fail("ArgumentException", detail));
        }
        let signature = a.element_signature().map(|s| s.signature().clone());
        // Array.Copy uses the underlying primitive for enum-to-primitive
        // and enum-to-enum copies. Boxing into object or an interface must
        // still preserve the enum type.
        let from_enum = EnumKind::resolve(&element);
        let to_enum = EnumKind::resolve(&ty);
        let from = if from_enum.is_some() {
            "Int32"
        } else {
            &element
        };
        let to = if to_enum.is_some() { "Int32" } else { &ty };
        let widen = super::super::invoke::can_widen(from, to);
        let reinterpret_bits = signed_pair(from, to);
        let primitive_copy = widen || reinterpret_bits || (from == to && from_enum != to_enum);

        if let Some(source) = source_type
            && !primitive_copy
            && !reflection::copy_compatible(source, a.element_type_ref())
        {
            return Err(self.fail(
                "ArrayTypeMismatchException",
                "Source array type cannot be assigned to destination array type.",
            ));
        }
        // Snapshotting before writes also preserves overlapping CopyTo semantics.
        for (i, v) in values
            .into_iter()
            .skip(range.start)
            .take(range.len())
            .enumerate()
        {
            if i + offset >= len {
                return Err(self.fail(
                    "IndexOutOfRangeException",
                    "Index was outside the bounds of the array.",
                ));
            }
            let value = if dictionary {
                if v == Value::Null {
                    Value::default_for(&ty).ok_or(Error::Unsupported(self.span))?
                } else if v
                    .scalar_type()
                    .is_some_and(|from| super::super::invoke::can_widen(from, &ty))
                {
                    data::convert(frame, &ty, v, self.span)?
                } else {
                    v
                }
            } else if primitive_copy {
                let v = match v {
                    Value::Enum(n) => Value::Int32(n.bits()),
                    v => v,
                };
                let v = if widen {
                    data::convert(frame, to, v, self.span)?
                } else if reinterpret_bits {
                    reinterpret(v)
                } else {
                    v
                };
                match (to_enum, v) {
                    (Some(kind), Value::Int32(bits)) => Value::Enum(kind.from_storage(bits)),
                    (_, v) => v,
                }
            } else {
                v
            };
            if frame.replace(dest, i + offset, value.clone()).is_err() {
                if dictionary {
                    return Err(self.fail(
                        "InvalidCastException",
                        "Object cannot be stored in an array of this type.",
                    ));
                }
                return Err(self.cast_error(frame, &value, &ty, signature.as_ref()));
            }
        }
        Ok(None)
    }

    fn cast_error(
        &self,
        frame: &Frame<'_>,
        v: &Value,
        ty: &str,
        signature: Option<&pwsh_runtime::TypeSignature>,
    ) -> Error {
        if signature.is_none() && ty != "String" && !ty.ends_with(']') {
            return self.fail("InvalidCastException", CAST);
        }
        // CLR diagnostics use Type.ToString(), not the assembly-qualified
        // FullName. Check the graph's display cost before rendering it.
        let render = |sig: &pwsh_runtime::TypeSignature| {
            crate::limits::materialized_string(frame, sig.units(), self.span)
                .map(|()| sig.to_string())
        };
        let target = match signature.map(render).transpose() {
            Ok(Some(name)) => name,
            Ok(None) => format!("System.{ty}"),
            Err(e) => return e,
        };
        let actual = match runtime_type(frame, v, self.span).and_then(|actual| match actual {
            pwsh_runtime::TypeRef::Signature(sig) => render(&sig),
            pwsh_runtime::TypeRef::Named(name) => Ok(name.to_string()),
        }) {
            Ok(name) => name,
            Err(e) => return e,
        };
        (self.exception)(
            "InvalidCastException",
            format!("Unable to cast object of type '{actual}' to type '{target}'."),
        )
    }

    pub(super) fn to_array(
        &self,
        frame: &mut Frame<'_>,
        items: Vec<Value>,
    ) -> Result<Output, Error> {
        let converted = match self.args {
            [arg @ (Value::Type(_) | Value::String(_))] => {
                reflection::array_element(arg, self.span)
            }
            _ => None,
        };
        let args = converted.as_ref().map_or(self.args, std::slice::from_ref);
        let name;
        let ty = match args {
            [] => "Object",
            [Value::Null] => return Err(self.null("type")),
            [Value::TypeSignature(element)] => {
                if element.open() {
                    return Err(self.fail(
                        "NotSupportedException",
                        "Cannot create arrays of open type.",
                    ));
                }
                if !element.can_be_array_element() {
                    return Err(self.fail("NotSupportedException", "Type is not supported."));
                }
                if element.modifiers().last() == Some(pwsh_runtime::TypeModifier::Pointer)
                    || (element.definition().is_none() && element.modifiers().is_empty())
                {
                    return Err(self.fail(
                        "ArrayTypeMismatchException",
                        "Source array type cannot be assigned to destination array type.",
                    ));
                }
                check_signature_array(frame, element, items.len(), self.span)?;
                let kind = pwsh_runtime::SignatureElement::new(
                    element.clone(),
                    |frame, value, element| {
                        runtime_type(frame, value, Span::default()).is_ok_and(|actual| {
                            reflection::type_assignable(
                                actual,
                                pwsh_runtime::TypeRef::Signature(element.clone()),
                            )
                        })
                    },
                )
                .map_err(|e| self.runtime(e))?;
                let h = frame
                    .signature_array(kind, items)
                    .map_err(|e| self.runtime(e))?;
                return Ok(Some(Value::Object(h)));
            }
            [Value::Type(name)] => name.strip_prefix("System.").unwrap_or(name),
            [arg] => {
                let text = data::scalar_string(arg)
                    .or_else(|| type_name(frame, arg, self.span).ok())
                    .unwrap_or_default();
                name=data::type_name(&text).ok_or_else(|| Error::Invocation {
                    span:self.span,
                    id:"MethodArgumentConversionInvalidCastArgument",
                    message:format!(r#"Cannot convert argument "type", with value: "{text}", for "ToArray" to type "System.Type": "Cannot convert the "{text}" value of type "System.String" to type "System.Type".""#)
                })?;
                &name
            }
            _ => return Err(Error::Unsupported(self.span)),
        };
        if ty != "Object" {
            for v in &items {
                if frame.validate_element(ty, v).is_ok() {
                    continue;
                }
                return Err(self.cast_error(frame, v, ty, None));
            }
        }
        crate::limits::typed_array(frame, ty, 1, items.len(), self.span)?;
        let h = frame
            .typed_array(ty, vec![items.len()], items)
            .map_err(|e| self.runtime(e))?;
        Ok(Some(Value::Object(h)))
    }
}

fn signed_pair(a: &str, b: &str) -> bool {
    matches!(
        (a, b),
        ("Byte", "SByte")
            | ("SByte", "Byte")
            | ("Int16", "UInt16")
            | ("UInt16", "Int16")
            | ("Int32", "UInt32")
            | ("UInt32", "Int32")
            | ("Int64", "UInt64")
            | ("UInt64", "Int64")
    )
}

fn reinterpret(v: Value) -> Value {
    match v {
        Value::Byte(n) => Value::SByte(n as i8),
        Value::SByte(n) => Value::Byte(n as u8),
        Value::Int16(n) => Value::UInt16(n as u16),
        Value::UInt16(n) => Value::Int16(n as i16),
        Value::Int32(n) => Value::UInt32(n as u32),
        Value::UInt32(n) => Value::Int32(n as i32),
        Value::Int64(n) => Value::UInt64(n as u64),
        Value::UInt64(n) => Value::Int64(n as i64),
        _ => unreachable!(),
    }
}

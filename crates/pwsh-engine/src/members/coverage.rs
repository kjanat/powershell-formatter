//! Exercise every advertised overload shape through both invocation paths.
//! This is a dispatch guard. The integration tests independently assert exact
//! output, mutations and exception IDs, including unbindable CLR interfaces.
use super::*;
use pwsh_runtime::Session;

fn samples(frame: &mut Frame<'_>) -> Vec<Value> {
    let d = frame.dictionary(Order::Unordered);
    let o = frame.dictionary(Order::Ordered);
    for h in [d, o] {
        frame.set(h, "key", Value::Int32(1)).unwrap()
    }
    let mut values = vec![
        Value::Byte(1),
        Value::SByte(1),
        Value::Int16(1),
        Value::UInt16(1),
        Value::Int32(1),
        Value::UInt32(1),
        Value::Int64(1),
        Value::UInt64(1),
        Value::Single(1.),
        Value::Double(1.),
        Value::Decimal(pwsh_runtime::Decimal::new([1, 0, 0], false, 0).unwrap()),
        Value::Char(65),
        Value::Boolean(true),
        Value::from(pwsh_runtime::enums::PSMemberTypes::METHOD),
        string("123"),
        Value::Type("System.Int32".into()),
        Value::Object(d),
        Value::Object(o),
        Value::Object(frame.view(d, ViewKind::Keys).unwrap()),
        Value::Object(frame.view(o, ViewKind::Values).unwrap()),
        Value::Object(frame.view(o, ViewKind::Entries).unwrap()),
        Value::Object(frame.string_collection(vec!["abc".into()])),
        Value::Object(frame.array(vec![Value::Int32(1)]).unwrap()),
        Value::Object(frame.entry(string("x"), Value::Int32(1)).unwrap()),
    ];
    for key in ["TOUPPER", "CHARS"] {
        values.push(Value::Object(
            frame
                .bind(resolve(frame, &string("abc"), key).unwrap())
                .unwrap(),
        ))
    }
    let info = frame.serialization_info("System.Int32".into());
    frame
        .add_field(
            info,
            pwsh_runtime::SerializationField {
                name: "1".into(),
                value: Value::Int32(1),
                declared: "System.Int32".into(),
            },
        )
        .unwrap();
    values.extend([
        Value::Object(frame.reference(Value::Int32(0)).unwrap()),
        Value::Object(info),
        Value::from(pwsh_runtime::enums::TypeCode::Int32),
        Value::DateTime(
            pwsh_runtime::DateTime::new(0, pwsh_runtime::DateTimeKind::Unspecified).unwrap(),
        ),
        Value::Rune('x'),
        Value::Culture("en-US".into()),
        Value::from(pwsh_runtime::enums::StringComparison::Ordinal),
        Value::from(pwsh_runtime::enums::StringSplitOptions::NONE),
        Value::from(pwsh_runtime::enums::NormalizationForm::FormC),
        Value::Comparer(pwsh_runtime::enums::StringComparison::Ordinal.into()),
        Value::StreamingContext(pwsh_runtime::enums::StreamingContextStates::CROSS_PROCESS),
        Value::Object(frame.formatter_converter()),
        Value::NullString,
    ]);
    let list = frame.list(vec![string("x")]).unwrap();
    for (receiver, name) in [
        (string("hi"), "GetEnumerator"),
        (string("hi"), "EnumerateRunes"),
        (
            Value::Object(frame.array(vec![Value::Int32(1)]).unwrap()),
            "GetEnumerator",
        ),
        (Value::Object(d), "GetEnumerator"),
        (Value::Object(o), "GetEnumerator"),
        (Value::Object(list), "GetEnumerator"),
        (
            Value::Object(frame.list_range(list, 0, 1).unwrap()),
            "GetEnumerator",
        ),
        (
            Value::Object(frame.string_collection(vec!["abc".into()])),
            "GetEnumerator",
        ),
    ] {
        let span = Span::new(0, 0);
        let cursor = invoke(frame, receiver, name, &[], span).unwrap().unwrap();
        assert_eq!(
            invoke(frame, cursor.clone(), "MoveNext", &[], span).unwrap(),
            Some(Value::Boolean(true))
        );
        values.push(cursor);
    }
    let cursor = frame.field_cursor(info).unwrap();
    assert!(frame.advance_field(cursor, false).unwrap());
    values.push(Value::Object(cursor));
    values.push(Value::Object(frame.current_field(cursor).unwrap()));
    values
}

fn argument(frame: &mut Frame<'_>, param: &str) -> Value {
    if param.starts_with("[ref]") {
        return Value::Object(frame.reference(Value::Int32(0)).unwrap());
    }
    let param = param.strip_prefix("Params ").unwrap_or(param);
    let ty = param.split(' ').next().unwrap();
    let array = |frame: &mut Frame<'_>, ty: &str, v: Value| {
        Value::Object(frame.typed_array(ty, vec![4], vec![v; 4]).unwrap())
    };
    match ty {
        "System.Object" => string("x"),
        "System.TypeCode" => Value::from(pwsh_runtime::enums::TypeCode::Int32),
        "int" => Value::Int32(0),
        "long" => Value::Int64(0),
        "short" => Value::Int16(0),
        "uint" => Value::UInt32(0),
        "ulong" => Value::UInt64(0),
        "ushort" => Value::UInt16(0),
        "byte" => Value::Byte(0),
        "sbyte" => Value::SByte(0),
        "datetime" => Value::DateTime(
            pwsh_runtime::DateTime::new(42, pwsh_runtime::DateTimeKind::Unspecified).unwrap(),
        ),
        "double" => Value::Double(1.),
        "float" => Value::Single(1.),
        "bool" => Value::Boolean(true),
        "decimal" => Value::Decimal(pwsh_runtime::Decimal::new([1, 0, 0], false, 0).unwrap()),
        "char" => Value::Char(49),
        "string" => string("1"),
        "type" => Value::Type("System.Int32".into()),
        "byte[]" | "System.Span[byte]" => array(frame, "Byte", Value::Byte(0)),
        "char[]" | "System.Span[char]" => array(frame, "Char", Value::Char(49)),
        "long[]" => array(frame, "Int64", Value::Int64(0)),
        "int[]" => array(frame, "Int32", Value::Int32(0)),
        "string[]" => array(frame, "String", string("1")),
        "System.Object[]" | "array" | "System.Collections.ICollection" => {
            array(frame, "Object", Value::Null)
        }
        "System.IFormatProvider" | "cultureinfo" => Value::Culture("en-US".into()),
        "System.Collections.IComparer" | "System.Collections.IEqualityComparer" => {
            Value::Comparer(pwsh_runtime::enums::StringComparison::Ordinal.into())
        }
        "System.Text.Rune" => Value::Rune('1'),
        "System.StringComparison" => Value::from(pwsh_runtime::enums::StringComparison::Ordinal),
        "System.StringSplitOptions" => Value::from(pwsh_runtime::enums::StringSplitOptions::NONE),
        "System.Text.NormalizationForm" => {
            Value::from(pwsh_runtime::enums::NormalizationForm::FormC)
        }
        "System.ReadOnlySpan[char]" => string("G"),
        "System.Enum" => Value::from(pwsh_runtime::enums::PSMemberTypes::METHOD),
        "System.Runtime.Serialization.SerializationInfo" => {
            Value::Object(frame.serialization_info("System.Int32".into()))
        }
        "System.Runtime.Serialization.StreamingContext" => {
            Value::StreamingContext(pwsh_runtime::enums::StreamingContextStates::CROSS_PROCESS)
        }
        _ => panic!("provide a typed argument for {param}"),
    }
}

#[test]
fn catalog_invocations_reach_native_handlers() {
    let mut session = Session::default();
    let mut frame = session.frame();
    let report = std::env::var_os("PWSH_REPORT_DIR").map(std::path::PathBuf::from);
    let mut probes = Vec::new();
    let mut remaining = catalog::SIGNATURE_COUNTS.to_vec();
    let mut failed = Vec::new();
    for (i, receiver) in samples(&mut frame).into_iter().enumerate() {
        let kind = receiver_type(&frame, &receiver).unwrap();
        let index = remaining
            .iter()
            .position(|(ty, _)| *ty == kind)
            .expect("duplicate or uncatalogued receiver");
        let (_, expected) = remaining.swap_remove(index);
        let mut visited = 0;
        for &key in catalog::NAMES {
            let Some(method) = catalog::lookup(kind, key) else {
                continue;
            };
            let name = method.operation.name();
            assert_eq!(key, name.to_ascii_uppercase());
            let getter = key.strip_prefix("GET_").map(Property::from_key);
            assert_eq!(Property::getter(method.operation), getter, "{key}");
            assert_ne!(getter, Some(Property::Other));
            if let Some(code) = method.operation.conversion_target() {
                use pwsh_runtime::enums::NativeEnum;
                let target = code.name().unwrap();
                assert_eq!(
                    Some(code),
                    Operation::conversion_to(target).and_then(Operation::conversion_target)
                );
                assert!(
                    name.strip_prefix("To").or_else(|| name.strip_prefix("Get")) == Some(target)
                );
            }
            assert_eq!(
                lookup_method(&frame, &receiver, &name.to_ascii_lowercase())
                    .unwrap()
                    .operation,
                method.operation
            );
            let overloads = method.signatures;
            for count in (0..=10).chain([usize::MAX]) {
                assert_eq!(
                    method.overloads.iter().any(|range| range.accepts(count)),
                    accepts_signature(overloads, count),
                    "{kind:?}.{name} with {count} arguments"
                );
            }
            for &sig in overloads {
                let (_, params) = sig.split_once('(').unwrap();
                let (params, _) = params.split_once(')').unwrap();
                for bound in [false, true] {
                    // Supply fresh mutable receivers for every call so one
                    // Clear or Insert cannot invalidate later probes.
                    let mut receiver = samples(&mut frame).swap_remove(i);
                    let (args, expected) = match kind {
                        Receiver::Type => reflection::coverage::probe(&mut frame, name, sig, bound),
                        Receiver::DateTime | Receiver::Culture => {
                            calendar::coverage::probe(&mut frame, &receiver, name, sig, bound)
                        }
                        _ => {
                            let mut args: Vec<_> = params
                                .split(", ")
                                .filter(|s| !s.is_empty())
                                .map(|param| argument(&mut frame, param))
                                .collect();
                            match (kind, name) {
                                (
                                    Receiver::String,
                                    "ToUpper" | "ToLower" | "ToUpperInvariant" | "ToLowerInvariant"
                                    | "ToUpperOrdinal" | "ToLowerOrdinal",
                                ) => receiver = string("aBc"),
                                (Receiver::Rune, "CompareTo") => args[0] = Value::Rune('a'),
                                (Receiver::Serialization, "AddValue") => args[0] = string("added"),
                                (Receiver::Serialization, "GetDateTime") => {
                                    let Value::Object(h) = receiver else {
                                        unreachable!()
                                    };
                                    args[0] = string("date");
                                    frame
                                        .add_field(
                                            h,
                                            pwsh_runtime::SerializationField {
                                                name: "date".into(),
                                                value: Value::DateTime(
                                                    pwsh_runtime::DateTime::new(
                                                        42,
                                                        pwsh_runtime::DateTimeKind::Unspecified,
                                                    )
                                                    .unwrap(),
                                                ),
                                                declared: "System.DateTime".into(),
                                            },
                                        )
                                        .unwrap();
                                }
                                (Receiver::Converter, _) if !args.is_empty() => {
                                    args[0] = match name {
                                        "ToDateTime" => string("2024-01-02"),
                                        "ToChar" => string("a"),
                                        _ => Value::Int32(1),
                                    }
                                }
                                (_, "HasFlag") => args[0] = receiver.clone(),
                                (Receiver::Array, "GetValue" | "SetValue") => {
                                    let first = usize::from(name == "SetValue");
                                    if params.contains("Params") {
                                        let ty = if params.contains("int[]") {
                                            "Int32"
                                        } else {
                                            "Int64"
                                        };
                                        args[first] = Value::Object(
                                            frame
                                                .typed_array(
                                                    ty,
                                                    vec![1],
                                                    vec![Value::default_for(ty).unwrap()],
                                                )
                                                .unwrap(),
                                        );
                                    } else {
                                        receiver = Value::Object(
                                            frame
                                                .typed_array(
                                                    "Object",
                                                    vec![1; args.len() - first],
                                                    vec![Value::Null],
                                                )
                                                .unwrap(),
                                        );
                                    }
                                }
                                (Receiver::Entries, "BinarySearch" | "SetRange") => {
                                    receiver =
                                        Value::Object(frame.list(vec![string("x"); 4]).unwrap())
                                }
                                (Receiver::String, "ToDateTime") => receiver = string("2024-01-02"),
                                (Receiver::String, "ToChar") => receiver = string("x"),
                                (Receiver::String, "ToBoolean") => receiver = string("true"),
                                // Strings bind the more specific string overload even
                                // when probing Equals(Object,Object) or GetHashCode(Object).
                                (Receiver::Comparer, "Equals" | "GetHashCode")
                                    if params.starts_with("System.Object") =>
                                {
                                    args.fill(Value::Int32(37));
                                }
                                (Receiver::String | Receiver::Rune, "Equals")
                                    if params.starts_with("System.Object") =>
                                {
                                    args[0] = Value::Int32(37);
                                }
                                (Receiver::Array, "CompareTo") => args[0] = receiver.clone(),
                                (_, "CompareTo") if params.starts_with("System.Object") => {
                                    args[0] = Value::Null
                                }
                                _ => {}
                            }
                            if name == "ToString" && matches!(args.first(), Some(Value::String(_)))
                            {
                                args[0] = string("G")
                            }
                            if name == "ToArray" && args.len() == 1 {
                                args[0] = Value::Type("System.Object".into())
                            }
                            if matches!(kind, Receiver::Property) && name == "Invoke" {
                                args = vec![Value::Int32(0)]
                            }
                            if matches!(kind, Receiver::Method) && name == "Invoke" {
                                args.clear()
                            }
                            if name == "set_Capacity" {
                                args[0] = Value::Int32(8)
                            }
                            if args == [Value::Null]
                                || name == "AddRange"
                                || name == "CopyTo"
                                    && args.len() == 1
                                    && matches!(kind, Receiver::Entries)
                            {
                                // Invoke's Object[] parameter would spread an Object[]
                                // into four positional arguments without this wrapper.
                                if bound {
                                    args = vec![Value::Object(frame.array(args).unwrap())]
                                }
                            }
                            let expected = expected_error(kind, name, args.len(), bound);
                            (args, expected)
                        }
                    };
                    let (target, method) = if bound {
                        let m = resolve(&frame, &receiver, key).unwrap();
                        (Value::Object(frame.bind(m).unwrap()), "Invoke")
                    } else {
                        (receiver.clone(), name)
                    };
                    let result = invoke(&mut frame, target, method, &args, Span::new(0, 0));

                    let actual = match &result {
                        Ok(output) => {
                            // PowerShell exposes IList signatures too, but dispatches a
                            // String argument to Collection<string>'s public overload.
                            let ty = match (kind, name) {
                                (Receiver::StringCollection, "Add") => "void",
                                (Receiver::StringCollection, "Remove") => "bool",
                                _ => sig.split_whitespace().next().unwrap(),
                            };
                            if !returns(&frame, ty, output.as_ref()) {
                                failed.push(format!(
                                    "{kind:?} {sig} via {method} returned {:?} {output:?}",
                                    output
                                        .as_ref()
                                        .map(|v| type_name(&frame, v, Span::default()))
                                ));
                            }
                            if matches!(kind, Receiver::String) {
                                let text = match name {
                                    "ToUpper" | "ToUpperInvariant" | "ToUpperOrdinal" => {
                                        Some("ABC")
                                    }
                                    "ToLower" | "ToLowerInvariant" | "ToLowerOrdinal" => {
                                        Some("abc")
                                    }
                                    _ => None,
                                };
                                if let Some(text) = text {
                                    assert_eq!(output, &Some(string(text)), "{sig} via {method}");
                                }
                            }
                            None
                        }
                        Err(Error::Invocation { id, .. }) => Some(*id),
                        Err(other) => panic!("{kind:?} {sig} via {method}: {other:?}"),
                    };
                    if report.is_some() {
                        probes.push(serde_json::json!({
                            "receiver": format!("{kind:?}"), "operation":name,
                            "signature":sig, "bound":bound, "error":actual,
                        }));
                    }
                    if actual != expected {
                        failed.push(format!(
                            "{kind:?} {sig} via {method} expected {expected:?}, got {result:?}"
                        ));
                    }
                }
                visited += 1;
            }
        }
        assert_eq!(visited, expected, "{kind:?} signature count");
    }
    assert!(remaining.is_empty(), "unprobed receivers: {remaining:?}");
    assert!(failed.is_empty(), "{}", failed.join("\n"));
    if let Some(dir) = report {
        std::fs::write(
            dir.join("members.json"),
            serde_json::to_vec(&probes).unwrap(),
        )
        .unwrap();
    }
}

// These methods are visible to reflection but either have no binding in
// PowerShell 7.7.1, require a writable receiver, or reject the typed operand.
// Every other probe must return normally. In particular a generic
// MethodCountCouldNotFindBest fallback cannot pass as overload coverage.
fn expected_error(kind: Receiver, name: &str, argc: usize, bound: bool) -> Option<&'static str> {
    use Receiver::*;
    let wrapped = |id| if bound { "DotNetMethodException" } else { id };
    Some(match (kind, name, argc) {
        (Array, "Equals", 2)
        | (Array, "GetHashCode", 1)
        | (Char, "ToString", 2)
        | (Char, "TryFormat", _) => "MethodCountCouldNotFindBest",
        (_, name, _) if name.starts_with("Write") => "MethodCountCouldNotFindBest",
        (Rune, "ToString", 2) | (Rune, "TryFormat", _) => "MethodCountCouldNotFindBest",
        (Rune, "TryEncodeToUtf8" | "TryEncodeToUtf16" | "EncodeToUtf8" | "EncodeToUtf16", _)
        | (Comparer, "Create", _)
            if bound =>
        {
            "MethodArgumentConversionInvalidCastArgument"
        }
        (
            Boolean | MemberType | Comparison | Options | Normalization | TypeCode,
            "TryFormat",
            _,
        ) if bound => "MethodArgumentConversionInvalidCastArgument",
        (_, "TryFormat", _) if bound => "MethodCountCouldNotFindBest",
        (_, name, _) if bound && name.starts_with("TryWrite") => {
            "MethodArgumentConversionInvalidCastArgument"
        }
        (String, "TryCopyTo" | "CopyTo", 1) if bound => {
            "MethodArgumentConversionInvalidCastArgument"
        }
        (String, "GetPinnableReference", _) | (Array, "Address", _) if !bound => {
            "System.InvalidOperationException"
        }
        (Method | Property, "set_Value", _) => wrapped("ExtendedTypeSystemException"),
        (Property, "InvokeSet", _) => "SetValueInvocationException",
        (Array | OrderedView, "Add" | "Insert" | "Remove" | "RemoveAt", _)
        | (OrderedView, "Clear" | "set_Item", _) => wrapped("NotSupportedException"),
        (Ordered, "OnDeserialization", _) => wrapped("SerializationException"),
        (Boolean | Decimal | Double | Single, "ToChar", _)
        | (Char, "ToBoolean" | "ToDecimal" | "ToDouble" | "ToSingle", _) => {
            wrapped("InvalidCastException")
        }
        (_, "ToDateTime", _) if !matches!(kind, String | Converter) => {
            wrapped("InvalidCastException")
        }
        _ => return None,
    })
}

// Keep the independent textual check here so regeneration cannot silently
// widen a range or drop a default argument. Production uses static metadata.
fn accepts_signature(overloads: &[&str], count: usize) -> bool {
    overloads.iter().any(|signature| {
        let Some((_, parameters)) = signature.split_once('(') else {
            return false;
        };
        let Some((parameters, _)) = parameters.split_once(')') else {
            return false;
        };
        let mut max = 0;
        for param in parameters.split(", ").filter(|s| !s.is_empty()) {
            if param.starts_with("Params ") {
                return count >= max;
            }
            if count == max && !param.contains(" = ") {
                return false;
            }
            max += 1;
        }
        count <= max
    })
}

fn returns(frame: &Frame<'_>, ty: &str, output: Option<&Value>) -> bool {
    let Some(value) = output else {
        return ty == "void";
    };
    if ty == "System.Object" || ty == "System.Object&," {
        return true;
    }
    if *value == Value::Null {
        return matches!(
            ty,
            "string"
                | "type"
                | "System.Reflection.TypeInfo"
                | "System.Reflection.MethodInfo"
                | "System.Reflection.PropertyInfo"
                | "System.Reflection.EventInfo"
                | "System.Reflection.FieldInfo"
                | "System.Reflection.ConstructorInfo"
                | "System.Reflection.MethodBase"
        );
    }
    let actual = type_name(frame, value, Span::new(0, 0)).unwrap();
    if actual == ty {
        return true;
    }
    if let Some(element) = ty
        .strip_prefix("System.Collections.Generic.IEnumerable[")
        .or_else(|| ty.strip_prefix("System.Collections.Generic.IList["))
        .and_then(|s| s.strip_suffix(']'))
    {
        let element = if element == "type" {
            "System.Type"
        } else {
            element
        };
        return matches!(value,Value::Object(h) if matches!(frame.inspect(*h), Ok(Object::Array(a)) if a.element_type()==element.strip_prefix("System.").unwrap_or(element)));
    }
    match ty {
        "System.Reflection.Assembly" => actual == "System.Reflection.RuntimeAssembly",
        "System.Reflection.Module" => actual == "System.Reflection.RuntimeModule",
        "System.Reflection.FieldInfo" => matches!(
            actual.as_str(),
            "System.Reflection.MdFieldInfo" | "System.Reflection.RtFieldInfo"
        ),
        "System.Reflection.MethodInfo" => actual == "System.Reflection.RuntimeMethodInfo",
        "System.Reflection.MemberInfo" => matches!(value,Value::Metadata(m) if m.owner.is_some()),
        "System.Globalization.Calendar" => {
            matches!(value,Value::CultureComponent(c) if c.type_name.ends_with("Calendar"))
        }
        "System.Collections.ArrayList" => {
            matches!(value,Value::Object(h) if matches!(frame.inspect(*h),Ok(Object::List(_))))
        }
        "int" => matches!(value, Value::Int32(_)),
        "short" => matches!(value, Value::Int16(_)),
        "long" => matches!(value, Value::Int64(_)),
        "uint" => matches!(value, Value::UInt32(_)),
        "ushort" => matches!(value, Value::UInt16(_)),
        "ulong" => matches!(value, Value::UInt64(_)),
        "bool" => matches!(value, Value::Boolean(_)),
        "float" => matches!(value, Value::Single(_)),
        "char" | "System.Char&," => matches!(value, Value::Char(_)),
        "string" => matches!(value, Value::Utf16(_) | Value::String(_)),
        "type" | "System.Reflection.TypeInfo" => {
            matches!(value, Value::Type(_) | Value::TypeSignature(_))
        }
        "System.Object[]" => {
            matches!(value, Value::Object(h) if matches!(frame.inspect(*h), Ok(Object::Array(a)) if a.assignable_to("Object[]")))
        }
        "array" => actual.ends_with(']'),
        "ordered" => actual == "System.Collections.Specialized.OrderedDictionary",
        "cultureinfo" => matches!(value, Value::Culture(_)),
        "System.Collections.ICollection" => {
            matches!(value,Value::Object(h) if matches!(frame.inspect(*h),Ok(Object::View(_)|Object::Array(_))))
        }
        "System.Collections.IEnumerator"
        | "System.Collections.IDictionaryEnumerator"
        | "System.Collections.Generic.IEnumerator[char]"
        | "System.Collections.Generic.IEnumerator[string]"
        | "System.Collections.Generic.IEnumerator[System.Text.Rune]" => {
            matches!(value,Value::Object(h) if matches!(frame.inspect(*h),Ok(Object::Enumerator(_))))
        }
        "System.Management.Automation.PSMemberInfo" => {
            matches!(value,Value::Object(h) if matches!(frame.inspect(*h),Ok(Object::Member(_))))
        }
        "System.Collections.ObjectModel.Collection[string]" => {
            matches!(value,Value::Object(h) if matches!(frame.inspect(*h),Ok(Object::StringCollection(_))))
        }
        _ => actual
            .strip_prefix("System.")
            .is_some_and(|s| s.eq_ignore_ascii_case(ty)),
    }
}

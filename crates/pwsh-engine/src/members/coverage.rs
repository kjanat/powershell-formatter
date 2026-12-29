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
        Value::MemberType(MemberKind::Method),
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
        .set_serialization_fields(info, vec![("1", Value::Int32(1))])
        .unwrap();
    values.extend([
        Value::Object(frame.reference(Value::Int32(0)).unwrap()),
        Value::Object(info),
        Value::TypeCode(9),
        Value::DateTime(
            pwsh_runtime::DateTime::new(0, pwsh_runtime::DateTimeKind::Unspecified).unwrap(),
        ),
        Value::Rune('x'),
        Value::Culture("en-US".into()),
        Value::Enum("StringComparison", 4),
        Value::Enum("StringSplitOptions", 0),
        Value::Enum("NormalizationForm", 1),
        Value::Comparer("Ordinal"),
        Value::StreamingContext(1),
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
            Value::Comparer("Ordinal")
        }
        "System.Text.Rune" => Value::Rune('1'),
        "System.StringComparison" => Value::Enum("StringComparison", 4),
        "System.StringSplitOptions" => Value::Enum("StringSplitOptions", 0),
        "System.Text.NormalizationForm" => Value::Enum("NormalizationForm", 1),
        "System.ReadOnlySpan[char]" => string("G"),
        "System.Enum" => Value::MemberType(MemberKind::Method),
        "System.Runtime.Serialization.SerializationInfo" => {
            Value::Object(frame.serialization_info("System.Int32".into()))
        }
        "System.Runtime.Serialization.StreamingContext" => Value::StreamingContext(1),
        _ => panic!("provide a typed argument for {param}"),
    }
}

#[test]
fn catalog_invocations_reach_native_handlers() {
    let mut session = Session::default();
    let mut frame = session.frame();
    let mut visited = 0;
    let mut failed = Vec::new();
    for (i, receiver) in samples(&mut frame).into_iter().enumerate() {
        let kind = receiver_type(&frame, &receiver).unwrap();
        for &key in catalog::NAMES {
            let Some(method) = catalog::lookup(kind, key) else {
                continue;
            };
            let name = method.name;
            assert_eq!(
                lookup_method(&frame, &receiver, &name.to_ascii_lowercase())
                    .unwrap()
                    .name,
                name
            );
            let overloads = method.signatures;
            for count in (0..=10).chain([usize::MAX]) {
                assert_eq!(
                    method.arities.iter().any(|range| range.accepts(count)),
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
                    let mut args: Vec<_> = params
                        .split(", ")
                        .filter(|s| !s.is_empty())
                        .map(|param| argument(&mut frame, param))
                        .collect();
                    match (kind, name) {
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
                            receiver = Value::Object(frame.list(vec![string("x"); 4]).unwrap())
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
                    if name == "ToString" && matches!(args.first(), Some(Value::String(_))) {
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
                        || name == "CopyTo" && args.len() == 1 && matches!(kind, Receiver::Entries)
                    {
                        // Invoke's Object[] parameter would spread an Object[]
                        // into four positional arguments without this wrapper.
                        if bound {
                            args = vec![Value::Object(frame.array(args).unwrap())]
                        }
                    }
                    let (target, method) = if bound {
                        let m = resolve(&frame, &receiver, key).unwrap();
                        (Value::Object(frame.bind(m).unwrap()), "Invoke")
                    } else {
                        (receiver.clone(), name)
                    };
                    let result = invoke(&mut frame, target, method, &args, Span::new(0, 0));
                    let expected = expected_error(kind, name, args.len(), bound);
                    let actual = match &result {
                        Ok(_) => None,
                        Err(Error::Invocation { id, .. }) => Some(*id),
                        Err(other) => panic!("{kind:?} {sig} via {method}: {other:?}"),
                    };
                    if actual != expected {
                        failed.push(format!(
                            "{kind:?} {sig} via {method} expected {expected:?}, got {result:?}"
                        ));
                    }
                }
                visited += 1;
            }
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("\n"));
    assert_eq!(visited, 1361);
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
        (Boolean | MemberType, "TryFormat", _) if bound => {
            "MethodArgumentConversionInvalidCastArgument"
        }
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
        (_, "ToDateTime", _) if !matches!(kind, String) => wrapped("InvalidCastException"),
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

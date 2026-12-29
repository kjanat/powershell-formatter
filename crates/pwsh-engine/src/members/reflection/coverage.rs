//! Concrete System.Int32 operands for each reflected Type signature. The
//! integration tests also check result types, token identity and member order.
use super::*;

pub(in crate::members) fn probe(
    frame: &mut Frame<'_>,
    name: &str,
    sig: &str,
    bound: bool,
) -> (Vec<Value>, Option<&'static str>) {
    let params = sig.split_once('(').unwrap().1.split_once(')').unwrap().0;
    let mut args = Vec::new();
    for parameter in params.split(", ").filter(|s| !s.is_empty()) {
        let param = parameter
            .trim_start_matches("Params ")
            .split(' ')
            .next()
            .unwrap();
        let value = match param {
            "int" => Value::Int32(i32::from(name == "MakeArrayType")),
            "string" => string(match name {
                "GetInterface" => "IComparable",
                "GetField" | "GetDeclaredField" => "MaxValue",
                _ => "GetHashCode",
            }),
            "bool" => Value::Boolean(false),
            "type" | "System.Reflection.TypeInfo" => ty(match name {
                "GetCustomAttributes" | "IsDefined" => "System.SerializableAttribute",
                "GetInterfaceMap" => "System.IComparable",
                _ => "System.Int32",
            }),
            "System.Reflection.MemberInfo" => {
                let t = catalog::lookup("System.Int32").unwrap();
                member_value(
                    t.name,
                    t.members().find(|m| m.name == "GetHashCode").unwrap(),
                )
            }
            "System.Reflection.BindingFlags" => static_value(
                "System.Reflection.BindingFlags",
                if name == "InvokeMember" {
                    "Public,Instance,InvokeMethod"
                } else {
                    "Public,Static,Instance"
                },
            )
            .unwrap(),
            "System.Reflection.CallingConventions" => {
                static_value("System.Reflection.CallingConventions", "Any").unwrap()
            }
            "System.Reflection.MemberTypes" => {
                static_value("System.Reflection.MemberTypes", "Method").unwrap()
            }
            "type[]" => array(frame, "Type", Vec::new(), Span::default()).unwrap(),
            "System.Object" => Value::Int32(1),
            "System.Object[]" => Value::Object(frame.array(Vec::new()).unwrap()),
            "cultureinfo" => {
                types::static_value("cultureinfo", "InvariantCulture", Span::default()).unwrap()
            }
            "System.Reflection.ParameterModifier[]"
            | "System.Reflection.Binder"
            | "System.Reflection.TypeFilter"
            | "System.Reflection.MemberFilter"
            | "string[]" => Value::Null,
            _ => panic!("missing Type parameter {param}"),
        };
        args.push(value);
    }
    if bound
        && matches!(args.as_slice(),[Value::Object(h)] if matches!(frame.inspect(*h),Ok(Object::Array(_))))
    {
        args = vec![Value::Object(frame.array(args).unwrap())];
    }
    let id = match name {
        "GetArrayRank"
        | "GetEnumName"
        | "GetEnumNames"
        | "GetEnumUnderlyingType"
        | "GetEnumValues"
        | "GetEnumValuesAsUnderlyingType"
        | "IsEnumDefined" => Some("ArgumentException"),
        "GetGenericTypeDefinition"
        | "GetGenericParameterConstraints"
        | "get_DeclaringMethod"
        | "get_GenericParameterAttributes"
        | "get_GenericParameterPosition"
        | "GetFunctionPointerCallingConventions"
        | "GetFunctionPointerParameterTypes"
        | "GetFunctionPointerReturnType"
        | "MakeGenericType" => Some("InvalidOperationException"),
        "FindInterfaces" => Some("ArgumentNullException"),
        _ => None,
    };
    (
        args,
        id.map(|id| if bound { "DotNetMethodException" } else { id }),
    )
}

use super::*;

pub(in crate::members) fn probe(
    frame: &mut Frame<'_>,
    receiver: &Value,
    name: &str,
    sig: &str,
    bound: bool,
) -> (Vec<Value>, Option<&'static str>) {
    let provider = || Value::Culture("en-US".into());
    let mut args = Vec::new();
    let params = sig.split_once('(').unwrap().1.trim_end_matches(')');
    for param in params.split(", ").filter(|s| !s.is_empty()) {
        let ty = param
            .trim_start_matches("[ref] ")
            .split_whitespace()
            .next()
            .unwrap();
        let mut v = match ty {
            "int" => Value::Int32(1),
            "long" => Value::Int64(1),
            "double" => Value::Double(1.0),
            "datetime" => receiver.clone(),
            "timespan" => Value::TimeSpan(0),
            "System.Object" if name == "CompareTo" => Value::Null,
            "System.Object" => string("text"),
            "System.IFormatProvider" => provider(),
            "char" => Value::Char(u16::from(b'd')),
            "string" | "System.ReadOnlySpan[char]" => string("O"),
            "System.DateOnly" => Value::DateOnly(0),
            "System.TimeOnly" => Value::TimeOnly(0),
            "type" if name == "GetFormat" => {
                Value::Type("System.Globalization.NumberFormatInfo".into())
            }
            "type" => Value::Type("System.DateTime".into()),
            "System.Globalization.NumberFormatInfo" => {
                Value::CultureComponent(CultureInfo::from("fr-FR").component("NumberFormatInfo"))
            }
            "System.Globalization.DateTimeFormatInfo" => {
                Value::CultureComponent(CultureInfo::from("fr-FR").component("DateTimeFormatInfo"))
            }
            "System.Runtime.Serialization.SerializationInfo" => {
                Value::Object(frame.serialization_info("System.DateTime".into()))
            }
            "System.Runtime.Serialization.StreamingContext" => {
                Value::StreamingContext(pwsh_runtime::enums::StreamingContextStates::CROSS_PROCESS)
            }
            "System.Span[char]" => Value::Object(
                frame
                    .typed_array("Char", vec![64], vec![Value::Char(0); 64])
                    .unwrap(),
            ),
            "System.Span[byte]" => Value::Object(
                frame
                    .typed_array("Byte", vec![64], vec![Value::Byte(0); 64])
                    .unwrap(),
            ),
            _ => panic!("missing calendar argument {param}"),
        };
        if param.starts_with("[ref]") {
            v = Value::Object(frame.reference(v).unwrap())
        }
        args.push(v)
    }
    if bound && args == [Value::Null] {
        args = vec![Value::Object(frame.array(args).unwrap())]
    }
    let wrapped = |id| if bound { "DotNetMethodException" } else { id };
    let expected = match name {
        "ToFileTime" | "ToFileTimeUtc" => Some(wrapped("ArgumentOutOfRangeException")),
        "ToByte" | "ToSByte" | "ToInt16" | "ToUInt16" | "ToInt32" | "ToUInt32" | "ToInt64"
        | "ToUInt64" | "ToDecimal" | "ToSingle" | "ToDouble" | "ToBoolean" | "ToChar" => {
            Some(wrapped("InvalidCastException"))
        }
        "TryFormat" if bound => Some("MethodCountCouldNotFindBest"),
        _ => None,
    };
    (args, expected)
}

//! Numeric values and CLR array operations. Type names below are the short
//! CLR names stored in the heap, independent of aliases in the script.
use crate::Error;
use crate::expressions::enumerable;
use crate::limits;
use crate::utf16::Buffer;
use crate::utf16::Utf16;
use num_bigint::BigInt;
use num_traits::FromPrimitive;
use num_traits::ToPrimitive;
use pwsh_ast::Constant;
use pwsh_ast::Span;
use pwsh_runtime::Array;
use pwsh_runtime::ClrString;
use pwsh_runtime::Decimal;
use pwsh_runtime::Frame;
use pwsh_runtime::NamedElement;
use pwsh_runtime::Object;
use pwsh_runtime::Order;
use pwsh_runtime::TypeModifiers;
use pwsh_runtime::Value;
use pwsh_runtime::split_array_type;

pub(super) const ORDERED_ITEM_RANGE: &str = "Index was out of range. Must be non-negative and less than the size of the collection. (Parameter 'index')";
pub(super) const ORDERED_SET_RANGE: &str =
    "Specified argument was out of the range of valid values. (Parameter 'index')";

pub(super) fn capacity_error(n: i32) -> String {
    format!(
        "capacity ('{n}') must be a non-negative value. (Parameter 'capacity')\nActual value was {n}."
    )
}

// Script array names allow vectors and rectangular arrays. A rank-one
// non-vector ([*]), pointer or byref requires reflection.
pub(super) fn array_suffix(suffix: &str) -> Option<TypeModifiers> {
    if !suffix.bytes().all(|b| matches!(b, b'[' | b']' | b',')) {
        return None;
    }
    suffix.parse().ok()
}

pub(super) fn type_name(name: &str) -> Option<String> {
    let (base, suffix) = name.split_at(name.find('[').unwrap_or(name.len()));
    let name = base.to_ascii_lowercase();
    let base = match name.strip_prefix("system.").unwrap_or(&name) {
        "bool" | "boolean" => "Boolean",
        "char" => "Char",
        "byte" => "Byte",
        "sbyte" => "SByte",
        "short" | "int16" => "Int16",
        "ushort" | "uint16" => "UInt16",
        "int" | "int32" => "Int32",
        "uint" | "uint32" => "UInt32",
        "long" | "int64" => "Int64",
        "ulong" | "uint64" => "UInt64",
        "float" | "single" => "Single",
        "double" => "Double",
        "decimal" => "Decimal",
        "bigint" | "numerics.biginteger" => "Numerics.BigInteger",
        "string" => "String",
        "object" => "Object",
        "type" => "Type",
        _ => return None,
    };
    // A type accelerator such as [int] isn't a member of System.
    if let Some(qualified) = name.strip_prefix("system.")
        && !base.eq_ignore_ascii_case(qualified)
    {
        return None;
    }
    let canonical = format!("{base}{}", array_suffix(suffix)?.as_str());
    Value::default_for(&canonical)?;
    Some(canonical)
}

fn decimal(text: &str) -> Option<Decimal> {
    let digits = text.strip_prefix('-').unwrap_or(text);
    let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
    let magnitude = format!("{whole}{fraction}").parse::<u128>().ok()?;
    if magnitude >= 1 << 96 {
        return None;
    }
    Decimal::new(
        [
            magnitude as u32,
            (magnitude >> 32) as u32,
            (magnitude >> 64) as u32,
        ],
        text.starts_with('-'),
        u8::try_from(fraction.len()).ok()?,
    )
}

pub(super) fn constant(literal: &Constant, span: Span) -> Result<Value, Error> {
    // The parser already applied radix, unit, suffix and rounding rules.
    let text = &literal.value;
    let value = match literal.type_name.as_str() {
        "System.Numerics.BigInteger" => text
            .parse::<BigInt>()
            .ok()
            .map(|n| Value::BigInteger(n.into())),
        "System.Decimal" => decimal(text).map(Value::Decimal),
        "System.Double" => text.parse().ok().map(Value::Double),
        "System.Boolean" => text.to_ascii_lowercase().parse().ok().map(Value::Boolean),
        ty => ty
            .strip_prefix("System.")
            .and_then(|name| integral(name, text.parse().ok()?)),
    };
    value.ok_or(Error::Unsupported(span))
}

pub(super) fn max_value(name: &str, span: Span) -> Result<Value, Error> {
    Ok(match type_name(name).as_deref() {
        Some("Byte") => Value::Byte(u8::MAX),
        Some("SByte") => Value::SByte(i8::MAX),
        Some("Char") => Value::Char(u16::MAX),
        Some("Int16") => Value::Int16(i16::MAX),
        Some("UInt16") => Value::UInt16(u16::MAX),
        Some("Int32") => Value::Int32(i32::MAX),
        Some("UInt32") => Value::UInt32(u32::MAX),
        Some("Int64") => Value::Int64(i64::MAX),
        Some("UInt64") => Value::UInt64(u64::MAX),
        Some("Single") => Value::Single(f32::MAX),
        Some("Double") => Value::Double(f64::MAX),
        Some("Decimal") => Value::Decimal(Decimal::new([u32::MAX; 3], false, 0).unwrap()),
        _ => return Err(Error::Unsupported(span)),
    })
}

pub(super) fn integral(name: &str, n: i128) -> Option<Value> {
    Some(match name {
        "Byte" => Value::Byte(n.try_into().ok()?),
        "SByte" => Value::SByte(n.try_into().ok()?),
        "Char" => Value::Char(n.try_into().ok()?),
        "Int16" => Value::Int16(n.try_into().ok()?),
        "UInt16" => Value::UInt16(n.try_into().ok()?),
        "Int32" => Value::Int32(n.try_into().ok()?),
        "UInt32" => Value::UInt32(n.try_into().ok()?),
        "Int64" => Value::Int64(n.try_into().ok()?),
        "UInt64" => Value::UInt64(n.try_into().ok()?),
        _ => return None,
    })
}

// Use the literal parser for radix, units and suffixes. Conversion is
// data-only: the constant must occupy the entire trimmed string. In
// particular trailing statements, comments and parentheses are invalid.
pub(super) fn numeric_string(text: &str) -> Option<Value> {
    let text = text.trim();
    if text.is_empty() {
        return Some(Value::Int32(0));
    }
    if let Ok(n) = text.parse::<i32>() {
        return Some(Value::Int32(n));
    }
    if let Ok(n) = text.parse::<i64>() {
        return Some(Value::Int64(n));
    }
    let unsigned = text.strip_prefix(['+', '-']).unwrap_or(text);
    if unsigned.eq_ignore_ascii_case("nan") || unsigned.eq_ignore_ascii_case("infinity") {
        return text.parse().ok().map(Value::Double);
    }
    let literal = pwsh_ast::parse_numeric_literal(text)?;
    constant(&literal, Span::new(0, text.len())).ok()
}

// When the inferred signed literal does not fit, PowerShell can still
// parse an unsuffixed hex string at the destination integer's bit width.
pub(super) fn hex_integer(name: &str, text: &str) -> Option<Value> {
    let text = text.trim();
    let digits = text
        .strip_prefix("0x")
        .or_else(|| text.strip_prefix("0X"))?;
    let bits = u64::from_str_radix(digits, 16).ok()?;
    Some(match name {
        "SByte" => Value::SByte(u8::try_from(bits).ok()? as i8),
        "Int16" => Value::Int16(u16::try_from(bits).ok()? as i16),
        "Int32" => Value::Int32(u32::try_from(bits).ok()? as i32),
        "Int64" => Value::Int64(bits as i64),
        _ => integral(name, i128::from(bits))?,
    })
}

/// Checked parameter conversions shared by casts and member adapters.
/// Each adapter adds the relevant parameter name and invocation diagnostics.
pub(crate) trait Argument {
    fn integer_as<T: TryFrom<i128>>(&self) -> Option<T>;
    fn code_unit(&self) -> Result<u16, String>;
    fn boolean(&self, frame: &mut Frame<'_>, span: Span) -> Result<bool, Error>;
}

impl Argument for Value {
    fn integer_as<T: TryFrom<i128>>(&self) -> Option<T> {
        T::try_from(integer(self)?).ok()
    }

    fn code_unit(&self) -> Result<u16, String> {
        const LENGTH: &str = "String must be exactly one character long.";
        match self {
            Value::BigInteger(_) => Err("Object must implement IConvertible.".into()),
            Value::Boolean(_) | Value::Decimal(_) | Value::Double(_) | Value::Single(_) => {
                Err(format!(
                    "Invalid cast from '{}' to 'Char'.",
                    self.scalar_type().unwrap()
                ))
            }
            Value::String(s) => {
                let mut units = s.encode_utf16();
                units
                    .next()
                    .filter(|_| units.next().is_none())
                    .ok_or_else(|| LENGTH.into())
            }
            Value::Utf16(u) => match u.as_ref() {
                [unit] => Ok(*unit),
                _ => Err(LENGTH.into()),
            },
            _ => self
                .integer_as()
                .ok_or_else(|| "Value was either too large or too small for a character.".into()),
        }
    }

    fn boolean(&self, frame: &mut Frame<'_>, span: Span) -> Result<bool, Error> {
        truthy(frame, self, span)
    }
}

pub(super) fn grouped_digits(whole: &str) -> bool {
    let digits = whole.strip_prefix(['+', '-']).unwrap_or(whole);
    digits.as_bytes().first().is_some_and(u8::is_ascii_digit)
        && digits.bytes().all(|b| b.is_ascii_digit() || b == b',')
}

// Explicit BigInteger conversions truncate fractions, unlike Int32 casts.
pub(super) fn big_integer(value: &Value) -> Option<BigInt> {
    match value {
        Value::BigInteger(n) => Some((**n).clone()),
        Value::Single(n) => BigInt::from_f32(*n),
        Value::Double(n) => BigInt::from_f64(*n),
        Value::Decimal(n) => {
            let magnitude = n.magnitude() / 10u128.pow(n.scale().into());
            let integer = BigInt::from(magnitude);
            Some(if n.negative { -integer } else { integer })
        }
        Value::String(s) => {
            if let Some(literal) = numeric_string(s) {
                big_integer(&literal)
            } else {
                let text = s.trim();
                if !grouped_digits(text) {
                    return None;
                }
                text.replace(',', "").parse().ok()
            }
        }
        other => integer(other).map(BigInt::from),
    }
}

pub(super) fn integer(value: &Value) -> Option<i128> {
    Some(match value {
        Value::Null | Value::AutomationNull => 0,
        Value::Boolean(b) => i128::from(*b),
        Value::BigInteger(n) => n.to_i128()?,
        Value::Enum(n) => i128::from(n.bits()),
        Value::Char(n) | Value::UInt16(n) => i128::from(*n),
        Value::Byte(n) => i128::from(*n),
        Value::SByte(n) => i128::from(*n),
        Value::Int16(n) => i128::from(*n),
        Value::Int32(n) => i128::from(*n),
        Value::UInt32(n) => i128::from(*n),
        Value::Int64(n) => i128::from(*n),
        Value::UInt64(n) => i128::from(*n),
        Value::Single(n) if n.is_finite() => n.round_ties_even() as i128,
        Value::Double(n) if n.is_finite() => n.round_ties_even() as i128,
        Value::Decimal(d) => {
            let unit = 10i128.pow(d.scale().into());
            let n = d.magnitude() as i128;
            let (whole, twice) = (n / unit, (n % unit) * 2);
            let rounded = whole + i128::from(twice > unit || (twice == unit && whole % 2 == 1));
            if d.negative { -rounded } else { rounded }
        }
        Value::String(s) => integer(&numeric_string(s)?)?,
        _ => return None,
    })
}

pub(super) fn real(value: &Value) -> Option<f64> {
    match value {
        Value::BigInteger(n) => n.to_f64(),
        Value::Single(n) => Some(f64::from(*n)),
        Value::Double(n) => Some(*n),
        Value::Decimal(d) => d.to_string().parse().ok(),
        Value::String(s) => real(&numeric_string(s)?),
        other => Some(integer(other)? as f64),
    }
}

// PowerShell's cast of a floating-point value retains the binary value up to
// Decimal's scale and coefficient limits. Literal decimals never pass through f64.
pub(super) fn float_decimal(number: f64) -> Option<Decimal> {
    if !number.is_finite() || number.abs() >= 2f64.powi(96) {
        return None;
    }
    if number.abs() <= 0.5e-28 {
        return Decimal::new([0; 3], false, 0);
    }
    let exponent = ((number.to_bits() >> 52) & 0x7ff) as i32 - 1023;
    let needed = 52 - exponent - number.to_bits().trailing_zeros().min(52) as i32;
    (0..=needed.clamp(0, 28) as usize)
        .rev()
        .find_map(|places| decimal(&format!("{number:.places$}")))
}

pub(super) fn scalar_string(value: &Value) -> Option<String> {
    use crate::members::types;
    Some(match value {
        Value::Null | Value::AutomationNull => String::new(),
        Value::Char(c) => char::from_u32(u32::from(*c))?.to_string(),
        Value::Boolean(true) => "True".into(),
        Value::Boolean(false) => "False".into(),
        Value::String(s) => s.to_string(),
        Value::Utf16(units) => String::from_utf16(units).ok()?,
        Value::Enum(n) => n.to_string(),
        Value::Type(name) => types::type_text(name),
        Value::Metadata(info) => info.text.to_string(),
        Value::DateTime(date) => types::date_string(*date)?,
        Value::Comparer(mode) => types::comparer_type(mode).into(),
        Value::StreamingContext(_) => "System.Runtime.Serialization.StreamingContext".into(),
        Value::Rune(c) => c.to_string(),
        Value::Culture(name) => name.to_string(),
        Value::TimeSpan(_)
        | Value::DateOnly(_)
        | Value::TimeOnly(_)
        | Value::CultureComponent(_) => types::secondary_text(value)?,
        Value::BigInteger(n) => n.to_string(),
        Value::Decimal(d) => d.to_string(),
        Value::Single(n) => pwsh_runtime::powershell_single(*n),
        Value::Double(n) => pwsh_runtime::powershell_double(*n),
        _ => integer(value)?.to_string(),
    })
}

pub(super) fn join_string(
    frame: &mut Frame<'_>,
    value: &Value,
    span: Span,
) -> Result<Option<String>, Error> {
    Ok(match bind_string(frame, value, span)? {
        Some(ClrString::Text(text)) => Some(text.to_string()),
        Some(ClrString::Utf16(units)) => String::from_utf16(&units).ok(),
        Some(ClrString::Null) | None => None,
    })
}

// A missing conversion is an overload choice. A host budget failure must
// escape binding even when another overload would accept the argument.
pub(super) fn bind_string(
    frame: &mut Frame<'_>,
    value: &Value,
    span: Span,
) -> Result<Option<ClrString>, Error> {
    let result = convert_string(frame, value, span, None)?;
    if let Some(text) = &result {
        limits::value(frame, &Value::from(text.clone()), span)?;
    }
    Ok(result)
}

// A b-bit nonzero magnitude is at least 2^(b-1). This lower bound
// on log10(2) never rejects a value whose decimal rendering would fit.
// Keep the sign separate and validate the actual digits after formatting.
fn decimal_units(n: &BigInt) -> usize {
    let digits =
        u128::from(n.bits().saturating_sub(1)) * 301_029_995_663_981 / 1_000_000_000_000_000 + 1;
    usize::try_from(digits + u128::from(n.sign() == num_bigint::Sign::Minus)).unwrap_or(usize::MAX)
}

// An array cast validates these conversions against a single running
// projection shared by all layers. Standalone bindings use bind_string.
fn convert_string(
    frame: &mut Frame<'_>,
    value: &Value,
    span: Span,
    projected: Option<usize>,
) -> Result<Option<ClrString>, Error> {
    Ok(match value {
        Value::Metadata(m) if m.closed_owner.is_some() => Some(ClrString::from(
            crate::members::metadata_text(frame, m, span)?,
        )),
        Value::NullString => Some(ClrString::Null),
        Value::TypeSignature(s)
            if s.definition().is_none() && s.modifiers().array_rank().is_none() =>
        {
            Some(ClrString::Null)
        }
        Value::TypeSignature(s) => {
            crate::members::types::signature_text(frame, s, span)?.map(ClrString::from)
        }
        Value::String(s) => Some(ClrString::Text(s.clone())),
        Value::Utf16(s) => Some(ClrString::Utf16(s.clone())),
        Value::Char(c @ 0xd800..=0xdfff) => Some(ClrString::Utf16([*c].into())),
        Value::Object(_) => {
            checked_utf16(frame, value, span, projected)?.map(|s| ClrString::from_utf16(&s))
        }
        Value::BigInteger(n) => {
            preflight_decimal(frame, n, span, projected)?;
            Some(ClrString::from(n.to_string()))
        }
        _ => scalar_string(value).map(ClrString::from),
    })
}

/// Bind a non-null method argument without converting aggregate output to a
/// persistent CLR string and immediately encoding it again.
pub(super) fn bind_utf16<'a>(
    frame: &mut Frame<'_>,
    value: &'a Value,
    span: Span,
) -> Result<Option<Utf16<'a>>, Error> {
    checked_utf16(frame, value, span, None)
}

pub(super) fn preflight_decimal(
    frame: &Frame<'_>,
    n: &BigInt,
    span: Span,
    projected: Option<usize>,
) -> Result<(), Error> {
    let units = decimal_units(n);
    if let Some(base) = projected {
        limits::string(frame, units, span)?;
        limits::heap_total(frame, base.saturating_add(limits::text_bytes(units)), span)
    } else {
        limits::materialized_string(frame, units, span)
    }
}

fn checked_utf16<'a>(
    frame: &mut Frame<'_>,
    value: &'a Value,
    span: Span,
    projected: Option<usize>,
) -> Result<Option<Utf16<'a>>, Error> {
    let result = match encode_argument(frame, value, span, projected) {
        // A stale list view cannot be converted. The caller chooses the
        // conversion error (cast or method argument) for this context.
        Err(Error::Invocation {
            id: "ExceptionInGetEnumerator" | "BadEnumeration",
            ..
        }) => None,
        result => result?,
    };
    if let Some(units) = &result {
        limits::string(frame, units.len(), span)?;
    }
    Ok(result)
}

fn encode_argument<'a>(
    frame: &mut Frame<'_>,
    value: &'a Value,
    span: Span,
    projected: Option<usize>,
) -> Result<Option<Utf16<'a>>, Error> {
    let h = match value {
        Value::Metadata(m) if m.closed_owner.is_some() => {
            return Ok(Some(Utf16::encode(&crate::members::metadata_text(
                frame, m, span,
            )?)));
        }
        Value::NullString => return Ok(None),
        Value::TypeSignature(s) => {
            return Ok(
                crate::members::types::signature_text(frame, s, span)?.map(|s| Utf16::encode(&s))
            );
        }
        Value::String(_) | Value::Utf16(_) => return Ok(Utf16::string(value)),
        Value::Char(c) => return Ok(Some(Utf16::unit(*c))),
        Value::Rune(c) => return Ok(Some(Utf16::rune(*c))),
        Value::Object(h) => *h,
        Value::BigInteger(n) => {
            preflight_decimal(frame, n, span, projected)?;
            return Ok(Some(Utf16::encode(&n.to_string())));
        }
        _ => return Ok(scalar_string(value).map(|s| Utf16::encode(&s))),
    };
    match frame.inspect(h).map_err(|_| Error::InvalidArgumentHandle)? {
        Object::Dictionary(_) => {
            return Ok(Some(Utf16::encode(&crate::members::type_name(
                frame, value, span,
            )?)));
        }
        Object::Member(_) => {
            return Ok(members_string(frame, value, span)?.map(|s| Utf16::encode(&s)));
        }
        _ => {}
    }
    // A cast joins the top-level elements using the output field
    // separator. Nested containers use ToString(), even for self-references.
    // Read one element at a time, so a small string budget does not require
    // copying a large array of aliases before the first check.
    let mut stream = match frame.inspect(h).map_err(|_| Error::InvalidArgumentHandle)? {
        Object::Array(_) | Object::StringCollection(_) | Object::List(_) | Object::View(_) => {
            crate::Stream::collection(frame, value, span)?.ok_or(Error::Unsupported(span))?
        }
        _ => return Ok(members_string(frame, value, span)?.map(|s| Utf16::encode(&s))),
    };
    // A repeated alias contributes its text once per occurrence to the
    // join. Guard each append using one snapshot of the fixed input graph.
    let base = projected.or_else(|| {
        frame
            .execution_limits()
            .heap_bytes
            .map(|_| frame.heap_bytes())
    });
    let check = |frame: &Frame<'_>, units: usize| {
        limits::string(frame, units, span)?;
        if let Some(base) = base {
            limits::heap_total(frame, base.saturating_add(limits::text_bytes(units)), span)?;
        }
        Ok::<(), Error>(())
    };
    let mut units = Buffer::default();
    let field_separator = frame.output_field_separator.clone();
    let separator = field_separator
        .as_ref()
        .map_or(Utf16::Borrowed(&[32]), Utf16::clr);
    let mut first = true;
    while let Some(item) = stream.next(frame)? {
        if !first {
            check(frame, units.len().saturating_add(separator.len()))?;
            units.extend_from_slice(&separator);
        }
        first = false;
        let part = match &item {
            Value::NullString => continue,
            Value::Char(c) => Utf16::unit(*c),
            Value::Utf16(_) | Value::String(_) => Utf16::string(&item).unwrap(),
            Value::BigInteger(n) => {
                check(frame, units.len().saturating_add(decimal_units(n)))?;
                Utf16::encode(&n.to_string())
            }
            Value::TypeSignature(signature) => {
                check(frame, units.len().saturating_add(signature.units()))?;
                Utf16::encode(&signature.to_string())
            }
            Value::Metadata(m) if m.closed_owner.is_some() => {
                Utf16::encode(&crate::members::metadata_text(frame, m, span)?)
            }
            other => {
                let text = if matches!(other, Value::Object(_)) {
                    members_string(frame, other, span)?
                } else {
                    scalar_string(other)
                };
                let Some(text) = text else { return Ok(None) };
                Utf16::encode(&text)
            }
        };
        check(frame, units.len().saturating_add(part.len()))?;
        units.extend_from_slice(&part);
    }
    if !units.is_empty() && matches!(field_separator, Some(ClrString::Null)) {
        return Ok(members_string(frame, value, span)?.map(|s| Utf16::encode(&s)));
    }
    Ok(Some(Utf16::Encoded(units)))
}

fn truthy(frame: &mut Frame<'_>, value: &Value, span: Span) -> Result<bool, Error> {
    use pwsh_runtime::ViewKind;
    // PowerShell tests IList by count. It inspects only one singleton
    // element, and tests a nested list only for emptiness, including cycles.
    let mut value = value.clone();
    let mut nested = false;
    loop {
        let Value::Object(h) = value else {
            return Ok(match &value {
                Value::String(s) => !s.is_empty(),
                Value::Utf16(s) => !s.is_empty(),
                Value::Decimal(d) => d.magnitude() != 0,
                Value::Enum(n) => n.bits() != 0,
                Value::Null | Value::AutomationNull => false,
                v if v.scalar_type().is_some() => real(v).ok_or(Error::Unsupported(span))? != 0.0,
                _ => true,
            });
        };
        let invalid = |_| Error::InvalidArgumentHandle;
        let (count, element) = match frame.inspect(h).map_err(invalid)? {
            Object::Array(a) => {
                if !nested && a.len() == 1 && a.dimensions().len() != 1 {
                    return Err(Error::Invocation {
                        span,
                        id: "System.ArgumentException",
                        message: "Array was not a one-dimensional array.".into(),
                    });
                }
                (a.len(), a.first().cloned())
            }
            Object::StringCollection(a) => (a.len(), a.first().cloned().map(Value::from)),
            Object::List(_)
            | Object::View(pwsh_runtime::DictionaryView {
                kind: ViewKind::Entries,
                ..
            }) => {
                let detail = "This range in the underlying list is invalid. A possible cause is that elements were removed.";
                let n = frame.list_count(h).map_err(|_| Error::Invocation {
                    span,
                    id: "System.InvalidOperationException",
                    message: detail.into(),
                })?;
                let item = if n == 1 && !nested {
                    Some(frame.list_item(h, 0).map_err(invalid)?)
                } else {
                    None
                };
                (n, item)
            }
            Object::View(view) => {
                let Object::Dictionary(d) = frame.inspect(view.dictionary).map_err(invalid)? else {
                    return Err(Error::InvalidArgumentHandle);
                };
                // Hashtable.KeyCollection only implements ICollection.
                if d.order() != Order::Ordered {
                    return Ok(true);
                }
                let n = d.entries().len();
                let item = if n == 1 && !nested {
                    let (key, v) = d.entries().next().unwrap();
                    if *key == Value::AutomationNull {
                        if *v == Value::Null {
                            return Err(Error::Invocation {
                                span,
                                id: "System.NullReferenceException",
                                message: "Object reference not set to an instance of an object."
                                    .into(),
                            });
                        }
                        let ty = crate::members::type_name(frame, v, span)?;
                        return Err(Error::Invocation {
                            span,
                            id: "System.InvalidCastException",
                            message: format!(
                                "Unable to cast object of type '{ty}' to type 'System.Collections.DictionaryEntry'."
                            ),
                        });
                    }
                    Some(if view.kind == ViewKind::Keys {
                        key.clone()
                    } else {
                        v.clone()
                    })
                } else {
                    None
                };
                (n, item)
            }
            _ => return Ok(true),
        };
        if nested || count != 1 {
            return Ok(count != 0);
        }
        value = element.ok_or(Error::InvalidArgumentHandle)?;
        nested = true;
    }
}

fn decimal_text(frame: &mut Frame<'_>, source: &str, span: Span) -> Result<Value, Error> {
    // Preserve scale and round once, even when the input has an
    // exponent. PowerShell's Double detour loses decimal digits.
    let text = source.trim();
    let integer_part = text.split(['.', 'e', 'E']).next().unwrap();
    let ungrouped;
    let number = if integer_part.contains(',')
        && !integer_part.trim_start_matches(['+', '-']).starts_with(',')
    {
        ungrouped = integer_part.replace(',', "") + &text[integer_part.len()..];
        &ungrouped
    } else {
        text
    };
    if let Some(parsed) = pwsh_ast::parse_decimal(number) {
        return constant(&parsed, span);
    }
    // Only radix, unit and suffix forms need the literal fallback.
    // A plain decimal outside the coefficient range must not be
    // rounded back into range by floating-point conversion.
    if (number.is_empty()
        || number
            .bytes()
            .any(|b| !b.is_ascii_digit() && !matches!(b, b'.' | b'e' | b'E' | b'+' | b'-')))
        && let Some(n) = numeric_string(source)
        && let Some(value) = scalar(frame, "Decimal", n, span)
    {
        return Ok(value);
    }
    // Decimal.Parse reports overflow only for a well-formed fixed-point
    // number. Invalid or overflowing exponents produce a format error.
    let magnitude = number.strip_prefix(['+', '-']).unwrap_or(number);
    let (whole, fraction) = magnitude.split_once('.').unwrap_or((magnitude, ""));
    let detail = if !(whole.is_empty() && fraction.is_empty())
        && whole
            .bytes()
            .chain(fraction.bytes())
            .all(|b| b.is_ascii_digit())
    {
        "Value was either too large or too small for a Decimal.".to_owned()
    } else {
        format!("The input string '{source}' was not in a correct format.")
    };
    Err(Error::Invocation {
        span,
        id: "InvalidCastFromStringToDecimal",
        message: format!(
            r#"Cannot convert value "{source}" to type "System.Decimal". Error: "{detail}""#
        ),
    })
}

fn scalar(frame: &mut Frame<'_>, name: &str, value: Value, span: Span) -> Option<Value> {
    if name == "Object" || value.scalar_type() == Some(name) {
        return Some(value);
    }
    if name == "Numerics.BigInteger" {
        return Some(Value::BigInteger(big_integer(&value)?.into()));
    }
    if !matches!(name, "Boolean" | "Char" | "String")
        && let Value::String(s) = &value
    {
        let number = numeric_string(s)?;
        return scalar(frame, name, number, span).or_else(|| hex_integer(name, s));
    }
    Some(match name {
        "Boolean" => Value::Boolean(value.boolean(frame, span).ok()?),
        "Single" => Value::Single(real(&value)? as f32),
        "Double" => Value::Double(real(&value)?),
        "Decimal" => Value::Decimal(match &value {
            Value::Single(_) | Value::Double(_) => float_decimal(real(&value)?)?,
            _ => decimal(&integer(&value)?.to_string())?,
        }),
        "Char" => Value::Char(value.code_unit().ok()?),
        _ => integral(name, integer(&value)?)?,
    })
}

fn array_element(name: &str, span: Span) -> Result<Option<(NamedElement, usize)>, Error> {
    split_array_type(name)
        .map(|(element, rank)| {
            NamedElement::new(element)
                .map(|element| (element, rank))
                .map_err(|_| Error::Unsupported(span))
        })
        .transpose()
}

pub(super) fn convert(
    frame: &mut Frame<'_>,
    name: &str,
    value: Value,
    span: Span,
) -> Result<Value, Error> {
    let unsupported = || Error::Unsupported(span);
    let name = if name.eq_ignore_ascii_case("array") || name.eq_ignore_ascii_case("system.array") {
        if let Value::Object(h) = value
            && matches!(frame.inspect(h), Ok(Object::Array(_)))
        {
            return Ok(value);
        }
        "Object[]".to_owned()
    } else {
        type_name(name).ok_or_else(unsupported)?
    };
    // Convert jagged arrays bottom up. Existing arrays of the requested type
    // retain identity, even when the same inner array appears multiple times.
    enum Work {
        Cast(Option<NamedElement>, Value),
        Elements(NamedElement, crate::Stream),
        Finish(NamedElement, usize),
    }
    // A scalar cast needs no shared name. The root element owns all
    // suffixes required by the layers we actually allocate.
    let root = array_element(&name, span)?;
    let mut heap = frame
        .execution_limits()
        .heap_bytes
        .map(|_| frame.heap_usage());
    let mut work = vec![Work::Cast(None, value)];
    let mut results = Vec::new();
    let mut total = 0usize;
    // Reserve capacity for every in-flight layer, even before its child
    // conversions finish. Aliased arrays of the requested type skip this
    // charge because the cast returns the existing handle.
    let mut charge = |frame: &Frame<'_>,
                      heap: &mut Option<pwsh_runtime::HeapUsage>,
                      element: &NamedElement,
                      len: usize| {
        limits::collection(frame, len, span)?;
        total = total.checked_add(len).ok_or_else(unsupported)?;
        limits::total(frame, total, span)?;
        if let Some(usage) = heap {
            element.project_arrays(usage, 1, len, 1);
            limits::heap_total(frame, usage.bytes(), span)?;
        }
        Ok::<(), Error>(())
    };
    while let Some(step) = work.pop() {
        match step {
            Work::Elements(element, mut stream) => {
                if let Some(value) = stream.next(frame)? {
                    work.push(Work::Elements(element.clone(), stream));
                    work.push(Work::Cast(Some(element), value));
                }
            }
            Work::Cast(target, value) => {
                let name = target.as_ref().map_or(name.as_str(), NamedElement::as_str);
                if name == "Boolean" {
                    results.push(Value::Boolean(value.boolean(frame, span)?));
                    continue;
                }
                let layer = match &target {
                    Some(target) => target.peel(),
                    None => root.clone(),
                };
                let Some((layer, rank)) = layer else {
                    let converted = match (name, value) {
                        ("String", value) => convert_string(
                            frame,
                            &value,
                            span,
                            heap.as_ref().map(pwsh_runtime::HeapUsage::bytes),
                        )?
                        .ok_or_else(unsupported)?
                        .into(),
                        ("Type", value) => crate::members::types::convert_type(frame, value, span)?,
                        ("Numerics.BigInteger", value @ Value::String(_)) => {
                            let n = big_integer(&value).ok_or_else(|| {
                                let text = scalar_string(&value).unwrap();
                                Error::Invocation {
                                    span,
                                    id: "InvalidCastFromStringToInteger",
                                    message: format!(
                                        r#"Cannot convert value "{text}" to type "System.Numerics.BigInteger". Error: "The value could not be parsed.""#
                                    ),
                                }
                            })?;
                            Value::BigInteger(n.into())
                        }
                        ("Char", Value::BigInteger(n)) => {
                            return Err(Error::Invocation {
                                span,
                                id: "InvalidCastIConvertible",
                                message: format!(
                                    r#"Cannot convert value "{n}" to type "System.Char". Error: "Object must implement IConvertible.""#
                                ),
                            });
                        }
                        ("Decimal", Value::String(s)) => decimal_text(frame, &s, span)?,
                        ("Decimal", Value::Utf16(s)) => {
                            decimal_text(frame, &String::from_utf16_lossy(&s), span)?
                        }
                        (_, value) => scalar(frame, name, value, span).ok_or_else(unsupported)?,
                    };
                    limits::per_value(frame, &converted, span)?;
                    if let Some(usage) = &mut heap {
                        usage.value(&converted);
                        limits::heap_total(frame, usage.bytes(), span)?;
                    }
                    results.push(converted);
                    continue;
                };
                let element = layer.as_str();
                if matches!(value, Value::Null | Value::AutomationNull) {
                    results.push(Value::Null);
                    continue;
                }
                if let Value::Object(h) = value
                    && let Ok(Object::Array(array)) = frame.inspect(h)
                {
                    if array.assignable_to(name) {
                        results.push(value);
                        continue;
                    }
                    if array.dimensions().len() != 1 {
                        // Array.Copy checks rank even for an empty source.
                        // Element conversions instead index the source one
                        // item at a time, so empty arrays get through.
                        if element == array.element_type() || element == "Object" {
                            return Err(Error::Invocation {
                                span,
                                id: "System.RankException",
                                message:
                                    "The specified arrays must have the same number of dimensions."
                                        .into(),
                            });
                        }
                        if !array.is_empty() {
                            return Err(Error::Invocation {
                                span,
                                id: "System.ArgumentException",
                                message: "Array was not a one-dimensional array.".into(),
                            });
                        }
                    }
                }
                if rank != 1 {
                    return Err(Error::Invocation {
                        span,
                        id: "System.InvalidCastException",
                        message: format!(
                            "Unable to cast object of type 'System.{element}[]' to type 'System.{name}'."
                        ),
                    });
                }
                work.push(Work::Finish(layer.clone(), results.len()));
                if element == "Char"
                    && let Value::Utf16(s) = &value
                {
                    charge(frame, &mut heap, &layer, s.len())?;
                    results.extend(s.iter().copied().map(Value::Char));
                } else if element == "Char"
                    && let Value::String(s) = &value
                {
                    charge(frame, &mut heap, &layer, s.encode_utf16().count())?;
                    results.extend(s.encode_utf16().map(Value::Char));
                } else {
                    if let Value::Object(h) = &value
                        && let Ok(Object::Array(array)) = frame.inspect(*h)
                    {
                        // Check the whole layer before visiting it. A cursor
                        // avoids staging a copy and a work item per element.
                        charge(frame, &mut heap, &layer, array.len())?;
                        work.push(Work::Elements(layer, crate::Stream::Array(*h, 0)));
                        continue;
                    }
                    let entries = enumerable(frame, value.clone(), span).map_err(|error| {
                        let Error::Invocation { message, .. } = error else {
                            return error;
                        };
                        let from = crate::members::type_name(frame, &value, span).unwrap_or_default();
                        let message = format!(
                            r#"Cannot convert value "{from}" to type "System.{name}". Error: "{message}""#
                        );
                        Error::Invocation {
                            span,
                            id: "InvalidCastExceptionEnumerableToArray",
                            message,
                        }
                    })?;
                    charge(frame, &mut heap, &layer, entries.len())?;
                    work.extend(
                        entries
                            .into_iter()
                            .rev()
                            .map(|v| Work::Cast(Some(layer.clone()), v)),
                    );
                }
            }
            Work::Finish(element, start) => {
                let items = if start == 0 {
                    std::mem::take(&mut results)
                } else {
                    results.split_off(start)
                };
                let handle = frame
                    .named_array(element, vec![items.len()], items)
                    .map_err(|_| unsupported())?;
                results.push(Value::Object(handle));
            }
        }
    }
    results.pop().ok_or_else(unsupported)
}

pub(super) fn new_array(
    frame: &mut Frame<'_>,
    name: &str,
    args: &[Value],
    span: Span,
) -> Result<Value, Error> {
    let unsupported = || Error::Unsupported(span);
    let canonical = type_name(name).ok_or_else(unsupported)?;
    let mut next = array_element(&canonical, span)?;
    let mut dims = args;
    let mut layers = Vec::new();
    let mut heap = frame
        .execution_limits()
        .heap_bytes
        .map(|_| frame.heap_usage());
    let mut parents = 1usize;
    let mut total = 0usize;
    while !dims.is_empty() {
        let (layer, rank) = next.ok_or_else(unsupported)?;
        next = layer.peel();
        // CLR's multiple-length jagged overloads only traverse vectors.
        if rank > 1 && (!layers.is_empty() || dims.len() != rank) {
            return Err(unsupported());
        }
        let (lengths, rest) = dims.split_at_checked(rank).ok_or_else(unsupported)?;
        let lengths = lengths
            .iter()
            .map(|v| usize::try_from(v.integer_as::<i32>()?).ok())
            .collect::<Option<Vec<_>>>()
            .ok_or_else(unsupported)?;
        let len = lengths
            .iter()
            .copied()
            .try_fold(1usize, usize::checked_mul)
            .ok_or_else(unsupported)?;
        if lengths.iter().any(|&n| n > pwsh_runtime::Array::MAX_LENGTH) {
            return Err(unsupported());
        }
        if parents != 0 {
            limits::collection(frame, len, span)?;
        }
        if let Some(usage) = &mut heap {
            layer.project_arrays(usage, rank, len, parents);
        }
        layers.push((layer, lengths, parents, len));
        limits::total(
            frame,
            total.saturating_add(parents.saturating_mul(len)),
            span,
        )?;
        parents = parents.checked_mul(len).ok_or_else(unsupported)?;
        total = total.checked_add(parents).ok_or_else(unsupported)?;
        dims = rest;
    }
    // Each inner array occupies a slot, including every empty child in
    // e.g. new(n,0). The default value is immutable and shared across leaves.
    let (element, ..) = layers.last().ok_or_else(unsupported)?;
    let default = Value::default_for(element.as_str()).ok_or_else(unsupported)?;
    if let Some(mut usage) = heap {
        if parents != 0 {
            usage.value(&default);
        }
        limits::heap_total(frame, usage.bytes(), span)?;
    }
    // A jagged constructor with multiple lengths creates distinct inner
    // arrays, whereas [int[][]]::new(n) leaves n null references.
    let mut children: Option<std::vec::IntoIter<Value>> = None;
    for (element, dimensions, parents, len) in layers.into_iter().rev() {
        let mut arrays = Vec::new();
        arrays
            .try_reserve_exact(parents)
            .map_err(|_| unsupported())?;
        for _ in 0..parents {
            let mut items = Vec::new();
            items.try_reserve_exact(len).map_err(|_| unsupported())?;
            match &mut children {
                Some(children) => items.extend(children.take(len)),
                None => items.resize(len, default.clone()),
            }
            let h = frame
                .named_array(element.clone(), dimensions.clone(), items)
                .map_err(|_| unsupported())?;
            arrays.push(Value::Object(h));
        }
        children = Some(arrays.into_iter());
    }
    children
        .and_then(|mut items| items.next())
        .ok_or_else(unsupported)
}

fn subscript(index: &Value) -> Option<i32> {
    if *index == Value::Null {
        return None;
    }
    index.integer_as()
}

fn position(length: usize, n: i32) -> Option<usize> {
    if n < 0 {
        length.checked_sub(n.unsigned_abs() as usize)
    } else {
        ((n as usize) < length).then_some(n as usize)
    }
}

fn coordinates(indices: &[Value], rank: usize, span: Span) -> Result<Vec<i32>, Error> {
    if indices.len() != rank {
        return Err(Error::Unsupported(span));
    }
    indices
        .iter()
        .map(subscript)
        .collect::<Option<_>>()
        .ok_or(Error::Unsupported(span))
}

pub(super) fn index(
    frame: &mut Frame<'_>,
    target: &Value,
    key: Value,
    span: Span,
) -> Result<Value, Error> {
    let unsupported = || Error::Unsupported(span);
    // A one-item slice is still an Object[], unlike a single scalar index.
    let slice = matches!(key, Value::Object(h) if matches!(frame.inspect(h), Ok(Object::Array(_) | Object::View(_) | Object::List(_) | Object::StringCollection(_))));
    let indices = enumerable(frame, key, span)?;
    let object = match target {
        Value::Object(h) => Some(frame.inspect(*h).map_err(|_| unsupported())?),
        Value::Null | Value::AutomationNull => {
            return Err(Error::Invocation {
                span,
                id: "NullArray",
                message: "Cannot index into a null array.".into(),
            });
        }
        _ => None,
    };
    if let Value::Object(h) = target
        && matches!(
            object,
            Some(
                Object::List(_)
                    | Object::View(pwsh_runtime::DictionaryView {
                        kind: pwsh_runtime::ViewKind::Entries,
                        ..
                    })
            )
        )
    {
        // IList slices index each element independently. Missing positions
        // and invalidated range getters yield null without enumeration.
        let count = frame.list_count(*h).unwrap_or(0);
        if slice {
            limits::array::<Value>(frame, indices.len(), span)?;
            if frame.execution_limits().heap_bytes.is_some() && count != 0 {
                // A SyncRoot read can lazily box entries. Reserve their
                // identities and the result together before the first read.
                let mut selected = Vec::new();
                for key in &indices {
                    if let Some(i) = position(count, subscript(key).ok_or_else(unsupported)?) {
                        selected.push(i);
                    }
                }
                let growth = frame
                    .list_slice_growth_bytes(*h, &selected)
                    .map_err(|_| unsupported())?;
                limits::heap(
                    frame,
                    growth.saturating_add(Array::allocation_bytes("Object", 1, indices.len())),
                    span,
                )?;
            }
        }
        let mut values = Vec::with_capacity(indices.len());
        for key in indices {
            let n = subscript(&key).ok_or_else(unsupported)?;
            let value = match position(count, n) {
                Some(i) => {
                    if !slice && frame.execution_limits().heap_bytes.is_some() {
                        let growth = frame
                            .list_item_growth_bytes(*h, i)
                            .map_err(|_| unsupported())?;
                        limits::heap(frame, growth, span)?;
                    }
                    frame.list_item(*h, i).map_err(|_| unsupported())?
                }
                None => Value::Null,
            };
            if !slice {
                return Ok(value);
            }
            values.push(value);
        }
        return frame
            .array(values)
            .map(Value::Object)
            .map_err(|_| unsupported());
    }
    if matches!(object, Some(Object::View(_))) {
        let entries = enumerable(frame, target.clone(), span)?;
        let mut budget = slice
            .then(|| crate::operators::ArrayBudget::new(frame, "Object", span))
            .transpose()?;
        let mut values = Vec::new();
        for key in indices {
            let n = subscript(&key).ok_or_else(unsupported)?;
            if let Some(i) = position(entries.len(), n) {
                if let Some(budget) = &mut budget {
                    budget.check(frame, values.len() + 1)?;
                }
                values.push(entries[i].clone())
            }
        }
        if !slice {
            return Ok(values.pop().unwrap_or(Value::Null));
        }
        return frame
            .array(values)
            .map(Value::Object)
            .map_err(|_| unsupported());
    }
    let text = Utf16::string(target);
    let mut output = Vec::new();
    if let Some(Object::Array(array)) = object
        && array.dimensions().len() > 1
    {
        let element = |indices: &[Value]| -> Result<Value, Error> {
            let coords = coordinates(indices, array.dimensions().len(), span)?;
            Ok(array
                .offset(&coords)
                .map_or(Value::Null, |i| array[i].clone()))
        };
        // A flat index list addresses a single rectangular element. A list
        // of coordinate arrays selects one result per coordinate.
        if !matches!(indices.first(), Some(Value::Object(_))) {
            return element(&indices);
        }
        limits::array::<Value>(frame, indices.len(), span)?;
        for coords in indices {
            let Value::Object(h) = coords else {
                return Err(unsupported());
            };
            let Object::Array(coords) = frame.inspect(h).map_err(|_| unsupported())? else {
                return Err(unsupported());
            };
            output.push(element(coords)?);
        }
    } else {
        let mut budget = slice
            .then(|| crate::operators::ArrayBudget::new(frame, "Object", span))
            .transpose()?;
        for key in &indices {
            let n = || subscript(key).ok_or_else(unsupported);
            let value = match object {
                Some(Object::Array(array)) => array.offset(&[n()?]).map(|i| array[i].clone()),
                Some(Object::Dictionary(map)) => Some(match key {
                    Value::String(s) => map.get(s).cloned().unwrap_or(Value::Null),
                    Value::Int32(i) if map.order() == Order::Ordered => {
                        position(map.entries().count(), *i)
                            .and_then(|i| map.entries().nth(i).map(|(_, v)| v.clone()))
                            .unwrap_or(Value::Null)
                    }
                    Value::Null => return Err(unsupported()),
                    _ => map.get_key(frame.key(key)).cloned().unwrap_or(Value::Null),
                }),
                // Unlike a CLR array slice, a collection indexer keeps a null
                // placeholder for each out-of-range position.
                Some(Object::StringCollection(items)) => Some(
                    position(items.len(), n()?).map_or(Value::Null, |i| items[i].clone().into()),
                ),
                _ if let Some(chars) = &text => {
                    position(chars.len(), n()?).map(|i| Value::Char(chars[i]))
                }
                _ => position(1, n()?).map(|_| target.clone()),
            };
            if let Some(value) = value {
                if let Some(budget) = &mut budget {
                    budget.check(frame, output.len() + 1)?;
                }
                output.push(value);
            }
        }
        if !slice {
            return Ok(output.pop().unwrap_or(Value::Null));
        }
    }
    frame
        .array(output)
        .map(Value::Object)
        .map_err(|_| unsupported())
}

pub(super) fn read_only(span: Span) -> Error {
    Error::Invocation {
        span,
        id: "System.NotSupportedException",
        message: "The OrderedDictionary is read-only and cannot be modified.".into(),
    }
}

pub(super) fn set_index(
    frame: &mut Frame<'_>,
    target: &Value,
    key: Value,
    value: Value,
    span: Span,
) -> Result<(), Error> {
    let unsupported = || Error::Unsupported(span);
    let Value::Object(h) = target else {
        return Err(unsupported());
    };
    match frame.inspect(*h).map_err(|_| unsupported())? {
        Object::Array(array) => {
            let rank = array.dimensions().len();
            let coords = if rank == 1 {
                vec![subscript(&key).ok_or_else(unsupported)?]
            } else {
                let Value::Object(h) = key else {
                    return Err(unsupported());
                };
                let Object::Array(coords) = frame.inspect(h).map_err(|_| unsupported())? else {
                    return Err(unsupported());
                };
                coordinates(coords, rank, span)?
            };
            let index = array.offset(&coords).ok_or_else(unsupported)?;
            // Interface and base-class slots can store a boxed value as is.
            // Concrete slots still require PowerShell conversion (in
            // particular, a null assigned to a string becomes empty).
            let element = array.element_type();
            let boxed = matches!(element, "ValueType" | "Enum" | "Array")
                || pwsh_runtime::TypeId::find(element)
                    .is_some_and(pwsh_runtime::TypeId::is_interface);
            if array.element_signature().is_some()
                || (boxed && frame.validate_element(element, &value).is_ok())
            {
                return frame
                    .replace(*h, index, value)
                    .map_err(|_| Error::Invocation {
                        span,
                        id: "InvalidCastException",
                        message: "Object cannot be stored in an array of this type.".into(),
                    });
            }
            let element = element.to_owned();
            let value = convert(frame, &element, value, span)?;
            frame.replace(*h, index, value).map_err(|_| unsupported())
        }
        Object::StringCollection(items) => {
            let index = position(items.len(), subscript(&key).ok_or_else(unsupported)?)
                .ok_or_else(unsupported)?;
            let text = bind_string(frame, &value, span)?.ok_or_else(unsupported)?;
            limits::value(frame, &Value::from(text.clone()), span)?;
            frame
                .replace_string(*h, index, text)
                .map_err(|_| unsupported())
        }
        Object::List(_)
        | Object::View(pwsh_runtime::DictionaryView {
            kind: pwsh_runtime::ViewKind::Entries,
            ..
        }) => {
            let i = position(
                frame.list_count(*h).map_err(|_| unsupported())?,
                subscript(&key).ok_or_else(unsupported)?,
            )
            .ok_or_else(unsupported)?;
            crate::members::invoke(
                frame,
                target.clone(),
                "set_Item",
                &[Value::Int32(i as i32), value],
                span,
            )
            .map(|_| ())
        }
        Object::Dictionary(map) => {
            if frame.is_read_only(*h) {
                return Err(read_only(span));
            }
            if let Value::Int32(i) = key
                && map.order() == Order::Ordered
            {
                if frame.execution_limits().heap_bytes.is_some()
                    && (i as usize) < map.entries().len()
                {
                    let growth = frame
                        .dictionary_index_heap_growth(*h, i as usize, true)
                        .map_err(|_| unsupported())?;
                    limits::heap(frame, growth, span)?;
                }
                frame
                    .set_key_at(*h, i as usize, value)
                    .map_err(|_| Error::Invocation {
                        span,
                        id: "System.ArgumentOutOfRangeException",
                        message: ORDERED_SET_RANGE.into(),
                    })
            } else if let Some(n) = map.invalid_ordered_capacity() {
                Err(Error::Invocation {
                    span,
                    id: "System.ArgumentOutOfRangeException",
                    message: capacity_error(n),
                })
            } else {
                if !matches!(key, Value::Null | Value::AutomationNull) {
                    if map.get_key(frame.key(&key)).is_none() {
                        limits::dictionary_key_insert(frame, map, &key, span)?;
                    } else if frame.execution_limits().heap_bytes.is_some() {
                        limits::heap(frame, map.replacement_heap_growth(frame.key(&key)), span)?;
                    }
                }
                frame.set_key(*h, key, value).map_err(|e| {
                    if e == pwsh_runtime::Error::IndexOutOfBounds {
                        Error::Invocation {
                            span,
                            id: "System.ArgumentOutOfRangeException",
                            message: ORDERED_ITEM_RANGE.into(),
                        }
                    } else {
                        unsupported()
                    }
                })
            }
        }
        _ => Err(unsupported()),
    }
}

fn members_string(
    frame: &mut Frame<'_>,
    value: &Value,
    span: Span,
) -> Result<Option<String>, Error> {
    match crate::members::invoke(frame, value.clone(), "ToString", &[], span) {
        Ok(Some(Value::String(s))) => Ok(Some(s.to_string())),
        Err(e @ Error::ResourceLimit { .. }) => Err(e),
        _ => Ok(None),
    }
}

#[cfg(test)]
mod argument_tests {
    use super::*;

    #[test]
    fn checked_arguments_round_before_narrowing_and_preserve_raw_chars() {
        assert_eq!(Value::Double(254.5).integer_as::<u8>(), Some(254));
        assert_eq!(Value::Double(255.5).integer_as::<u8>(), None);
        assert_eq!(Value::Int32(-1).integer_as::<u32>(), None);
        assert_eq!(Value::UInt64(u64::MAX).integer_as::<i64>(), None);
        assert_eq!(Value::UInt64(u64::MAX).integer_as::<u64>(), Some(u64::MAX));
        assert_eq!(Value::Utf16([0xdfff].into()).code_unit(), Ok(0xdfff));
        assert!(Value::String("💡".into()).code_unit().is_err());
        assert!(Value::Double(65.0).code_unit().is_err());
    }
}

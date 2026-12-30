//! Resolve generated CLR parameter lists without reparsing display strings.
//! Argument conversion happens after selection. In particular we must not
//! mutate a reference or a borrowed span while considering other candidates.
use super::catalog::Operation;
use super::*;
use smallvec::SmallVec;
use std::cell::OnceCell;
use std::cmp::Ordering;

#[cfg(test)]
thread_local! {
    static CLASSIFICATIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(super) use super::catalog::Param;

#[derive(Debug)]
pub(super) struct Overload {
    pub params: &'static [Param],
    pub required: usize,
    pub variadic: bool,
}

impl Overload {
    pub fn accepts(&self, count: usize) -> bool {
        count >= self.required && (self.variadic || count <= self.params.len())
    }

    fn parameter(&self, i: usize, actual: Param, argc: usize) -> Param {
        if !self.variadic || i < self.required {
            return self.params[i];
        }
        let array = self.params[self.required];
        let element = array.element().expect("generated ParamArray element");
        if argc == self.params.len() && array.rank(actual) >= element.rank(actual) {
            array
        } else {
            element
        }
    }
}

trait Parameter {
    fn actual(frame: &Frame<'_>, v: &Value) -> Self;
    fn effective_element(self, frame: &Frame<'_>, arg: &Value) -> Option<Param>;
    fn element(self) -> Option<Param>;
    fn rank(self, source: Param) -> u16;
}

impl Parameter for Param {
    fn actual(frame: &Frame<'_>, v: &Value) -> Self {
        #[cfg(test)]
        CLASSIFICATIONS.set(CLASSIFICATIONS.get() + 1);
        use Param::*;
        match v {
            Value::Null | Value::AutomationNull => Null,
            // Adapter.GetObjectType treats the explicit CLR null string as String.
            Value::NullString => String,
            Value::DateOnly(_) => DateOnly,
            Value::TimeOnly(_) => TimeOnly,
            Value::String(_) | Value::Utf16(_) => String,
            Value::Type(_) | Value::TypeSignature(_) => RuntimeType,
            Value::DateTime(_) => DateTime,
            Value::TimeSpan(_) => TimeSpan,
            Value::CultureComponent(c) if c.type_name == "NumberFormatInfo" => NumberFormatInfo,
            Value::CultureComponent(c) if c.type_name == "DateTimeFormatInfo" => DateTimeFormatInfo,
            Value::Metadata(m) => match m.type_name.as_ref() {
                "System.Reflection.BindingFlags" => BindingFlags,
                "System.Reflection.MemberTypes" => MemberTypes,
                "System.Reflection.CallingConventions" => CallingConventions,
                _ => MemberInfo,
            },
            Value::Culture(_) => Culture,
            Value::Comparer(_) => StringComparer,
            Value::Rune(_) => Rune,
            Value::StreamingContext(_) => StreamingContext,
            Value::Boolean(_) => Bool,
            Value::Char(_) => Char,
            Value::Byte(_) => Byte,
            Value::SByte(_) => SByte,
            Value::Int16(_) => Short,
            Value::UInt16(_) => UShort,
            Value::Int32(_) => Int,
            Value::UInt32(_) => UInt,
            Value::Int64(_) => Long,
            Value::UInt64(_) => ULong,
            Value::Decimal(_) => Decimal,
            Value::Double(_) => Double,
            Value::Single(_) => Float,
            Value::Enum(pwsh_runtime::EnumValue::TypeCode(_)) => TypeCode,
            Value::Enum(pwsh_runtime::EnumValue::StringComparison(_)) => StringComparison,
            Value::Enum(pwsh_runtime::EnumValue::StringSplitOptions(_)) => StringSplitOptions,
            Value::Enum(
                pwsh_runtime::EnumValue::NormalizationForm(_)
                | pwsh_runtime::EnumValue::UninitializedNormalizationForm,
            ) => NormalizationForm,
            Value::Enum(pwsh_runtime::EnumValue::BindingFlags(_)) => BindingFlags,
            Value::Enum(pwsh_runtime::EnumValue::MemberTypes(_)) => MemberTypes,
            Value::Enum(pwsh_runtime::EnumValue::CallingConventions(_)) => CallingConventions,
            Value::Enum(_) => Enum,
            Value::Object(h) => match frame.inspect(*h) {
                Ok(o) => match o {
                    pwsh_runtime::Object::Array(a) if a.dimensions().len() == 1 => {
                        match a.element_type() {
                            "Int32" => IntArray,
                            "Int64" => LongArray,
                            "Byte" => ByteArray,
                            "Char" => CharArray,
                            "String" => StringArray,
                            "Object" => ObjectArray,
                            "Type" => TypeArray,
                            _ => Array,
                        }
                    }
                    pwsh_runtime::Object::Array(_) => Array,
                    pwsh_runtime::Object::SerializationInfo(_) => SerializationInfo,
                    pwsh_runtime::Object::Context(_) => StreamingContext,
                    pwsh_runtime::Object::Reference(_) => Reference,
                    pwsh_runtime::Object::List(_) => ArrayList,
                    pwsh_runtime::Object::StringCollection(_) => StringCollection,
                    pwsh_runtime::Object::Entry(_) => DictionaryEntry,
                    pwsh_runtime::Object::Dictionary(d) if d.order() == Order::Ordered => {
                        OrderedDictionary
                    }
                    pwsh_runtime::Object::Dictionary(_) => Hashtable,
                    pwsh_runtime::Object::View(_) => ICollection,
                    _ => Object,
                },
                Err(_) => Object,
            },
            _ => Object,
        }
    }
    // A homogeneous Object[] has an effective element type when two
    // unrelated array conversions compete. Inspect only the top level.
    fn effective_element(self, frame: &Frame<'_>, arg: &Value) -> Option<Param> {
        if self == Param::ObjectArray
            && let Value::Object(h) = arg
            && let Ok(Object::Array(items)) = frame.inspect(*h)
            && let Some((first, rest)) = items.split_first()
        {
            let ty = Param::actual(frame, first);
            if ty != Self::Null && rest.iter().all(|v| Param::actual(frame, v) == ty) {
                return Some(ty);
            }
        }
        self.element()
    }

    fn element(self) -> Option<Param> {
        use Param::*;
        Some(match self {
            IntArray => Int,
            LongArray => Long,
            CharArray => Char,
            ByteArray => Byte,
            StringArray => String,
            TypeArray => Type,
            ObjectArray => Object,
            _ => return None,
        })
    }

    fn rank(self, source: Param) -> u16 {
        use Param::*;
        match (source, self) {
            // Casting to a byref-like target is available at a compiled
            // call site. The bound adapter diagnoses it during marshalling.
            (CharArray, CharSpan | ReadChars) | (ByteArray, ByteSpan) | (String, ReadChars) => {
                catalog::IMPLICIT_CAST
            }
            _ => catalog::RANKS[source as usize][self as usize],
        }
    }
}

/// Metadata lasts for one resolution. A reference can change between calls,
/// so its current referent and any inferred array element stay local too.
struct Argument<'a> {
    value: &'a Value,
    actual: Param,
    referent: Option<Param>,
    constraint: Option<Param>,
    element: OnceCell<Option<Param>>,
}

impl<'a> Argument<'a> {
    fn new(frame: &Frame<'_>, value: &'a Value) -> Self {
        let actual = Param::actual(frame, value);
        let referent = match value {
            Value::Object(h) if actual == Param::Reference => frame
                .reference_value(*h)
                .ok()
                .map(|value| Param::actual(frame, value)),
            _ => None,
        };
        Self {
            value,
            actual,
            referent,
            constraint: None,
            element: OnceCell::new(),
        }
    }

    fn conversion(&self, target: Param) -> u16 {
        use Param::*;
        match target {
            RefDateOnly | RefInt | RefObject | RefTimeOnly => {
                target.rank(self.referent.unwrap_or(self.actual))
            }
            _ => target.rank(self.actual),
        }
    }

    // Inspect a homogeneous Object[] only for competing array conversions,
    // even if several overloads tie on it.
    fn element(&self, frame: &Frame<'_>) -> Option<Param> {
        *self
            .element
            .get_or_init(|| self.actual.effective_element(frame, self.value))
    }

    fn constrain(&mut self, ast: &pwsh_ast::Ast, id: pwsh_ast::NodeId) {
        if let pwsh_ast::Node::ConvertExpression {
            type_constraint, ..
        } = &ast[id]
            && let pwsh_ast::Node::TypeConstraint { type_name } = &ast[*type_constraint]
        {
            // An explicit [object] cast constrains the signature even though
            // its operand retains the original CLR runtime type.
            let name: &str = &type_name.full_name;
            let name = name
                .split_once('.')
                .filter(|(prefix, _)| prefix.eq_ignore_ascii_case("system"))
                .map_or(name, |(_, suffix)| suffix);
            self.constraint = Some(match name {
                n if n.eq_ignore_ascii_case("object") => Param::Object,
                n if n.eq_ignore_ascii_case("object[]") => Param::ObjectArray,
                n if n.eq_ignore_ascii_case("array") => Param::Array,
                n if n.eq_ignore_ascii_case("type") => Param::Type,
                _ => self.actual,
            });
        }
    }
}

// Compare as in PowerShell 7.7.1 Adapter.CompareOverloadCandidates. Each
// argument votes on the better conversion, weighted by position. The
// magnitude of a rank difference does not change the weight of the vote.
fn preference(frame: &Frame<'_>, args: &[Argument<'_>], a: &Overload, b: &Overload) -> Ordering {
    let mut score = 0i64;
    let mut specificity = 0i64;
    let mut different = false;
    for (i, arg) in args.iter().enumerate() {
        let src = arg.actual;
        let x = a.parameter(i, src, args.len());
        let y = b.parameter(i, src, args.len());
        if x == y {
            continue;
        }
        different = true;
        let weight = (args.len() - i) as i64;
        let rx = arg.conversion(x);
        let ry = arg.conversion(y);
        let mut vote = rx.cmp(&ry);
        if rx == catalog::UNRELATED_ARRAYS
            && ry == rx
            && let Some(element) = arg.element(frame)
            && let (Some(left), Some(right)) = (x.element(), y.element())
        {
            vote = left.rank(element).cmp(&right.rank(element));
        }
        score += weight * vote as i64;
        if rx.min(ry) >= catalog::NULL_TO_VALUE
            && (rx >= catalog::NUMERIC_IMPLICIT) == (ry >= catalog::NUMERIC_IMPLICIT)
        {
            let direction = if rx >= catalog::NUMERIC_IMPLICIT {
                1
            } else {
                -1
            };
            specificity += direction * weight * y.rank(x).cmp(&x.rank(y)) as i64;
        }
    }
    let order = score.cmp(&0).then(specificity.cmp(&0));
    if order != Ordering::Equal || different {
        return order;
    }
    // For equal effective parameter lists prefer a fixed arity over
    // expanding params, then the fewest omitted optional arguments.
    let expanded = |o: &Overload| {
        o.variadic
            && (args.len() != o.params.len()
                || o.parameter(o.required, args[o.required].actual, args.len())
                    != o.params[o.required])
    };
    match (expanded(a), expanded(b)) {
        // With identical expanded parameter lists the later candidate
        // wins a tie. In particular GetValue() binds an empty index list.
        (true, true) => a.params.len().cmp(&b.params.len()).then(Ordering::Greater),
        (false, false) => b.params.len().cmp(&a.params.len()),
        (x, y) => y.cmp(&x),
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Failure {
    Missing,
    Ambiguous,
}

impl Failure {
    pub fn message(self, name: &str, count: usize) -> String {
        match self {
            Self::Missing => invoke::count_error(name, count),
            Self::Ambiguous => format!(
                r#"Multiple ambiguous overloads found for "{name}" and the argument count: "{count}"."#
            ),
        }
    }
}

/// Array accessors have an index for each dimension, synthesized by the
/// CLR at type creation. Their displayed sample signatures have rank one.
pub(super) fn select(
    frame: &Frame<'_>,
    receiver: &Value,
    method: &Member,
    args: &[Value],
    syntax: Option<(&pwsh_ast::Ast, &[pwsh_ast::NodeId])>,
) -> Result<&'static Overload, Failure> {
    if matches!(
        method.operation,
        Operation::Get | Operation::Set | Operation::Address
    ) && let Value::Object(h) = *receiver
        && let Ok(Object::Array(a)) = frame.inspect(h)
    {
        return (args.len()
            == a.dimensions().len() + usize::from(method.operation == Operation::Set))
        .then(|| &method.overloads[0])
        .ok_or(Failure::Missing);
    }
    choose_constrained(frame, method, args, syntax)
}

pub(super) fn choose(
    frame: &Frame<'_>,
    method: &Member,
    args: &[Value],
) -> Result<&'static Overload, Failure> {
    choose_constrained(frame, method, args, None)
}

fn choose_constrained(
    frame: &Frame<'_>,
    method: &Member,
    args: &[Value],
    syntax: Option<(&pwsh_ast::Ast, &[pwsh_ast::NodeId])>,
) -> Result<&'static Overload, Failure> {
    let mut best = None;
    let mut ambiguous = false;
    let mut constrained = false;
    let argc = args.len();
    let mut candidates = method.overloads.iter().filter(|o| o.accepts(argc));
    let first = candidates.next().ok_or(Failure::Missing)?;
    // A sole non-variadic declaration uses the parameter marshaller's
    // diagnostics even when a value has no conversion.
    if method.overloads.len() == 1 && !first.variadic && args.len() == first.params.len() {
        return Ok(first);
    }
    let mut args: SmallVec<[Argument<'_>; 6]> =
        args.iter().map(|v| Argument::new(frame, v)).collect();
    if method.overloads.len() > 1
        && let Some((ast, ids)) = syntax
    {
        for (arg, &id) in args.iter_mut().zip(ids) {
            arg.constrain(ast, id);
        }
    }

    for candidate in std::iter::once(first).chain(candidates) {
        if args
            .iter()
            .enumerate()
            .any(|(i, arg)| arg.conversion(candidate.parameter(i, arg.actual, argc)) == 0)
        {
            continue;
        }
        // Direct casts constrain viable candidates. When no signature
        // satisfies every cast, rank the entire viable set instead.
        let exact = args.iter().enumerate().all(|(i, arg)| {
            arg.constraint
                .is_none_or(|ty| candidate.params.get(i) == Some(&ty))
        });
        if constrained && !exact {
            continue;
        }
        if !constrained && exact {
            best = None;
            constrained = true;
        }
        match best.map(|other| preference(frame, &args, candidate, other)) {
            None | Some(Ordering::Greater) => {
                best = Some(candidate);
                ambiguous = false;
            }
            // An interface declaration may repeat a public signature
            // without its defaults. It is the same invocation target.
            Some(Ordering::Equal) if best.is_some_and(|o| o.params == candidate.params) => {}
            Some(Ordering::Equal) => ambiguous = true,
            Some(Ordering::Less) => {}
        }
    }
    if ambiguous {
        return Err(Failure::Ambiguous);
    }
    best.ok_or(Failure::Missing)
}

pub(super) struct Call<'a> {
    pub method: &'a Member,
    pub overload: &'a Overload,
    pub args: &'a [Value],
    pub span: Span,
    pub bound: bool,
    pub exception: &'a dyn Fn(&'static str, String) -> Error,
}

impl Call<'_> {
    pub fn missing(&self) -> Error {
        Error::Invocation {
            span: self.span,
            id: "MethodCountCouldNotFindBest",
            message: invoke::count_error(self.method.operation.name(), self.args.len()),
        }
    }
    pub fn null(&self, name: &str) -> Error {
        (self.exception)(
            "ArgumentNullException",
            format!("Value cannot be null. (Parameter '{name}')"),
        )
    }
    pub fn text(
        &self,
        frame: &mut Frame<'_>,
        v: &Value,
        name: &str,
    ) -> Result<pwsh_runtime::ClrString, Error> {
        match crate::data::bind_string(frame, v, self.span)?.ok_or_else(|| self.missing())? {
            pwsh_runtime::ClrString::Null => Err(self.null(name)),
            text => Ok(text),
        }
    }
    pub fn type_argument(
        &self,
        frame: &Frame<'_>,
        value: &Value,
        index: usize,
    ) -> Result<pwsh_runtime::TypeRef, Error> {
        if let Ok(ty) = pwsh_runtime::TypeRef::try_from(value) {
            return Ok(ty);
        }
        if value == &Value::Null {
            return Err(self.null("type"));
        }
        let text = diagnostic_text(frame, value, self.span);
        if let Ok(value) = types::literal(&text, self.span)
            && let Ok(ty) = pwsh_runtime::TypeRef::try_from(value)
        {
            return Ok(ty);
        }
        let from = type_name(frame, value, self.span)?;
        let parameter = if self.bound {
            index.to_string()
        } else {
            "type".into()
        };
        Err(Error::Invocation {
            span: self.span,
            id: "MethodArgumentConversionInvalidCastArgument",
            message: format!(
                r#"Cannot convert argument "{parameter}", with value: "{text}", for "{}" to type "System.Type": "Cannot convert the "{text}" value of type "{from}" to type "System.Type".""#,
                self.method.operation.name()
            ),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Param::*;
    use pwsh_runtime::Session;

    #[test]
    fn repeated_candidate_comparisons_share_argument_types() {
        let mut session = Session::default();
        let mut frame = session.frame();
        let index = catalog::lookup(Receiver::String, "INDEXOF").unwrap();
        CLASSIFICATIONS.set(0);
        choose(&frame, index, &[string("x"), Value::Int32(0)]).unwrap();
        assert_eq!(CLASSIFICATIONS.get(), 2);

        let array = Value::Object(frame.array(vec![Value::Int32(1), Value::Int32(2)]).unwrap());
        CLASSIFICATIONS.set(0);
        let arg = Argument::new(&frame, &array);
        assert_eq!(CLASSIFICATIONS.get(), 1);
        for _ in 0..3 {
            assert_eq!(arg.element(&frame), Some(Int));
        }
        assert_eq!(CLASSIFICATIONS.get(), 3);
    }

    #[test]
    fn reference_metadata_expires_at_the_call_boundary() {
        let mut session = Session::default();
        let mut frame = session.frame();
        let cell = frame.reference(Value::Int32(1)).unwrap();
        let value = Value::Object(cell);
        CLASSIFICATIONS.set(0);
        let arg = Argument::new(&frame, &value);
        assert_eq!(arg.conversion(RefInt), RefInt.rank(Int));
        assert_eq!(arg.conversion(RefObject), RefObject.rank(Int));
        assert_eq!(CLASSIFICATIONS.get(), 2);
        frame.set_reference(cell, string("updated")).unwrap();
        assert_eq!(Argument::new(&frame, &value).referent, Some(String));
    }

    #[test]
    fn ranking_selects_typed_signatures_before_any_marshalling() {
        let mut session = Session::default();
        let mut frame = session.frame();
        let typed = frame
            .typed_array("Int64", vec![1], vec![Value::Int64(0)])
            .unwrap();
        let homogeneous = frame.array(vec![Value::Int32(1), Value::Int32(2)]).unwrap();
        let mixed = frame.array(vec![Value::Int32(1), Value::Int64(2)]).unwrap();
        let selected = |kind, key, args: &[Value]| {
            choose(&frame, catalog::lookup(kind, key).unwrap(), args).map(|o| o.params)
        };
        let id = Value::Int32(1);
        let value = string("1");
        assert_eq!(
            selected(
                Receiver::Converter,
                "CONVERT",
                &[
                    id.clone(),
                    Value::from(pwsh_runtime::enums::TypeCode::Int32)
                ]
            )
            .unwrap(),
            [Object, TypeCode]
        );
        assert_eq!(
            selected(Receiver::Converter, "CONVERT", &[id.clone(), string("int")]).unwrap(),
            [Object, Type]
        );
        assert_eq!(
            selected(
                Receiver::Converter,
                "CONVERT",
                &[id.clone(), Value::Boolean(true)]
            ),
            Err(Failure::Ambiguous)
        );
        assert_eq!(
            selected(
                Receiver::String,
                "INDEXOF",
                &[
                    value.clone(),
                    Value::from(pwsh_runtime::enums::StringComparison::Ordinal)
                ]
            )
            .unwrap(),
            [String, StringComparison]
        );
        assert_eq!(
            selected(
                Receiver::String,
                "INDEXOF",
                &[value.clone(), string("Ordinal")]
            )
            .unwrap(),
            [String, Int]
        );
        assert_eq!(
            selected(Receiver::String, "REPLACE", &[id.clone(), value.clone()]).unwrap(),
            [String, String]
        );
        assert_eq!(
            selected(Receiver::String, "REPLACE", &[id.clone(), id.clone()]).unwrap(),
            [Char, Char]
        );
        assert_eq!(
            selected(
                Receiver::String,
                "REPLACE",
                &[value.clone(), Value::Char(98)]
            )
            .unwrap(),
            [String, String]
        );
        assert_eq!(
            selected(Receiver::Array, "GETVALUE", &[Value::Object(typed)]).unwrap(),
            [LongArray]
        );
        assert_eq!(
            selected(Receiver::Array, "GETVALUE", &[Value::Object(homogeneous)]).unwrap(),
            [IntArray]
        );
        assert_eq!(
            selected(Receiver::Array, "GETVALUE", &[Value::Object(mixed)]),
            Err(Failure::Ambiguous)
        );
        assert_eq!(
            selected(
                Receiver::Array,
                "GETVALUE",
                &[id.clone(), id.clone(), id.clone(), id]
            )
            .unwrap(),
            [IntArray]
        );
        assert_eq!(
            selected(Receiver::String, "CONTAINS", &[Value::Boolean(true)]),
            Err(Failure::Ambiguous)
        );
    }
}

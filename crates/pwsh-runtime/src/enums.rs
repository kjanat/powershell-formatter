//! Value types for the native adapters. Numeric conversions validate each
//! enum's domain. CLR array copies can additionally carry unnamed bits.
use crate::Value;
use std::fmt;
use std::ops::BitOr;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InvalidEnum {
    pub name: &'static str,
    pub bits: i32,
}

impl fmt::Display for InvalidEnum {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} is not a valid {}", self.bits, self.name)
    }
}

impl std::error::Error for InvalidEnum {}

/// The numeric representation and named constants of a native enumeration.
pub trait NativeEnum: Copy + TryFrom<i32, Error = InvalidEnum> + Into<EnumValue> {
    const KIND: EnumKind;
    const NAME: &'static str;
    const NAMES: &'static [&'static str];
    const MEMBERS: &'static [(&'static str, i32)];
    fn bits(self) -> i32;

    fn name(self) -> Option<&'static str> {
        Self::MEMBERS
            .iter()
            .find_map(|(name, bits)| (*bits == self.bits()).then_some(*name))
    }

    fn named(name: &str) -> Option<Self> {
        let &(_, bits) = Self::MEMBERS
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))?;
        Self::try_from(bits).ok()
    }
}

macro_rules! closed {
    ($ty:ident, $name:literal, { $($variant:ident = $value:literal),+ $(,)? }) => {
        #[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
        #[repr(i32)]
        pub enum $ty { $($variant = $value),+ }
        impl NativeEnum for $ty {
            const KIND: EnumKind = EnumKind::$ty;
            const NAME: &'static str = $name;
            const NAMES: &'static [&'static str] = &[$(stringify!($variant)),+];
            const MEMBERS: &'static [(&'static str, i32)] = &[$((stringify!($variant), $value)),+];
            fn bits(self) -> i32 { self as i32 }
        }
        impl TryFrom<i32> for $ty {
            type Error = InvalidEnum;
            fn try_from(bits: i32) -> Result<Self, InvalidEnum> {
                match bits {
                    $($value => Ok(Self::$variant),)+
                    _ => Err(InvalidEnum { name: Self::NAME, bits }),
                }
            }
        }
    };
}

macro_rules! flags {
    ($ty:ident, $name:literal, { $($constant:ident: $variant:ident = $value:literal),+ $(,)? }) => {
        #[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
        pub struct $ty(i32);
        impl $ty {
            $(pub const $constant: Self = Self($value);)+
            const MASK: i32 = 0 $(| $value)+;
            pub const fn from_bits(bits: i32) -> Option<Self> {
                if bits & !Self::MASK == 0 { Some(Self(bits)) } else { None }
            }
            pub const fn intersection(self, other: Self) -> Self { Self(self.0 & other.0) }
            pub const fn union(self, other: Self) -> Self { Self(self.0 | other.0) }
            pub const fn without(self, other: Self) -> Self { Self(self.0 & !other.0) }
            pub const fn intersects(self, other: Self) -> bool { self.0 & other.0 != 0 }
            pub const fn contains(self, other: Self) -> bool {
                self.0 & other.0 == other.0
            }
        }
        impl NativeEnum for $ty {
            const KIND: EnumKind = EnumKind::$ty;
            const NAME: &'static str = $name;
            const NAMES: &'static [&'static str] = &[$(stringify!($variant)),+];
            const MEMBERS: &'static [(&'static str, i32)] = &[$((stringify!($variant), $value)),+];
            fn bits(self) -> i32 { self.0 }
        }
        impl TryFrom<i32> for $ty {
            type Error = InvalidEnum;
            fn try_from(bits: i32) -> Result<Self, InvalidEnum> {
                Self::from_bits(bits).ok_or(InvalidEnum { name: Self::NAME, bits })
            }
        }
        impl BitOr for $ty {
            type Output = Self;
            fn bitor(self, other: Self) -> Self { self.union(other) }
        }
    };
}

closed!(TypeCode, "System.TypeCode", {
    Empty = 0, Object = 1, DBNull = 2, Boolean = 3, Char = 4, SByte = 5,
    Byte = 6, Int16 = 7, UInt16 = 8, Int32 = 9, UInt32 = 10, Int64 = 11,
    UInt64 = 12, Single = 13, Double = 14, Decimal = 15, DateTime = 16, String = 18,
});
closed!(StringComparison, "System.StringComparison", {
    CurrentCulture = 0, CurrentCultureIgnoreCase = 1, InvariantCulture = 2,
    InvariantCultureIgnoreCase = 3, Ordinal = 4, OrdinalIgnoreCase = 5,
});
impl StringComparison {
    pub fn ignore_case(self) -> bool {
        matches!(
            self,
            Self::CurrentCultureIgnoreCase
                | Self::InvariantCultureIgnoreCase
                | Self::OrdinalIgnoreCase
        )
    }
    pub fn current(self) -> bool {
        matches!(self, Self::CurrentCulture | Self::CurrentCultureIgnoreCase)
    }
    pub fn ordinal(self) -> bool {
        matches!(self, Self::Ordinal | Self::OrdinalIgnoreCase)
    }
}
closed!(NormalizationForm, "System.Text.NormalizationForm", {
    FormC = 1, FormD = 2, FormKC = 5, FormKD = 6,
});
closed!(DayOfWeek, "System.DayOfWeek", {
    Sunday = 0, Monday = 1, Tuesday = 2, Wednesday = 3, Thursday = 4, Friday = 5, Saturday = 6,
});
closed!(DateTimeKind, "System.DateTimeKind", { Unspecified = 0, Utc = 1, Local = 2 });
closed!(ActionPreference, "System.Management.Automation.ActionPreference", {
    SilentlyContinue = 0, Stop = 1, Continue = 2, Inquire = 3, Ignore = 4, Suspend = 5, Break = 6,
});

flags!(StringSplitOptions, "System.StringSplitOptions", {
    NONE: None = 0, REMOVE_EMPTY_ENTRIES: RemoveEmptyEntries = 1, TRIM_ENTRIES: TrimEntries = 2,
});
flags!(CultureTypes, "System.Globalization.CultureTypes", {
    NEUTRAL: NeutralCultures = 1, SPECIFIC: SpecificCultures = 2,
    INSTALLED: InstalledWin32Cultures = 4, ALL: AllCultures = 7,
    USER_CUSTOM: UserCustomCulture = 8, REPLACEMENT: ReplacementCultures = 16,
    WINDOWS_ONLY: WindowsOnlyCultures = 32, FRAMEWORK: FrameworkCultures = 64,
});
flags!(CompareOptions, "System.Globalization.CompareOptions", {
    NONE: None = 0, IGNORE_CASE: IgnoreCase = 1, IGNORE_NON_SPACE: IgnoreNonSpace = 2,
    IGNORE_SYMBOLS: IgnoreSymbols = 4, IGNORE_KANA_TYPE: IgnoreKanaType = 8,
    IGNORE_WIDTH: IgnoreWidth = 16, NUMERIC_ORDERING: NumericOrdering = 32,
    ORDINAL_IGNORE_CASE: OrdinalIgnoreCase = 268435456, STRING_SORT: StringSort = 536870912,
    ORDINAL: Ordinal = 1073741824,
});
flags!(PSMemberTypes, "System.Management.Automation.PSMemberTypes", {
    ALIAS_PROPERTY: AliasProperty = 1, CODE_PROPERTY: CodeProperty = 2,
    PROPERTY: Property = 4, NOTE_PROPERTY: NoteProperty = 8, SCRIPT_PROPERTY: ScriptProperty = 16,
    PROPERTY_SET: PropertySet = 32, METHOD: Method = 64, CODE_METHOD: CodeMethod = 128,
    SCRIPT_METHOD: ScriptMethod = 256, METHODS: Methods = 448,
    PARAMETERIZED_PROPERTY: ParameterizedProperty = 512, MEMBER_SET: MemberSet = 1024,
    EVENT: Event = 2048, DYNAMIC: Dynamic = 4096, INFERRED_PROPERTY: InferredProperty = 8192,
    PROPERTIES: Properties = 8223, ALL: All = 16383,
});
flags!(StreamingContextStates, "System.Runtime.Serialization.StreamingContextStates", {
    CROSS_PROCESS: CrossProcess = 1, CROSS_MACHINE: CrossMachine = 2,
    FILE: File = 4, PERSISTENCE: Persistence = 8, REMOTING: Remoting = 16,
    OTHER: Other = 32, CLONE: Clone = 64, CROSS_APP_DOMAIN: CrossAppDomain = 128, ALL: All = 255,
});
flags!(BindingFlags, "System.Reflection.BindingFlags", {
    DEFAULT: Default = 0, IGNORE_CASE: IgnoreCase = 1, DECLARED_ONLY: DeclaredOnly = 2,
    INSTANCE: Instance = 4, STATIC: Static = 8, PUBLIC: Public = 16,
    NON_PUBLIC: NonPublic = 32, FLATTEN_HIERARCHY: FlattenHierarchy = 64,
    INVOKE_METHOD: InvokeMethod = 256, CREATE_INSTANCE: CreateInstance = 512,
    GET_FIELD: GetField = 1024, SET_FIELD: SetField = 2048, GET_PROPERTY: GetProperty = 4096,
    SET_PROPERTY: SetProperty = 8192, PUT_DISP_PROPERTY: PutDispProperty = 16384,
    PUT_REF_DISP_PROPERTY: PutRefDispProperty = 32768, EXACT_BINDING: ExactBinding = 65536,
    SUPPRESS_CHANGE_TYPE: SuppressChangeType = 131072, OPTIONAL_PARAM_BINDING: OptionalParamBinding = 262144,
    IGNORE_RETURN: IgnoreReturn = 16777216, DO_NOT_WRAP_EXCEPTIONS: DoNotWrapExceptions = 33554432,
});
flags!(MemberTypes, "System.Reflection.MemberTypes", {
    CONSTRUCTOR: Constructor = 1, EVENT: Event = 2, FIELD: Field = 4, METHOD: Method = 8,
    PROPERTY: Property = 16, TYPE_INFO: TypeInfo = 32, CUSTOM: Custom = 64,
    NESTED_TYPE: NestedType = 128, ALL: All = 191,
});
flags!(CallingConventions, "System.Reflection.CallingConventions", {
    STANDARD: Standard = 1, VAR_ARGS: VarArgs = 2, ANY: Any = 3, HAS_THIS: HasThis = 32,
    EXPLICIT_THIS: ExplicitThis = 64,
});

flags!(TypeAttributes, "System.Reflection.TypeAttributes", {
    NOT_PUBLIC: NotPublic = 0, AUTO_LAYOUT: AutoLayout = 0, ANSI_CLASS: AnsiClass = 0, CLASS: Class = 0,
    PUBLIC: Public = 1, NESTED_PUBLIC: NestedPublic = 2, NESTED_PRIVATE: NestedPrivate = 3,
    NESTED_FAMILY: NestedFamily = 4, NESTED_ASSEMBLY: NestedAssembly = 5, NESTED_FAM_AND_ASSEM: NestedFamANDAssem = 6,
    VISIBILITY_MASK: VisibilityMask = 7, NESTED_FAM_OR_ASSEM: NestedFamORAssem = 7,
    SEQUENTIAL_LAYOUT: SequentialLayout = 8, EXPLICIT_LAYOUT: ExplicitLayout = 16,
    LAYOUT_MASK: LayoutMask = 24, EXTENDED_LAYOUT: ExtendedLayout = 24,
    INTERFACE: Interface = 32, CLASS_SEMANTICS_MASK: ClassSemanticsMask = 32,
    ABSTRACT: Abstract = 128, SEALED: Sealed = 256, SPECIAL_NAME: SpecialName = 1024,
    RT_SPECIAL_NAME: RTSpecialName = 2048, IMPORT: Import = 4096, SERIALIZABLE: Serializable = 8192,
    WINDOWS_RUNTIME: WindowsRuntime = 16384, UNICODE_CLASS: UnicodeClass = 65536,
    AUTO_CLASS: AutoClass = 131072, STRING_FORMAT_MASK: StringFormatMask = 196608,
    CUSTOM_FORMAT_CLASS: CustomFormatClass = 196608, HAS_SECURITY: HasSecurity = 262144,
    RESERVED_MASK: ReservedMask = 264192, BEFORE_FIELD_INIT: BeforeFieldInit = 1048576,
    CUSTOM_FORMAT_MASK: CustomFormatMask = 12582912,
});
flags!(GenericParameterAttributes, "System.Reflection.GenericParameterAttributes", {
    NONE: None = 0, COVARIANT: Covariant = 1, CONTRAVARIANT: Contravariant = 2,
    VARIANCE_MASK: VarianceMask = 3, REFERENCE: ReferenceTypeConstraint = 4,
    NON_NULLABLE_VALUE: NotNullableValueTypeConstraint = 8, DEFAULT_CONSTRUCTOR: DefaultConstructorConstraint = 16,
    SPECIAL_CONSTRAINT_MASK: SpecialConstraintMask = 28, ALLOW_BY_REF_LIKE: AllowByRefLike = 32,
});

/// Bits without a named member, possible through CLR array storage.
/// Cannot be passed to an adapter requiring a validated enum or flag.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct UnnamedEnum {
    kind: EnumKind,
    bits: i32,
}

macro_rules! native_enums {
    ($($ty:ident),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
        pub enum EnumKind { $($ty,)+ }
        impl EnumKind {
            pub fn resolve(ty: &str) -> Option<Self> {
                $(
                    if ty.eq_ignore_ascii_case($ty::NAME) ||
                       ty.eq_ignore_ascii_case($ty::NAME.trim_start_matches("System.")) {
                        return Some(Self::$ty);
                    }
                )+
                None
            }
            pub fn parse(self, key: &str) -> Option<EnumValue> {
                match self { $(Self::$ty => parse::<$ty>(key).map(Into::into),)+ }
            }
            /// Read an Int32-backed enum slot after a CLR array copy.
            pub fn from_storage(self, bits: i32) -> EnumValue {
                if self == Self::NormalizationForm && bits == 0 {
                    return EnumValue::UninitializedNormalizationForm;
                }
                self.from_bits(bits).unwrap_or(EnumValue::Unnamed(UnnamedEnum { kind: self, bits }))
            }
            pub fn from_bits(self, bits: i32) -> Result<EnumValue, InvalidEnum> {
                match self { $(Self::$ty => $ty::try_from(bits).map(Into::into),)+ }
            }
        }
        #[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
        pub enum EnumValue {
            $($ty($ty),)+
            /// CLR arrays initialize all slots to zero, even for enums with
            /// no zero member. A method requiring a form must reject this.
            UninitializedNormalizationForm,
            Unnamed(UnnamedEnum),
        }
        impl EnumValue {
            pub fn kind(self) -> EnumKind {
                match self {
                    $(Self::$ty(_) => $ty::KIND,)+
                    Self::UninitializedNormalizationForm => NormalizationForm::KIND,
                    Self::Unnamed(v) => v.kind,
                }
            }
            pub fn type_name(self) -> &'static str {
                match self {
                    $(Self::$ty(_) => $ty::NAME,)+
                    Self::UninitializedNormalizationForm => NormalizationForm::NAME,
                    Self::Unnamed(v) => match v.kind { $(EnumKind::$ty => $ty::NAME,)+ },
                }
            }
            pub fn bits(self) -> i32 {
                match self {
                    $(Self::$ty(v) => v.bits(),)+
                    Self::UninitializedNormalizationForm => 0,
                    Self::Unnamed(v) => v.bits,
                }
            }
            fn members(self) -> &'static [(&'static str, i32)] {
                match self {
                    $(Self::$ty(_) => $ty::MEMBERS,)+
                    Self::UninitializedNormalizationForm => NormalizationForm::MEMBERS,
                    Self::Unnamed(_) => &[],
                }
            }
        }
        $(
            impl From<$ty> for EnumValue {
                fn from(v: $ty) -> Self { Self::$ty(v) }
            }
            impl From<$ty> for Value {
                fn from(v: $ty) -> Self { Self::Enum(v.into()) }
            }
        )+
    };
}
native_enums!(
    TypeCode,
    StringComparison,
    NormalizationForm,
    DayOfWeek,
    DateTimeKind,
    ActionPreference,
    StringSplitOptions,
    CultureTypes,
    CompareOptions,
    PSMemberTypes,
    StreamingContextStates,
    BindingFlags,
    MemberTypes,
    CallingConventions,
    TypeAttributes,
    GenericParameterAttributes,
);

impl From<crate::MemberKind> for Value {
    fn from(kind: crate::MemberKind) -> Self {
        match kind {
            crate::MemberKind::Method => PSMemberTypes::METHOD.into(),
            crate::MemberKind::ParameterizedProperty => {
                PSMemberTypes::PARAMETERIZED_PROPERTY.into()
            }
        }
    }
}

fn parse<T: NativeEnum>(key: &str) -> Option<T> {
    let mut bits = 0;
    for token in key.split(',').map(str::trim) {
        let part = match token.parse::<i32>() {
            Ok(n) => T::try_from(n).ok()?,
            Err(_) => T::named(token)?,
        };
        bits |= part.bits();
    }
    T::try_from(bits).ok()
}

impl fmt::Display for EnumValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let bits = self.bits();
        // Zero uses its first alias. Nonzero flags use the last matching alias.
        if bits == 0
            && let Some((name, _)) = self.members().first().filter(|(_, n)| *n == 0)
        {
            return f.write_str(name);
        }
        if let Some((name, _)) = self.members().iter().rfind(|(_, n)| *n == bits) {
            return f.write_str(name);
        }
        // CLR flags prefer composite members and print in ascending order.
        let mut remaining = bits;
        let mut selected = [""; i32::BITS as usize];
        let mut names = &mut selected[..];
        for &(name, mask) in self.members().iter().rev() {
            if mask != 0 && remaining & mask == mask {
                let (slot, rest) = names
                    .split_last_mut()
                    .expect("each mask removes at least one bit");
                *slot = name;
                names = rest;
                remaining &= !mask;
            }
        }
        let start = names.len();
        if remaining != 0 || start == selected.len() {
            return bits.fmt(f);
        }
        for (i, name) in selected[start..].iter().enumerate() {
            if i > 0 {
                f.write_str(", ")?;
            }
            f.write_str(name)?;
        }
        Ok(())
    }
}

use pwsh_runtime::EnumValue;
use pwsh_runtime::Error;
use pwsh_runtime::Session;
use pwsh_runtime::Value;
use pwsh_runtime::enums::*;

#[test]
fn enum_domains_reject_unknown_discriminants_and_bits() {
    for (kind, bits) in [
        (EnumKind::StringComparison, 6),
        (EnumKind::NormalizationForm, 0),
        (EnumKind::NormalizationForm, 4),
        (EnumKind::TypeCode, 17),
        (EnumKind::DateTimeKind, 3),
        (EnumKind::DayOfWeek, -1),
        (EnumKind::ActionPreference, 7),
        (EnumKind::StringSplitOptions, -1),
        (EnumKind::StringSplitOptions, 4),
        (EnumKind::StreamingContextStates, 256),
        (EnumKind::BindingFlags, 128),
        (EnumKind::MemberTypes, 256),
        (EnumKind::CallingConventions, 4),
        (EnumKind::TypeAttributes, 64),
        (EnumKind::GenericParameterAttributes, 64),
        (EnumKind::PSMemberTypes, 16384),
        (EnumKind::CompareOptions, 64),
        (EnumKind::CultureTypes, 128),
    ] {
        assert_eq!(kind.from_bits(bits).unwrap_err().bits, bits);
        assert_eq!(kind.parse(&bits.to_string()), None);
    }
    assert_eq!(EnumKind::resolve("Bogus"), None);
    assert_eq!(EnumKind::StringSplitOptions.parse("TrimEntries,4"), None);
    assert_eq!(
        EnumKind::StringComparison.parse("Ordinal,InvariantCulture"),
        None
    );
}

#[test]
fn named_flags_round_trip_as_their_own_type() {
    let flags = BindingFlags::PUBLIC | BindingFlags::INSTANCE | BindingFlags::INVOKE_METHOD;
    assert!(flags.contains(BindingFlags::PUBLIC | BindingFlags::INSTANCE));
    assert!(!flags.contains(BindingFlags::STATIC));
    let kind = EnumKind::resolve("reflection.bindingflags").unwrap();
    let value = kind.parse("InvokeMethod, public, Instance").unwrap();
    assert_eq!(value, EnumValue::BindingFlags(flags));
    assert_eq!(value.to_string(), "Instance, Public, InvokeMethod");
    assert_eq!(value.type_name(), "System.Reflection.BindingFlags");
    assert_eq!(EnumKind::resolve(value.type_name()), Some(kind));
    assert_eq!(kind.from_bits(value.bits()), Ok(value));
    let methods = PSMemberTypes::METHOD | PSMemberTypes::SCRIPT_METHOD | PSMemberTypes::CODE_METHOD;
    assert_eq!(EnumValue::from(methods).to_string(), "Methods");
    assert_eq!(
        Value::from(pwsh_runtime::MemberKind::Method),
        Value::from(PSMemberTypes::METHOD)
    );
}

#[test]
fn typed_arrays_check_enum_identity_and_preserve_the_clr_zero_default() {
    let mut session = Session::default();
    let mut frame = session.frame();
    let split = Value::from(StringSplitOptions::REMOVE_EMPTY_ENTRIES);
    let compare = Value::from(StringComparison::CurrentCultureIgnoreCase);
    assert_ne!(split, compare);
    assert_eq!(
        frame.typed_array("StringSplitOptions", vec![1], vec![compare]),
        Err(Error::InvalidElementType)
    );
    frame
        .typed_array("StringSplitOptions", vec![1], vec![split])
        .unwrap();
    let zero = Value::default_for("Text.NormalizationForm").unwrap();
    assert_eq!(zero, Value::Enum(EnumValue::UninitializedNormalizationForm));
    frame
        .typed_array("Text.NormalizationForm", vec![1], vec![zero])
        .unwrap();
}

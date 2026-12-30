//! RuntimeType.InvokeMember on PowerShell 7.7.1 with the default CLR binder.
use pwsh_engine::run_with_streams;
use pwsh_runtime::Session;
use pwsh_runtime::Value;
use std::ops::ControlFlow::Continue;

type Record = Result<Value, &'static str>;
fn events(source: &str) -> Vec<Record> {
    let mut session = Session::default();
    let mut records = Vec::new();
    let state = run_with_streams(&mut session, source, |result| {
        records.push(
            result
                .map(|v| v.value().clone())
                .map_err(|e| e.stream_record().unwrap().0),
        );
        Continue(())
    });
    assert_eq!(state.unwrap(), Continue(()), "{records:?}");
    assert_eq!(session.live_objects(), 0);
    records
}
fn text(s: &str) -> Record {
    Ok(Value::String(s.into()))
}

#[test]
fn clr_binder_reorders_named_values_and_checks_lengths() {
    assert_eq!(
        events(
            r#"
        [string].InvokeMember('Substring','InvokeMethod',$null,'abcdef',@(2,1),$null,$null,@('length','startIndex'))
        [string].InvokeMember.Invoke('Substring','InvokeMethod',$null,'abcdef',@(2,1),$null,$null,@('length'))
        [string].InvokeMember('Substring','InvokeMethod',$null,'abcdef',@(2),$null,$null,@('bogus'))
        [string].InvokeMember('Substring','InvokeMethod',$null,'abcdef',@(2),$null,$null,@('length','bogus'))
        [string].InvokeMember('Substring','InvokeMethod',$null,'abcdef',@(2,1),$null,$null,@('Length'))
        [string].InvokeMember('Substring','InvokeMethod',$null,'abcdef',@(2,1),$null,$null,@('length','length'))
    "#
        ),
        vec![
            text("bc"),
            text("bc"),
            Err("MissingMethodException"),
            Err("ArgumentException"),
            Err("MissingMethodException"),
            Err("IndexOutOfRangeException")
        ]
    );
}

#[test]
fn reflection_widens_primitives_and_honors_the_selected_operation() {
    assert_eq!(
        events(
            r#"
        [string].InvokeMember('Substring','InvokeMethod',$null,'abc',@([byte]1))
        [string].InvokeMember('Substring','InvokeMethod',$null,'abc',@('1'))
        [string].InvokeMember('Substring','InvokeMethod',$null,'abc',@(4))
        [string].InvokeMember('Substring','InvokeMethod',$null,'abc',@(1),123)
        [string].InvokeMember('Chars','GetProperty',$null,'abc',@(1))
        [string].InvokeMember('','GetProperty',$null,'abc',@(1))
        [string].InvokeMember('Length','GetProperty,SetProperty',$null,'abc',$null)
        [string].InvokeMember('Length','GetProperty',$null,4,$null)
        [string].InvokeMember('Length','GetProperty',$null,$null,$null)
        [int].InvokeMember('MaxValue','SetField',$null,$null,@(1))
        [int].InvokeMember('MaxValue','GetField',$null,$null,@(1))
        [int].InvokeMember('MinValue','GetField',$null,$null,$null)
    "#
        ),
        vec![
            text("bc"),
            Err("MissingMethodException"),
            Err("ArgumentOutOfRangeException"),
            Err("MethodArgumentConversionInvalidCastArgument"),
            Ok(Value::Char(98)),
            Ok(Value::Char(98)),
            Err("ArgumentException"),
            Err("TargetException"),
            Err("TargetException"),
            Err("FieldAccessException"),
            Err("ArgumentException"),
            Ok(Value::Int32(i32::MIN))
        ]
    );
}

#[test]
fn static_calls_and_constructors_use_the_reflected_signatures() {
    assert_eq!(
        events(
            r#"
        [string].InvokeMember('','CreateInstance',$null,$null,@([char]'x',3))
        [int].InvokeMember('','CreateInstance',$null,$null,$null)
        [int].InvokeMember('','CreateInstance',$null,$null,@(42))
        [int].InvokeMember('Parse','InvokeMethod',$null,$null,@('43'))
        [int].InvokeMember('Parse','InvokeMethod',$null,$null,@('abc'))
        [string].InvokeMember('Concat','InvokeMethod',$null,$null,@('ab','c'))
        [string].InvokeMember('Concat','InvokeMethod',$null,$null,@('a','b','c','d','e'))
        [string].InvokeMember('IsNullOrWhiteSpace','InvokeMethod',$null,$null,@('  '))
    "#
        ),
        vec![
            text("xxx"),
            Ok(Value::Int32(0)),
            Err("MissingMethodException"),
            Ok(Value::Int32(43)),
            Err("FormatException"),
            text("abc"),
            text("abcde"),
            Ok(Value::Boolean(true))
        ]
    );
}

#[test]
fn parameter_modifiers_and_static_overloads() {
    assert_eq!(
        events(
            r#"
        [string].InvokeMember('Length','GetProperty',$null,'abc',$null,1,$null,$null)
        [string].InvokeMember('Length','GetProperty',$null,'abc',$null,@(-1),$null,$null)
        [string].InvokeMember('Length','GetProperty',$null,'abc',$null,'x',$null,$null)
        [string].InvokeMember('Length','GetProperty',$null,'abc',$null,'bad!culture')
        [string].InvokeMember('CompareOrdinal','InvokeMethod',$null,$null,@('a','d'))
        [string].InvokeMember('Equals','InvokeMethod',$null,$null,@('A','a',[StringComparison]::OrdinalIgnoreCase))
        [string].InvokeMember('Compare','InvokeMethod',$null,$null,@('A','a',$true))
        [string].InvokeMember('Join','InvokeMethod',$null,$null,@('-','a','b','c'))
        [int].InvokeMember('Abs','InvokeMethod',$null,$null,@(-12))
        [int].InvokeMember('Max','InvokeMethod',$null,$null,@(5,12))
        [double].InvokeMember('Parse','InvokeMethod',$null,$null,@('1,5',[cultureinfo]'fr-FR'))
    "#
        ),
        vec![
            Ok(Value::Int32(3)),
            Err("MethodArgumentConversionInvalidCastArgument"),
            Err("MethodCountCouldNotFindBest"),
            Err("MethodArgumentConversionInvalidCastArgument"),
            Ok(Value::Int32(-3)),
            Ok(Value::Boolean(true)),
            Ok(Value::Int32(0)),
            text("a-b-c"),
            Ok(Value::Int32(12)),
            Ok(Value::Int32(12)),
            Ok(Value::Double(1.5))
        ]
    );
}

#[test]
fn clr_null_does_not_choose_an_arbitrary_overload() {
    assert_eq!(
        events(
            r#"
        [string].InvokeMember('IndexOf','InvokeMethod',$null,'abcd',@($null))
        [int].InvokeMember('ToString','InvokeMethod',$null,1,@($null))
        [string].InvokeMember('Replace','InvokeMethod',$null,'abc',@($null,'x'))
        [string].InvokeMember('Contains','InvokeMethod',$null,'abc',@($null))
        [int].InvokeMember('','CreateInstance,Instance',$null,$null,$null)
        [string].InvokeMember('Join','InvokeMethod',$null,$null,@(',', [string[]]@('A','B'),1,1))
    "#
        ),
        vec![
            Err("AmbiguousMatchException"),
            Err("AmbiguousMatchException"),
            Err("ArgumentNullException"),
            Err("AmbiguousMatchException"),
            Err("MissingMethodException"),
            text("B")
        ]
    );
}

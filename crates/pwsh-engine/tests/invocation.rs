use pwsh_engine::run_with_streams;
use pwsh_runtime::Session;
use pwsh_runtime::Value;
use std::ops::ControlFlow::Continue;

fn events(source: &str) -> Vec<Result<Value, &'static str>> {
    let mut session = Session::default();
    let mut result = Vec::new();
    let state = run_with_streams(&mut session, source, |event| {
        result.push(
            event
                .map(|value| value.value().clone())
                .map_err(|error| error.stream_record().unwrap().0),
        );
        Continue(())
    })
    .unwrap();
    assert_eq!(state, Continue(()));
    assert_eq!(session.live_objects(), 0);
    result
}

#[test]
fn invoke_expands_only_arrays_assignable_to_the_object_parameter_array() {
    assert_eq!(
        events(
            r#"
            $part='south'.Substring
            $part.Invoke('2')
            $part.Invoke([long]3)
            $part.Invoke([string[]]('1','2'))
            $part.Invoke([int[]](1,2))
            $part.Invoke($null)
            $part.Invoke(1,'invalid')
            $part.Invoke((2,2))
        "#
        ),
        [
            Ok(Value::String("uth".into())),
            Ok(Value::String("th".into())),
            Ok(Value::String("ou".into())),
            Err("MethodCountCouldNotFindBest"),
            Err("PSArgumentNullException"),
            Err("MethodArgumentConversionInvalidCastArgument"),
            Ok(Value::String("ut".into())),
        ]
    );
}

#[test]
fn wrong_arity_and_invalid_property_operations_are_recoverable() {
    assert_eq!(
        events(
            r#"
            'abc'.Contains.Invoke()
            @{}.ToString($null)
            'abc'.Chars.Invoke()
            'abc'.Chars.InvokeSet(8,1)
            'abc'.Chars.Invoke('1')
            'abc'.Chars(4)
            'abc'.get_Chars.Invoke(4)
            'abc'.Substring.Invoke(9)
            19
        "#
        ),
        [
            Err("MethodCountCouldNotFindBest"),
            Err("MethodCountCouldNotFindBest"),
            Err("GetValueInvocationException"),
            Err("SetValueInvocationException"),
            Ok(Value::Char(98)),
            Err("ExceptionWhenGetting"),
            Err("DotNetMethodException"),
            Err("DotNetMethodException"),
            Ok(Value::Int32(19))
        ]
    );
}

#[test]
fn synthesized_accessors_use_captured_rank_and_element_type() {
    assert_eq!(
        events(
            r#"
            $a=[int[,]]::new(1,2)
            $set=$a.Set
            $get=$a.Get
            $read=$a.GetValue
            $write=$a.SetValue
            $a=$null
            $set.Invoke(0,1,'41')
            $get.Invoke(0,1)
            $set.Invoke(0,42)
            $set.Invoke(0,-1,42)
            $set.Invoke(0,1,'bad')
            $write.Invoke('42',0,1)
            $read.Invoke([int[]](0,1))
            $write.Invoke([byte]43,0,1)
            $get.Invoke(0,1)
        "#
        ),
        [
            Ok(Value::Int32(41)),
            Err("MethodCountCouldNotFindBest"),
            Err("DotNetMethodException"),
            Err("MethodArgumentConversionInvalidCastArgument"),
            Err("DotNetMethodException"),
            Ok(Value::Int32(41)),
            Ok(Value::Int32(43)),
        ]
    );
}

#[test]
fn array_indexer_setters_preserve_original_on_failure() {
    assert_eq!(
        events(
            r#"
            $a=[int[]](1,2)
            $item=$a.Item
            $item.InvokeSet('7',0)
            $item.Invoke(0)
            $item.InvokeSet(7,'0')
            $item.Invoke(-1)
            $a.GetValue(0,1)
            $a.GetLength(2)
            $a[0]
        "#
        ),
        [
            Err("SetValueInvocationException"),
            Ok(Value::Int32(1)),
            Err("GetValueInvocationException"),
            Err("ArgumentException"),
            Err("IndexOutOfRangeException"),
            Ok(Value::Int32(7)),
        ]
    );
}

#[test]
fn narrow_element_overflow_and_wide_indices_are_recoverable() {
    assert_eq!(
        events(
            r#"
            $bytes=[byte[]](9,8)
            $bytes.Set.Invoke(1,256)
            $bytes.GetValue(99999999999L)
            $bytes.GetValue($null)
            $bytes.Get(1)
            'abc'.Contains.Invoke(97)
            'abc'.IndexOf.Invoke([char]'b')
        "#
        ),
        [
            Err("MethodArgumentConversionInvalidCastArgument"),
            Err("ArgumentOutOfRangeException"),
            Err("MethodCountCouldNotFindBest"),
            Ok(Value::Byte(8)),
            Ok(Value::Boolean(true)),
            Ok(Value::Int32(1))
        ]
    );
}

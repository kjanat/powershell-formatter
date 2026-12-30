use pwsh_engine::run;
use pwsh_runtime::Session;
use pwsh_runtime::Value;
use std::ops::ControlFlow::Continue;

#[test]
fn variables_and_functions_share_the_loaded_ordinal_casing() {
    let source = r#"
        ${ƛ}=1; ${Ƛ}=2; ${ƛ}; ${Ƛ}
        function ƛ { 3 }
        function Ƛ { 4 }
        ƛ; Ƛ
        ${ᾀ}=5; ${ᾈ}
        function Σ { 6 }
        ς
        $map = @{}
        $map.ƛ = 7; $map.Ƛ = 8
        $map.ƛ; $map.Ƛ
    "#;
    let mut output = Vec::new();
    let result = run(&mut Session::default(), source, |record| {
        output.push(record.value().clone());
        Continue(())
    });
    assert_eq!(result.unwrap(), Continue(()));
    let same = pwsh_runtime::ordinal_uppercase('ƛ') == 'Ƛ';
    let expected = if same {
        [2, 2, 4, 4, 5, 6, 8, 8]
    } else {
        [1, 2, 3, 4, 5, 6, 7, 8]
    };
    assert_eq!(output, expected.map(Value::Int32));
}

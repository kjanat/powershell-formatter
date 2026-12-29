use pwsh_formatter::FormatOptions;
use pwsh_formatter::format;
use pwsh_parser::TokenKind;
use pwsh_parser::tokenize;

fn protected(source: &str) -> Vec<&str> {
    tokenize(source)
        .tokens
        .into_iter()
        .filter(|t| {
            t.kind.is_string() || (t.kind == TokenKind::Generic && t.text(source).contains('$'))
        })
        .map(|t| t.text(source))
        .collect()
}

#[test]
fn interpolation_never_reformats_its_children() {
    for source in [
        include_str!("../../../tests/powershell-oracle/ast/inputs/interpolation-strings.ps1"),
        include_str!("../../../tests/powershell-oracle/ast/inputs/interpolation-arguments.ps1"),
        include_str!("../../../tests/powershell-oracle/ast/inputs/interpolation-here.ps1"),
        "$s=\"nested $(if($true){get-item   $x})\"",
    ] {
        let before = protected(source);
        assert!(!before.is_empty());
        assert_eq!(
            tokenize(source)
                .tokens
                .iter()
                .map(|t| t.text(source))
                .collect::<String>(),
            source
        );
        for options in [
            FormatOptions::default(),
            FormatOptions::allman(),
            FormatOptions::otbs(),
        ] {
            let output = format(source, &options);
            assert!(output.formatted, "{source:?}: {:?}", output.diagnostics);
            assert_eq!(protected(&output.text), before);
        }
    }
}

use pwsh_ast::ParseLimits;
use pwsh_ast::ParseResource;
use pwsh_ast::Span;
use pwsh_ast::parse;
use pwsh_ast::parse_with_limits;

fn grammar(depth: usize) -> ParseLimits {
    ParseLimits {
        grammar_depth: Some(depth),
        ..Default::default()
    }
}

#[test]
fn empty_and_flat_scripts_need_no_depth() {
    for source in ["", "$x", "1 + 2 * 3 / 4", "1 | f | g", "$a.b.c", "[int]"] {
        assert!(
            parse_with_limits(source, grammar(0)).unwrap().is_valid(),
            "{source}"
        );
    }
    let source = "('é')";
    let bytes = |n| ParseLimits {
        input_bytes: Some(n),
        ..Default::default()
    };
    assert!(
        parse_with_limits(source, bytes(source.len()))
            .unwrap()
            .is_valid()
    );
    let Err(error) = parse_with_limits(source, bytes(source.len() - 1)) else {
        panic!()
    };
    assert_eq!(error.resource, ParseResource::InputBytes);
    assert_eq!(error.limit, 5);
    assert_eq!(error.span.text(source), source);
    assert!(parse_with_limits("", bytes(0)).unwrap().is_valid());
}

#[test]
fn cancellation_drops_all_suspended_parents_and_recovery_unwinds_on_a_small_stack() {
    std::thread::Builder::new().stack_size(1<<20).spawn(||{
        let n=16_384;
        let mut source="(".repeat(n)+"1";
        let Err(error)=parse_with_limits(&source,grammar(n-1)) else {panic!()};
        assert_eq!(error.resource,ParseResource::GrammarDepth);
        assert_eq!(error.span,Span::new(n,n));
        let parsed=parse_with_limits(&source,grammar(n)).unwrap();
        assert_eq!(parsed.errors.len(), n);
        assert!(parsed.errors.iter().all(|e| e.incomplete_input && e.id=="MissingEndParenthesisInExpression"));
        source.push_str(&")".repeat(n));
        assert!(parse_with_limits(&source,grammar(n)).unwrap().is_valid());
        for prefix in ["$x = ", "$true ? 1 : ", "$x[", "$x.M("] {
            let suffix = match prefix { "$x["=>"]", "$x.M("=>")", _=>"" };
            let source = prefix.repeat(2000)+"1"+&suffix.repeat(2000);
            let result=parse(&source);
            assert!(result.is_valid(), "{prefix} {:?}",result.errors.first());
            assert!(matches!(parse_with_limits(&source,grammar(64)), Err(e) if e.resource==ParseResource::GrammarDepth));
        }
    }).unwrap().join().unwrap();
}

#[test]
fn rejected_escaped_interpolations_report_original_utf8_offsets() {
    let source = r#""é $(""hi""; ([G[int]]))""#;
    assert!(parse(source).is_valid());
    let Err(error) = parse_with_limits(source, grammar(1)) else {
        panic!()
    };
    assert_eq!(error.resource, ParseResource::GrammarDepth);
    let at = source.find("[G").unwrap();
    assert_eq!(error.span, Span::new(at, at));
    let limits = ParseLimits {
        type_depth: Some(1),
        ..Default::default()
    };
    let Err(error) = parse_with_limits(source, limits) else {
        panic!()
    };
    assert_eq!(error.resource, ParseResource::TypeDepth);
    assert_eq!(error.span.text(source), "int");
}

#[test]
fn numeric_conversion_requires_one_complete_literal() {
    for value in ["-3.5", "+0x42", "2kb", "13ul", "0b110"] {
        assert!(pwsh_ast::parse_numeric_literal(value).is_some(), "{value}");
    }
    for value in [
        "(1)",
        " 1",
        "1 ",
        "1;2",
        "1 # trailing",
        "1+2",
        "1..2",
        "",
        "--1",
    ] {
        assert!(pwsh_ast::parse_numeric_literal(value).is_none(), "{value}");
    }
}

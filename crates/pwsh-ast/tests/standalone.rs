use pwsh_ast::{Nested, Visit, parse};
use std::{fs, path::Path};

fn inspect(source: &str) {
    let result = parse(source);
    let tree = &result.ast;
    let lines = tree.line_index();
    let check = |span: pwsh_ast::Span| {
        let _ = span.text(source);
        for offset in [span.start, span.end] {
            let position = lines.position(source, offset);
            assert_eq!(lines.offset(source, position), offset);
        }
    };
    for error in &result.errors {
        check(error.span);
    }
    let _ = tree.visit(tree.root(), Nested::Enter, |id, _| {
        check(tree.span(id));
        Visit::Continue
    });
    assert!(
        tree.tokens()
            .iter()
            .flat_map(|t| t.text(source).bytes())
            .eq(source.bytes())
    );
}

#[test]
fn repository_corpus() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/files");
    let mut count = 0;
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let source = fs::read_to_string(path).unwrap();
        inspect(source.trim_start_matches('\u{feff}'));
        count += 1;
    }
    assert!(count > 0);
}

#[test]
fn bounded_stack() {
    std::thread::Builder::new()
        .stack_size(1 << 20)
        .spawn(|| {
            let source = "(".repeat(32_768) + "1" + &")".repeat(32_768);
            let result = parse(&source);
            assert!(result.errors.iter().any(|e| e.id == "ScriptTooComplicated"));
            let tree = result.ast;
            let _ = tree.visit(tree.root(), Nested::Enter, |id, _| {
                let _ = tree.text(id);
                Visit::Continue
            });
            let chain = "1+".repeat(32_768) + "1";
            assert!(parse(&chain).is_valid());
        })
        .unwrap()
        .join()
        .unwrap();
}

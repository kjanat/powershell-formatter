//! Inspect every reachable span, including recovered and nested scripts.
#![no_main]

use libfuzzer_sys::fuzz_target;
use pwsh_ast::Nested;
use pwsh_ast::Visit;
use pwsh_ast::parse;

fuzz_target!(|source: &str| {
    let result = parse(source);
    let tree = &result.ast;
    for error in &result.errors {
        let _ = error.span.text(source);
    }
    assert!(
        tree.tokens()
            .iter()
            .flat_map(|t| t.text(source).bytes())
            .eq(source.bytes())
    );
    let visited = tree.visit(tree.root(), Nested::Enter, |id, _| {
        let _ = tree.text(id);
        Visit::Continue
    });
    assert!(visited.is_continue());
    drop(result);
});

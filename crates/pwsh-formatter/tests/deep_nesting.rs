//! The full pipeline — lex, structural parse, every formatting phase —
//! at 32k nesting levels on a 1 MiB stack. PowerShell's own parser gives
//! up around 10k–20k levels (`ScriptTooComplicated`), so there is no
//! oracle out here; the invariants are ours: no abort, determinism,
//! idempotence (see docs/formatting.md, "Intentional divergences").

use pwsh_formatter::FormatOptions;
use pwsh_formatter::format;

fn on_one_mib_stack(f: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(1 << 20)
        .spawn(f)
        .expect("spawn thread")
        .join()
        .expect("must not overflow a 1 MiB stack");
}

#[test]
fn deep_balanced_nesting_formats_idempotently() {
    on_one_mib_stack(|| {
        let depth = 32_768;
        let src = format!("{}1{}", "(".repeat(depth), ")".repeat(depth));
        let opts = FormatOptions::default();
        let once = format(&src, &opts);
        assert!(once.formatted, "32k levels format, not decline");
        let twice = format(&once.text, &opts);
        assert_eq!(once.text, twice.text, "idempotent at 32k levels");
    });
}

#[test]
fn deep_unbalanced_nesting_is_preserved() {
    on_one_mib_stack(|| {
        let depth = 32_768;
        let src = format!("{}1", "(".repeat(depth));
        let opts = FormatOptions::default();
        let out = format(&src, &opts);
        assert!(!out.formatted, "structurally uncertain input is declined");
        assert_eq!(out.text, src, "declined input is preserved byte-for-byte");
    });
}

#[test]
fn one_line_nests_beyond_the_old_ceiling_and_deep_tables_format() {
    on_one_mib_stack(|| {
        let options = FormatOptions::default();
        for (open, close, depth) in [
            ("(", ")", 200_000),
            ("{ ", " }", 40_000),
            ("@{ k = ", " }", 20_000),
        ] {
            let src = format!("{}1{}", open.repeat(depth), close.repeat(depth));
            let out = format(&src, &options);
            assert!(out.formatted);
            assert_eq!(out.text, src);
        }
    });
}

#[test]
fn host_budgets_include_formatter_notices_and_preserve_unscanned_input() {
    use pwsh_formatter::DiagnosticCode;
    use pwsh_formatter::ParseLimits;
    use pwsh_formatter::format_with_limits;
    let options = FormatOptions::default();
    let src = "((1+2))";
    for max in 0..=2 {
        let limits = ParseLimits {
            nesting_depth: Some(1),
            diagnostics: Some(max),
            ..Default::default()
        };
        let out = format_with_limits(src, &options, limits);
        assert!(!out.formatted);
        assert_eq!(out.text, src);
        assert_eq!(out.diagnostics.len(), max);
        assert_eq!(out.diagnostics_truncated, max < 2);
        if max != 0 {
            assert_eq!(out.diagnostics[0].code, DiagnosticCode::NestingTooDeep);
        }
    }
    let out = format_with_limits(
        src,
        &options,
        ParseLimits {
            nesting_depth: Some(2),
            ..Default::default()
        },
    );
    assert!(out.formatted);
    assert_eq!(out.text, "((1 + 2))");
    let out = format_with_limits(
        "'unfinished",
        &options,
        ParseLimits {
            diagnostics: Some(0),
            ..Default::default()
        },
    );
    assert!(!out.formatted && out.diagnostics.is_empty() && out.diagnostics_truncated);
}

#[test]
fn pipeline_indentation_restores_after_each_independent_pipeline() {
    // Scanning all pipelines at each trailing pipe would require billions
    // of comparisons even though the input and output are linear in size.
    let source = "a |\n    b\n".repeat(50_000);
    let out = format(&source, &FormatOptions::default());
    assert!(out.formatted);
    assert_eq!(out.text, source);
}

#[test]
fn alignment_tracks_the_actual_column_of_a_long_key() {
    let source = format!("@{{\n    {} = 1\n    b = 2\n}}", "a".repeat(70_000));
    let out = format(&source, &FormatOptions::default());
    assert!(out.formatted);
    let mut lines = out.text.lines().skip(1);
    let expected = lines.next().unwrap().find('=').unwrap();
    assert_eq!(lines.next().unwrap().find('='), Some(expected));
}

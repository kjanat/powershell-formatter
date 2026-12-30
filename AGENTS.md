If you hate any of the reviews you get on PR's, and would like coderabbit to give more precise, detailed, helpful comments/reviews, then feel free to edit [it's config](./.coderabbit.yaml). The available settings are in the first line's jsonschema.

## Git tags

NEVER pass `--annotate`/`-a` to `git tag` — not in commands you run, not
in commands or scripts you suggest. The owner's git config signs tags;
`--annotate` overrides it and produces an UNSIGNED annotated tag, which
is unfixable once the tag has been published (release tags are
immutable). Create tags bare: `git tag <version>`.

## Execution oracle

Use `cargo test --locked --offline -p pwsh-runtime -p pwsh-engine` for routine checks with
cached dependencies. The [opt-in runner](tests/execution/README.md) executes
reviewed manifest examples with your permissions. Keep parser, formatter,
fuzz and downloaded corpus inputs out of that manifest.

After reviewing changes to the execution runner, host, manifest or pin, use
the documented opt-in refresh and `tests/execution/check-runner.ps1`. The
offline suite checks producer fingerprints and matrix evidence.

The cross-platform PowerShell oracle jobs run `check-runner.ps1 -LifecycleOnly`
for fixed supervisor probes. Keep fixture execution and refresh opt-in.

## Compatibility report

After changing parser, formatter, engine or integration coverage, run
`make compatibility` and review the [generated pages](docs/compatibility.md).
`make compatibility-check` checks them offline with cached Cargo dependencies.

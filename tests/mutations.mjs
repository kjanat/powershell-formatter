// Each entry must still exist and be caught by a test. Ignore line numbers so
// moving code does not require updating the baseline.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { readFileSync } from 'node:fs';

const baseline = [
	// Precedence of .. over a decimal point, and of command mode over arithmetic.
	"replace != with == in Lexer<'src, REWINDABLE>::try_scan_number",
	'replace Mode::number_expression_rules -> bool with true',
	// Both comparisons must be caught. A checkpoint cannot back up before
	// the line start, and an exact UTF-16 fit must advance past the scalar.
	'replace > with >= in LineIndex::offset',
	'replace > with >= in LineIndex::offset',
	"replace ScanContext<'src>::report with ()",
	"replace Builder<'_, '_>::attach_unclosed with ()",
	// Shared spelling and interpolation must preserve decoded values and completeness.
	'delete field deferred from struct Self expression in AstText::qualified',
	'delete field deferred from struct Self expression in AstText::interpolated',
	"delete field complete from struct Subexpression expression in Parser<'_>::scan_substitution",
	// Omit edges, visit a hidden child first, or return the wrong first match.
	'replace <impl Children for Clause>::append_to with ()',
	'replace <impl Children for KeyValue>::append_to with ()',
	'replace <impl Children for ErrorFlag>::append_to with ()',
	'delete match arm Node::DataStatement{body, ..} in Ast::visit',
	'delete match arm Node::ForEachStatement{throttle_limit:Some(_), ..} in Ast::visit',
	'replace && with || in Ast::find',
];

const select = new RegExp(`: (${[...new Set(baseline)].map(RegExp.escape).join('|')})$`);
execFileSync('cargo', [
	'mutants',
	'-p',
	'pwsh-parser',
	'-p',
	'pwsh-ast',
	'--re',
	select.source,
	'--cargo-arg=--locked',
	'--jobs=1',
	'--build-timeout=180',
	'--timeout=30',
	'--caught',
	'--unviable',
	'--output=target',
], { stdio: 'inherit' });

// cargo-mutants may exit successfully with missing or uncompilable mutations.
const report = JSON.parse(readFileSync('target/mutants.out/outcomes.json'));
assert.equal(report.caught, report.total_mutants, 'Uncaught mutations in target/mutants.out/outcomes.json');
const caught = report.outcomes
	.filter(result => result.summary === 'CaughtMutant')
	.map(result => {
		const { name } = result.scenario.Mutant;
		const match = select.exec(name);
		assert(match, `Unexpected mutation outside the baseline: ${name}`);
		return match[1];
	});
assert.deepEqual(caught.sort(), baseline.sort(), 'Expected every baseline occurrence to be caught exactly once');

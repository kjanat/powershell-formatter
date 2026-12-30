// Use the actual Rust test projections. Never send scanner or formatter
// examples to the PowerShell execution recorder.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { render } from './render.mjs';

const text = path => readFileSync(path, 'utf8');
const json = path => JSON.parse(text(path));
const keys = object => Object.keys(object).sort();
const astRoot = 'tests/powershell-oracle/ast';

function syntax({ observations, inventory: { features } }) {
	const inventory = json(`${astRoot}/inventory.json`);
	const baseline = json(`${astRoot}/syntax-baseline.json`);
	const differences = json(`${astRoot}/differences.json`);
	assert.deepEqual(keys(features), keys(inventory), 'AST inventory drift');
	assert.deepEqual(keys(inventory), keys(baseline), 'syntax baseline drift');
	const nodes = Object.fromEntries(
		keys(inventory).map(kind => [kind, {
			issue: baseline[kind].issue,
			production: features[kind].production,
			constructors: baseline[kind].constructed,
			valid: [],
			recovery: [],
		}]),
	);
	const fixtures = readdirSync(`${astRoot}/fixtures`).filter(file => file.endsWith('.json')).sort();
	for (const file of fixtures) {
		const name = file.slice(0, -5);
		const fixture = json(`${astRoot}/fixtures/${file}`);
		assert.equal(text(`${astRoot}/inputs/${name}.ps1`).replace(/^\uFEFF/, ''), fixture.source, name);
		// The Rust projection test verifies each full fixture. Count one hit
		// per class per identical projection and exclude reviewed differences.
		if (Object.hasOwn(differences, name)) continue;
		const observed = observations[name];
		assert(observed?.length, name);
		for (const kind of observed) nodes[kind][fixture.errors.length ? 'recovery' : 'valid'].push(name);
	}
	for (const [kind, row] of Object.entries(nodes)) {
		assert(row.valid.length >= (baseline[kind].parsed ?? 0), `${kind} valid examples`);
		assert(row.recovery.length >= (baseline[kind].recovered ?? 0), `${kind} recovery examples`);
	}
	return { nodes, differences, fixtures: fixtures.length };
}

export function pairMembers(probes) {
	// One direct call and one bound call per receiver and concrete signature.
	// An expected binding error verifies the diagnostic, not a successful call.
	assert(probes.length > 0);
	const pairs = new Map();
	for (const { receiver, operation, signature, bound, error } of probes) {
		assert.equal(typeof bound, 'boolean');
		assert([receiver, operation, signature].every(name => typeof name === 'string' && name.length > 0));
		const id = JSON.stringify([receiver, operation, signature]);
		const pair = pairs.get(id) ?? { receiver, operation, signature };
		const path = bound ? 'bound' : 'direct';
		assert(!Object.hasOwn(pair, path), `duplicate ${path} probe for ${id}`);
		assert(error === null || typeof error === 'string');
		pair[path] = error;
		pairs.set(id, pair);
	}
	for (const [id, pair] of pairs) assert('bound' in pair && 'direct' in pair, `missing call path for ${id}`);
	return [...pairs.keys()].sort().map(key => pairs.get(key));
}

// Use the full expression as the key. A missing, extra or transposed
// observation must fail even when the totals happen to stay the same.
export function operandResults({ operands, binary, unary, observed }) {
	const cells = new Map(Object.entries(observed));
	const total = cells.size;
	const take = source => {
		const result = cells.get(source);
		assert(typeof result === 'string' && result.length > 0, source);
		assert(!['Unsupported', 'Invalid'].includes(result), source);
		cells.delete(source);
		return result;
	};
	const rows = ops => [...ops].sort();
	const grids = Object.fromEntries(
		rows(binary).map(op => [
			op,
			operands.map(([, left]) => operands.map(([, right]) => take(`(${left}) ${op} (${right})`))),
		]),
	);
	const singles = Object.fromEntries(
		rows(unary).map(op => [
			op,
			operands.map(([, value]) => take(`${op} (${value})`)),
		]),
	);
	assert.equal(cells.size, 0, 'unexpected operand results');
	return { operands, grids, unary: singles, operandMatches: total };
}

export function collect(dir) {
	const { cases, ...operators } = json(join(dir, 'engine.json'));
	const matrix = json('tests/execution/matrix.json');
	const differences = json('tests/execution/differences.json');
	const manifest = json('tests/execution/manifest.json');
	assert.deepEqual(keys(cases), keys(manifest.cases));
	assert.deepEqual(keys(cases).filter(id => cases[id] === 'mismatch'), keys(differences));
	assert.deepEqual(
		[...new Set(Object.values(matrix).flatMap(rows => Object.values(rows).flatMap(row => row.cases)))].sort(),
		keys(cases),
	);
	const surfaces = json('tests/hosts/surfaces.json');
	return {
		powershell: text('tests/powershell-oracle/fixtures/VERSION').trim(),
		pssa: text('tests/pssa-parity/expected/VERSION').trim(),
		syntax: syntax(json(join(dir, 'syntax.json'))),
		...operators,
		...operandResults(json(join(dir, 'operands.json'))),
		execution: { matrix, cases, differences },
		formatter: json(join(dir, 'formatter.json')),
		members: pairMembers(json(join(dir, 'members.json'))),
		surfaces,
	};
}

export function check(path, expected) {
	const actual = existsSync(path) ? text(path) : '';
	if (actual === expected) return;
	const lines = actual.split('\n'), wanted = expected.split('\n');
	const at = Array.from({ length: Math.max(lines.length, wanted.length) }, (_, i) => i).find(i =>
		lines[i] !== wanted[i]
	);
	throw new Error(
		`${path} near line ${at + 1} is stale. Run make compatibility and review the diff.\n- ${lines[at] ?? ''}\n+ ${
			wanted[at] ?? ''
		}`,
	);
}

// Generated pages use local file links and simple same-page heading anchors.
export function verifyLinks(pages) {
	const files = new Set(Object.keys(pages).map(path => resolve(path)));
	for (const [path, body] of Object.entries(pages)) {
		const headings = new Set(
			[...body.matchAll(/^## (.+)$/gm)].map(([, name]) => name.toLowerCase().replaceAll(' ', '-')),
		);
		for (const [, href] of body.matchAll(/\]\(([^)]+)\)/g)) {
			if (href.startsWith('https://')) continue;
			if (href.startsWith('#')) assert(headings.has(href.slice(1)), `${path} missing ${href}`);
			else {
				const target = resolve(dirname(path), href);
				assert(files.has(target) || existsSync(target), `${path} missing ${href}`);
			}
		}
	}
}

function main(mode) {
	assert(['--write', '--check'].includes(mode), 'Use --write or --check');
	process.chdir(fileURLToPath(new URL('../../', import.meta.url)));
	const dir = mkdtempSync(join(tmpdir(), 'pwsh-compatibility-'));
	try {
		// A new directory for every invocation prevents stale evidence from
		// surviving a filtered, renamed, or failed test.
		execFileSync(process.env.CARGO ?? 'cargo', [
			'test',
			'--locked',
			'--offline',
			'--quiet',
			'-p',
			'pwsh-ast',
			'-p',
			'pwsh-formatter',
			'-p',
			'pwsh-engine',
			'--lib',
			'--test',
			'pssa_parity',
			'--test',
			'execution',
			'--test',
			'operands',
		], { stdio: 'inherit', env: { ...process.env, PWSH_REPORT_DIR: dir } });
		const data = collect(dir);
		const { pages, summary } = render(data);
		verifyLinks(pages);
		for (const [path, body] of Object.entries(pages)) {
			if (mode === '--check') check(path, body);
			else {
				mkdirSync(dirname(path), { recursive: true });
				writeFileSync(path, body);
			}
		}
		const out = resolve(process.env.CARGO_TARGET_DIR ?? 'target', 'compatibility');
		mkdirSync(out, { recursive: true });
		writeFileSync(join(out, 'report.json'), JSON.stringify(data, null, 2) + '\n');
		writeFileSync(join(out, 'summary.md'), summary);
		console.log(summary);
	} finally {
		rmSync(dir, { recursive: true, force: true });
	}
}

if (process.argv[1] && pathToFileURL(process.argv[1]).href === import.meta.url) main(process.argv[2]);

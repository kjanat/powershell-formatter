import assert from 'node:assert/strict';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { check, operandResults, pairMembers, verifyLinks } from './generate.mjs';
import { code, operandPage } from './render.mjs';

const direct = {
	receiver: 'String',
	operation: 'IndexOf',
	signature: 'int IndexOf(char value)',
	bound: false,
	error: null,
};
const bound = { ...direct, bound: true, error: 'MethodCountCouldNotFindBest' };

test('pairs by receiver, operation and signature and preserves diagnostic IDs', () => {
	const other = { ...direct, signature: 'int IndexOf(string value)' };
	const probes = [bound, other, direct, { ...other, bound: true }];
	const rows = pairMembers(probes);
	assert.deepEqual(rows, pairMembers(probes.toReversed()));
	assert.equal(rows.length, 2);
	assert.equal(rows[0].direct, null);
	assert.equal(rows[0].bound, bound.error);
	assert.equal(rows[1].bound, null);
});

test('a duplicate or unrelated probe cannot hide a missing call path', () => {
	assert.throws(() => pairMembers([direct, direct]), /duplicate direct/);
	assert.throws(() => pairMembers([direct, { ...bound, receiver: 'Array' }]), /missing call path/);
	assert.throws(() => pairMembers([bound]), /missing call path/);
});

test('table cells preserve pipeline tokens and generic arity markers', () => {
	assert.equal(code('1 || 2'), '`1 \\|\\| 2`');
	assert.equal(code('List`1'), '``List`1``');
});

test('operand positions survive rendering and stale cells fail even with identical totals', t => {
	const root = mkdtempSync(join(tmpdir(), 'compatibility-test-'));
	t.after(() => rmSync(root, { recursive: true, force: true }));
	const file = join(root, 'operands.md');
	const input = {
		operands: [['Text', "'a'"], ['Integer', '2']],
		unary: { '+': ['Error', 'Int32'] },
		grids: { '*': [['Error', 'String'], ['Unsupported', 'Int32']] },
	};
	const page = operandPage(input);
	assert.match(page, /\| 1 Text \| Err \| Str \|/);
	assert.match(page, /\| 2 Integer \| — \| I32 \|/);
	assert.throws(() => check(file, page), /stale/);
	writeFileSync(file, page);
	check(file, page);
	input.grids['*'] = [['Error', 'Unsupported'], ['String', 'Int32']];
	assert.throws(() => check(file, operandPage(input)), /near line \d+ is stale/);
	input.grids['*'][0].pop();
	assert.throws(() => operandPage(input), assert.AssertionError);
});

test('report links resolve before writing and surface missing tests and anchors', () => {
	const pages = { 'index.md': '[suite](suite.md)', 'suite.md': '## Test cases\n[details](#test-cases)' };
	verifyLinks(pages);
	assert.throws(() => verifyLinks({ ...pages, 'suite.md': '[bad](#missing)' }), /missing #missing/);
	assert.throws(() => verifyLinks({ ...pages, 'suite.md': '[bad](missing.rs)' }), /missing missing.rs/);
});

test('empty filter output and a null record have distinct totals', () => {
	const page = operandPage({
		operands: [['Null', '$null'], ['Array', '(1,2)']],
		unary: {},
		grids: { '-eq': [['Null', 'Error'], ['Silent', 'Unsupported']] },
	});
	assert.match(page, /1 with output, 1 without output, 1 error, 1 unsupported/);
	assert.match(page, /\| 2 Array \| Silent \| — \|/);
});

test('operand evidence is complete and keyed by ordered expression', () => {
	const data = {
		operands: [['Text', "'a'"], ['Integer', '2']],
		unary: ['-'],
		binary: ['+'],
		observed: {
			'(2) + (2)': 'Int32',
			"(2) + ('a')": 'Error',
			"('a') + (2)": 'String',
			"('a') + ('a')": 'String',
			'- (2)': 'Int32',
			"- ('a')": 'Error',
		},
	};
	const result = operandResults(data);
	assert.equal(result.operandMatches, 6);
	assert.deepEqual(result.grids['+'], [['String', 'String'], ['Error', 'Int32']]);
	assert.deepEqual(result.unary['-'], ['Error', 'Int32']);
	assert.throws(() => operandResults({ ...data, observed: { ...data.observed, x: 'Int32' } }), /unexpected/);
	data.observed['- (2)'] = 'Unsupported';
	assert.throws(() => operandResults(data), assert.AssertionError);
	delete data.observed['- (2)'];
	assert.throws(() => operandResults(data), assert.AssertionError);
});

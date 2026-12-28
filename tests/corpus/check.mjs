// Node built-ins only. The ordinary check needs neither pwsh nor a network.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { lstatSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const root = import.meta.dirname;
const read = name => readFileSync(join(root, name));
const json = name => JSON.parse(read(name));
const sha = bytes => createHash("sha256").update(bytes).digest("hex");
const entries = Object.entries;
const keys = object => Object.keys(object).sort();
const pin = read("../powershell-oracle/fixtures/VERSION").toString().trim();

export function assets({ projects, reductions }) {
    const files = new Map();
    function add(local, data) {
        assert(!files.has(local), `duplicate: ${local}`);
        assert.match(data.sha256, /^[a-f0-9]{64}$/);
        files.set(local, data);
    }
    for (const [project, { revision, files: samples }] of entries(projects)) {
        assert.match(project, /^[\w-]+\/[\w-]+$/);
        assert.match(revision, /^[a-f0-9]{40}$/);
        assert(keys(samples).length > 0, project);
        for (const [name, { path, sha256, feature, status = "valid" }] of entries(samples)) {
            assert.match(name, /^[\w-][\w.-]*\.ps[md]?1$/);
            assert(path.split("/").every(part => /^[\w-][\w.-]*$/.test(part)), path);
            assert.match(feature, /^[a-z][a-z-]+$/);
            const url = `https://raw.githubusercontent.com/${project}/${revision}/${path}`;
            add(`files/${name}`, { sha256, url, project, feature, status });
        }
    }
    for (const [name, { from, status, sha256 }] of entries(reductions)) {
        assert.match(name, /^[\w-]+\.ps1$/);
        assert(files.has(`files/${from}`), from);
        add(`reductions/${name}`, { sha256, status, from });
    }
    return files;
}

export function verify(bytes, expected, name) {
    assert.equal(sha(bytes), expected, `SHA-256 mismatch: ${name}`);
}

async function download(url) {
    for (let attempt = 1; ; attempt++) {
        const result = await fetch(url, { redirect: "error", signal: AbortSignal.timeout(30_000) });
        if (result.ok) return Buffer.from(await result.arrayBuffer());
        if (attempt >= 4 || result.status < 500) throw new Error(`HTTP ${result.status} for ${url}`);
        await new Promise(resolve => setTimeout(resolve, attempt * 1000));
    }
}

async function restore(files) {
    for (const [local, { url, sha256 }] of files) {
        if (!url) continue;
        const bytes = await download(url);
        verify(bytes, sha256, url);
        const target = join(root, local);
        // Restore missing inputs. Never overwrite a local edit or follow links.
        if (lstatSync(target, { throwIfNoEntry: false })) {
            assert(lstatSync(target).isFile(), local);
            verify(read(local), sha256, local);
        } else {
            writeFileSync(target, bytes, { flag: "wx" });
        }
        console.log("verified upstream", local);
    }
}

export function decode(bytes, local) {
    const source = new TextDecoder("utf-8", { fatal: true }).decode(bytes);
    // Conservative backstop for human review, including directives in comments.
    const dependency = /\busing\s+(?:module|assembly)\b|#requires\b|\bimport-dscresource\b|(?<!\$)\bconfiguration\s+[\w$]/i;
    assert(!dependency.test(source), `review parse-time dependencies in ${local}`);
    return source;
}

function inputs(files) {
    for (const dir of ["files", "reductions"]) {
        const expected = [...files.keys()].filter(path => path.startsWith(dir + "/"));
        if (dir === "files") expected.push("files/pathological.ps1"); // formatter-only, local
        assert.deepEqual(readdirSync(join(root, dir)).map(name => dir + "/" + name).sort(), expected.sort());
    }
    const cases = {};
    for (const [local, data] of files) {
        assert(lstatSync(join(root, local)).isFile(), local);
        const bytes = read(local);
        verify(bytes, data.sha256, local);
        const name = local.split("/")[1];
        assert(!Object.hasOwn(cases, name), name);
        // Strip an initial UTF-8 BOM like .NET ReadAllText, after hashing raw bytes.
        const source = decode(bytes, local);
        cases[name] = { ...data, local, source };
    }
    return cases;
}

export const digest = tokens => sha(JSON.stringify(tokens));

// Sort object keys only. Child order, nulls, scalar types and all extents
// participate in the digest. The oracle encodes numeric literals as strings.
export function treeDigest(ast) {
    return sha(JSON.stringify(ast, (_, value) => {
        if (!value || typeof value !== "object" || Array.isArray(value)) return value;
        return Object.fromEntries(keys(value).map(key => [key, value[key]]));
    }));
}

function project(sources) {
    const dir = mkdtempSync(join(tmpdir(), "pwsh-corpus-"));
    try {
        writeFileSync(join(dir, "sources.json"), JSON.stringify(sources));
        execFileSync("cargo", [
            "test", "--offline", "--locked", "-p", "pwsh-ast", "--lib",
            "audit::expressions::project_corpus", "--", "--exact", "--ignored",
        ], {
            cwd: join(root, "../.."),
            env: { ...process.env, PWSH_CORPUS_DIR: dir },
            stdio: "inherit",
        });
        return JSON.parse(readFileSync(join(dir, "ast.json")));
    } finally {
        rmSync(dir, { recursive: true, force: true });
    }
}

function oracle(cases) {
    const output = execFileSync("pwsh", ["-NoProfile", "-NonInteractive", "-File", join(root, "reference.ps1")], {
        input: Object.values(cases).map(c => c.local + "\n").join(""),
        encoding: "utf8",
        maxBuffer: 16 * 1024 * 1024,
    });
    const result = {};
    const lines = output.trimEnd().split(/\r?\n/);
    for (let i = 0; i < lines.length; i += 2) {
        const { file, tokens, errors } = JSON.parse(lines[i]);
        const projection = JSON.parse(lines[i + 1]);
        assert.equal(projection.source, cases[file].source);
        assert.deepEqual(projection.errors.map(e => e.id), errors);
        assert(!Object.hasOwn(result, file), file);
        const stream = tokens.map(({ k, start, end }) => [k, start, end]);
        result[file] = {
            errors, count: tokens.length, sha256: digest(stream),
            astSha256: treeDigest(projection.ast), diagnostics: projection.errors,
        };
    }
    assert.deepEqual(keys(result), keys(cases));
    return { pinSha256: sha(pin), samples: result };
}

export function compare(actual, reference, status = "valid") {
    assert(["valid", "invalid", "context"].includes(status));
    assert(Array.isArray(reference.errors));
    assert.equal(reference.errors.length > 0, status !== "valid", "unexpected reference diagnostic status");
    assert.equal(reference.errors.includes("TypeNotFound"), status === "context", "review external type context");
    assert.equal(actual.errors.length > 0, status === "invalid", `Rust errors: ${actual.errors}`);
    assert.equal(actual.tokens.length, reference.count, "token count mismatch");
    assert.equal(digest(actual.tokens), reference.sha256, "token kind or span mismatch");
}

export function compareTree(actual, reference, status) {
    assert.equal(treeDigest(actual.ast), reference.astSha256, "AST field, role or extent mismatch");
    const expected = reference.diagnostics;
    assert.deepEqual(expected.map(e => e.id), reference.errors);
    // Only host resolution of the external base type is outside the parser.
    if (status === "context") assert.deepEqual(reference.errors, ["TypeNotFound"]);
    assert.deepEqual(actual.errors, status === "context" ? [] : expected, "parse diagnostics");
}

function report(cases, samples, actual, trees) {
    assert.deepEqual(keys(trees), keys(cases));
    assert.deepEqual(keys(samples), keys(cases));
    assert.deepEqual(keys(actual), keys(cases));
    const totals = new Map();
    let failures = 0;
    for (const [name, { project, feature, status }] of entries(cases)) {
        let failed = false;
        try {
            compare(actual[name], samples[name], status);
            compareTree(trees[name], samples[name], status);
        } catch (error) {
            failures++;
            failed = true;
            console.error(name, error.message);
        }
        if (!project || status !== "valid" || failed) {
            console.log(name, status, `pwsh errors=[${samples[name].errors}]`, `Rust errors=[${actual[name].errors}]`);
        }
        const groups = project ? [`project ${project}`, `feature ${feature}`] : ["reductions"];
        for (const group of groups) {
            const row = totals.get(group) ?? { valid: 0, invalid: 0, context: 0, mismatched: 0 };
            row[status]++;
            if (failed) row.mismatched++;
            totals.set(group, row);
        }
    }
    console.table(Object.fromEntries([...totals].sort()));
    assert.equal(failures, 0, "review changed corpus results");
}

async function main(mode) {
    assert(["--check", "--restore", "--refresh", "--replay"].includes(mode), mode);
    const files = assets(json("manifest.json"));
    for (const dir of ["files", "reductions"]) assert(lstatSync(join(root, dir)).isDirectory(), dir);
    if (mode === "--restore") await restore(files);
    const cases = inputs(files);
    if (mode === "--restore") return;
    if (mode === "--refresh" || mode === "--replay") {
        const reference = oracle(cases);
        if (mode === "--refresh") writeFileSync(join(root, "oracle.json"), JSON.stringify(reference, null, "\t") + "\n");
        else assert.deepEqual(reference, json("oracle.json"));
        console.log(`PowerShell ${pin} verified ${keys(cases).length} cases`);
        return;
    }
    const { pinSha256, samples } = json("oracle.json");
    assert.equal(pinSha256, sha(pin), "shared pin changed, regenerate the corpus oracle");
    const sources = Object.fromEntries(entries(cases).map(([name, { source }]) => [name, source]));
    const result = execFileSync("cargo", ["run", "--offline", "--locked", "-q", "-p", "pwsh-parser", "--example", "corpus"], {
        cwd: join(root, "../.."),
        input: JSON.stringify(sources),
        maxBuffer: 16 * 1024 * 1024,
    });
    report(cases, samples, JSON.parse(result), project(sources));
}

if (import.meta.filename === process.argv[1]) await main(process.argv[2] ?? "--check");

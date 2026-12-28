import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { assets, compare, decode, digest, verify } from "./check.mjs";

const manifest = () => JSON.parse(readFileSync(new URL("./manifest.json", import.meta.url)));

test("every project has at least two separately licensed, pinned sources", () => {
    const data = manifest();
    assert.deepEqual(Object.keys(data.projects).sort(), [
        "Azure/azure-powershell",
        "PowerShell/DSC",
        "PowerShell/PSReadLine",
        "PowerShell/PSScriptAnalyzer",
        "PowerShell/PowerShell",
        "PowerShell/PowerShellEditorServices",
        "pester/Pester",
    ].sort());
    const inventory = assets(data);
    for (const [repo, entry] of Object.entries(data.projects)) {
        assert(Object.keys(entry.files).length >= 2);
        for (const name of Object.keys(entry.files)) {
            const item = inventory.get("files/" + name);
            assert.equal(item.url, `https://raw.githubusercontent.com/${repo}/${entry.revision}/${entry.files[name].path}`);
        }
    }
});

test("reject moving revisions, unsafe paths and unlinked reductions", () => {
    const data = manifest();
    const entry = data.projects["pester/Pester"];
    const original = entry.revision;
    entry.revision = "main";
    assert.throws(() => assets(data));
    entry.revision = original;
    entry.notice.path = "../LICENSE";
    assert.throws(() => assets(data));
    const orphan = manifest();
    orphan.reductions["class.ps1"].from = "unknown.ps1";
    assert.throws(() => assets(orphan));
});

test("hash original bytes before decoding UTF-8 or stripping the BOM", () => {
    const file = "az-AzError.ps1";
    const bytes = readFileSync(new URL("./files/" + file, import.meta.url));
    const hash = assets(manifest()).get("files/" + file).sha256;
    verify(bytes, hash, file);
    assert.match(decode(bytes, file), /^function /);
    assert.throws(() => verify(bytes.subarray(3), hash, file), /SHA-256 mismatch/);
    assert.throws(() => decode(Buffer.of(0xff), file));
});

test("reject dependency directives before passing inputs to the oracle", () => {
    for (const source of ["UsInG module X", "using assembly x", "#Requires -Modules X", "Configuration Test {}", "Import-DscResource X"]) {
        assert.throws(() => decode(Buffer.from(source), "case"), /parse-time dependencies/);
    }
});

const expected = [["word", 0, 1], ["op", 1, 2]];
const reference = { count: 2, errors: [], sha256: digest(expected) };

test("the complete span stream and each side of a reviewed difference must match", () => {
    const rust = ["word", 0, 2];
    const actual = { tokens: [rust], errors: [] };
    const known = [[rust, ...expected]];
    compare(actual, reference, known);
    assert.throws(() => compare(actual, reference));
    assert.throws(() => compare(actual, reference, [[rust, expected[0], ["op", 1, 3]]]));
    assert.throws(() => compare({ ...actual, tokens: expected }, reference, known));
    assert.throws(() => compare({ ...actual, tokens: [["word", 0, 3]] }, reference, known));
});

test("syntax errors and resolution failures stay distinct from valid cases", () => {
    const clean = { tokens: expected, errors: [] };
    const invalid = { ...reference, errors: ["MissingEndCurlyBrace"] };
    const context = { ...reference, errors: ["TypeNotFound"] };
    compare(clean, reference);
    compare(clean, context, [], "context");
    compare({ ...clean, errors: ["unbalanced-open-delimiter"] }, invalid, [], "invalid");
    assert.throws(() => compare(clean, invalid, [], "invalid"));
    assert.throws(() => compare(clean, context));
    assert.throws(() => compare(clean, invalid, [], "context"));
});

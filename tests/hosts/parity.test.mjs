// Compare actual UTF-8 bytes. In particular, never trim, normalize or strip a BOM.
import assert from "node:assert/strict";
import { isUtf8 } from "node:buffer";
import { execFileSync, spawnSync } from "node:child_process";
import { appendFileSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { after, test } from "node:test";

import { getPath } from "dprint-plugin-pwsh";
import plugin from "dprint-plugin-pwsh/package.json" with { type: "json" };
import * as npm from "pwsh-formatter";
import wrapper from "pwsh-formatter/package.json" with { type: "json" };
// A distinct module URL keeps the direct instance separate from npm's lazy loader.
import * as wasm from "../../packages/formatter/dist/pwsh_formatter_wasm.js?direct";

const options = { indentWidth: 2, endOfLine: "auto" };
const dir = mkdtempSync(join(tmpdir(), "pwsh-hosts-"));
after(() => rmSync(dir, { recursive: true, force: true }));
writeFileSync(join(dir, "options.json"), JSON.stringify(options));
writeFileSync(join(dir, "dprint.json"), JSON.stringify({ pwsh: options, plugins: [getPath()] }));

const debug = resolve(process.env.CARGO_TARGET_DIR ?? "target", "debug");
const bin = name => join(debug, name + (process.platform === "win32" ? ".exe" : ""));
const cli = bin("psfmt");
const dprint = process.env.DPRINT_BIN ?? "kprint";
wasm.initSync({ module: readFileSync("packages/formatter/dist/pwsh_formatter_wasm_bg.wasm") });

function native(source) {
    return JSON.parse(execFileSync(bin("examples/host"), { input: JSON.stringify([source, options]) }));
}

const versions = {
    rust: native("").version,
    cli: execFileSync(cli, ["--version"], { encoding: "utf8" }).trim(),
    wasm: wasm.version(),
    npm: wrapper.version,
    npmWasm: await npm.version(),
    plugin: plugin.version,
    dprint: execFileSync(dprint, ["--version"], { encoding: "utf8" }).trim(),
    node: process.version,
};

function run(command, args, input, status) {
    const result = spawnSync(command, args, { cwd: dir, input });
    if (result.error) throw result.error;
    const stderr = result.stderr.toString();
    assert.equal(result.status, status, `${command} exited with ${result.signal ?? result.status}: ${stderr}`);
    if (status !== 0) assert.match(stderr, /\[formatting-skipped\]/);
    return result.stdout;
}

function checkBytes(actual, expected) {
    if (actual.equals(expected)) return;
    let offset = 0;
    while (actual[offset] === expected[offset]) offset++;
    const byte = value => value === undefined ? "EOF" : `0x${value.toString(16).padStart(2, "0")}`;
    throw new Error(`First differing byte at offset ${offset}: expected ${byte(expected[offset])}, got ${byte(actual[offset])}`);
}

test("report UTF-8 offsets, including differences at EOF", () => {
    const input = Buffer.from("😀x");
    assert.throws(() => checkBytes(input, Buffer.from("😀y")), /offset 4:/);
    assert.throws(() => checkBytes(input, Buffer.from("😀")), /offset 4: expected EOF/);
    assert.throws(() => checkBytes(Buffer.from("😀"), input), /offset 4: .*got EOF/);
});

function compare(name, input, expected, malformed = false) {
    test(name, async () => {
        assert(isUtf8(input), "corpus inputs must be UTF-8");
        const file = join(dir, name);
        const hosts = {
            rust: bytes => native(bytes.toString()),
            psfmt: bytes => run(cli, ["--config", "options.json"], bytes, malformed ? 4 : 0),
            wasm: bytes => wasm.format(bytes.toString(), options),
            npm: bytes => npm.format(bytes.toString(), options),
            dprint(bytes) {
                writeFileSync(file, bytes);
                // Each pass must actually call the plugin, even when the file is unchanged.
                run(dprint, ["fmt", "--incremental=false", "--skip-stable-format", name], undefined, malformed ? 1 : 0);
                return readFileSync(file);
            },
        };
        let reference = expected;
        for (const [host, format] of Object.entries(hosts)) {
            let bytes = input;
            for (const pass of [1, 2]) {
                try {
                    const result = await format(bytes);
                    if (Buffer.isBuffer(result)) {
                        bytes = result;
                    } else {
                        assert.equal(result.formatted, !malformed);
                        bytes = Buffer.from(result.text);
                    }
                    reference ??= bytes; // First native pass for upstream files.
                    checkBytes(bytes, reference);
                } catch (error) {
                    const report = { name, host, pass, error: String(error), options, versions };
                    if (expected) report.source = input.toString();
                    else report.path = `tests/corpus/files/${name}`;
                    const json = JSON.stringify(report, null, 2);
                    if (process.env.GITHUB_STEP_SUMMARY) {
                        appendFileSync(process.env.GITHUB_STEP_SUMMARY, `\n\`\`\`json\n${json}\n\`\`\`\n`);
                    }
                    throw new Error(json, { cause: error });
                }
            }
        }
    });
}

for (const name of readdirSync("tests/corpus/files")) {
    compare(name, readFileSync(join("tests/corpus/files", name)));
}

// Small independent expectations also catch mistakes shared by all five hosts.
compare("bom.ps1", Buffer.from("\uFEFF$x=1\n"), Buffer.from("\uFEFF$x = 1\n"));
compare("tabs.ps1", Buffer.from("IF($x){\n\t\t$x=1\n}\n"), Buffer.from("if ($x) {\n  $x = 1\n}\n"));
compare("crlf.ps1", Buffer.from("if($x){\r\n1\r\n}\r\n"), Buffer.from("if ($x) {\r\n  1\r\n}\r\n"));
compare("unicode.ps1", Buffer.from("$a='e\u0301😀'"), Buffer.from("$a = 'e\u0301😀'"));
const broken = Buffer.from("function f {\n\t$x=1\n");
compare("incomplete.ps1", broken, broken, true);

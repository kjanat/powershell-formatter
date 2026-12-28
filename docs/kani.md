# Bounded checks with Kani

[CI](../.github/workflows/kani.yml) checks parser and AST changes, runs
weekly and accepts manual runs. Each job summary includes the command,
Kani and CBMC versions, individual results and failing assertions. Ordinary
Rust builds and tests need no verifier.

## Reproduce

On x86-64 Linux with rustup and mise, run from the repository root.

```sh
rustup install
mise exec kani-verifier -- make kani
```

The [mise pin](../mise.toml) selects prebuilt QuickInstall launchers.
On first use, Kani downloads its release bundle and installs its matching
Rust toolchain. To isolate a result, run
`mise exec kani-verifier -- cargo kani -p pwsh-ast --harness insertion_rolls_back`.

Keep unwinding assertions enabled. The
bounds below allow for the loop exit check. An insufficient bound fails
verification.

## Results and scope

Kani 0.69.0 with CBMC 6.11.0 on x86-64 Linux verified six properties and
found the expected counterexample in one negative control.

| Harness                  | Inputs and property                                                                                                                                            |   Unwind | Result                |
| ------------------------ | -------------------------------------------------------------------------------------------------------------------------------------------------------------- | -------: | --------------------- |
| `span_arithmetic`        | Two ordered pairs of arbitrary `usize` endpoints and any offset. Length, containment, caret overlap and smallest enclosing span.                               | No loops | Pass                  |
| `utf8_slices`            | Every valid four-byte UTF-8 buffer and every ordered pair of character boundaries, including EOF. Slice length and bytes agree. An astral scalar is reachable. |        6 | Pass                  |
| `utf16_positions`        | All character boundaries of `é🎉\r\n文` and all `u32` columns on line one. Check UTF-16 positions, round trips and clamping.                                   |       12 | Pass                  |
| `insertion_rolls_back`   | Insert two edges. A duplicate or unknown second child must leave the original leaf unparented and the edge list empty.                                         |        3 | Pass                  |
| `unique_parents`         | A second owner cannot claim the same leaf. The original edge, parent and root survive.                                                                         |        2 | Pass                  |
| `traversal`              | Visit a two-node tree with either `Continue` or `Skip`. Check exact preorder, visit count and termination.                                                     |        3 | Pass                  |
| `inclusive_end_is_wrong` | Test an intentionally inclusive upper bound for `0..1` with every `u8` offset.                                                                                 | No loops | Expected failure at 1 |

[Span proofs](../crates/pwsh-parser/src/proofs.rs) use byte offsets. A
UTF-16 column inside a surrogate pair maps to the scalar start. A byte
offset between CR and LF round-trips to the CR. These cases and the
exclusive end have [ordinary Rust tests](../crates/pwsh-parser/src/span.rs).
Removing `#[kani::should_panic]` from the control makes Kani exit unsuccessfully
on the inclusive assertion. For a new counterexample, reduce it to a Rust
regression test, fix the implementation and rerun both suites.

[Arena proofs](../crates/pwsh-ast/src/tree/proofs.rs) call `Builder::add`
and `Ast::visit` separately. The visitor receives a hand-built, connected
arena. `ManuallyDrop` excludes destruction of unrelated node variants from
the model. These checks assume successful allocation and cover only the
listed shapes. They do not establish bounds for a full parser, arbitrary
depths or destructors. Keep the [deep traversal and drop tests](../crates/pwsh-ast/tests/tree.rs)
for those paths.

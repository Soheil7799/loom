# GPUI, vendored, with the patches loom carries until Zed merges them

`zed/` holds GPUI's crates from Zed `f98c2c100d217ace3ca99564cfc4573612d43d47` (2026-11-24),
patched. Only these 21 crates, all Apache-2.0 (each `Cargo.toml`'s `license` checked; the text is
`zed/LICENSE-APACHE`; Zed ships no NOTICE file): bench_metrics, collections, gpui, gpui_apple,
gpui_ios, gpui_linux, gpui_macos, gpui_macros, gpui_platform, gpui_shared_string, gpui_util,
gpui_web, gpui_wgpu, gpui_windows, http_client, refineable (with derive_refineable), scheduler,
sum_tree, zlog, ztracing, ztracing_macro. Every other Zed crate is GPL-3.0 and never comes in.

`zed/Cargo.toml` is Zed's root manifest with `members` trimmed to those crates, so their
`workspace = true` entries resolve. `vendor/` is excluded from loom's workspace: the crates build
only as `loom-gpui`'s path dependencies, and loom's root `Cargo.toml` repeats Zed's three
`[patch.crates-io]` entries (cargo ignores a path dependency's own).

`all-patches-f98c2c1.diff` is the whole change on that commit, PRs and local edits together.

## Applied, in this order (diffs in `prs/`)

1. #67098 "gpui: Wrap right-to-left paragraphs in reading order" (`line_layout.rs`, `elements/text.rs`)
2. #64542 "gpui: Keep text decorations aligned across wrapped lines" (`line.rs`)
3. #66696 "gpui: Keep right-to-left text inside its terminal cells" (`line_layout.rs`)
4. #67137 "gpui_wgpu: Keep fallback fonts without a Latin glyph in the fallback chain": only
   `crates/gpui_wgpu/src/cosmic_text_system.rs` (its test-font binaries are for Zed's tests)

Local edits, each marked `// loom:` in the code:
- `trim_prefix` became `strip_prefix` in `gpui_linux/src/linux/platform.rs` and
  `gpui_macros/src/derive_inspector_reflection.rs`. Zed wants Rust 1.100
  (`zed/rust-toolchain.toml`); loom builds with stable, and these two calls are all that needs
  more than 1.99. Drop them once stable is 1.100 everywhere loom is built; no
  `rust-toolchain.toml` for loom until then.
- `gpui/examples/image/black-cat-typing.gif` (4.5 MB) left out: only that example uses it.

## Not applied (kept in `prs/` for reference)

- #67197: another fix of the same function as #67098; conflicts with it.
- #60115: forces every line to LTR, undoing RTL paragraphs.
- #57239 (closed, unmerged, about 1,000 lines): bidi-aware caret and range mapping; doesn't
  apply. loom does carets itself.
- #57237, #67281: Windows only.

## Re-vendoring

1. Sparse, blob-less clone of the new Zed commit, outside the repo:
   `git clone --filter=blob:none --sparse https://github.com/zed-industries/zed`, then
   `git sparse-checkout set` with `/Cargo.toml /rust-toolchain.toml /LICENSE-APACHE` and
   `crates/<name>` for each crate above (add any new crate GPUI now depends on, after checking
   it is Apache-2.0).
2. For each PR in the order above: drop it if merged upstream; otherwise fetch its current diff
   (`https://github.com/zed-industries/zed/pull/<n>.diff`, into `prs/`) and `git apply --3way`.
   Fix small conflicts by hand; if a PR no longer applies, check its newer revision first.
3. Re-apply the local edits only if still needed. Trim the root `Cargo.toml`'s `members`.
4. Save `git diff HEAD` as `all-patches-<commit>.diff` (delete the old one); update this file.
5. Replace `zed/` with the clone's root files and crates (no `.git`), and check every crate's
   `license` field again.
6. Test: `cargo test -p loom-gpui`, the Persian checks (wrapped Persian paragraphs read from the
   first row, underline and strike follow right-aligned text, a font without Latin glyphs still
   falls back), and the perf gates.
7. One commit: "GPUI: Zed <short commit> (patches #…)".

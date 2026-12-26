# Rust code style

Source of truth: `rustfmt.toml`, `.editorconfig`, `rust-toolchain.toml`, and the
workspace lints in `Cargo.toml`. This page explains what a tool enforces, what is
convention, and where the Rust house style intentionally differs from the Sentinel
C# guide in `SentinelModManagerV/docs/code-style.md`.

Enforcement layers:

| Layer | Tool | When |
|---|---|---|
| Formatting: wrapping, indentation, imports | rustfmt 1.9 (stable, `rustfmt.toml`, `max_width: 100`) | `cargo fmt --all`, review gate |
| Style and correctness lints | workspace lints in `Cargo.toml`, `unsafe_op_in_unsafe_fn = "deny"` | every build |
| Editor behaviour while typing | `.editorconfig` | IDE, immediately |

Status labels used below:

- **[enforced]**: a tool fixes or fails it.
- **[documented]**: convention for reviewers and agents; no tool checks it yet.
- **[deviation]**: house rule that intentionally differs from the Sentinel C# guide.

## Formatting

| Rule | Status |
|---|---|
| 4-space Rust indentation, spaces only | [enforced] |
| Column limit 100; rustfmt decides where to break | [enforced] |
| Rust standard braces (opening brace on the same line); rustfmt owns layout | [enforced] |
| One statement per line | [enforced] |
| `use` directives sorted and grouped by rustfmt | [enforced] |
| Trailing commas follow rustfmt, not hand edits | [enforced] |
| 2-space indentation for TOML, JSON, YAML and props-style files | [enforced] |
| Line endings follow `.gitattributes`; shader-hash inputs stay LF | [enforced] |
| No em dash character in comments or user-facing text | [documented] |
| Comments explain why, not what the next line already says | [documented] |

House deviations from the Sentinel C# guide:

- The C# guide uses Allman braces. Rust uses the standard brace style, and stable
  rustfmt is the single owner of Rust layout. Forcing Allman would require nightly
  rustfmt and would fight every editor and `cargo fmt`, so Rust keeps the standard
  style. This is a deliberate language difference, not an oversight.
- The C# guide names files and folders `PascalCase`. Rust modules and files are
  `snake_case`, because the module path is the file path.
- The C# guide uses 2-space indentation for XAML and project files. Rust source uses
  4 spaces; TOML, JSON and YAML keep the 2-space house rule.

## Organization

- `mod` declarations come first, then `use` groups, then the public surface. [documented]
- Group imports as standard library, external crates, workspace crates, then local modules,
  with one blank line between groups. [documented]
- Public items carry `///` documentation. Modules carry `//!` documentation that states the
  contract, not the file name. [documented]
- Prefer `pub(crate)` over `pub` until an item is genuinely part of the crate API. [documented]
- Keep the module tree flat where the area allows it; do not add a folder for one file. [documented]
- Library crates return typed errors with `thiserror`. The binary crate uses `anyhow` at the
  command boundary. [documented]

## Naming

- Modules, functions, methods, locals and parameters: `snake_case`. [enforced]
- Types, traits, enum variants and type parameters: `PascalCase`. [enforced]
- Constants and statics: `SCREAMING_SNAKE_CASE`. [enforced]
- Acronyms count as one word: `Gfx10`, `Rpc`, not `GFX10` or `RPC`. [documented]
- Crates are `kebab-case` with the `sentinel-` prefix in `Cargo.toml`; the imported name is
  `snake_case` (`sentinel-core` becomes `sentinel_core`). [enforced]
- Files are `snake_case` after the module they hold. [documented]
- Lifetimes stay short and lowercase unless a longer name prevents a real ambiguity. [documented]

## Rust guidelines

- Take the most restrictive borrowed input that works: `&str`, `&[T]`, `&Path`. Hand over
  ownership only when ownership transfers. [documented]
- Prefer `?` and typed errors over `unwrap` and `expect`. In tests and proven invariants,
  `expect` is allowed with a message that names the invariant. [documented]
- Keep `unsafe` blocks small. When a block has a non-obvious invariant, put a `// SAFETY:`
  line directly above it stating that invariant. [documented]
- Scope every `#[allow(...)]` to the smallest item and add the reason. [documented]
- Use `tracing` in library crates; the binary owns user-facing output. [documented]
- Prefer named structs over tuple returns once a return has more than two fields. [documented]
- Keep iterator chains single-line or split them into named steps. A long mixed chain is a
  review finding, not a style preference. [documented]
- Prefer `const`, then `readonly` equivalents (`static` with care), then runtime values.
  Name magic numbers. [documented]
- Field initializers and `Default` are preferred over repetitive constructors. [documented]
- Attributes go one per line, directly above the item. [documented]
- Lambdas stay one-liners or become a named function. [documented]

## Comments

Comments follow the antislop code rules:

- One comment per logical block, not one per line.
- No decorative banners (`// =====`, `// -----`), ALL-CAPS section labels, end markers,
  emoji, or comments that restate the declaration below them.
- A comment survives when it names a constraint, a workaround, a protocol detail, a security
  consideration, a performance trade-off, or a non-obvious invariant.
- Keep every comment to one line, or two when the second line carries a new fact.
- No em dash character. Use a comma, period, colon, or parentheses.

## The formatting gate

Formatting is owned by rustfmt. Before review, run:

```powershell
cargo fmt --all
```

To check without writing:

```powershell
cargo fmt --all -- --check
```

Style and correctness diagnostics stay visible as build warnings. The workspace lint
table in `Cargo.toml` is the source of truth; a lint becomes an error only after the
whole workspace is clean under it.

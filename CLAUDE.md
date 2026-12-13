# Coding Rules

## Responses
- Be very concise. Keep responses minimal and on point, but never omit important information.

## Layout
- Keep the top level uncluttered as much as possible, only leave files there that have to be there, put other files in nice subfolders

## Imports
- Never import a module: no `use std::fs;`, `use std::io;`, `use std::{env, fs};` or `use std::fs::{self, File};`. A bare `fs::read` or `io::Error` hides where it comes from.
- Never glob import: no `use std::*;`, `use std::io::*;` or the like. The one exception is `use super::*;` in a test module.
- Prefer the full path at the call site, such as `std::fs::read_to_string(path)`. When the path is too long to read comfortably, import the specific item, such as `use std::path::PathBuf;`.

## Visibility
- An item is private or `pub`, never `pub(crate)`, `pub(super)` or `pub(in …)`. Make it `pub` only when another file uses it.
- In a library, keep internal modules private and `pub use` just what other crates need. A private module at the crate root is visible to the whole crate. Make a module `pub` only when most of it is public or the sub-folder reads better.

## Comments
- Strongly prefer no comments. Clear function and variable names should carry the meaning.
- Comment only when the *why* behind a decision isn't obvious from the code, and that should be rare.
- A comment is a last resort for something the code can't express. Never restate what the code already says.

## Functions
- Keep functions very short.
- Each function does exactly one thing. Small, well-named functions document themselves.

## Function Ordering

- Functions should appear in order of salience: when trying to understand a file, the most important file should be at the top, then the ones it calls, and so on. So the main function should usually be the first function.

## Testing
- Unit test everything thoroughly.
- Cover every branch in unit tests: each arm of a `match`, both sides of an `if`, and every early return or `?` error path. `script/check.sh` fails when line or region coverage drops below 99%.
- Tests must assert real behaviour. A test that only runs code to raise the coverage number, without checking what it did, doesn't count.
- Put dependencies behind traits so they can be mocked, and use the `autospy` crate for test doubles where it fits.

## UI parity
- Keep the terminal chat (`ui-linux`'s `tui/`) and the web page (`ui-web`) in feature parity as much as possible. Put behaviour they share in `ui_lib::chat`, so each UI only draws it. A feature, key or message added to one goes into the other in the same change, unless the medium makes it impossible; then say why in `docs/decisions.md`.

## End-to-end demo
- Whatever can easily be added to the e2e demo (`crates/e2e`, run by `script/demo.sh`) goes into it in the same change: a new tool gets a keyword rule in `keyword_model.rs`, the setting that turns it on goes into the demo's config, and `tests/demo.rs` exercises it. Leave something out only when the demo cannot reasonably run it, such as hardware the host lacks.

## Design decisions
- When you make or change a major design decision, record it in `docs/decisions.md`: what was decided and why, in a few lines. Update or remove entries that no longer hold.

## Tasks
- Record every piece of future work as its own file in `docs/tasks/todo/`, named in kebab case, such as `ota-updates.md`. Don't keep to-do lists anywhere else.
- Title it as a user story: `# As a <user> I can <action> so that <value>`.
- Then a short explanation: the context and why it matters, the files and crates involved, constraints, design choices already made, and open questions. A future session must be able to do the task from this file alone, so be thorough but concise.
- End with `## Acceptance criteria`, a list of `Given … when … then …` statements that can each be checked.
- When a change finishes a task, move its file to `docs/tasks/done/` in that same change.

## Worktrees
- Do every code change in your own git worktree on its own branch, never in the main checkout. Several Claude sessions often work on this repo at once, and edits to a shared working tree overwrite each other.
- Create the worktree with `script/new-worktree.sh <branch>`. It gives the worktree its own build cache, a reflink copy of the main checkout's, so the first check is warm. Never symlink `target` folders between worktrees: cargo then makes the worktrees wait on each other's builds and rebuild each other's crates.
- While working, build and test only the crates you change (`cargo test -p <crate>`); run the full `script/check.sh` before finishing.
- When the user says they are happy that a feature is done: merge its branch into `master`, push `master` to `origin`, then delete the feature's worktree.

## Before finishing any code change
A change to Markdown files alone (`*.md` outside `crates/`) needs no build or test run: check its relative links resolve instead. Any other change, run the check script and fix every warning, lint and failure before calling the work done:

```sh
script/check.sh
```

It checks formatting, runs clippy for the native, wasm and ESP32 (`riscv32imc-unknown-none-elf`) targets, runs every unit test under `cargo llvm-cov` and fails below 99% line or region coverage, runs the end-to-end tests, and builds all the binaries, including the web page, the ESP32 firmware (`crates/runner-esp32`, outside the workspace like `crates/runner-embedded`, whose tests it also runs) and the Pi Zero 2 W cross compile. When you add a new kind of check, crate or target, add it to `script/check.sh` too.

`script/install-dev-deps.sh` sets up everything the checks need, so a fresh machine passes `script/check.sh` after running it. Whenever the check needs something new from the machine (a package, a tool, a target or a system setting), add the step that provides it to `script/install-dev-deps.sh` in the same change.

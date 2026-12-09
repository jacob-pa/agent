# Coding Rules

## Layout
- Keep the top level uncluttered as much as possible, only leave files there that have to be there, put other files in nice subfolders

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
- Put dependencies behind traits so they can be mocked, and use the `autospy` crate for test doubles where it fits.

## Before finishing any code change
Run all of the following and fix every warning, lint and failure before calling the work done:

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

`--workspace` matters: the `web` crate is outside `default-members`, so plain `cargo clippy` and `cargo test` skip it. Its logic tests run natively. When it changes, also lint the wasm build:

```sh
cargo clippy -p web --target wasm32-unknown-unknown -- -D warnings
```

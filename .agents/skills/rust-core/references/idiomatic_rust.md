# Rust Core: Idiomatic Patterns & Philosophy

## Core Philosophy

1.  **Safety First**: `unsafe` is forbidden unless the user explicitly requests it and provides a rationale. Even then, you must wrap it in a `// SAFETY:` comment.
2.  **Expression-Oriented**: Rust is an expression language. Use this.
    - _Bad_: `let mut x = 0; if condition { x = 1; } else { x = 2; }`
    - _Good_: `let x = if condition { 1 } else { 2 };`
3.  **Type-Driven Design**: Make invalid states unrepresentable. Use `enum`s to encode state machines.

## Idiomatic Patterns

### Error Handling

- **Libraries**: Use `thiserror`.
  ```rust
  #[derive(thiserror::Error, Debug)]
  pub enum MyError {
      #[error("IO failed: {0}")]
      Io(#[from] std::io::Error),
      #[error("Invalid data: {0}")]
      InvalidData(String),
  }
  ```
- **Applications**: Use `anyhow::Result`.
  ```rust
  fn run() -> anyhow::Result<()> {
      let content = std::fs::read_to_string("config.ron")?;
      Ok(())
  }
  ```

### Iterators vs Loops

- Prefer `Iterator` combinators for transformation and filtering.
- _Bad_:
  ```rust
  let mut results = Vec::new();
  for item in items {
      if item.is_valid() {
          results.push(item.process());
      }
  }
  ```
- _Good_:
  ```rust
  let results: Vec<_> = items.iter()
      .filter(|i| i.is_valid())
      .map(|i| i.process())
      .collect();
  ```

### Option & Result Combinators (Monadic Chaining)

- **Monadic Railway Pattern**: Prefer `.map()`, `.and_then()`, `.map_err()`, `.or_else()`, `.transpose()`, `.inspect()`, and `?` over nested imperative branching.
- **Avoid Imperative Nesting**:
  - _Bad (Nested Match Pyramid)_:
    ```rust
    if let Some(user) = fetch_user(id) {
        if let Some(profile) = user.get_profile() {
            if let Ok(data) = profile.load_data() {
                // ...
            }
        }
    }
    ```
  - _Good (Monadic Composition)_:
    ```rust
    let data = fetch_user(id)
        .and_then(|u| u.get_profile())
        .ok_or(MyError::NotFound)?
        .load_data()?;
    ```

- **Monadic Error Mapping**: Use `.map_err(MyError::from)` or `thiserror` `#[from]` for seamless monadic error propagation across layer boundaries.

### Function Signatures & Borrowed Types (Avoid `&String` / `&Vec`)

- **Take Slices over Borrowed Containers**: Prefer `&str` over `&String`, and `&[T]` over `&Vec<T>`. Accepting `&String` or `&Vec<T>` restricts callers to heap-allocated types and forces unnecessary allocations.
  - _Bad_:
    ```rust
    fn greet(name: &String) { println!("Hello, {name}"); }
    fn sum(items: &Vec<i32>) -> i32 { items.iter().sum() }
    ```
  - _Good_:
    ```rust
    fn greet(name: &str) { println!("Hello, {name}"); }
    fn sum(items: &[i32]) -> i32 { items.iter().sum() }
    ```
- **Deref Coercion**: Types like `String`, `Vec<T>`, `PathBuf`, and `OsString` coerce via `Deref` to `&str`, `&[T]`, `&Path`, and `&OsStr`.
- **Flexible Generic Parameters**: For struct setters and builders, accept `impl Into<String>` or `impl AsRef<str>` to minimize caller allocation friction:
  ```rust
  pub fn with_name(mut self, name: impl Into<String>) -> Self {
      self.name = name.into();
      self
  }
  ```
- **Clippy Detection**: Rely on `clippy::ptr_arg` (`warn` / `deny`) to automatically catch `&String`, `&Vec`, and `&PathBuf` argument anti-patterns.

### Static Analysis & DeepSource Idioms

- **Empty `String` Initializers (`RS-W1079`)**: Use `String::default()` instead of `String::new()` in all non-`const` code (`description: String::default()`).
- **Shallow Cyclomatic Complexity (`RS-R1000`)**: Keep `match` blocks, status mappers, and service orchestrators ≤ 12 branches by extracting cohesive domain helpers instead of monolithic handlers.
- **Range Wildcard Destructuring (`RS-W1213`)**: Prefer `let (id, host, ..) = row;` over repeated trailing `_` placeholders (`let (id, host, _, _, _) = row;`).
- **Boolean Assertions (`RS-W1024`)**: Replace `assert_eq!(flag, true|false)` with `assert!(flag)` / `assert!(!flag)`, or `assert_eq!(val.as_bool(), Some(true|false))` for `serde_json::Value`.
- **Combined `Option` Mapping + Fallback (`RS-W1072`)**: Collapse `.map(f).unwrap_or(g)` into `.map_or(g, f)` and `.map(f).unwrap_or_else(g)` into `.map_or_else(g, f)`.
  - _Bad_: `opt.map(|s| s.trim()).unwrap_or("")` / `opt.map(|a| a.name.clone()).unwrap_or_else(|| "None".to_string())`
  - _Good_: `opt.map_or("", |s| s.trim())` / `opt.map_or_else(|| "None".to_string(), |a| a.name.clone())`
- **No `match` on `bool` (`RS-C1011`)**: Use `if`/`else` rather than matching on `true`/`false`.
  - _Bad_: `match is_admin(&user) { true => Ok(user), false => Err(forbidden) }`
  - _Good_: `if is_admin(&user) { Ok(user) } else { Err(forbidden) }`
- **Bounded Clamping (`RS-W1069`)**: Use `.clamp(min, max)` instead of chained `.max(min).min(max)`, guarding `max <= min` when runtime upper bounds may fall below `min`.
  - _Bad_: `delta.max(Decimal::ZERO).min(cap)`
  - _Good_: `if cap <= Decimal::ZERO { Decimal::ZERO } else { delta.clamp(Decimal::ZERO, cap) }`

## Project Strictness

- **Async/Await**: Use `tokio` as the default runtime.
- **Formatting**: Strictly adhere to `rustfmt`. Code must pass `cargo fmt --check`.
- **Modules**: Keep `main.rs` small. Move logic to `lib.rs` or submodules (`src/my_module/mod.rs` or `src/my_module.rs`).
- **Visibility**: All fields in structs are private by default. Use `pub(crate)` for internal sharing, `pub` only for API surface.
---
name: sonarqube-guard
description: Implementation guide for satisfying SonarQube, SonarCloud, and DeepSource static analysis standards across Rust code, email templates, and database migrations.
version: 2.0.0
rpi_phase: Implementation
trigger:
  - Generate Rust struct, enum, function, or module
  - Create or edit HTML email templates
  - Read environment variables with env::var
  - Modify database migrations or SQL files
  - Resolve SonarQube, SonarCloud, or DeepSource static analysis issues
capabilities:
  - Enforce doc coverage on public types, fields, and variants
  - Disallow raw string literals in env::var calls
  - Enforce std::env::temp_dir for temporary files
  - Standardize HTML template headers and accessibility contrast
  - Guard database migration immutability and exclusions
  - Verify panic-free zero-unwrap error handling
---

# SonarQube & DeepSource Hygiene Guard

> **Authority**: [CONSTRAINTS.md](../../../CONSTRAINTS.md) defines the non-negotiable project quality contract and pass/fail thresholds. This skill provides the code transformations, structural patterns, and implementation guidance required to meet those static analysis gates.

---

## Core Transformation Patterns

### 1. Full Doc Coverage (`RS-D1001`, `missing_docs`)
- Every public `struct`, `enum`, `fn`, `trait`, and `mod` MUST have a `///` doc comment.
- Every **public struct field** and **enum variant** MUST have an individual `///` doc comment.
- Module declarations in `lib.rs` / `mod.rs` MUST be documented.

```rust
/// Represents a guest booking hold status.
pub enum HoldStatus {
    /// Hold has been reserved and is pending payment confirmation.
    Pending,
    /// Hold was confirmed following a successful payment capture.
    Confirmed,
}
```

### 2. Strongly-Typed Environment Access (`RS-W1015`)
- NEVER pass raw string literals into `std::env::var("KEY")`.
- Declare a static constant or encapsulate configuration in a dedicated struct:

```rust
// BAD
let secret = std::env::var("JWT_SECRET")?;

// GOOD
static JWT_SECRET_ENV: &str = "JWT_SECRET";
let secret = std::env::var(JWT_SECRET_ENV)?;
```

### 3. Cross-Platform Temporary Directories (`RS-S1003`)
- NEVER hardcode `"/tmp"` or platform-specific paths.
- Always invoke `std::env::temp_dir()`:

```rust
// BAD
let path = std::path::Path::new("/tmp/upload.jpg");

// GOOD
let path = std::env::temp_dir().join("upload.jpg");
```

### 4. Idiomatic Initializers (`RS-W1079`)
- Prefer `String::default()` over `String::new()` in all non-`const` production code, struct literals, closures, and tests (`const` items remain exempt since `Default::default()` is not `const`).

### 5. HTML Email Template Standards (Sonar S5254, S5148, WCAG AA)
- Must declare `<!DOCTYPE html>` and `<html lang="en">`.
- Must include `<head><meta charset="utf-8"><title>Descriptive Title - Our Places</title></head>`.
- Interactive elements and text must satisfy WCAG 2.1 AA contrast ratios ($\ge 4.5:1$).

### 6. Database Migration Immutability
- NEVER edit applied migration scripts in `db_core/migrations/` (modifying invalidates SQLx checksums).
- Verify that `**/db_core/migrations/**` remains excluded in `.sonarcloud.properties`, `sonar-project.properties`, and `.deepsource.toml`.

### 7. Zero-Panic Error Propagation (`RS-W1072`)
- NEVER use `.unwrap()` or `.expect()` in production code paths.
- Propagate errors using `?`, `.unwrap_or_default()`, or monadic combinators (`.and_then()`, `.map()`).
- Suppressions (`// skipcq:`) lower the bar and MUST be logged in [CONSTRAINTS.md](../../../CONSTRAINTS.md#4-exceptions-log).

### 8. Cyclomatic Complexity (`RS-R1000`)
- Keep `match`, status-mapping, and dispatch functions shallow (≤ 12 branches per function).
- Never grow a single `match` block past 20+ arms; extract cohesive domain helpers (e.g., `db_currency_or_promo_status_code`, `is_db_domain_conflict`) so each function stays focused and low-complexity.

### 9. Tuple & Struct Destructuring Wildcards (`RS-W1213`)
- NEVER repeat multiple trailing `_` wildcards in a `let` destructuring pattern (e.g., `let (a, b, _, _, _) = ...;`).
- Use `..` instead: `let (a, b, ..) = ...;`.

### 10. Boolean Assertions in Tests (`RS-W1024`)
- NEVER write `assert_eq!(expr, true)` or `assert_eq!(expr, false)`.
- For `bool` expressions, use `assert!(expr)` or `assert!(!expr)`.
- For `serde_json::Value` fields, compare `.as_bool()` against `Some(true)` / `Some(false)`: `assert_eq!(val["flag"].as_bool(), Some(false))` (or `assert_eq!(val["flag"].as_bool(), Some(true))`).

---

## Pre-Commit Verification Checklist

- [ ] All new or modified public structs, fields, enums, variants, and functions have `///` doc comments
- [ ] No raw string literals in `env::var(...)` calls
- [ ] No hardcoded `/tmp` paths; uses `std::env::temp_dir()`
- [ ] No non-`const` `String::new()` calls; uses `String::default()`
- [ ] No functions exceeding shallow cyclomatic complexity (large `match` blocks split into cohesive helpers)
- [ ] No `let` destructuring patterns with repeated trailing `_` wildcards (uses `..`)
- [ ] No `assert_eq!(..., true)` or `assert_eq!(..., false)` in tests (uses `assert!`/`assert!` negated or `.as_bool()` with `Some(...)`)
- [ ] HTML email templates include `lang="en"`, `<head>`, `<meta charset="utf-8">`, and `<title>`
- [ ] Zero `.unwrap()` / `.expect()` in production code paths
- [ ] No modifications to previously applied database migrations
- [ ] Any necessary suppressions (`// skipcq`) are recorded in [CONSTRAINTS.md](../../../CONSTRAINTS.md#4-exceptions-log)

---

## Detailed References & Before/After Catalog
* For code transformations, suppression tags, and exclusion configurations, see **[REFERENCE.md](REFERENCE.md)**.

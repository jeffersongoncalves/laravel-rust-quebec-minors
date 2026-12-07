![Laravel Rust Quebec Minors](banners/laravel-rust-quebec-minors.png)

# Laravel Rust Quebec Minors

[![Release](https://img.shields.io/github/v/release/jeffersongoncalves/laravel-rust-quebec-minors?style=flat-square)](https://github.com/jeffersongoncalves/laravel-rust-quebec-minors/releases)
[![Tests](https://img.shields.io/github/actions/workflow/status/jeffersongoncalves/laravel-rust-quebec-minors/tests.yml?branch=main&label=tests&style=flat-square)](https://github.com/jeffersongoncalves/laravel-rust-quebec-minors/actions/workflows/tests.yml)
[![License](https://img.shields.io/github/license/jeffersongoncalves/laravel-rust-quebec-minors?style=flat-square)](LICENSE.md)

Minors under Quebec Law 25 for [Laravel for Rust](https://laravel.com/rust): keep the age from age checks that expire (never the document, selfie or birth date), require the consent of the person having parental authority or the tutor under 14 (ss. 4.1 and 14) through a verified guardian link, treat users with no age result as minors when the service is likely used by them, keep profiling technology off for anyone but reliably verified adults (ss. 8.1 and 9.1), and guard adult-only routes with `EnsureVerifiedAdult`.

Rust port of [jeffersongoncalves/laravel-quebec-minors](https://github.com/jeffersongoncalves/laravel-quebec-minors).

> Laravel for Rust is in beta (0.x). This crate follows it and may break with it until 1.0.
>
> This crate gives you tooling. It does not make you compliant on its own.

## Installation

```toml
[dependencies]
laravel-rust-quebec-minors = { git = "https://github.com/jeffersongoncalves/laravel-rust-quebec-minors" }
```

```rust
providers.add(laravel_rust_quebec_minors::QuebecMinorsServiceProvider); // migration + quebec:minors
```

| Env | Default | |
|---|---|---|
| `QUEBEC_MINORS_CONSENT_AGE` | `14` | Under it, the person having parental authority or the tutor consents |
| `QUEBEC_MINORS_LIKELY_ACCESS` | `true` | Users with no age result count as minors where it matters |
| `QUEBEC_MINORS_VERIFY_URL` | | Where `EnsureVerifiedAdult` redirects; unset = 403 |

Reliable methods and validity per method live in `MinorsConfig` (`config.section_mut::<MinorsConfig>()`). Self-declaration never counts as reliable.

## Usage

```rust
use laravel_rust_quebec_minors::{self as minors, AssuranceMethod};
use laravel_rust_privacy::Subject;

let ana = Subject::new("User", 1);
minors::assure(&ana, 13, AssuranceMethod::Document, Some("idnow")).await?; // the age, not the document
minors::age(Some(&ana)).await?;                   // Some(13): reliable results win, youngest counts
minors::consent_age();                            // 14
minors::needs_parental_consent(&ana).await?;      // under 14, no verified guardian

let mut link = minors::link(&ana, &mom, Some("mother"), false).await?;
link.verify().await?;
minors::can_consent(Some(&ana)).await?;           // true now
minors::allows_profiling(Some(&ana)).await?;      // only reliably verified adults
minors::missing_parental_consent().await?;
```

```rust
route.get("/adults", handler).middleware(EnsureVerifiedAdult::<User>::new());
```

```bash
your-app quebec:minors          # fails while anyone under 14 lacks parental consent
your-app quebec:minors --json
```

## Errors

Every function returns `laravel::Result`: an age over 130 is an error. Differences from the PHP package: subjects are `Subject` values (type + id) instead of models; there is no Blade directive (call `allows_profiling`).

## Testing

```bash
cargo test
```

On Windows, run the database tests in Docker (`rust:1`); SQLite paths on `D:\` trip the test database.

## License

The MIT License (MIT). See [LICENSE](LICENSE.md).

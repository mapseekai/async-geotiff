---
title: Requirements
description: Rust toolchain, system libproj, and optional Hugo documentation build prerequisites.
weight: 10
---

Build and runtime prerequisites for the `async-geotiff` crate, its examples, and the Hugo documentation site.

## Library and examples {#library}

- Rust >= 1.92 (matches `rust-version` in `Cargo.toml`).
- This crate pins `object_store` to 0.14.2 for Rust 1.92. Version 0.14.3 requires Rust 1.95. Downstream crates requiring 0.14.3 must adjust their constraints.
- With the default `proj` feature, the locked `proj-sys` 0.28.0 probes for `libproj` ≥ 9.9.0 via `pkg-config`. If the probe fails, it builds the bundled PROJ source. That build needs a C/C++ toolchain, CMake ≥ 3.22.1, SQLite ≥ 3.11 development headers and the `sqlite3` CLI.
- Git (when building from a repository checkout).

These commands install the system library and build prerequisites.

```bash
# macOS
brew install proj pkg-config cmake sqlite

# Debian / Ubuntu
sudo apt install libproj-dev pkg-config cmake libsqlite3-dev sqlite3 libtiff-dev libcurl4-openssl-dev clang libclang-dev
```

Other platforms: install `libproj` via the platform package manager, or build without native PROJ (no Windows-specific install script is provided).

To omit `libproj` and keep same-CRS tiles plus the built-in EPSG:4326 <-> EPSG:3857 path:

```bash
cargo build --no-default-features
```

## Documentation site {#documentation}

Building `website/` requires Go >= 1.27.4 and Hugo Extended >= 0.169.0 (`hugo version` must include `extended`):

```bash
go version
hugo version
```

The Rust crate has no dependency on Go or Hugo.

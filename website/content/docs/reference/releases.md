---
title: Releases and crates.io
description: Crate package contents, pre-release verification commands, publication steps, and upgrade notes for 0.14 and 0.15.
weight: 40
---

Packaging scope, verification commands, crates.io publication workflow, and upgrade notes for `async-geotiff` (Rust import name: `async_geotiff`).

## Package contents {#contents}

`Cargo.toml` defines an explicit `include` list for the `.crate` archive:

- **Included:** library sources (`src/`), examples and HTML viewers (`examples/`), integration tests and synthetic fixtures (`tests/`), resampler microbenchmark (`benches/resampler_bench.rs`), manifests, READMEs, `CHANGELOG.md`, and `LICENSE-MIT`. Tests and fixtures ship together because tests and examples embed fixture bytes.
- **Excluded:** `website/`, `scripts/`, agent instructions, local imagery (`data/`), and generated outputs (`target/`).

## Pre-release verification {#verify}

Before tagging a release:

1. Update `Cargo.toml`, `Cargo.lock`, `CHANGELOG.md`, and both English and Chinese website pages.
2. Run the five Cargo feature test configurations (including all-target and doc tests), viewer tests, and the strict Hugo production build.
3. Inspect and dry-run the registry archive:

```sh
cargo +stable package --list --locked
cargo +stable publish --dry-run --locked
```

The `.crate` archive is written under `target/package/`. Add `--allow-dirty` only for local inspection before committing; omit it when publishing. `docs.rs` builds with default features disabled (avoiding native `libproj`) while documenting mosaics, STAC, and image encoders; downstream applications still receive the standard default features.

## Publish {#publish}

Commit the release changes and push the matching tag:

```sh
git tag v0.15.0
git push origin main v0.15.0
```

- The `Release` workflow verifies the tag against `Cargo.toml`, installs native dependencies, runs tests and attaches the `.crate` archive to the GitHub Release. Pushing a tag alone does not upload to crates.io.
- The separate `Build documentation` workflow uploads the generated site as the `async-geotiff-docs` artifact. Publishing a release does not deploy the site.
- **crates.io upload (CLI):** Using a crates.io account with a verified email and a publish-scoped token:

```sh
cargo login
cargo +stable publish --locked
```

- **crates.io upload (GitHub Actions):** Set the repository secret `CARGO_REGISTRY_TOKEN`, dispatch the `Release` workflow on the matching version tag with `publish_to_crates_io` enabled. Never place tokens in commands, logs, or committed files.

Published crate versions are immutable; verify archive contents and version numbers before uploading. See the [Cargo publishing guide](https://doc.rust-lang.org/cargo/reference/publishing.html).

## Upgrade from 0.14 to 0.15 {#migration-015}

- Rust 1.92 remains the minimum version. If your application passes `object_store` types across the crate boundary, align your dependency with `object_store = "=0.14.2"`. A requirement for 0.14.3 conflicts with this release.
- Replace the deprecated `CogReader::open_with_reader` with `CogReader::open_object_store` when you have a store and path. For an opaque reader, select `SnapshotPolicy::AssumeImmutable` on the builder only if the bytes cannot change.
- Check tile caches that reuse rendered output across releases. Pixels near NoData, interpolated values, and expressions with invalid intermediate results can change. A tile entirely outside the source now returns `None` even when its interpolation halo touches the source. A covered tile with no valid pixels remains transparent.

## Upgrade from 0.13 to 0.14 {#migration}

- **Module exports:** Import `CogReader`, `CogReaderBuilder`, and `ReaderConfig` from `async_geotiff::io`, and `render` and `CompiledTileStyle` from `async_geotiff::render` (`io::cog` and `render::pipeline` are private).
- **Ownership and cache handles.** `CogReader::read_window` returns an owned `ImageData`.
  `Tiler::warp_tile` and `Tiler::warp_tile_with_options` return `Option<ImageData>`.
  `compile_cached` moved from `style::params` to `style::tile_style` and returns a
  `CompiledTileStyle` by value. Pass `BlockCache` directly and clone it to share across readers.
- **MosaicJSON parsing:** Parse JSON text with `json.parse::<MosaicJsonSource>()` (`FromStr`) instead of the removed inherent `MosaicJsonSource::from_str`.

### Masked resampling {#masked-resampling}

`Resampling::sample_masked`, `Resampling::sample_average`,
`Resampling::sample_average_polygon`, and `Resampling::sample_mode` take
`&BandView` in place of separate data and mask arguments. Build the view once
per band with `BandView::try_new`. The constructor returns `AgError::Warp` if
the arrays differ in rows or columns. For a band without a mask, use
`BandView::unmasked(values.view())`.

```rust
use async_geotiff::warp::resampler::{BandView, Resampling};

let band = BandView::try_new(values.view(), mask.view())?;
let value = Resampling::Nearest.sample_masked(&band, col, row, fill);
```

### Block cache errors {#block-cache-errors}

`BlockCache::try_get_with` returns `Result<Arc<DecodedBlock>, Arc<AgError>>`.
Concurrent callers waiting for the same initializer share the original error,
including its source if present. Match on `err.as_ref()`. To propagate the
shared error with `?`, use `Arc<AgError>` as your function's error type.

```rust
use async_geotiff::error::AgError;

let block = cache
    .try_get_with(key, init)
    .await
    .inspect_err(|err| {
        if let AgError::Io(cause) = err.as_ref() {
            eprintln!("Could not read block. {cause}");
        }
    })?;
```

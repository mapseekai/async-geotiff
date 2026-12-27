# async-geotiff documentation site

Bilingual Hugo Extended documentation site for `async-geotiff`, built with the [OINK](https://github.com/pgsty/oink) theme. Use this guide to preview changes locally and reproduce the production build used by CI.

## Local preview

Requirements:

- Go 1.27.4 or newer
- Hugo Extended 0.169.0 or newer

```bash
cd website
hugo server
```

Open <http://localhost:1313/> (English) or <http://localhost:1313/zh/> (Chinese).

## Production check

To match CI, use Hugo Extended 0.169.0 (`hugo version`). See [`.github/workflows/docs.yml`](../.github/workflows/docs.yml).

```bash
cd website
GOWORK=off HUGO_MODULE_WORKSPACE=off \
  hugo --cleanDestinationDir --gc --minify --environment production \
  --printPathWarnings --panicOnWarning
```

OINK is pinned in `go.mod` and `go.sum`. Do not commit generated `public/`, `resources/`, `.hugo_cache/`, or `.hugo_build.lock`.

## CI build artifact

[Build documentation](../.github/workflows/docs.yml) runs on pushes to `main` that change `website/` or the workflow itself. You can also run it manually. Download the `async-geotiff-docs` artifact from the workflow run to inspect the generated site. The release workflow does not deploy it.

See the [release guide](content/docs/reference/releases.md) for crate packaging and crates.io publication.

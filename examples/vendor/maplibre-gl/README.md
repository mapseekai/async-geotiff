# MapLibre GL JS 6.23.0

The example server embeds the browser module, its sibling worker and CSS from
[maplibre-gl 6.23.0 on npm](https://www.npmjs.com/package/maplibre-gl/v/6.23.0).
These files and [the upstream notices](LICENSE.txt) are unmodified. No Node
installation or CDN access is needed to run the built-in MapLibre viewer.

To reproduce the files from the repository root, check the archive integrity
before copying the four files.

```sh
tmp=$(mktemp -d)
curl -fsSL https://registry.npmjs.org/maplibre-gl/-/maplibre-gl-6.23.0.tgz -o "$tmp/pkg.tgz"
test "$(openssl dgst -sha512 -binary "$tmp/pkg.tgz" | openssl base64 -A)" = \
  '/kOeMwJjW2AcxMjN6N2ygvE2XtsesllucSF+SdWKwX6s4eqVKYWCvin4auSTckbzcUuJ4EqJjv/194duoxFtLw==' &&
  tar -xzf "$tmp/pkg.tgz" -C "$tmp" package/LICENSE.txt package/dist/maplibre-gl.css \
    package/dist/maplibre-gl.mjs package/dist/maplibre-gl-worker.mjs &&
  cp "$tmp/package/LICENSE.txt" "$tmp/package/dist/"* examples/vendor/maplibre-gl/
```

When upgrading, update the archive URL and integrity, the standalone HTML URLs,
the versioned asset path in `examples/serve.rs` and both project READMEs together.

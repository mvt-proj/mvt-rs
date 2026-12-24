# Vendored browser libraries

These files are embedded in the binary so that the server's own pages work
without internet access. They are unmodified copies from the npm packages,
except for the style-spec bundle described below.

| Folder | npm package | Version |
|---|---|---|
| `maplibre-gl` | `maplibre-gl` | 6.23.1 |
| `maplibre-gl-style-spec` | `@maplibre/maplibre-gl-style-spec` | 27.7.0 |
| `jsoneditor` | `jsoneditor` | 10.4.3 |
| `chart.js` | `chart.js` | 4.6.3 |
| `highlight.js` | `@highlightjs/cdn-assets` | 11.13.0 |

## Updating

Run `npm pack <package>@<version>`, replace the files here with the ones of the
same name from the package, and update the table.

- `jsoneditor.min.css` loads its icons from `./img/jsoneditor-icons.svg`: keep
  the `img` folder next to the stylesheet.
- `maplibre-gl.mjs` loads `maplibre-gl-worker.mjs` from its own folder: always
  update both together. MapLibre 6 needs WebGL2.
- The style-spec package is split into many small modules, so it is bundled into
  one file. With an `in.mjs` containing
  `export { validateStyleMin, latest } from '@maplibre/maplibre-gl-style-spec';`:

  ```bash
  npx esbuild in.mjs --bundle --minify --format=esm --target=es2022 \
    --outfile=style-spec.min.mjs
  ```

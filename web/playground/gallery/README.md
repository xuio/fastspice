# Circuit gallery

The playground build emits the gallery, one static page per example and the site
sitemap. Search and copy controls use plain JavaScript. Reading and downloading
netlists works without it. The offline editor caches the bundled decks and skips
the gallery assets.

For a new circuit, add the deck to [the playground](../src/examples.ts) and an
entry with the same ID in [circuits.json](circuits.json). Keep existing slugs
stable. Use a self-contained netlist with a clear license for redistribution.
Choose the plotted signals and a specific change readers can try. For a dense
trace, set the preview window in [plots.py](plots.py) in seconds or Hz.

Regenerate the previews with a matching native Python package from the repository root.

```sh
python -m pip install fastspice==1.0.4 matplotlib numpy
python web/playground/gallery/plots.py
cd web
npm ci
npm run build:wasm
npm run build
npm run typecheck
npm test
```

Check the output for simulation warnings. Review any changes to the images and
axis ranges together. The Pages build uses the checked-in plots and needs no
Python installation. The gallery test checks each source against the deck
bundled in the editor, as well as downloads, previews, links and canonical URLs.

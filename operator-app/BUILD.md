# Operator console: build and test

The console is a React 18 client with no bundler and no install step. React and
React DOM 18.3.1 are vendored as the official production UMD builds.

```sh
cd operator-app
node build.mjs          # writes dist/ (ignored by git)
node --test test.mjs    # client contract tests (fake fetch, no network)
```

## What the build guarantees

- `package.json` pins exactly the React versions recorded in
  `vendor/provenance.json`.
- Every vendored file matches the sha512 in `vendor/provenance.json`. A missing,
  changed or symlinked file stops the build before `dist/` is written.
- `src/index.html` loads only the allowlisted same-origin assets under
  `/operator/assets/`, with no inline script or style.
- No network, npm registry, CDN or environment value is used.

`vendor/provenance.json` records each npm tarball URL and its npm `integrity`
value. To re-vendor, run `python3 vendor/build_vendor.py` with the tarballs in a
local cache; it downloads only when given `--download` and stops on any
integrity mismatch.

## Local fixture review

The fixture server and browser tests are described in
[docs/operator-console-run.md](../docs/operator-console-run.md). Production
serves the shell and only the `/operator/api/session` check (see
[docs/operator-identity.md](../docs/operator-identity.md)), so it stays locked.

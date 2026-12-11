# Operator console: build and test

The console is a React 18 client with no bundler and no install step. React and
React DOM 18.3.1 are vendored as the official production UMD builds, and the
Inter 5.3.1 latin woff2 faces (400 to 700) from `@fontsource/inter` for the
zero sign in screen, which is drawn like zauth.zero.tech
([docs/operator-sign-in.md](../docs/operator-sign-in.md)).

```sh
cd operator-app
node build.mjs          # writes dist/ (ignored by git)
node --test test.mjs signin.test.mjs   # client contract and zero sign in tests (fake fetch, no network)
```

## What the build guarantees

- `package.json` pins exactly the React and Inter versions recorded in
  `vendor/provenance.json`. A scoped package is vendored under its `dir`
  (`@fontsource/inter` in `vendor/fontsource-inter/`).
- Every vendored file matches the sha512 in `vendor/provenance.json`. A missing,
  changed or symlinked file stops the build before `dist/` is written.
- `src/index.html` loads only the allowlisted same-origin assets under
  `/operator/assets/`, with no inline script or style, and its CSP allows
  fonts only from `'self'`.
- `style.css` loads only the four vendored Inter faces by `./<file>` and no
  other URL.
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

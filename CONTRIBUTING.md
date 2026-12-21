# Contributing to btrfs Volumes

AI coding agents have written and maintained this project under human
supervision. Review the actual change, its test evidence and the effect on
user data before accepting a contribution.

Start with [the architecture](docs/ARCHITECTURE.md). Describe the user-visible
problem, supported backend versions and verification steps in the pull request.
For a regression, add a test that would have failed before the change.

## Checks

Run from the repository root with the dependencies in README.md.

```sh
python3 -B tools/version.py check
python3 -B tools/test-release.py
make check
cargo clippy --locked --all-targets -- -D warnings
desktop-file-validate data/*.desktop
appstreamcli validate --no-net data/*.metainfo.xml
```

The release test regenerates the template and builds translations in a temporary
versioned folder. It leaves the working tree unchanged. For an offline build,
use `cargo vendor --locked` with a prepared cache and the source configuration
printed by Cargo. Pass `CARGOFLAGS="--locked --offline"` to make.

## Packaging and releases

1. Run `python3 tools/version.py set X.Y.Z` once for a new version. Review the
   lockfile, gettext template, AppStream release entry, RPM changelog and PKGBUILD. Check with
   `python3 tools/version.py check X.Y.Z`.
2. Build from a clean tree. Inspect a staged installation before installing it.

   ```sh
   make PREFIX=/usr
   stage=$(mktemp -d)
   make install PREFIX=/usr DESTDIR="$stage"
   find "$stage" -type f
   ```

3. Inspect the package artifacts from the branch workflow. Verify installation,
   launch, authentication, translations and removal in disposable systems.
   Fedora uses the spec in `packaging/`. Arch uses its PKGBUILD. The Debian build runs `packaging/build-deb.sh` on Ubuntu.
4. After approval, a pushed `vX.Y.Z` tag runs the publishing job in
   `.github/workflows/packages.yml`. Confirm that all expected packages and
   the source archive appear in the release.

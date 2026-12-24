# Upstream license texts

`scripts/package.py` copies each dependency's own license files into the package. Some crates
declare a license but do not ship its text; these files are used for them.

- `MPL-2.0.txt`: from https://www.mozilla.org/media/MPL/2.0/index.txt
- `Apache-2.0.txt`: the standard text, as shipped by the `serde` crate
- `MIT.txt`: the standard terms; the package adds the crate's declared authors

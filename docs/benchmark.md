# Benchmark

These are measured numbers, not estimates. They come from one real Lean lab and
one development machine. Treat them as an order of magnitude, not a guarantee.

## Setup

- 67 `.lean` files in the local `lean/` tree.
- Mathlib v4.33.1, checked out under `.lake/packages/`.
- Linux development machine.
- Read-only lint runs: `lean-ruff lean/`. No `--fix`, no `--verify`.
- No Lean process is started. These runs exercise the lexer, index and rules
  only.

## Results

| Scenario | Measurement |
|---|---|
| First index build, cold disk | about 15-24 s (including zstd encode) |
| Full run with a cached index | 0.2 to 0.4 s |
| Cache file size | about 5.2 MB compressed (38 MB logical) |

The cached range is full-process wall time for all 67 files, not per-file
latency. The first run is slower because it reads the Mathlib source tree,
extracts imports and declarations, and computes the transitive closure.

## Method

The cold figure is the first `lean-ruff lean/` run after deleting
`.autoresearch/lean_ruff_index.bin`. It includes reading Mathlib sources from
disk and writing a new cache.

The cached figures are repeated `lean-ruff lean/` runs against the same
workspace, with no source changes. Each run decompresses the zstd cache,
rebuilds the compact symbol lookup and lints all 67 files.

Reproduction commands:

```bash
rm -f .autoresearch/lean_ruff_index.bin
/usr/bin/time -f 'cold: %e s' lean-ruff lean/ --quiet >/dev/null

for run in 1 2 3; do
  /usr/bin/time -f "cached: %e s" lean-ruff lean/ --quiet >/dev/null
done

du -h .autoresearch/lean_ruff_index.bin
```

`/usr/bin/time` is GNU time on Linux. The redirection hides diagnostics so
only the timing line and cache size remain visible.

## Why the gap is large

The cold path does all of this:

1. Walk every `.lean` file under `lean/` and `.lake/packages/`.
2. Mask comments and strings and scan imports, declarations, instances and
   notations in each module.
3. Build the module graph and the bitset transitive closure.
4. Build the symbol map and namespace groups.
5. Serialize the index with bincode.

The cached path skips the package scan. It decompresses and deserializes the
package index, scans and merges the local `lean/` tree (about 67 files), masks
and lexes the files being linted, runs the rules, and prints diagnostics.

## Cache hit conditions

The package cache is reused when both of these match:

- cache format version,
- `lake-manifest.json`, `lean-toolchain`, `lakefile.toml` and `lakefile.lean`,
- the local `lean/` tree is **not** part of the key; it is re-scanned and
  merged at runtime.

Editing a local file does not rebuild the package cache. Editing a file under
`.lake/packages/` is still not detected unless the Lake manifest, toolchain or
lakefile also changes. Delete the cache after editing a package in place;
`--no-cache` rebuilds in memory for one run.

## Caveats

- CPU, RAM, disk and OS page cache change the result. A colder disk makes the
  first build slower; a warm page cache makes it faster.
- A different Mathlib version, package set or file count changes both the cache
  size and the timings.
- The 5.2 MB compressed cache (38 MB logical) is specific to this lab. It
  grows with the number of modules and declarations.
- These numbers are not a comparison with other linters. No competing tool was
  run under the same conditions.
- They do not describe `--verify`. Verification spawns Lean, so it is much
  slower and more memory-hungry.

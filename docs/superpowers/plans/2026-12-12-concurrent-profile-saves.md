# Concurrent profile saves

1. Reproduce the stale snapshot race in the profile tests. Cover login updates, two disjoint edits, conflicting target changes, deleted groups and cross-process exclusion.
2. Keep the in-memory snapshot as the edit baseline. Under an exclusive directory lock read the current file, apply local deltas, reject incompatible changes, then use the existing private atomic replacement.
3. Pass the original snapshot from the shell and surface retry/restart instructions through its existing error path. Document when external changes become visible.
4. Verify focused regressions, two independent processes, the release test suite, formatting and Clippy on Linux with synthetic configuration only.

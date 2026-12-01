# Test compilation failure and cached definitions

`calcit test` could compile an invalid dependency while running one test, report that test as failed, and then reuse the cached dependency without its diagnostics for a later test. The later test could be reported as passed. This affects ordinary execution and `--affected` discovery (#3096).

Before compiling or running each test, preserve the existing compiled-program cache. Commit the new cache on success; on failure restore the prior cache. Runtime values are not reset, so a test's existing state effects remain visible to later tests. This reuses the compiler's existing cache checkpoint rather than caching or replaying speculative macro diagnostics. Failed tests may cause later compilation to be repeated; successful tests keep their compiled results.

Once a selected test finishes, discard its synthetic compiled root: the runner does not invoke that root again, and affected-graph selection is already complete. Ordinary dependency definitions and runtime values stay intact. This prevents every later checkpoint from copying all previously executed synthetic roots.

An integration fixture covers an invalid dependency reached indirectly and directly, an unrelated valid test, a runtime failure followed by a shared-state check, and affected-test selection. Four real projects' definition tests and the Discs Vortex all-definitions check were compared against the same unmodified compiler revision.

On macOS arm64 in a local two-run comparison, 863 bundled core unit tests took 757–785 ms with the base and 796–800 ms with the checkpoint; peak RSS was approximately 99–101 MB in both. A synthetic set of 2001 tiny tests took 148–150 ms with the base and 282–283 ms with the checkpoint, with peak RSS approximately 72–74 MB. These figures cover the reported test phase, not overall startup, and expose the cost of cloning an increasingly large compiled cache; they are not a guarantee for every workload.

With completed synthetic roots discarded, the same synthetic test phase measured 197–200 ms, while one run of 863 core unit tests measured 765 ms (base 749 ms). With `--affected`, which must first compile the selection graph, total process time for the synthetic set was 0.23 s base, 0.56 s before this cleanup and 0.48 s after it. These are small local samples, not broad benchmarks.

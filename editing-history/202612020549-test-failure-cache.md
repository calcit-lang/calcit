# Test compilation failure and cached definitions

`calcit test` could compile an invalid dependency while running one test, report that test as failed, and then reuse the cached dependency without its diagnostics for a later test. The later test could be reported as passed. This affects ordinary execution and `--affected` discovery (#3096).

Before compiling or running each test, preserve the existing compiled-program cache. Commit the new cache on success; on failure restore the prior cache. Runtime values are not reset, so a test's existing state effects remain visible to later tests. This reuses the compiler's existing cache checkpoint rather than caching or replaying speculative macro diagnostics. Failed tests may cause later compilation to be repeated; successful tests keep their compiled results.

An integration fixture covers an invalid dependency reached indirectly and directly, an unrelated valid test, a runtime failure followed by a shared-state check, and affected-test selection. Four real projects' definition tests and the Discs Vortex all-definitions check were compared against the same unmodified compiler revision.

On macOS arm64 in a local two-run comparison, 863 bundled core unit tests took 757–785 ms with the base and 796–800 ms with the checkpoint; peak RSS was approximately 99–101 MB in both. A synthetic set of 2001 tiny tests took 148–150 ms with the base and 282–283 ms with the checkpoint, with peak RSS approximately 72–74 MB. These figures cover the reported test phase, not overall startup, and expose the cost of cloning an increasingly large compiled cache; they are not a guarantee for every workload.

# FFI evidence import diagnostics

FFI evidence needs the full program context to resolve type and trait origins, but the subsequent evidence walk already parses imports for each selected namespace. Both passes previously printed import advisories, duplicating messages and including unrelated namespaces in scoped output (#3101).

The initial full-program extraction now validates imports without printing advisories. The selected-namespace evidence walk continues to validate and report them once. Ordinary program extraction is unchanged; malformed imports still fail validation, including when outside the evidence selection.

The malformed-input CLI regression creates its invalid test fixture through raw EDN because the normal Snapshot writer now correctly rejects malformed imports. This preserves both the write gate and the CLI diagnostic check.

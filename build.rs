use std::env;

fn main() {
  println!("cargo::rerun-if-changed=build.rs");

  let target = env::var("TARGET").expect("Cargo must provide TARGET to build scripts");
  if target.ends_with("apple-darwin") {
    // Calcit executes directly on the process main thread on macOS so native
    // AppKit event loops can own it. Match the worker stack used elsewhere.
    println!("cargo::rustc-link-arg-bin=calcit=-Wl,-stack_size,0x2000000");
  }
  if target.starts_with("wasm32-wasi") {
    // The internal regression harness recursively preprocesses the bundled core
    // before user code. wasm-ld's 1 MiB default stack is too small for that
    // valid workload in an unoptimized WASI build, where it otherwise
    // underflows the shadow stack and traps as an out-of-bounds memory access.
    println!("cargo::rustc-link-arg-bin=calcit-wasi-preprocess-harness=-zstack-size=8388608");
  }
}

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn collect_markdown_files(dir: &Path, docs_root: &Path, entries: &mut Vec<String>) {
  println!("cargo::rerun-if-changed={}", dir.display());
  let mut children: Vec<PathBuf> = fs::read_dir(dir)
    .unwrap_or_else(|err| panic!("failed to read docs directory {}: {err}", dir.display()))
    .map(|entry| entry.expect("failed to read docs directory entry").path())
    .collect();
  children.sort();

  for path in children {
    if path
      .file_name()
      .and_then(|name| name.to_str())
      .is_some_and(|name| name.starts_with('.'))
    {
      continue;
    }
    if path.is_dir() {
      collect_markdown_files(&path, docs_root, entries);
    } else if path.extension().and_then(|ext| ext.to_str()) == Some("md") {
      println!("cargo::rerun-if-changed={}", path.display());
      let rel = path
        .strip_prefix(docs_root)
        .expect("doc path should be inside docs root")
        .to_string_lossy()
        .replace(std::path::MAIN_SEPARATOR, "/");
      entries.push(rel);
    }
  }
}

fn generate_embedded_docs() {
  let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR must be set"));
  let docs_root = manifest_dir.join("docs");
  let mut entries = Vec::new();
  if docs_root.is_dir() {
    collect_markdown_files(&docs_root, &docs_root, &mut entries);
  }
  entries.sort();

  let mut generated = String::from("pub static EMBEDDED_DOCS: &[(&str, &str)] = &[\n");
  for rel in entries {
    let rel_with_docs = format!("/docs/{rel}");
    generated.push_str(&format!(
      "  ({rel:?}, include_str!(concat!(env!(\"CARGO_MANIFEST_DIR\"), {rel_with_docs:?}))),\n"
    ));
  }
  generated.push_str("];\n");

  let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR must be set"));
  let dest = out_dir.join("embedded_docs.rs");
  if fs::read_to_string(&dest).ok().as_deref() != Some(generated.as_str()) {
    fs::write(&dest, generated).unwrap_or_else(|err| panic!("failed to write {}: {err}", dest.display()));
  }
}

fn main() {
  println!("cargo::rerun-if-changed=build.rs");
  generate_embedded_docs();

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

//! A callback passed before the arguments that fix its generics, as in
//! `Fn (Fn Store Op (-> Store)) Store Op (-> Store)`, takes `Store` and `Op`
//! from those later arguments instead of needing a `hint-fn` (#2648).

use std::fs;
use std::process::Command;

#[test]
fn callbacks_take_generics_from_later_arguments() {
  let dir = std::env::temp_dir().join(format!("calcit-callback-generic-{}", std::process::id()));
  let _ = fs::remove_dir_all(&dir);
  fs::create_dir_all(&dir).unwrap();
  let snapshot = dir.join("calcit.cirru");
  fs::copy("tests/fixtures/callback-generic-binding.cirru", &snapshot).unwrap();
  let output = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("NO_COLOR", "1")
    .args(["--tips-level", "none"])
    .arg(&snapshot)
    .args(["--check-only", "--ns", "demo.main"])
    .output()
    .expect("calcit command should run");
  let _ = fs::remove_dir_all(&dir);
  let text = format!(
    "{}{}",
    String::from_utf8_lossy(&output.stdout),
    String::from_utf8_lossy(&output.stderr)
  );
  assert!(!output.status.success(), "{text}");
  // `param-bound` calls a parameter typed with the generic signature, which
  // takes the indirect-call path rather than the named-function one.
  for def in [
    "inline",
    "let-bound",
    "alias-bound",
    "param-bound",
    "rest-bound",
    "rest-param-bound",
  ] {
    assert!(text.contains(&format!("[passed] demo.main/{def} (fn)")), "{def}:\n{text}");
  }
  assert!(!text.contains("E_CALL_ARGUMENT_UNPROVEN"), "{text}");
  // The callback's `store` is the String bound from `|base`, so `+` rejects it.
  for def in ["inline-bad", "let-bound-bad", "alias-bound-bad", "param-bound-bad"] {
    assert!(
      text.contains(&format!(
        "`calcit.core/+` arg 1 expects type `:number`, but got `:string` in call at demo.main/{def}"
      )),
      "{def}:\n{text}"
    );
  }
  // The callback must return `Store`, so a Number result is rejected too,
  // whether the callee is named or reached through a typed parameter.
  let returned = "arg 1 expects type `fn('Store, 'Op) -> 'Store`, but got `fn(:string, :number) -> :number`";
  for def in ["inline-bad", "let-bound-bad", "alias-bound-bad"] {
    assert!(
      text.contains(&format!("`demo.main/apply-op` {returned} in call at demo.main/{def}")),
      "{def}:\n{text}"
    );
  }
  assert!(
    text.contains(&format!("calling `run` {returned} at demo.main/param-bound-bad")),
    "{text}"
  );
}

#[test]
fn callback_parameters_keep_their_callable_signature() {
  let snippet = r#"let
    take-executor $ fn (executor)
      hint-fn $ Fn (Fn (Fn Number (-> Unit)) (-> Unit)) (-> Unit)
      executor $ fn (value)
        assert= 42 value
        , &unit
  take-executor $ fn (deliver)
    hint-fn $ Fn CALLBACK_TYPE (-> Unit)
    CALLBACK_BODY
    , &unit
"#;
  for (parameter, body, accepted) in [
    ("(Fn Number (-> Unit))", "deliver 42", true),
    ("AnyFn", "deliver |wrong", false),
    ("(JsNullish AnyFn)", ", &unit", false),
  ] {
    let code = snippet.replace("CALLBACK_TYPE", parameter).replace("CALLBACK_BODY", body);
    let output = Command::new(env!("CARGO_BIN_EXE_calcit"))
      .env("NO_COLOR", "1")
      .args(["eval", &code])
      .output()
      .expect("calcit command should run");
    let text = format!(
      "{}{}",
      String::from_utf8_lossy(&output.stdout),
      String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.status.success(), accepted, "{text}");
    if !accepted {
      assert!(text.contains("E_LOCAL_FN_ARG_TYPE_MISMATCH"), "{text}");
    }
  }
}

#[test]
fn compositional_generics_branch_joins_and_core_callbacks() {
  let snapshot_source = r#"
{}
  :package |demo
  :entries $ {} $ :default
    {} (:init-fn 'demo.main/main!) (:reload-fn 'demo.main/main!) (:mode :native) (:target :native)
      :modules $ []
  :files $ {}
    'demo.main $ %{} 'FileEntry
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.main
      :defs $ {}
        'Either $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Either (:generics L R) (:left L) (:right R)
          :examples $ []
          :schema $ quote EnumDef
        'Box $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Box (:generics T) (:items (List T))
          :examples $ []
          :schema $ quote StructDef
        'pick-either $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn pick-either (flag)
            if flag (Either :left 1) (Either :right |err)
          :examples $ []
          :schema $ quote $ Fn Bool (-> (Either Number String))
        'pick-nested-either $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn pick-nested-either (flag1 flag2)
            if flag1
              Either :left $ []
              if flag2
                Either :left $ [] 1 2
                Either :right |err
          :examples $ []
          :schema $ quote $ Fn Bool Bool (-> (Either (List Number) String))
        'unwrap-left-or $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn unwrap-left-or (e fallback)
            match e
              (:left v) v
              (:right _) fallback
          :examples $ []
          :schema $ quote $ Fn (Either T E) T (-> T) (:generics T E)
        'use-either-generic $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn use-either-generic ()
            unwrap-left-or (Either :right |err) 42
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'pick-box $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn pick-box (flag)
            if flag
              Box :items $ []
              Box :items $ [] 1 2
          :examples $ []
          :schema $ quote $ Fn Bool (-> (Box Number))
        'my-group $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn my-group (xs f)
            map xs f
          :examples $ []
          :schema $ quote $ Fn (List T) (Fn T (-> K)) (-> (List K)) (:generics T K)
        'use-my-group $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn use-my-group ()
            my-group ([] 1 2 3) (fn (x) (&+ x 1))
          :examples $ []
          :schema $ quote $ Fn (-> (List Number))
        'use-my-group-open $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn use-my-group-open (xs)
            my-group xs (fn (x) x)
          :examples $ []
          :schema $ quote $ Fn (List Dynamic) (-> (List Dynamic)) (:open :reflect)
        'bad-my-group $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bad-my-group ()
            my-group ([] |a |b) (fn (x) (&+ x 1))
          :examples $ []
          :schema $ quote $ Fn (-> (List Number))
        'core-regressions $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn core-regressions ()
            let
                grouped $ group-by ([] 1 2 3) (fn (x) (&+ x 1))
                sorted-by $ &list:sort-by ([] 2 1) (fn (x) (&* x -1))
                sorted $ sort ([] 2 1) (fn (a b) (&- a b))
                has-item $ includes? ([] 1 2) 1
                applied $ &list:apply ([] 1 2) $ [] (fn (x) (&+ x 10))
              and (&= (count grouped) 3) (&= (count sorted-by) 2) (&= (count sorted) 2) has-item (&= (count applied) 2)
          :examples $ []
          :schema $ quote $ Fn (-> Bool)
        'bad-option-branch $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bad-option-branch (flag)
            if flag 1 (Option :some 2)
          :examples $ []
          :schema $ quote $ Fn Bool (-> (Option Number))
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
"#;

  let dir = std::env::temp_dir().join(format!("calcit-compositional-wave3-{}", std::process::id()));
  let _ = fs::remove_dir_all(&dir);
  fs::create_dir_all(&dir).unwrap();
  let snapshot = dir.join("calcit.cirru");
  fs::write(&snapshot, snapshot_source).unwrap();

  let output = Command::new(env!("CARGO_BIN_EXE_calcit"))
    .env("NO_COLOR", "1")
    .args(["--tips-level", "none"])
    .arg(&snapshot)
    .args(["--check-only", "--ns", "demo.main"])
    .output()
    .expect("calcit command should run");
  let _ = fs::remove_dir_all(&dir);

  let text = format!(
    "{}{}",
    String::from_utf8_lossy(&output.stdout),
    String::from_utf8_lossy(&output.stderr)
  );
  assert!(!output.status.success(), "{text}");

  for def in [
    "pick-either",
    "pick-nested-either",
    "use-either-generic",
    "pick-box",
    "use-my-group",
    "use-my-group-open",
    "core-regressions",
  ] {
    assert!(text.contains(&format!("[passed] demo.main/{def} (fn)")), "{def}:\n{text}");
  }

  assert!(
    text.contains("Proc `&+` arg 1 expects type `:number`, but got `:string` in call at demo.main/bad-my-group"),
    "{text}"
  );
  assert!(
    text.contains("[E_BRANCH_TYPE_MISMATCH]") && text.contains("demo.main/bad-option-branch"),
    "{text}"
  );
}

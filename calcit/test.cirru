
{}
  :about "|Machine-generated snapshot. Do not edit directly — changes will be overwritten. Use `calcit query` to inspect and `calcit edit`/`calcit tree` to modify. Run `calcit docs agents --contract` before mutations; use `--full` for first orientation or changed contract digest. Manual edits must follow format and schema conventions, then run `calcit edit format`."
  :package |app
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/reload!)
      :feature-policy $ {}
      :modules $ [] |./test-hygienic.cirru |./test-macro.cirru |./test-recursion.cirru |./test-edn.cirru |./test-js.cirru |./test-struct.cirru |./test-anonymous-enum.cirru |./test-algebra.cirru |./test-types.cirru |./test-types-inference.cirru |./test-generics.cirru |./test-enum.cirru |./test-union.cirru |./test-traits.cirru |./test-doc-smoke.cirru |./test-def-meta.cirru |./util.cirru
      :type-slots $ {}
  :files $ {} $ 'app.main
    %{} 'FileEntry
      :defs $ {}
        '%A $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl AtomBox AtomDerefTrait
            .deref $ fn (self)
              match self $
                :atom x
                , x
          :examples $ []
          :schema $ quote Impl
        '%r $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Demo DemoGetTrait
            .get $ fn (self) 1
          :examples $ []
          :schema $ quote Impl
        '*defref-demo $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *defref-demo 1
          :examples $ []
          :schema $ quote $ Ref Number
        '*ref-demo $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *ref-demo 0
          :examples $ []
          :schema $ quote $ Ref Number
        'AtomBox $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum AtomBox (:atom Number) (:impls AtomDerefTrait)
          :examples $ []
          :schema $ quote EnumDef
        'AtomDerefTrait $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait AtomDerefTrait (.deref AnyFn)
          :examples $ []
          :schema $ quote Trait
        'Demo $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Demo (:a Number) (:impls DemoGetTrait)
          :examples $ []
          :schema $ quote EnumDef
        'DemoGetTrait $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait DemoGetTrait (.get AnyFn)
          :examples $ []
          :schema $ quote Trait
        'Deref $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl ValueBox DerefTrait
            .deref $ fn (self) 2
          :examples $ []
          :schema $ quote Impl
        'DerefTrait $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait DerefTrait (.deref AnyFn)
          :examples $ []
          :schema $ quote Trait
        'Num $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl NumBox NumTrait
            .inc $ fn (x)
              update x 1 $ fn (v)
                inc $ decode-map-as v 'Number
            .show $ fn (x)
              str $ &enum:nth x 1
          :examples $ []
          :schema $ quote Impl
        'NumBox $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum NumBox (:number Number) (:impls NumTrait)
          :examples $ []
          :schema $ quote EnumDef
        'NumTrait $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait NumTrait
            .inc $ Fn Self $ -> Self
            .show AnyFn
          :examples $ []
          :schema $ quote Trait
        'TestEnum $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum TestEnum (:a Tag) (:a2 Tag Tag) (:a3 Tag Tag Tag) (:n2 Number Number) (:n3 Number Number Number) (:none) (:t Number) (:t2 Number Number) (:p Number Number Number)
          :examples $ []
          :schema $ quote EnumDef
        'ValueBox $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum ValueBox (:value Number) (:impls DerefTrait)
          :examples $ []
          :schema $ quote EnumDef
        'cross-module-counter-next $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn cross-module-counter-next (input)
            let
                typed $ assert-type input 'test-traits.external/Counter
              :value $ typed .next
          :examples $ []
          :schema $ quote $ Fn test-traits.external/Counter (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |resolves-module-struct-trait)
            :code $ quote $ assert= 2
              cross-module-counter-next $ %{} test-traits.external/Counter $ :value 1
            :tags $ #{} :trait :unit
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () (&init-builtin-impls!)
            println $ &get-os
            println "|gen id:" $ generate-id!
            inside-js: $ load-console-formatter!
            log-title "|Testing tag function"
            test-tag
            util.core/log-title "|Testing detects"
            test-detects
            test-if
            test-display-stack
            test-cirru-parser
            test-fn
            test-macro/main!
            test-arguments
            test-try
            test-fn-eq
            test-refs
            test-method
            test-anonymous-enum
            test-effect
            inside-eval: $ test-hygienic/main!
            test-recursion/main!
            test-edn/main!
            test-json
            test-struct/main!
            test-anonymous-enum/main!
            inside-eval: $ test-algebra/main!
            test-types/main!
            test-types-inference/main!
            test-generics/main!
            test-enum/main!
            test-union/main!
            test-traits/main!
            assert= 2 $ cross-module-counter-next $ test-traits.external/Counter :value 1
            test-doc-smoke/main!
            test-def-meta/main!
            test-buffer
            test-atom
            inside-js: $ test-js/main!
            do true
          :examples $ []
          :schema $ quote $ Fn (-> Bool) (:features :io :js-ffi :state)
        'query-search-node-kinds $ %{} 'CodeEntry
          :doc "|Fixture for machine-readable leaf and call search results"
          :code $ quote $ def query-search-node-kinds
            [] Option $ Option :none
          :examples $ []
          :schema $ quote $ List Dynamic
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'test-anonymous-enum $ %{} 'CodeEntry (:doc |)
          :code $ quote $ fn () (log-title "|Testing enum")
            assert= :enum $ &type-of $ TestEnum :a :b
            assert= (Some :a)
              nth (TestEnum :a :b) 0
            assert= (Some :b)
              nth (TestEnum :a :b) 1
            assert= (Some :c)
              nth (TestEnum :a2 :b :c) 2
            assert= 2 $ &enum:count $ TestEnum :a :b
            assert= 3 $ &enum:count $ TestEnum :a2 :b :c
            assert= 4 $ &enum:count $ TestEnum :a3 :b :c :d
            assert= (Some :a)
              get (TestEnum :a :b) 0
            assert= (Some :b)
              get (TestEnum :a :b) 1
            assert= (Some :c)
              get (TestEnum :a2 :b :c) 2
            assert= true $ contains? (TestEnum :a2 :b :c) 2
            assert= (TestEnum :n2 1 0)
              update (TestEnum :n2 0 0) 1 $ fn (v)
                inc $ decode-map-as v 'Number
            assert= (TestEnum :n2 0 1)
              update (TestEnum :n2 0 0) 2 $ fn (v)
                inc $ decode-map-as v 'Number
            assert= (TestEnum :n3 1 0 0)
              update (TestEnum :n3 0 0 0) 1 $ fn (v)
                inc $ decode-map-as v 'Number
            assert= (TestEnum :n3 0 1 0)
              update (TestEnum :n3 0 0 0) 2 $ fn (v)
                inc $ decode-map-as v 'Number
            assert= (TestEnum :n3 0 0 1)
              update (TestEnum :n3 0 0 0) 3 $ fn (v)
                inc $ decode-map-as v 'Number
            assert= 1 $ &enum:count $ TestEnum :none
            assert-detect enum? $ .unwrap $ &try-parse-cirru-edn Result "|:: :none"
            assert= false $ &= (TestEnum :t 1) (TestEnum :t 2)
            assert= false $ &= (TestEnum :t 1) (TestEnum :t2 1 2)
            let
                b $ Demo :a 1
              assert= true $ any? (&enum:impls b)
                fn (impl)
                  includes? (str impl) |DemoGetTrait
              assert=
                &enum:params $ TestEnum :p 1 2 3
                [] 1 2 3
              assert= "|(%:: 'Demo :a 1)" $ str b
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io) (:open :reflect)
        'test-arguments $ %{} 'CodeEntry (:doc |)
          :code $ quote $ fn () (log-title "|Testing arguments")
            let
                f2 $ fn (a maybe-label maybe-count)
                  hint-fn $ Fn Number (Option String) (Option Number)
                    -> $ List Dynamic
                  [] a maybe-label maybe-count
              assert= (f2 1) ([] 1 None None)
              assert=
                f2 2 $ Some |ready
                [] 2 (Some |ready) None
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
        'test-atom $ %{} 'CodeEntry (:doc |)
          :code $ quote $ fn ()
            let
                *a $ ref 1
              assert= 1 $ .deref *a
              assert= 1 $ &atom:deref *a
            assert= 1 $ .deref $ AtomBox :atom 1
            assert= 1 $ .deref $ AtomBox :atom 1
            assert= 2 $ .deref $ AtomBox :atom 2
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'test-buffer $ %{} 'CodeEntry (:doc |)
          :code $ quote $ fn () (log-title |Buffer)
            println "|buffer value:" $ &buffer 0x11 |11
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
        'test-cirru-parser $ %{} 'CodeEntry (:doc |)
          :code $ quote $ fn () (log-title "|Testing Cirru parser")
            assert= (parse-cirru-list "|def f (a b) $ + a b")
              [] $ [] |def |f ([] |a |b) ([] |+ |a |b)
            assert= (parse-cirru-list "|{,} :a 1 :b false")
              [] $ [] |{,} |:a |1 |:b |false
            assert= (parse-cirru-list "|&call-dylib-edn 1")
              [] $ [] |&call-dylib-edn |1
            assert= (parse-cirru-list "|&call-dylib-edn-fn x")
              [] $ [] |&call-dylib-edn-fn |x
            assert=
              .unwrap $ &try-parse-cirru-edn Result "|{} (:a 1) (:b ([] 3 |4 false))"
              {} (:a 1)
                :b $ [] 3 |4 false
            assert= "|[] |a |b $ [] |c |d" $ trim $ format-cirru-edn
              [] |a |b $ [] |c |d
            assert= "|a b $ c d" $ trim $ format-cirru
              [] $ [] |a |b $ [] |c |d
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
        'test-detects $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn test-detects ()
            assert-detect fn? $ fn () 1
            assert-detect not $ bool? $ fn () 1
            assert-detect fn? &=
            inside-eval: $ assert-detect macro? cond
            assert-detect set? $ #{} 1 2 3
            assert= 1 $ .unwrap-or None 1
            assert= 2 $ .unwrap-or (Some 2) 1
            assert= false $ .unwrap-or (Some false) true
            assert= true $ .unwrap-or None true
            assert= 2 $ match (Some 2)
              (:some v) v
              (:none) (raise "|should not be called")
            assert= 2 $ def x 2
            assert= false $ and true true false
            assert= false $ and true false true
            assert= true $ and true true true
            assert= false $ or false false false
            assert= true $ or false true false
            assert= true $ or false false true
            assert= true $ or false true
            assert= true $ or false false true
            assert=
              or true $ raise "|raise in or"
              , true
            assert=
              and false $ raise "|raise in and"
              , false
            assert= &unit $ when-not (> 1 2) 1 2
            assert= 1 $ if-not (> 2 1) 2 1
            assert= &unit $ if-not (> 2 1) 2
            assert-detect identity $ /= 1 2
            assert-detect identity $ not= 1 2
            assert= true $ .ok? $ get-in ({,} :a 1) ([] :a)
            assert= false $ .ok? $ get-in ({,} :a 1) ([] :b)
            assert= true $ .ok? $ get-in
              {,} :a $ [] 1
              [] :a 0
            assert= false $ .ok? $ get-in
              {,} :a $ [] 1
              [] :a 1
            assert= false $ .ok? $ get-in ([] 1 2 3) ([] :a)
            assert= 1 $ .unwrap $ Some 1
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io) (:open :reflect)
        'test-display-stack $ %{} 'CodeEntry (:doc |)
          :code $ quote $ fn () (log-title "|Testing display stack") (&display-stack "|show stack here")
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
        'test-effect $ %{} 'CodeEntry (:doc |)
          :code $ quote $ fn () (log-title "|Testing effect")
            println "|Env mode:" $ get-env |mode
            println "|Env mode:" $ .unwrap-or (get-env |m0) "|default m0"
            eprintln "|stdout message"
            let
                missing-file $ fs:path |/calcit-result-contract-does-not-exist/file
                missing-dir $ fs:path |/calcit-result-contract-does-not-exist
              do
                assert= true $ result:err? missing-file.read-text
                assert= true $ result:err? missing-dir.read-dir
                assert= true $ result:err? missing-dir.walk-dir
                assert= true $ result:err? $ missing-file.write-text! |content
                assert-type missing-file.read-text $ Result String String
                assert-type missing-dir.read-dir $ Result (List FsPath) String
                assert-type missing-dir.walk-dir $ Result (List FsPath) String
                assert-type (missing-file.write-text! |content) (Result Unit String)
          :examples $ []
          :schema $ quote $ Fn
            -> $ Result Unit String
            :features :io
        'test-fn $ %{} 'CodeEntry (:doc |)
          :code $ quote $ fn () (log-title "|Testing fn")
            &let
              empty-f $ fn $
              assert= &unit $ empty-f
            &let
              coll-f $ fn (& xs) xs
              assert= ([] 1 2 3 4 5)
                coll-f 1 & ([] 2 3 4) 5
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
        'test-fn-eq $ %{} 'CodeEntry (:doc |)
          :code $ quote $ fn () (log-title "|Testing equality of functions")
            let
                a $ fn (x) x
                b $ fn (x) x
              assert= a a
              assert= b b
              assert= false $ &= a b
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
        'test-if $ %{} 'CodeEntry (:doc |)
          :code $ quote $ fn () (log-title "|Testing if with nil")
            let
                as-bool $ fn (v)
                  hint-fn $ Fn Dynamic (-> Bool) (:features :js-ffi)
                  unsafe-coerce v Bool
              assert= 1 $ if true 1 2
              assert= 2 $ if false 1 2
              assert= &unit $ if false 1
              assert= &unit $ if-not true 1
              assert= 2 $ if-not true 1 2
              assert= true $ try
                &let ()
                  if (as-bool &unit) 1 2
                  , false
                fn (_e) true
              assert= true $ try
                &let ()
                  not $ as-bool &unit
                  , false
                fn (_e) true
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
        'test-json $ %{} 'CodeEntry (:doc |)
          :code $ quote $ fn () (log-title "|Testing JSON")
            let
                parsed $ decode-map-as
                  .unwrap $ &try-parse-json Result "|{\"name\":\"demo\",\"items\":[1,false,true],\"meta\":{\"flag\":false}}"
                  Map Tag Dynamic
              assert= (Some |demo) (get parsed :name)
              assert=
                Some $ [] 1 false true
                get parsed :items
              assert= (Result :ok false)
                get-in parsed $ [] :meta :flag
            assert=
              .unwrap $ &try-parse-json Result $ json-stringify
                {} (:status |ok)
                  :items $ [] 1 true false
              {} (:status |ok)
                :items $ [] 1 true false
            assert= "|\"ok\"" $ json-stringify :ok
            assert= "|{\n  \"a\": 1\n}" $ json-pretty $ {} (:a 1)
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
        'test-method $ %{} 'CodeEntry (:doc |)
          :code $ quote $ fn () (log-title "|Testing method")
            let
                a0 $ NumBox :number 0
                _ $ do (assert-type a0 NumBox)
                  let
                      a0-tuple a0
                    assert-type a0-tuple NumBox
                    assert= true $ any? (&enum:impls a0-tuple)
                      fn (impl)
                        = (impl-origin impl) (Some NumTrait)
              assert-traits a0 NumTrait calcit.core/Debug
              let
                  a1 $ .inc a0
                assert-type a1 NumBox
                assert-traits a1 NumTrait calcit.core/Debug
                let
                    a2 $ .inc a1
                  assert-traits a2 NumTrait calcit.core/Debug
                  assert= (NumBox :number 2) a2
                  assert= |1 $ .show a1
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
        'test-refs $ %{} 'CodeEntry (:doc |)
          :code $ quote $ fn () (log-title "|Testing refs") (assert= 0 @*ref-demo)
            assert= 2 $ reset! *ref-demo 2
            assert= 2 @*ref-demo
            assert= :ref $ &type-of *ref-demo
            let
                *l $ ref 1
              reset! *l 2
              assert= 2 @*l
            let
                *local $ ref 1
              assert= 1 @*defref-demo
              assert= 3 $ reset! *defref-demo 3
              assert= 3 @*defref-demo
              assert= :ref $ &type-of *defref-demo
              swap! *local &+ 1
              assert= 2 @*local
              assert= (&type-of *local) (&type-of *ref-demo)
            let
                v $ ValueBox :value 1
              assert-type v ValueBox
              assert= 2 $ .deref v
              assert= (Some 1) (nth v 1)
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io :state) (:open :reflect)
        'test-tag $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn test-tag ()
            ; assert "|tag function" $ =
              :a $ {} $ :a 1
              , 1
            ; inside-eval: $ &let
              base $ {} $ :a 1
              assert= 1 $ base :a
            inside-eval: $ assert= ([] 1)
              .map
                [] $ &{} :a 1
                , :a
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
        'test-try $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn test-try ()
            assert= false $ try
              do (println "|inside false try")
                raise "|error intented" $ [] :demo
                , :true
              fn (error)
                do (println "|Caught error:" error) false
            assert= |:a $ loop () $ try (raise |false)
              fn (error) (str :a)
            println "|Finished testing try"
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
          :require (test-hygienic.main :as test-hygienic) (test-macro.main :as test-macro) (test-recursion.main :as test-recursion) (test-edn.main :as test-edn) (test-js.main :as test-js) (test-struct.main :as test-struct) (test-anonymous-enum.main :as test-anonymous-enum) (test-algebra.main :as test-algebra) (test-types.main :as test-types) (test-types-inference.main :as test-types-inference) (test-enum.main :as test-enum) (test-union.main :as test-union) (test-generics.main :as test-generics) (test-traits.main :as test-traits) (test-doc-smoke.main :as test-doc-smoke) (test-def-meta.main :as test-def-meta)
            util.core :refer $ log-title inside-eval: inside-js:

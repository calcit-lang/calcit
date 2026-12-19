
{}
  :about "|Machine-generated snapshot. Do not edit directly — changes will be overwritten. Use `calcit query` to inspect and `calcit edit`/`calcit tree` to modify. Run `calcit docs agents --contract` before mutations; use `--full` for first orientation or changed contract digest. Manual edits must follow format and schema conventions, then run `calcit edit format`."
  :package |test-js
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'test-js.main/main!) (:mode :native) (:reload-fn 'test-js.main/reload!)
      :feature-policy $ {} $ :dynamic :allow
      :modules $ [] |./util.cirru
      :type-slots $ {}
  :files $ {} $ 'test-js.main
    %{} 'FileEntry
      :defs $ {}
        'TestArray $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait TestArray (:length 'Number) (:0 'Dynamic) (:1 'Dynamic) (:2 'Dynamic)
            .0 $ Fn test-js.main/TestArray $ -> Dynamic
            .2 $ Fn test-js.main/TestArray $ -> Dynamic
          :examples $ []
          :ffi $ {} (:backend :js) (:kind :external-object)
          :schema $ quote Trait
        'TestConsole $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait TestConsole
            .log $ Fn test-js.main/TestConsole Dynamic $ -> Unit
          :examples $ []
          :ffi $ {} (:backend :js) (:kind :external-object)
          :schema $ quote Trait
        'TestDate $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait TestDate
            .now $ Fn test-js.main/TestDate $ -> Number
          :examples $ []
          :ffi $ {} (:backend :js) (:kind :external-object)
          :schema $ quote Trait
        'TestMath $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait TestMath (:PI 'Number)
          :examples $ []
          :ffi $ {} (:backend :js) (:kind :external-object)
          :schema $ quote Trait
        'TestObject $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait TestObject (:a 'Dynamic) (:a-b 'Dynamic) (:b 'Dynamic) (:c 'Dynamic)
            .f $ Fn test-js.main/TestObject $ -> Dynamic
          :examples $ []
          :ffi $ {} (:backend :js) (:kind :external-object)
            :writable $ #{} :a :a-b :b
          :schema $ quote Trait
        'TestQualifiedStyleHost $ %{} 'CodeEntry (:doc "|Qualified control for TestStyleHost (#2502).")
          :code $ quote $ deftrait TestQualifiedStyleHost (:style 'test-js.main/TestStyle)
          :examples $ []
          :ffi $ {} (:backend :js) (:kind :external-object)
          :schema $ quote Trait
        'TestStringChain $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait TestStringChain
            .upper $ Fn test-js.main/TestStringChain $ -> test-js.main/TestStringChain
            .lower $ Fn test-js.main/TestStringChain $ -> String
          :examples $ []
          :ffi $ {} (:backend :js) (:kind :external-object)
            :names $ {} (:lower |toLowerCase) (:upper |toUpperCase)
          :schema $ quote Trait
        'TestStyle $ %{} 'CodeEntry
          :doc "|Writable host style used by nested external-object field regressions (#2502)."
          :code $ quote $ deftrait TestStyle (:width 'String)
          :examples $ []
          :ffi $ {} (:backend :js) (:kind :external-object)
            :writable $ #{} :width
          :schema $ quote Trait
        'TestStyleHost $ %{} 'CodeEntry
          :doc "|Names the same-namespace field trait unqualified; it must keep the nominal TestStyle identity (#2502)."
          :code $ quote $ deftrait TestStyleHost (:style 'TestStyle)
          :examples $ []
          :ffi $ {} (:backend :js) (:kind :external-object)
          :schema $ quote Trait
        'load-data-code $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defmacro load-data-code (s)
            &data-to-code $ parse-cirru-edn-as (unsafe-coerce s String) (Map Tag CirruQuote)
          :examples $ []
          :schema $ quote $ Macro (Expr String)
            -> $ Expr Dynamic
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () (fn-type Async) (log-title "|Testing js") (test-js) (test-let-example) (test-collection) (test-async)
            calcit.js/js-await $ test-async-in-data
            test-data-gen
            test-regexp
            test-property
            test-tag-keys
            when (> 1 2)
              raise $ str "|error of math" 2 1
              raise "|base error"
            js/console.log "|log demo"
            test-for-await
            test-case-async
            test-return-raw-code
            test-method-tag-access
            test-nested-external-chain
            test-nested-external-field
            do true
          :examples $ []
          :schema $ quote $ Fn (-> Dynamic) (:features :io :js-ffi)
        'reassign-same-generic $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reassign-same-generic (value replacement) (calcit.js/set! value replacement) value
          :examples $ []
          :schema $ quote $ Fn T T (-> T) (:generics T) (:features :js-ffi)
          :tests $ []
            %{} 'TestEntry (:name |preserves-number)
              :code $ quote $ do
                assert-type (reassign-same-generic 1 7) Number
                assert= 7 $ reassign-same-generic 1 7
              :tags $ #{} :generic-assignment :js-ffi :unit
            %{} 'TestEntry (:name |preserves-list-members)
              :code $ quote $ do
                assert-type
                  reassign-same-generic ([] 1) ([] 7)
                  List Number
                assert= ([] 7)
                  reassign-same-generic ([] 1) ([] 7)
              :tags $ #{} :generic-assignment :js-ffi :unit
            %{} 'TestEntry (:name |preserves-option-false)
              :code $ quote $ assert= (Some false)
                reassign-same-generic (Some true) (Some false)
              :tags $ #{} :generic-assignment :js-ffi :unit
        'test-async $ %{} 'CodeEntry (:doc |)
          :code $ quote $ fn ()
            let
                f1 $ fn () (fn-type Async)
                  calcit.js/new js/Promise $ fn (resolve reject)
                    js/setTimeout
                      fn () (println "|async code finished after 200ms") (resolve true)
                      , 200
                f2 $ fn () (fn-type Async)
                  calcit.js/js-await $ f1
                  assert= true $ if true $ calcit.js/js-await (f1)
                  let
                      a $ calcit.js/js-await $ f1
                    assert= true a
              f2
          :examples $ []
          :schema $ quote $ Fn (-> Dynamic) (:features :io :js-ffi)
        'test-async-in-data $ %{} 'CodeEntry
          :doc "|async fn inside data. if wrong, it will be a syntax error from await outside async"
          :code $ quote $ fn () (fn-type Async)
            let
                timeout $ fn (ms)
                  calcit.js/new js/Promise $ fn (resolve reject) (js/setTimeout resolve ms)
                f 0
                f $ let
                    b $ fn () (fn-type Async)
                      let
                          a 1
                          a $ calcit.js/js-await $ timeout 200
                        assert= &unit a
                  b
              js/console.log "|a promise from nested let" $ calcit.js/js-await f
          :examples $ []
          :schema $ quote $ Fn (-> Dynamic) (:features :js-ffi)
        'test-case-async $ %{} 'CodeEntry (:doc "|case async")
          :code $ quote $ fn () (fn-type Async)
            let
                a $ {} $ :a 1
                b $ .unwrap $ get a :a
                ret $ calcit.js/js-await $ match b
                  1 $ calcit.js/new js/Promise $ fn (resolve reject) (resolve |one)
                  2 $ calcit.js/new js/Promise $ fn (resolve reject) (resolve |two)
                  _ $ calcit.js/new js/Promise $ fn (resolve _reject)
                    js/setTimeout
                      fn () $ resolve |one
                      , 100
              assert= ret |one
          :examples $ []
          :schema $ quote $ Fn (-> Dynamic) (:features :js-ffi)
        'test-collection $ %{} 'CodeEntry (:doc |)
          :code $ quote $ fn () (log-title "|Testing quick collection syntax")
            &let
              a $ unsafe-coerce (calcit.js/js-array 1 2 3 4) test-js.main/TestArray
              assert= 4 $ .-length a
              assert= 1 $ calcit.js/aget a 0
              assert= 4 $ calcit.js/aget a 3
              assert= js/undefined $ calcit.js/aget a 4
              assert= 2 $ .-1 a
            &let
              b $ unsafe-coerce
                js-object (:a 1) (|b 2) (:c 3)
                , test-js.main/TestObject
              assert= 1 $ .-a b
              assert= 2 $ .-b b
              assert= 3 $ .-c b
              assert= 2 $ calcit.js/aget b |b
            let
                c nil
                d $ unsafe-coerce
                  js-object $ :a 2
                  , test-js.main/TestObject
                e $ unsafe-coerce (calcit.js/js-array 1 2 3) test-js.main/TestArray
              assert= nil $ .?-a c
              assert= nil $ .?-1 c
              assert= 2 $ .?-a d
              assert= 2 $ .?-1 e
            let
                caller $ fn () 2
                c $ unsafe-coerce (js-object) test-js.main/TestObject
                d $ unsafe-coerce
                  js-object $ :f caller
                  , test-js.main/TestObject
                e $ unsafe-coerce (calcit.js/js-array caller) test-js.main/TestArray
                f $ unsafe-coerce (calcit.js/js-array) test-js.main/TestArray
              assert= nil $ .?!f c
              assert= 2 $ .?!f d
              assert= nil $ .?!2 f
              assert= 2 $ .?!0 e
          :examples $ []
          :schema $ quote $ Fn (-> Dynamic) (:features :io :js-ffi)
        'test-data-gen $ %{} 'CodeEntry (:doc |)
          :code $ quote $ fn () (log-title "|Testing code gen from Cirru Edn")
            assert=
              {} $ :code $ &cirru-nth (parse-cirru "|+ 1 2") 0
              load-data-code "|{} $ :code $ quote $ + 1 2"
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'test-for-await $ %{} 'CodeEntry (:doc "|for await")
          :code $ quote $ fn ()
            fn-type $ Async $ :features :js-ffi
            let
                gen $ calcit.js/&raw-code "|async function* genDemo() { yield 1; yield 2; yield 3; } "
                ret $ calcit.js/js-await $ calcit.js/js-for-await (gen)
                  fn (item)
                    calcit.js/new js/Promise $ fn (resolve _reject)
                      js/setTimeout $ fn () $ resolve item
              assert= 3 ret
          :examples $ []
          :schema $ quote $ Fn (-> Dynamic) (:features :js-ffi)
        'test-js $ %{} 'CodeEntry (:doc |)
          :code $ quote $ fn ()
            js/console.log $ js/Math.pow 4 4
            js/console.log $ * (unsafe-coerce js/Math.PI Number) 2
            when
              = |number $ assert-type (js/typeof 1) (quote String)
              js/console.log "|is a Number"
            .!log (unsafe-coerce js/console test-js.main/TestConsole) |demo
            js/console.log "|Dates in difference syntax" $ .!now $ unsafe-coerce js/Date test-js.main/TestDate
            js/console.log $ .-PI $ unsafe-coerce js/Math test-js.main/TestMath
            js/console.log $ calcit.js/aget (unsafe-coerce js/Math test-js.main/TestMath) |PI
            ; "a local named like a JS global must not shadow `js/...` (#1687)"
            let
                Math $ unsafe-coerce js/Math test-js.main/TestMath
              assert= (.-PI Math) js/Math.PI
            ; "host objects compare and hash by identity (#1704)"
            let
                a js/{}
                b js/{}
              assert= false $ &= a b
              assert= true $ &= a a
              assert= 2 $ count $ #{} a b a
            let
                a js/{}
              calcit.js/aset a |name |demo
              js/console.log a
            js/console.log $ os/arch
            println $ {} (:n 1)
              :js $ calcit.js/js-array 1 2 3
            js/console.log $ {} (:n 1)
              :js $ calcit.js/js-array 1 2 3
            eprintln "|a simulated error for eprintln"
            js/console.log $ :: 'quote $ + 1 2 3
            js/console.log $ parse-cirru "|+ 1 2 3"
            js/console.log $ parse-cirru "|defn f (a b) (+ x y) (* x y)"
            println $ parse-cirru "|+ 1 2 3"
            assert= 0 $ .-length $ unsafe-coerce (calcit.js/new js/Array) test-js.main/TestArray
            assert= 7 $ .-length $ unsafe-coerce
              calcit.js/new js/Array $ + 3 4
              , test-js.main/TestArray
            let
                a $ unsafe-coerce (calcit.js/new js/Object) test-js.main/TestObject
              calcit.js/set! (.-a a) 2
              assert= (.-a a) 2
              assert= a.-a 2
              calcit.js/set! (.-a-b a) 3
              assert= (.-a-b a) 3
            ; js/console.log $ range 1000
            ; js/console.log $ repeat
              {} $ :a $ range 10
              , 400
            assert/deepEqual
              calcit.js/to-js-data $ [] 1 2 3
              calcit.js/js-array 1 2 3
            assert/deepEqual
              calcit.js/to-js-data ([] 1 2 3)
                {} $ :js-array true
              calcit.js/js-array 1 2 3
            assert/deepEqual
              calcit.js/to-js-data $ :: :a 1 2
              calcit.js/js-array |a 1 2
            assert-detect identity $ calcit.js/instance? js/Number $ calcit.js/new js/Number 1
            assert-detect not $ calcit.js/instance? js/String $ calcit.js/new js/Number 1
            assert=
              [] 1 ([] 2 3)
                :: :quote $ [] 'a 'b
              calcit.js/to-calcit-data $ calcit.js/js-array 1 ([] 2 3)
                :: :quote $ [] 'a 'b
            assert=
              &{} |a 1 :b 2 |c $ [] 3 4
              calcit.js/to-calcit-data $ calcit.js/&js-object |a 1 |:b 2 :c $ [] 3 4
          :examples $ []
          :schema $ quote $ Fn (-> Dynamic) (:features :io :js-ffi)
        'test-let-example $ %{} 'CodeEntry (:doc |)
          :code $ quote $ fn () (log-title "|Testing code emitting of using let")
            let
                a 1
                b 2
                c $ + a b
                b 4
                d 5
              assert= 13 $ + a b c d
            ; "a special case variable shadowing of `b`"
            let
                b -1
                a $ loop
                    xs $ []
                    b 0
                  if (>= b 5) xs $ recur (conj xs b) (inc b)
              assert= a $ [] 0 1 2 3 4
              assert= b -1
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
        'test-method-tag-access $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn test-method-tag-access ()
            let
                reel $ make-reel-for-tag-access
              assert= (Some 1) (.get reel :store)
              assert= (Some 1)
                let
                    another $ make-reel-for-tag-access
                  .get another :store
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
          :tests $ [] $ %{} 'TestEntry (:name |registers-method-only-tag)
            :code $ quote $ test-method-tag-access
        'test-nested-external-arity-fail $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn test-nested-external-arity-fail ()
            let
                base $ unsafe-coerce |AbC test-js.main/TestStringChain
              .lower $ .upper base |unexpected
          :examples $ []
          :schema $ quote $ Fn (-> String) (:features :js-ffi)
        'test-nested-external-chain $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn test-nested-external-chain ()
            let
                base $ unsafe-coerce |AbC test-js.main/TestStringChain
                upper $ .upper base
              assert= |abc $ .lower $ .upper base
              assert= |abc $ .lower upper
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :js-ffi)
        'test-nested-external-field $ %{} 'CodeEntry
          :doc "|An unqualified same-namespace field trait writes the declared host key, like its qualified control (#2502)."
          :code $ quote $ defn test-nested-external-field ()
            let
                host $ unsafe-coerce
                  js-object $ :style $ js-object (:width |)
                  , test-js.main/TestStyleHost
                style $ host :style
                qualified $ unsafe-coerce
                  js-object $ :style $ js-object (:width |)
                  , test-js.main/TestQualifiedStyleHost
                qualified-style $ qualified :style
              calcit.js/js-set style :width |100px
              calcit.js/js-set qualified-style :width |200px
              assert= "|{\"width\":\"100px\"}" $ js/JSON.stringify style
              assert= "|{\"width\":\"200px\"}" $ js/JSON.stringify qualified-style
              assert= |100px $ calcit.js/js-get style :width
              , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :js-ffi)
        'test-property $ %{} 'CodeEntry (:doc "|try property ops")
          :code $ quote $ fn ()
            let
                a $ unsafe-coerce (js-object) test-js.main/TestObject
              calcit.js/js-set a |b 1
              assert= 1 $ calcit.js/js-get a |b
              calcit.js/js-delete a |b
              assert= js/undefined $ calcit.js/js-get a |b
          :examples $ []
          :schema $ quote $ Fn (-> Dynamic) (:features :js-ffi)
        'test-regexp $ %{} 'CodeEntry (:doc "|try raw code and regexp")
          :code $ quote $ fn ()
            let
                pattern $ calcit.js/&raw-code |/^\d+$/
              js/console.log pattern
              assert= true $ .!test pattern |12
              assert= false $ .!test pattern |xy
              assert= true $ pattern.!test |12
              assert= false $ pattern.!test |xy
          :examples $ []
          :schema $ quote $ Fn (-> Dynamic) (:features :js-ffi)
        'test-return-raw-code $ %{} 'CodeEntry (:doc "|return with &raw-code")
          :code $ quote $ fn ()
            let
                a $ unsafe-coerce (calcit.js/js-array 1 2) test-js.main/TestArray
                f $ fn (t)
                  fn-type $ Fn Bool $ -> Dynamic
                  if t (.-0 a) (calcit.js/&raw-code |a[1])
              assert= (f true) 1
              assert= (f false) 2
          :examples $ []
          :schema $ quote $ Fn (-> Dynamic) (:features :js-ffi)
        'test-tag-keys $ %{} 'CodeEntry (:doc "|tag keys for js")
          :code $ quote $ fn ()
            assert= |a_b $ to-string :a_b
            assert= |a-b $ to-string :a-b
            assert= |a?b $ to-string :a?b
            assert= |ab! $ to-string :ab!
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns test-js.main
          :require (|os :as os) (|assert :as assert)
            util.core :refer $ log-title make-reel-for-tag-access

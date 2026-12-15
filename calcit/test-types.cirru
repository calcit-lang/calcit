
{}
  :about "|Machine-generated snapshot. Do not edit directly — changes will be overwritten. Use `calcit query` to inspect and `calcit edit`/`calcit tree` to modify. Run `calcit docs agents --contract` before mutations; use `--full` for first orientation or changed contract digest. Manual edits must follow format and schema conventions, then run `calcit edit format`."
  :package |test-types
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'test-types.main/main!) (:mode :native) (:reload-fn 'test-types.main/reload!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'test-types.main
    %{} 'FileEntry
      :defs $ {}
        'CoherentResult $ %{} 'CodeEntry (:doc "|Enum with top-level coherent impls")
          :code $ quote $ defenum CoherentResult (:ok Number) (:err String) (:impls EnumMetadata ResultTrait)
          :examples $ []
          :schema $ quote EnumDef
        'CoherentResultEnumImpl $ %{} 'CodeEntry (:doc "|Trait impl for CoherentResult enum metadata")
          :code $ quote $ defimpl CoherentResult EnumMetadata
            .dummy $ fn $ self
          :examples $ []
          :schema $ quote Impl
        'CoherentResultImpl $ %{} 'CodeEntry (:doc "|Trait impl for CoherentResult result tests")
          :code $ quote $ defimpl CoherentResult ResultTrait
            .describe $ fn (self)
              match self
                (:ok value) (str "|ok " value)
                (:err msg) (str "|err " msg)
          :examples $ []
          :schema $ quote Impl
        'EnumImpl $ %{} 'CodeEntry (:doc "|Trait impl for enum metadata")
          :code $ quote $ defimpl Result EnumMetadata
            .dummy $ fn $ self
          :examples $ []
          :schema $ quote Impl
        'EnumMetadata $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait EnumMetadata
            .dummy $ Fn T (-> Unit) (:generics T)
          :examples $ []
          :schema $ quote Trait
        'GreetPerson $ %{} 'CodeEntry (:doc "|Struct with top-level coherent trait impl")
          :code $ quote $ defstruct GreetPerson (:name String) (:age Number) (:impls PersonGreeting)
          :examples $ []
          :schema $ quote StructDef
        'GreetPersonImpl $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl GreetPerson PersonGreeting
            .greet $ fn (self)
              str "|Hello, I'm " $ :name self
          :examples $ []
          :schema $ quote Impl
        'Labeler $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftype Labeler (:generics T)
            Fn T $ -> String
          :examples $ []
          :tests $ [] $ %{} 'TestEntry (:name |hint-fn-expands-deftype-fn-alias)
            :code $ quote $ let
                label-num $ fn (n)
                  hint-fn $ Labeler Number
                  str |# n
                label-qualified $ fn (s)
                  hint-fn $ test-types.main/Labeler String
                  str |> s
              assert= |#7 $ label-num 7
              assert= |>ok $ label-qualified |ok
            :tags $ #{} :types :unit
        'NamedCallback $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn NamedCallback (text) (count text)
          :examples $ []
          :schema $ quote $ Fn String (-> Number)
        'Pair $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftype Pair (:generics A B) (Tuple A B)
          :examples $ []
        'Person $ %{} 'CodeEntry (:doc "|Struct definition for type checks")
          :code $ quote $ defstruct Person (:name String) (:age Number)
          :examples $ []
          :schema $ quote StructDef
          :tests $ [] $ %{} 'TestEntry (:name |same-slot-callback)
            :code $ quote $ with-type-slot (:callback Person)
              let
                  expected-value $ Person :name |Ada :age 42
                  invoke $ fn (callback)
                    hint-fn $ Fn
                      Fn *callback $ -> Unit
                      -> Unit
                    callback expected-value
                invoke $ fn (value)
                  hint-fn $ Fn *callback $ -> Unit
                  assert= expected-value value
                  , &unit
            :tags $ #{} :type-slot :unit
        'PersonGreeting $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait PersonGreeting
            .greet $ Fn Self $ -> String
          :examples $ []
          :schema $ quote Trait
        'Result $ %{} 'CodeEntry (:doc "|Enum prototype for type checks")
          :code $ quote $ defenum Result (:ok Number) (:err String)
          :examples $ []
          :schema $ quote EnumDef
        'ResultImpl $ %{} 'CodeEntry (:doc "|Trait impl for enum tuple tests")
          :code $ quote $ defimpl Result ResultTrait
            .describe $ fn (self)
              match self
                (:ok value) (str "|ok " value)
                (:err msg) (str "|err " msg)
          :examples $ []
          :schema $ quote Impl
        'ResultTrait $ %{} 'CodeEntry (:doc "|Trait definition for enum tuple tests")
          :code $ quote $ deftrait ResultTrait (.describe AnyFn)
          :examples $ []
          :schema $ quote Trait
        'StructImpl $ %{} 'CodeEntry (:doc "|Trait impl for struct metadata")
          :code $ quote $ defimpl Person StructMetadata
            .dummy $ fn $ self
          :examples $ []
          :schema $ quote Impl
        'StructMetadata $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait StructMetadata
            .dummy $ Fn T (-> Unit) (:generics T)
          :examples $ []
          :schema $ quote Trait
        'Vec2 $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftype Vec2 (Tuple Number Number)
          :examples $ []
        'add-numbers $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn add-numbers (a b) (&+ a b)
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'apply-labeler $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn apply-labeler (f x) (f x)
          :examples $ []
          :schema $ quote $ Fn (Labeler Number) Number (-> String)
        'chained-return-type $ %{} 'CodeEntry (:doc "|Uses return-type hinting more than once")
          :code $ quote $ defn chained-return-type (base extra)
            let
                first-sum $ add-numbers base extra
              assert-type first-sum Number
              hint-fn $ {} $ :return 'Number
              add-numbers first-sum 5
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'compact-type-exprs $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn compact-type-exprs (text)
            let
                pick $ fn (x) x
                typed-pick $ assert-type pick $ Fn T (-> T) (:generics T)
                items $ parse-cirru-edn-as text $ List Number
              &+ (typed-pick 1) (count items)
          :examples $ []
          :schema $ quote $ Fn String (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |compact-type-expressions)
            :code $ quote $ assert= 4 (compact-type-exprs "|[] 1 2 3")
            :tags $ #{} :compact-type-expr
        'describe-typed $ %{} 'CodeEntry (:doc "|Combines typed label and number")
          :code $ quote $ defn describe-typed (label value) (str label "|: " value)
          :examples $ []
          :schema $ quote $ Fn String Number (-> String)
        'forward-named-callback $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn forward-named-callback (callback) (invoke-named-callback callback |abcd)
          :examples $ []
          :schema $ quote $ Fn NamedCallback (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |forwards-named-fn-contract)
            :code $ quote $ assert= 4
              forward-named-callback $ fn (text) (count text)
            :tags $ #{} :core :unit
        'invoke-named-callback $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn invoke-named-callback (callback text) (callback text)
          :examples $ []
          :schema $ quote $ Fn NamedCallback String (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |invokes-named-fn-contract)
            :code $ quote $ assert= 3
              invoke-named-callback
                fn (text) (count text)
                , |abc
            :tags $ #{} :core :unit
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () (println "|Testing types...")
            println $ add-numbers 1 2
            println $ process-string |hello
            println $ test-fn-type
              fn (n) (&+ n 10)
              , 5
            println $ test-proc-type &+ 10 5
            println $ show-type-info 42
            println $ slice-as-string |dynamic-call
            println $ test-dynamic-methods
            println $ describe-typed |score 99
            println $ chained-return-type 3 4
            println $ test-threading-types |world
            println $ test-complex-threading 10 20
            test-arg-type-hints
            test-builtin-proc-types
            println "|--- Testing typed method calls ---"
            println $ test-list-methods
            println $ test-string-methods
            ; println $ test-struct-methods
            println "|--- Testing typed method access patterns ---"
            println $ test-typed-method-access
            println "|--- Testing preprocess method validation ---"
            println $ test-preprocess-method-validation
            println $ test-defstruct-defenum
            println |Done!
            ; Note: Struct field validation requires explicit type annotations
            ; in unit tests via assert-type with Struct instances.
            test-deftype
            test-numeric-refinements
            ; Currently not supported for runtime Struct literals.
          :examples $ []
          :schema $ quote $ Fn (-> Bool) (:features :io)
        'pair-first $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn pair-first (p) (nth p 0)
          :examples $ []
          :schema $ quote $ Fn (Pair Number String) (-> Number)
        'pick-by-receiver $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn pick-by-receiver (x)
            cond
                list? x
                first x
              (string? x) (first x)
              true None
          :examples $ []
          :schema $ quote $ Fn Dynamic
            -> $ Option Dynamic
            :open :reflect
            :cases
              Fn (List T)
                -> $ Option T
                :generics T
              Fn String $ -> $ Option String
          :tests $ [] $ %{} 'TestEntry (:name |cases-dispatch)
            :code $ quote $ let
                n-opt $ pick-by-receiver $ [] 10 20
                s-opt $ pick-by-receiver |hello
                m $ {} (:a 1) (:b 2)
              assert= (Some 10) n-opt
              assert= (Some |h) s-opt
              assert= 15 $ match n-opt
                (:some n) (&+ n 5)
                (:none) 0
              assert= |h! $ match s-opt
                (:some s) (&str:concat s |!)
                (:none) |
              assert= true $ any? m $ fn (pair)
                > (nth pair 1) 1
              assert= true $ every? m $ fn (pair)
                > (nth pair 1) 0
              assert=
                {} $ :a 1
                dissoc m :b
              assert= ([] 10)
                dissoc ([] 10 20) 1
              assert= true $ includes? m 2
              assert=
                {} (:x 1) (:y 2)
                pairs-map $ []
                  assert-type ([] :x 1) (Tuple Tag Number)
                  assert-type ([] :y 2) (Tuple Tag Number)
        'process-string $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn process-string (s) (str s |!!!)
          :examples $ []
          :schema $ quote $ Fn String (-> String)
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'show-type-info $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn show-type-info (x) (println "|Type info demo: value is" x) (; "后续引用" x "应该仍然保留类型信息") (&+ x 1)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number) (:features :io)
        'slice-as-string $ %{} 'CodeEntry (:doc "|Guarded dynamic .slice call")
          :code $ quote $ defn slice-as-string (text)
            .slice text 1 $ Some 4
          :examples $ []
          :schema $ quote $ Fn String (-> String)
        'test-arg-type-hints $ %{} 'CodeEntry (:doc "|Checks arg hint path without emitting warning")
          :code $ quote $ defn test-arg-type-hints () (typed-only 1) (println "|arg type hints check executed")
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
        'test-builtin-proc-types $ %{} 'CodeEntry
          :doc "|Tests that Proc (builtin) functions check argument types during preprocess"
          :code $ quote $ defn test-builtin-proc-types () (; Test math operations with typed arguments)
            let
                x 10
                y 20
              assert-type x Number
              assert-type y Number
              let
                  sum $ &+ x y
                  rounded $ round 3.14
                  negated $ not false
                println |sum: sum
                println |rounded: rounded
                println |negated: negated
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
        'test-complex-threading $ %{} 'CodeEntry
          :doc "|Tests type preservation with multiple typed functions in -> chain"
          :code $ quote $ defn test-complex-threading (a b)
            let
                ; "先计算初始值，然后使用" -> "语法串联多个有" return-type "标注的函数"
                sum-ab $ add-numbers a b
                final-result $ -> sum-ab $ add-numbers 10
              ; final-result "应该保留" :number "类型"
              assert-type final-result Number
              &+ final-result 5
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'test-defstruct-defenum $ %{} 'CodeEntry
          :doc "|Smoke test for defstruct/defenum and direct enum constructors"
          :code $ quote $ defn test-defstruct-defenum ()
            assert= :struct-def $ &type-of Person
            assert= :enum-def $ &type-of Result
            let
                ok $ CoherentResult :ok 1
              assert= :enum-def $ &type-of CoherentResult
              assert= true $ any? (&enum:impls ok)
                fn (impl)
                  = (impl-origin impl) (Some ResultTrait)
              assert= (Some CoherentResult) (enum-definition ok)
              assert= "|(%:: 'CoherentResult :ok 1)" $ str ok
            , "|defstruct/defenum checks passed"
          :examples $ []
          :schema $ quote $ Fn (-> String) (:open :reflect)
        'test-deftype $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn test-deftype ()
            assert= ([] 4 6)
              vec2-add ([] 1 2) ([] 3 4)
            assert= 3 $ &+ 1 $ nth
              vec2-add ([] 1 0) ([] 1 0)
              , 0
            assert= 1 $ pair-first $ [] 1 |a
            assert= |n:2 $ apply-labeler
              fn (n) (str |n: n)
              , 2
            assert=
              quote $ Tuple Number Number
              , Vec2
            println "|✓ deftype aliases passed"
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
        'test-dynamic-methods $ %{} 'CodeEntry (:doc "|Ensures .slice target type is validated")
          :code $ quote $ defn test-dynamic-methods ()
            let
                typed-text |calcit
              assert-type typed-text String
              assert= |alc $ .slice typed-text 1 $ Some 4
            let
                also-text |numbers
              assert-type also-text String
              assert= |num $ .slice also-text 0 $ Some 3
            println "|slice checks succeeded"
            , "|slice checks passed"
          :examples $ []
          :schema $ quote $ Fn (-> String) (:features :io)
        'test-fn-type $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn test-fn-type (f x) (f x)
          :examples $ []
          :schema $ quote $ Fn
            Fn Number $ -> T
            , Number (-> T) (:generics T)
        'test-list-methods $ %{} 'CodeEntry (:doc "|Tests method calls on typed list objects")
          :code $ quote $ defn test-list-methods () (; Create a list and annotate its type)
            let
                xs $ [] 1 2 3 4 5
              assert-type xs List
              ; Call valid list methods
              let
                  first-item $ .first xs
                  second-item $ .get xs 1
                  rest-items $ .rest xs
                  list-len $ .len xs
                println |first: first-item
                println |second: second-item
                println |rest: rest-items
                println |count: list-len
                assert= (Some 1) first-item
                assert= (Some 2) second-item
                assert= 5 list-len
            , "|List method checks passed"
          :examples $ []
          :schema $ quote $ Fn (-> String) (:features :io)
        'test-numeric-refinements $ %{} 'CodeEntry
          :doc "|验证数值 refinement 受检转换在 native 与 JavaScript 后端保持一致。"
          :code $ quote $ defn test-numeric-refinements ()
            assert= (Result :ok 127) (number->int8 127)
            assert= true $ result:err? $ number->int8 128
            assert= (Result :ok 4294967295) (number->uint32 4294967295)
            assert= true $ result:err? $ number->uint64 -1
            assert= (Result :ok 0.5) (number->float32 0.5)
            assert= true $ result:err? $ number->float32 0.1
            assert= (Result :ok 0.1) (number->float64 0.1)
            assert= ([] 127)
              parse-cirru-edn-as "|[] 127" $ List Int8
            assert= true $ result:err? $ try-parse-cirru-edn-as "|[] 128" (List Int8)
            do true
          :examples $ []
          :schema $ quote $ Fn (-> Bool)
          :tags $ #{} :numeric :test
        'test-preprocess-method-validation $ %{} 'CodeEntry
          :doc "|Demonstrates that valid method calls pass preprocess validation"
          :code $ quote $ defn test-preprocess-method-validation () (; "所有这些方法调用都是合法的，应该通过" preprocess "检查")
            let
                xs $ [] 1 2 3 4 5
              assert-type xs List
              let
                  first-item $ .first xs
                  count-val $ .len xs
                  reversed $ .reverse xs
                println "|✓ List methods validated at preprocess"
            let
                text |hello-world
              assert-type text String
              let
                  sliced $ .slice text 0 $ Some 5
                  len $ .len text
                  trimmed $ .trim text
                println "|✓ String methods validated at preprocess"
            let
                m $ {} (:a 1) (:b 2)
              assert-type m Map
              let
                  val $ .get m :a
                  keys-list $ .keys m
                  size $ .len m
                println "|✓ Map methods validated at preprocess"
            , "|All valid method calls passed preprocess validation"
          :examples $ []
          :schema $ quote $ Fn (-> String) (:features :io)
        'test-proc-type $ %{} 'CodeEntry (:doc "|Tests Proc (builtin function) type annotation")
          :code $ quote $ defn test-proc-type (p x y) (p x y)
          :examples $ []
          :schema $ quote $ Fn
            Fn Number Number $ -> Number
            , Number Number (-> Number)
        'test-string-methods $ %{} 'CodeEntry (:doc "|Tests method calls on typed string objects")
          :code $ quote $ defn test-string-methods ()
            let
                text |hello-world
              assert-type text String
              ; Call valid string methods
              let
                  sliced $ .slice text 0 $ Some 5
                  text-len $ .len text
                  first-char $ .first text
                  starts $ .starts-with? text |hello
                  splitted $ .split text |-
                println |sliced: sliced
                println |length: text-len
                println |first-char: first-char
                println "|starts with hello:" starts
                println |split: splitted
                assert= |hello sliced
                assert= 11 text-len
                assert= (Some |h) first-char
                assert= true starts
            , "|String method checks passed"
          :examples $ []
          :schema $ quote $ Fn (-> String) (:features :io)
        'test-struct-methods $ %{} 'CodeEntry
          :doc "|Tests method calls on Struct instances with impls"
          :code $ quote $ defn test-struct-methods ()
            let
                alice $ GreetPerson :name |Alice :age 30
                greeting $ alice .greet
              println |greeting: greeting
              assert= "|Hello, I'm Alice" greeting
            , "|Struct method checks passed"
          :examples $ []
          :schema $ quote $ Fn (-> String)
        'test-threading-types $ %{} 'CodeEntry
          :doc "|Tests type preservation through -> threading macro"
          :code $ quote $ defn test-threading-types (text) (; "使用" -> "串联：text" "先经过" str "拼接，再经过" process-string) (; "最终结果应该保留" :string "类型（从" process-string "的" return-type "推断）")
            -> text (str |prefix:) (process-string)
          :examples $ []
          :schema $ quote $ Fn String (-> String)
        'test-typed-method-access $ %{} 'CodeEntry (:doc "|Demonstrates type-safe method access patterns")
          :code $ quote $ defn test-typed-method-access () (; "当对象有类型标注时，方法调用会检查该类型支持的方法")
            let
                typed-list $ [] 1 2 3 4 5
              assert-type typed-list List
              ; :list "类型对应" calcit.core/&core-list-methods "提供的方法"
              let
                  first-elem $ .first typed-list
                  list-size $ .len typed-list
                  rest-elems $ .rest typed-list
                println "|Typed list access - first:" first-elem
                println "|Typed list access - count:" list-size
                assert= (Some 1) first-elem
                assert= 5 list-size
            ; "字符串也有类型相关的方法"
            let
                typed-str |test-string
              assert-type typed-str String
              let
                  str-len $ .len typed-str
                  str-first $ .first typed-str
                println "|Typed string access - count:" str-len
                println "|Typed string access - first:" str-first
                assert= 11 str-len
                assert= (Some |t) str-first
            , "|Typed method access checks passed"
          :examples $ []
          :schema $ quote $ Fn (-> String) (:features :io)
        'tuple-label $ %{} 'CodeEntry (:doc "|Reads a fixed-length tuple by position")
          :code $ quote $ defn tuple-label (entry)
            let[] (key title) entry $ str key |= title $ nth entry 0
          :examples $ []
          :schema $ quote $ Fn (Tuple Tag String) (-> String)
          :tests $ []
            %{} 'TestEntry (:name |reads-tuple-positions)
              :code $ quote $ assert= |:title=Calcit:title
                tuple-label $ [] :title |Calcit
              :tags $ #{} :tuple
            %{} 'TestEntry (:name |homogeneous-tuple-is-a-list)
              :code $ quote $ let
                  point $ assert-type ([] 3 4) (Tuple Number Number)
                assert= ([] 4 5)
                  map point $ fn (x) (&+ x 1)
              :tags $ #{} :tuple
            %{} 'TestEntry (:name |tuple-count-and-equality)
              :code $ quote $ let
                  pair $ assert-type ([] 1 |a) (Tuple Number String)
                assert= 3 $ &+ (nth pair 0) (count pair)
              :tags $ #{} :tuple
            %{} 'TestEntry (:name |tuple-method-and-optional-reads)
              :code $ quote $ let
                  pair $ assert-type ([] 1 |a) (Tuple Number String)
                  point $ assert-type ([] 3 4) (Tuple Number Number)
                assert= 2 $ .count pair
                assert= (Some 4) (get point 1)
                assert= (Some 4) (last point)
              :tags $ #{} :tuple
        'tuple-nested-with-one $ %{} 'CodeEntry (:doc "|Nests a generic tuple inside another tuple")
          :code $ quote $ defn tuple-nested-with-one (x)
            [] ([] x 1) |done
          :examples $ []
          :schema $ quote $ Fn T
            -> $ Tuple (Tuple T Number) String
            :generics T
          :tests $ [] $ %{} 'TestEntry (:name |keeps-nested-generic-slot)
            :code $ quote $ let[] (inner status) (tuple-nested-with-one |a)
              let[] (label n) inner $ assert= |a1done $ str label n status
            :tags $ #{} :tuple
        'tuple-with-one $ %{} 'CodeEntry (:doc "|Pairs a generic value with a number in a tuple")
          :code $ quote $ defn tuple-with-one (x) ([] x 1)
          :examples $ []
          :schema $ quote $ Fn T
            -> $ Tuple T Number
            :generics T
          :tests $ [] $ %{} 'TestEntry (:name |keeps-generic-slot)
            :code $ quote $ let[] (label n) (tuple-with-one |a)
              assert= |a1 $ str label n
            :tags $ #{} :tuple
        'typed-only $ %{} 'CodeEntry (:doc "|Used to verify arg type hints are collected")
          :code $ quote $ defn typed-only (a) (&+ 1 0)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'vec2-add $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn vec2-add (a b)
            let[] (x y) a $ let[] (p q) b $ [] (&+ x p) (&+ y q)
          :examples $ []
          :schema $ quote $ Fn Vec2 Vec2 (-> Vec2)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns test-types.main

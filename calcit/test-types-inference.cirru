
{}
  :about "|Machine-generated snapshot. Do not edit directly — changes will be overwritten. Use `calcit query` to inspect and `calcit edit`/`calcit tree` to modify. Run `calcit docs agents --contract` before mutations; use `--full` for first orientation or changed contract digest. Manual edits must follow format and schema conventions, then run `calcit edit format`."
  :package |test-types-inference
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'test-types-inference.main/main!) (:mode :native) (:reload-fn 'test-types-inference.main/reload!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'test-types-inference.main $ %{} 'FileEntry
      :defs $ {}
        '*dynamic-ref $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *dynamic-ref (make-dynamic-value)
          :examples $ []
          :schema $ quote $ Ref Dynamic
          :tests $ [] $ %{} 'TestEntry (:name |dynamic-atom-deref)
            :code $ quote $ do
              assert-type *dynamic-ref $ Ref Dynamic
              assert= 1 $ deref *dynamic-ref
              assert= 1 @*dynamic-ref
        'Address $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Address (:city String)
          :examples $ []
          :schema $ quote StructDef
        'CallbackEnvelope $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct CallbackEnvelope (:generics T)
            :holder $ test-types-inference.main/CallbackHolder T
          :examples $ []
          :schema $ quote StructDef
        'CallbackHolder $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct CallbackHolder (:generics T)
            :callback $ Fn
              Fn T $ -> Number
              -> Number
          :examples $ []
          :schema $ quote StructDef
        'EmptyFieldBox $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct EmptyFieldBox (:generics T S)
            :items $ List T
            :seed S
          :examples $ []
          :schema $ quote StructDef
        'EmptyMarker $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct EmptyMarker (:impls Emptyable)
          :examples $ []
          :schema $ quote StructDef
        'EmptyMarkerImpl $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl EmptyMarker Emptyable
            .empty $ fn (value)
              hint-fn $ Fn EmptyMarker $ -> EmptyMarker
              , value
          :examples $ []
          :schema $ quote Impl
        'Job $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Job (:title String) (:status Status)
          :examples $ []
          :schema $ quote StructDef
        'NamedEntries $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftype NamedEntries (Map Tag String)
          :examples $ []
        'NamedLabels $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftype NamedLabels (List String)
          :examples $ []
        'NominalAbsenceFields $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct NominalAbsenceFields
            :number $ Option Number
            :text $ Option String
            :result $ Result Number String
          :examples $ []
          :schema $ quote StructDef
        'Outcome $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Outcome (:status Status) (:none)
          :examples $ []
          :schema $ quote EnumDef
        'Person $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Person (:name String) (:age Number)
            :address $ :: Address
          :examples $ []
          :schema $ quote StructDef
        'PersonWrap $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum PersonWrap
            :person $ :: Person
            :none
          :examples $ []
          :schema $ quote EnumDef
        'SliceReceiver $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct SliceReceiver (:n Number) (:impls Sliceable)
            :end $ Option Number
          :examples $ []
          :schema $ quote StructDef
        'SliceReceiverImpl $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl SliceReceiver Sliceable
            .slice $ fn (self start end)
              hint-fn $ Fn SliceReceiver Number (Option Number) (-> SliceReceiver)
              struct-with self
                :n $ + (:n self) start
                :end end
          :examples $ []
          :schema $ quote Impl
        'SliceReceiverWithMethods $ %{} 'CodeEntry (:doc |)
          :code $ quote $ def SliceReceiverWithMethods SliceReceiver
          :examples $ []
          :schema $ quote StructDef
        'Status $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Status (:ok Number) (:err String)
          :examples $ []
          :schema $ quote EnumDef
        'bounded-forward $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bounded-forward (value) (bounded-identity value)
          :examples $ []
          :schema $ quote $ Fn C (-> C) (:generics C)
            :where $ C Sliceable
          :tests $ [] $ %{} 'TestEntry (:name |forwards-the-same-variable)
            :code $ quote $ assert= ([] |a |b)
              bounded-forward $ [] |a |b
            :tags $ #{} :bounded-binder :generic :lexical-binder :unit
        'bounded-identity $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bounded-identity (value) value
          :examples $ []
          :schema $ quote $ Fn C (-> C) (:generics C)
            :where $ C Sliceable
          :tests $ []
            %{} 'TestEntry (:name |preserves-list-payload)
              :code $ quote $ assert= ([] 1 2)
                bounded-identity $ [] 1 2
              :tags $ #{} :bounded-binder :generic :lexical-binder :unit
            %{} 'TestEntry (:name |preserves-string)
              :code $ quote $ assert= "|你好" (bounded-identity "|你好")
              :tags $ #{} :bounded-binder :generic :lexical-binder :unit
            %{} 'TestEntry (:name |preserves-empty-list)
              :code $ quote $ assert= ([])
                bounded-identity $ []
              :tags $ #{} :bounded-binder :generic :lexical-binder :unit
        'bounded-local-map $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bounded-local-map (value)
            let
                shorten $ fn (item)
                  hint-fn $ Fn T (-> T) (:generics T)
                    :where $ T Sliceable
                  .slice item 0 $ Some 1
              shorten value
          :examples $ []
          :schema $ quote $ Fn C (-> C) (:generics C)
            :where $ C Sliceable
          :tests $ []
            %{} 'TestEntry (:name |local-map-keeps-list-payload)
              :code $ quote $ assert= ([] 1)
                bounded-local-map $ [] 1 2
              :tags $ #{} :bounded-binder :generic :lexical-binder :unit
            %{} 'TestEntry (:name |local-map-keeps-string)
              :code $ quote $ assert= |a (bounded-local-map |ab)
              :tags $ #{} :bounded-binder :generic :lexical-binder :unit
        'bounded-map $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bounded-map (value)
            map ([] value)
              fn (item)
                hint-fn $ Fn T (-> T) (:generics T)
                  :where $ T Sliceable
                , item
          :examples $ []
          :schema $ quote $ Fn C
            -> $ List C
            :generics C
            :where $ C Sliceable
          :tests $ []
            %{} 'TestEntry (:name |bounded-callback-keeps-list-payload)
              :code $ quote $ assert=
                [] $ [] 1 2
                bounded-map $ [] 1 2
              :tags $ #{} :bounded-binder :generic :lexical-binder :unit
            %{} 'TestEntry (:name |bounded-callback-keeps-string)
              :code $ quote $ assert= ([] |ab) (bounded-map |ab)
              :tags $ #{} :bounded-binder :generic :lexical-binder :unit
        'bounded-multiple $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bounded-multiple (value)
            assert-type (.debug value) String
            .slice value 0 $ Some 1
          :examples $ []
          :schema $ quote $ Fn C (-> C) (:generics C)
            :where $ C Debug Sliceable
          :tests $ [] $ %{} 'TestEntry (:name |both-capabilities-keep-one-identity)
            :code $ quote $ assert= ([] 1)
              bounded-multiple $ [] 1 2
            :tags $ #{} :bounded-binder :generic :lexical-binder :unit
        'bounded-shadow-capture $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bounded-shadow-capture (value)
            let
                describe $ fn (other)
                  hint-fn $ Fn T (-> String) (:generics T)
                  .debug value
              assert-type (describe 1) String
              , value
          :examples $ []
          :schema $ quote $ Fn T (-> T) (:generics T)
            :where $ T Debug
          :tests $ []
            %{} 'TestEntry (:name |shadowing-retains-captured-number-bound)
              :code $ quote $ assert= 1 (bounded-shadow-capture 1)
              :tags $ #{} :bounded-binder :generic :lexical-binder :unit
            %{} 'TestEntry (:name |shadowing-retains-captured-string-bound)
              :code $ quote $ assert= |outer (bounded-shadow-capture |outer)
              :tags $ #{} :bounded-binder :generic :lexical-binder :unit
        'bounded-slice $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bounded-slice (value)
            value .slice 0 $ Some 1
          :examples $ []
          :schema $ quote $ Fn C (-> C) (:generics C)
            :where $ C Sliceable
          :tests $ []
            %{} 'TestEntry (:name |method-keeps-list-payload)
              :code $ quote $ assert= ([] 1)
                bounded-slice $ [] 1 2
              :tags $ #{} :bounded-binder :generic :lexical-binder :unit
            %{} 'TestEntry (:name |method-keeps-unicode-string)
              :code $ quote $ assert= "|你" (bounded-slice "|你好")
              :tags $ #{} :bounded-binder :generic :lexical-binder :unit
        'branch-field-box $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn branch-field-box (flag seed)
            if flag (empty-field-box seed) (empty-field-box seed)
          :examples $ []
          :schema $ quote $ Fn Bool String
            -> $ EmptyFieldBox Number String
        'call-callback-envelope $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn call-callback-envelope (dispatch! envelope)
            call-callback-holder dispatch! $ :holder envelope
          :examples $ []
          :schema $ quote $ Fn
            Fn T $ -> Number
            CallbackEnvelope T
            -> Number
            :generics T
          :tests $ [] $ %{} 'TestEntry (:name |nested-nominal-callback-keeps-number-input)
            :code $ quote $ assert= 8
              call-callback-envelope
                fn (n)
                  hint-fn $ Fn Number $ -> Number
                  &+ n 1
                CallbackEnvelope :holder $ CallbackHolder :callback $ fn (dispatch!) (dispatch! 7)
            :tags $ #{} :nominal-callback-context :unit
        'call-callback-holder $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn call-callback-holder (dispatch! holder)
            (:callback holder) dispatch!
          :examples $ []
          :schema $ quote $ Fn
            Fn T $ -> Number
            CallbackHolder T
            -> Number
            :generics T
          :tests $ [] $ %{} 'TestEntry (:name |inline-nominal-callback-keeps-number-input)
            :code $ quote $ assert= 8
              call-callback-holder
                fn (n)
                  hint-fn $ Fn Number $ -> Number
                  &+ n 1
                CallbackHolder :callback $ fn (dispatch!) (dispatch! 7)
            :tags $ #{} :nominal-callback-context :unit
        'consume-number-callback-map $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn consume-number-callback-map (callbacks)
            match (get callbacks :click)
              (:none) 0
              (:some callback) (callback 7)
          :examples $ []
          :schema $ quote $ Fn
            Map Tag $ Fn Number $ -> Number
            -> Number
          :tests $ [] $ %{} 'TestEntry (:name |inline-map-callback-preserves-number-input)
            :code $ quote $ assert= 8
              consume-number-callback-map $ &{} :click $ fn (n) (&+ n 1)
            :tags $ #{} :map-callback-context :unit
        'consume-number-field-box $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn consume-number-field-box (box)
            assert= 0 $ .len $ :items box
            assert= |seed $ :seed box
          :examples $ []
          :schema $ quote $ Fn (EmptyFieldBox Number String) (-> Unit)
        'crossed-binder-first $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn crossed-binder-first (head-value other-value)
            hint-fn $ Fn D C (-> D) (:generics C D)
            let
                pass-value $ fn (item)
                  hint-fn $ Fn D $ -> D
                  , item
              pass-value head-value
          :examples $ []
          :schema $ quote $ Fn C D (-> C) (:generics C D)
          :tests $ []
            %{} 'TestEntry (:name |preserves-number-before-string)
              :code $ quote $ assert= 17 (crossed-binder-first 17 |other)
              :tags $ #{} :function-contract :generic :lexical-binder :unit
            %{} 'TestEntry (:name |preserves-string-before-number)
              :code $ quote $ assert= |Ada (crossed-binder-first |Ada 17)
              :tags $ #{} :function-contract :generic :lexical-binder :unit
            %{} 'TestEntry (:name |preserves-list-before-string)
              :code $ quote $ assert= ([] 1 2)
                crossed-binder-first ([] 1 2) |other
              :tags $ #{} :function-contract :generic :lexical-binder :unit
            %{} 'TestEntry (:name |preserves-option-before-number)
              :code $ quote $ assert= (Some |Ada)
                crossed-binder-first (Some |Ada) 17
              :tags $ #{} :function-contract :generic :lexical-binder :unit
        'def-fn-square $ %{} 'CodeEntry
          :doc "|Top-level def holding an anonymous function with schema"
          :code $ quote $ def def-fn-square
            fn (x) (&* x x)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |def-fn-receives-schema-parameter-context)
            :code $ quote $ do
              assert= 25 $ def-fn-square 5
            :tags $ #{} :core :types :unit
        'dynamic-last-compat $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn dynamic-last-compat (value) (.last value)
          :examples $ []
          :schema $ quote $ Fn Dynamic
            -> $ Option Dynamic
        'empty-field-box $ %{} 'CodeEntry
          :doc "|空列表字段保留泛型工厂的元素合同；调用处由断言、实参或返回值的期望类型实例化本次调用，输入 seed 的类型和外围泛型身份仍须独立证明。"
          :code $ quote $ defn empty-field-box (seed)
            EmptyFieldBox :items ([]) :seed seed
          :examples $ []
          :schema $ quote $ Fn S
            -> $ EmptyFieldBox T S
            :generics T S
          :tests $ []
            %{} 'TestEntry (:name |keeps-element-binder-of-empty-field)
              :code $ quote $ let
                  box $ assert-type (empty-field-box |seed) (EmptyFieldBox Number String)
                do
                  assert= ([]) (:items box)
                  assert= |seed $ :seed box
                  assert= ([] 1)
                    append (:items box) 1
              :tags $ #{} :empty-field-struct :unit
            %{} 'TestEntry (:name |independent-return-instantiations)
              :code $ quote $ do
                assert-type (empty-field-box |seed) (EmptyFieldBox Number String)
                assert-type (empty-field-box |seed) (EmptyFieldBox String String)
                assert= |seed $ :seed $ empty-field-box |seed
              :tags $ #{} :empty-field-struct :return-only-generic :unit
            %{} 'TestEntry (:name |declared-return-context)
              :code $ quote $ consume-number-field-box (number-field-box |seed)
              :tags $ #{} :empty-field-struct :return-only-generic :unit
            %{} 'TestEntry (:name |declared-argument-context)
              :code $ quote $ consume-number-field-box (empty-field-box |seed)
              :tags $ #{} :empty-field-struct :return-only-generic :unit
            %{} 'TestEntry (:name |caller-generic-and-transparent-let)
              :code $ quote $ let
                  box $ assert-type (lexical-field-box 7) (EmptyFieldBox Number Number)
                assert= 7 $ :seed box
                assert= 0 $ .len $ :items box
              :tags $ #{} :empty-field-struct :return-only-generic :unit
            %{} 'TestEntry (:name |independent-branch-exits)
              :code $ quote $ do
                consume-number-field-box $ branch-field-box true |seed
                consume-number-field-box $ branch-field-box false |seed
              :tags $ #{} :empty-field-struct :return-only-generic :unit
            %{} 'TestEntry (:name |known-function-alias-context)
              :code $ quote $ let
                  factory empty-field-box
                consume-number-field-box $ factory |seed
              :tags $ #{} :empty-field-struct :return-only-generic :unit
        'find-last-matching-index $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn find-last-matching-index (xs item) (.last-index-of xs item)
          :examples $ []
          :schema $ quote $ Fn (List T) T
            -> $ Option Number
            :generics T
            :where $ T Eq
          :tests $ [] $ %{} 'TestEntry (:name |keeps-number-and-string-element-types)
            :code $ quote $ do
              assert= (Some 2)
                find-last-matching-index ([] 1 2 1) 1
              assert= (Some 2)
                find-last-matching-index ([] |a |target |target) |target
              assert= None $ find-last-matching-index ([] |a |b) |target
            :tags $ #{} :list-reverse-index :unit
        'find-last-positive-index $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn find-last-positive-index (xs)
            .find-last-index xs $ fn (value) (> value 0)
          :examples $ []
          :schema $ quote $ Fn (List Number)
            -> $ Option Number
          :tests $ []
            %{} 'TestEntry (:name |typed-number-receiver)
              :code $ quote $ do
                assert= (Some 3)
                  find-last-positive-index $ [] -2 0 1 3
                assert= None $ find-last-positive-index $ [] -2 0
                assert= None $ find-last-positive-index $ []
              :tags $ #{} :list-reverse-index :unit
            %{} 'TestEntry (:name |propagates-predicate-error)
              :code $ quote $ assert= |predicate-failure
                try
                  let ()
                    .find-last-index ([] 1 2 3)
                      fn (_value) (raise |predicate-failure)
                    , |unexpected-success
                  fn (message) message
              :tags $ #{} :list-reverse-index :unit
            %{} 'TestEntry (:name |records-callback-order-and-stops)
              :code $ quote $ let
                  seen $ ref $ [] 0
                assert= (Some 2)
                  .find-last-index ([] 1 2 3 4)
                    fn (value)
                      reset! seen $ .append (deref seen) value
                      &= value 3
                assert= ([] 0 4 3) (deref seen)
              :tags $ #{} :list-reverse-index :unit
        'first-rest-value $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn first-rest-value (label & values) (first values)
          :examples $ []
          :schema $ quote $ Fn String (& String)
            -> $ Option String
          :tests $ []
            %{} 'TestEntry (:name |no-rest)
              :code $ quote $ assert= None (first-rest-value |prefix)
              :tags $ #{} :unit
            %{} 'TestEntry (:name |direct-rest)
              :code $ quote $ assert= (Some |one) (first-rest-value |prefix |one |two)
              :tags $ #{} :unit
            %{} 'TestEntry (:name |list-rest)
              :code $ quote $ assert= (Some |one)
                spread-first-rest $ [] |one |two
              :tags $ #{} :unit
            %{} 'TestEntry (:name |empty-list)
              :code $ quote $ assert= None
                spread-first-rest $ []
              :tags $ #{} :unit
            %{} 'TestEntry (:name |literal-rest)
              :code $ quote $ assert= (Some |one)
                first-rest-value |prefix & $ [] |one |two
              :tags $ #{} :unit
            %{} 'TestEntry (:name |explicit-before-list)
              :code $ quote $ assert= (Some |one)
                first-rest-value |prefix |one & $ [] |two |three
              :tags $ #{} :unit
            %{} 'TestEntry (:name |single-evaluation)
              :code $ quote $ let
                  calls $ ref 0
                  supply $ fn ()
                    hint-fn $ Fn $ -> (List String)
                    swap! calls inc
                    [] |one
                assert= (Some |one)
                  first-rest-value |prefix & $ supply
                assert= 1 $ deref calls
              :tags $ #{} :unit
        'frame-or-option $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn frame-or-option (build fallback)
            match fallback
              (:some value) value
              (:none) (build)
          :examples $ []
          :schema $ quote $ Fn
            Fn $ -> T
            Option T
            -> T
            :generics T
        'guarded-identity $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn guarded-identity (x)
            if (list? x)
              let
                  y x
                , y
              , x
          :examples $ []
          :schema $ quote $ Fn T (-> T) (:generics T) (:open :reflect)
          :tests $ [] $ %{} 'TestEntry (:name |keeps-guarded-input-contract)
            :code $ quote $ let
                items $ guarded-identity $ [] 1 2
                text $ guarded-identity |a
              assert-type items $ List Number
              assert-type text String
              assert= ([] 1 2) items
              assert= |a text
            :tags $ #{} :generic :lexical-binder :unit
        'infer-later-dynamic-generic $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn infer-later-dynamic-generic (value) (same-type-second 7 value)
          :examples $ []
          :schema $ quote $ Fn Dynamic (-> Dynamic)
          :tests $ [] $ %{} 'TestEntry (:name |dynamic-second-is-returned)
            :code $ quote $ do
              assert= |hello $ infer-later-dynamic-generic |hello
              assert= 4 $ infer-later-dynamic-generic 4
            :tags $ #{} :unit
        'infer-match-raise $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn infer-match-raise (enabled)
            let
                parsed $ if enabled (Result :ok 1) (Result :err |missing)
                value $ match parsed
                  (:ok n) (Some n)
                  (:err error) (raise error)
              value .unwrap
          :examples $ []
          :schema $ quote $ Fn Bool (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |preserves-live-option-and-error)
            :code $ quote $ do
              assert= 1 $ infer-match-raise true
              assert= true $ try (infer-match-raise false)
                fn (error) (= error |missing)
            :tags $ #{} :unit
        'infer-named-none-fallback $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn infer-named-none-fallback () (.unwrap-or None 7)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |named-none-fallback)
            :code $ quote $ assert= 7 (infer-named-none-fallback)
            :tags $ #{} :unit
        'infer-named-result-err-fallback $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn infer-named-result-err-fallback ()
            result:unwrap-or (Result :err 3) 7
          :examples $ []
          :schema $ quote $ Fn (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |named-err-fallback-number)
            :code $ quote $ assert= 7 (infer-named-result-err-fallback)
            :tags $ #{} :unit
        'infer-named-result-ok-concrete $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn infer-named-result-ok-concrete ()
            result:unwrap-or (Result :ok 9) 7
          :examples $ []
          :schema $ quote $ Fn (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |retains-named-concrete-success)
            :code $ quote $ assert= 9 (infer-named-result-ok-concrete)
            :tags $ #{} :unit
        'infer-named-result-ok-open $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn infer-named-result-ok-open (value)
            result:unwrap-or (Result :ok value) 7
          :examples $ []
          :schema $ quote $ Fn Dynamic (-> Dynamic)
          :tests $ [] $ %{} 'TestEntry (:name |preserves-named-success-payload)
            :code $ quote $ do
              assert= |hello $ infer-named-result-ok-open |hello
              assert= 4 $ infer-named-result-ok-open 4
            :tags $ #{} :unit
        'infer-none-fallback $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn infer-none-fallback () (.unwrap-or None 7)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |none-fallback-number)
            :code $ quote $ assert= 7 (infer-none-fallback)
            :tags $ #{} :unit
        'infer-option-none-predicate $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn infer-option-none-predicate ()
            .none? $ Some 1
          :examples $ []
          :schema $ quote $ Fn (-> Bool)
          :tests $ [] $ %{} 'TestEntry (:name |predicate-contract)
            :code $ quote $ assert= false (infer-option-none-predicate)
            :tags $ #{} :unit
        'infer-option-presence-without-nil $ %{} 'CodeEntry
          :doc "|Option presence is checked with methods or match, not by comparing with nil."
          :code $ quote $ defn infer-option-presence-without-nil (enabled)
            let
                value $ if enabled (Some 1) None
              match value
                (:some n) n
                (:none) 0
          :examples $ []
          :schema $ quote $ Fn Bool (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |option-presence-without-nil)
            :code $ quote $ do
              assert= 1 $ infer-option-presence-without-nil true
              assert= 0 $ infer-option-presence-without-nil false
              assert= true $ .some? $ Some 1
              assert= true $ .none? None
              assert= 7 $ .unwrap-or None 7
              assert= 1 $ .unwrap-or (Some 1) 7
            :tags $ #{} :unit
        'infer-option-some-predicate $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn infer-option-some-predicate ()
            .some? $ Some 1
          :examples $ []
          :schema $ quote $ Fn (-> Bool)
          :tests $ [] $ %{} 'TestEntry (:name |predicate-contract)
            :code $ quote $ assert= true (infer-option-some-predicate)
            :tags $ #{} :unit
        'infer-raise-left $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn infer-raise-left (enabled)
            let
                value $ if enabled (raise |missing-left) (Some 2)
              value .unwrap
          :examples $ []
          :schema $ quote $ Fn Bool (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |retains-option-and-raise)
            :code $ quote $ do
              assert= 2 $ infer-raise-left false
              assert= true $ try (infer-raise-left true)
                fn (error) true
            :tags $ #{} :unit
        'infer-raise-right $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn infer-raise-right (enabled)
            let
                value $ if enabled (Some 1) (raise |missing-right)
              value .unwrap
          :examples $ []
          :schema $ quote $ Fn Bool (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |retains-option-and-raise)
            :code $ quote $ do
              assert= 1 $ infer-raise-right true
              assert= true $ try (infer-raise-right false)
                fn (error) true
            :tags $ #{} :unit
        'infer-result-err-fallback $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn infer-result-err-fallback ()
            result:unwrap-or (Result :err 3) 7
          :examples $ []
          :schema $ quote $ Fn (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |err-fallback-number)
            :code $ quote $ assert= 7 (infer-result-err-fallback)
            :tags $ #{} :unit
        'infer-result-err-predicate $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn infer-result-err-predicate ()
            result:err? $ Result :ok 1
          :examples $ []
          :schema $ quote $ Fn (-> Bool)
          :tests $ [] $ %{} 'TestEntry (:name |predicate-contract)
            :code $ quote $ assert= false (infer-result-err-predicate)
            :tags $ #{} :unit
        'infer-result-ok-concrete $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn infer-result-ok-concrete ()
            result:unwrap-or (Result :ok 9) 7
          :examples $ []
          :schema $ quote $ Fn (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |retains-concrete-success)
            :code $ quote $ assert= 9 (infer-result-ok-concrete)
            :tags $ #{} :unit
        'infer-result-ok-open $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn infer-result-ok-open (value)
            result:unwrap-or (Result :ok value) 7
          :examples $ []
          :schema $ quote $ Fn Dynamic (-> Dynamic)
          :tests $ [] $ %{} 'TestEntry (:name |preserves-success-payload)
            :code $ quote $ do
              assert= |hello $ infer-result-ok-open |hello
              assert= 4 $ infer-result-ok-open 4
            :tags $ #{} :unit
        'infer-result-ok-predicate $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn infer-result-ok-predicate ()
            result:ok? $ Result :ok 1
          :examples $ []
          :schema $ quote $ Fn (-> Bool)
          :tests $ [] $ %{} 'TestEntry (:name |predicate-contract)
            :code $ quote $ assert= true (infer-result-ok-predicate)
            :tags $ #{} :unit
        'inherited-rest-binders $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn inherited-rest-binders (head-value & others)
            hint-fn $ {}
              :args $ [] 'T
              :rest 'U
              :generics $ [] 'T 'U
            , others
          :examples $ []
          :schema $ quote $ Fn C (& D)
            -> $ List D
            :generics D C
          :tests $ []
            %{} 'TestEntry (:name |inherits-string-rest)
              :code $ quote $ assert= ([] |a |b) (inherited-rest-binders 17 |a |b)
              :tags $ #{} :function-contract :generic :lexical-binder :unit
            %{} 'TestEntry (:name |inherits-number-rest)
              :code $ quote $ assert= ([] 1 2) (inherited-rest-binders :ready 1 2)
              :tags $ #{} :function-contract :generic :lexical-binder :unit
            %{} 'TestEntry (:name |preserves-empty-rest)
              :code $ quote $ assert= ([]) (inherited-rest-binders 17)
              :tags $ #{} :function-contract :generic :lexical-binder :unit
        'kept-members $ %{} 'CodeEntry
          :doc "|An empty loop accumulator takes its element type from the members recur appends."
          :code $ quote $ defn kept-members (xs excluded)
            loop
                i 0
                acc $ []
              if
                >= i $ &list:count xs
                , acc $ let
                    x $ &list:nth xs i
                  recur (inc i)
                    if (&= x excluded) acc $ &list:append acc x
          :examples $ []
          :schema $ quote $ Fn (List T) T
            -> $ List T
            :generics T
          :tests $ [] $ %{} 'TestEntry (:name |keeps-element-binder-of-loop-accumulator)
            :code $ quote $ let
                kept $ assert-type
                  kept-members ([] 1 2 3) 2
                  List Number
              do
                assert= ([] 1 3) kept
                assert= ([])
                  kept-members ([] |a) |a
            :tags $ #{} :loop-empty-accumulator :unit
        'lexical-capture-callback $ %{} 'CodeEntry
          :doc "|Generates a callback capturing the caller's T without redeclaring it."
          :code $ quote $ defmacro lexical-capture-callback (captured)
            quasiquote $ fn ()
              hint-fn $ Fn $ -> T
              , ~captured
          :examples $ []
          :schema $ quote $ Macro Syntax
            -> $ Expr Dynamic
        'lexical-field-box $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn lexical-field-box (seed)
            let
                box $ empty-field-box seed
              , box
          :examples $ []
          :schema $ quote $ Fn S
            -> $ EmptyFieldBox Number S
            :generics S
        'lexical-generic-capture $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn lexical-generic-capture (value)
            let
                callback $ fn ()
                  hint-fn $ Fn $ -> T
                  , value
              callback
          :examples $ []
          :schema $ quote $ Fn T (-> T) (:generics T)
          :tests $ []
            %{} 'TestEntry (:name |preserves-outer-number)
              :code $ quote $ assert= 1 (lexical-generic-capture 1)
              :tags $ #{} :generic :lexical-binder :unit
            %{} 'TestEntry (:name |preserves-outer-string)
              :code $ quote $ assert= |outer (lexical-generic-capture |outer)
              :tags $ #{} :generic :lexical-binder :unit
            %{} 'TestEntry (:name |preserves-outer-list)
              :code $ quote $ assert= ([] |outer)
                lexical-generic-capture $ [] |outer
              :tags $ #{} :generic :lexical-binder :unit
        'lexical-generic-empty-collections $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn lexical-generic-empty-collections (value)
            let
                empty-list $ fn (item)
                  hint-fn $ Fn T
                    -> $ List T
                    :generics T
                  []
                empty-map $ fn (item)
                  hint-fn $ Fn T
                    -> $ Map Tag T
                    :generics T
                    :where $ T Eq
                  if (= item item) ({}) ({})
                empty-set $ fn (item)
                  hint-fn $ Fn T
                    -> $ Set T
                    :generics T
                  #{}
              assert= ({}) (empty-map value)
              assert= (#{}) (empty-set value)
              empty-list value
          :examples $ []
          :schema $ quote $ Fn T
            -> $ List T
            :generics T
            :where $ T Eq
          :tests $ []
            %{} 'TestEntry (:name |empty-collections-number)
              :code $ quote $ assert= ([]) (lexical-generic-empty-collections 1)
              :tags $ #{} :generic :lexical-binder :unit
            %{} 'TestEntry (:name |empty-collections-string)
              :code $ quote $ assert= ([]) (lexical-generic-empty-collections |outer)
              :tags $ #{} :generic :lexical-binder :unit
            %{} 'TestEntry (:name |empty-collections-list)
              :code $ quote $ assert= ([])
                lexical-generic-empty-collections $ [] |outer
              :tags $ #{} :generic :lexical-binder :unit
        'lexical-generic-grid $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn lexical-generic-grid (x y f)
            -> (range x)
              mapcat $ fn (xi)
                -> (range y)
                  map $ fn (yi) (f xi yi)
          :examples $ []
          :schema $ quote $ Fn Number Number
            Fn Number Number $ -> T
            -> $ List T
            :generics T
          :tests $ []
            %{} 'TestEntry (:name |preserves-number-order)
              :code $ quote $ assert= ([] 0 1 10 11)
                lexical-generic-grid 2 2 $ fn (x y)
                  + (* x 10) y
              :tags $ #{} :generic :lexical-binder :unit
            %{} 'TestEntry (:name |preserves-string-result)
              :code $ quote $ assert= ([] |0:0 |0:1 |1:0 |1:1)
                lexical-generic-grid 2 2 $ fn (x y) (str x |: y)
              :tags $ #{} :generic :lexical-binder :unit
            %{} 'TestEntry (:name |preserves-empty-dimensions)
              :code $ quote $ do
                assert= ([]) (lexical-generic-grid 0 2 +)
                assert= ([]) (lexical-generic-grid 2 0 +)
              :tags $ #{} :generic :lexical-binder :unit
        'lexical-generic-identity $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn lexical-generic-identity (value)
            let
                callback $ fn (other)
                  hint-fn $ Fn T (-> T) (:generics T)
                  , other
              &+ (callback 1) 1
          :examples $ []
          :schema $ quote $ Fn T (-> Number) (:generics T)
          :tests $ []
            %{} 'TestEntry (:name |independent-string-capture)
              :code $ quote $ assert= 2 (lexical-generic-identity |outer)
              :tags $ #{} :generic :lexical-binder :unit
            %{} 'TestEntry (:name |independent-list-capture)
              :code $ quote $ assert= 2
                lexical-generic-identity $ [] |outer
              :tags $ #{} :generic :lexical-binder :unit
        'lexical-generic-identity-renamed $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn lexical-generic-identity-renamed (value)
            let
                callback $ fn (other)
                  hint-fn $ Fn U (-> U) (:generics U)
                  , other
              &+ (callback 1) 1
          :examples $ []
          :schema $ quote $ Fn T (-> Number) (:generics T)
          :tests $ [] $ %{} 'TestEntry (:name |independent-renamed-binder)
            :code $ quote $ assert= 2 (lexical-generic-identity-renamed |outer)
            :tags $ #{} :generic :lexical-binder :unit
        'lexical-generic-open-identity $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn lexical-generic-open-identity (value)
            let
                callback $ fn (item)
                  hint-fn $ Fn T (-> T) (:generics T)
                  , item
              callback value
          :examples $ []
          :schema $ quote $ Fn Dynamic (-> Dynamic)
          :tests $ []
            %{} 'TestEntry (:name |generic-instantiation-preserves-open-number)
              :code $ quote $ assert= 1 (lexical-generic-open-identity 1)
              :tags $ #{} :generic :lexical-binder :unit
            %{} 'TestEntry (:name |generic-instantiation-preserves-open-string)
              :code $ quote $ assert= |outer (lexical-generic-open-identity |outer)
              :tags $ #{} :generic :lexical-binder :unit
            %{} 'TestEntry (:name |generic-instantiation-preserves-open-list)
              :code $ quote $ assert= ([] |outer)
                lexical-generic-open-identity $ [] |outer
              :tags $ #{} :generic :lexical-binder :unit
        'lexical-generic-shadow-capture $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn lexical-generic-shadow-capture (outer)
            hint-fn $ Fn T $ -> T
            let
                inner $ fn (value)
                  hint-fn $ Fn T (-> T) (:generics T)
                  let
                      capture $ fn ()
                        hint-fn $ Fn $ -> T
                        , value
                    capture
                outer-capture $ fn ()
                  hint-fn $ Fn $ -> T
                  , outer
              assert= 1 $ inner 1
              outer-capture
          :examples $ []
          :schema $ quote $ Fn T (-> T) (:generics T)
          :tests $ []
            %{} 'TestEntry (:name |nearest-binder-and-restored-outer-string)
              :code $ quote $ assert= |outer (lexical-generic-shadow-capture |outer)
              :tags $ #{} :generic :lexical-binder :unit
            %{} 'TestEntry (:name |nearest-binder-and-restored-outer-list)
              :code $ quote $ assert= ([] |outer)
                lexical-generic-shadow-capture $ [] |outer
              :tags $ #{} :generic :lexical-binder :unit
        'lexical-identity-callback $ %{} 'CodeEntry
          :doc "|Generates a callback that owns its quantifier and returns its own argument."
          :code $ quote $ defmacro lexical-identity-callback ()
            quasiquote $ fn (other)
              hint-fn $ Fn T (-> T) (:generics T)
              , other
          :examples $ []
          :schema $ quote $ Macro
            -> $ Expr Dynamic
        'lexical-macro-capture $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn lexical-macro-capture (value)
            let
                capture $ lexical-capture-callback value
              capture
          :examples $ []
          :schema $ quote $ Fn T (-> T) (:generics T)
          :tests $ []
            %{} 'TestEntry (:name |preserves-outer-number)
              :code $ quote $ assert= 1 (lexical-macro-capture 1)
              :tags $ #{} :generic :lexical-binder :unit
            %{} 'TestEntry (:name |preserves-outer-string)
              :code $ quote $ assert= |outer (lexical-macro-capture |outer)
              :tags $ #{} :generic :lexical-binder :unit
        'lexical-macro-identity $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn lexical-macro-identity (value)
            let
                local-id $ lexical-identity-callback
              &+ (local-id 1)
                count $ local-id $ [] value
          :examples $ []
          :schema $ quote $ Fn T (-> Number) (:generics T)
          :tests $ [] $ %{} 'TestEntry (:name |instantiates-generated-binder-per-call)
            :code $ quote $ assert= 2 (lexical-macro-identity |outer)
            :tags $ #{} :generic :lexical-binder :unit
        'literal-equality-number $ %{} 'CodeEntry
          :doc "|Native `&=` against a Number literal narrows the open value to Number."
          :code $ quote $ defn literal-equality-number (x)
            if (&= x 1) (&+ x 1) 0
          :examples $ []
          :schema $ quote $ Fn Dynamic (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |narrows-number-native-equality)
            :code $ quote $ do
              assert= 2 $ literal-equality-number 1
              assert= 0 $ literal-equality-number |1
            :tags $ #{} :literal-equality :unit
        'literal-equality-string $ %{} 'CodeEntry
          :doc "|Equality narrows in either operand order; the String branch uses string operations."
          :code $ quote $ defn literal-equality-string (x)
            if (&= |a x) (&str:concat x |!) |none
          :examples $ []
          :schema $ quote $ Fn Dynamic (-> String)
          :tests $ [] $ %{} 'TestEntry (:name |narrows-string-equality-either-order)
            :code $ quote $ do
              assert= |a! $ literal-equality-string |a
              assert= |none $ literal-equality-string :a
            :tags $ #{} :literal-equality :unit
        'literal-equality-tag $ %{} 'CodeEntry
          :doc "|Equality with a Tag literal narrows the open value to Tag in the true branch."
          :code $ quote $ defn literal-equality-tag (x)
            if (&= x :a) x :b
          :examples $ []
          :schema $ quote $ Fn Dynamic (-> Tag)
          :tests $ [] $ %{} 'TestEntry (:name |narrows-tag-equality)
            :code $ quote $ do
              assert= :a $ literal-equality-tag :a
              assert= :b $ literal-equality-tag |a
              assert= :b $ literal-equality-tag 1
            :tags $ #{} :literal-equality :unit
        'lookup-named-entry $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn lookup-named-entry (entries key) (get entries key)
          :examples $ []
          :schema $ quote $ Fn NamedEntries Tag
            -> $ Option String
          :tests $ [] $ %{} 'TestEntry (:name |map-alias-keeps-optional-payload)
            :code $ quote $ let
                entries $ {} $ :name |demo
              assert= (Some |demo) (lookup-named-entry entries :name)
              assert= None $ lookup-named-entry entries :missing
            :tags $ #{} :unit
        'lookup-named-labels $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn lookup-named-labels (labels)
            [] (first labels) (last labels) (nth labels 1) (get labels 0)
          :examples $ []
          :schema $ quote $ Fn NamedLabels
            -> $ List $ Option String
          :tests $ [] $ %{} 'TestEntry (:name |list-alias-keeps-optional-access)
            :code $ quote $ do
              assert=
                [] (Some |a) (Some |b) (Some |b) (Some |a)
                lookup-named-labels $ [] |a |b
              assert= ([] None None None None)
                lookup-named-labels $ []
            :tags $ #{} :unit
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () (println "|Testing type inference...") (test-list-inference) (test-legacy-optional-inference) (test-count-inference) (test-fn-inference) (test-map-inference) (test-filter-map-kv-inference) (test-set-inference) (test-ref-inference) (test-struct-inference) (test-type-ref-combos) (test-generics-identity) (infer-raise-right true) (infer-raise-left false)
            assert= 2 $ recur-types-safe
              Person :name |Ada :age 3 :address $ Address :city |X
              , 0
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
        'make-dynamic-value $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-dynamic-value () 1
          :examples $ []
          :schema $ quote $ Fn (-> Dynamic)
        'map-through-callback $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn map-through-callback (xs f)
            map xs $ fn (value) (f value)
          :examples $ []
          :schema $ quote $ Fn (List T)
            Fn T $ -> U
            -> $ List U
            :generics T U
          :tests $ []
            %{} 'TestEntry (:name |changes-element-type-without-losing-input)
              :code $ quote $ let
                  values $ [] 1 2 3
                assert= ([] |1 |2 |3)
                  map-through-callback values $ fn (value) (.to-string value)
                assert= ([] 1 2 3) values
              :tags $ #{} :contextual-map-output :unit
            %{} 'TestEntry (:name |retains-number-output-and-empty-list)
              :code $ quote $ do
                assert= ([] 11 12)
                  map-through-callback ([] 1 2)
                    fn (value) (+ value 10)
                assert= ([])
                  map-through-callback ([])
                    fn (_value) |unused
              :tags $ #{} :contextual-map-output :unit
            %{} 'TestEntry (:name |transports-explicit-open-results)
              :code $ quote $ let
                  open-number $ fn (value)
                    hint-fn $ Fn Number $ -> Dynamic
                    , value
                  result $ map-through-callback ([] 1 2) open-number
                  method-result $ map-through-method ([] 1 2) open-number
                assert= 2 $ .len result
                assert= 2 $ .len method-result
              :tags $ #{} :contextual-map-output :unit
        'map-through-method $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn map-through-method (xs f)
            .map xs $ fn (value) (f value)
          :examples $ []
          :schema $ quote $ Fn (List T)
            Fn T $ -> MapOutput
            -> $ List MapOutput
            :generics T MapOutput
          :tests $ []
            %{} 'TestEntry (:name |changes-element-type-without-losing-input)
              :code $ quote $ let
                  values $ [] 1 2 3
                assert= ([] |1 |2 |3)
                  map-through-method values $ fn (value) (.to-string value)
                assert= ([] 1 2 3) values
              :tags $ #{} :contextual-map-output :unit
            %{} 'TestEntry (:name |retains-number-output-and-empty-list)
              :code $ quote $ do
                assert= ([] 11 12)
                  map-through-method ([] 1 2)
                    fn (value) (+ value 10)
                assert= ([])
                  map-through-method ([])
                    fn (_value) |unused
              :tags $ #{} :contextual-map-output :unit
        'number-field-box $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn number-field-box (seed) (empty-field-box seed)
          :examples $ []
          :schema $ quote $ Fn String
            -> $ EmptyFieldBox Number String
        'option-recur-sum $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn option-recur-sum (n acc)
            if (&<= n 0) (acc.unwrap-or 0)
              recur (dec n)
                Some $ &+ (acc.unwrap-or 0) n
          :examples $ []
          :schema $ quote $ Fn Number (Option Number) (-> Number)
          :tests $ []
            %{} 'TestEntry (:name |omitted-option-preserves-recursion)
              :code $ quote $ do
                assert= 15 $ option-recur-sum 5
                assert= 25 $ option-recur-sum 5 $ Some 10
                assert= 0 $ option-recur-sum 0
                , &unit
              :tags $ #{} :option-call-arity :unit
            %{} 'TestEntry (:name |immediate-option-completion)
              :code $ quote $ do
                assert= 7 $
                  fn (end)
                    hint-fn $ Fn (Option Number) (-> Number)
                    end.unwrap-or 7
                assert= 11 $
                  fn (end)
                    hint-fn $ Fn (Option Number) (-> Number)
                    end.unwrap-or 7
                  Some 11
                assert= 7 $
                  fn (end)
                    hint-fn $ Fn (Option Number) (-> Number)
                    end.unwrap-or 7
                  , None
                assert= 6 $
                  fn (n acc)
                    hint-fn $ Fn Number (Option Number) (-> Number)
                    if (&<= n 0) (acc.unwrap-or 0)
                      recur (dec n)
                        Some $ &+ (acc.unwrap-or 0) n
                  , 3
                assert= 16 $
                  fn (n acc)
                    hint-fn $ Fn Number (Option Number) (-> Number)
                    if (&<= n 0) (acc.unwrap-or 0)
                      recur (dec n)
                        Some $ &+ (acc.unwrap-or 0) n
                  , 3 $ Some 10
                , &unit
              :tags $ #{} :option-call-arity :unit
        'option-recursive-count $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn option-recursive-count (n acc)
            if (&<= n 0) (acc.unwrap-or 7)
              &+ 1 $ option-recursive-count $ dec n
          :examples $ []
          :schema $ quote $ Fn Number (Option Number) (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |omitted-option-preserves-recursion)
            :code $ quote $ do
              assert= 9 $ option-recursive-count 2
              assert= 99 $ option-recursive-count 0 $ Some 99
              assert= 9 $ option-recursive-count 2 $ Some 99
              , &unit
            :tags $ #{} :option-call-arity :unit
        'read-state-metadata $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn read-state-metadata (states)
            get-in states $ [] :data
          :examples $ []
          :schema $ quote $ Fn (Map K V)
            -> $ Result V PathError
            :generics K V
          :tests $ []
            %{} 'TestEntry (:name |present-payloads-preserve-values)
              :code $ quote $ do
                assert= (Result :ok false)
                  read-state-metadata $ {} $ :data false
                assert= (Result :ok 0)
                  read-state-metadata $ {} $ :data 0
                assert= (Result :ok |)
                  read-state-metadata $ {} $ :data |
                assert=
                  Result :ok $ [] :root |board 7
                  read-state-metadata $ {} $ :data ([] :root |board 7)
                , &unit
              :tags $ #{} :generic-metadata-path :unit
            %{} 'TestEntry (:name |unrelated-keys-are-absent)
              :code $ quote $ do
                assert=
                  Result :err $ PathError :missing
                  read-state-metadata $ {} $ 1 |value
                assert=
                  Result :err $ PathError :missing
                  read-state-metadata $ {} $ |data |value
                assert=
                  Result :err $ PathError :missing
                  read-state-metadata $ {}
                , &unit
              :tags $ #{} :generic-metadata-path :unit
            %{} 'TestEntry (:name |nil-path-payload-stays-absent)
              :code $ quote $ let
                  run! $ fn ()
                    hint-fn $ Fn (-> Unit) (:open :host)
                    assert=
                      Result :err $ PathError :missing
                      read-state-metadata $ {} $ :data nil
                    , &unit
                run!
              :tags $ #{} :generic-metadata-path :unit
            %{} 'TestEntry (:name |generic-payload-remains-precise)
              :code $ quote $ let
                  value $ read-state-metadata $ {} (:data 7)
                assert-type value $ Result Number PathError
                assert= (Result :ok 7) value
              :tags $ #{} :generic-metadata-path :unit
            %{} 'TestEntry (:name |concrete-mismatching-path-is-absent)
              :code $ quote $ assert=
                Result :err $ PathError :missing
                get-in
                  {} $ 1 |value
                  [] :data
              :tags $ #{} :generic-metadata-path :unit
            %{} 'TestEntry (:name |path-inputs-evaluate-once)
              :code $ quote $ let
                  calls $ ref 0
                  base $ fn () (swap! calls inc)
                    {} $ :data 7
                  key $ fn () (swap! calls inc) :data
                assert= (Result :ok 7)
                  get-in (base)
                    [] $ key
                assert= 2 @calls
              :tags $ #{} :generic-metadata-path :unit
        'read-tag-number-map $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn read-tag-number-map (m) (count m)
          :examples $ []
          :schema $ quote $ Fn (Map Tag V) (-> Number) (:generics V)
        'recur-types-safe $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn recur-types-safe (person index)
            if (>= index 2) index $ recur person $ inc index
          :examples $ []
          :schema $ quote $ Fn Person Number (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |keeps-typed-recur-parameters)
            :code $ quote $ assert= 2
              recur-types-safe
                Person :name |Ada :age 3 :address $ Address :city |X
                , 0
            :tags $ #{} :type-inference :unit
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'renamed-captured-option-payload $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn renamed-captured-option-payload (value)
            hint-fn $ {}
              :args $ [] 'T
              :generics $ [] 'T
            let
                wrap-value $ fn (other)
                  hint-fn $ Fn T $ -> (Option T)
                  Some other
              wrap-value value
          :examples $ []
          :schema $ quote $ Fn C
            -> $ Option C
            :generics C
          :tests $ []
            %{} 'TestEntry (:name |preserves-number)
              :code $ quote $ assert= (Some 17) (renamed-captured-option-payload 17)
              :tags $ #{} :function-contract :generic :lexical-binder :unit
            %{} 'TestEntry (:name |preserves-string)
              :code $ quote $ assert= (Some |Ada) (renamed-captured-option-payload |Ada)
              :tags $ #{} :function-contract :generic :lexical-binder :unit
            %{} 'TestEntry (:name |preserves-list-payload)
              :code $ quote $ assert=
                Some $ [] 1 2
                renamed-captured-option-payload $ [] 1 2
              :tags $ #{} :function-contract :generic :lexical-binder :unit
            %{} 'TestEntry (:name |preserves-nested-absence)
              :code $ quote $ assert= (Some None) (renamed-captured-option-payload None)
              :tags $ #{} :function-contract :generic :lexical-binder :unit
        'renamed-inherited-count $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn renamed-inherited-count (value)
            hint-fn $ {}
              :args $ [] 'T
              :generics $ [] 'T
            .count value
          :examples $ []
          :schema $ quote $ Fn C (-> Number) (:generics C)
            :where $ C Countable
          :tests $ []
            %{} 'TestEntry (:name |inherits-string-capability)
              :code $ quote $ assert= 5 (renamed-inherited-count "|中文abc")
              :tags $ #{} :function-contract :generic :lexical-binder :unit
            %{} 'TestEntry (:name |inherits-list-capability)
              :code $ quote $ assert= 2
                renamed-inherited-count $ [] 1 2
              :tags $ #{} :function-contract :generic :lexical-binder :unit
            %{} 'TestEntry (:name |preserves-empty-list)
              :code $ quote $ assert= 0
                renamed-inherited-count $ []
              :tags $ #{} :function-contract :generic :lexical-binder :unit
        'renamed-inherited-empty $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn renamed-inherited-empty (value)
            hint-fn $ {}
              :args $ [] 'T
              :generics $ [] 'T
            .empty value
          :examples $ []
          :schema $ quote $ Fn C (-> C) (:generics C)
            :where $ C Emptyable
          :tests $ []
            %{} 'TestEntry (:name |preserves-number-identity)
              :code $ quote $ assert= 0 (renamed-inherited-empty 17)
              :tags $ #{} :function-contract :generic :lexical-binder :unit
            %{} 'TestEntry (:name |preserves-list-member-identity)
              :code $ quote $ assert= ([])
                renamed-inherited-empty $ [] 1 2
              :tags $ #{} :function-contract :generic :lexical-binder :unit
            %{} 'TestEntry (:name |preserves-map-key-value-identity)
              :code $ quote $ assert= (&{})
                renamed-inherited-empty $ &{} :name |Ada
              :tags $ #{} :function-contract :generic :lexical-binder :unit
            %{} 'TestEntry (:name |preserves-custom-empty-receiver)
              :code $ quote $ let
                  value $ EmptyMarker
                assert= value $ renamed-inherited-empty value
                assert= value $ .empty value
              :tags $ #{} :function-contract :generic :lexical-binder :unit
        'renamed-option-payload $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn renamed-option-payload (value)
            hint-fn $ {}
              :args $ [] 'T
              :generics $ [] 'T
            Some value
          :examples $ []
          :schema $ quote $ Fn C
            -> $ Option C
            :generics C
          :tests $ []
            %{} 'TestEntry (:name |preserves-number)
              :code $ quote $ assert= (Some 17) (renamed-option-payload 17)
              :tags $ #{} :function-contract :generic :lexical-binder :unit
            %{} 'TestEntry (:name |preserves-string)
              :code $ quote $ assert= (Some |Ada) (renamed-option-payload |Ada)
              :tags $ #{} :function-contract :generic :lexical-binder :unit
            %{} 'TestEntry (:name |preserves-list-payload)
              :code $ quote $ assert=
                Some $ [] 1 2
                renamed-option-payload $ [] 1 2
              :tags $ #{} :function-contract :generic :lexical-binder :unit
            %{} 'TestEntry (:name |preserves-nested-absence)
              :code $ quote $ assert= (Some None) (renamed-option-payload None)
              :tags $ #{} :function-contract :generic :lexical-binder :unit
        'run-frame $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn run-frame (build) (build)
          :examples $ []
          :schema $ quote $ Fn
            Fn $ -> Value
            -> Value
            :generics Value
          :tests $ []
            %{} 'TestEntry (:name |named-zero-arg-callback-preserves-generic-map)
              :code $ quote $ let
                  build $ fn ()
                    hint-fn $ Fn $ -> (Map Tag Number)
                    {} $ :a 7
                  result $ run-frame build
                assert-type result $ Map Tag Number
                assert= 1 $ read-tag-number-map result
                assert= (Some 7) (get result :a)
              :tags $ #{} :unit
            %{} 'TestEntry (:name |inline-unhinted-callback-preserves-generic-map)
              :code $ quote $ let
                  result $ run-frame $ fn ()
                    {} $ :a 42
                assert-type result $ Map Tag Number
                assert= 1 $ read-tag-number-map result
                assert= (Some 42) (get result :a)
              :tags $ #{} :unit
            %{} 'TestEntry (:name |nested-run-frame-preserves-generic-map)
              :code $ quote $ let
                  build $ fn ()
                    hint-fn $ Fn $ -> (Map Tag Number)
                    {} $ :a 9
                  nested $ frame-or-option
                    fn () $ run-frame build
                    , None
                assert-type nested $ Map Tag Number
                assert= 1 $ read-tag-number-map nested
                assert= (Some 9) (get nested :a)
              :tags $ #{} :unit
            %{} 'TestEntry
              :name |ordinary-option-none-falls-back-to-callback-return
              :code $ quote $ let
                  result $ frame-or-option
                    fn () $ {} $ :a 11
                    , None
                assert-type result $ Map Tag Number
                assert= 1 $ read-tag-number-map result
                assert= (Some 11) (get result :a)
              :tags $ #{} :unit
            %{} 'TestEntry
              :name |caller-generic-binder-survives-zero-arg-callback
              :code $ quote $ let
                  wrapped $ wrap-via-frame 13
                assert-type wrapped $ Map Tag Number
                assert= 1 $ read-tag-number-map wrapped
                assert= (Some 13) (get wrapped :a)
              :tags $ #{} :unit
            %{} 'TestEntry (:name |exact-repro-local-closures-preserve-generic-map)
              :code $ quote $ let
                  frame $ fn (build)
                    hint-fn $ Fn
                      Fn $ -> Value
                      -> Value
                      :generics Value
                    build
                  build $ fn ()
                    hint-fn $ Fn $ -> (Map Tag Number)
                    {} $ :a 1
                  use-map $ fn (x)
                    hint-fn $ Fn (Map Tag V) (-> Number) (:generics V)
                    count x
                assert= 1 $ use-map $ frame build
              :tags $ #{} :unit
        'same-named-inherited-count $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn same-named-inherited-count (value)
            hint-fn $ {}
              :args $ [] 'T
              :generics $ [] 'T
            .count value
          :examples $ []
          :schema $ quote $ Fn T (-> Number) (:generics T)
            :where $ T Countable
          :tests $ []
            %{} 'TestEntry (:name |inherits-string-capability)
              :code $ quote $ assert= 5 (same-named-inherited-count "|中文abc")
              :tags $ #{} :function-contract :generic :lexical-binder :unit
            %{} 'TestEntry (:name |inherits-list-capability)
              :code $ quote $ assert= 2
                same-named-inherited-count $ [] 1 2
              :tags $ #{} :function-contract :generic :lexical-binder :unit
            %{} 'TestEntry (:name |preserves-empty-list)
              :code $ quote $ assert= 0
                same-named-inherited-count $ []
              :tags $ #{} :function-contract :generic :lexical-binder :unit
        'same-nominal-absence-fields $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn same-nominal-absence-fields (fields)
            let
                expected-number None
                expected-text None
                expected-result $ Result :ok 1
              assert-type expected-number $ Option Number
              assert-type expected-text $ Option String
              assert-type expected-result $ Result Number String
              and
                = expected-number $ :number fields
                = expected-text $ :text fields
                = expected-result $ :result fields
          :examples $ []
          :schema $ quote $ Fn NominalAbsenceFields (-> Bool)
          :tests $ []
            %{} 'TestEntry (:name |same-typed-nominal-fields)
              :code $ quote $ assert= true
                same-nominal-absence-fields $ NominalAbsenceFields :number None :text None :result $ Result :ok 1
              :tags $ #{} :unit
            %{} 'TestEntry (:name |number-payload-is-different)
              :code $ quote $ assert= false
                same-nominal-absence-fields $ NominalAbsenceFields :number (Some 2) :text None :result $ Result :ok 1
              :tags $ #{} :unit
            %{} 'TestEntry (:name |text-payload-is-different)
              :code $ quote $ assert= false
                same-nominal-absence-fields $ NominalAbsenceFields :number None :text (Some |x) :result $ Result :ok 1
              :tags $ #{} :unit
            %{} 'TestEntry (:name |result-payload-is-different)
              :code $ quote $ assert= false
                same-nominal-absence-fields $ NominalAbsenceFields :number None :text None :result $ Result :ok 2
              :tags $ #{} :unit
            %{} 'TestEntry (:name |result-error-is-different)
              :code $ quote $ assert= false
                same-nominal-absence-fields $ NominalAbsenceFields :number None :text None :result $ Result :err |error
              :tags $ #{} :unit
        'same-type-second $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn same-type-second (left right) right
          :examples $ []
          :schema $ quote $ Fn T T (-> T) (:generics T)
          :tests $ []
            %{} 'TestEntry (:name |empty-option-before-payload)
              :code $ quote $ assert= |x
                .unwrap $ same-type-second None $ Some |x
              :tags $ #{} :bottom :generic :unit
            %{} 'TestEntry (:name |empty-option-after-payload)
              :code $ quote $ assert= true
                .none? $ same-type-second (Some |x) None
              :tags $ #{} :bottom :generic :unit
            %{} 'TestEntry (:name |empty-list-before-elements)
              :code $ quote $ let
                  selected $ same-type-second ([]) ([] 1)
                assert-type selected $ List Number
                assert= ([] 1) selected
              :tags $ #{} :bottom :generic :unit
            %{} 'TestEntry (:name |local-empty-option-before-payload)
              :code $ quote $ let
                  choose $ fn (left right)
                    hint-fn $ Fn T T (-> T) (:generics T)
                    , right
                assert= |x $ .unwrap $ choose None (Some |x)
              :tags $ #{} :bottom :generic :unit
            %{} 'TestEntry (:name |variadic-equality-bottom-refinement)
              :code $ quote $ do
                assert= false $ = None $ Some 1
                assert= false $ = (Some 1) None
                assert= false $ = None None $ Some 1
                assert= false $ = ([]) ([] 1)
              :tags $ #{} :bottom :generic :unit
            %{} 'TestEntry (:name |local-variadic-bottom-refinement)
              :code $ quote $ let
                  check $ fn (left & right)
                    hint-fn $ Fn T & T (-> Unit) (:generics T)
                    , &unit
                assert= &unit $ check None (Some |x) None
              :tags $ #{} :bottom :generic :unit
            %{} 'TestEntry (:name |nil-remains-a-concrete-generic)
              :code $ quote $ let
                  run! $ fn ()
                    hint-fn $ Fn (-> Unit) (:open :host)
                    assert= nil (same-type-second nil nil)
                    , &unit
                run!
              :tags $ #{} :generic :unit
            %{} 'TestEntry (:name |variadic-nil-remains-homogeneous)
              :code $ quote $ let
                  run! $ fn ()
                    hint-fn $ Fn (-> Unit) (:open :host)
                    let
                        check $ fn (left & right)
                          hint-fn $ Fn T & T (-> Unit) (:generics T)
                          , &unit
                      assert= true $ = nil nil nil
                      assert= &unit $ check nil nil nil
                    , &unit
                run!
              :tags $ #{} :generic :unit
        'slice-with-contract $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn slice-with-contract (value start end) (slice value start end)
          :examples $ []
          :schema $ quote $ Fn C Number (Option Number) (-> C) (:generics C)
            :where $ C Sliceable
          :tests $ []
            %{} 'TestEntry (:name |custom-omitted-end)
              :code $ quote $ let
                  source $ SliceReceiverWithMethods :n 7 :end $ Some 9
                  result $ slice-with-contract source 2
                assert= 9 $ :n result
                assert= None $ :end result
              :tags $ #{} :sliceable-option :unit
            %{} 'TestEntry (:name |custom-specified-end)
              :code $ quote $ let
                  source $ SliceReceiverWithMethods :n 7 :end None
                  result $ slice-with-contract source 2 $ Some 5
                assert= 9 $ :n result
                assert= (Some 5) (:end result)
              :tags $ #{} :sliceable-option :unit
            %{} 'TestEntry (:name |custom-method-and-trait)
              :code $ quote $ let
                  source $ SliceReceiverWithMethods :n 7 :end $ Some 9
                  method-result $ .slice source 2
                  trait-result $ &trait-call Sliceable :slice source 2 $ Some 5
                  trait-omitted $ &trait-call Sliceable :slice source 2
                assert= 9 $ :n method-result
                assert= None $ :end method-result
                assert= (Some 5) (:end trait-result)
                assert= None $ :end trait-omitted
              :tags $ #{} :sliceable-option :unit
            %{} 'TestEntry (:name |custom-function-reference)
              :code $ quote $ let
                  source $ SliceReceiverWithMethods :n 7 :end $ Some 9
                  forward slice-with-contract
                  result $ forward source 2
                assert= 9 $ :n result
                assert= None $ :end result
              :tags $ #{} :sliceable-option :unit
        'sort-numbers-descending $ %{} 'CodeEntry
          :doc "|Sort list of numbers using anonymous comparator with inferred parameters"
          :code $ quote $ defn sort-numbers-descending (xs)
            sort xs $ fn (a b) (&- b a)
          :examples $ []
          :schema $ quote $ Fn (List Number)
            -> $ List Number
          :tests $ [] $ %{} 'TestEntry (:name |sort-comparator-infers-item-parameter-types)
            :code $ quote $ do
              assert= ([] 3 2 1)
                sort-numbers-descending $ [] 1 3 2
            :tags $ #{} :core :types :unit
        'spread-first-rest $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn spread-first-rest (items) (first-rest-value |prefix & items)
          :examples $ []
          :schema $ quote $ Fn (List String)
            -> $ Option String
        'test-count-inference $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn test-count-inference ()
            assert-type
              count $ [] 1 2 3
              , Number
            assert-type (count |abc) Number
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-filter-map-kv-inference $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn test-filter-map-kv-inference ()
            let
                output $ filter-map-kv
                  {} (|a 1) (|b 2) (|c 3)
                  fn (k v)
                    if (> v 1)
                      MapEntryDecision :keep (str k |!) (* v 10)
                      MapEntryDecision :drop
              assert-type output $ Map String Number
              &inspect-type output
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
          :tests $ [] $ %{} 'TestEntry (:name |pipeline-filter-map-kv-into-map-and-foldl)
            :code $ quote $ do
              let
                  mapped $ ->
                    {} (:a 1) (:b 2) (:c 3)
                    filter-map-kv $ fn (k v)
                      if (> v 1)
                        MapEntryDecision :keep k $ * v 10
                        MapEntryDecision :drop
                    map $ fn (pair)
                      [] (nth pair 0)
                        str $ nth pair 1
                  joined $ foldl mapped | $ fn (acc pair)
                    str acc $ nth pair 1
                assert-type mapped $ Map Tag String
                assert-type joined String
                assert= 2 $ count mapped
            :tags $ #{} :types :unit
        'test-fn-inference $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn test-fn-inference ()
            let
                f $ fn (x)
                  hint-fn $ Fn Number $ -> Number
                  + x 1
              assert-type (f 1) Number
              assert-type
                apply f $ [] 1
                , Number
              &inspect-type f
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
          :tests $ []
            %{} 'TestEntry (:name |type-predicates-evaluate-once-in-order)
              :code $ quote $ let
                  run! $ fn ()
                    hint-fn $ Fn (-> Unit) (:open :reflect)
                    let
                        produce-number $ fn ()
                          hint-fn $ Fn $ -> Number
                          println |predicate-number
                          , 7
                        produce-list $ fn ()
                          hint-fn $ Fn $ -> (List Number)
                          println |predicate-list
                          [] 1 2
                        produce-bool $ fn ()
                          hint-fn $ Fn $ -> Bool
                          println |predicate-bool
                          , false
                        produce-bound-bool $ fn ()
                          hint-fn $ Fn $ -> Bool
                          println |predicate-bound
                          , false
                        local-callback $ fn (value)
                          hint-fn $ Fn Number $ -> Number
                          &+ value 1
                      assert= true $ bool? $ bool?
                        number? $ produce-number
                      assert= true $ list? $ produce-list
                      assert= true $ bool? $ produce-bool
                      assert= false $ number? |not-a-number
                      let
                          value $ produce-bound-bool
                        assert= true $ bool? value
                      assert= true $ fn? local-callback
                    , &unit
                run!
              :tags $ #{} :predicate-evaluation :unit
            %{} 'TestEntry (:name |type-predicates-propagate-argument-errors)
              :code $ quote $ let
                  run! $ fn ()
                    hint-fn $ Fn (-> Unit) (:open :reflect)
                    let
                        fail-bool $ fn ()
                          hint-fn $ Fn $ -> Bool
                          raise |predicate-must-run
                      assert= false $ try
                        bool? $ fail-bool
                        fn (message) (assert= |predicate-must-run message) false
                      assert= false $ try
                        bool? $ bool? $ fail-bool
                        fn (message) (assert= |predicate-must-run message) false
                      let
                          open-bool $ fn ()
                            hint-fn $ Fn $ -> Dynamic
                            , false
                        assert= true $ bool? $ open-bool
                        assert= false $ number? $ open-bool
                      let
                          predicate bool?
                        assert= true $ predicate false
                    , &unit
                run!
              :tags $ #{} :predicate-errors :unit
            %{} 'TestEntry (:name |known-callback-arity-ranges)
              :code $ quote $ let
                  one $ fn (x)
                    hint-fn $ Fn Number $ -> Number
                    + x 1
                  zero $ fn ()
                    hint-fn $ Fn $ -> Number
                    , 8
                  optional $ fn (x delta)
                    hint-fn $ Fn Number (Option Number) (-> Number)
                    + x $ match delta
                      (:some n) n
                      (:none) 0
                  rest-values $ fn (x & values)
                    hint-fn $ Fn Number & Number $ -> Number
                    foldl values x $ fn (acc n) (&+ acc n)
                  invoke-one $ fn (callback)
                    hint-fn $ Fn
                      Fn Number $ -> Number
                      -> Number
                    let
                        alias callback
                        captured $ fn ()
                          hint-fn $ Fn $ -> Number
                          alias 7
                      captured
                  invoke-zero $ fn (callback)
                    hint-fn $ Fn
                      Fn $ -> Number
                      -> Number
                    callback
                  invoke-optional $ fn (callback)
                    hint-fn $ Fn
                      Fn Number (Option Number) (-> Number)
                      -> Unit
                    assert= 7 $ callback 7
                    assert= 9 $ callback 7 $ Some 2
                    assert= 7 $ callback & $ [] 7
                    , &unit
                  invoke-rest $ fn (callback values)
                    hint-fn $ Fn
                      Fn Number & Number $ -> Number
                      List Number
                      -> Unit
                    assert= 7 $ callback 7
                    assert= 24 $ callback 7 8 9
                    assert= 24 $ callback 7 & values
                    , &unit
                assert= 8 $ invoke-one one
                assert= 8 $ invoke-zero zero
                invoke-optional optional
                invoke-rest rest-values $ [] 8 9
              :tags $ #{} :callback-arity :unit
            %{} 'TestEntry (:name |known-callback-evaluation-and-open-transport)
              :code $ quote $ let
                  run! $ fn ()
                    hint-fn $ Fn (-> Unit) (:open :reflect)
                    let
                        trace $ ref |
                        record $ fn (label value)
                          hint-fn $ Fn String Number $ -> Number
                          reset! trace $ str (deref trace) label
                          , value
                        add $ fn (left right)
                          hint-fn $ Fn Number Number $ -> Number
                          record |c $ + left right
                        produce $ fn ()
                          hint-fn $ Fn $ ->
                            Fn Number Number $ -> Number
                          reset! trace $ str (deref trace) |h
                          , add
                        keep-open $ fn (callback)
                          hint-fn $ Fn AnyFn $ -> AnyFn
                          , callback
                      assert= 15 $
                        produce
                        record |a 7
                        record |b 8
                      assert= |habc $ deref trace
                      reset! trace |
                      assert= 9 $ try
                          produce
                          raise |stop
                          record |b 8
                        fn (message) (assert= |stop message) 9
                      assert= |h $ deref trace
                      assert= true $ fn? $ keep-open add
                    , &unit
                run!
              :tags $ #{} :callback-arity :unit
        'test-generics-identity $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn test-generics-identity ()
            let
                n $ identity 42
                s $ identity |hello
                applied-number $ apply identity $ [] 42
                applied-string $ apply identity $ [] |hello
              assert-type n Number
              assert-type s String
              assert-type applied-number Number
              assert-type applied-string String
              &inspect-type n
              &inspect-type s
              match (parse-float |41)
                (:ok value)
                  assert= 42 $ + value 1
                (:err error) (raise error)
              match (parse-float |bad)
                (:ok _) (raise |Expected-parse-error)
                (:err error)
                  assert= true $ starts-with? error |b
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
          :tests $ [] $ %{} 'TestEntry (:name |literal-apply-local-and-alias)
            :code $ quote $ let
                steps $ ref 0
                invoke apply
                add-lengths $ fn (label values)
                  hint-fn $ Fn String (List Number) (-> Number) (:features :state)
                  assert= 2 $ deref steps
                  &+ (.len label) (count values)
                result $ invoke add-lengths $ []
                  do
                    assert= 0 $ deref steps
                    reset! steps 1
                    , |text
                  do
                    assert= 1 $ deref steps
                    reset! steps 2
                    [] 10 20 30
              assert= 7 result
              assert= 2 $ deref steps
            :tags $ #{} :checked-apply :unit
        'test-legacy-optional-inference $ %{} 'CodeEntry
          :doc "|Pins assert-type and inferred types for Option and absence-returning core lookups."
          :code $ quote $ defn test-legacy-optional-inference ()
            let
                opt-some $ Some 10
                opt-none None
              assert-type opt-some $ Option Number
              assert-type opt-none $ Option Number
              &inspect-type opt-some
              &inspect-type opt-none
            let
                xs $ [] 1 2
                empty-xs $ empty xs
              assert-type empty-xs $ List Number
              &inspect-type empty-xs
            let
                tail $ rest |abc
              assert-type tail String
              &inspect-type tail
            let
                first-char $ &str:first |abc
                missing-first $ &str:first |
              assert-type first-char $ Option String
              assert-type missing-first $ Option String
              &inspect-type first-char
              &inspect-type missing-first
            let
                list-first $ first $ [] 1 2 3
                string-first $ first |abc
                empty-list-first $ first $ []
                empty-str-first $ first |
              assert-type list-first $ Option Number
              assert-type string-first $ Option String
              assert-type empty-list-first $ Option Dynamic
              assert-type empty-str-first $ Option String
              &inspect-type list-first
              &inspect-type string-first
              &inspect-type empty-list-first
              &inspect-type empty-str-first
            let
                list-last $ last $ [] 1 2 3
                empty-list-last $ last $ []
              assert-type list-last $ Option Number
              assert-type empty-list-last $ Option Dynamic
              &inspect-type list-last
              &inspect-type empty-list-last
            let
                nth-char $ &str:nth |abc 1
                missing-char $ &str:nth |abc 9
              assert-type nth-char $ Option String
              assert-type missing-char $ Option String
              &inspect-type nth-char
              &inspect-type missing-char
            let
                raw-hit-index $ &str:find-index |abc |b
                raw-miss-index $ &str:find-index |abc |z
                hit-index $ str-find-index |abc |b
                miss-index $ str-find-index |abc |z
              assert= 1 raw-hit-index
              assert= -1 raw-miss-index
              assert= (Some 1) hit-index
              assert= None miss-index
              assert-type raw-hit-index Number
              assert-type raw-miss-index Number
              assert-type hit-index $ Option Number
              assert-type miss-index $ Option Number
              &inspect-type raw-hit-index
              &inspect-type raw-miss-index
              &inspect-type hit-index
              &inspect-type miss-index
            let
                parsed-ok $ parse-float |1.5
                parsed-bad $ parse-float |oops
              assert= (Result :ok 1.5) parsed-ok
              assert= (Result :err |oops) parsed-bad
              assert-type parsed-ok $ Result Number String
              assert-type parsed-bad $ Result Number String
              &inspect-type parsed-ok
              &inspect-type parsed-bad
            let
                found $ find ([] 1 2 3)
                  fn (x) (> x 1)
                missing $ find ([] 1 2 3)
                  fn (x) (> x 9)
                found-index $ find-index ([] 1 2 3)
                  fn (x) (> x 1)
                missing-index $ index-of ([] 1 2 3) 9
              assert-type found $ Option Number
              assert-type missing $ Option Number
              assert-type found-index $ Option Number
              assert-type missing-index $ Option Number
              &inspect-type found
              &inspect-type missing
              &inspect-type found-index
              &inspect-type missing-index
            let
                last-hit $ .find-last ([] 1 2 3)
                  fn (x) (> x 1)
                last-index $ .find-last-index ([] 1 2 3)
                  fn (x) (> x 1)
                last-position $ .last-index-of ([] 1 2 1) 1
                list-max $ .max $ [] 1 2 3
                set-min $ .min $ #{} 1 2 3
                string-index $ .find-index |abc |b
              assert-type last-hit $ Option Number
              assert-type last-index $ Option Number
              assert-type last-position $ Option Number
              assert-type list-max $ Option Number
              assert-type set-min $ Option Number
              assert-type string-index $ Option Number
              &inspect-type last-hit
              &inspect-type last-index
              &inspect-type last-position
              &inspect-type list-max
              &inspect-type set-min
              &inspect-type string-index
            let
                list-hit $ get ([] 1 2 3) 1
                list-miss $ get ([] 1 2 3) 9
                string-hit $ get |abc 1
                map-hit $ get
                  {} $ :a 1
                  , :a
                map-miss $ get
                  {} $ :a 1
                  , :b
              assert-type list-hit $ Option Number
              assert-type list-miss $ Option Number
              assert-type string-hit $ Option String
              assert-type map-hit $ Option Number
              assert-type map-miss $ Option Number
              &inspect-type list-hit
              &inspect-type list-miss
              &inspect-type string-hit
              &inspect-type map-hit
              &inspect-type map-miss
            let
                nested-hit $ get-in
                  [] $ {} $ :a 1
                  [] 0 :a
                nested-miss $ get-in
                  {} $ :p $ {} (:name |n)
                  [] :p :age
                nil-nested $ get-in ({}) $ [] :a
              assert= (Result :ok 1) nested-hit
              assert=
                Result :err $ PathError :missing
                , nested-miss
              assert=
                Result :err $ PathError :missing
                , nil-nested
              assert-type nested-hit $ Result Number PathError
              assert-type nested-miss $ Result Dynamic PathError
              assert-type nil-nested $ Result Dynamic PathError
              &inspect-type nested-hit
              &inspect-type nested-miss
              &inspect-type nil-nested
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'test-list-inference $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn test-list-inference ()
            let
                nested $ [] ([] 1 2) ([] 3)
              assert-type nested $ List $ List Number
              &inspect-type nested
              let
                  inner $ &list:nth nested 0
                assert-type inner $ List Number
                &inspect-type inner
              let
                  val $ &list:nth ([] 1 2 3) 0
                assert-type val Number
                &inspect-type val
              let
                  xs $ [] 1 2 3
                  rest-xs $ rest xs
                assert-type rest-xs $ List Number
                &inspect-type rest-xs
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
          :tests $ []
            %{} 'TestEntry (:name |method-infers-list-accumulator-context)
              :code $ quote $ do
                assert= ([] 1 2 3 4)
                  foldl
                    [] ([] 1 2) ([] 3 4)
                    []
                    fn (acc pair) (.concat acc pair)
                assert= ([] 1 2 3 4)
                  .foldl
                    [] ([] 1 2) ([] 3 4)
                    []
                    fn (acc pair) (.concat acc pair)
                assert= ([] 1 2 3 4)
                  ->
                    [] ([] 1 2) ([] 3 4)
                    .foldl ([])
                      fn (acc pair) (.concat acc pair)
                assert= ([])
                  .foldl ([]) ([])
                    fn (acc pair) (.concat acc pair)
              :tags $ #{} :fold-method-context :unit
            %{} 'TestEntry (:name |fold-preserves-independent-generic-seed)
              :code $ quote $ let
                  keep-prefix $ fn (xs seed)
                    hint-fn $ Fn (List Elem) Acc (-> Acc) (:generics Elem Acc)
                    foldl xs seed $ fn (acc item) acc
                  keep-method $ fn (xs seed)
                    hint-fn $ Fn (List Elem) Acc (-> Acc) (:generics Elem Acc)
                    .foldl xs seed $ fn (acc item) acc
                  keep-postfix $ fn (xs seed)
                    hint-fn $ Fn (List Elem) Acc (-> Acc) (:generics Elem Acc)
                    xs .foldl seed $ fn (acc item) acc
                  keep-threaded $ fn (xs seed)
                    hint-fn $ Fn (List Elem) Acc (-> Acc) (:generics Elem Acc)
                    -> xs $ .foldl seed $ fn (acc item) acc
                assert= |seed $ keep-prefix ([] 1 2) |seed
                assert= 3 $ keep-prefix ([] |a |b) 3
                assert= |empty $ keep-prefix ([]) |empty
                assert= |seed $ keep-method ([] 1 2) |seed
                assert= 3 $ keep-method ([] |a |b) 3
                assert= |empty $ keep-method ([]) |empty
                assert= |seed $ keep-postfix ([] 1 2) |seed
                assert= 3 $ keep-postfix ([] |a |b) 3
                assert= |empty $ keep-postfix ([]) |empty
                assert= |seed $ keep-threaded ([] 1 2) |seed
                assert= 3 $ keep-threaded ([] |a |b) 3
                assert= |empty $ keep-threaded ([]) |empty
              :tags $ #{} :fold-method-context :unit
            %{} 'TestEntry (:name |literal-spread-preserves-element-contract)
              :code $ quote $ let
                  append-numbers $ fn (xs)
                    hint-fn $ Fn (List Number)
                      -> $ List Number
                    xs .concat ([] 2) & $ [] $ [] 3
                  transport $ fn (xs)
                    hint-fn $ Fn (List Dynamic)
                      -> $ List Dynamic
                    xs .concat & $ [] $ [] |value
                assert= ([] 1 2 3)
                  append-numbers $ [] 1
                assert= ([] 1 |value)
                  transport $ [] 1
                assert= ([] 1 2 3)
                  &list:concat ([] 1) & ([]) ([] 2) & $ [] $ [] 3
              :tags $ #{} :spread-element-contract :unit
            %{} 'TestEntry
              :name |loop-empty-container-accumulators-converge-from-recur
              :code $ quote $ do
                let
                    via-conj $ loop
                        i 0
                        acc $ []
                      if (>= i 3) acc $ let
                          sum $ foldl acc 0 $ fn (s x) (+ s x)
                        recur (+ i 1)
                          conj acc $ + i sum
                    via-concat $ loop
                        i 0
                        acc $ []
                      if (>= i 3) acc $ let
                          sum $ foldl acc 0 $ fn (s x) (+ s x)
                        recur (+ i 1)
                          concat acc $ [] $ + i sum
                    via-merge $ loop
                        i 0
                        acc $ {}
                      if (>= i 3) acc $ let
                          lens $ map-list-kv acc $ fn (k v)
                            + k $ count v
                        recur (+ i 1)
                          merge acc $ {} $ i
                            str $ + i $ count lens
                    via-include $ loop
                        i 0
                        acc $ #{}
                      if (>= i 3) acc $ let
                          doubled $ map acc $ fn (x) (* x 2)
                        recur (+ i 1)
                          include acc $ + i $ count doubled
                    via-option $ loop
                        i 0
                        found $ Option :none
                      if (>= i 3) found $ let
                          next $ match found
                            (:some v)
                              Option :some $ + v i
                            (:none) (Option :some i)
                        recur (+ i 1) next
                  assert-type via-conj $ List Number
                  assert-type via-concat $ List Number
                  assert-type via-merge $ Map Number String
                  assert-type via-include $ Set Number
                  assert-type via-option $ Option Number
                  assert= ([] 0 1 3) via-conj
                  assert= ([] 0 1 3) via-concat
                  assert=
                    {} (0 |0) (1 |2) (2 |4)
                    , via-merge
                  assert= (#{} 0 2 4) via-include
                  assert= (Option :some 3) via-option
              :tags $ #{} :types :unit
        'test-map-inference $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn test-map-inference ()
            let
                m $ {}
              assert-type m $ Map String Number
              let
                  m2 $ &map:assoc m |b 2
                  m3 $ &map:dissoc m2 |a
                  m4 $ &map:get m2 |b
                  m5 $ merge m2 $ {} (|c 3)
                &inspect-type m2
                &inspect-type m3
                &inspect-type m4
                assert-type m5 $ Map String Number
                &inspect-type m5
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
          :tests $ [] $ %{} 'TestEntry
            :name |pipeline-map-filter-map-foldl-preserves-closed-types
            :code $ quote $ do
              let
                  mapped $ ->
                    {} (:a 1) (:b 2) (:c 3)
                    filter $ fn (pair)
                      > (nth pair 1) 1
                    map $ fn (pair)
                      [] (nth pair 0)
                        * (nth pair 1) 10
                  total $ foldl mapped 0 $ fn (acc pair)
                    + acc $ nth pair 1
                assert-type mapped $ Map Tag Number
                assert-type total Number
                assert= 50 total
            :tags $ #{} :types :unit
        'test-ref-inference $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn test-ref-inference ()
            let
                r $ ref 1
              assert-type r $ Ref Number
              let
                  x $ &atom:deref r
                assert-type x Number
                &inspect-type r
                &inspect-type x
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'test-set-inference $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn test-set-inference ()
            let
                s $ #{}
              assert-type s $ Set Number
              let
                  xs $ &set:to-list s
                &inspect-type s
                &inspect-type xs
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'test-struct-inference $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn test-struct-inference ()
            let
                addr $ Address :city |sh
                p $ Person :name |n :age 20 :address addr
              assert-type p $ :: Person
              &inspect-type p
              let
                  name-v $ :name p
                assert-type name-v String
                &inspect-type name-v
              let
                  top-name-v $ :name p
                  city-v $ :city $ :address p
                assert-type top-name-v String
                assert-type city-v String
                &inspect-type top-name-v
                &inspect-type city-v
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'test-type-ref-combos $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn test-type-ref-combos ()
            let
                addr $ Address :city |sh
                person $ Person :name |n :age 20 :address addr
                job $ Job :title |dev :status $ Status :ok 1
              assert-type person $ :: Person
              assert-type job $ :: Job
              &inspect-type person
              &inspect-type job
              let
                  wrapped $ PersonWrap :person person
                  outcome $ Outcome :status $ Status :ok 2
                assert-type wrapped PersonWrap
                assert-type outcome Outcome
                &inspect-type wrapped
                &inspect-type outcome
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'unit-value-as-annotation $ %{} 'CodeEntry
          :doc "||Calcit::Unit used as a type annotation resolves to Unit, not an opaque Custom value (#1553, #1554)."
          :code $ quote $ defn unit-value-as-annotation ()
            let
                u &unit
              assert-type u &unit
              , u
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
          :tests $ [] $ %{} 'TestEntry (:name |unit-value-annotation-proves-unit)
            :code $ quote $ assert= &unit (unit-value-as-annotation)
            :tags $ #{} :unit
        'wrap-via-frame $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn wrap-via-frame (value)
            run-frame $ fn () $ {} (:a value)
          :examples $ []
          :schema $ quote $ Fn T
            -> $ Map Tag T
            :generics T
        'write-nominal-absence-fields $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn write-nominal-absence-fields (fields number text result)
            -> fields
              .assoc :number $ Some number
              .assoc :text $ Some text
              .assoc :result result
          :examples $ []
          :schema $ quote $ Fn NominalAbsenceFields Number String (Result Number String) (-> NominalAbsenceFields)
          :tests $ []
            %{} 'TestEntry (:name |option-and-result-fields)
              :code $ quote $ let
                  original $ NominalAbsenceFields :number None :text None :result $ Result :ok 0
                  changed $ write-nominal-absence-fields original 7 |ready $ Result :err |failed
                assert= 7 $ .unwrap $ :number changed
                assert= |ready $ .unwrap $ :text changed
                assert= |failed $ match (:result changed)
                  (:err message) message
                  (:ok _) |unexpected
              :tags $ #{} :unit
            %{} 'TestEntry (:name |method-field-write)
              :code $ quote $ let
                  original $ NominalAbsenceFields :number None :text None :result $ Result :ok 0
                  changed $ .assoc original :text $ Some |method
                assert= |method $ .unwrap $ :text changed
              :tags $ #{} :unit
            %{} 'TestEntry (:name |collection-values)
              :code $ quote $ let
                  value $ Some 3
                  values $ [] $ Some 1
                  mapping $ {} $ :number (Some 1)
                  changed-list $ .assoc values 0 value
                  changed-map $ .assoc mapping :number value
                assert= ([] value) changed-list
                assert=
                  {} $ :number value
                  , changed-map
              :tags $ #{} :unit
            %{} 'TestEntry (:name |nested-collection-value)
              :code $ quote $ let
                  value $ Some 3
                  mapping $ {} $ :number (Some 1)
                  changed $ assoc-in
                    {} $ :branch mapping
                    [] :branch :number
                    , value
                assert=
                  {} $ :branch $ {} (:number value)
                  , changed
              :tags $ #{} :unit
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns test-types-inference.main
    'test-types-inference.shadow $ %{} 'FileEntry
      :defs $ {}
        'Option $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Option (:generics T) (:none) (:some T)
          :examples $ []
          :schema $ quote EnumDef
          :tests $ [] $ %{} 'TestEntry (:name |same-name-is-not-core-option)
            :code $ quote $ assert= true
              test-types-inference.shadow/foreign-option-is-none $ test-types-inference.shadow/Option :none
            :tags $ #{} :unit
        'Result $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Result (:ok Number) (:err String)
          :examples $ []
          :schema $ quote EnumDef
          :tests $ [] $ %{} 'TestEntry (:name |same-name-is-not-core-result)
            :code $ quote $ assert= true
              test-types-inference.shadow/foreign-result-is-ok $ test-types-inference.shadow/Result :ok 1
            :tags $ #{} :unit
        'ShadowFields $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct ShadowFields
            :option $ test-types-inference.shadow/Option Number
            :other-option $ test-types-inference.shadow/Option Number
            :result test-types-inference.shadow/Result
            :other-result test-types-inference.shadow/Result
          :examples $ []
          :schema $ quote StructDef
        'foreign-option-is-none $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn foreign-option-is-none (value)
            assert-type value $ Option Number
            match value
              (:none) true
              (:some _) false
          :examples $ []
          :schema $ quote $ Fn (Option Number) (-> Bool)
        'foreign-result-is-ok $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn foreign-result-is-ok (value) (assert-type value 'Result)
            match value
              (:ok _) true
              (:err _) false
          :examples $ []
          :schema $ quote $ Fn Result (-> Bool)
        'same-shadow-fields $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn same-shadow-fields (fields)
            let
                expected-option $ :other-option fields
                expected-result $ :other-result fields
              assert-type expected-option $ Option Number
              assert-type expected-result 'Result
              and
                = expected-option $ :option fields
                = expected-result $ :result fields
          :examples $ []
          :schema $ quote $ Fn ShadowFields (-> Bool)
          :tests $ []
            %{} 'TestEntry (:name |same-shadow-nominal-fields)
              :code $ quote $ assert= true
                test-types-inference.shadow/same-shadow-fields $ test-types-inference.shadow/ShadowFields :option (test-types-inference.shadow/Option :some 7) :other-option (test-types-inference.shadow/Option :some 7) :result (test-types-inference.shadow/Result :ok 1) :other-result $ test-types-inference.shadow/Result :ok 1
              :tags $ #{} :unit
            %{} 'TestEntry (:name |different-shadow-payload)
              :code $ quote $ assert= false
                test-types-inference.shadow/same-shadow-fields $ test-types-inference.shadow/ShadowFields :option (test-types-inference.shadow/Option :some 8) :other-option (test-types-inference.shadow/Option :some 7) :result (test-types-inference.shadow/Result :ok 1) :other-result $ test-types-inference.shadow/Result :ok 1
              :tags $ #{} :unit
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns test-types-inference.shadow

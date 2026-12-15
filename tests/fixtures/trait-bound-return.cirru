
{}
  :about "|Machine-generated snapshot. Do not edit directly — changes will be overwritten. Use `calcit query` to inspect and `calcit edit`/`calcit tree` to modify. Run `calcit docs agents --contract` before mutations; use `--full` for first orientation or changed contract digest. Manual edits must follow format and schema conventions, then run `calcit edit format`."
  :package |fix-command
  :entries $ {} $ :default
    {} (:description "|Compiler-guided source fix fixture.") (:init-fn 'fix-command.main/main!) (:mode :native) (:reload-fn 'fix-command.main/reload!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'fix-command.main
    %{} 'FileEntry
      :defs $ {}
        'Entry $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Entry (:entry Number)
          :examples $ []
          :schema $ quote EnumDef
        'Label $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Label (:value String) (:impls Renderable)
          :examples $ []
          :schema $ quote StructDef
        'LabelRenderImpl $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Label Renderable (.render render-label) (.identity label-identity)
          :examples $ []
          :schema $ quote Impl
        'Override $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait Override
            .assoc $ Fn T Tag Number (-> String) (:generics T)
          :examples $ []
          :schema $ quote Trait
        'OverrideItem $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct OverrideItem (:n Number) (:impls Override)
          :examples $ []
          :schema $ quote StructDef
        'OverrideItemImpl $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl OverrideItem Override
            .assoc $ fn (_self _key _value)
              assert= ([] |start |callback) @OverrideTrace
              reset! OverrideTrace $ append @OverrideTrace |method
              , |wrong
          :examples $ []
          :schema $ quote Impl
        'OverrideTrace $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref OverrideTrace ([] |start)
          :examples $ []
          :schema $ quote $ Ref (List String)
        'Renderable $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait Renderable
            .render $ Fn T String (-> String) (:generics T)
            .identity $ Fn T U (-> U) (:generics T U)
          :examples $ []
          :schema $ quote Trait
        'checked-count $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn checked-count (x) (.count x)
          :examples $ []
          :schema $ quote $ Fn T (-> Number) (:generics T)
            :where $ T Countable
          :tests $ [] $ %{} 'TestEntry (:name |collection-method-results)
            :code $ quote $ do
              assert= 0 $ checked-count $ []
              assert= 3 $ checked-count $ [] 1 2 3
              assert= 3 $ checked-count |abc
              assert= 2 $ checked-count $ {} (:a 1) (:b 2)
              assert= 2 $ checked-count $ #{} :a :b
            :tags $ #{} :trait-return-proof :unit
        'identity-with-trait $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn identity-with-trait (self value) (.identity self value)
          :examples $ []
          :schema $ quote $ Fn T U (-> U) (:generics T U)
            :where $ T Renderable
          :tests $ [] $ %{} 'TestEntry (:name |substitutes-generic-results)
            :code $ quote $ let
                label $ Label :value |Ada
              assert= 42 $ identity-with-trait label 42
              assert= |text $ identity-with-trait label |text
              assert= ([] 1 2)
                identity-with-trait label $ [] 1 2
            :tags $ #{} :trait-return-proof :unit
        'label-identity $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn label-identity (self value) value
          :examples $ []
          :schema $ quote $ Fn Label U (-> U) (:generics U)
        'main! $ %{} 'CodeEntry (:doc |Entry.)
          :code $ quote $ defn main! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
          :tests $ []
            %{} 'TestEntry (:name |update-keeps-custom-struct-result-guard)
              :code $ quote $ do
                reset! OverrideTrace $ [] |start
                let
                    change $ fn (data)
                      hint-fn $ Fn Dynamic $ -> Dynamic
                      update data :n $ fn (value)
                        hint-fn $ Fn Dynamic $ -> Number
                        assert= ([] |start) @OverrideTrace
                        reset! OverrideTrace $ append @OverrideTrace |callback
                        , 1
                  assert= |rejected $ try
                    change $ OverrideItem :n 0
                    fn (message) (assert= "|assoc on a struct expected a struct result" message) |rejected
                  assert= ([] |start |callback |method) @OverrideTrace
              :tags $ #{} :unit :update-method-contract
            %{} 'TestEntry
              :name |nested-writes-keep-callback-errors-and-enum-values
              :code $ quote $ let
                  trace $ ref $ assert-type ([]) (List String)
                  change $ fn (data key)
                    hint-fn $ Fn Dynamic Dynamic $ -> Dynamic
                    update-in data ([] key)
                      fn (current)
                        hint-fn $ Fn (Option Dynamic) (-> Number)
                        reset! trace $ append @trace |callback
                        , 4
                  write $ fn (data key)
                    hint-fn $ Fn Dynamic Dynamic $ -> Dynamic
                    assoc-in data ([] key) 4
                assert= "|assoc on a list expected a Number index" $ try
                  change ([] 1) :bad
                  fn (message) message
                assert= ([] |callback) @trace
                reset! trace $ []
                assert= "|assoc on an enum expected a Number index" $ try
                  change (Entry :entry 1) :bad
                  fn (message) message
                assert= ([] |callback) @trace
                reset! trace $ []
                assert= "|assoc expected a List, Map, Struct or Enum" $ try (change |abc 0)
                  fn (message) message
                assert= ([] |callback) @trace
                reset! trace $ []
                assert= (Entry :entry 4)
                  change (Entry :entry 1) 1
                assert= ([] |callback) @trace
                assert= (Entry :entry 4)
                  assoc-in (Entry :entry 1) ([] 1) 4
                assert= "|contains? on a list expected a Number index" $ try
                  write ([] 1) :bad
                  fn (message) message
                assert= "|assoc expected a List, Map, Struct or Enum" $ try (write |abc 0)
                  fn (message) message
                assert= "|assoc expected a List, Map, Struct or Enum" $ try
                  write (#{} :present) :missing
                  fn (message) message
                assert= "|&get-raw expected a collection or struct" $ try
                  write (#{} :present) :present
                  fn (message) message
              :tags $ #{} :nested-write-contract :unit :update-method-contract
        'matching-body-contract $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn matching-body-contract (value)
            hint-fn $ Fn T (-> String) (:generics T)
              :where $ T ToString
            to-string value
          :examples $ []
          :schema $ quote $ Fn T (-> String) (:generics T)
            :where $ T ToString
          :tests $ [] $ %{} 'TestEntry (:name |single-matching-hint)
            :code $ quote $ do
              assert= |1 $ matching-body-contract 1
              assert= |Ada $ matching-body-contract |Ada
            :tags $ #{} :body-hint-contract :unit
        'matching-empty-body-return $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn matching-empty-body-return ()
            hint-fn $ Fn
              -> $ List T
              :generics T
            []
          :examples $ []
          :schema $ quote $ Fn
            -> $ List T
            :generics T
          :tests $ [] $ %{} 'TestEntry (:name |return-only-generic)
            :code $ quote $ assert= ([]) (matching-empty-body-return)
            :tags $ #{} :body-hint-contract :unit
        'partial-body-rest $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn partial-body-rest (& values)
            hint-fn $ {} $ :return
              quote $ List T
            , values
          :examples $ []
          :schema $ quote $ Fn (& T)
            -> $ List T
            :generics T
          :tests $ []
            %{} 'TestEntry (:name |numbers)
              :code $ quote $ assert= ([] 1 2) (partial-body-rest 1 2)
              :tags $ #{} :body-hint-contract :unit
            %{} 'TestEntry (:name |strings)
              :code $ quote $ assert= ([] |Ada |Bob) (partial-body-rest |Ada |Bob)
              :tags $ #{} :body-hint-contract :unit
        'partial-body-return $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn partial-body-return (value)
            hint-fn $ {} $ :return 'String
            to-string value
          :examples $ []
          :schema $ quote $ Fn T (-> String) (:generics T)
            :where $ T ToString
          :tests $ []
            %{} 'TestEntry (:name |number)
              :code $ quote $ assert= |1 (partial-body-return 1)
              :tags $ #{} :body-hint-contract :unit
            %{} 'TestEntry (:name |string)
              :code $ quote $ assert= |Ada (partial-body-return |Ada)
              :tags $ #{} :body-hint-contract :unit
        'partial-empty-body-return $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn partial-empty-body-return ()
            hint-fn $ {} $ :return
              quote $ List T
            []
          :examples $ []
          :schema $ quote $ Fn
            -> $ List T
            :generics T
          :tests $ [] $ %{} 'TestEntry (:name |return-only-generic)
            :code $ quote $ assert= ([]) (partial-empty-body-return)
            :tags $ #{} :body-hint-contract :unit
        'reload! $ %{} 'CodeEntry (:doc "|Reload handler.")
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'render-label $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn render-label (self prefix) prefix
          :examples $ []
          :schema $ quote $ Fn Label String (-> String)
        'render-with-trait $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn render-with-trait (value prefix) (.render value prefix)
          :examples $ []
          :schema $ quote $ Fn T String (-> String) (:generics T)
            :where $ T Renderable
          :tests $ [] $ %{} 'TestEntry (:name |custom-trait-string-result)
            :code $ quote $ do
              assert= |prefix $ render-with-trait (Label :value |Ada) |prefix
              assert= | $ render-with-trait (Label :value |Bob) |
            :tags $ #{} :trait-return-proof :unit
        'typed-rest-forward $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn typed-rest-forward (xs)
            let
                sink $ fn (label & values)
                  hint-fn $ Fn String & Number $ -> Number
                  checked-count values
              sink |numbers & xs
          :examples $ []
          :schema $ quote $ Fn (List Number) (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |nonempty-and-empty)
            :code $ quote $ do
              assert= 3 $ typed-rest-forward $ [] 1 2 3
              assert= 0 $ typed-rest-forward $ []
            :tags $ #{} :unit
      :ns $ %{} 'NsEntry (:doc "|Fix command fixture.")
        :code $ quote $ ns fix-command.main

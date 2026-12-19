
{}
  :about "|Machine-generated snapshot. Do not edit directly — changes will be overwritten. Use `calcit query` to inspect and `calcit edit`/`calcit tree` to modify. Run `calcit docs agents --contract` before mutations; use `--full` for first orientation or changed contract digest. Manual edits must follow format and schema conventions, then run `calcit edit format`."
  :package |app
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/reload!)
      :feature-policy $ {} $ :dynamic :allow
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.binding-proof $ %{} 'FileEntry
      :defs $ {}
        'Box $ %{} 'CodeEntry
          :doc "|A nil join reaches this Option field through `nil->option`."
          :code $ quote $ defstruct Box
            :value $ Option app.binding-proof/Value
          :examples $ []
          :schema $ quote StructDef
        'OpenBox $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct OpenBox (:value Dynamic)
          :examples $ []
          :schema $ quote StructDef
        'OptionBox $ %{} 'CodeEntry
          :doc "|A nil join of an Option payload keeps both layers of absence."
          :code $ quote $ defstruct OptionBox
            :value $ Option $ Option String
          :examples $ []
          :schema $ quote StructDef
        'Value $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Value (:text String)
          :examples $ []
          :schema $ quote StructDef
        'choose-nil $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn choose-nil (present)
            let
                selected $ if present None None
              Box :value selected
          :examples $ []
          :schema $ quote $ Fn Bool (-> Box) (:open :host)
          :tests $ [] $ %{} 'TestEntry (:name |both-branches)
            :code $ quote $ do
              assert= (Box :value None) (choose-nil true)
              assert= (Box :value None) (choose-nil false)
            :tags $ #{} :nullable-branch-binding
        'choose-nullable $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn choose-nullable (present box)
            let
                selected $ if present (:value box) None
              Box :value selected
          :examples $ []
          :schema $ quote $ Fn Bool Box (-> Box)
          :tests $ [] $ %{} 'TestEntry (:name |both-branches)
            :code $ quote $ do
              assert= (Box :value None)
                choose-nullable false $ Box :value $ Some (Value :text |ok)
              assert= (Box :value None)
                choose-nullable true $ Box :value None
              assert=
                Box :value $ Some $ Value :text |ok
                choose-nullable true $ Box :value $ Some (Value :text |ok)
            :tags $ #{} :nullable-branch-binding
        'choose-option $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn choose-option (present value)
            let
                selected $ if present (Some value) None
              OptionBox :value selected
          :examples $ []
          :schema $ quote $ Fn Bool (Option String) (-> OptionBox) (:open :host)
          :tests $ [] $ %{} 'TestEntry (:name |both-branches)
            :code $ quote $ do
              assert= (OptionBox :value None)
                choose-option false $ Some |ok
              assert=
                OptionBox :value $ Some $ Some |ok
                choose-option true $ Some |ok
              assert=
                OptionBox :value $ Some None
                choose-option true None
            :tags $ #{} :nullable-branch-binding
        'decode-lookup $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn decode-lookup (input)
            let
                selected $ match (input .get |key)
                  (:some raw)
                    match (try-decode-map-as raw app.binding-proof/Value)
                      (:ok typed) typed
                      (:err reason) nil
                  (:none) nil
              Box :value $ js-nullish->option selected
          :examples $ []
          :schema $ quote $ Fn (Map String Dynamic) (-> Box) (:features :js-ffi) (:open :host)
          :tests $ [] $ %{} 'TestEntry (:name |checked-and-open-payloads)
            :code $ quote $ do
              assert=
                Box :value $ Some $ Value :text |ok
                decode-lookup $ {} $ |key
                  {} $ :text |ok
              assert= (Box :value None)
                decode-lookup $ {} $ |key 42
              assert= (Box :value None)
                decode-lookup $ {} $ |other 42
            :tags $ #{} :open-match-payload
        'decode-option $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn decode-option (input)
            let
                selected $ match input
                  (:some raw)
                    match (try-decode-map-as raw app.binding-proof/Value)
                      (:ok typed) typed
                      (:err reason) nil
                  (:none) nil
              Box :value $ js-nullish->option selected
          :examples $ []
          :schema $ quote $ Fn (Option Dynamic) (-> Box) (:features :js-ffi) (:open :host)
          :tests $ [] $ %{} 'TestEntry (:name |checked-and-open-payloads)
            :code $ quote $ do
              assert=
                Box :value $ Some $ Value :text |ok
                decode-option $ Some $ {} (:text |ok)
              assert= (Box :value None)
                decode-option $ Some 42
              assert= (Box :value None) (decode-option None)
            :tags $ #{} :open-match-payload
        'decode-result $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn decode-result (input)
            let
                selected $ match input
                  (:ok raw)
                    match (try-decode-map-as raw app.binding-proof/Value)
                      (:ok typed) (Some typed)
                      (:err reason) None
                  (:err reason) None
              Box :value selected
          :examples $ []
          :schema $ quote $ Fn (Result Dynamic String) (-> Box) (:open :host)
          :tests $ [] $ %{} 'TestEntry (:name |checked-and-open-payloads)
            :code $ quote $ do
              assert=
                Box :value $ Some $ Value :text |ok
                decode-result $ Result :ok $ {} (:text |ok)
              assert= (Box :value None)
                decode-result $ Result :ok 42
              assert= (Box :value None)
                decode-result $ Result :err |missing
            :tags $ #{} :open-match-payload
        'if-nil-first $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn if-nil-first (present)
            let
                selected $ if present None $ Some (Value :text |ok)
                alias selected
              Box :value alias
          :examples $ []
          :schema $ quote $ Fn Bool (-> Box) (:open :host)
          :tests $ [] $ %{} 'TestEntry (:name |both-branches)
            :code $ quote $ do
              assert=
                Box :value $ Some $ Value :text |ok
                if-nil-first false
              assert= (Box :value None) (if-nil-first true)
            :tags $ #{} :nullable-branch-binding
        'if-value-first $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn if-value-first (present)
            let
                selected $ if present
                  Some $ Value :text |ok
                  , None
                alias selected
              Box :value alias
          :examples $ []
          :schema $ quote $ Fn Bool (-> Box) (:open :host)
          :tests $ [] $ %{} 'TestEntry (:name |both-branches)
            :code $ quote $ do
              assert=
                Box :value $ Some $ Value :text |ok
                if-value-first true
              assert= (Box :value None) (if-value-first false)
            :tags $ #{} :nullable-branch-binding
        'lookup-inline $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn lookup-inline (items)
            Box :value $ js-nullish->option $ match (items .get |key)
              (:some value) value
              (:none) nil
          :examples $ []
          :schema $ quote $ Fn (Map String Value) (-> Box) (:features :js-ffi) (:open :host)
          :tests $ [] $ %{} 'TestEntry (:name |present-and-missing)
            :code $ quote $ do
              assert= (Box :value None)
                lookup-inline $ {} $ |other (Value :text |ok)
              assert=
                Box :value $ Some $ Value :text |ok
                lookup-inline $ {} $ |key (Value :text |ok)
            :tags $ #{} :nullable-branch-binding
        'lookup-local $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn lookup-local (items)
            let
                selected $ match (items .get |key)
                  (:some value) value
                  (:none) nil
              Box :value $ js-nullish->option selected
          :examples $ []
          :schema $ quote $ Fn (Map String Value) (-> Box) (:features :js-ffi) (:open :host)
          :tests $ [] $ %{} 'TestEntry (:name |present-and-missing)
            :code $ quote $ do
              assert= (Box :value None)
                lookup-local $ {} $ |other (Value :text |ok)
              assert=
                Box :value $ Some $ Value :text |ok
                lookup-local $ {} $ |key (Value :text |ok)
            :tags $ #{} :nullable-branch-binding
        'retain-open $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn retain-open (input)
            let
                selected $ match input
                  (:some value) value
                  (:none) nil
              OpenBox :value selected
          :examples $ []
          :schema $ quote $ Fn (Option Dynamic) (-> OpenBox) (:open :host)
          :tests $ [] $ %{} 'TestEntry (:name |checked-and-open-payloads)
            :code $ quote $ do
              assert= (Result :ok 42)
                try-decode-map-as
                  :value $ retain-open $ Some 42
                  , 'Number
              assert= (Result :ok |text)
                try-decode-map-as
                  :value $ retain-open $ Some |text
                  , 'String
              assert= true $ nil? $ :value (retain-open None)
            :tags $ #{} :open-match-payload
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.binding-proof
    'app.branch-call $ %{} 'FileEntry
      :defs $ {}
        'count-rest $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn count-rest (first-style more) (count more)
          :examples $ []
          :schema $ quote $ Fn (Map Tag Dynamic)
            List $ Map Tag Dynamic
            -> Number
        'count-style $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn count-style (style) (count style)
          :examples $ []
          :schema $ quote $ Fn (Map Tag Dynamic) (-> Number)
        'open-style $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn open-style (raw)
            count-style $ if true raw $ {}
          :examples $ []
          :schema $ quote $ Fn (Map Dynamic Dynamic) (-> Number)
        'rebound-style $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn rebound-style (raw)
            count-style $ let
                style $ {}
              calcit.js/set! style raw
              , style
          :examples $ []
          :schema $ quote $ Fn Dynamic (-> Number) (:features :js-ffi)
        'rest-count $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn rest-count (flag)
            count-rest
              {} $ :padding |4px
              [] $ if flag
                {} $ :color |red
                {}
          :examples $ []
          :schema $ quote $ Fn Bool (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |both-rest-exits)
            :code $ quote $ do
              assert= 1 $ rest-count true
              assert= 1 $ rest-count false
            :tags $ #{} :branch-call-proof
        'style-count $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn style-count (flag)
            count-style $ if flag
              {} $ :color |red
              {}
          :examples $ []
          :schema $ quote $ Fn Bool (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |both-exits)
            :code $ quote $ do
              assert= 1 $ style-count true
              assert= 0 $ style-count false
            :tags $ #{} :branch-call-proof
        'wrong-style $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn wrong-style (flag)
            count-style $ if flag
              {} $ 1 |red
              {}
          :examples $ []
          :schema $ quote $ Fn Bool (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.branch-call
    'app.callback-left $ %{} 'FileEntry
      :defs $ {} $ 'Item
        %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Item (:n Number)
          :examples $ []
          :schema $ quote StructDef
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.callback-left
    'app.callback-origin $ %{} 'FileEntry
      :defs $ {}
        'Controller $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Controller (:generics Op)
            :dispatch $ Fn Op $ -> Unit
          :examples $ []
          :schema $ quote StructDef
        'RepeatedPayload $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum RepeatedPayload (:generics T) (:pair T T)
          :examples $ []
          :schema $ quote EnumDef
        'branch-empty-generic-list $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn branch-empty-generic-list (anchor flag open)
            assert-type
              if flag ([]) ([])
              List T
            , &unit
          :examples $ []
          :schema $ quote $ Fn (List T) Bool (List Dynamic) (-> Unit) (:generics T)
          :tests $ [] $ %{} 'TestEntry (:name |both-empty-exits)
            :code $ quote $ do
              assert= &unit $ branch-empty-generic-list ([] 1) true $ []
              assert= &unit $ branch-empty-generic-list ([] |text) false $ []
            :tags $ #{} :empty-generic-family
        'branch-nonempty-generic-list $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn branch-nonempty-generic-list (anchor flag open)
            assert-type
              if flag ([]) ([] 1)
              List T
            , &unit
          :examples $ []
          :schema $ quote $ Fn (List T) Bool (List Dynamic) (-> Unit) (:generics T)
        'branch-open-generic-list $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn branch-open-generic-list (anchor flag open)
            assert-type
              if flag ([]) open
              List T
            , &unit
          :examples $ []
          :schema $ quote $ Fn (List T) Bool (List Dynamic) (-> Unit) (:generics T)
        'choose $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn choose (flag)
            let
                original $ left/Item :n 1
              if-let
                present? $ if flag (Some true) None
                struct-with original $ :n 2
                struct-with original $ :n 3
          :examples $ []
          :schema $ quote $ Fn Bool (-> left/Item)
          :tests $ [] $ %{} 'TestEntry
            :name |preserves-nominal-origin-through-option-callbacks
            :code $ quote $ do
              assert= 2 $ :n $ choose true
              assert= 3 $ :n $ choose false
            :tags $ #{} :nominal-callback-origin
        'direct-controller $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn direct-controller ()
            let
                received $ ref 0
                dispatch! $ fn (op)
                  fn-type $ Fn Number $ -> Unit
                  reset! received op
                  , &unit
                controller $ Controller :dispatch dispatch!
              assert-type controller $ :: Controller Number
              (:dispatch controller) 7
              deref received
          :examples $ []
          :schema $ quote $ Fn (-> Number) (:features :state)
          :tests $ []
            %{} 'TestEntry (:name |infers-reference-callback)
              :code $ quote $ assert= 7 (direct-controller)
              :tags $ #{} :ref-callback-inference
            %{} 'TestEntry (:name |empty-nominal-callback-input)
              :code $ quote $ let
                  controller $ Controller :dispatch $ fn (items)
                    fn-type $ Fn (List left/Item) (-> Unit)
                    assert= 0 $ count items
                    , &unit
                assert= &unit $
                  :dispatch controller
                  []
              :tags $ #{} :ref-callback-inference
        'empty-generic-list $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn empty-generic-list (anchor)
            assert-type ([]) (List T)
            , &unit
          :examples $ []
          :schema $ quote $ Fn (List T) (-> Unit) (:generics T)
          :tests $ [] $ %{} 'TestEntry (:name |preserves-empty-family)
            :code $ quote $ assert= &unit
              empty-generic-list $ [] 1
            :tags $ #{} :empty-generic-family
        'empty-generic-map $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn empty-generic-map (anchor)
            assert-type ({}) (Map K V)
            , &unit
          :examples $ []
          :schema $ quote $ Fn (Map K V) (-> Unit) (:generics K V)
          :tests $ [] $ %{} 'TestEntry (:name |preserves-empty-family)
            :code $ quote $ assert= &unit
              empty-generic-map $ {} $ 1 2
            :tags $ #{} :empty-generic-family
        'empty-generic-set $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn empty-generic-set (anchor)
            assert-type (#{}) (Set T)
            , &unit
          :examples $ []
          :schema $ quote $ Fn (Set T) (-> Unit) (:generics T)
          :tests $ [] $ %{} 'TestEntry (:name |preserves-empty-family)
            :code $ quote $ assert= &unit
              empty-generic-set $ #{}
            :tags $ #{} :empty-generic-family
        'enum-claim-open $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn enum-claim-open (raw)
            let
                seed $ Result :ok raw
              assert-type seed $ Result Number String
              , seed
          :examples $ []
          :schema $ quote $ Fn Dynamic
            -> $ Result Number String
        'enum-claim-wrong $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn enum-claim-wrong ()
            let
                seed $ Result :ok |wrong
              assert-type seed $ Result Number String
              , seed
          :examples $ []
          :schema $ quote $ Fn
            -> $ Result Number String
        'enum-inconsistent-pair $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn enum-inconsistent-pair (value)
            let
                pair $ RepeatedPayload :pair value 1
              assert-type pair $ RepeatedPayload T
              , pair
          :examples $ []
          :schema $ quote $ Fn T
            -> $ RepeatedPayload T
            :generics T
        'enum-open-peer $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn enum-open-peer (value raw)
            let
                pair $ RepeatedPayload :pair value raw
              assert-type pair $ RepeatedPayload T
              , pair
          :examples $ []
          :schema $ quote $ Fn T Dynamic
            -> $ RepeatedPayload T
            :generics T
        'enum-specialize-caller $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn enum-specialize-caller (value)
            let
                seed $ Result :ok value
              assert-type seed $ Result Number String
              , seed
          :examples $ []
          :schema $ quote $ Fn T
            -> $ Result Number String
            :generics T
        'fold-generic-list $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn fold-generic-list (xs)
            foldl xs
              assert-type ([]) (List T)
              fn (acc item)
                fn-type $ Fn (List T) T $ -> (List T)
                append acc item
          :examples $ []
          :schema $ quote $ Fn (List T)
            -> $ List T
            :generics T
          :tests $ [] $ %{} 'TestEntry (:name |keeps-callback-and-accumulator-generic)
            :code $ quote $ do
              assert= ([] 1 2)
                fold-generic-list $ [] 1 2
              assert= ([])
                fold-generic-list $ []
            :tags $ #{} :empty-generic-family
        'generic-controller $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn generic-controller (dispatch! op)
            let
                controller $ Controller :dispatch dispatch!
              assert-type controller $ :: Controller 'T
              (:dispatch controller) op
          :examples $ []
          :schema $ quote $ Fn
            Fn T $ -> Unit
            , T (-> Unit) (:generics T) (:features :state)
          :tests $ [] $ %{} 'TestEntry (:name |keeps-lexical-type-variable)
            :code $ quote $ let
                received $ ref |before
              generic-controller
                fn (op)
                  fn-type $ Fn String $ -> Unit
                  reset! received op
                  , &unit
                , |after
              assert= |after $ deref received
            :tags $ #{} :ref-callback-inference
        'mixed-origin $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn mixed-origin ()
            .fold (Some true)
              fn () $ left/Item :n 1
              fn (present?) (right/Item :n 2)
          :examples $ []
          :schema $ quote $ Fn (-> left/Item)
        'nested-literal-spread $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn nested-literal-spread ()
            &+ & $ [] 2 & $ [] 3
          :examples $ []
          :schema $ quote $ Fn (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |preserves-order-through-nested-literal-spreads)
            :code $ quote $ let
                sink $ fn (a b c)
                  fn-type $ Fn Number Number Number $ -> (List Number)
                  [] a b c
              assert= ([] 1 2 3)
                sink & ([] 1) & $ [] 2 & $ [] 3
              assert= 5 $ nested-literal-spread
            :tags $ #{} :nested-literal-spread
        'nested-open-spread $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn nested-open-spread (xs)
            &+ & $ [] 2 & xs
          :examples $ []
          :schema $ quote $ Fn (List Number) (-> Number)
        'nested-wrong-member $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn nested-wrong-member ()
            &+ & $ [] 2 & $ [] |wrong
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'nonempty-generic-list $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn nonempty-generic-list (anchor)
            assert-type ([] 1) (List T)
          :examples $ []
          :schema $ quote $ Fn (List T)
            -> $ List T
            :generics T
        'number-map-count $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn number-map-count (xs) (count xs)
          :examples $ []
          :schema $ quote $ Fn (Map Number Number) (-> Number)
        'open-generic-list $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn open-generic-list (anchor values)
            assert-type values $ List Number
          :examples $ []
          :schema $ quote $ Fn (List Number) (List Dynamic)
            -> $ List Number
        'wrap-generic-error $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn wrap-generic-error (error)
            let
                seed $ Result :err error
              assert-type seed $ Result String $ List E
              , seed
          :examples $ []
          :schema $ quote $ Fn (List E)
            -> $ Result String $ List E
            :generics E
          :tests $ [] $ %{} 'TestEntry (:name |preserves-error-slot-variable)
            :code $ quote $ assert=
              Result :err $ [] 1 2
              wrap-generic-error $ [] 1 2
            :tags $ #{} :enum-generic-payload
        'wrap-generic-map $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn wrap-generic-map (users)
            let
                seed $ Result :ok users
              assert-type seed $ Result (Map String T) String
              , seed
          :examples $ []
          :schema $ quote $ Fn (Map String T)
            -> $ Result (Map String T) String
            :generics T
          :tests $ [] $ %{} 'TestEntry (:name |preserves-nested-caller-variable)
            :code $ quote $ assert=
              Result :ok $ {} $ |a 1
              wrap-generic-map $ {} $ |a 1
            :tags $ #{} :enum-generic-payload
        'wrap-generic-pair $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn wrap-generic-pair (left right)
            let
                pair $ RepeatedPayload :pair left right
              assert-type pair $ RepeatedPayload T
              , pair
          :examples $ []
          :schema $ quote $ Fn T T
            -> $ RepeatedPayload T
            :generics T
          :tests $ [] $ %{} 'TestEntry (:name |repeated-payload-shares-caller-variable)
            :code $ quote $ assert= (RepeatedPayload :pair 1 2) (wrap-generic-pair 1 2)
            :tags $ #{} :enum-generic-payload
        'wrap-generic-value $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn wrap-generic-value (value)
            let
                seed $ Result :ok value
              assert-type seed $ Result T String
              , seed
          :examples $ []
          :schema $ quote $ Fn T
            -> $ Result T String
            :generics T
          :tests $ [] $ %{} 'TestEntry (:name |preserves-direct-caller-variable)
            :code $ quote $ assert= (Result :ok |value) (wrap-generic-value |value)
            :tags $ #{} :enum-generic-payload
        'wrap-renamed-map $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn wrap-renamed-map (users)
            let
                seed $ Result :ok users
              assert-type seed $ Result (Map String U) String
              , seed
          :examples $ []
          :schema $ quote $ Fn (Map String U)
            -> $ Result (Map String U) String
            :generics U
          :tests $ [] $ %{} 'TestEntry (:name |generic-renaming-is-equivalent)
            :code $ quote $ assert=
              Result :ok $ {} $ |a |value
              wrap-renamed-map $ {} $ |a |value
            :tags $ #{} :enum-generic-payload
        'wrong-controller-call $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn wrong-controller-call ()
            let
                dispatch! $ fn (op)
                  fn-type $ Fn Number $ -> Unit
                  , &unit
                controller $ Controller :dispatch dispatch!
              (:dispatch controller) |wrong
              , &unit
          :examples $ []
        'wrong-controller-write $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn wrong-controller-write ()
            let
                state $ ref 0
              reset! state |wrong
              , &unit
          :examples $ []
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.callback-origin
          :require (app.callback-left :as left) (app.callback-right :as right)
    'app.callback-right $ %{} 'FileEntry
      :defs $ {} $ 'Item
        %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Item (:n Number)
          :examples $ []
          :schema $ quote StructDef
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.callback-right
    'app.callback-shape $ %{} 'FileEntry
      :defs $ {}
        'group-open-rows $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn group-open-rows (rows)
            group-by (&map:vals rows)
              fn (row)
                str $ .unwrap $ &map:get row :finished-time
          :examples $ []
          :schema $ quote $ Fn
            Map String $ Map Tag Dynamic
            -> $ Map String $ List (Map Tag Dynamic)
          :tests $ [] $ %{} 'TestEntry (:name |known-map-open-members)
            :code $ quote $ let
                row $ {} (:finished-time 7) (:title |task)
              assert=
                {} $ |7 $ [] row
                group-open-rows $ {} $ |one row
            :tags $ #{} :callback-container-shape :unit
        'group-open-rows-alias $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn group-open-rows-alias (rows)
            let
                group-items group-by
              group-items (&map:vals rows)
                fn (row)
                  str $ .unwrap $ &map:get row :finished-time
          :examples $ []
          :schema $ quote $ Fn
            Map String $ Map Tag Dynamic
            -> $ Map String $ List (Map Tag Dynamic)
          :tests $ [] $ %{} 'TestEntry (:name |callable-alias-known-map)
            :code $ quote $ let
                row $ {} (:finished-time 7) (:title |task)
              assert=
                group-open-rows $ {} $ |one row
                group-open-rows-alias $ {} $ |one row
            :tags $ #{} :callback-container-shape :unit
        'group-open-rows-arrow $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn group-open-rows-arrow (rows)
            -> rows (&map:vals)
              group-by $ fn (row)
                str $ .unwrap $ &map:get row :finished-time
          :examples $ []
          :schema $ quote $ Fn
            Map String $ Map Tag Dynamic
            -> $ Map String $ List (Map Tag Dynamic)
          :tests $ [] $ %{} 'TestEntry (:name |threaded-known-map)
            :code $ quote $ let
                row $ {} (:finished-time 7) (:title |task)
              assert=
                group-open-rows $ {} $ |one row
                group-open-rows-arrow $ {} $ |one row
            :tags $ #{} :callback-container-shape :unit
        'read-open-members $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn read-open-members (rows)
            map rows $ fn (row)
              .unwrap $ &map:get row :title
          :examples $ []
          :schema $ quote $ Fn
            List $ Map Tag Dynamic
            -> $ List Dynamic
          :tests $ [] $ %{} 'TestEntry (:name |map-keeps-member-dynamic)
            :code $ quote $ assert= ([] |task 42)
              read-open-members $ []
                {} $ :title |task
                {} $ :title 42
            :tags $ #{} :callback-container-shape :unit
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.callback-shape
    'app.collection-shadow $ %{} 'FileEntry
      :defs $ {}
        'NestedSequence $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defunion NestedSequence app.collection-value/Sequence Tag
          :examples $ []
          :schema $ quote UnionDef
          :tests $ [] $ %{} 'TestEntry (:name |nested-union-keeps-member-namespace)
            :code $ quote $ match nested-values
              (List items)
                assert= ([] 12 :block |sans) items
              _ $ raise |Expected-nested-list-member
            :tags $ #{} :collection-value-contract
        'Scalar $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defunion Scalar Bool Symbol
          :examples $ []
          :schema $ quote UnionDef
        'nested-values $ %{} 'CodeEntry (:doc |)
          :code $ quote $ def nested-values ([] 12 :block |sans)
          :examples $ []
          :schema $ quote NestedSequence
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.collection-shadow
    'app.collection-value $ %{} 'FileEntry
      :defs $ {}
        'DecisionField $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defunion DecisionField String (Option Scalar)
          :examples $ []
          :schema $ quote UnionDef
        'Pair $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defunion Pair String (Tuple Number String)
          :examples $ []
          :schema $ quote UnionDef
        'Scalar $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defunion Scalar String Number Tag
          :examples $ []
          :schema $ quote UnionDef
          :tests $ [] $ %{} 'TestEntry (:name |mixed-collection-initializers)
            :code $ quote $ do
              assert=
                {} (:width 12) (:display :block) (:font-family |sans)
                , style
              assert= ([] 12 :block |sans) values
              assert= (#{} 12 :block |sans) members
              assert=
                Some $ [] 12 :block |sans
                get nested :items
              match sequence-value
                (List items) (assert= values items)
                (String text) (raise |Expected-list-member)
              match pair-value
                (Tuple pair)
                  do
                    assert= 12 $ nth pair 0
                    assert= |ready $ nth pair 1
                (String text) (raise |Expected-tuple-member)
            :tags $ #{} :collection-value-contract
        'Sequence $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defunion Sequence String (List Scalar)
          :examples $ []
          :schema $ quote UnionDef
        'keep-fields $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn keep-fields (text date time)
            MapEntryDecision :keep |id $ {} (:text text) (:date date) (:time time)
          :examples $ []
          :schema $ quote $ Fn String (Option String) (Option Number)
            -> $ MapEntryDecision String $ Map Tag DecisionField
          :tests $ [] $ %{} 'TestEntry (:name |keeps-heterogeneous-field-map)
            :code $ quote $ match
              keep-fields |hello (Some |2026) (Some 123)
              (:keep key fields)
                do (assert= |id key)
                  assert= 3 $ count fields
              (:drop) (raise |unexpected-drop)
            :tags $ #{} :collection-value-contract
        'members $ %{} 'CodeEntry (:doc |)
          :code $ quote $ def members (#{} 12 :block |sans)
          :examples $ []
          :schema $ quote $ Set Scalar
        'nested $ %{} 'CodeEntry (:doc |)
          :code $ quote $ def nested
            {} $ :items $ [] 12 :block |sans
          :examples $ []
          :schema $ quote $ Map Tag (List Scalar)
        'pair-value $ %{} 'CodeEntry (:doc |)
          :code $ quote $ def pair-value ([] 12 |ready)
          :examples $ []
          :schema $ quote Pair
        'sequence-value $ %{} 'CodeEntry (:doc |)
          :code $ quote $ def sequence-value ([] 12 :block |sans)
          :examples $ []
          :schema $ quote Sequence
        'style $ %{} 'CodeEntry (:doc |)
          :code $ quote $ def style
            {} (:width 12) (:display :block) (:font-family |sans)
          :examples $ []
          :schema $ quote $ Map Tag Scalar
        'values $ %{} 'CodeEntry (:doc |)
          :code $ quote $ def values ([] 12 :block |sans)
          :examples $ []
          :schema $ quote $ List Scalar
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.collection-value
    'app.dynamic-construction $ %{} 'FileEntry
      :defs $ {}
        'EmptyBox $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct EmptyBox
          :examples $ []
          :schema $ quote StructDef
        'PairBox $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct PairBox (:a Dynamic) (:b Dynamic)
          :examples $ []
          :schema $ quote StructDef
        'checked-create $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn checked-create (prototype key value)
            try
              %{} prototype $ key value
              fn (_error) :failed
          :examples $ []
          :schema $ quote $ Fn StructDef Dynamic Dynamic (-> Dynamic)
          :tests $ []
            %{} 'TestEntry (:name |scalar)
              :code $ quote $ do
                assert= (Box :value 1) (checked-create Box :value 1)
                assert= :failed $ checked-create Box :value |wrong
              :tags $ #{} :checked-struct-construction :unit
            %{} 'TestEntry (:name |list)
              :code $ quote $ do
                assert=
                  ListBox :items $ [] 1 2
                  checked-create ListBox :items $ [] 1 2
                assert= :failed $ checked-create ListBox :items $ [] |wrong
              :tags $ #{} :checked-struct-construction :unit
            %{} 'TestEntry (:name |map)
              :code $ quote $ do
                assert=
                  MapBox :items $ {} $ :a ([] 1)
                  checked-create MapBox :items $ {} $ :a ([] 1)
                assert= :failed $ checked-create MapBox :items $ {}
                  :a $ [] |wrong
              :tags $ #{} :checked-struct-construction :unit
            %{} 'TestEntry (:name |set)
              :code $ quote $ do
                assert=
                  SetBox :items $ #{} 1 2
                  checked-create SetBox :items $ #{} 1 2
                assert= :failed $ checked-create SetBox :items $ #{} |wrong
              :tags $ #{} :checked-struct-construction :unit
            %{} 'TestEntry (:name |nominal)
              :code $ quote $ do
                assert=
                  NominalBox :user $ app.field-owner/User :name |one
                  checked-create NominalBox :user $ app.field-owner/User :name |one
                assert= :failed $ checked-create NominalBox :user $ app.field-consumer/User :name |other
              :tags $ #{} :checked-struct-construction :unit
            %{} 'TestEntry (:name |alias)
              :code $ quote $ do
                assert=
                  AliasBox :user $ app.field-owner/User :name |one
                  checked-create AliasBox :user $ app.field-owner/User :name |one
                assert= :failed $ checked-create AliasBox :user $ app.field-consumer/User :name |other
              :tags $ #{} :checked-struct-construction :unit
            %{} 'TestEntry (:name |applied)
              :code $ quote $ do
                assert=
                  AppliedBox :item $ GenericBox :items $ [] 1
                  checked-create AppliedBox :item $ GenericBox :items $ [] 1
                assert= :failed $ checked-create AppliedBox :item $ GenericBox :items ([] |wrong)
              :tags $ #{} :checked-struct-construction :unit
            %{} 'TestEntry (:name |enum-payload)
              :code $ quote $ do
                assert=
                  OptionBox :item $ Some 1
                  checked-create OptionBox :item $ Some 1
                assert= :failed $ checked-create OptionBox :item $ Some |wrong
              :tags $ #{} :checked-struct-construction :unit
            %{} 'TestEntry (:name |empty-and-open)
              :code $ quote $ do
                assert=
                  ListBox :items $ []
                  checked-create ListBox :items $ []
                assert=
                  OpenBox :items $ [] 1 |two &unit
                  checked-create OpenBox :items $ [] 1 |two &unit
                assert=
                  GenericBox :items $ [] 1
                  checked-create GenericBox :items $ [] 1
              :tags $ #{} :checked-struct-construction :unit
            %{} 'TestEntry (:name |field-name-boundary)
              :code $ quote $ do
                assert=
                  ListBox :items $ [] 1
                  checked-create ListBox |items $ [] 1
                assert= :failed $ checked-create ListBox :missing $ [] 1
                assert= :failed $ checked-create ListBox 42 $ [] 1
              :tags $ #{} :checked-struct-construction :unit
            %{} 'TestEntry (:name |symbol-field-name)
              :code $ quote $ assert=
                ListBox :items $ [] 1
                checked-create ListBox 'items $ [] 1
              :tags $ #{} :checked-struct-construction :unit
        'checked-empty $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn checked-empty (prototype)
            try (%{} prototype)
              fn (_error) :failed
          :examples $ []
          :schema $ quote $ Fn StructDef (-> Dynamic) (:open :reflect)
          :tests $ [] $ %{} 'TestEntry (:name |zero-field-and-missing)
            :code $ quote $ do
              assert=
                checked-map EmptyBox $ {}
                checked-empty EmptyBox
              assert= true $ let
                  check-empty! $ fn ()
                    fn-type $ Fn (-> Bool) (:open :reflect)
                    &struct? $ checked-empty EmptyBox
                check-empty!
              assert= :failed $ checked-empty PairBox
              assert= :failed $ checked-map EmptyBox $ {} (:extra &unit)
            :tags $ #{} :checked-struct-construction :unit
        'checked-map $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn checked-map (prototype fields)
            try (&struct:from-map prototype fields)
              fn (_error) :failed
          :examples $ []
          :schema $ quote $ Fn StructDef (Map Dynamic Dynamic) (-> Dynamic)
          :tests $ []
            %{} 'TestEntry (:name |complete-and-immutable)
              :code $ quote $ let
                  fields $ {} (:b |two) (:a &unit)
                assert= (PairBox :a &unit :b |two) (checked-map PairBox fields)
                assert=
                  {} (:b |two) (:a &unit)
                  , fields
              :tags $ #{} :checked-struct-construction :unit
            %{} 'TestEntry (:name |missing-and-extra)
              :code $ quote $ do
                assert= :failed $ checked-map PairBox $ {} (:a &unit)
                assert= :failed $ checked-map PairBox $ {} (:a &unit) (:b &unit) (:extra &unit)
                assert= :failed $ checked-map PairBox $ {} (:a &unit) (:extra &unit)
              :tags $ #{} :checked-struct-construction :unit
            %{} 'TestEntry (:name |normalized-duplicate)
              :code $ quote $ do
                assert= :failed $ checked-map PairBox $ {} (:a &unit) (|a 2)
                assert= :failed $ checked-map PairBox $ {} (|a &unit) (|b 2) (:a 3)
              :tags $ #{} :checked-struct-construction :unit
        'checked-map-field $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn checked-map-field (prototype key value)
            try
              &struct:from-map prototype $ {} $ key value
              fn (_error) :failed
          :examples $ []
          :schema $ quote $ Fn StructDef Dynamic Dynamic (-> Dynamic)
          :tests $ []
            %{} 'TestEntry (:name |scalar)
              :code $ quote $ do
                assert= (Box :value 1) (checked-map-field Box :value 1)
                assert= :failed $ checked-map-field Box :value |wrong
              :tags $ #{} :checked-struct-construction :unit
            %{} 'TestEntry (:name |list)
              :code $ quote $ do
                assert=
                  ListBox :items $ [] 1 2
                  checked-map-field ListBox :items $ [] 1 2
                assert= :failed $ checked-map-field ListBox :items $ [] |wrong
              :tags $ #{} :checked-struct-construction :unit
            %{} 'TestEntry (:name |map)
              :code $ quote $ do
                assert=
                  MapBox :items $ {} $ :a ([] 1)
                  checked-map-field MapBox :items $ {} $ :a ([] 1)
                assert= :failed $ checked-map-field MapBox :items $ {}
                  :a $ [] |wrong
              :tags $ #{} :checked-struct-construction :unit
            %{} 'TestEntry (:name |set)
              :code $ quote $ do
                assert=
                  SetBox :items $ #{} 1 2
                  checked-map-field SetBox :items $ #{} 1 2
                assert= :failed $ checked-map-field SetBox :items $ #{} |wrong
              :tags $ #{} :checked-struct-construction :unit
            %{} 'TestEntry (:name |nominal)
              :code $ quote $ do
                assert=
                  NominalBox :user $ app.field-owner/User :name |one
                  checked-map-field NominalBox :user $ app.field-owner/User :name |one
                assert= :failed $ checked-map-field NominalBox :user $ app.field-consumer/User :name |other
              :tags $ #{} :checked-struct-construction :unit
            %{} 'TestEntry (:name |alias)
              :code $ quote $ do
                assert=
                  AliasBox :user $ app.field-owner/User :name |one
                  checked-map-field AliasBox :user $ app.field-owner/User :name |one
                assert= :failed $ checked-map-field AliasBox :user $ app.field-consumer/User :name |other
              :tags $ #{} :checked-struct-construction :unit
            %{} 'TestEntry (:name |applied)
              :code $ quote $ do
                assert=
                  AppliedBox :item $ GenericBox :items $ [] 1
                  checked-map-field AppliedBox :item $ GenericBox :items $ [] 1
                assert= :failed $ checked-map-field AppliedBox :item $ GenericBox :items ([] |wrong)
              :tags $ #{} :checked-struct-construction :unit
            %{} 'TestEntry (:name |enum-payload)
              :code $ quote $ do
                assert=
                  OptionBox :item $ Some 1
                  checked-map-field OptionBox :item $ Some 1
                assert= :failed $ checked-map-field OptionBox :item $ Some |wrong
              :tags $ #{} :checked-struct-construction :unit
            %{} 'TestEntry (:name |empty-and-open)
              :code $ quote $ do
                assert=
                  ListBox :items $ []
                  checked-map-field ListBox :items $ []
                assert=
                  OpenBox :items $ [] 1 |two &unit
                  checked-map-field OpenBox :items $ [] 1 |two &unit
                assert=
                  GenericBox :items $ [] 1
                  checked-map-field GenericBox :items $ [] 1
              :tags $ #{} :checked-struct-construction :unit
            %{} 'TestEntry (:name |field-name-boundary)
              :code $ quote $ do
                assert=
                  ListBox :items $ [] 1
                  checked-map-field ListBox |items $ [] 1
                assert= :failed $ checked-map-field ListBox :missing $ [] 1
                assert= :failed $ checked-map-field ListBox 42 $ [] 1
              :tags $ #{} :checked-struct-construction :unit
            %{} 'TestEntry (:name |symbol-map-key-rejected)
              :code $ quote $ assert= :failed
                checked-map-field ListBox 'items $ [] 1
              :tags $ #{} :checked-struct-construction :unit
        'checked-pairs $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn checked-pairs (prototype k1 v1 k2 v2)
            try
              %{} prototype (k1 v1) (k2 v2)
              fn (_error) :failed
          :examples $ []
          :schema $ quote $ Fn StructDef Dynamic Dynamic Dynamic Dynamic (-> Dynamic)
          :tests $ [] $ %{} 'TestEntry (:name |complete-order-and-duplicate)
            :code $ quote $ do
              assert= (PairBox :a &unit :b |two) (checked-pairs PairBox :b |two :a &unit)
              assert= :failed $ checked-pairs PairBox :a &unit |a 2
              assert= :failed $ checked-pairs PairBox :missing &unit :b 2
            :tags $ #{} :checked-struct-construction :unit
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.dynamic-construction
          :require $ app.dynamic-write :refer $ Box ListBox MapBox SetBox NominalBox AliasBox AppliedBox GenericBox OptionBox OpenBox
    'app.dynamic-write $ %{} 'FileEntry
      :defs $ {}
        'AliasBox $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct AliasBox (:user app.dynamic-write/UserAlias)
          :examples $ []
          :schema $ quote StructDef
        'AppliedBox $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct AppliedBox
            :item $ app.dynamic-write/GenericBox Number
          :examples $ []
          :schema $ quote StructDef
        'Box $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Box (:value Number)
          :examples $ []
          :schema $ quote StructDef
        'FunctionBox $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct FunctionBox
            :apply $ Fn Number $ -> Number
          :examples $ []
          :schema $ quote StructDef
        'GenericBox $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct GenericBox (:generics T)
            :items $ List T
          :examples $ []
          :schema $ quote StructDef
        'HostScalarBox $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct HostScalarBox
            :value $ JsNullish Number
          :examples $ []
          :schema $ quote StructDef
        'ListBox $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct ListBox
            :items $ List Number
          :examples $ []
          :schema $ quote StructDef
        'MapBox $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct MapBox
            :items $ Map Tag $ List Number
          :examples $ []
          :schema $ quote StructDef
        'NestedRefBox $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct NestedRefBox (:item app.dynamic-write/RefBox)
          :examples $ []
          :schema $ quote StructDef
        'NominalBox $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct NominalBox (:user app.field-owner/User)
          :examples $ []
          :schema $ quote StructDef
        'NullishFunctionBox $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct NullishFunctionBox
            :value $ JsNullish $ Fn Number (-> Number)
          :examples $ []
          :schema $ quote StructDef
        'OpenBox $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct OpenBox
            :items $ List Dynamic
          :examples $ []
          :schema $ quote StructDef
        'OpenCallableBox $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct OpenCallableBox (:apply AnyFn)
          :examples $ []
          :schema $ quote StructDef
        'OpenRefBox $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct OpenRefBox
            :cell $ Ref Dynamic
          :examples $ []
          :schema $ quote StructDef
        'OptionBox $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct OptionBox
            :item $ Option Number
          :examples $ []
          :schema $ quote StructDef
        'RefBox $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct RefBox
            :cell $ Ref Number
          :examples $ []
          :schema $ quote StructDef
        'SetBox $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct SetBox
            :items $ Set Number
          :examples $ []
          :schema $ quote StructDef
        'UserAlias $ %{} 'CodeEntry (:doc |)
          :code $ quote $ def UserAlias app.field-owner/User
          :examples $ []
          :schema $ quote StructDef
        'checked-assoc $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn checked-assoc (base key value)
            match (&struct:try-with base key value)
              (:ok updated) updated
              (:err _error) :failed
          :examples $ []
          :schema $ quote $ Fn Dynamic Dynamic Dynamic (-> Dynamic) (:open :reflect)
          :tests $ []
            %{} 'TestEntry (:name |runtime-field-check)
              :code $ quote $ let
                  base $ Box :value 1
                assert= (Box :value 2) (checked-assoc base :value 2)
                assert= :failed $ checked-assoc base :value |wrong
                assert= :failed $ checked-assoc base :missing 2
                assert= (Box :value 1) base
              :tags $ #{} :checked-struct-write :struct-boundary :unit
            %{} 'TestEntry (:name |reject-wrong-list-element)
              :code $ quote $ let
                  base $ ListBox :items $ [] 1
                assert= :failed $ checked-assoc base :items $ [] |wrong
                assert=
                  ListBox :items $ [] 1
                  , base
              :tags $ #{} :checked-struct-write :deep-struct-boundary :unit
            %{} 'TestEntry (:name |reject-foreign-nominal)
              :code $ quote $ let
                  user $ app.field-owner/User :name |original
                  foreign $ app.field-consumer/User :name |foreign
                  base $ NominalBox :user user
                assert= :failed $ checked-assoc base :user foreign
                assert= (NominalBox :user user) base
              :tags $ #{} :checked-struct-write :nominal-struct-boundary :unit
            %{} 'TestEntry (:name |valid-list)
              :code $ quote $ let
                  base $ ListBox :items $ [] 1
                assert=
                  ListBox :items $ [] 2 3
                  checked-assoc base |items $ [] 2 3
                assert=
                  ListBox :items $ []
                  checked-assoc base :items $ []
                assert=
                  ListBox :items $ [] 1
                  , base
              :tags $ #{} :checked-struct-write :unit
            %{} 'TestEntry (:name |nested-map)
              :code $ quote $ let
                  base $ MapBox :items $ {}
                    :a $ [] 1
                assert=
                  MapBox :items $ {} $ :b ([] 2)
                  checked-assoc base :items $ {} $ :b ([] 2)
                assert=
                  MapBox :items $ {}
                  checked-assoc base :items $ {}
                assert= :failed $ checked-assoc base :items $ {}
                  |a $ [] 1
                assert= :failed $ checked-assoc base :items $ {}
                  :a $ [] |wrong
                assert=
                  MapBox :items $ {} $ :a ([] 1)
                  , base
              :tags $ #{} :checked-struct-write :unit
            %{} 'TestEntry (:name |set-members)
              :code $ quote $ let
                  base $ SetBox :items $ #{} 1
                assert=
                  SetBox :items $ #{} 2 3
                  checked-assoc base :items $ #{} 2 3
                assert= :failed $ checked-assoc base :items $ #{} |wrong
                assert=
                  SetBox :items $ #{} 1
                  , base
              :tags $ #{} :checked-struct-write :unit
            %{} 'TestEntry (:name |nominal-alias)
              :code $ quote $ let
                  user $ app.field-owner/User :name |one
                  next $ app.field-owner/User :name |two
                  base $ AliasBox :user user
                assert= (AliasBox :user next) (checked-assoc base :user next)
                assert= :failed $ checked-assoc base :user $ app.field-consumer/User :name |wrong
                assert= (AliasBox :user user) base
              :tags $ #{} :checked-struct-write :unit
            %{} 'TestEntry (:name |applied-nominal)
              :code $ quote $ let
                  one $ GenericBox :items $ [] 1
                  two $ GenericBox :items $ [] 2
                  base $ AppliedBox :item one
                assert= (AppliedBox :item two) (checked-assoc base :item two)
                assert= :failed $ checked-assoc base :item $ GenericBox :items ([] |wrong)
                assert= (AppliedBox :item one) base
              :tags $ #{} :checked-struct-write :unit
            %{} 'TestEntry (:name |enum-payload)
              :code $ quote $ let
                  base $ OptionBox :item None
                assert=
                  OptionBox :item $ Some 2
                  checked-assoc base :item $ Some 2
                assert= :failed $ checked-assoc base :item $ Some |wrong
                assert= (OptionBox :item None) base
              :tags $ #{} :checked-struct-write :unit
            %{} 'TestEntry (:name |explicit-open-leaf)
              :code $ quote $ let
                  base $ OpenBox :items $ []
                assert=
                  OpenBox :items $ [] 1 |two &unit
                  checked-assoc base :items $ [] 1 |two &unit
              :tags $ #{} :checked-struct-write :unit
            %{} 'TestEntry (:name |erased-generic-cannot-prove)
              :code $ quote $ let
                  base $ GenericBox :items $ [] 1
                assert= :failed $ checked-assoc base :items $ [] |wrong
                assert= :failed $ checked-assoc base :items $ [] 2
                assert=
                  GenericBox :items $ [] 1
                  , base
              :tags $ #{} :checked-struct-write :fail-closed-write :unit
            %{} 'TestEntry (:name |callable-signature-cannot-prove)
              :code $ quote $ let
                  base $ FunctionBox :apply number-id
                assert= :failed $ checked-assoc base :apply string-id
                assert= :failed $ checked-assoc base :apply number-id
                assert= (FunctionBox :apply number-id) base
              :tags $ #{} :checked-struct-write :fail-closed-write :unit
            %{} 'TestEntry (:name |mutable-payload-is-not-evidence)
              :code $ quote $ let
                  base $ RefBox :cell $ ref 1
                  next $ ref 2
                assert= :failed $ checked-assoc base :cell next
                assert= 1 $ deref $ :cell base
              :tags $ #{} :checked-struct-write :fail-closed-write :unit
            %{} 'TestEntry (:name |nested-mutable-payload-is-not-evidence)
              :code $ quote $ let
                  inner $ RefBox :cell $ ref 1
                  base $ NestedRefBox :item inner
                assert= :failed $ checked-assoc base :item inner
                assert= base $ NestedRefBox :item inner
              :tags $ #{} :checked-struct-write :fail-closed-write :unit
            %{} 'TestEntry (:name |nullish-scalar-boundary)
              :code $ quote $ let
                  verify! $ fn ()
                    fn-type $ Fn (-> Unit) (:features :js-ffi)
                    let
                        base $ HostScalarBox :value nil
                      assert= :failed $ checked-assoc base :value |wrong
                      assert= base $ checked-assoc base :value nil
                      assert= (HostScalarBox :value 2) (checked-assoc base :value 2)
                      assert= (HostScalarBox :value nil) base
                    , &unit
                verify!
              :tags $ #{} :checked-struct-write :unit
            %{} 'TestEntry (:name |explicit-open-ref)
              :code $ quote $ let
                  base $ OpenRefBox :cell $ ref (open-value 1)
                  next $ ref $ open-value |next
                assert= (OpenRefBox :cell next) (checked-assoc base :cell next)
                assert= :failed $ checked-assoc base :cell |not-ref
              :tags $ #{} :checked-struct-write :unit
            %{} 'TestEntry (:name |explicit-open-callable)
              :code $ quote $ let
                  base $ OpenCallableBox :apply number-id
                assert= (OpenCallableBox :apply string-id) (checked-assoc base :apply string-id)
                assert= :failed $ checked-assoc base :apply |not-fn
              :tags $ #{} :checked-struct-write :unit
            %{} 'TestEntry (:name |nullable-absence-NullishFunctionBox)
              :code $ quote $ let
                  verify! $ fn ()
                    fn-type $ Fn (-> Unit) (:features :js-ffi)
                    let
                        payload number-id
                        base $ NullishFunctionBox :value payload
                      assert= (NullishFunctionBox :value nil) (checked-assoc base :value nil)
                      assert= :failed $ checked-assoc base :value payload
                      assert= :failed $ checked-assoc base :value |wrong
                      assert= base $ NullishFunctionBox :value payload
                    , &unit
                verify!
              :tags $ #{} :checked-struct-write :nullable-write :unit
        'checked-assoc-at $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn checked-assoc-at (base key value)
            if
              and (&struct? base) (tag? key)
              &struct:assoc-at base 0 key value
              , :failed
          :examples $ []
          :schema $ quote $ Fn Dynamic Dynamic Dynamic (-> Dynamic) (:open :reflect)
          :tests $ []
            %{} 'TestEntry (:name |runtime-field-check)
              :code $ quote $ let
                  base $ Box :value 1
                assert= (Box :value 2) (checked-assoc-at base :value 2)
                assert= (Box :value 1) base
              :tags $ #{} :checked-struct-write :unit
            %{} 'TestEntry (:expect-trap true) (:name |reject-wrong-list-element)
              :code $ quote $ let
                  base $ ListBox :items $ [] 1
                checked-assoc-at base :items $ [] |wrong
              :tags $ #{} :checked-struct-write :unit
            %{} 'TestEntry (:expect-trap true) (:name |reject-foreign-nominal)
              :code $ quote $ let
                  user $ app.field-owner/User :name |original
                  foreign $ app.field-consumer/User :name |foreign
                  base $ NominalBox :user user
                checked-assoc-at base :user foreign
              :tags $ #{} :checked-struct-write :unit
            %{} 'TestEntry (:name |valid-list)
              :code $ quote $ let
                  base $ ListBox :items $ [] 1
                assert=
                  ListBox :items $ [] 2 3
                  checked-assoc-at base :items $ [] 2 3
                assert=
                  ListBox :items $ []
                  checked-assoc-at base :items $ []
                assert=
                  ListBox :items $ [] 1
                  , base
              :tags $ #{} :checked-struct-write :unit
            %{} 'TestEntry (:name |nested-map)
              :code $ quote $ let
                  base $ MapBox :items $ {}
                    :a $ [] 1
                assert=
                  MapBox :items $ {} $ :b ([] 2)
                  checked-assoc-at base :items $ {} $ :b ([] 2)
                assert=
                  MapBox :items $ {}
                  checked-assoc-at base :items $ {}
                assert=
                  MapBox :items $ {} $ :a ([] 1)
                  , base
              :tags $ #{} :checked-struct-write :unit
            %{} 'TestEntry (:name |set-members)
              :code $ quote $ let
                  base $ SetBox :items $ #{} 1
                assert=
                  SetBox :items $ #{} 2 3
                  checked-assoc-at base :items $ #{} 2 3
                assert=
                  SetBox :items $ #{} 1
                  , base
              :tags $ #{} :checked-struct-write :unit
            %{} 'TestEntry (:name |nominal-alias)
              :code $ quote $ let
                  user $ app.field-owner/User :name |one
                  next $ app.field-owner/User :name |two
                  base $ AliasBox :user user
                assert= (AliasBox :user next) (checked-assoc-at base :user next)
                assert= (AliasBox :user user) base
              :tags $ #{} :checked-struct-write :unit
            %{} 'TestEntry (:name |applied-nominal)
              :code $ quote $ let
                  one $ GenericBox :items $ [] 1
                  two $ GenericBox :items $ [] 2
                  base $ AppliedBox :item one
                assert= (AppliedBox :item two) (checked-assoc-at base :item two)
                assert= (AppliedBox :item one) base
              :tags $ #{} :checked-struct-write :unit
            %{} 'TestEntry (:name |enum-payload)
              :code $ quote $ let
                  base $ OptionBox :item None
                assert=
                  OptionBox :item $ Some 2
                  checked-assoc-at base :item $ Some 2
                assert= (OptionBox :item None) base
              :tags $ #{} :checked-struct-write :unit
            %{} 'TestEntry (:name |explicit-open-leaf)
              :code $ quote $ let
                  base $ OpenBox :items $ []
                assert=
                  OpenBox :items $ [] 1 |two &unit
                  checked-assoc-at base :items $ [] 1 |two &unit
              :tags $ #{} :checked-struct-write :unit
            %{} 'TestEntry (:expect-trap true) (:name |runtime-field-check-reject-type)
              :code $ quote $ let
                  base $ Box :value 1
                checked-assoc-at base :value |wrong
              :tags $ #{} :checked-struct-write :unit
            %{} 'TestEntry (:expect-trap true) (:name |runtime-field-check-reject-missing)
              :code $ quote $ let
                  base $ Box :value 1
                checked-assoc-at base :missing 2
              :tags $ #{} :checked-struct-write :unit
            %{} 'TestEntry (:expect-trap true) (:name |nested-map-reject-key)
              :code $ quote $ let
                  base $ MapBox :items $ {}
                    :a $ [] 1
                checked-assoc-at base :items $ {} $ |a ([] 1)
              :tags $ #{} :checked-struct-write :unit
            %{} 'TestEntry (:expect-trap true) (:name |nested-map-reject-value)
              :code $ quote $ let
                  base $ MapBox :items $ {}
                    :a $ [] 1
                checked-assoc-at base :items $ {} $ :a ([] |wrong)
              :tags $ #{} :checked-struct-write :unit
            %{} 'TestEntry (:expect-trap true) (:name |set-members-reject)
              :code $ quote $ let
                  base $ SetBox :items $ #{} 1
                checked-assoc-at base :items $ #{} |wrong
              :tags $ #{} :checked-struct-write :unit
            %{} 'TestEntry (:expect-trap true) (:name |nominal-alias-reject)
              :code $ quote $ let
                  user $ app.field-owner/User :name |one
                  base $ AliasBox :user user
                checked-assoc-at base :user $ app.field-consumer/User :name |wrong
              :tags $ #{} :checked-struct-write :unit
            %{} 'TestEntry (:expect-trap true) (:name |applied-nominal-reject)
              :code $ quote $ let
                  one $ GenericBox :items $ [] 1
                  base $ AppliedBox :item one
                checked-assoc-at base :item $ GenericBox :items $ [] |wrong
              :tags $ #{} :checked-struct-write :unit
            %{} 'TestEntry (:expect-trap true) (:name |enum-payload-reject)
              :code $ quote $ let
                  base $ OptionBox :item None
                checked-assoc-at base :item $ Some |wrong
              :tags $ #{} :checked-struct-write :unit
        'checked-with $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn checked-with (base key value)
            match (&struct:try-with base key value)
              (:ok updated) updated
              (:err _error) :failed
          :examples $ []
          :schema $ quote $ Fn Dynamic Dynamic Dynamic (-> Dynamic) (:open :reflect)
          :tests $ []
            %{} 'TestEntry (:name |runtime-field-check)
              :code $ quote $ let
                  base $ Box :value 1
                assert= (Box :value 2) (checked-with base :value 2)
                assert= :failed $ checked-with base :value |wrong
                assert= :failed $ checked-with base :missing 2
                assert= (Box :value 1) base
              :tags $ #{} :checked-struct-write :struct-boundary :unit
            %{} 'TestEntry (:name |reject-wrong-list-element)
              :code $ quote $ let
                  base $ ListBox :items $ [] 1
                assert= :failed $ checked-with base :items $ [] |wrong
                assert=
                  ListBox :items $ [] 1
                  , base
              :tags $ #{} :checked-struct-write :deep-struct-boundary :unit
            %{} 'TestEntry (:name |reject-foreign-nominal)
              :code $ quote $ let
                  user $ app.field-owner/User :name |original
                  foreign $ app.field-consumer/User :name |foreign
                  base $ NominalBox :user user
                assert= :failed $ checked-with base :user foreign
                assert= (NominalBox :user user) base
              :tags $ #{} :checked-struct-write :nominal-struct-boundary :unit
            %{} 'TestEntry (:name |valid-list)
              :code $ quote $ let
                  base $ ListBox :items $ [] 1
                assert=
                  ListBox :items $ [] 2 3
                  checked-with base |items $ [] 2 3
                assert=
                  ListBox :items $ []
                  checked-with base :items $ []
                assert=
                  ListBox :items $ [] 1
                  , base
              :tags $ #{} :checked-struct-write :unit
            %{} 'TestEntry (:name |nested-map)
              :code $ quote $ let
                  base $ MapBox :items $ {}
                    :a $ [] 1
                assert=
                  MapBox :items $ {} $ :b ([] 2)
                  checked-with base :items $ {} $ :b ([] 2)
                assert=
                  MapBox :items $ {}
                  checked-with base :items $ {}
                assert= :failed $ checked-with base :items $ {}
                  |a $ [] 1
                assert= :failed $ checked-with base :items $ {}
                  :a $ [] |wrong
                assert=
                  MapBox :items $ {} $ :a ([] 1)
                  , base
              :tags $ #{} :checked-struct-write :unit
            %{} 'TestEntry (:name |set-members)
              :code $ quote $ let
                  base $ SetBox :items $ #{} 1
                assert=
                  SetBox :items $ #{} 2 3
                  checked-with base :items $ #{} 2 3
                assert= :failed $ checked-with base :items $ #{} |wrong
                assert=
                  SetBox :items $ #{} 1
                  , base
              :tags $ #{} :checked-struct-write :unit
            %{} 'TestEntry (:name |nominal-alias)
              :code $ quote $ let
                  user $ app.field-owner/User :name |one
                  next $ app.field-owner/User :name |two
                  base $ AliasBox :user user
                assert= (AliasBox :user next) (checked-with base :user next)
                assert= :failed $ checked-with base :user $ app.field-consumer/User :name |wrong
                assert= (AliasBox :user user) base
              :tags $ #{} :checked-struct-write :unit
            %{} 'TestEntry (:name |applied-nominal)
              :code $ quote $ let
                  one $ GenericBox :items $ [] 1
                  two $ GenericBox :items $ [] 2
                  base $ AppliedBox :item one
                assert= (AppliedBox :item two) (checked-with base :item two)
                assert= :failed $ checked-with base :item $ GenericBox :items ([] |wrong)
                assert= (AppliedBox :item one) base
              :tags $ #{} :checked-struct-write :unit
            %{} 'TestEntry (:name |enum-payload)
              :code $ quote $ let
                  base $ OptionBox :item None
                assert=
                  OptionBox :item $ Some 2
                  checked-with base :item $ Some 2
                assert= :failed $ checked-with base :item $ Some |wrong
                assert= (OptionBox :item None) base
              :tags $ #{} :checked-struct-write :unit
            %{} 'TestEntry (:name |explicit-open-leaf)
              :code $ quote $ let
                  base $ OpenBox :items $ []
                assert=
                  OpenBox :items $ [] 1 |two &unit
                  checked-with base :items $ [] 1 |two &unit
              :tags $ #{} :checked-struct-write :unit
            %{} 'TestEntry (:name |erased-generic-cannot-prove)
              :code $ quote $ let
                  base $ GenericBox :items $ [] 1
                assert= :failed $ checked-with base :items $ [] |wrong
                assert= :failed $ checked-with base :items $ [] 2
                assert=
                  GenericBox :items $ [] 1
                  , base
              :tags $ #{} :checked-struct-write :fail-closed-write :unit
            %{} 'TestEntry (:name |callable-signature-cannot-prove)
              :code $ quote $ let
                  base $ FunctionBox :apply number-id
                assert= :failed $ checked-with base :apply string-id
                assert= :failed $ checked-with base :apply number-id
                assert= (FunctionBox :apply number-id) base
              :tags $ #{} :checked-struct-write :fail-closed-write :unit
            %{} 'TestEntry (:name |mutable-payload-is-not-evidence)
              :code $ quote $ let
                  base $ RefBox :cell $ ref 1
                  next $ ref 2
                assert= :failed $ checked-with base :cell next
                assert= 1 $ deref $ :cell base
              :tags $ #{} :checked-struct-write :fail-closed-write :unit
            %{} 'TestEntry (:name |nested-mutable-payload-is-not-evidence)
              :code $ quote $ let
                  inner $ RefBox :cell $ ref 1
                  base $ NestedRefBox :item inner
                assert= :failed $ checked-with base :item inner
                assert= base $ NestedRefBox :item inner
              :tags $ #{} :checked-struct-write :fail-closed-write :unit
            %{} 'TestEntry (:name |nullish-scalar-boundary)
              :code $ quote $ let
                  verify! $ fn ()
                    fn-type $ Fn (-> Unit) (:features :js-ffi)
                    let
                        base $ HostScalarBox :value nil
                      assert= :failed $ checked-with base :value |wrong
                      assert= base $ checked-with base :value nil
                      assert= (HostScalarBox :value 2) (checked-with base :value 2)
                      assert= (HostScalarBox :value nil) base
                    , &unit
                verify!
              :tags $ #{} :checked-struct-write :unit
            %{} 'TestEntry (:name |explicit-open-ref)
              :code $ quote $ let
                  base $ OpenRefBox :cell $ ref (open-value 1)
                  next $ ref $ open-value |next
                assert= (OpenRefBox :cell next) (checked-with base :cell next)
                assert= :failed $ checked-with base :cell |not-ref
              :tags $ #{} :checked-struct-write :unit
            %{} 'TestEntry (:name |explicit-open-callable)
              :code $ quote $ let
                  base $ OpenCallableBox :apply number-id
                assert= (OpenCallableBox :apply string-id) (checked-with base :apply string-id)
                assert= :failed $ checked-with base :apply |not-fn
              :tags $ #{} :checked-struct-write :unit
            %{} 'TestEntry (:name |nullable-absence-NullishFunctionBox)
              :code $ quote $ let
                  verify! $ fn ()
                    fn-type $ Fn (-> Unit) (:features :js-ffi)
                    let
                        payload number-id
                        base $ NullishFunctionBox :value payload
                      assert= (NullishFunctionBox :value nil) (checked-with base :value nil)
                      assert= :failed $ checked-with base :value payload
                      assert= :failed $ checked-with base :value |wrong
                      assert= base $ NullishFunctionBox :value payload
                    , &unit
                verify!
              :tags $ #{} :checked-struct-write :nullable-write :unit
        'checked-with-at $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn checked-with-at (base key value)
            if (&struct? base) (&struct:with-at base 0 key value) :failed
          :examples $ []
          :schema $ quote $ Fn Dynamic Dynamic Dynamic (-> Dynamic) (:open :reflect)
          :tests $ []
            %{} 'TestEntry (:name |runtime-field-check)
              :code $ quote $ let
                  base $ Box :value 1
                assert= (Box :value 2) (checked-with-at base :value 2)
                assert= (Box :value 1) base
              :tags $ #{} :checked-struct-write :unit
            %{} 'TestEntry (:expect-trap true) (:name |reject-wrong-list-element)
              :code $ quote $ let
                  base $ ListBox :items $ [] 1
                checked-with-at base :items $ [] |wrong
              :tags $ #{} :checked-struct-write :unit
            %{} 'TestEntry (:expect-trap true) (:name |reject-foreign-nominal)
              :code $ quote $ let
                  user $ app.field-owner/User :name |original
                  foreign $ app.field-consumer/User :name |foreign
                  base $ NominalBox :user user
                checked-with-at base :user foreign
              :tags $ #{} :checked-struct-write :unit
            %{} 'TestEntry (:name |valid-list)
              :code $ quote $ let
                  base $ ListBox :items $ [] 1
                assert=
                  ListBox :items $ [] 2 3
                  checked-with-at base :items $ [] 2 3
                assert=
                  ListBox :items $ []
                  checked-with-at base :items $ []
                assert=
                  ListBox :items $ [] 1
                  , base
              :tags $ #{} :checked-struct-write :unit
            %{} 'TestEntry (:name |nested-map)
              :code $ quote $ let
                  base $ MapBox :items $ {}
                    :a $ [] 1
                assert=
                  MapBox :items $ {} $ :b ([] 2)
                  checked-with-at base :items $ {} $ :b ([] 2)
                assert=
                  MapBox :items $ {}
                  checked-with-at base :items $ {}
                assert=
                  MapBox :items $ {} $ :a ([] 1)
                  , base
              :tags $ #{} :checked-struct-write :unit
            %{} 'TestEntry (:name |set-members)
              :code $ quote $ let
                  base $ SetBox :items $ #{} 1
                assert=
                  SetBox :items $ #{} 2 3
                  checked-with-at base :items $ #{} 2 3
                assert=
                  SetBox :items $ #{} 1
                  , base
              :tags $ #{} :checked-struct-write :unit
            %{} 'TestEntry (:name |nominal-alias)
              :code $ quote $ let
                  user $ app.field-owner/User :name |one
                  next $ app.field-owner/User :name |two
                  base $ AliasBox :user user
                assert= (AliasBox :user next) (checked-with-at base :user next)
                assert= (AliasBox :user user) base
              :tags $ #{} :checked-struct-write :unit
            %{} 'TestEntry (:name |applied-nominal)
              :code $ quote $ let
                  one $ GenericBox :items $ [] 1
                  two $ GenericBox :items $ [] 2
                  base $ AppliedBox :item one
                assert= (AppliedBox :item two) (checked-with-at base :item two)
                assert= (AppliedBox :item one) base
              :tags $ #{} :checked-struct-write :unit
            %{} 'TestEntry (:name |enum-payload)
              :code $ quote $ let
                  base $ OptionBox :item None
                assert=
                  OptionBox :item $ Some 2
                  checked-with-at base :item $ Some 2
                assert= (OptionBox :item None) base
              :tags $ #{} :checked-struct-write :unit
            %{} 'TestEntry (:name |explicit-open-leaf)
              :code $ quote $ let
                  base $ OpenBox :items $ []
                assert=
                  OpenBox :items $ [] 1 |two &unit
                  checked-with-at base :items $ [] 1 |two &unit
              :tags $ #{} :checked-struct-write :unit
            %{} 'TestEntry (:expect-trap true) (:name |runtime-field-check-reject-type)
              :code $ quote $ let
                  base $ Box :value 1
                checked-with-at base :value |wrong
              :tags $ #{} :checked-struct-write :unit
            %{} 'TestEntry (:expect-trap true) (:name |runtime-field-check-reject-missing)
              :code $ quote $ let
                  base $ Box :value 1
                checked-with-at base :missing 2
              :tags $ #{} :checked-struct-write :unit
            %{} 'TestEntry (:expect-trap true) (:name |nested-map-reject-key)
              :code $ quote $ let
                  base $ MapBox :items $ {}
                    :a $ [] 1
                checked-with-at base :items $ {} $ |a ([] 1)
              :tags $ #{} :checked-struct-write :unit
            %{} 'TestEntry (:expect-trap true) (:name |nested-map-reject-value)
              :code $ quote $ let
                  base $ MapBox :items $ {}
                    :a $ [] 1
                checked-with-at base :items $ {} $ :a ([] |wrong)
              :tags $ #{} :checked-struct-write :unit
            %{} 'TestEntry (:expect-trap true) (:name |set-members-reject)
              :code $ quote $ let
                  base $ SetBox :items $ #{} 1
                checked-with-at base :items $ #{} |wrong
              :tags $ #{} :checked-struct-write :unit
            %{} 'TestEntry (:expect-trap true) (:name |nominal-alias-reject)
              :code $ quote $ let
                  user $ app.field-owner/User :name |one
                  base $ AliasBox :user user
                checked-with-at base :user $ app.field-consumer/User :name |wrong
              :tags $ #{} :checked-struct-write :unit
            %{} 'TestEntry (:expect-trap true) (:name |applied-nominal-reject)
              :code $ quote $ let
                  one $ GenericBox :items $ [] 1
                  base $ AppliedBox :item one
                checked-with-at base :item $ GenericBox :items $ [] |wrong
              :tags $ #{} :checked-struct-write :unit
            %{} 'TestEntry (:expect-trap true) (:name |enum-payload-reject)
              :code $ quote $ let
                  base $ OptionBox :item None
                checked-with-at base :item $ Some |wrong
              :tags $ #{} :checked-struct-write :unit
        'number-id $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn number-id (value) value
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'open-value $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn open-value (value) value
          :examples $ []
          :schema $ quote $ Fn Dynamic (-> Dynamic)
        'string-id $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn string-id (value) value
          :examples $ []
          :schema $ quote $ Fn String (-> String)
        'write-function $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn write-function (box f) (.assoc box :apply f)
          :examples $ []
          :schema $ quote $ Fn FunctionBox
            Fn Number $ -> Number
            -> FunctionBox
          :tests $ [] $ %{} 'TestEntry (:name |static-callable-evidence)
            :code $ quote $ let
                base $ FunctionBox :apply number-id
                updated $ write-function base number-id
              assert= 1 $
                :apply updated
                , 1
            :tags $ #{} :checked-struct-write :static-write :unit
        'write-function-core $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn write-function-core (box value) (assoc box :apply value)
          :examples $ []
          :schema $ quote $ Fn FunctionBox
            Fn Number $ -> Number
            -> FunctionBox
          :tests $ [] $ %{} 'TestEntry (:name |core-assoc-preserves-static-evidence)
            :code $ quote $ let
                base $ FunctionBox :apply number-id
                updated $ write-function-core base number-id
              assert= 1 $
                :apply updated
                , 1
            :tags $ #{} :checked-struct-write :static-write :unit
        'write-function-core-string $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn write-function-core-string (box value) (assoc box |apply value)
          :examples $ []
          :schema $ quote $ Fn FunctionBox
            Fn Number $ -> Number
            -> FunctionBox
          :tests $ [] $ %{} 'TestEntry (:name |core-assoc-preserves-static-evidence)
            :code $ quote $ let
                base $ FunctionBox :apply number-id
                updated $ write-function-core-string base number-id
              assert= 1 $
                :apply updated
                , 1
            :tags $ #{} :checked-struct-write :static-write :unit
        'write-function-string $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn write-function-string (box f) (&struct:assoc box |apply f)
          :examples $ []
          :schema $ quote $ Fn FunctionBox
            Fn Number $ -> Number
            -> FunctionBox
          :tests $ [] $ %{} 'TestEntry (:name |static-string-callable)
            :code $ quote $ let
                base $ FunctionBox :apply number-id
                updated $ write-function-string base number-id
              assert= 1 $
                :apply updated
                , 1
            :tags $ #{} :checked-struct-write :static-write :unit
        'write-function-with $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn write-function-with (box f) (&struct:with box |apply f)
          :examples $ []
          :schema $ quote $ Fn FunctionBox
            Fn Number $ -> Number
            -> FunctionBox
          :tests $ [] $ %{} 'TestEntry (:name |static-string-callable)
            :code $ quote $ let
                base $ FunctionBox :apply number-id
                updated $ write-function-with base number-id
              assert= 1 $
                :apply updated
                , 1
            :tags $ #{} :checked-struct-write :static-write :unit
        'write-generic $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn write-generic (box values) (.assoc box :items values)
          :examples $ []
          :schema $ quote $ Fn (GenericBox T) (List T)
            -> $ GenericBox T
            :generics T
          :tests $ [] $ %{} 'TestEntry (:name |static-method-evidence)
            :code $ quote $ let
                base $ GenericBox :items $ [] 1
              assert=
                GenericBox :items $ [] 2
                write-generic base $ [] 2
            :tags $ #{} :checked-struct-write :static-write :unit
        'write-generic-core $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn write-generic-core (box value) (assoc box :items value)
          :examples $ []
          :schema $ quote $ Fn (GenericBox T) (List T)
            -> $ GenericBox T
            :generics T
          :tests $ [] $ %{} 'TestEntry (:name |core-assoc-preserves-static-evidence)
            :code $ quote $ let
                base $ GenericBox :items $ [] 1
              assert=
                GenericBox :items $ [] 2
                write-generic-core base $ [] 2
            :tags $ #{} :checked-struct-write :static-write :unit
        'write-generic-string $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn write-generic-string (box values) (&struct:assoc box |items values)
          :examples $ []
          :schema $ quote $ Fn (GenericBox T) (List T)
            -> $ GenericBox T
            :generics T
          :tests $ [] $ %{} 'TestEntry (:name |static-string-generic)
            :code $ quote $ let
                base $ GenericBox :items $ [] 1
              assert=
                GenericBox :items $ [] 2
                write-generic-string base $ [] 2
            :tags $ #{} :checked-struct-write :static-write :unit
        'write-ref $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn write-ref (box value) (.assoc box :cell value)
          :examples $ []
          :schema $ quote $ Fn RefBox (Ref Number) (-> RefBox)
          :tests $ [] $ %{} 'TestEntry (:name |static-ref-evidence)
            :code $ quote $ let
                base $ RefBox :cell $ ref 1
                next $ ref 2
              assert= 2 $ deref $ :cell (write-ref base next)
            :tags $ #{} :checked-struct-write :static-write :unit
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.dynamic-write
    'app.empty-evidence $ %{} 'FileEntry
      :defs $ {}
        'accumulate $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn accumulate (limit)
            loop
                items $ {}
                n limit
              if (= n 0) items $ recur (.assoc items n n) (- n 1)
          :examples $ []
          :schema $ quote $ Fn Number
            -> $ Map Number Number
          :tests $ [] $ %{} 'TestEntry (:name |empty-loop-gains-members)
            :code $ quote $ do
              assert= ({}) (accumulate 0)
              assert=
                {} (1 1) (2 2)
                accumulate 2
            :tags $ #{} :empty-collection-evidence
        'accumulate-receiver-first $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn accumulate-receiver-first (limit)
            loop
                items $ {}
                n limit
              if (= n 0) items $ recur (items .assoc n n) (- n 1)
          :examples $ []
          :schema $ quote $ Fn Number
            -> $ Map Number Number
          :tests $ [] $ %{} 'TestEntry (:name |receiver-first-empty-loop-gains-members)
            :code $ quote $ do
              assert= ({}) (accumulate-receiver-first 0)
              assert=
                {} (1 1) (2 2)
                accumulate-receiver-first 2
            :tags $ #{} :empty-collection-evidence
        'aliased-assignment $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn aliased-assignment (value)
            let
                item value
              if (number? item)
                do
                  assert= true $ number? $ &+ item 1
                  calcit.js/set! item |changed
              , item
          :examples $ []
          :schema $ quote $ Fn Dynamic (-> Dynamic) (:features :js-ffi) (:open :reflect)
          :tests $ [] $ %{} 'TestEntry (:name |local-alias-write-contract)
            :code $ quote $ do
              assert= |changed $ aliased-assignment 1
              assert= |original $ aliased-assignment |original
            :tags $ #{} :empty-collection-assignment
        'dead-branch-assignment $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn dead-branch-assignment (value)
            if (number? value)
              do
                if true &unit $ calcit.js/set! value |changed
                &+ value 1
              , 0
          :examples $ []
          :schema $ quote $ Fn Dynamic (-> Number) (:features :js-ffi) (:open :reflect)
          :tests $ [] $ %{} 'TestEntry (:name |dead-write-keeps-live-evidence)
            :code $ quote $ assert= 2 (dead-branch-assignment 1)
            :tags $ #{} :empty-collection-assignment
        'empty-lookup $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn empty-lookup ()
            let
                items $ {}
              get items :missing
          :examples $ []
          :schema $ quote $ Fn
            -> $ Option Number
          :tests $ [] $ %{} 'TestEntry (:name |empty-map-accepts-lookup-key)
            :code $ quote $ assert= None (empty-lookup)
            :tags $ #{} :empty-collection-evidence
        'fold-counts $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn fold-counts (words)
            let
                init $ {}
              foldl words init $ fn (acc w)
                let
                    n $ -> (get acc w) (.unwrap-or 0)
                  assoc acc w $ inc n
          :examples $ []
          :schema $ quote $ Fn (List Tag)
            -> $ Map Tag Number
          :tests $ [] $ %{} 'TestEntry (:name |infers-empty-named-assoc-reducer)
            :code $ quote $ do
              assert=
                {} (:a 3) (:b 2) (:c 1)
                fold-counts $ [] :a :b :a :c :a :b
              assert= ({})
                fold-counts $ []
            :tags $ #{} :empty-collection-evidence
        'grow-list $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn grow-list ()
            let
                items $ []
              &list:append items 1
          :examples $ []
          :schema $ quote $ Fn
            -> $ List Number
          :tests $ [] $ %{} 'TestEntry (:name |empty-list-gains-member)
            :code $ quote $ assert= ([] 1) (grow-list)
            :tags $ #{} :empty-collection-evidence
        'grow-map $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn grow-map ()
            let
                items $ {}
              .assoc items |a 1
          :examples $ []
          :schema $ quote $ Fn
            -> $ Map String Number
          :tests $ [] $ %{} 'TestEntry (:name |immutable-map-growth)
            :code $ quote $ assert=
              {} $ |a 1
              grow-map
            :tags $ #{} :empty-collection-evidence
        'grow-set $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn grow-set ()
            let
                items $ #{}
              .include items 1
          :examples $ []
          :schema $ quote $ Fn
            -> $ Set Number
          :tests $ [] $ %{} 'TestEntry (:name |empty-set-gains-member)
            :code $ quote $ assert= (#{} 1) (grow-set)
            :tags $ #{} :empty-collection-evidence
        'incompatible-generics $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn incompatible-generics (xs ys flag)
            let
                result $ if flag xs ys
              assert-type result $ List T
              , result
          :examples $ []
          :schema $ quote $ Fn (List T) (List U) Bool
            -> $ List T
            :generics T U
        'list-alias $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn list-alias ()
            let
                items $ []
              assert-type items $ List Number
              , items
          :examples $ []
          :schema $ quote $ Fn
            -> $ List Number
          :tests $ [] $ %{} 'TestEntry (:name |empty-list-alias)
            :code $ quote $ assert= ([]) (list-alias)
            :tags $ #{} :empty-collection-evidence
        'map-alias $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn map-alias ()
            let
                items $ {}
              assert-type items $ Map String Number
              , items
          :examples $ []
          :schema $ quote $ Fn
            -> $ Map String Number
          :tests $ [] $ %{} 'TestEntry (:name |empty-map-alias)
            :code $ quote $ assert= ({}) (map-alias)
            :tags $ #{} :empty-collection-evidence
        'match-peer-assignment $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn match-peer-assignment (value choice)
            if (number? value)
              match choice
                (:some item)
                  do (calcit.js/set! value |changed) value
                _ $ &+ value 1
              , value
          :examples $ []
          :schema $ quote $ Fn Dynamic (Option Number) (-> Dynamic) (:features :js-ffi) (:open :reflect)
          :tests $ [] $ %{} 'TestEntry (:name |match-branches-use-independent-evidence)
            :code $ quote $ do
              assert= |changed $ match-peer-assignment 1 $ Some 2
              assert= 2 $ match-peer-assignment 1 None
            :tags $ #{} :empty-collection-assignment
        'narrowed-assignment $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn narrowed-assignment (value)
            if (number? value) (calcit.js/set! value |changed)
            , value
          :examples $ []
          :schema $ quote $ Fn Dynamic (-> Dynamic) (:features :js-ffi) (:open :reflect)
          :tests $ [] $ %{} 'TestEntry (:name |dynamic-binding-keeps-write-contract)
            :code $ quote $ do
              assert= |changed $ narrowed-assignment 1
              assert= |original $ narrowed-assignment |original
            :tags $ #{} :empty-collection-assignment
        'nested-empty $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn nested-empty ()
            let
                rows $ [] $ {}
              assert-type rows $ List $ Map String Number
              , rows
          :examples $ []
          :schema $ quote $ Fn
            -> $ List $ Map String Number
          :tests $ [] $ %{} 'TestEntry (:name |nested-empty-map)
            :code $ quote $ assert=
              [] $ {}
              nested-empty
            :tags $ #{} :empty-collection-evidence
        'open-map $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn open-map (items)
            assert-type items $ Map String Number
          :examples $ []
          :schema $ quote $ Fn (Map Dynamic Dynamic)
            -> $ Map String Number
        'rebound-map $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn rebound-map ()
            let
                items $ {}
              calcit.js/set! items $ {} $ |a |wrong
              assert-type items $ Map String Number
          :examples $ []
          :schema $ quote $ Fn
            -> $ Map String Number
            :features :js-ffi
        'recursive-nullish-exit $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn recursive-nullish-exit (depth)
            if (> depth 1)
              recur $ dec depth
              if (= depth 1) |found nil
          :examples $ []
          :schema $ quote $ Fn Number
            -> $ JsNullish String
            :features :js-ffi
          :tests $ [] $ %{} 'TestEntry (:name |recur-keeps-base-exits)
            :code $ quote $ let
                verify! $ fn ()
                  fn-type $ Fn (-> Unit) (:features :js-ffi)
                  assert= |found $ recursive-nullish-exit 3
                  assert= |found $ recursive-nullish-exit 1
                  assert= true $ js-nullish? $ recursive-nullish-exit 0
                  , &unit
              verify!
            :tags $ #{} :recursive-nullable-exit
        'ref-invariant $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn ref-invariant ()
            let
                cell $ ref $ assert-type ({}) (Map String Number)
              assert-type cell $ Ref $ Map String Dynamic
          :examples $ []
        'result-seed $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn result-seed ()
            let
                seed $ Result :ok $ {}
              assert-type seed $ Result (Map String Number) String
              , seed
          :examples $ []
          :schema $ quote $ Fn
            -> $ Result (Map String Number) String
          :tests $ [] $ %{} 'TestEntry (:name |empty-result-payload)
            :code $ quote $ assert=
              Result :ok $ {}
              result-seed
            :tags $ #{} :empty-collection-evidence
        'set-alias $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn set-alias ()
            let
                items $ #{}
              assert-type items $ Set Number
              , items
          :examples $ []
          :schema $ quote $ Fn
            -> $ Set Number
          :tests $ [] $ %{} 'TestEntry (:name |empty-set-alias)
            :code $ quote $ assert= (#{}) (set-alias)
            :tags $ #{} :empty-collection-evidence
        'shadow-map $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn shadow-map (raw)
            let
                items $ {}
              let
                  items raw
                assert-type items $ Map String Number
          :examples $ []
          :schema $ quote $ Fn (Map Dynamic Dynamic)
            -> $ Map String Number
        'shadowed-assignment $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn shadowed-assignment (value)
            if (number? value)
              do
                let
                    value 1
                  calcit.js/set! value 2
                  assert= 2 value
                assert= 2 $ &+ value 1
                calcit.js/set! value |changed
            , value
          :examples $ []
          :schema $ quote $ Fn Dynamic (-> Dynamic) (:features :js-ffi) (:open :reflect)
          :tests $ [] $ %{} 'TestEntry (:name |shadowing-restores-outer-contract)
            :code $ quote $ assert= |changed (shadowed-assignment 1)
            :tags $ #{} :empty-collection-assignment
        'shadowed-match-assignment $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn shadowed-match-assignment (value choice)
            if (number? value)
              do
                match choice
                  (:some value) (calcit.js/set! value 2)
                  (:none) &unit
                &+ value 1
              , 0
          :examples $ []
          :schema $ quote $ Fn Dynamic (Option Number) (-> Number) (:features :js-ffi) (:open :reflect)
          :tests $ [] $ %{} 'TestEntry (:name |payload-binding-does-not-write-outer-local)
            :code $ quote $ do
              assert= 2 $ shadowed-match-assignment 1 $ Some 8
              assert= 2 $ shadowed-match-assignment 1 None
            :tags $ #{} :empty-collection-assignment
        'stale-assignment $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn stale-assignment (value)
            if (number? value)
              do (calcit.js/set! value |changed) (&+ value 1)
              , 0
          :examples $ []
          :schema $ quote $ Fn Dynamic (-> Number) (:features :js-ffi) (:open :reflect)
        'stale-branch-assignment $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn stale-branch-assignment (value flag)
            if (number? value)
              do
                if flag $ calcit.js/set! value |changed
                &+ value 1
              , 0
          :examples $ []
          :schema $ quote $ Fn Dynamic Bool (-> Number) (:features :js-ffi) (:open :reflect)
        'stale-let-assignment $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn stale-let-assignment (value)
            if (number? value)
              do
                let
                    ignored 0
                  calcit.js/set! value |changed
                &+ value 1
              , 0
          :examples $ []
          :schema $ quote $ Fn Dynamic (-> Number) (:features :js-ffi) (:open :reflect)
        'stale-match-assignment $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn stale-match-assignment (value choice)
            if (number? value)
              do
                match choice
                  (:some item) (calcit.js/set! value |changed)
                  (:none) &unit
                &+ value 1
              , 0
          :examples $ []
          :schema $ quote $ Fn Dynamic (Option Number) (-> Number) (:features :js-ffi) (:open :reflect)
        'typed-assignment $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn typed-assignment ()
            let
                items $ assert-type ({}) (Map String Number)
              calcit.js/set! items $ {} $ |a 1
              , items
          :examples $ []
          :schema $ quote $ Fn
            -> $ Map String Number
            :features :js-ffi
          :tests $ [] $ %{} 'TestEntry (:name |assignment-preserves-explicit-contract)
            :code $ quote $ assert=
              {} $ |a 1
              typed-assignment
            :tags $ #{} :empty-collection-assignment
        'typed-ref $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn typed-ref ()
            let
                slot $ ref $ assert-type ({}) (Map String Number)
              reset! slot $ {} $ |a 1
              deref slot
          :examples $ []
          :schema $ quote $ Fn
            -> $ Map String Number
          :tests $ [] $ %{} 'TestEntry (:name |explicit-ref-initializer-contract)
            :code $ quote $ assert=
              {} $ |a 1
              typed-ref
            :tags $ #{} :empty-collection-ref
        'wrong-grown-list $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn wrong-grown-list ()
            let
                items $ []
              assert-type (.append items |wrong) (List Number)
          :examples $ []
        'wrong-grown-map $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn wrong-grown-map ()
            let
                items $ {}
              assert-type (&map:assoc items |a |wrong) (Map String Number)
          :examples $ []
        'wrong-grown-set $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn wrong-grown-set ()
            let
                items $ #{}
              assert-type (.include items |wrong) (Set Number)
          :examples $ []
        'wrong-map-member $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn wrong-map-member ()
            let
                items $ {} $ |a |wrong
              assert-type items $ Map String Number
          :examples $ []
        'wrong-match-payload-assignment $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn wrong-match-payload-assignment (value choice)
            match choice
              (:some value) (calcit.js/set! value |wrong)
              (:none) &unit
            , value
          :examples $ []
          :schema $ quote $ Fn Dynamic (Option Number) (-> Dynamic) (:features :js-ffi)
        'wrong-ref-alias $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn wrong-ref-alias ()
            let
                cell $ ref $ assert-type ({}) (Map String Number)
                alias cell
              reset! alias $ {} $ |a |wrong
          :examples $ []
        'wrong-ref-write $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn wrong-ref-write ()
            let
                cell $ ref $ {}
              reset! cell $ {} $ |a 1
          :examples $ []
        'wrong-typed-assignment $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn wrong-typed-assignment (value)
            if (number? value) (calcit.js/set! value |wrong)
            , value
          :examples $ []
          :schema $ quote $ Fn Number (-> Number) (:features :js-ffi) (:open :reflect)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.empty-evidence
    'app.empty-fields $ %{} 'FileEntry
      :defs $ {}
        'Fields $ %{} 'CodeEntry
          :doc "|Option fields keep the contract of proven empty container literals."
          :code $ quote $ defstruct Fields
            :mapping $ Option $ Map Tag String
            :items $ Option $ List Number
            :members $ Option $ Set String
          :examples $ []
          :schema $ quote StructDef
        'open-map $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn open-map () ({})
          :examples $ []
          :schema $ quote $ Fn
            -> $ Map Tag Dynamic
        'verify-empty $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn verify-empty ()
            let
                value $ Fields :mapping
                  Some $ {}
                  , :items
                    Some $ []
                    , :members $ Some (#{})
              assert=
                Some $ {}
                :mapping value
              assert=
                Some $ []
                :items value
              assert=
                Some $ #{}
                :members value
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
          :tests $ [] $ %{} 'TestEntry (:name |option-empty-container-literals)
            :code $ quote $ verify-empty
            :tags $ #{} :optional-empty-field
        'verify-nil $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn verify-nil ()
            let
                value $ Fields :mapping None :items None :members None
              assert= None $ :mapping value
              assert= None $ :items value
              assert= None $ :members value
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
          :tests $ [] $ %{} 'TestEntry (:name |option-none-container-fields)
            :code $ quote $ verify-nil
            :tags $ #{} :optional-empty-field
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.empty-fields
    'app.field-consumer $ %{} 'FileEntry
      :defs $ {}
        'User $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct User (:name String)
          :examples $ []
          :schema $ quote StructDef
        'make-local-user $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-local-user () (User :name |Caller)
          :examples $ []
          :schema $ quote $ Fn (-> User)
        'verify-generic $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn verify-generic ()
            let
                user $ owner/make-user
                value $ owner/Envelope :user user :value 42
              assert-type (:value value) Number
              assert= 42 $ :value value
              assert= |Ada $ :name $ :user value
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
          :tests $ [] $ %{} 'TestEntry (:name |declaration-owned-generic)
            :code $ quote $ verify-generic
            :tags $ #{} :struct-field-origin
        'verify-generic-origin $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn verify-generic-origin ()
            let
                value $ owner/Envelope :user (owner/make-user) :value $ make-local-user
              assert-type (:value value) User
              assert= |Caller $ :name $ :value value
              assert= |Ada $ :name $ :user value
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
          :tests $ [] $ %{} 'TestEntry (:name |caller-owned-generic-argument)
            :code $ quote $ verify-generic-origin
            :tags $ #{} :struct-field-origin
        'verify-map $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn verify-map ()
            let
                user $ owner/make-user
                db $ owner/Database :users
                  {} $ |one user
                  , :maybe None
                found $ -> (:users db) (.get |one) (.unwrap)
              assert= |Ada $ :name found
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
          :tests $ [] $ %{} 'TestEntry (:name |declaration-owned-map)
            :code $ quote $ verify-map
            :tags $ #{} :struct-field-origin
        'verify-optional $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn verify-optional ()
            let
                user $ owner/make-user
                db $ owner/Database :users
                  {} $ |one user
                  , :maybe $ Some user
              assert= (Some user) (:maybe db)
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
          :tests $ [] $ %{} 'TestEntry (:name |declaration-owned-optional)
            :code $ quote $ verify-optional
            :tags $ #{} :struct-field-origin
        'verify-update $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn verify-update ()
            let
                user $ owner/make-user
                original $ owner/Database :users
                  {} $ |one user
                  , :maybe None
                updated $ original .assoc :maybe $ Some user
                changed $ updated .assoc :users $ {} (|two user)
              assert= None $ :maybe original
              assert= (Some user) (:maybe changed)
              assert= None $ get (:users original) |two
              assert= (Some user)
                get (:users changed) |two
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
          :tests $ [] $ %{} 'TestEntry (:name |declaration-owned-update)
            :code $ quote $ verify-update
            :tags $ #{} :struct-field-origin
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.field-consumer
          :require $ app.field-owner :as owner
    'app.field-owner $ %{} 'FileEntry
      :defs $ {}
        'Database $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Database
            :users $ Map String User
            :maybe $ Option User
          :examples $ []
          :schema $ quote StructDef
        'Envelope $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Envelope (:generics T) (:user User) (:value T)
          :examples $ []
          :schema $ quote StructDef
        'User $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct User (:name String)
          :examples $ []
          :schema $ quote StructDef
        'make-user $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-user () (User :name |Ada)
          :examples $ []
          :schema $ quote $ Fn (-> User)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.field-owner
    'app.js-spread $ %{} 'FileEntry
      :defs $ {} $ 'make-arrays
        %{} 'CodeEntry
          :doc "|JS 数组 spread 保留宿主对象返回证据；运行时创建互不共享的子数组，不声称元素或长度具有静态合同。"
          :code $ quote $ defn make-arrays (n)
            calcit.js/js-array & $ map (range n)
              fn (_idx)
                fn-type $ Fn Number (-> JsObject) (:features :js-ffi)
                calcit.js/js-array
          :examples $ []
          :schema $ quote $ Fn Number (-> JsObject) (:features :js-ffi)
          :tests $ []
            %{} 'TestEntry (:name |empty-and-independent-children)
              :code $ quote $ let
                  verify! $ fn ()
                    fn-type $ Fn (-> Unit) (:features :js-ffi)
                    let
                        empty-array $ make-arrays 0
                        arrays $ make-arrays 3
                      assert= ([])
                        decode-map-as (calcit.js/to-calcit-data empty-array)
                          List $ List Number
                      assert |independent-children $ not $ identical? (calcit.js/aget arrays 0) (calcit.js/aget arrays 1)
                      js/Reflect.set (calcit.js/aget arrays 0) |0 7
                      assert=
                        [] ([] 7) ([]) ([])
                        decode-map-as (calcit.js/to-calcit-data arrays)
                          List $ List Number
                    , &unit
                verify!
              :tags $ #{} :js-array-spread :unit
            %{} 'TestEntry (:name |preserves-open-elements)
              :code $ quote $ let
                  verify! $ fn ()
                    fn-type $ Fn (-> Unit) (:features :js-ffi)
                    let
                        members $ decode-map-as ([] 0 false nil |) 'List
                        array $ calcit.js/js-array & members
                      assert= ([] 0 false nil |) (calcit.js/to-calcit-data array)
                    , &unit
                verify!
              :tags $ #{} :js-array-spread :unit
            %{} 'TestEntry (:name |preserves-evaluation-order)
              :code $ quote $ let
                  verify! $ fn ()
                    fn-type $ Fn (-> Unit) (:features :js-ffi)
                    let
                        trace $ ref $ [] 0
                        array $ calcit.js/js-array
                          do (swap! trace append 1) |prefix
                          , & $ do (swap! trace append 2)
                            map ([] 3 4)
                              fn (value)
                                fn-type $ Fn Number $ -> Number
                                swap! trace append value
                                , value
                      assert= ([] 0 1 2 3 4) @trace
                      assert= ([] |prefix 3 4) (calcit.js/to-calcit-data array)
                    , &unit
                verify!
              :tags $ #{} :js-array-spread :unit
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.js-spread
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'answer $ %{} 'CodeEntry (:doc |)
          :code $ quote $ def answer 42
          :examples $ []
          :schema $ quote Number
        'initial-state $ %{} 'CodeEntry (:doc |)
          :code $ quote $ def initial-state values/initial-state
          :examples $ []
          :schema $ quote values/LoginState
        'label $ %{} 'CodeEntry (:doc |)
          :code $ quote $ def label |Ada
          :examples $ []
          :schema $ quote String
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () (verify-values) &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'members $ %{} 'CodeEntry (:doc |)
          :code $ quote $ def members
            {} $ 1 |Ada
          :examples $ []
          :schema $ quote $ Map Number String
        'open-store $ %{} 'CodeEntry (:doc |)
          :code $ quote $ def open-store members
          :examples $ []
          :schema $ quote Dynamic
        'prepare-client-patch $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn prepare-client-patch (next-raw)
            match (try-decode-map-as next-raw app.values/ClientProjection)
              (:ok typed)
                Result :ok $ app.values/PatchCandidate :raw next-raw :typed typed
              (:err reason) (Result :err reason)
          :examples $ []
          :schema $ quote $ Fn (Map Tag Dynamic)
            -> $ Result values/PatchCandidate String
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'state-alias $ %{} 'CodeEntry (:doc |)
          :code $ quote $ def state-alias initial-state
          :examples $ []
          :schema $ quote values/LoginState
        'verify-login-decode $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn verify-login-decode ()
            match
              try-decode-map-as
                {} (:username |Ada) (:password |secret)
                , app.values/LoginState
              (:ok state)
                assert= |Ada $ :username state
              (:err reason) (raise reason)
            , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
          :tests $ []
            %{} 'TestEntry (:name |checked-login-projection)
              :code $ quote $ do (verify-login-decode)
                match
                  try-decode-map-as
                    {} (:username |Ada) (:password 42)
                    , app.values/LoginState
                  (:ok _) (raise |invalid-password-accepted)
                  (:err reason)
                    assert= true $ .includes? reason |password
              :tags $ #{} :diary-boundary :unit
            %{} 'TestEntry (:name |persisted-nested-value)
              :code $ quote $ do
                match
                  try-parse-cirru-edn-as
                    format-cirru-edn $ {} $ :years ([] 2025 2026)
                    Map Tag $ List Number
                  (:ok data)
                    assert=
                      Some $ [] 2025 2026
                      get data :years
                  (:err reason) (raise reason)
                match
                  try-parse-cirru-edn-as
                    format-cirru-edn $ {} $ :years ([] 2025 |bad)
                    Map Tag $ List Number
                  (:ok _) (raise |invalid-storage-accepted)
                  (:err reason)
                    assert= true $ .includes? reason |[1]
              :tags $ #{} :diary-boundary :unit
            %{} 'TestEntry (:name |member-key-contract)
              :code $ quote $ do
                match
                  try-decode-map-as members $ Map Number String
                  (:ok data)
                    assert= (Some |Ada) (get data 1)
                  (:err reason) (raise reason)
                match
                  try-decode-map-as members $ Map String String
                  (:ok _) (raise |numeric-member-key-accepted-as-string)
                  (:err reason)
                    assert= true $ .includes? reason |key
              :tags $ #{} :diary-boundary :unit
            %{} 'TestEntry (:name |restored-credentials)
              :code $ quote $ do
                match
                  try-parse-cirru-edn-as
                    format-cirru-edn $ [] |Ada |secret
                    List String
                  (:ok credentials)
                    assert= ([] |Ada |secret) credentials
                  (:err reason) (raise reason)
                match
                  try-parse-cirru-edn-as
                    format-cirru-edn $ [] |Ada 42
                    List String
                  (:ok _) (raise |invalid-credentials-accepted)
                  (:err reason)
                    assert= true $ .includes? reason |[1]
              :tags $ #{} :diary-boundary :unit
            %{} 'TestEntry (:name |nominal-component-state)
              :code $ quote $ do (verify-values)
                assert= |Ada $ :username $ .assoc initial-state :username |Ada
                assert= | $ :username initial-state
              :tags $ #{} :diary-boundary :unit
            %{} 'TestEntry (:name |checked-patch-projection)
              :code $ quote $ let
                  previous-raw $ {} (:count 1) (:color |red)
                  previous $ match (prepare-client-patch previous-raw)
                    (:ok candidate) candidate
                    (:err reason) (raise reason)
                  next-raw $ .assoc previous-raw :count 2
                match (prepare-client-patch next-raw)
                  (:ok candidate)
                    do
                      assert= next-raw $ :raw candidate
                      assert= 2 $ :count $ :typed candidate
                      assert= |red $ :color $ :typed candidate
                      assert= previous-raw $ :raw previous
                      assert= 1 $ :count $ :typed previous
                  (:err reason) (raise reason)
                match
                  prepare-client-patch $ .assoc next-raw :count |invalid
                  (:ok _) (raise |invalid-patch-candidate-accepted)
                  (:err reason)
                    do
                      assert= true $ .includes? reason |count
                      assert= previous-raw $ :raw previous
                      assert= 1 $ :count $ :typed previous
                match
                  prepare-client-patch $ {} $ :count 2
                  (:ok _) (raise |incomplete-patch-candidate-accepted)
                  (:err reason)
                    assert= true $ .includes? reason |color
              :tags $ #{} :diary-boundary :unit
        'verify-values $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn verify-values ()
            assert= | $ :username initial-state
            assert= | $ :username state-alias
            assert= | $ :password reader/state-alias
            assert= 1 $ .len members
            assert= 42 answer
            assert= |Ada label
            assert= members open-store
            , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
          :tests $ []
            %{} 'TestEntry (:name |retains-typed-top-level-values)
              :code $ quote $ verify-values
              :tags $ #{} :def-value-contract :unit
            %{} 'TestEntry (:name |optional-builtin-unary-callback)
              :code $ quote $ assert= ([] "|do 1" "|do 2")
                map
                  map ([] 1 2) format-cirru-edn
                  , trim
              :tags $ #{} :optional-callable :unit
            %{} 'TestEntry (:name |optional-builtin-callback-alias)
              :code $ quote $ let
                  trim-text trim
                  formatted format-cirru-edn
                assert= ([] |first |second)
                  map ([] "| first " "| second ") trim-text
                assert= "|do 42" $ trim-text $ formatted 42 false
              :tags $ #{} :optional-callable :unit
            %{} 'TestEntry (:name |nominal-option-callback-omission)
              :code $ quote $ let
                  with-extra $ fn (value extra)
                    fn-type $ Fn Number (Option Number) (-> Number)
                    + value $ extra .unwrap-or 10
                assert= ([] 11 12)
                  map ([] 1 2) with-extra
                assert= 4 $ with-extra 1 $ Some 3
              :tags $ #{} :optional-callable :unit
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
          :require (app.reader :as reader) (app.values :as values)
    'app.reader $ %{} 'FileEntry
      :defs $ {} $ 'state-alias
        %{} 'CodeEntry (:doc |)
          :code $ quote $ def state-alias values/initial-state
          :examples $ []
          :schema $ quote values/LoginState
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.reader
          :require $ app.values :as values
    'app.short-circuit $ %{} 'FileEntry
      :defs $ {}
        'add-with-user-guard $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn add-with-user-guard (k)
            if (guarded-number? k) (&+ k 1) 0
          :examples $ []
          :schema $ quote $ Fn Dynamic (-> Number) (:open :reflect)
          :tests $ [] $ %{} 'TestEntry (:name |uses-proven-definition-guard)
            :code $ quote $ do
              assert= 2 $ add-with-user-guard 1
              assert= 0 $ add-with-user-guard |text
            :tags $ #{} :short-circuit-proof :unit
        'common-or $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn common-or (k flag)
            if
              or
                and (number? k) flag
                and (number? k) (&>= k 0)
              &+ k 1
              , 0
          :examples $ []
          :schema $ quote $ Fn Dynamic Bool (-> Number) (:open :reflect)
          :tests $ [] $ %{} 'TestEntry (:name |both-or-paths)
            :code $ quote $ do
              assert= 2 $ common-or 1 false
              assert= -1 $ common-or -2 true
              assert= 0 $ common-or |bad true
            :tags $ #{} :short-circuit-proof :unit
        'compound $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn compound (k)
            if
              and (number? k)
                = k $ floor k
                &>= k 0
                &< k $ count $ [] 1 2
              &list:assoc ([] 1 2) k 3
              [] 1 2
          :examples $ []
          :schema $ quote $ Fn Dynamic
            -> $ List Number
            :open :reflect
          :tests $ []
            %{} 'TestEntry (:name |checked-index)
              :code $ quote $ do
                assert= ([] 1 3) (compound 1)
                assert= ([] 1 2) (compound |bad)
                assert= ([] 1 2) (compound -1)
                assert= ([] 1 2) (compound 1.5)
                assert= ([] 1 2) (compound 2)
              :tags $ #{} :short-circuit-proof :unit
            %{} 'TestEntry (:name |single-evaluation)
              :code $ quote $ let
                  calls $ ref 0
                assert= false $ and false $ do
                  reset! calls $ inc $ deref calls
                  , true
                assert= 0 $ deref calls
                assert= true $ and true $ do
                  reset! calls $ inc $ deref calls
                  , true
                assert= 1 $ deref calls
                assert= true $ or true $ do (reset! calls 99) false
                assert= 1 $ deref calls
              :tags $ #{} :short-circuit-proof :unit
        'false-branch-effect $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn false-branch-effect (k flag effect)
            if
              if (number? k)
                if flag true $ do (effect k) false
                , false
              &+ k 1
              , 0
          :examples $ []
          :schema $ quote $ Fn Dynamic Bool
            Fn Dynamic $ -> Unit
            -> Number
            :open :reflect
          :tests $ [] $ %{} 'TestEntry (:name |keeps-true-path-after-false-only-effect)
            :code $ quote $ do
              assert= 2 $ false-branch-effect 1 true $ fn (x) (raise |unexpected-call)
              assert= 0 $ false-branch-effect 1 false $ fn (x) &unit
              assert= 0 $ false-branch-effect |text true $ fn (x) (raise |unexpected-call)
            :tags $ #{} :short-circuit-proof :unit
        'false-path $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn false-path (k)
            if
              if (number? k) false true
              , 0 $ &+ k 1
          :examples $ []
          :schema $ quote $ Fn Dynamic (-> Number) (:open :reflect)
          :tests $ [] $ %{} 'TestEntry (:name |false-branch-proof)
            :code $ quote $ do
              assert= 2 $ false-path 1
              assert= 0 $ false-path |bad
            :tags $ #{} :short-circuit-proof :unit
        'guarded-number? $ %{} 'CodeEntry
          :doc "|Checks whether the incoming argument is numeric."
          :code $ quote $ defn guarded-number? (k)
            if (number? k) true false
          :examples $ []
          :schema $ quote $ Fn Dynamic (-> Bool) (:open :reflect) (:guard Number)
        'lexical-guard $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn lexical-guard (k)
            if
              let
                  valid $ number? k
                if valid true false
              &+ k 1
              , 0
          :examples $ []
          :schema $ quote $ Fn Dynamic (-> Number) (:open :reflect)
          :tests $ [] $ %{} 'TestEntry (:name |bound-predicate)
            :code $ quote $ do
              assert= 2 $ lexical-guard 1
              assert= 0 $ lexical-guard |bad
            :tags $ #{} :short-circuit-proof :unit
        'match-guard $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn match-guard (k flag)
            if
              match
                if flag (Some 3) None
                (:some ignored) (number? k)
                (:none) false
              &+ k 1
              , 0
          :examples $ []
          :schema $ quote $ Fn Dynamic Bool (-> Number) (:open :reflect)
          :tests $ [] $ %{} 'TestEntry (:name |match-true-path-proof)
            :code $ quote $ do
              assert= 2 $ match-guard 1 true
              assert= 0 $ match-guard |bad true
              assert= 0 $ match-guard 1 false
            :tags $ #{} :short-circuit-proof :unit
        'nested $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn nested (k)
            if (number? k)
              if
                and
                  = k $ floor k
                  &>= k 0
                  &< k $ count $ [] 1 2
                &list:assoc ([] 1 2) k 3
                [] 1 2
              [] 1 2
          :examples $ []
          :schema $ quote $ Fn Dynamic
            -> $ List Number
            :open :reflect
          :tests $ [] $ %{} 'TestEntry (:name |checked-index)
            :code $ quote $ do
              assert= ([] 1 3) (nested 1)
              assert= ([] 1 2) (nested |bad)
              assert= ([] 1 2) (nested -1)
              assert= ([] 1 2) (nested 1.5)
              assert= ([] 1 2) (nested 2)
            :tags $ #{} :short-circuit-proof :unit
        'readonly-call $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn readonly-call (k)
            if
              and (number? k) (readonly-flag k)
              &+ k 1
              , 0
          :examples $ []
          :schema $ quote $ Fn Dynamic (-> Number) (:open :reflect)
          :tests $ [] $ %{} 'TestEntry (:name |known-body-preserves-number-proof)
            :code $ quote $ do
              assert= 2 $ readonly-call 1
              assert= 0 $ readonly-call |bad
            :tags $ #{} :short-circuit-proof :unit
        'readonly-call-alias $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn readonly-call-alias (k)
            if
              let
                  valid $ number? k
                readonly-flag k
                , valid
              &+ k 1
              , 0
          :examples $ []
          :schema $ quote $ Fn Dynamic (-> Number) (:open :reflect)
          :tests $ [] $ %{} 'TestEntry (:name |known-body-preserves-number-proof)
            :code $ quote $ do
              assert= 2 $ readonly-call-alias 1
              assert= 0 $ readonly-call-alias |bad
            :tags $ #{} :short-circuit-proof :unit
        'readonly-flag $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn readonly-flag (value) true
          :examples $ []
          :schema $ quote $ Fn Dynamic (-> Bool)
        'two-values $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn two-values (x y)
            if
              and (number? x) (number? y) (&< x y)
              &+ x y
              , 0
          :examples $ []
          :schema $ quote $ Fn Dynamic Dynamic (-> Number) (:open :reflect)
          :tests $ [] $ %{} 'TestEntry (:name |both-operands)
            :code $ quote $ do
              assert= 5 $ two-values 2 3
              assert= 0 $ two-values 2 |bad
              assert= 0 $ two-values |bad 3
            :tags $ #{} :short-circuit-proof :unit
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.short-circuit
    'app.sort-selector $ %{} 'FileEntry
      :defs $ {}
        'alias $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn alias (rows)
            let
                order &list:sort-by
              order rows $ fn (row)
                .unwrap $ &map:get row :n
          :examples $ []
          :schema $ quote $ Fn
            List $ Map Tag Number
            -> $ List $ Map Tag Number
          :tests $ [] $ %{} 'TestEntry (:name |orders-typed-rows)
            :code $ quote $ assert=
              []
                {} $ :n 1
                {} $ :n 2
              alias $ []
                {} $ :n 2
                {} $ :n 1
            :tags $ #{} :sort-selector-context :unit
        'alias-chain $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn alias-chain (rows)
            let
                order &list:sort-by
                copy-order order
              copy-order rows $ fn (row)
                .unwrap $ &map:get row :n
          :examples $ []
          :schema $ quote $ Fn
            List $ Map Tag Number
            -> $ List $ Map Tag Number
          :tests $ [] $ %{} 'TestEntry (:name |orders-typed-rows)
            :code $ quote $ assert=
              []
                {} $ :n 1
                {} $ :n 2
              alias-chain $ []
                {} $ :n 2
                {} $ :n 1
            :tags $ #{} :sort-selector-context :unit
        'checked-open-selector $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn checked-open-selector (rows)
            &list:sort-by rows $ fn (row)
              fn-type $ Fn Dynamic $ -> Number
              decode-map-as row 'Number
          :examples $ []
          :schema $ quote $ Fn (List Dynamic)
            -> $ List Dynamic
          :tests $ [] $ %{} 'TestEntry (:name |decodes-sort-key)
            :code $ quote $ assert= ([] 1 2)
              checked-open-selector $ [] 2 1
            :tags $ #{} :sort-selector-context :unit
        'constant-selector $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn constant-selector (rows)
            let
                selector $ fn (row) 0
              &list:sort-by rows selector
          :examples $ []
          :schema $ quote $ Fn (List Dynamic)
            -> $ List Dynamic
          :tests $ [] $ %{} 'TestEntry (:name |unused-open-input-is-safe)
            :code $ quote $ assert= ([] |two 1 :three)
              constant-selector $ [] |two 1 :three
            :tags $ #{} :sort-selector-context :unit
        'copied-alias-survives-write $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn copied-alias-survives-write (rows)
            let
                order &list:sort-by
                copy-order order
              calcit.js/set! order &list:sort-by
              copy-order rows $ fn (row)
                .unwrap $ &map:get row :n
          :examples $ []
          :schema $ quote $ Fn
            List $ Map Tag Number
            -> $ List $ Map Tag Number
            :features :js-ffi
          :tests $ [] $ %{} 'TestEntry (:name |orders-typed-rows)
            :code $ quote $ assert=
              []
                {} $ :n 1
                {} $ :n 2
              copied-alias-survives-write $ []
                {} $ :n 2
                {} $ :n 1
            :tags $ #{} :sort-selector-assignment :unit
        'direct $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn direct (rows)
            &list:sort-by rows $ fn (row)
              .unwrap $ &map:get row :n
          :examples $ []
          :schema $ quote $ Fn
            List $ Map Tag Number
            -> $ List $ Map Tag Number
          :tests $ []
            %{} 'TestEntry (:name |orders-typed-rows)
              :code $ quote $ assert=
                []
                  {} $ :n 1
                  {} $ :n 2
                direct $ []
                  {} $ :n 2
                  {} $ :n 1
              :tags $ #{} :sort-selector-context :unit
            %{} 'TestEntry (:name |retains-tag-selector)
              :code $ quote $ assert=
                []
                  {} $ :n 1
                  {} $ :n 2
                &list:sort-by
                  []
                    {} $ :n 2
                    {} $ :n 1
                  , :n
              :tags $ #{} :sort-selector-context :unit
        'ignore-selector $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn ignore-selector (rows selector) rows
          :examples $ []
          :schema $ quote $ Fn (List T) Dynamic
            -> $ List T
            :generics T
        'method $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn method (rows)
            rows .sort-by $ fn (row)
              .unwrap $ &map:get row :n
          :examples $ []
          :schema $ quote $ Fn
            List $ Map Tag Number
            -> $ List $ Map Tag Number
          :tests $ []
            %{} 'TestEntry (:name |orders-typed-rows)
              :code $ quote $ assert=
                []
                  {} $ :n 1
                  {} $ :n 2
                method $ []
                  {} $ :n 2
                  {} $ :n 1
              :tags $ #{} :sort-selector-context :unit
            %{} 'TestEntry (:name |retains-tag-selector)
              :code $ quote $ let
                  rows $ []
                    {} $ :n 2
                    {} $ :n 1
                  key :n
                assert=
                  []
                    {} $ :n 1
                    {} $ :n 2
                  rows .sort-by key
                assert=
                  []
                    {} $ :n 1
                    {} $ :n 2
                  .sort-by rows key
              :tags $ #{} :sort-selector-context :unit
        'mutable-tag-alias $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn mutable-tag-alias (rows)
            let
                order &list:sort-by
              order rows :n
              calcit.js/set! order &list:sort-by
              order rows :n
          :examples $ []
          :schema $ quote $ Fn
            List $ Map Tag Number
            -> $ List $ Map Tag Number
            :features :js-ffi
          :tests $ [] $ %{} 'TestEntry (:name |orders-typed-rows)
            :code $ quote $ assert=
              []
                {} $ :n 1
                {} $ :n 2
              mutable-tag-alias $ []
                {} $ :n 2
                {} $ :n 1
            :tags $ #{} :sort-selector-assignment :unit
        'named-selector $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn named-selector (rows)
            &list:sort-by rows $ defn select-key (row)
              .unwrap $ &map:get row :n
          :examples $ []
          :schema $ quote $ Fn
            List $ Map Tag Number
            -> $ List $ Map Tag Number
          :tests $ [] $ %{} 'TestEntry (:name |orders-typed-rows)
            :code $ quote $ assert=
              []
                {} $ :n 1
                {} $ :n 2
              named-selector $ []
                {} $ :n 2
                {} $ :n 1
            :tags $ #{} :sort-selector-context :unit
        'prefix-method $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn prefix-method (rows)
            .sort-by rows $ fn (row)
              .unwrap $ &map:get row :n
          :examples $ []
          :schema $ quote $ Fn
            List $ Map Tag Number
            -> $ List $ Map Tag Number
          :tests $ [] $ %{} 'TestEntry (:name |orders-typed-rows)
            :code $ quote $ assert=
              []
                {} $ :n 1
                {} $ :n 2
              prefix-method $ []
                {} $ :n 2
                {} $ :n 1
            :tags $ #{} :sort-selector-context :unit
        'restored-alias $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn restored-alias (rows)
            let
                order &list:sort-by
              let
                  order :inner
                assert= :inner order
              order rows $ fn (row)
                .unwrap $ &map:get row :n
          :examples $ []
          :schema $ quote $ Fn
            List $ Map Tag Number
            -> $ List $ Map Tag Number
          :tests $ [] $ %{} 'TestEntry (:name |orders-typed-rows)
            :code $ quote $ assert=
              []
                {} $ :n 1
                {} $ :n 2
              restored-alias $ []
                {} $ :n 2
                {} $ :n 1
            :tags $ #{} :sort-selector-context :unit
        'threaded $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn threaded (rows)
            -> rows $ &list:sort-by $ fn (row)
              .unwrap $ &map:get row :n
          :examples $ []
          :schema $ quote $ Fn
            List $ Map Tag Number
            -> $ List $ Map Tag Number
          :tests $ [] $ %{} 'TestEntry (:name |orders-typed-rows)
            :code $ quote $ assert=
              []
                {} $ :n 1
                {} $ :n 2
              threaded $ []
                {} $ :n 2
                {} $ :n 1
            :tags $ #{} :sort-selector-context :unit
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.sort-selector
    'app.string-option $ %{} 'FileEntry
      :defs $ {}
        'first-text $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn first-text (text) (first text)
          :examples $ []
          :schema $ quote $ Fn String
            -> $ Option String
          :tests $ [] $ %{} 'TestEntry (:name |empty-and-unicode)
            :code $ quote $ let ()
              assert= None $ first-text |
              assert= (Some "|🌱") (first-text "|🌱树")
              assert= (Some |a) (first-text |abc)
            :tags $ #{} :string-option-presence :unit
        'get-text $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn get-text (text index) (get text index)
          :examples $ []
          :schema $ quote $ Fn String Number
            -> $ Option String
          :tests $ [] $ %{} 'TestEntry (:name |bounds-and-unicode)
            :code $ quote $ let ()
              assert= None $ get-text | 0
              assert= None $ get-text "|树🌱" -1
              assert= None $ get-text "|树🌱" 2
              assert= (Some "|树") (get-text "|树🌱" 0)
              assert= (Some "|🌱") (get-text "|树🌱" 1)
            :tags $ #{} :string-option-presence :unit
        'last-text $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn last-text (text) (last text)
          :examples $ []
          :schema $ quote $ Fn String
            -> $ Option String
          :tests $ [] $ %{} 'TestEntry (:name |empty-and-unicode)
            :code $ quote $ let ()
              assert= None $ last-text |
              assert= (Some "|🌱") (last-text "|树🌱")
              assert= (Some |c) (last-text |abc)
            :tags $ #{} :string-option-presence :unit
        'list-first $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn list-first (items) (first items)
          :examples $ []
          :schema $ quote $ Fn (List T)
            -> $ Option T
            :generics T
          :tests $ [] $ %{} 'TestEntry (:name |preserves-present-nil)
            :code $ quote $ let
                verify! $ fn ()
                  fn-type $ Fn (-> Unit) (:open :host)
                  assert= (Some nil)
                    list-first $ [] nil
                  assert= None $ list-first $ []
                  , &unit
              verify!
            :tags $ #{} :string-option-presence :unit
        'nth-text $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn nth-text (text index) (nth text index)
          :examples $ []
          :schema $ quote $ Fn String Number
            -> $ Option String
          :tests $ []
            %{} 'TestEntry (:name |bounds-and-unicode)
              :code $ quote $ let ()
                assert= None $ nth-text | 0
                assert= None $ nth-text "|树🌱" -1
                assert= None $ nth-text "|树🌱" 2
                assert= (Some "|树") (nth-text "|树🌱" 0)
                assert= (Some "|🌱") (nth-text "|树🌱" 1)
              :tags $ #{} :string-option-presence :unit
            %{} 'TestEntry (:name |evaluates-arguments-once-in-order)
              :code $ quote $ let
                  calls $ ref 0
                  result $ nth
                    let ()
                      reset! calls $ inc $ deref calls
                      , "|树🌱"
                    let ()
                      assert= 1 $ deref calls
                      reset! calls $ inc $ deref calls
                      , 1
                assert= (Some "|🌱") result
                assert= 2 $ deref calls
              :tags $ #{} :string-option-effects :unit
        'sort-date-strings $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn sort-date-strings (dates)
            sort dates $ fn (x y)
              &compare
                .unwrap-or (first y) |
                .unwrap-or (first x) |
          :examples $ []
          :schema $ quote $ Fn (List String)
            -> $ List String
          :tests $ []
            %{} 'TestEntry (:name |sorts-present-and-empty)
              :code $ quote $ assert= ([] |2026-10-12 |1999-01-01 |)
                sort-date-strings $ [] | |1999-01-01 |2026-10-12
              :tags $ #{} :string-option-presence :unit
            %{} 'TestEntry (:name |sorts-by-first-character-descending)
              :code $ quote $ assert= ([] |c |b |a)
                sort-date-strings $ [] |b |a |c
              :tags $ #{} :string-option-presence :unit
            %{} 'TestEntry (:name |keeps-order-for-equal-first-characters)
              :code $ quote $ assert= ([] |b2 |b1 |a)
                sort-date-strings $ [] |b2 |a |b1
              :tags $ #{} :string-option-presence :unit
            %{} 'TestEntry (:name |sorts-runtime-built-strings)
              :code $ quote $ assert= ([] |zz |ab |)
                sort-date-strings $ [] (&str:concat |a |b) | $ &str:concat |z |z
              :tags $ #{} :string-option-presence :unit
            %{} 'TestEntry (:name |keeps-every-element-of-the-result)
              :code $ quote $ let
                  sorted $ sort-date-strings $ [] | |1999-01-01 |2026-10-12
                do
                  assert= 3 $ count sorted
                  assert= (Some |2026-10-12) (first sorted)
                  assert= (Some |) (last sorted)
              :tags $ #{} :string-option-presence :unit
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.string-option
    'app.values $ %{} 'FileEntry
      :defs $ {}
        'ClientProjection $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct ClientProjection (:count Number) (:color String)
          :examples $ []
          :schema $ quote StructDef
        'LoginState $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct LoginState (:username String) (:password String)
          :examples $ []
          :schema $ quote StructDef
        'PatchCandidate $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct PatchCandidate
            :raw $ Map Tag Dynamic
            :typed app.values/ClientProjection
          :examples $ []
          :schema $ quote StructDef
        'initial-state $ %{} 'CodeEntry (:doc |)
          :code $ quote $ def initial-state (LoginState :username | :password |)
          :examples $ []
          :schema $ quote LoginState
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.values
    'app.wasm-alias $ %{} 'FileEntry
      :defs $ {}
        'bump $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bump (value) (inc value)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
          :tests $ []
            %{} 'TestEntry (:name |lexical-alias-chain-shadow-and-capture)
              :code $ quote $ let
                  chosen bump
                  chained chosen
                assert= 5 $ chained 4
                assert= ([] 2 3)
                  map ([] 1 2) chosen
                let
                    chosen dec
                  assert= 3 $ chosen 4
                assert= 5 $ chosen 4
                let
                    call-captured $ fn (value)
                      fn-type $ Fn Number $ -> Number
                      chosen value
                  let
                      chosen dec
                    assert= 3 $ chosen 4
                    assert= 5 $ call-captured 4
                let
                    apply-chosen $ fn (chosen)
                      fn-type $ Fn
                        Fn Number $ -> Number
                        -> Number
                      assert= 3 $ chosen 4
                      assert= 3 $ chosen & $ [] 4
                      chosen 4
                  assert= 3 $ apply-chosen $ fn (value)
                    fn-type $ Fn Number $ -> Number
                    dec value
                let
                    chosen $ fn (value)
                      fn-type $ Fn Number $ -> Number
                      dec value
                    apply-chosen $ fn (chosen)
                      fn-type $ Fn
                        Fn Number $ -> Number
                        -> Number
                      chosen 4
                  assert= 4 $ apply-chosen $ fn (v)
                    fn-type $ Fn Number $ -> Number
                    sum-tail v $ assert-type ([]) (List Number)
              :tags $ #{} :known-function-alias
            %{} 'TestEntry (:name |named-value-keeps-identity-after-escaping-let)
              :code $ quote $ let
                  original bump
                  copied $ let
                      saved original
                    , saved
                assert= true $ identical? original copied
                assert= true $ identical? bump copied
              :tags $ #{} :known-function-alias
        'do $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn do () 42
          :examples $ []
          :schema $ quote $ Fn (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |imported-do-name-remains-an-ordinary-function)
            :code $ quote $ let
                callback app.wasm-alias/do
              assert= 42 $ callback
            :tags $ #{} :known-function-alias
        'invoke-number-key $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn invoke-number-key (key value) (key value)
          :examples $ []
          :schema $ quote $ Fn
            Fn Number $ -> Number
            , Number (-> Number)
          :tests $ []
            %{} 'TestEntry (:name |known-callback-selects-specialization)
              :code $ quote $ assert= -3 (invoke-number-key reverse-key 3)
              :tags $ #{} :known-callback-specialization :known-function-alias
            %{} 'TestEntry (:name |known-callback-immutable-alias)
              :code $ quote $ let
                  key reverse-key
                assert= -3 $ invoke-number-key key 3
              :tags $ #{} :known-callback-specialization :known-function-alias
            %{} 'TestEntry (:name |known-callback-same-signature-shadow)
              :code $ quote $ let
                  key reverse-key
                &let (key bump)
                  assert= 4 $ invoke-number-key key 3
                assert= -3 $ invoke-number-key key 3
              :tags $ #{} :known-callback-specialization :known-function-alias
            %{} 'TestEntry (:name |known-callback-independent-calls)
              :code $ quote $ do
                assert= -3 $ invoke-number-key reverse-key 3
                assert= 4 $ invoke-number-key bump 3
              :tags $ #{} :known-callback-specialization :known-function-alias
            %{} 'TestEntry (:name |known-callback-set-map)
              :code $ quote $ assert= (#{} -1 -2)
                map (#{} 1 2) reverse-key
              :tags $ #{} :known-callback-specialization :known-function-alias
            %{} 'TestEntry (:name |known-callback-empty-set)
              :code $ quote $ assert= (#{})
                map (#{}) reverse-key
              :tags $ #{} :known-callback-specialization :known-function-alias
            %{} 'TestEntry (:name |known-callback-argument-once)
              :code $ quote $ assert= -3
                invoke-number-key reverse-key $ do (println |known-callback-value) 3
              :tags $ #{} :known-callback-specialization :known-function-alias
        'reverse-key $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reverse-key (value) (- 0 value)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
          :tests $ []
            %{} 'TestEntry (:name |known-target-through-static-argument)
              :code $ quote $ assert= ([] 3 2 1)
                .sort-by ([] 1 3 2) reverse-key
              :tags $ #{} :known-function-alias :known-static-argument
            %{} 'TestEntry (:name |known-target-immutable-alias)
              :code $ quote $ let
                  key reverse-key
                assert= ([] 3 2 1)
                  .sort-by ([] 1 3 2) key
              :tags $ #{} :known-function-alias :known-static-argument
            %{} 'TestEntry (:name |known-target-same-signature-shadow)
              :code $ quote $ let
                  key reverse-key
                &let (key bump)
                  assert= ([] 1 2 3)
                    .sort-by ([] 1 3 2) key
                assert= ([] 3 2 1)
                  .sort-by ([] 1 3 2) key
              :tags $ #{} :known-function-alias :known-static-argument
            %{} 'TestEntry (:name |known-target-independent-calls)
              :code $ quote $ do
                assert= ([] 3 2 1)
                  .sort-by ([] 1 3 2) reverse-key
                assert= ([] 1 2 3)
                  .sort-by ([] 1 3 2) bump
              :tags $ #{} :known-function-alias :known-static-argument
            %{} 'TestEntry (:name |known-target-receiver-once)
              :code $ quote $ assert= ([] 3 2 1)
                .sort-by
                  do (println |known-sort-receiver) ([] 1 3 2)
                  , reverse-key
              :tags $ #{} :known-function-alias :known-static-argument
            %{} 'TestEntry (:name |known-target-empty-input)
              :code $ quote $ assert= ([])
                .sort-by ([]) reverse-key
              :tags $ #{} :known-function-alias :known-static-argument
        'sum-pair $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn sum-pair (left right) (+ left right)
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |binary-alias-keeps-map-indexed-and-fold-arity)
            :code $ quote $ let
                combine sum-pair
              assert= ([] 10 21)
                map-indexed ([] 10 20) combine
              assert= 6 $ foldl ([] 1 2 3) 0 combine
            :tags $ #{} :known-function-alias
        'sum-tail $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn sum-tail (first-value values) (foldl values first-value +)
          :examples $ []
          :schema $ quote $ Fn Number (List Number) (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |known-rest-alias-keeps-arity-spread-and-order)
            :code $ quote $ let
                total sum-tail
              assert= 6 $ total 1 $ [] 2 3
              assert= 6 $ total & $ [] 1 ([] 2 3)
              assert= 1 $ total 1 $ assert-type ([]) (List Number)
              assert= 3 $ total
                do (println |left) 1
                do (println |right) ([] 2)
            :tags $ #{} :known-function-alias
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.wasm-alias

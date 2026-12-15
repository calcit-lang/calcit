
{}
  :about "|Machine-generated snapshot. Do not edit directly — changes will be overwritten. Use `calcit query` to inspect and `calcit edit`/`calcit tree` to modify. Run `calcit docs agents --contract` before mutations; use `--full` for first orientation or changed contract digest. Manual edits must follow format and schema conventions, then run `calcit edit format`."
  :package |test-struct
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'test-struct.main/main!) (:mode :native) (:reload-fn 'test-struct.main/reload!)
      :feature-policy $ {}
      :modules $ [] |./util.cirru
      :type-slots $ {}
  :files $ {} $ 'test-struct.main
    %{} 'FileEntry
      :defs $ {}
        'A $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct A (:a Dynamic)
          :examples $ []
          :schema $ quote StructDef
        'A0 $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct A0 (:name String)
          :examples $ []
          :schema $ quote StructDef
        'B $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct B (:b Dynamic)
          :examples $ []
          :schema $ quote StructDef
        'BirdImpl $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Lagopus BirdTrait
            .show $ fn (self)
              println $ &struct:get self :name
            .rename $ fn (self name)
              hint-fn $ Fn Lagopus String $ -> Dynamic
              .assoc self :name name
          :examples $ []
          :schema $ quote Impl
        'BirdShape $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct BirdShape (:show AnyFn) (:rename AnyFn)
          :examples $ []
          :schema $ quote StructDef
        'BirdTrait $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait BirdTrait (.show AnyFn) (.rename AnyFn)
          :examples $ []
          :schema $ quote Trait
        'C $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct C (:c Dynamic)
          :examples $ []
          :schema $ quote StructDef
        'Cat $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Cat (:name String) (:color Tag)
          :examples $ []
          :schema $ quote StructDef
        'City $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct City (:name String) (:province String)
          :examples $ []
          :schema $ quote StructDef
        'CompactEvent $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum CompactEvent (:Idle) (:Deliver test-struct.main/CompactPacket)
          :examples $ []
          :schema $ quote EnumDef
        'CompactPacket $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct CompactPacket (:u Unit) (:flag Bool) (:kind Tag) (:small UInt8) (:delta Int16) (:label String)
          :examples $ []
          :schema $ quote StructDef
        'ContextBox $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct ContextBox (:generics T) (:value T)
            :count $ Option Number
          :examples $ []
          :schema $ quote StructDef
        'CssValue $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defunion CssValue String Number Tag
          :examples $ []
          :schema $ quote UnionDef
        'DefaultEmptyContainers $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct DefaultEmptyContainers
            :items (List String) ([])
            :table (Map Tag Number) ({})
            :marks (Set Tag) (#{})
          :examples $ []
          :schema $ quote StructDef
        'DefaultFields $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct DefaultFields (:host String) (:port Number 8080) (:label String |guest) (:mode Tag :read) (:secure? Bool false)
            :tags (List String) ([])
            :proxy $ Option String
          :examples $ []
          :schema $ quote StructDef
          :tests $ [] $ %{} 'TestEntry (:name |omitted-fields-take-declared-defaults)
            :code $ quote $ do
              assert=
                DefaultFields :host |a :port 8080 :label |guest :mode :read :secure? false :tags ([]) :proxy None
                DefaultFields :host |a
              assert= 1 $ :port $ DefaultFields :host |a :port 1
              assert= (DefaultOnly :size 12) (DefaultOnly)
            :tags $ #{} :struct-defaults :unit
        'DefaultOnly $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct DefaultOnly (:size Number 12)
            :hint $ Option String
          :examples $ []
          :schema $ quote StructDef
          :tests $ [] $ %{} 'TestEntry
            :name |top-level-definition-fills-empty-container-defaults
            :code $ quote $ let
                value $ DefaultEmptyContainers
              assert= ([]) (:items value)
              assert= ({}) (:table value)
              assert= (#{}) (:marks value)
            :tags $ #{} :struct-defaults :unit
        'Demo $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Demo (:a Dynamic) (:b Dynamic) (:c Dynamic) (:d Dynamic)
          :examples $ []
          :schema $ quote StructDef
        'Lagopus $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Lagopus (:name String) (:impls BirdTrait)
          :examples $ []
          :schema $ quote StructDef
        'MapLiteralStore $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct MapLiteralStore
            {} $ :text String
          :examples $ []
          :schema $ quote StructDef
          :tests $ [] $ %{} 'TestEntry (:name |map-literal-fields)
            :code $ quote $ let
                store $ MapLiteralStore :text |ok
              assert= |ok $ :text store
        'NullableEvent $ %{} 'CodeEntry (:doc |)
          :code $ quote $ def NullableEvent
            fn (value) &unit
          :examples $ []
          :schema $ quote $ Fn Number (-> Unit)
        'NullableEventHandler $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftype NullableEventHandler
            Fn Number $ -> Unit
          :examples $ []
        'NullableEventStore $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct NullableEventStore
            :handlers $ :: Map Tag $ :: JsNullish test-struct.main/NullableEventHandler
          :examples $ []
          :schema $ quote StructDef
          :tests $ []
            %{} 'TestEntry (:name |named-callback-members)
              :code $ quote $ let
                  handlers $ {} $ :click NullableEvent
                  stored $ NullableEventStore :handlers handlers
                assert= handlers $ :handlers stored
              :tags $ #{} :js-nullish-container
            %{} 'TestEntry (:name |typed-callback-members)
              :code $ quote $ let
                  callback $ fn (value)
                    hint-fn $ Fn Number $ -> Unit
                    , &unit
                  handlers $ {} $ :click callback
                  stored $ NullableEventStore :handlers handlers
                assert= handlers $ :handlers stored
              :tags $ #{} :js-nullish-container
            %{} 'TestEntry (:name |wider-callback-input)
              :code $ quote $ let
                  callback $ fn (value)
                    hint-fn $ Fn (JsNullish Number) (-> Unit)
                    , &unit
                  handlers $ {} $ :click callback
                  stored $ NullableEventStore :handlers handlers
                assert= handlers $ :handlers stored
              :tags $ #{} :js-nullish-container
            %{} 'TestEntry (:name |mixed-callback-members)
              :code $ quote $ let
                  run! $ fn ()
                    hint-fn $ Fn (-> Unit) (:features :js-ffi)
                    let
                        callback $ fn (value)
                          hint-fn $ Fn Number $ -> Unit
                          , &unit
                        stored $ NullableEventStore :handlers $ {} (:click callback) (:focus nil)
                      assert=
                        {} (:click callback) (:focus nil)
                        :handlers stored
                    , &unit
                run!
              :tags $ #{} :collection-proof
            %{} 'TestEntry (:name |reversed-callback-members)
              :code $ quote $ let
                  run! $ fn ()
                    hint-fn $ Fn (-> Unit) (:features :js-ffi)
                    let
                        stored $ NullableEventStore :handlers $ {} (:focus nil) (:click NullableEvent)
                      assert=
                        {} (:focus nil) (:click NullableEvent)
                        :handlers stored
                    , &unit
                run!
              :tags $ #{} :collection-proof
        'NullableLiteralStore $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct NullableLiteralStore
            :items $ List $ JsNullish Number
            :unique $ Set $ JsNullish Number
            :nested $ Map Tag $ List
              Map Tag $ JsNullish Number
          :examples $ []
          :schema $ quote StructDef
          :tests $ [] $ %{} 'TestEntry (:name |nested-literal-members)
            :code $ quote $ let
                run! $ fn ()
                  hint-fn $ Fn (-> Unit) (:features :js-ffi)
                  let
                      stored $ NullableLiteralStore :items ([] 7 nil) :unique (#{} nil 7) :nested $ {}
                        :group $ [] $ {} (:present 7) (:absent nil)
                    assert= ([] 7 nil) (:items stored)
                    assert= (#{} nil 7) (:unique stored)
                    assert=
                      {} $ :group $ []
                        {} (:present 7) (:absent nil)
                      :nested stored
                  , &unit
              run!
            :tags $ #{} :collection-proof
        'NullableNumberStore $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct NullableNumberStore
            :values $ Map Tag $ JsNullish Number
            :nested $ List $ Map Tag (JsNullish Number)
          :examples $ []
          :schema $ quote StructDef
          :tests $ []
            %{} 'TestEntry (:name |concrete-members)
              :code $ quote $ let
                  numbers $ {} $ :a 1
                  stored $ NullableNumberStore :values numbers :nested $ [] numbers
                assert= numbers $ :values stored
                assert= ([] numbers) (:nested stored)
              :tags $ #{} :js-nullish-container
            %{} 'TestEntry (:name |nil-members)
              :code $ quote $ let
                  run! $ fn ()
                    hint-fn $ Fn (-> Unit) (:features :js-ffi)
                    let
                        absent $ {} $ :a nil
                        stored $ NullableNumberStore :values absent :nested $ [] absent
                      assert= absent $ :values stored
                      assert= ([] absent) (:nested stored)
                    , &unit
                run!
              :tags $ #{} :js-nullish-container
            %{} 'TestEntry (:name |mixed-literal-members)
              :code $ quote $ let
                  run! $ fn ()
                    hint-fn $ Fn (-> Unit) (:features :js-ffi)
                    let
                        stored $ NullableNumberStore :values
                          {} (:present 7) (:absent nil)
                          , :nested $ []
                            {} (:absent nil) (:present 7)
                      assert=
                        {} (:present 7) (:absent nil)
                        :values stored
                      assert=
                        [] $ {} (:absent nil) (:present 7)
                        :nested stored
                    , &unit
                run!
              :tags $ #{} :collection-proof
        'OptionFields $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct OptionFields
            :count $ Option Number
            :label $ Option String
          :examples $ []
          :schema $ quote StructDef
          :tests $ []
            %{} 'TestEntry (:name |direct-constructor-admits-option-values)
              :code $ quote $ do
                assert= (Some 0)
                  :count $ OptionFields :count (Some 0) :label None
                assert= None $ :count $ OptionFields :count None :label (Some |saved)
                assert= (Some |)
                  :label $ OptionFields :count None :label $ Some |
              :tags $ #{} :option-fields :unit
            %{} 'TestEntry (:name |literal-constructors-wrap-plain-option-values)
              :code $ quote $ let
                  n 3
                assert= (Some 2)
                  option-fields-count $ {} $ :count 2
                assert= None $ option-fields-count $ {} (:label |a)
                assert= (Some 5)
                  option-fields-count $ {} $ :count (Some 5)
                assert= (Some 3)
                  :count $ OptionFields :count n
                assert= (Some |b)
                  :label $ OptionFields :label |b
                assert= (Some 4)
                  :count $ OptionFields :count 4 :label None
              :tags $ #{} :option-fields :unit
            %{} 'TestEntry (:name |some-none-shorthand-equals-long-form)
              :code $ quote $ let
                  some-label $ Some |c
                  counts $ map ([] 1 2) Some
                assert= (Some |c) some-label
                assert= None $ :count $ OptionFields :count None
                assert= (Some 7)
                  :count $ OptionFields :count $ Some 7
                assert= None $ option-fields-count $ {} (:count None)
                assert=
                  [] (Some 1) (Some 2)
                  , counts
                assert= 7 $ match (Some 7)
                  (:some x) x
                  (:none) 0
                assert-type some-label $ Option String
              :tags $ #{} :option-fields :unit
            %{} 'TestEntry (:name |nominal-edn-text-contract)
              :code $ quote $ do
                let
                    value $ OptionFields :count None :label $ Some |hello
                    wire $ format-cirru-edn value
                  assert= (Result :ok value) (try-parse-cirru-edn-as wire OptionFields)
                  assert= (Result :ok value)
                    try-decode-map-as
                      {} $ :label |hello
                      , OptionFields
                assert= true $ .err? $ try-parse-cirru-edn-as "|{} (:count (%:: :Option :none)) (:label (%:: :Option :some |hello))" OptionFields
                assert= true $ .err? $ try-parse-cirru-edn-as "|%{} :OptionFields (:label (%:: :Option :none))" OptionFields
                assert= true $ .err? $ try-parse-cirru-edn-as "|%{} :A0 (:count (%:: :Option :none)) (:label (%:: :Option :none))" OptionFields
                assert= true $ .err? $ try-parse-cirru-edn-as "|%{} :OptionFields (:count (%:: :Option :none)) (:label (%:: :Option :none)) (:legacy |extra)" OptionFields
                assert= true $ .err? $ try-parse-cirru-edn-as "|%{} :OptionFields (:count (%:: :Option :none)) (:label (%:: :Option :none)) (:label (%:: :Option :some |again))" OptionFields
                assert= true $ .err? $ try-parse-cirru-edn-as "|[] ({} (:count (%:: :Option :none)) (:label (%:: :Option :some |hello)))" (List OptionFields)
                assert= true $ .err? $ try-parse-cirru-edn-as "|[] (%{} :OptionFields (:count (%:: :Option :none)) (:label (%:: :Option :none)) (:legacy |extra))" (List OptionFields)
              :tags $ #{} :unit
        'Person $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Person (:name String) (:age Number) (:position Tag)
          :examples $ []
          :schema $ quote StructDef
        'Point2D $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Point2D (:x Number) (:y Number)
          :examples $ []
          :schema $ quote StructDef
        'StyleKey $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defunion StyleKey Tag String
          :examples $ []
          :schema $ quote UnionDef
        'TagShorthandEvent $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct TagShorthandEvent (:type Tag) (:path String)
          :examples $ []
          :schema $ quote StructDef
          :tests $ [] $ %{} 'TestEntry (:name |struct-receiver)
            :code $ quote $ let
                ev $ TagShorthandEvent :type :create :path |p
              assert= :create ev.:type
              assert= |p ev.:path
              assert= (:type ev) ev.:type
        'TypedStyle $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct TypedStyle
            :style $ Option $ Map StyleKey CssValue
          :examples $ []
          :schema $ quote StructDef
          :tests $ [] $ %{} 'TestEntry (:name |proves-mixed-option-map-members)
            :code $ quote $ let
                actual $ TypedStyle :style $ Some
                  {} (:padding-left 12) (:display :block) (|width |20px)
              assert=
                Some $ {} (:padding-left 12) (:display :block) (|width |20px)
                :style actual
            :tags $ #{} :collection-proof :unit
        'assign-alias $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn assign-alias (source value)
            let
                receiver source
                assigned value
              reset! receiver assigned
          :examples $ []
          :schema $ quote $ Fn (Ref T) T (-> T) (:generics T) (:features :state)
        'assign-global $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn assign-global (value) (reset! reset-proof-count value)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number) (:features :state)
          :tests $ [] $ %{} 'TestEntry (:name |global-number-and-nested-return)
            :code $ quote $ assert= &unit
              do
                assert= 1 $ assign-global 1
                assert= 3 $ reset! reset-proof-count $ reset! reset-proof-count 3
                assert= 3 $ deref reset-proof-count
                assert= 0 $ assign-global 0
            :tags $ #{} :reset-proof :reset-wasm :types :unit
        'assign-number $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn assign-number (source value) (reset! source value)
          :examples $ []
          :schema $ quote $ Fn (Ref Number) Number (-> Number) (:features :state)
          :tests $ []
            %{} 'TestEntry (:name |assigned-value-retains-scalar-and-alias-types)
              :code $ quote $ let
                  source $ ref 1
                assert= 2 $ assign-number source 2
                assert= 2 $ deref source
                assert= 3 $ assign-alias source 3
                assert= 3 $ deref source
                assert= false $ assign-alias (ref true) false
                assert= &unit $ assign-alias (ref &unit) &unit
                assert= :ok $ assign-open :ok
              :tags $ #{} :reset-proof :types :unit
            %{} 'TestEntry
              :name |assigned-value-retains-nominal-and-container-types
              :code $ quote $ let
                  initial $ Some |before
                  source $ ref $ Some |before
                  values $ ref $ [] 1
                  mapping $ ref $ {} (:a 1)
                assert= (Some |after)
                  assign-option source $ Some |after
                assert= None $ assign-option source None
                assert= ([] 2 3)
                  assign-alias values $ [] 2 3
                assert=
                  {} $ :b 2
                  assign-alias mapping $ {} $ :b 2
              :tags $ #{} :reset-proof :types :unit
            %{} 'TestEntry
              :name |target-before-value-once-and-errors-do-not-write
              :code $ quote $ let
                  source $ ref 1
                  order $ ref 0
                  target $ fn ()
                    hint-fn $ Fn $ -> (Ref Number)
                    assert= 0 $ deref order
                    reset! order 1
                    , source
                  value $ fn ()
                    hint-fn $ Fn $ -> Number
                    assert= 1 $ deref order
                    reset! order 2
                    , 7
                assert= 7 $ reset! (target) (value)
                assert= 2 $ deref order
                assert= 7 $ deref source
                assert= |value-failure $ try
                  reset! source $ raise |value-failure
                  fn (error) error
                assert= 7 $ deref source
                assert= |target-failure $ try
                  reset! (raise |target-failure) (value)
                  fn (error) error
                assert= 2 $ deref order
                assert= 7 $ deref source
              :tags $ #{} :reset-proof :types :unit
        'assign-open $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn assign-open (value)
            let
                source $ ref value
              reset! source value
          :examples $ []
          :schema $ quote $ Fn T (-> T) (:generics T)
        'assign-option $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn assign-option (source value) (reset! source value)
          :examples $ []
          :schema $ quote $ Fn
            Ref $ Option String
            Option String
            -> $ Option String
            :features :state
        'check-point-type $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn check-point-type (p) (&struct? p)
          :examples $ []
          :schema $ quote $ Fn Point2D (-> Bool)
        'checked-literal-alias $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn checked-literal-alias ()
            let
                values $ assert-type
                  {} (:present 7) (:absent nil)
                  Map Tag $ JsNullish Number
                alias values
              NullableNumberStore :values alias :nested $ [] alias
          :examples $ []
          :schema $ quote $ Fn (-> NullableNumberStore) (:features :js-ffi)
          :tests $ [] $ %{} 'TestEntry (:name |literal-contract)
            :code $ quote $ let
                run! $ fn ()
                  hint-fn $ Fn (-> Unit) (:features :js-ffi)
                  let
                      stored $ checked-literal-alias
                    assert=
                      {} (:present 7) (:absent nil)
                      :values stored
                    assert=
                      [] $ {} (:present 7) (:absent nil)
                      :nested stored
                  , &unit
              run!
            :tags $ #{} :collection-proof
        'collect-unique-proof $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn collect-unique-proof (names)
            let
                initial $ assert-type (#{}) (Set String)
              fold names initial $ fn (days name)
                .union days $ #{} name
          :examples $ []
          :schema $ quote $ Fn (List String)
            -> $ Set String
          :tests $ [] $ %{} 'TestEntry (:name |empty-container-contract)
            :code $ quote $ do
              assert= (#{})
                collect-unique-proof $ []
              assert= (#{} |a |b)
                collect-unique-proof $ [] |a |b |a
            :tags $ #{} :empty-container-proof
        'compact-packet-roundtrip $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn compact-packet-roundtrip (alt?)
            let
                b0 $ if alt? false true
                t0 $ if alt? :beta :alpha
                s0 $ assert-type (if alt? 21 9) UInt8
                d0 $ assert-type (if alt? -7 12) Int16
                lbl $ if alt? |two |one
                p1 $ CompactPacket :u &unit :flag b0 :kind t0 :small s0 :delta d0 :label lbl
                p1-dup $ CompactPacket :u &unit :flag b0 :kind t0 :small s0 :delta d0 :label $ &str:concat lbl |
                p1-other $ CompactPacket :u &unit :flag (not b0) :kind t0 :small s0 :delta d0 :label lbl
                p-updated $ update p1 :label $ fn (s) (&str:concat s |-ok)
                p-assoc $ &struct:assoc-at p1 1 :flag $ not b0
                p-with $ &struct:with-at p1 0 :delta (assert-type 99 Int16) 4 :small $ assert-type 42 UInt8
                e0 $ CompactEvent :Idle
                e1 $ CompactEvent :Deliver p1
                e1-dup $ CompactEvent :Deliver p1-dup
                e1-assoc $ &enum:assoc e1 1 p-updated
                m-pkt $ &{} p1 e1
                m-ev $ &{} e0 100
                as-map $ .to-map p1
                empty-p1? $ .empty? p1
                matched-e1 $ match e1
                  (:Idle) false
                  (:Deliver pkt)
                    and
                      = (:label pkt) lbl
                      = (:u pkt) &unit
                      = (:flag pkt) b0
                      = (:kind pkt) t0
                      = (:small pkt) s0
                      = (:delta pkt) d0
                matched-e0 $ match e0
                  (:Idle) true
                  (:Deliver _pkt) false
                eq-ok $ and (= p1 p1-dup) (not= p1 p1-other) (= e1 e1-dup) (not= e1 e0)
                struct-ops-ok $ and
                  = (:u p1) &unit
                  = (:flag p-assoc) (not b0)
                  = (:delta p-with) (assert-type 99 Int16)
                  = (:small p-with) (assert-type 42 UInt8)
                  = (:label p-updated) (&str:concat lbl |-ok)
                  = (&struct:count p1) 6
                  not empty-p1?
                enum-ops-ok $ and matched-e1 matched-e0
                  =
                    assert-type (&enum:nth e0 0) Tag
                    , :Idle
                  =
                    assert-type (&enum:nth e1-assoc 1) CompactPacket
                    , p-updated
                  = (&enum:count e0) 1
                  = (&enum:count e1) 2
                map-ops-ok $ and (&map:contains? m-pkt p1-dup) (&map:contains? m-ev e0)
                  = (&map:get m-pkt p1-dup) (Some e1-dup)
                  = (&map:get m-ev e0) (Some 100)
                  = (&map:count as-map) 6
                  &map:contains? as-map :kind
                  &map:contains? as-map :label
                  match (&map:get as-map :label)
                    (:some v)
                      = (assert-type v String) lbl
                    (:none) false
                  match (&map:get as-map :kind)
                    (:some v)
                      = (assert-type v Tag) t0
                    (:none) false
              and eq-ok struct-ops-ok enum-ops-ok map-ops-ok
          :examples $ []
          :schema $ quote $ Fn Bool (-> Bool)
          :tests $ [] $ %{} 'TestEntry (:name |compact-struct-enum-roundtrip)
            :code $ quote $ do
              assert= true $ compact-packet-roundtrip false
              assert= true $ compact-packet-roundtrip true
            :tags $ #{} :wasm-compact-portable
        'default-fields-from-literal $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn default-fields-from-literal (fields) fields
          :examples $ []
          :schema $ quote $ Fn DefaultFields (-> DefaultFields)
          :tests $ [] $ %{} 'TestEntry (:name |literal-rewrite-fills-declared-defaults)
            :code $ quote $ do
              assert= (DefaultFields :host |a)
                default-fields-from-literal $ {} $ :host |a
              assert=
                DefaultFields :host |b :port 1 :proxy $ Some |p
                default-fields-from-literal $ {} (:host |b) (:port 1)
                  :proxy $ Some |p
              assert= |guest $ :label $ default-fields-from-literal
                {} $ :host |c
            :tags $ #{} :struct-defaults :unit
        'empty-list-proof $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn empty-list-proof ()
            assert-type ([]) (List String)
          :examples $ []
          :schema $ quote $ Fn
            -> $ List String
          :tests $ [] $ %{} 'TestEntry (:name |empty-container-contract)
            :code $ quote $ assert= ([]) (empty-list-proof)
            :tags $ #{} :empty-container-proof
        'empty-map-proof $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn empty-map-proof () (&{})
          :examples $ []
          :schema $ quote $ Fn
            -> $ Map Tag String
          :tests $ [] $ %{} 'TestEntry (:name |empty-container-contract)
            :code $ quote $ assert= ({}) (empty-map-proof)
            :tags $ #{} :empty-container-proof
        'empty-set-proof $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn empty-set-proof (flag)
            assert-type
              let
                  initial $ #{}
                  alias initial
                if flag alias $ #{}
              Set String
          :examples $ []
          :schema $ quote $ Fn Bool
            -> $ Set String
          :tests $ [] $ %{} 'TestEntry (:name |empty-container-contract)
            :code $ quote $ do
              assert= (#{}) (empty-set-proof true)
              assert= (#{}) (empty-set-proof false)
            :tags $ #{} :empty-container-proof
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () (test-struct) (test-methods) (test-match) (test-polymorphism) (test-edn) (test-struct-with) (test-loose-struct-rewrite) (test-map-to-struct) (test-postfix) (do true)
          :examples $ []
          :schema $ quote $ Fn (-> Bool) (:features :io)
        'nullable-callback-choice $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn nullable-callback-choice (present?) (if present? NullableEvent nil)
          :examples $ []
          :schema $ quote $ Fn Bool
            -> $ JsNullish NullableEventHandler
            :features :js-ffi
          :tests $ [] $ %{} 'TestEntry (:name |nullable-exit-evidence)
            :code $ quote $ let
                run! $ fn ()
                  hint-fn $ Fn (-> Unit) (:features :js-ffi)
                  assert= NullableEvent $ nullable-callback-choice true
                  assert= nil $ nullable-callback-choice false
                  , &unit
              run!
            :tags $ #{} :contextual-proof
        'nullable-choice $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn nullable-choice (present? value) (if present? value nil)
          :examples $ []
          :schema $ quote $ Fn Bool Number
            -> $ JsNullish Number
            :features :js-ffi
          :tests $ [] $ %{} 'TestEntry (:name |nullable-exit-evidence)
            :code $ quote $ let
                run! $ fn ()
                  hint-fn $ Fn (-> Unit) (:features :js-ffi)
                  assert= 7 $ nullable-choice true 7
                  assert= nil $ nullable-choice false 7
                  , &unit
              run!
            :tags $ #{} :contextual-proof
        'nullable-let-choice $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn nullable-let-choice (present? value)
            let
                selected value
                alias selected
              if present? alias nil
          :examples $ []
          :schema $ quote $ Fn Bool Number
            -> $ JsNullish Number
            :features :js-ffi
          :tests $ [] $ %{} 'TestEntry (:name |nullable-exit-evidence)
            :code $ quote $ let
                run! $ fn ()
                  hint-fn $ Fn (-> Unit) (:features :js-ffi)
                  assert= 7 $ nullable-let-choice true 7
                  assert= nil $ nullable-let-choice false 7
                  , &unit
              run!
            :tags $ #{} :contextual-proof
        'nullable-literal-return $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn nullable-literal-return (present?)
            let
                values $ {} (:present 7) (:absent nil)
                alias values
              if present? alias $ {} $ :absent nil
          :examples $ []
          :schema $ quote $ Fn Bool
            -> $ Map Tag $ JsNullish Number
            :features :js-ffi
          :tests $ [] $ %{} 'TestEntry (:name |literal-contract)
            :code $ quote $ let
                run! $ fn ()
                  hint-fn $ Fn (-> Unit) (:features :js-ffi)
                  assert=
                    {} (:present 7) (:absent nil)
                    nullable-literal-return true
                  assert=
                    {} $ :absent nil
                    nullable-literal-return false
                  , &unit
              run!
            :tags $ #{} :collection-proof
        'nullable-match $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn nullable-match (selected)
            match selected
              (:some value) value
              (:none) nil
          :examples $ []
          :schema $ quote $ Fn (Option Number)
            -> $ JsNullish Number
            :features :js-ffi
          :tests $ [] $ %{} 'TestEntry (:name |nullable-exit-evidence)
            :code $ quote $ let
                run! $ fn ()
                  hint-fn $ Fn (-> Unit) (:features :js-ffi)
                  assert= 7 $ nullable-match $ Some 7
                  assert= nil $ nullable-match None
                  , &unit
              run!
            :tags $ #{} :contextual-proof
        'nullable-raised-choice $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn nullable-raised-choice (present? value)
            if present? value $ raise |no-value
          :examples $ []
          :schema $ quote $ Fn Bool Number
            -> $ JsNullish Number
          :tests $ [] $ %{} 'TestEntry (:name |nullable-exit-evidence)
            :code $ quote $ assert= 7 (nullable-raised-choice true 7)
            :tags $ #{} :contextual-proof
        'nullable-reversed-choice $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn nullable-reversed-choice (present? value) (if present? nil value)
          :examples $ []
          :schema $ quote $ Fn Bool Number
            -> $ JsNullish Number
            :features :js-ffi
          :tests $ [] $ %{} 'TestEntry (:name |nullable-exit-evidence)
            :code $ quote $ let
                run! $ fn ()
                  hint-fn $ Fn (-> Unit) (:features :js-ffi)
                  assert= nil $ nullable-reversed-choice true 7
                  assert= 7 $ nullable-reversed-choice false 7
                  , &unit
              run!
            :tags $ #{} :contextual-proof
        'nullable-shadow-choice $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn nullable-shadow-choice (present? value)
            let
                selected value
              let
                  selected selected
                if present? selected nil
          :examples $ []
          :schema $ quote $ Fn Bool Number
            -> $ JsNullish Number
            :features :js-ffi
          :tests $ [] $ %{} 'TestEntry (:name |nullable-exit-evidence)
            :code $ quote $ let
                run! $ fn ()
                  hint-fn $ Fn (-> Unit) (:features :js-ffi)
                  assert= 7 $ nullable-shadow-choice true 7
                  assert= nil $ nullable-shadow-choice false 7
                  , &unit
              run!
            :tags $ #{} :contextual-proof
        'nullish-literal-list $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn nullish-literal-list () ([] 7 nil)
          :examples $ []
          :schema $ quote $ Fn
            -> $ JsNullish $ List (JsNullish Number)
            :features :js-ffi
          :tests $ [] $ %{} 'TestEntry (:name |literal-contract)
            :code $ quote $ let
                run! $ fn ()
                  hint-fn $ Fn (-> Unit) (:features :js-ffi)
                  assert= ([] 7 nil) (nullish-literal-list)
                  , &unit
              run!
            :tags $ #{} :collection-proof
        'option-fields-count $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn option-fields-count (fields) (:count fields)
          :examples $ []
          :schema $ quote $ Fn OptionFields
            -> $ Option Number
        'option-fields-from-literal $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn option-fields-from-literal (fields) fields
          :examples $ []
          :schema $ quote $ Fn OptionFields (-> OptionFields)
          :tests $ [] $ %{} 'TestEntry
            :name |literal-rewrite-fills-omitted-option-fields-with-none
            :code $ quote $ do
              assert=
                OptionFields :count $ Some 1
                option-fields-from-literal $ {} $ :count (Some 1)
              assert= None $ :label $ option-fields-from-literal
                {} $ :count $ Some 1
              assert= None $ :count $ option-fields-from-literal
                {} $ :label $ Some |saved
              assert= (OptionFields)
                option-fields-from-literal $ {}
            :tags $ #{} :option-fields :unit
        'read-asserted-map-literal-store $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn read-asserted-map-literal-store (source)
            let
                store source
              assert-type store MapLiteralStore
              :text store
          :examples $ []
          :schema $ quote $ Fn Dynamic (-> String)
          :tests $ [] $ %{} 'TestEntry (:name |assert-type-statement-narrows-struct)
            :code $ quote $ assert= |ok
              read-asserted-map-literal-store $ MapLiteralStore :text |ok
        'read-context-box $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn read-context-box (box)
            .unwrap-or (:count box) 160
          :examples $ []
          :schema $ quote $ Fn (ContextBox T) (-> Number) (:generics T)
          :tests $ [] $ %{} 'TestEntry (:name |generic-contextual-constructors)
            :code $ quote $ let ()
              assert= 7 $ read-context-box $ ContextBox :value 1 :count (Some 7)
              assert= 8 $ read-context-box $ {} (:value |text)
                :count $ Some 8
              assert= 160 $ read-context-box $ {} (:value 1) (:count None)
              assert= 160 $ read-context-box $ {} (:value 1)
            :tags $ #{} :nominal-contextual
        'read-env-option $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn read-env-option (name)
            let
                key name
              &get-env key
          :examples $ []
          :schema $ quote $ Fn String
            -> $ Option String
            :features :env :io
          :tests $ []
            %{} 'TestEntry (:name |env-wrapper-retains-producer-evidence)
              :code $ quote $ let
                  missing-name |__CALCIT_ENV_MISSING_7E01__
                  present-name |__CALCIT_ENV_PROOF_1788__
                assert= (get-env present-name) (read-env-option present-name)
                assert= None $ read-env-option missing-name
                assert= |fallback $ .unwrap-or (read-env-option missing-name) |fallback
              :tags $ #{} :env-proof
            %{} 'TestEntry (:name |env-raw-primitive-returns-option)
              :code $ quote $ let
                  missing-name |__CALCIT_ENV_MISSING_7E01__
                  present-name |__CALCIT_ENV_PROOF_1788__
                assert= None $ &get-env missing-name
                assert= (get-env present-name) (&get-env present-name)
                assert= |fallback $ .unwrap-or (&get-env missing-name) |fallback
              :tags $ #{} :env-proof
        'read-let-asserted-map-literal-store $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn read-let-asserted-map-literal-store (source)
            let
                store $ assert-type source MapLiteralStore
              :text store
          :examples $ []
          :schema $ quote $ Fn Dynamic (-> String)
          :tests $ [] $ %{} 'TestEntry (:name |assert-type-expression-narrows-struct)
            :code $ quote $ assert= |ok
              read-let-asserted-map-literal-store $ MapLiteralStore :text |ok
        'read-number-box $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn read-number-box (box)
            + (:value box)
              .unwrap-or (:count box) 160
          :examples $ []
          :schema $ quote $ Fn (ContextBox Number) (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |concrete-contextual-constructors)
            :code $ quote $ let ()
              assert= 9 $ read-number-box $ ContextBox :value 1 :count (Some 8)
              assert= 9 $ read-number-box $ {} (:value 1)
                :count $ Some 8
            :tags $ #{} :nominal-contextual
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () (println |reloaded)
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
        'reset-proof-count $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref reset-proof-count 0
          :examples $ []
          :schema $ quote $ Ref Number
        'sum-point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn sum-point (p)
            &+ (:x p) (:y p)
          :examples $ []
          :schema $ quote $ Fn Point2D (-> Number)
        'test-edn $ %{} 'CodeEntry (:doc |)
          :code $ quote $ fn ()
            let
                content "|%{} :Lagopus (:name |La)"
                data $ parse-cirru-edn-as content Lagopus
              println |EDN: data
              assert= true $ any? (&struct:impls data)
                fn (impl)
                  = (impl-origin impl) (Some BirdTrait)
            let
                l1 $ %{} Lagopus $ :name |LagopusA
              println |EDN: $ format-cirru-edn l1
            let
                data $ %{} Demo (:a 1)
                  :b $ [] 2 3
                  :c 4
                  :d 5
              assert= "|%{} 'Demo (:a 1) (:c 4) (:d 5)\n  :b $ [] 2 3" $ trim $ format-cirru-edn data
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
        'test-loose-struct-rewrite $ %{} 'CodeEntry (:doc |)
          :code $ quote $ fn () (log-title "|Testing loose-to-struct rewrite")
            assert= 30 $ sum-point $ ?{} :x 10 :y 20
            assert= true $ check-point-type $ ?{} :x 10 :y 20
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
        'test-map-to-struct $ %{} 'CodeEntry (:doc |)
          :code $ quote $ fn () (log-title "|Testing map-to-struct rewrite")
            assert= 30 $ sum-point $ {} (:x 10) (:y 20)
            assert= true $ check-point-type $ {} (:x 10) (:y 20)
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
        'test-match $ %{} 'CodeEntry (:doc |)
          :code $ quote $ fn () (log-title "|Testing struct match")
            let
                a1 $ %{} A $ :a 1
                b1 $ %{} B $ :b 2
                c1 $ %{} C $ :c 3
              assert= 1 $ struct-match a1
                A aa $ :a aa
                B bb $ :b bb
                _ o (println |others) :other
              assert= 2 $ struct-match b1
                A aa $ :a aa
                B bb $ :b bb
                _ o (println |others) :other
              assert= :other $ struct-match c1
                A aa $ :a aa
                B bb $ :b bb
                _ o (println |others) :other
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
        'test-methods $ %{} 'CodeEntry (:doc |)
          :code $ quote $ fn () (log-title "|Testing struct methods")
            &let
              kitty $ %{} Cat (:name |kitty) (:color :red)
              assert= :Cat $ &struct:get-name kitty
              assert= :red $ :color kitty
              assert= (Some Cat) (&struct:definition kitty)
              assert= true $ &struct:matches? kitty $ %{} Cat (:name |kitty) (:color :red)
              assert= (&struct:to-map kitty) (&{} :name |kitty :color :red)
              assert= 2 $ &struct:count kitty
              assert= true $ &struct:contains? kitty $ &struct:field-tag kitty 0
              assert= true $ &struct:contains? kitty $ &struct:field-tag kitty 1
              assert= true $ &struct:contains? kitty :color
              assert= false $ &struct:contains? kitty :age
              assert=
                %{} Cat (:name |kitty) (:color :blue)
                &struct:assoc kitty :color :blue
              assert=
                &struct:from-map Cat $ &{} :name |kitty :color :red
                %{} Cat (:name |kitty) (:color :red)
              &let
                persian $ &struct:extend-as kitty :Persian :age 10
                assert= 10 $ &struct:nth persian 0 :age
                assert= :Persian $ &struct:get-name persian
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'test-polymorphism $ %{} 'CodeEntry (:doc |)
          :code $ quote $ fn () (log-title "|Test struct polymorphism") (println Lagopus)
            let
                l1 $ %{} Lagopus $ :name |LagopusA
                l1b $ %{} Lagopus $ :name |Demo
                l1t l1
              assert-traits l1t BirdTrait
              let
                  l2 $ l1t .rename |LagopusB
                  l2t l2
                assert-traits l2t BirdTrait
                println l1
                l1t .show
                l2t .show
                assert= (&struct:impls l1) (&struct:impls l1b)
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
        'test-postfix $ %{} 'CodeEntry (:doc "|test postfix syntax")
          :code $ quote $ fn () (log-title "|Testing postfix syntax")
            let
                p $ &%{} Point2D :x 10 :y 20
              assert= 10 $ p :x
              assert= 20 $ p :y
            let
                l1 $ %{} Lagopus $ :name |LagopusA
              assert= |LagopusA $ :name l1
              let
                  l2 $ l1 .rename |LagopusB
                assert-type l2 Lagopus
                assert= |LagopusB $ :name l2
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
        'test-struct $ %{} 'CodeEntry (:doc |)
          :code $ quote $ fn () (log-title "|Testing struct")
            let
                p1 $ %{} Person (:name |Chen) (:age 20) (:position :mainland)
                p2 $ &%{} Person :name |Chen :age 20 :position :mainland
                p0 $ &%{} Person :name | :age 0 :position :none
                p3 $ &%{} Person :name |Chen :age 23 :position :mainland
                c1 $ %{} City (:name |Shanghai) (:province |Shanghai)
              assert= (Some Person) (&struct:definition p0)
              assert= 0 $ :age p0
              assert= | $ :name p0
              assert= :none $ :position p0
              assert= 20 $ :age p1
              assert= 20 $ :age p2
              assert= 23 $ :age p3
              assert= 23 $ :age p3
              assert= :struct $ &type-of p1
              assert= (&struct:to-map p1)
                {} (:name |Chen) (:age 20) (:position :mainland)
              assert= 21 $ :age $ &struct:from-map Person
                {} (:name |Chen) (:age 21) (:position :mainland)
              assert=
                .keys $ .to-map p2
                #{} :age :name :position
              assert-detect identity $ &struct:matches? p1 p1
              assert-detect identity $ &struct:matches? p1 p2
              assert-detect not $ &struct:matches? p1 c1
              &let
                p4 $ .assoc p1 :age 30
                assert= 20 $ :age p1
                assert= 30 $ :age p4
              inside-js: $ js/console.log $ calcit.js/to-js-data p1
              assert-detect identity $ = p1 p1
              assert-detect identity $ = p1 p2
              assert-detect not $ = p1 p3
              assert-detect not $ &= p1 c1
              assert=
                %{} Person (:age 23) (:name |Ye) (:position :mainland)
                struct-with p1 (:age 23) (:name |Ye)
              assert=
                %{} Person (:age 23) (:name |Ye) (:position :mainland)
                struct-with p1 (:age 23) (:name |Ye)
              assert-detect identity $ contains? p1 :name
              assert-detect not $ contains? p1 :surname
              assert= 3 $ count p1
              assert= 21 $ :age $ .assoc p1 :age 21
              assert= 20 $ :age p1
              let
                  read-open $ fn (value)
                    hint-fn $ Fn Dynamic $ ->
                      List $ Option Dynamic
                    [] (get value :age) (get value |name) (get value :missing) (get value 0)
                assert=
                  [] (Some 20) (Some |Chen) None None
                  read-open p1
          :examples $ []
          :schema $ quote $ Fn (-> Dynamic) (:features :io :js-ffi)
        'test-struct-complete-construction $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn test-struct-complete-construction ()
            let
                complete $ Point2D :y 2 :x 1
                ordered $ Point2D :x 1 :y 2
              assert= complete ordered
              , 1
          :examples $ []
          :schema $ quote $ Fn (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |complete-alias-dynamic)
            :code $ quote $ assert= 1 (test-struct-complete-construction)
            :tags $ #{} :struct-shape :unit
        'test-struct-with $ %{} 'CodeEntry (:doc "|test struct-with")
          :code $ quote $ fn () (log-title "|Testing struct-with")
            let
                p1 $ %{} Person (:name |Chen) (:age 20) (:position :hangzhou)
                p2 $ struct-with p1 (:age 21) (:position :shanghai)
              ; println |P2 p2
              assert= 20 $ :age p1
              assert= 21 $ :age p2
              assert= :hangzhou $ :position p1
              assert= :shanghai $ :position p2
              assert= |Chen $ :name p2
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
        'try-bool $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn try-bool (fail?)
            try
              if fail? (raise |fixture-failure) true
              fn (message) false
          :examples $ []
          :schema $ quote $ Fn Bool (-> Bool)
          :tests $ []
            %{} 'TestEntry (:name |normal-bool)
              :code $ quote $ assert= true (try-bool false)
              :tags $ #{} :try-proof :unit
            %{} 'TestEntry (:name |caught-bool)
              :code $ quote $ assert= false (try-bool true)
              :tags $ #{} :try-proof :unit
        'try-effect-order $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn try-effect-order (fail?)
            let
                events $ ref $ [] |start
              try
                let ()
                  reset! events $ .append (deref events) |body
                  if fail? (raise |fixture-failure) 7
                let ()
                  reset! events $ .append (deref events) |handler-eval
                  fn (message) (assert= |fixture-failure message)
                    reset! events $ .append (deref events) |handler-call
                    , 0
              deref events
          :examples $ []
          :schema $ quote $ Fn Bool
            -> $ List String
          :tests $ []
            %{} 'TestEntry (:name |normal-evaluation-order)
              :code $ quote $ assert= ([] |start |body) (try-effect-order false)
              :tags $ #{} :try-proof :unit
            %{} 'TestEntry (:name |caught-evaluation-order)
              :code $ quote $ assert= ([] |start |body |handler-eval |handler-call) (try-effect-order true)
              :tags $ #{} :try-proof :unit
        'try-factory-never $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn try-factory-never (fail?)
            try
              if fail? (raise |fixture-failure) 7
              raise |handler-failure
          :examples $ []
          :schema $ quote $ Fn Bool (-> Number)
          :tests $ []
            %{} 'TestEntry (:name |normal-does-not-evaluate-raising-factory)
              :code $ quote $ assert= 7 (try-factory-never false)
              :tags $ #{} :try-proof :unit
            %{} 'TestEntry (:name |raising-factory-failure-propagates)
              :code $ quote $ assert= |handler-failure
                try (try-factory-never true)
                  fn (message) message
              :tags $ #{} :try-proof :unit
        'try-handler-never $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn try-handler-never (fail?)
            try
              if fail? (raise |fixture-failure) 7
              fn (message) (raise message)
          :examples $ []
          :schema $ quote $ Fn Bool (-> Number)
          :tests $ []
            %{} 'TestEntry (:name |raise-has-no-caught-value)
              :code $ quote $ assert= 7 (try-handler-never false)
              :tags $ #{} :try-proof :unit
            %{} 'TestEntry (:name |handler-failure-propagates)
              :code $ quote $ assert= |fixture-failure
                try (try-handler-never true)
                  fn (message) message
              :tags $ #{} :try-proof :unit
        'try-hinted-handler $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn try-hinted-handler (fail?)
            try
              if fail? (raise |fixture-failure) true
              fn (message)
                hint-fn $ Fn String $ -> Bool
                , false
          :examples $ []
          :schema $ quote $ Fn Bool (-> Bool)
          :tests $ []
            %{} 'TestEntry (:name |normal)
              :code $ quote $ assert= true (try-hinted-handler false)
              :tags $ #{} :try-proof :unit
            %{} 'TestEntry (:name |caught)
              :code $ quote $ assert= false (try-hinted-handler true)
              :tags $ #{} :try-proof :unit
        'try-imported-handler $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn try-imported-handler (fail?)
            try
              if fail? (raise |fixture-failure) |normal
              , identity
          :examples $ []
          :schema $ quote $ Fn Bool (-> String)
          :tests $ []
            %{} 'TestEntry (:name |normal)
              :code $ quote $ assert= |normal (try-imported-handler false)
              :tags $ #{} :try-proof :unit
            %{} 'TestEntry (:name |caught)
              :code $ quote $ assert= |fixture-failure (try-imported-handler true)
              :tags $ #{} :try-proof :unit
        'try-lazy! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn try-lazy! ()
            let
                counter $ ref 0
              assert= 7 $ try 7 $ let () (reset! counter 1)
                fn (message) 0
              deref counter
          :examples $ []
          :schema $ quote $ Fn (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |handler-factory-is-lazy)
            :code $ quote $ assert= 0 (try-lazy!)
            :tags $ #{} :try-proof :unit
        'try-normal-never $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn try-normal-never ()
            try (raise |fixture-failure)
              fn (message) message
          :examples $ []
          :schema $ quote $ Fn (-> String)
          :tests $ [] $ %{} 'TestEntry (:name |raise-has-no-normal-value)
            :code $ quote $ assert= |fixture-failure (try-normal-never)
            :tags $ #{} :try-proof :unit
        'try-option $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn try-option (fail?)
            try
              if fail? (raise |fixture-failure) (Some 7)
              fn (message) None
          :examples $ []
          :schema $ quote $ Fn Bool
            -> $ Option Number
          :tests $ []
            %{} 'TestEntry (:name |normal-option)
              :code $ quote $ assert= (Some 7) (try-option false)
              :tags $ #{} :try-proof :unit
            %{} 'TestEntry (:name |caught-option)
              :code $ quote $ assert= None (try-option true)
              :tags $ #{} :try-proof :unit
        'try-optional-handler $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn try-optional-handler (fail?)
            try
              if fail? (raise |fixture-failure) |normal
              fn (message extra)
                hint-fn $ Fn String (Option Number) (-> String)
                assert= None extra
                , message
          :examples $ []
          :schema $ quote $ Fn Bool (-> String)
          :tests $ []
            %{} 'TestEntry (:name |normal-value)
              :code $ quote $ assert= |normal (try-optional-handler false)
              :tags $ #{} :try-proof :unit
            %{} 'TestEntry (:name |omitted-trailing-option-is-none)
              :code $ quote $ assert= |fixture-failure (try-optional-handler true)
              :tags $ #{} :try-proof :unit
        'try-proc-handler $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn try-proc-handler (fail?)
            try
              if fail? (raise |fixture-failure) 7
              , &str:count
          :examples $ []
          :schema $ quote $ Fn Bool (-> Number)
          :tests $ []
            %{} 'TestEntry (:name |normal)
              :code $ quote $ assert= 7 (try-proc-handler false)
              :tags $ #{} :try-proof :unit
            %{} 'TestEntry (:name |caught)
              :code $ quote $ assert= 15 (try-proc-handler true)
              :tags $ #{} :try-proof :unit
        'try-rest-handler $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn try-rest-handler (fail?)
            try
              if fail? (raise |fixture-failure) 7
              fn (& messages)
                hint-fn $ Fn & String $ -> Number
                .len messages
          :examples $ []
          :schema $ quote $ Fn Bool (-> Number)
          :tests $ []
            %{} 'TestEntry (:name |normal-value)
              :code $ quote $ assert= 7 (try-rest-handler false)
              :tags $ #{} :try-proof :unit
            %{} 'TestEntry (:name |handler-receives-one-string-in-list)
              :code $ quote $ assert= 1 (try-rest-handler true)
              :tags $ #{} :try-proof :unit
        'try-rest-ignored $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn try-rest-ignored (fail?)
            try
              if fail? (raise |fixture-failure) 7
              fn (& messages) 0
          :examples $ []
          :schema $ quote $ Fn Bool (-> Number)
          :tests $ []
            %{} 'TestEntry (:name |normal)
              :code $ quote $ assert= 7 (try-rest-ignored false)
              :tags $ #{} :try-proof :unit
            %{} 'TestEntry (:name |caught)
              :code $ quote $ assert= 0 (try-rest-ignored true)
              :tags $ #{} :try-proof :unit
        'try-rest-prefix $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn try-rest-prefix (fail?)
            try
              if fail? (raise |fixture-failure) 7
              fn (message & others) (.len message)
          :examples $ []
          :schema $ quote $ Fn Bool (-> Number)
          :tests $ []
            %{} 'TestEntry (:name |normal)
              :code $ quote $ assert= 7 (try-rest-prefix false)
              :tags $ #{} :try-proof :unit
            %{} 'TestEntry (:name |caught)
              :code $ quote $ assert= 15 (try-rest-prefix true)
              :tags $ #{} :try-proof :unit
        'try-result $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn try-result (fail?)
            try
              if fail? (raise |fixture-failure) (Result :ok 7)
              fn (message) (Result :err message)
          :examples $ []
          :schema $ quote $ Fn Bool
            -> $ Result Number String
          :tests $ []
            %{} 'TestEntry (:name |normal-result)
              :code $ quote $ assert= (Result :ok 7) (try-result false)
              :tags $ #{} :try-proof :unit
            %{} 'TestEntry (:name |caught-result)
              :code $ quote $ assert= (Result :err |fixture-failure) (try-result true)
              :tags $ #{} :try-proof :unit
        'try-string $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn try-string (fail?)
            try
              if fail? (raise |fixture-failure) |normal
              fn (message) message
          :examples $ []
          :schema $ quote $ Fn Bool (-> String)
          :tests $ []
            %{} 'TestEntry (:name |normal-string)
              :code $ quote $ assert= |normal (try-string false)
              :tags $ #{} :try-proof :unit
            %{} 'TestEntry (:name |caught-string-input)
              :code $ quote $ assert= |fixture-failure (try-string true)
              :tags $ #{} :try-proof :unit
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns test-struct.main
          :require $ util.core :refer $ log-title inside-js:

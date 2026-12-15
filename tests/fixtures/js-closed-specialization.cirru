
{}
  :about "|Machine-generated snapshot. Do not edit directly — changes will be overwritten. Use `calcit query` to inspect and `calcit edit`/`calcit tree` to modify. Run `calcit docs agents --contract` before mutations; use `--full` for first orientation or changed contract digest. Manual edits must follow format and schema conventions, then run `calcit edit format`."
  :package |js-closed-spec
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'js-closed-spec.main/main!) (:mode :native) (:reload-fn 'js-closed-spec.main/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'js-closed-spec.main
    %{} 'FileEntry
      :defs $ {}
        'Point $ %{} 'CodeEntry (:doc "|Closed 2D point struct")
          :code $ quote $ defstruct Point (:x Number) (:y Number)
          :examples $ []
          :schema $ quote StructDef
        'Status $ %{} 'CodeEntry (:doc "|Closed status enum")
          :code $ quote $ defenum Status (:idle) (:busy Number)
          :examples $ []
          :schema $ quote EnumDef
        'closed-enum-ops $ %{} 'CodeEntry
          :doc "|Closed Enum construction, access, match, and nullary equality"
          :code $ quote $ defn closed-enum-ops (s)
            let
                idle? $ = s $ Status :idle
                c $ count s
                tag0-idle? $ &= (&enum:nth s 0) :idle
                updated $ if idle? (Status :busy 1) (&enum:assoc s 1 42)
                matched $ match updated
                  (:idle) -1
                  (:busy n) n
              [] idle? c tag0-idle? matched
          :examples $ []
          :schema $ quote $ Fn Status
            -> $ Tuple Bool Number Bool Number
          :tests $ [] $ %{} 'TestEntry (:name |closed-enum-ops-parity)
            :code $ quote $ do
              assert= ([] true 1 true 1)
                closed-enum-ops $ Status :idle
              assert= ([] false 2 false 42)
                closed-enum-ops $ Status :busy 7
            :tags $ #{} :unit
        'closed-option-ops $ %{} 'CodeEntry (:doc "|Closed Option<Number> operations and equality")
          :code $ quote $ defn closed-option-ops (a b)
            let
                has-a $ .some? a
                no-b $ .none? b
                eq-none $ = b None
                eq-ab $ = a b
                unwrapped $ .unwrap-or a 99
                direct $ if has-a (.unwrap a) unwrapped
              [] has-a no-b eq-none eq-ab direct unwrapped
          :examples $ []
          :schema $ quote $ Fn (Option Number) (Option Number)
            -> $ Tuple Bool Bool Bool Bool Number Number
          :tests $ []
            %{} 'TestEntry (:name |closed-option-ops-parity)
              :code $ quote $ do
                assert= ([] true true true false 5 5)
                  closed-option-ops (Some 5) None
                assert= ([] false true true true 99 99) (closed-option-ops None None)
                let
                    not-a-number $ sqrt -1
                  assert= ([] true false false true not-a-number not-a-number)
                    closed-option-ops (Some not-a-number) (Some not-a-number)
                  assert= ([] true false false true 0 0)
                    closed-option-ops (Some 0) (Some -0)
              :tags $ #{} :unit
            %{} 'TestEntry (:name |closed-option-unwrap-none-throws)
              :code $ quote $ let
                  empty-opt $ assert-type None $ Option Number
                assert= true $ try
                  do (.unwrap empty-opt) false
                  fn (msg) (= msg |option:unwrap-received-none)
              :tags $ #{} :unit
        'closed-result-ops $ %{} 'CodeEntry (:doc "|Closed Result<Number, String> operations")
          :code $ quote $ defn closed-result-ops (r)
            let
                is-ok $ .ok? r
                is-err $ .err? r
                val $ .unwrap-or r -1
              [] is-ok is-err val
          :examples $ []
          :schema $ quote $ Fn (Result Number String)
            -> $ Tuple Bool Bool Number
          :tests $ [] $ %{} 'TestEntry (:name |closed-result-ops-parity)
            :code $ quote $ do
              assert= ([] true false 12)
                closed-result-ops $ Result :ok 12
              assert= ([] false true -1)
                closed-result-ops $ Result :err |bad
            :tags $ #{} :unit
        'closed-scalar-ops $ %{} 'CodeEntry
          :doc "|Closed scalar equality, NaN, -0, bool conditions, and string ops"
          :code $ quote $ defn closed-scalar-ops (n1 n2 s1 s2 t1 b1)
            let
                nan-ok $ = n1 n2
                zero-ok $ = n1 0
                str-eq $ = s1 s2
                str-ne $ not= s1 s2
                tag-eq $ = t1 :ready
                bool-eq $ /= b1 false
                joined $ &str:concat s1 s2
                empty-s $ &str:empty? s1
                inc-s $ &str:includes? joined |ab
                cond-val $ if
                  and (not empty-s) bool-eq
                  , 10 20
              [] nan-ok zero-ok str-eq str-ne tag-eq bool-eq joined empty-s inc-s cond-val
          :examples $ []
          :schema $ quote $ Fn Number Number String String Tag Bool
            -> $ Tuple Bool Bool Bool Bool Bool Bool String Bool Bool Number
          :tests $ [] $ %{} 'TestEntry (:name |closed-scalar-ops-parity)
            :code $ quote $ let
                not-a-number $ sqrt -1
              assert=
                [] true false true false true true |aa false false 10
                closed-scalar-ops not-a-number not-a-number |a |a :ready true
              assert=
                [] true true false true false false |ab false true 20
                closed-scalar-ops 0 -0 |a |b :other false
            :tags $ #{} :unit
        'closed-struct-ops $ %{} 'CodeEntry
          :doc "|Closed Struct construction, field ops, and equality"
          :code $ quote $ defn closed-struct-ops (x y)
            let
                p1 $ Point :y y :x x
                p2 $ Point :x x :y y
                cnt $ count p1
                has-x $ contains? p1 :x
                has-z $ contains? p1 :z
                sum $ + (:x p1) (:y p2)
                eq12 $ = p1 p2
                p3 $ .assoc p1 :x $ + x 1
                eq13 $ = p1 p3
              [] cnt has-x has-z sum eq12 eq13 (:x p1) (:x p3)
          :examples $ []
          :schema $ quote $ Fn Number Number
            -> $ Tuple Number Bool Bool Number Bool Bool Number Number
          :tests $ [] $ %{} 'TestEntry (:name |closed-struct-ops-parity)
            :code $ quote $ assert=
              [] 2 true false 10 true false 3 4
              closed-struct-ops 3 7
            :tags $ #{} :unit
        'closed-tuple-ops $ %{} 'CodeEntry (:doc "|Closed Tuple destructuring, count, and equality")
          :code $ quote $ defn closed-tuple-ops (t1 t2)
            let[] (tag-a num-a) t1 $ let
                eq-t $ = t1 t2
                len-t $ count t1
                empty-t $ empty? t1
              [] tag-a num-a eq-t len-t empty-t
          :examples $ []
          :schema $ quote $ Fn (Tuple Tag Number) (Tuple Tag Number)
            -> $ Tuple Tag Number Bool Number Bool
          :tests $ [] $ %{} 'TestEntry (:name |closed-tuple-ops-parity)
            :code $ quote $ do
              assert= ([] :ok 7 true 2 false)
                closed-tuple-ops ([] :ok 7) ([] :ok 7)
              assert= ([] :ok 0 false 2 false)
                closed-tuple-ops ([] :ok 0) ([] :ok 1)
            :tags $ #{} :unit
        'dynamic-boundary-checks $ %{} 'CodeEntry
          :doc "|Open Dynamic equality and struct validation keep 0 != false != nil"
          :code $ quote $ defn dynamic-boundary-checks (a b)
            let
                eq-ab $ &= a b
                rejected? $ try
                  do
                    decode-map-as
                      {} (:x a) (:y 2)
                      , Point
                    , false
                  fn (_msg) true
              [] eq-ab rejected?
          :examples $ []
          :schema $ quote $ Fn Dynamic Dynamic
            -> $ Tuple Bool Bool
            :open :decode
          :tests $ [] $ %{} 'TestEntry (:name |preserves-zero-false-nil-distinction)
            :code $ quote $ do
              assert= ([] false false) (dynamic-boundary-checks 0 false)
              assert= ([] false false) (dynamic-boundary-checks 0 &unit)
              assert= ([] false true) (dynamic-boundary-checks false &unit)
              assert= ([] false true) (dynamic-boundary-checks &unit 0)
              assert= ([] true false) (dynamic-boundary-checks 0 -0)
              assert= ([] true true) (dynamic-boundary-checks |s |s)
            :tags $ #{} :unit
        'eager-eval-order $ %{} 'CodeEntry
          :doc "|Side effects in specialized ops preserve exact left-to-right order"
          :code $ quote $ defn eager-eval-order ()
            let
                log $ ref $ assert-type ([]) (List String)
                record $ fn (label value)
                  hint-fn $ Fn String T (-> T) (:generics T) (:features :state)
                  reset! log $ append (deref log) label
                  , value
                p $ Point :y (record |first-y 2) :x $ record |second-x 1
                opt-none $ assert-type None $ Option Number
                fallback-res $ .unwrap-or opt-none $ record |third-fallback 9
                n1 $ record |fourth-lhs 10
                n2 $ record |fifth-rhs 10
                _ $ = n1 n2
              [] (:x p) (:y p) fallback-res $ deref log
          :examples $ []
          :schema $ quote $ Fn
            -> $ Tuple Number Number Number $ List String
            :features :state
          :tests $ [] $ %{} 'TestEntry (:name |preserves-left-to-right-evaluation-order)
            :code $ quote $ assert=
              [] 1 2 9 $ [] |first-y |second-x |third-fallback |fourth-lhs |fifth-rhs
              eager-eval-order
            :tags $ #{} :unit
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                not-a-number $ sqrt -1
              assert=
                [] 2 true false 10 true false 3 4
                closed-struct-ops 3 7
              assert= ([] true 1 true 1)
                closed-enum-ops $ Status :idle
              assert= ([] false 2 false 42)
                closed-enum-ops $ Status :busy 7
              assert= ([] true true true false 5 5)
                closed-option-ops (Some 5) None
              assert= ([] true false false true not-a-number not-a-number)
                closed-option-ops (Some not-a-number) (Some not-a-number)
              assert= ([] true false 12)
                closed-result-ops $ Result :ok 12
              assert= ([] false true -1)
                closed-result-ops $ Result :err |bad
              assert= ([] :ok 7 true 2 false)
                closed-tuple-ops ([] :ok 7) ([] :ok 7)
              assert=
                [] true false true false true true |aa false false 10
                closed-scalar-ops not-a-number not-a-number |a |a :ready true
              assert= ([] false false) (dynamic-boundary-checks 0 false)
              assert= ([] false false) (dynamic-boundary-checks 0 &unit)
              assert= ([] false true) (dynamic-boundary-checks false &unit)
              assert= ([] false true) (dynamic-boundary-checks &unit 0)
              assert=
                [] 1 2 9 $ [] |first-y |second-x |third-fallback |fourth-lhs |fifth-rhs
                eager-eval-order
              println |closed-spec-ok
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io :state)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns js-closed-spec.main (:require)

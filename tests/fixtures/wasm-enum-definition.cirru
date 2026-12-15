
{}
  :about "|Machine-generated snapshot. Do not edit directly — changes will be overwritten. Use `calcit query` to inspect and `calcit edit`/`calcit tree` to modify. Run `calcit docs agents --contract` before mutations; use `--full` for first orientation or changed contract digest. Manual edits must follow format and schema conventions, then run `calcit edit format`."
  :package |app
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/reload!)
      :feature-policy $ {} $ :dynamic :allow
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'app.main
    %{} 'FileEntry
      :defs $ {}
        'AltEnum $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum AltEnum (:pair Dynamic Dynamic) (:some Dynamic) (:initial Number) (:next Number) (:v Dynamic) (:numbers Number Number) (:flags Bool Bool) (:arg Number) (:start Number) (:raw Number) (:none) (:args Number Number) (:choices Bool Bool) (:words String String) (:leaf Number)
          :examples $ []
          :schema $ quote EnumDef
        'AltSome $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum AltSome (:some Number)
          :examples $ []
          :schema $ quote EnumDef
        'Change $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Change (:assoc Dynamic Dynamic) (:replace Dynamic)
          :examples $ []
          :schema $ quote EnumDef
          :tests $ []
            %{} 'TestEntry (:name |recover-open-number)
              :code $ quote $ let
                  c $ Change :assoc :age 11
                assert= 12 $ advance-number $ &enum:nth c 2
            %{} 'TestEntry (:name |compare-independent-constructions)
              :code $ quote $ let
                  a $ Change :assoc :age 11
                  b $ Change :assoc :age 11
                  other $ Change :assoc :age false
                assert= true $ &= a b
                assert= false $ &= a other
            %{} 'TestEntry (:name |update-open-number)
              :code $ quote $ let
                  c $ Change :assoc :age 0
                  updated $ &enum:assoc c 2 11
                assert= (Change :assoc :age 11) updated
            %{} 'TestEntry (:name |nominal-and-empty-branches)
              :code $ quote $ let
                  changes $ fn (idx)
                    hint-fn $ Fn Number $ -> (List Change)
                    if (&= idx 0)
                      [] $ Change :replace $ indexed-value idx
                      []
                assert=
                  [] $ Change :replace :name
                  changes 0
                assert= ([]) (changes 1)
            %{} 'TestEntry (:name |match-known-map-operations)
              :code $ quote $ let
                  apply-op $ fn (base op)
                    hint-fn $ Fn Dynamic Change $ -> Dynamic
                    match op
                      (:replace v) v
                      (:assoc k v) (&map:assoc base k v)
                  base $ {} $ :x 1
                  changed $ {} $ :x 2
                assert= changed $ apply-op base $ Change :replace changed
                assert= changed $ apply-op base $ Change :assoc :x 2
            %{} 'TestEntry (:name |reads-payload-from-mixed-match-results)
              :code $ quote $ let
                  check $ fn (op)
                    hint-fn $ Fn Number $ -> Bool
                    let
                        ops $ match
                          if (&= op 0) (Change :replace 1) (Change :assoc :id 1)
                          (:replace _)
                            [] $ Change :replace $ {} (:score 5)
                          (:assoc k v)
                            [] $ make-score 7
                      match (&list:nth ops 0)
                        (:replace v)
                          &=
                            {} $ :score 5
                            , v
                        (:assoc k v)
                          and (&= :score k) (&= 7 v)
                assert= true $ check 0
                assert= true $ check 1
        'Measurement $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Measurement (:count Number) (:label String)
          :examples $ []
          :schema $ quote StructDef
          :tests $ [] $ %{} 'TestEntry (:name |read-open-field-values)
            :code $ quote $ let
                m $ &struct:to-map $ Measurement :count 10 :label |sample
              assert= 10 $ .unwrap $ get m :count
              assert= |sample $ .unwrap $ get m :label
        'Pair $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Pair (:pair Bool Bool)
          :examples $ []
          :schema $ quote EnumDef
          :tests $ []
            %{} 'TestEntry (:name |changing-payload-keeps-definition)
              :code $ quote $ check-repacked!
            %{} 'TestEntry (:name |nominal-head-is-tag)
              :code $ quote $ let
                  a $ Pair :pair true false
                  b $ Pair :pair false true
                assert= true $ &= (&enum:nth a 0) (&enum:nth b 0)
                assert= :pair $ &enum:nth a 0
                assert= :some $ &enum:nth (Some 1) 0
                assert= :none $ &enum:nth None 0
        'advance $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn advance (acc n)
            assert= ([] n) (&enum:params acc)
            AltEnum :next $ &+ n 1
          :examples $ []
          :schema $ quote $ Fn Dynamic Number (-> Dynamic) (:open :decode)
          :tests $ [] $ %{} 'TestEntry (:name |named-fold)
            :code $ quote $ do
              foldl ([] 0 1) (AltEnum :initial 0) advance
              , &unit
        'advance-number $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn advance-number (v)
            if (number? v) (&+ v 1) -1
          :examples $ []
          :schema $ quote $ Fn Dynamic (-> Number) (:open :reflect)
        'apply-changes $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn apply-changes (base changes)
            match (destruct-list changes)
              (:none) base
              (:some head tail)
                recur (finish-operation head) tail
          :examples $ []
          :schema $ quote $ Fn Dynamic (List Change) (-> Dynamic) (:open :reflect)
          :tests $ []
            %{} 'TestEntry (:name |tail-replaces-entire-map)
              :code $ quote $ assert=
                {} $ :a 3
                apply-changes
                  {} $ :a 1
                  []
                    Change :replace $ {} $ :a 2
                    Change :replace $ {} $ :a 3
            %{} 'TestEntry (:name |preserves-empty-and-replaced-map-fields)
              :code $ quote $ do
                assert=
                  {} $ :old $ [] 1
                  apply-changes
                    {} $ :old $ [] 1
                    []
                assert=
                  {} $ :new $ [] 2
                  apply-changes
                    {} $ :old $ [] 1
                    [] $ Change :replace $ {}
                      :new $ [] 2
            %{} 'TestEntry (:name |consecutive-mixed-replacements)
              :code $ quote $ let
                  run! $ fn ()
                    hint-fn $ Fn (-> Unit) (:open :reflect)
                    assert= |hello $ apply-changes
                      {} $ :a 1
                      []
                        Change :replace $ {} $ :b 2
                        Change :replace 42
                        Change :replace |hello
                    assert= 42 $ apply-changes
                      {} $ :a 1
                      [] (Change :replace |hello) (Change :replace 42)
                    assert= false $ apply-changes
                      {} $ :a 1
                      [] (Change :replace 42) (Change :replace false)
                    assert= 0 $ apply-changes
                      {} $ :a 1
                      [] (Change :replace false) (Change :replace 0)
                    assert= nil $ apply-changes
                      {} $ :a 1
                      [] (Change :replace 0) (Change :replace nil)
                    assert= true $ apply-changes
                      {} $ :a 1
                      [] (Change :replace nil) (Change :replace true)
                    , &unit
                run!
        'apply-many $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn apply-many (base texts)
            if (nil? base) base $ match (destruct-list texts)
              (:none) base
              (:some text rest) (recur text rest)
          :examples $ []
          :schema $ quote $ Fn Dynamic (List String) (-> Dynamic) (:open :reflect)
          :tests $ [] $ %{} 'TestEntry
            :name |replaces-and-preserves-scalars-across-empty-and-nonempty
            :code $ quote $ let
                run! $ fn ()
                  hint-fn $ Fn (-> Unit) (:open :reflect)
                  assert= true $ is-text? $ apply-many 1 ([] |hi)
                  assert= |hi $ apply-many 1 $ [] |hi
                  assert= |there $ apply-many 1 $ [] |hi |there
                  assert= |hi $ apply-many 0 $ [] |hi
                  assert= |hi $ apply-many false $ [] |hi
                  assert= true $ identical? 1 $ apply-many 1 ([])
                  assert= true $ identical? 0 $ apply-many 0 ([])
                  assert= true $ identical? false $ apply-many false ([])
                  assert= false $ identical? false $ apply-many 0 ([])
                  assert= false $ identical? 0 $ apply-many false ([])
                  assert= true $ identical? nil $ apply-many nil ([])
                  assert= true $ identical? nil $ apply-many nil ([] |hi)
                  assert= true $ identical? nil $ apply-many nil (maybe-texts false)
                  assert= true $ identical? nil $ apply-many nil (maybe-texts true)
                  assert= true $ identical? 1 $ apply-many 1 (maybe-texts false)
                  assert= true $ identical? 0 $ apply-many 0 (maybe-texts false)
                  assert= true $ identical? false $ apply-many false (maybe-texts false)
                  assert= false $ identical? nil $ apply-many 0 (maybe-texts false)
                  assert= false $ identical? nil $ apply-many false (maybe-texts false)
                  assert= |there $ apply-many 0 $ maybe-texts true
                  assert= |there $ apply-many false $ maybe-texts true
                  assert= true $ identical? 0 $ apply-many (indexed-value 2) (maybe-texts false)
                  assert= true $ identical? false $ apply-many (indexed-value 3) (maybe-texts false)
                  assert= true $ identical? nil $ apply-many (indexed-value 4) (maybe-texts false)
                  assert= true $ identical? nil $ apply-many (indexed-value 4) (maybe-texts true)
                  assert= |there $ apply-many (indexed-value 2) (maybe-texts true)
                  , &unit
              run!
        'check-repacked! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn check-repacked! ()
            let
                p $ Pair :pair true false
                q $ &enum:assoc p 1 |text
                r $ &enum:assoc q 1 |again
                anon $ &enum:assoc (AltEnum :pair true false) 1 |text
                value $ payload q 1
              assert= true $ same-definition? p q
              assert= true $ same-definition? q r
              assert= false $ same-definition? anon q
              assert= true $ bool? $ payload q 2
              assert= true $ bool? $ payload p 1
              if (string? value) (assert= |text value) (raise |expected-string)
              , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:open :reflect)
        'choose $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn choose (named?)
            if named? (Some 1) (AltSome :some 1)
          :examples $ []
          :schema $ quote $ Fn Bool (-> Dynamic) (:open :decode)
          :tests $ [] $ %{} 'TestEntry (:name |same-shape-different-definitions)
            :code $ quote $ do
              assert= true $ same-definition? (choose true) None
              assert= false $ same-definition? (choose false) None
        'collect-score-ops $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn collect-score-ops (rows ops)
            match (destruct-list rows)
              (:none) ops
              (:some head tail)
                let
                    score $ &+ head 1
                  if (&> score 0)
                    recur tail $ concat ops $ [] (make-score score)
                    recur tail ops
          :examples $ []
          :schema $ quote $ Fn (List Number) (List Change)
            -> $ List Change
          :tests $ [] $ %{} 'TestEntry
            :name |preserves-change-payloads-through-conditional-append
            :code $ quote $ let
                start $ {} $ :score 5
                ops $ collect-score-ops ([] -1 1 2)
                  [] $ Change :replace start
              assert= 3 $ .len ops
              match (destruct-list ops)
                (:some head tail)
                  do
                    match head
                      (:replace value) (assert= start value)
                      _ $ assert |expected-replacement false
                    match (&list:nth tail 1)
                      (:assoc key value)
                        do (assert= :score key) (assert= 3 value)
                      _ $ assert |expected-association false
                (:none) (assert |expected-operations false)
        'concat-single-boxed-nil? $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn concat-single-boxed-nil? ()
            let
                xs $ concat $ [] (indexed-value 4) (indexed-value 3)
                ys $ concat $ [] (indexed-value 4) |text
              []
                nil? $ &list:nth xs 0
                nil? $ &list:nth xs 1
                nil? $ &list:nth ys 0
          :examples $ []
          :schema $ quote $ Fn
            -> $ List Bool
            :open :reflect
          :tests $ [] $ %{} 'TestEntry (:name |preserves-boxed-slot-storage)
            :code $ quote $ assert= ([] true false true) (concat-single-boxed-nil?)
        'destruct-boxed-head-nil? $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn destruct-boxed-head-nil? (xs idx)
            &= nil $ match (destruct-list xs)
              (:none) nil
              (:some _ _)
                &list:nth ([] nil |text) idx
          :examples $ []
          :schema $ quote $ Fn (List Number) Number (-> Bool) (:open :reflect)
          :tests $ [] $ %{} 'TestEntry (:name |boxes-fast-path-none-arm)
            :code $ quote $ assert= ([] true true false)
              []
                destruct-boxed-head-nil? ([]) 0
                destruct-boxed-head-nil? ([] 1) 0
                destruct-boxed-head-nil? ([] 1) 1
        'finish-operation $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn finish-operation (op)
            match op
              (:replace v) v
              (:assoc k v)
                recur $ Change :replace v
          :examples $ []
          :schema $ quote $ Fn Change (-> Dynamic)
          :tests $ []
            %{} 'TestEntry (:name |returns-map-on-terminal-branch)
              :code $ quote $ assert=
                {} $ :x 2
                finish-operation $ Change :replace $ {} (:x 2)
            %{} 'TestEntry (:name |returns-value-after-recur)
              :code $ quote $ assert= |done
                finish-operation $ Change :assoc :x |done
            %{} 'TestEntry (:name |indexed-constructor-keeps-payload)
              :code $ quote $ assert=
                {} $ :a 2
                finish-operation $ &list:nth
                  [] (Change :assoc :k false)
                    Change :replace $ {} $ :a 2
                  , 1
            %{} 'TestEntry (:name |destruct-preserves-common-constructor)
              :code $ quote $ let
                  ops $ []
                    Change :replace $ {} $ :a 1
                    Change :replace $ {} $ :b 2
                assert=
                  {} $ :a 1
                  match (destruct-list ops)
                    (:none) ({})
                    (:some h _) (finish-operation h)
            %{} 'TestEntry (:name |destruct-mixed-variants-dispatches-second)
              :code $ quote $ let
                  ops $ [] (Change :replace 1) (Change :assoc :key 2)
                match (destruct-list ops)
                  (:none) (assert= 1 0)
                  (:some _ remaining)
                    match (destruct-list remaining)
                      (:none) (assert= 1 0)
                      (:some second _)
                        assert= :assoc $ match second
                          (:replace _) :replace
                          (:assoc _ _) :assoc
        'forward-list-item $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn forward-list-item (items) (&list:nth items 0)
          :examples $ []
          :schema $ quote $ Fn (List Dynamic) (-> Dynamic) (:open :reflect)
        'forward-recur $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn forward-recur (v go?)
            if go? (recur v false) v
          :examples $ []
          :schema $ quote $ Fn Dynamic Bool (-> Dynamic) (:open :decode)
        'hop $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn hop (x n) (walk x n)
          :examples $ []
          :schema $ quote $ Fn T Number (-> Number) (:generics T)
        'hop-descend $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn hop-descend (xs)
            match (destruct-list xs)
              (:none) 0
              (:some head _) (walk-descend head)
          :examples $ []
          :schema $ quote $ Fn (List T) (-> Number) (:generics T)
        'hop-open $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn hop-open (x n)
            walk-open
              if (&= n 1) (indexed-value 4) x
              , n
          :examples $ []
          :schema $ quote $ Fn Dynamic Number (-> Number) (:open :reflect)
        'indexed-value $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn indexed-value (idx)
            let
                xs $ [] :name |Lily 0 false nil &unit ([] 1)
                  {} $ :a 1
              &list:nth xs idx
          :examples $ []
          :schema $ quote $ Fn Number (-> Dynamic) (:open :reflect)
          :tests $ []
            %{} 'TestEntry (:name |caller-adds-payload)
              :code $ quote $ assert= 1
                advance-number $ indexed-value 2
            %{} 'TestEntry (:name |caller-rejects-false)
              :code $ quote $ assert= -1
                advance-number $ indexed-value 3
            %{} 'TestEntry (:name |list-roundtrip)
              :code $ quote $ assert= 1
                advance-number $ forward-list-item $ [] (indexed-value 2)
            %{} 'TestEntry (:name |recursive-roundtrip)
              :code $ quote $ assert= 1
                advance-number $ forward-recur (indexed-value 2) true
            %{} 'TestEntry (:name |recursive-value-can-change-kind)
              :code $ quote $ assert= -1
                advance-number $ rebind-false (indexed-value 2) true
            %{} 'TestEntry (:name |recursive-list-replaces-boxed-field)
              :code $ quote $ assert= 43
                advance-number $ replace-list-item
                  [] $ indexed-value 2
                  , true
            %{} 'TestEntry (:name |widening-preserves-returned-number)
              :code $ quote $ assert= 1
                advance-number $ assert-type (indexed-value 2) Dynamic
            %{} 'TestEntry (:name |option-roundtrip)
              :code $ quote $ assert= 1
                advance-number $ .unwrap $ Some (indexed-value 2)
            %{} 'TestEntry (:name |map-roundtrip)
              :code $ quote $ assert= 1
                advance-number $ .unwrap $ get
                  {} $ :v $ indexed-value 2
                  , :v
            %{} 'TestEntry (:name |match-joins-boxed-and-raw)
              :code $ quote $ assert= 1
                advance-number $ match
                  Some $ indexed-value 2
                  (:some x) x
                  (:none) -2
            %{} 'TestEntry (:name |heterogeneous-map-roundtrip)
              :code $ quote $ let
                  m $ {}
                    :v $ indexed-value 2
                    :n 7
                assert= ([] 1 8)
                  []
                    advance-number $ .unwrap $ get m :v
                    advance-number $ .unwrap $ get m :n
            %{} 'TestEntry (:name |compare-returned-scalar-by-kind)
              :code $ quote $ assert= ([] true false false true)
                []
                  &= 0 $ indexed-value 2
                  &= false $ indexed-value 2
                  &= (indexed-value 3) 0
                  &= (indexed-value 3) false
            %{} 'TestEntry (:name |identical-reads-open-scalar-by-kind)
              :code $ quote $ let
                  run! $ fn ()
                    hint-fn $ Fn (-> Unit) (:open :reflect)
                    assert= true $ identical? (indexed-value 4) nil
                    assert= true $ identical? false $ indexed-value 3
                    assert= true $ identical? (indexed-value 2) -0
                    assert= false $ identical? (indexed-value 3) 0
                    assert= false $ identical? nil $ indexed-value 2
                    , &unit
                run!
            %{} 'TestEntry (:name |open-map-update-preserves-values)
              :code $ quote $ let
                  run! $ fn ()
                    hint-fn $ Fn (-> Unit) (:open :reflect)
                    let
                        old $ {} (nil nil) (:x 1)
                        added $ &map:assoc old nil false
                        zero $ &map:assoc added :x 0
                        removed $ &map:dissoc zero :x
                      assert= true $ identical? false $ .unwrap (get removed nil)
                      assert= true $ identical? 0 $ .unwrap (get zero :x)
                      assert= false $ identical? false $ .unwrap (get zero :x)
                      assert= true $ &map:includes? old nil
                      assert= true $ &map:includes? added false
                      assert= false $ &map:includes? added 0
                      assert= true $ &map:includes? (assert-type old Dynamic) nil
                      assert= true $ includes? (assert-type added Dynamic) false
                      assert= false $ includes? (assert-type added Dynamic) 0
                      assert= false $ &map:includes? (assert-type added Dynamic) nil
                      assert= false $ includes?
                        assert-type
                          {} (:a 1) (:b 2)
                          , Dynamic
                        , false
                      assert= true $ &map:includes?
                        {} (:a 0) (:b 2)
                        indexed-value 2
                      assert= false $ &map:includes?
                        {} (:a 0) (:b 2)
                        indexed-value 3
                    , &unit
                run!
            %{} 'TestEntry (:name |merge-open-map-values-in-both-orders)
              :code $ quote $ let
                  run! $ fn ()
                    hint-fn $ Fn (-> Unit) (:open :reflect)
                    let
                        old $ {} (nil nil) (:x 1)
                        other $ {} $ :x 0
                        right $ &merge old other
                        left $ &merge other old
                        many $ merge other old $ {} (:tail 3)
                      assert= true $ identical? 0 $ .unwrap (get right :x)
                      assert= true $ identical? nil $ .unwrap (get right nil)
                      assert= true $ identical? 1 $ .unwrap (get left :x)
                      assert= true $ identical? nil $ .unwrap (get left nil)
                      assert= true $ identical? 3 $ .unwrap (get many :tail)
                      assert= true $ identical? nil $ .unwrap (get many nil)
                    , &unit
                run!
        'is-text? $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn is-text? (v) (string? v)
          :examples $ []
          :schema $ quote $ Fn Dynamic (-> Bool) (:open :reflect)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            assert= ([] 1 2)
              parameters $ AltEnum :pair 1 2
            , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io) (:open :reflect)
          :tests $ [] $ %{} 'TestEntry (:name |common-map-rows-preserve-key-kinds)
            :code $ quote $ let
                run! $ fn ()
                  hint-fn $ Fn (-> Unit) (:open :reflect)
                  let
                      rows $ &list:nth
                        &map:diff-triple
                          {} (nil 1) (:x 1)
                          {} (nil 2) (:x 1)
                        , 2
                      a $
                        fn (x)
                          hint-fn $ Fn Dynamic (-> Tag) (:open :reflect)
                          &type-of x
                        &list:nth (&list:nth rows 0) 0
                      b $
                        fn (x)
                          hint-fn $ Fn Dynamic (-> Tag) (:open :reflect)
                          &type-of x
                        &list:nth (&list:nth rows 1) 0
                    assert= (#{} :nil :tag) (#{} a b)
                  , &unit
              run!
        'make-score $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-score (n) (Change :assoc :score n)
          :examples $ []
          :schema $ quote $ Fn Number (-> Change)
        'maybe-map $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn maybe-map (v)
            if (map? v) (Some v) None
          :examples $ []
          :schema $ quote $ Fn T
            -> $ Option $ Map Dynamic Dynamic
            :generics T
            :open :reflect
          :tests $ []
            %{} 'TestEntry (:name |generic-payload-retains-map-key)
              :code $ quote $ match
                maybe-map $ {} (:id 1) (:n 2)
                (:some m)
                  assert=
                    {} $ :n 2
                    &map:dissoc m :id
                (:none) (assert |expected-map false)
            %{} 'TestEntry (:name |distinct-call-sites-retain-their-own-payloads)
              :code $ quote $ do
                match
                  maybe-map $ {} (1 |one) (2 |two)
                  (:some m)
                    assert=
                      {} $ 2 |two
                      &map:dissoc m 1
                  (:none) (assert |expected-map false)
                match (maybe-map false)
                  (:some _) (assert |expected-none false)
                  (:none) (assert |absent true)
        'maybe-texts $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn maybe-texts (nonempty?)
            if nonempty? ([] |hi |there) ([])
          :examples $ []
          :schema $ quote $ Fn Bool
            -> $ List String
        'missing-at? $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn missing-at? (idx)
            nil? $ indexed-value idx
          :examples $ []
          :schema $ quote $ Fn Number (-> Bool) (:open :reflect)
          :tests $ [] $ %{} 'TestEntry (:name |missing-is-distinct-from-zero-false-and-unit)
            :code $ quote $ assert= ([] false false true false)
              [] (missing-at? 2) (missing-at? 3) (missing-at? 4) (missing-at? 5)
        'mutual-boxed-a $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn mutual-boxed-a (x n)
            if (<= n 0)
              if (number? x) (advance-number x) 0
              mutual-boxed-b x $ dec n
          :examples $ []
          :schema $ quote $ Fn Dynamic Number (-> Number) (:open :reflect)
          :tests $ [] $ %{} 'TestEntry (:name |mutual-boxed-dynamic)
            :code $ quote $ assert= ([] 11 0)
              []
                mutual-boxed-a (assert-type 10 Dynamic) 3
                mutual-boxed-a (assert-type :ok Dynamic) 3
        'mutual-boxed-b $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn mutual-boxed-b (x n)
            if (<= n 0)
              if (number? x) (advance-number x) 0
              mutual-boxed-a x $ dec n
          :examples $ []
          :schema $ quote $ Fn Dynamic Number (-> Number) (:open :reflect)
        'number-changes $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn number-changes (old updated)
            if (&= old updated) ([])
              [] $ Change :replace updated
          :examples $ []
          :schema $ quote $ Fn Number Number
            -> $ List Change
          :tests $ []
            %{} 'TestEntry (:name |applies-computed-replacement-or-empty-list)
              :code $ quote $ do
                assert= 2 $ apply-changes 1 $ number-changes 1 2
                assert= 1 $ apply-changes 1 $ number-changes 1 1
            %{} 'TestEntry (:name |concatenated-replacements)
              :code $ quote $ let
                  earlier $ number-changes 1 2
                  later $ number-changes 2 3
                  mixed $ &list:concat earlier $ [] (Change :assoc :key 4)
                assert= 3 $ apply-changes 1 $ &list:concat earlier later
                assert= 2 $ apply-changes 1 $ &list:concat earlier ([])
                assert= :assoc $ match (&list:nth mixed 1)
                  (:assoc _ _) :assoc
                  (:replace _) :replace
            %{} 'TestEntry (:name |reads-each-variant)
              :code $ quote $ let
                  read-change $ fn (replace?)
                    hint-fn $ Fn Bool $ -> Number
                    let
                        changes $ if replace?
                          [] $ Change :replace 5
                          [] $ Change :assoc :score 7
                      match (&list:nth changes 0)
                        (:replace value) (&+ value 1)
                        (:assoc key value)
                          if (&= key :score) (&+ value 2) 0
                assert= 6 $ read-change true
                assert= 9 $ read-change false
            %{} 'TestEntry (:name |matches-aggregate-payloads-by-variant)
              :code $ quote $ let
                  read-change $ fn (replace?)
                    hint-fn $ Fn Bool $ -> Bool
                    let
                        changes $ if replace?
                          [] $ Change :replace $ {} (:score 5)
                          [] $ Change :assoc :score $ [] 7
                      match (&list:nth changes 0)
                        (:replace value)
                          &=
                            {} $ :score 5
                            , value
                        (:assoc key value)
                          and (&= key :score)
                            &= ([] 7) value
                assert= true $ read-change true
                assert= true $ read-change false
            %{} 'TestEntry (:name |checked-arithmetic-on-lookup)
              :code $ quote $ let
                  values $ [] (Change :replace 8) (Change :assoc :item 2)
                  op $ .unwrap $ .get values 1
                match op
                  (:assoc _ value)
                    do
                      assert= 10 $ &+ 8 value
                      assert= 6 $ &- 8 value
                      assert= 16 $ &* value 8
                      assert= 4 $ &/ 8 value
                  (:replace _) (assert |expected-assoc false)
            %{} 'TestEntry (:name |matches-transformed-operation)
              :code $ quote $ let
                  transform $ fn (op)
                    hint-fn $ Fn Change $ -> Change
                    match op
                      (:replace _)
                        Change :assoc :score $ [] 7
                      (:assoc _ _)
                        Change :replace $ {} $ :score 5
                  read-change $ fn (replace?)
                    hint-fn $ Fn Bool $ -> Bool
                    let
                        op $ transform $ if replace? (Change :assoc :key 1) (Change :replace 1)
                      match op
                        (:replace value)
                          &=
                            {} $ :score 5
                            , value
                        (:assoc key value)
                          and (&= key :score)
                            &= ([] 7) value
                assert= true $ read-change true
                assert= true $ read-change false
            %{} 'TestEntry (:name |collects-nominal-results)
              :code $ quote $ let
                  collect $ fn (acc n)
                    hint-fn $ Fn (List Change) Number $ -> Number
                    if (&= n 0) (.len acc)
                      recur
                        &list:concat acc $ number-changes n 0
                        &- n 1
                assert= 4 $ collect
                  [] $ Change :assoc :score 5
                  , 3
            %{} 'TestEntry (:name |disjoint-common-rows)
              :code $ quote $ let
                  old $ {} $ :left ([] 1)
                  new $ {} $ :right ([] 2)
                  collect $ fn (rows ops)
                    hint-fn $ Fn
                      List $ Tuple Tag (List Number) (List Number)
                      List Change
                      -> $ List Change
                    match (destruct-list rows)
                      (:none) ops
                      (:some _ tail)
                        recur tail $ [] $ Change :replace false
                  rows $ &list:nth (&map:diff-triple old new) 2
                assert= 1 $ .len $ &list:nth (&map:diff-triple new new) 2
                match
                  destruct-list $ collect rows $ [] (Change :replace new)
                  (:some op _)
                    match op
                      (:replace value) (assert= new value)
                      _ $ assert |unexpected-operation false
                  (:none) (assert |missing-replacement false)
        'open-boxed-containers-parity $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn open-boxed-containers-parity (x)
            let
                xs $ [] 1 x :tag
                cat $ &list:concat ([] 1 2) ([] x)
                m $ &{} :k 42 nil x
                m2 $ &map:assoc m :extra $ AltEnum :v x
                s1 $ #{} :a :b
                s2 $ &include
                  #{} $ AltEnum :v 1
                  AltEnum :v x
                id-ok $ identical? (&list:nth xs 0)
                  &list:nth ([] 1 2) 0
                k-ok $ match (&map:get m :k)
                  (:some v) (&= v 42)
                  (:none) false
                nil-ok $ match (&map:get m nil)
                  (:some v) (&= v x)
                  (:none) false
                extra-ok $ match (&map:get m2 :extra)
                  (:some ev)
                    &= ev $ AltEnum :v x
                  (:none) false
              and id-ok k-ok nil-ok extra-ok
                &= (&list:nth cat 2) x
                .includes? s1 :a
                .includes? s2 $ AltEnum :v x
          :examples $ []
          :schema $ quote $ Fn Dynamic (-> Bool) (:open :reflect)
          :tests $ [] $ %{} 'TestEntry (:name |boxed-cross-tier)
            :code $ quote $ assert= ([] true true)
              [] (open-boxed-containers-parity 7) (open-boxed-containers-parity :k)
        'parameters $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn parameters (value) (&enum:params value)
          :examples $ []
          :schema $ quote $ Fn Dynamic
            -> $ List Dynamic
            :open :decode
          :tests $ []
            %{} 'TestEntry (:name |closed-payload-crosses-call)
              :code $ quote $ do
                assert= ([] 0 2)
                  parameters $ AltEnum :numbers 0 2
                assert= ([] false true)
                  parameters $ AltEnum :flags false true
            %{} 'TestEntry (:name |fold-preserves-number-fields)
              :code $ quote $ do
                foldl ([] true false) (AltEnum :initial 0)
                  fn (acc first?)
                    assert=
                      if first? ([] 0) ([] 1)
                      &enum:params acc
                    AltEnum :next 1
                , &unit
            %{} 'TestEntry (:name |immediate-call-layout)
              :code $ quote $ do
                assert= ([] 3)
                  (fn (e) (&enum:params e))
                    AltEnum :arg 3
                assert= false $
                  fn (e step?)
                    if step?
                      recur (AltEnum :next 1) false
                      &= ([] 0) (&enum:params e)
                  AltEnum :start 0
                  , true
            %{} 'TestEntry (:name |projects-compact-booleans)
              :code $ quote $ assert= ([] true false)
                parameters $ Pair :pair true false
            %{} 'TestEntry (:name |open-nominal-slot-keeps-scalar-values)
              :code $ quote $ do
                assert= 13 $ +
                  &list:nth
                    parameters $ Change :replace 12
                    , 0
                  , 1
                assert= :name $ &list:nth
                  parameters $ Change :replace :name
                  , 0
                assert= false $ &list:nth
                  parameters $ Change :replace false
                  , 0
                assert= 19137 $ +
                  &list:nth
                    parameters $ AltEnum :raw 19136
                    , 0
                  , 1
                assert= |ok $ &list:nth
                  parameters $ Change :replace |ok
                  , 0
        'payload $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn payload (v i) (&enum:nth v i)
          :examples $ []
          :schema $ quote $ Fn Dynamic Number (-> Dynamic) (:open :decode)
          :tests $ [] $ %{} 'TestEntry (:name |anonymous-parameters)
            :code $ quote $ do
              assert= ([])
                &enum:params $ AltEnum :none
              assert= ([] 0 2)
                &enum:params $ AltEnum :args 0 2
              assert= ([] false true)
                &enum:params $ AltEnum :choices false true
              assert= ([] |first |next)
                &enum:params $ AltEnum :words |first |next
        'probe-nested-paths $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn probe-nested-paths ()
            let
                tree $ {}
                  :meta $ {} (:nil nil) (:false false) (:zero 0) (:empty |)
                  :items $ [] (AltEnum :leaf 10)
                    {} (:flag true) (:count 2)
                  :pair $ Change :assoc :age 11
                open-empty $ []
              assert= (Some false)
                &get-in tree $ [] :meta :false
              assert= (Some 0)
                &get-in tree $ [] :meta :zero
              assert= None $ &get-in tree $ [] :meta :nil
              assert= None $ &get-in tree $ [] :meta :missing
              assert= (Some 10)
                &get-in tree $ [] :items 0 1
              assert= (Some 11)
                &get-in tree $ [] :pair 2
              assert= (Some tree) (&get-in tree open-empty)
              assert= None $ &get-in nil open-empty
              assert= false $ .ok? $ get-in tree ([] :meta :nil)
              assert= true $ .ok? $ get-in tree ([] :meta :false)
              assert= true $ .ok? $ get-in tree ([] :meta :zero)
              assert= (Result :ok 2)
                get-in tree $ [] :items 1 :count
              assert= 0 $ .unwrap-or
                get-in tree $ [] :meta :zero 0
                , 0
              assert=
                Result :err $ PathError :missing
                get-in tree $ [] :missing :deep
              assert= true $ contains-in? tree $ [] :meta :nil
              assert= true $ contains-in? tree $ [] :meta :false
              assert= true $ contains-in? tree $ [] :meta :zero
              assert= false $ contains-in? tree $ [] :meta :missing
              assert= true $ contains-in? tree $ [] :items 0 1
              assert= false $ contains-in? tree $ [] :items 9
              assert= true $ contains-in? tree $ [] :pair 2
              assert= false $ contains-in? tree $ [] :pair 3
              assert= true $ contains-in? tree open-empty
              assert=
                {} $ :a 1
                dissoc-in
                  {} $ :a 1
                  [] :missing :nested
              assert=
                {} $ :a $ [] 1 3
                dissoc-in
                  {} $ :a $ [] 1 2 3
                  [] :a 1
              assert=
                {} $ :a $ {} (:b 3)
                update-in
                  {} $ :a $ {} (:b 1)
                  [] :a :b
                  fn (current)
                    &+ (.unwrap current) 2
              assert=
                {} $ :profile $ {} (:visits 1)
                update-in ({}) ([] :profile :visits)
                  fn (current)
                    if (.none? current) 1 0
              , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:open :reflect)
          :tests $ [] $ %{} 'TestEntry (:name |portable-nested-path-ops)
            :code $ quote $ probe-nested-paths
        'rebind-false $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn rebind-false (v go?)
            if go? (recur false false) v
          :examples $ []
          :schema $ quote $ Fn Dynamic Bool (-> Dynamic) (:open :decode)
        'rebound-head-kind $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn rebound-head-kind (e step?)
            if step? (recur false false)
              if (enum? e)
                &type-of $ &enum:nth e 0
                , :other
          :examples $ []
          :schema $ quote $ Fn Dynamic Bool (-> Tag) (:open :decode)
          :tests $ [] $ %{} 'TestEntry (:name |named-loop-keeps-rebound-type)
            :code $ quote $ assert= ([] :tag :other)
              []
                rebound-head-kind (Pair :pair true false) false
                rebound-head-kind (Pair :pair true false) true
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'replace-list-item $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn replace-list-item (items go?)
            if go?
              recur ([] 42) false
              &list:nth items 0
          :examples $ []
          :schema $ quote $ Fn (List Dynamic) Bool (-> Dynamic) (:open :reflect)
        'rest-head-kind $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn rest-head-kind (e & xs)
            &type-of $ &enum:nth e 0
          :examples $ []
          :schema $ quote $ Fn Pair (& Number) (-> Tag) (:open :reflect)
          :tests $ [] $ %{} 'TestEntry (:name |nominal-with-rest)
            :code $ quote $ assert= :tag
              rest-head-kind (Pair :pair true false) 1 2
        'returns-tag-after-swap? $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn returns-tag-after-swap? ()
            swap-head (Pair :pair true true) true
          :examples $ []
          :schema $ quote $ Fn (-> Bool)
        'same-definition? $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn same-definition? (a b)
            = (enum-definition a) (enum-definition b)
          :examples $ []
          :schema $ quote $ Fn Dynamic Dynamic (-> Bool) (:open :decode)
          :tests $ []
            %{} 'TestEntry (:name |distinct-origins)
              :code $ quote $ assert= false
                same-definition? (Some 1) (AltSome :some 1)
            %{} 'TestEntry (:name |builtin-producers)
              :code $ quote $ do
                assert= true $ same-definition?
                  .get
                    {} $ :x 1
                    , :x
                  , None
                assert= true $ same-definition?
                  .get
                    {} $ :x 1
                    , :missing
                  , None
                assert= true $ same-definition?
                  destruct-map $ {} $ :x 1
                  MapDestruct :none
                assert= true $ same-definition?
                  destruct-set $ #{} 1
                  SetDestruct :none
                assert= false $ same-definition?
                  destruct-map $ {}
                  destruct-set $ #{}
            %{} 'TestEntry (:name |parsed-json)
              :code $ quote $ match (json:parse |false)
                (:ok x)
                  do
                    assert= true $ same-definition? x $ JsonValue :null
                    assert= |false $ .to-json x
                (:err e) (raise e)
        'same-head? $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn same-head? (a b)
            if (enum? a)
              if (enum? b)
                &= (&enum:nth a 0) (&enum:nth b 0)
                , false
              , false
          :examples $ []
          :schema $ quote $ Fn Dynamic Dynamic (-> Bool) (:open :decode)
          :tests $ [] $ %{} 'TestEntry (:name |nominal-arguments)
            :code $ quote $ do
              assert= true $ same-head? (Pair :pair true false) (Pair :pair false true)
              assert= false $ same-head? (Pair :pair true true) (Some 1)
              assert= false $ same-head? (Some 1) None
        'scalar-change? $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn scalar-change? (x)
            let
                kind $ &type-of x
              or (= kind :number) (= kind :bool)
          :examples $ []
          :schema $ quote $ Fn T (-> Bool) (:generics T) (:open :reflect)
          :tests $ [] $ %{} 'TestEntry
            :name |retains-live-operation-through-type-of-predicate
            :code $ quote $ do
              assert= 2 $ apply-changes 2 $ if (scalar-change? true)
                [] $ Change :replace 2
                [] $ Change :replace |text
              assert= |text $ apply-changes |text $ if (scalar-change? |other)
                [] $ Change :replace 2
                [] $ Change :replace |text
        'swap-head $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn swap-head (e advance?)
            if advance? (recur false false)
              if (enum? e)
                tag? $ &enum:nth e 0
                , false
          :examples $ []
          :schema $ quote $ Fn Dynamic Bool (-> Bool) (:open :decode)
          :tests $ []
            %{} 'TestEntry (:name |nominal-to-boolean-head)
              :code $ quote $ assert= false (returns-tag-after-swap?)
            %{} 'TestEntry (:name |reflects-rebound-head-inside-loop)
              :code $ quote $ assert= :other
                rebound-head-kind (Pair :pair true false) true
        'switch-list $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn switch-list (ops again?)
            if again?
              recur
                [] $ Change :assoc :k 2
                , false
              match (destruct-list ops)
                (:none) :empty
                (:some op _)
                  match op
                    (:replace _) :replace
                    (:assoc _ _) :assoc
          :examples $ []
          :schema $ quote $ Fn (List Change) Bool (-> Tag)
          :tests $ [] $ %{} 'TestEntry (:name |rebound-list-dispatch)
            :code $ quote $ do
              assert= :replace $ switch-list
                [] $ Change :replace 1
                , false
              assert= :assoc $ switch-list
                [] $ Change :replace 1
                , true
        'walk $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn walk (x n)
            if (nil? x) 10 $ if (&<= n 0) 20 $ hop x (&- n 1)
          :examples $ []
          :schema $ quote $ Fn T Number (-> Number) (:generics T) (:open :reflect)
          :tests $ [] $ %{} 'TestEntry (:name |preserves-scalar-and-boxed-distinction)
            :code $ quote $ let
                run! $ fn ()
                  hint-fn $ Fn (-> Unit) (:open :reflect)
                  assert= ([] 20 20 10)
                    [] (walk 0 2) (walk false 2) (walk nil 2)
                  assert= ([] 20 20 10)
                    []
                      walk (indexed-value 2) 2
                      walk (indexed-value 3) 2
                      walk (indexed-value 4) 2
                  , &unit
              run!
        'walk-descend $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn walk-descend (x)
            if (nil? x) 10 $ if (list? x) (hop-descend x) 20
          :examples $ []
          :schema $ quote $ Fn T (-> Number) (:generics T) (:open :reflect)
          :tests $ [] $ %{} 'TestEntry (:name |descends-closed-and-open-instances)
            :code $ quote $ let
                run! $ fn ()
                  hint-fn $ Fn (-> Unit) (:open :reflect)
                  assert= ([] 20 20 10)
                    []
                      walk-descend $ [] $ [] 0
                      walk-descend $ [] $ [] false
                      walk-descend $ [] $ [] nil
                  assert= ([] 20 20 10)
                    []
                      walk-descend $ [] $ indexed-value 2
                      walk-descend $ [] $ indexed-value 3
                      walk-descend $ [] $ indexed-value 4
                  , &unit
              run!
        'walk-open $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn walk-open (x n)
            if (nil? x) 10 $ if (&<= n 0) 20 $ hop-open x (&- n 1)
          :examples $ []
          :schema $ quote $ Fn T Number (-> Number) (:generics T) (:open :reflect)
          :tests $ [] $ %{} 'TestEntry (:name |switches-open-value-across-mutual-recursion)
            :code $ quote $ assert= ([] 20 10 20 10)
              []
                walk-open (indexed-value 2) 0
                walk-open (indexed-value 2) 2
                walk-open (indexed-value 3) 0
                walk-open (indexed-value 4) 0
        'walk-raw-map $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn walk-raw-map (n m)
            if (<= n 0)
              if (&map:contains? m :a) 7 0
              walk-raw-map (- n 1) m
          :examples $ []
          :schema $ quote $ Fn Number (Map Tag Number) (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |recursive-raw-scalar-map)
            :code $ quote $ assert= 7
              walk-raw-map 2 $ {} (:a 7) (:b 9)
        'zero-after-step? $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn zero-after-step? (e advance?)
            if advance?
              recur (AltEnum :next 1) false
              &= ([] 0) (&enum:params e)
          :examples $ []
          :schema $ quote $ Fn Dynamic Bool (-> Bool) (:open :decode)
          :tests $ [] $ %{} 'TestEntry (:name |same-loop-payload)
            :code $ quote $ assert= ([] true false)
              []
                zero-after-step? (AltEnum :start 0) false
                zero-after-step? (AltEnum :start 0) true
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main (:require)

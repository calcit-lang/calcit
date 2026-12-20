
{}
  :about "|Machine-generated snapshot. Do not edit directly — changes will be overwritten. Use `calcit query` to inspect and `calcit edit`/`calcit tree` to modify. Run `calcit docs agents --contract` before mutations; use `--full` for first orientation or changed contract digest. Manual edits must follow format and schema conventions, then run `calcit edit format`."
  :package |test-wasm
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'test-wasm.main/main!) (:mode :native) (:reload-fn 'test-wasm.main/reload!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'test-wasm.helper $ %{} 'FileEntry
      :defs $ {} $ 'add-and-double
        %{} 'CodeEntry (:doc "|Helper: add two numbers and double")
          :code $ quote $ defn add-and-double (a b)
            &* (&+ a b) 2
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns test-wasm.helper
    'test-wasm.layout $ %{} 'FileEntry
      :defs $ {} $ 'Point
        %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Point (:z Number)
          :examples $ []
          :schema $ quote StructDef
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns test-wasm.layout
    'test-wasm.main $ %{} 'FileEntry
      :defs $ {}
        '*wasm-atom-counter $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *wasm-atom-counter 20
          :examples $ []
          :schema $ quote $ Ref Number
        '*wasm-coherent-point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *wasm-coherent-point (MeasuredPoint :value 19)
          :examples $ []
          :schema $ quote $ Ref MeasuredPoint
        '*wasm-ref-box $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *wasm-ref-box (RefBox :label |init :count 0)
          :examples $ []
          :schema $ quote $ Ref RefBox
        '*wasm-ref-counter $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *wasm-ref-counter 10
          :examples $ []
          :schema $ quote $ Ref Number
        '*wasm-ref-list $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *wasm-ref-list ([])
          :examples $ []
          :schema $ quote $ Ref (List String)
        '*wasm-ref-map $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *wasm-ref-map ({})
          :examples $ []
          :schema $ quote $ Ref (Map String String)
        '*wasm-ref-msg $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *wasm-ref-msg (RefMsg :empty)
          :examples $ []
          :schema $ quote $ Ref RefMsg
        '*wasm-ref-str $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *wasm-ref-str |seed
          :examples $ []
          :schema $ quote $ Ref String
        'CodecUnion $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defunion CodecUnion Number String (List Number)
          :examples $ []
          :schema $ quote UnionDef
        'CoherentStage $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum CoherentStage (:s0 Number) (:s1 Number) (:s2 Number) (:s3 Number) (:s4 Number) (:s5 Number) (:s6 Number) (:s7 Number) (:s8 Number) (:s9 Number) (:impls StageScore)
          :examples $ []
          :schema $ quote EnumDef
        'CoherentStage-StageScore $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl CoherentStage StageScore (.stage-score coherent-stage:score)
          :examples $ []
          :schema $ quote Impl
        'CompactPacket $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum CompactPacket (:Empty)
            :Pair Bool Int32 (Option String) UInt8
          :examples $ []
          :schema $ quote EnumDef
        'MeasuredHolder $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct MeasuredHolder (:point MeasuredPoint)
          :examples $ []
          :schema $ quote StructDef
        'MeasuredPoint $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct MeasuredPoint (:value Number) (:impls PointScore)
          :examples $ []
          :schema $ quote StructDef
        'NicheLink $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct NicheLink (:label String)
            :next $ Option test-wasm.main/NicheLink
          :examples $ []
          :schema $ quote StructDef
        'NominalPayload $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct NominalPayload (:label String) (:point Point)
          :examples $ []
          :schema $ quote StructDef
        'PairA $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum PairA (:a Number Number)
          :examples $ []
          :schema $ quote EnumDef
        'Point $ %{} 'CodeEntry (:doc "|Struct definition for WASM test")
          :code $ quote $ defstruct Point (:x Number) (:y Number)
          :examples $ []
          :schema $ quote StructDef
        'PointScore $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait PointScore
            .score $ Fn test-wasm.main/MeasuredPoint $ -> Number
          :examples $ []
          :schema $ quote Trait
        'PointScoreImpl $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl MeasuredPoint PointScore (.score point:score)
          :examples $ []
          :schema $ quote Impl
        'RefBox $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct RefBox (:label String) (:count Number)
          :examples $ []
          :schema $ quote StructDef
        'RefMsg $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum RefMsg (:empty) (:text String) (:tagged Number String)
          :examples $ []
          :schema $ quote EnumDef
        'StageScore $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait StageScore
            .stage-score $ Fn Self $ -> Number
          :examples $ []
          :schema $ quote Trait
        'TestEnum $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum TestEnum (:pair Number Number) (:ok Number) (:err Number) (:a Number Number) (:sub Number Number) (:add Number Number) (:unknown Number) (:Pair Number Number)
          :examples $ []
          :schema $ quote EnumDef
        'add-two $ %{} 'CodeEntry (:doc "|Simple addition")
          :code $ quote $ defwasm-export add-two (a b) (&+ a b)
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'bump-atom-counter $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export bump-atom-counter (n)
            reset! *wasm-atom-counter $ &+ @*wasm-atom-counter n
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'bump-ref-counter $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export bump-ref-counter (n)
            reset! *wasm-ref-counter $ &+ @*wasm-ref-counter n
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |accumulates-namespaced-ref)
            :code $ quote $ let
                before $ deref *wasm-ref-counter
              assert= (&+ before 2) (bump-ref-counter 2)
              assert= (&+ before 2) (deref *wasm-ref-counter)
              assert= (&+ before 5) (bump-ref-counter 3)
            :tags $ #{} :unit :wasm
        'coherent-stage:score $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn coherent-stage:score (stage)
            match stage
              (:s0 v) v
              (:s1 v) (+ v 10)
              (:s2 v) (+ v 20)
              (:s3 v) (+ v 30)
              (:s4 v) (+ v 40)
              (:s5 v) (+ v 50)
              (:s6 v) (+ v 60)
              (:s7 v) (+ v 70)
              (:s8 v) (+ v 80)
              (:s9 v) (+ v 90)
          :examples $ []
          :schema $ quote $ Fn CoherentStage (-> Number)
        'coherent:point-param-score $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn coherent:point-param-score (p)
            + (.score p) (&trait-call PointScore :score p)
          :examples $ []
          :schema $ quote $ Fn MeasuredPoint (-> Number)
        'collatz-steps $ %{} 'CodeEntry (:doc "|Collatz conjecture step counter")
          :code $ quote $ defwasm-export collatz-steps (n)
            if (&< n 2) 0 $ if
              &= (&number:rem n 2) 0
              &+ 1 $ collatz-steps $ &/ n 2
              &+ 1 $ collatz-steps $ &+ (&* 3 n) 1
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'collect-rest $ %{} 'CodeEntry (:doc "|returns rest list unchanged")
          :code $ quote $ defwasm-export collect-rest (a & xs) xs
          :examples $ []
          :schema $ quote $ Fn Number (& Number)
            -> $ List Number
        'compare-wasm-ascending $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export compare-wasm-ascending (a b) (&- a b)
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'enum-index-helper $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn enum-index-helper (value key) (.contains? value key)
          :examples $ []
          :schema $ quote $ Fn T K (-> Bool) (:generics T K)
            :where $ T Contains
        'factorial $ %{} 'CodeEntry (:doc "|Factorial — recursive")
          :code $ quote $ defwasm-export factorial (n)
            if (&< n 2) 1 $ &* n $ factorial (&- n 1)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'fibo $ %{} 'CodeEntry (:doc "|Fibonacci — recursive")
          :code $ quote $ defwasm-export fibo (n)
            if (&< n 2) 1 $ &+
              fibo $ &- n 1
              fibo $ &- n 2
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'gcd $ %{} 'CodeEntry (:doc "|Greatest common divisor")
          :code $ quote $ defwasm-export gcd (a b)
            if (&= b 0) a $ recur b $ &number:rem a b
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'hof-number-argument-shadow $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn hof-number-argument-shadow (__hof_arg__)
            = 0 $ count $ filter ([] |a |b) number?
          :examples $ []
          :schema $ quote $ Fn Number (-> Bool)
          :tests $ [] $ %{} 'TestEntry (:name |callback-input-keeps-own-type)
            :code $ quote $ assert= true (hof-number-argument-shadow 0)
            :tags $ #{} :hof-number-scope :numeric-recursion-evidence :unit :wasm
        'host-string-upcase $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-import host-string-upcase (text) |host |string-upcase
          :examples $ []
          :schema $ quote $ Fn String (-> String)
        'join-items-str $ %{} 'CodeEntry
          :doc "|appends each generic element to a String with str inside a loop"
          :code $ quote $ defn join-items-str (xs)
            loop
                items xs
                acc |n
              if (&list:empty? items) acc $ recur (&list:rest items)
                str acc $ &list:nth items 0
          :examples $ []
          :schema $ quote $ Fn (List T) (-> String) (:generics T)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export main! ()
            println $ fibo 10
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'point:generic-score $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn point:generic-score (x) (x .score)
          :examples $ []
          :schema $ quote $ Fn T (-> Number) (:generics T)
            :where $ T PointScore
        'point:score $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn point:score (self) (:value self)
          :examples $ []
          :schema $ quote $ Fn MeasuredPoint (-> Number)
        'point:score-through-helper $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn point:score-through-helper (x) (point:generic-score x)
          :examples $ []
          :schema $ quote $ Fn T (-> Number) (:generics T)
            :where $ T PointScore
        'recur-enum-key-failure? $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn recur-enum-key-failure? (value index)
            if (> index 0)
              recur
                do (println |recur-receiver) value
                do (println |recur-key)
                  if (= index 1) (raise |recur-key-error) (- index 1)
              .contains? value 0
          :examples $ []
          :schema $ quote $ Fn T Number (-> Bool) (:generics T)
            :where $ T Contains
            :features :io
        'recur-enum-receiver-failure? $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn recur-enum-receiver-failure? (value index)
            if (> index 0)
              recur
                do (println |recur-receiver)
                  if (= index 1) (raise |recur-receiver-error) value
                do (println |recur-key) (- index 1)
              .contains? value 0
          :examples $ []
          :schema $ quote $ Fn T Number (-> Bool) (:generics T)
            :where $ T Contains
            :features :io
        'recursive-bool-number-kind $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn recursive-bool-number-kind (remaining value extra)
            if (<= remaining 0)
              not $ number? value
              recur (dec remaining) value extra
          :examples $ []
          :schema $ quote $ Fn Number Bool T (-> Bool) (:generics T) (:open :reflect)
          :tests $ []
            %{} 'TestEntry (:name |known-bool-false-keeps-unrelated-generic)
              :code $ quote $ assert= true (recursive-bool-number-kind 2 false :unused)
              :tags $ #{} :scalar-kind-evidence :unit :wasm
            %{} 'TestEntry (:name |known-bool-true-keeps-unrelated-generic)
              :code $ quote $ assert= true (recursive-bool-number-kind 2 true :unused)
              :tags $ #{} :scalar-kind-evidence :unit :wasm
        'recursive-hof-number-kind $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn recursive-hof-number-kind (remaining values extra)
            if (<= remaining 0)
              = 2 $ count $ filter values number?
              recur (dec remaining) values extra
          :examples $ []
          :schema $ quote $ Fn Number (List Number) T (-> Bool) (:generics T)
          :tests $ [] $ %{} 'TestEntry (:name |numeric-filter-keeps-recursion)
            :code $ quote $ assert= true
              recursive-hof-number-kind 2 ([] 1 2) :unused
            :tags $ #{} :numeric-recursion-evidence :unit :wasm
        'recursive-number-kind $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn recursive-number-kind (remaining value extra)
            if (<= remaining 0) (number? value)
              recur (dec remaining) value extra
          :examples $ []
          :schema $ quote $ Fn Number Int8 T (-> Bool) (:generics T) (:open :reflect)
          :tests $ [] $ %{} 'TestEntry (:name |known-number-keeps-generic-recursion)
            :code $ quote $ assert= true
              recursive-number-kind 2 (assert-type 1 Int8) :unused
            :tags $ #{} :numeric-recursion-evidence :unit :wasm
        'recursive-number-kind-control $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn recursive-number-kind-control (remaining value extra)
            if (<= remaining 0) (number? value)
              recur (dec remaining) value extra
          :examples $ []
          :schema $ quote $ Fn Number Number T (-> Bool) (:generics T) (:open :reflect)
          :tests $ [] $ %{} 'TestEntry (:name |known-number-keeps-generic-recursion)
            :code $ quote $ assert= true (recursive-number-kind-control 2 1 :unused)
            :tags $ #{} :numeric-recursion-evidence :unit :wasm
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'step-coherent-stage $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn step-coherent-stage (n stage)
            if (<= n 0) stage $ let
                r $ .rem n 10
                next-v $ + (.stage-score stage) n
              recur (- n 1)
                if (&= r 0) (CoherentStage :s0 next-v)
                  if (&= r 1) (CoherentStage :s1 next-v)
                    if (&= r 2) (CoherentStage :s2 next-v)
                      if (&= r 3) (CoherentStage :s3 next-v)
                        if (&= r 4) (CoherentStage :s4 next-v)
                          if (&= r 5) (CoherentStage :s5 next-v)
                            if (&= r 6) (CoherentStage :s6 next-v)
                              if (&= r 7) (CoherentStage :s7 next-v)
                                if (&= r 8) (CoherentStage :s8 next-v) (CoherentStage :s9 next-v)
          :examples $ []
          :schema $ quote $ Fn Number CoherentStage (-> CoherentStage)
        'sum-destruct-list $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn sum-destruct-list (acc xs)
            match (destruct-list xs)
              (:none) acc
              (:some h t)
                recur (&+ acc h) t
          :examples $ []
          :schema $ quote $ Fn Number (List Number) (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |fused-match-with-recur)
            :code $ quote $ do
              assert= 0 $ sum-destruct-list 0 $ []
              assert= 4 $ sum-destruct-list 0 $ [] 4
              assert= 6 $ sum-destruct-list 0 $ [] 1 2 3
            :tags $ #{} :wasm
        'sum-destruct-range $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export sum-destruct-range (n)
            sum-destruct-list 0 $ range n
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'sum-range $ %{} 'CodeEntry (:doc "|Sum 1..n via helper")
          :code $ quote $ defwasm-export sum-range (n) (sum-range-step 0 1 n)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'sum-range-step $ %{} 'CodeEntry (:doc "|Sum step helper: sum-range-step(acc, i, n)")
          :code $ quote $ defwasm-export sum-range-step (acc i n)
            if (&> i n) acc $ recur (&+ acc i) (&+ i 1) n
          :examples $ []
          :schema $ quote $ Fn Number Number Number (-> Number)
        'sum-rest $ %{} 'CodeEntry (:doc "|variadic sum: a + b + rest...")
          :code $ quote $ defwasm-export sum-rest (a b & xs)
            sum-rest-list (&+ a b) xs
          :examples $ []
          :schema $ quote $ Fn Number Number (& Number) (-> Number)
        'sum-rest-forward $ %{} 'CodeEntry (:doc "|forwards a rest list via &call-spread")
          :code $ quote $ defwasm-export sum-rest-forward (a b & xs) (sum-rest a b & xs)
          :examples $ []
          :schema $ quote $ Fn Number Number (& Number) (-> Number)
        'sum-rest-list $ %{} 'CodeEntry (:doc "|helper: sums a list via recur")
          :code $ quote $ defwasm-export sum-rest-list (acc xs)
            if (&list:empty? xs) acc $ recur
              &+ acc $ .unwrap $ .first xs
              &list:rest xs
          :examples $ []
          :schema $ quote $ Fn Number (List Number) (-> Number)
        'tail-count $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export tail-count (n) (tail-count-step n)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'tail-count-step $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn tail-count-step (n)
            if (&<= n 0) 0 $ tail-count-step $ &- n 1
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |large-direct-self-tail-call)
            :code $ quote $ assert= 0 (tail-count-step 100000)
            :tags $ #{} :wasm
        'test-abs $ %{} 'CodeEntry (:doc "|abs from calcit.core")
          :code $ quote $ defwasm-export test-abs (x) (abs x)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'test-bit-and $ %{} 'CodeEntry (:doc "|Bitwise AND")
          :code $ quote $ defwasm-export test-bit-and (a b) (bit-and a b)
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'test-bit-not $ %{} 'CodeEntry (:doc "|Bitwise NOT")
          :code $ quote $ defwasm-export test-bit-not (a) (bit-not a)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'test-bit-or $ %{} 'CodeEntry (:doc "|Bitwise OR")
          :code $ quote $ defwasm-export test-bit-or (a b) (bit-or a b)
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'test-bit-shl $ %{} 'CodeEntry (:doc "|Bitwise shift left")
          :code $ quote $ defwasm-export test-bit-shl (a b) (bit-shl a b)
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'test-bit-shr $ %{} 'CodeEntry (:doc "|Bitwise shift right")
          :code $ quote $ defwasm-export test-bit-shr (a b) (bit-shr a b)
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'test-bit-xor $ %{} 'CodeEntry (:doc "|Bitwise XOR")
          :code $ quote $ defwasm-export test-bit-xor (a b) (bit-xor a b)
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'test-buf-list-doseq $ %{} 'CodeEntry (:doc "||buf-list: use doseq to push 4 items, count=4")
          :code $ quote $ defwasm-export test-buf-list-doseq ()
            let
                buf $ &buf-list:new
              &doseq
                n $ [] 1 2 3 4
                &buf-list:push buf n
              &buf-list:count buf
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-buf-list-each $ %{} 'CodeEntry (:doc "||buf-list: use each to push 3 items, count=3")
          :code $ quote $ defwasm-export test-buf-list-each ()
            let
                buf $ &buf-list:new
              each ([] 10 20 30)
                fn (x) (&buf-list:push buf x)
              &buf-list:count buf
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-buf-list-filter $ %{} 'CodeEntry
          :doc "||buf-list: concat [1..5], filter even from to-list, count=2"
          :code $ quote $ defwasm-export test-buf-list-filter ()
            let
                buf $ &buf-list:new
              &buf-list:concat buf $ [] 1 2 3 4 5
              &list:count $ filter (&buf-list:to-list buf)
                fn (x)
                  if (number? x)
                    &= (&number:rem x 2) 0
                    , false
          :examples $ []
          :schema $ quote $ Fn (-> Number) (:open :reflect)
        'test-buf-list-map $ %{} 'CodeEntry (:doc "||buf-list: concat 3 items, map to-list, count=3")
          :code $ quote $ defwasm-export test-buf-list-map ()
            let
                buf $ &buf-list:new
              &buf-list:concat buf $ [] 1 2 3
              &list:count $ map (&buf-list:to-list buf)
                fn (x)
                  if (number? x) (&* x 2) 0
          :examples $ []
          :schema $ quote $ Fn (-> Number) (:open :reflect)
        'test-buf-list-push $ %{} 'CodeEntry (:doc "||buf-list push 3 items, count=3")
          :code $ quote $ defwasm-export test-buf-list-push ()
            let
                buf $ &buf-list:new
              &buf-list:push buf 10
              &buf-list:push buf 20
              &buf-list:push buf 30
              &buf-list:count buf
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-buf-list-to-list $ %{} 'CodeEntry (:doc "||buf-list concat [1,2,3] then to-list, count=3")
          :code $ quote $ defwasm-export test-buf-list-to-list ()
            let
                buf $ &buf-list:new
                items $ [] 1 2 3
              &buf-list:concat buf items
              &list:count $ &buf-list:to-list buf
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-call-spread-rest $ %{} 'CodeEntry (:doc "|rest list forwarding via &call-spread")
          :code $ quote $ defwasm-export test-call-spread-rest () (sum-rest-forward 1 2 3 4 5)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-ceil $ %{} 'CodeEntry (:doc "|ceil function")
          :code $ quote $ defwasm-export test-ceil (x) (ceil x)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'test-char-from-code $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-char-from-code (n) (char-from-code n)
          :examples $ []
          :schema $ quote $ Fn Number (-> String)
        'test-closure-capture-map $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-closure-capture-map ()
            let
                offset 10
                add-offset $ fn (x)
                  fn-type $ Fn Number $ -> Number
                  + x offset
              let
                  offset 100
                  values $ map ([] 1 2 3) add-offset
                if (&list:includes? values 11) 1 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |preserves-lexical-capture-through-map)
            :code $ quote $ assert= 1 (test-closure-capture-map)
            :tags $ #{} :core :unit :wasm
        'test-closure-lifted-suite $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-closure-lifted-suite ()
            let
                make-adder $ fn (k)
                  fn-type $ Fn Number $ ->
                    Fn Number $ -> Number
                  fn (x)
                    fn-type $ Fn Number $ -> Number
                    + x k
                compose $ fn (f g)
                  fn-type $ Fn
                    Fn Number $ -> Number
                    Fn Number $ -> Number
                    -> $ Fn Number $ -> Number
                  fn (x)
                    fn-type $ Fn Number $ -> Number
                    f $ g x
                nested-rec $ let
                    prefix |ok:
                    step $ defn step (n acc)
                      fn-type $ Fn Number Number $ -> Number
                      if (&<= n 0)
                        + acc $ &str:count prefix
                        recur (- n 1) (+ acc n)
                  fn (n)
                    fn-type $ Fn Number $ -> Number
                    step n 0
                recur-lambda $ let
                    base 10
                  fn (n acc)
                    fn-type $ Fn Number Number $ -> Number
                    if (&<= n 0) (+ acc base)
                      recur (- n 1) (+ acc n)
                c1 $ compose (make-adder 10) test-closure-static-inc
                r1 $ c1 5
                r2 $ nested-rec 4
                r3 $ recur-lambda 4 0
                same-static? $ identical? test-closure-static-inc test-closure-static-inc
                same-local? $ identical? c1 c1
                diff-id? $ not $ identical? test-closure-static-inc c1
                kind-ok? $ = (&type-of c1) :fn
                pred-ok? $ fn? c1
                str-ok? $ .starts-with? (str c1) "|(&fn"
              if
                and (= r1 16) (= r2 13) (= r3 20) same-static? same-local? diff-id? kind-ok? pred-ok? str-ok?
                , 1 0
          :examples $ []
          :schema $ quote $ Fn (-> Number) (:open :reflect)
          :tests $ [] $ %{} 'TestEntry (:name |lifted-closures-and-composition)
            :code $ quote $ assert= 1 (test-closure-lifted-suite)
            :tags $ #{} :core :unit :wasm
        'test-closure-map-indexed $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-closure-map-indexed ()
            let
                values $ map-indexed ([] 4 5)
                  fn (idx x)
                    fn-type $ Fn Number Number $ -> Number
                    + x $ * 10 idx
              if (&list:includes? values 15) 1 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |preserves-number-index-in-wasm)
            :code $ quote $ assert= 1 (test-closure-map-indexed)
            :tags $ #{} :core :unit :wasm
        'test-closure-static-inc $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn test-closure-static-inc (x) (+ x 1)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'test-codec-map-and-union-parity $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-codec-map-and-union-parity ()
            let
                jv-ok $ match (json:parse "|{\"x\":3,\"y\":4,\"extra\":99}")
                  (:ok doc)
                    match (try-decode-map-as doc Point)
                      (:ok pt)
                        and
                          &= (:x pt) 3
                          &= (:y pt) 4
                      (:err _) false
                  (:err _) false
                ev-ok $ match (edn:parse "|{} (:x 5) (:y 6) (:extra |skip)")
                  (:ok doc)
                    match (try-decode-map-as doc Point)
                      (:ok pt)
                        and
                          &= (:x pt) 5
                          &= (:y pt) 6
                      (:err _) false
                  (:err _) false
                pm-ok $ match
                  try-decode-map-as
                    {} (:x 7) (:y 8)
                    , Point
                  (:ok pt)
                    and
                      &= (:x pt) 7
                      &= (:y pt) 8
                  (:err _) false
                pm-extra-err $ result:err? $ try-decode-map-as
                  {} (:x 7) (:y 8) (:z 9)
                  , Point
                u-edn-ok $ match (try-parse-cirru-edn-as "|[] 1 2" CodecUnion)
                  (:ok v)
                    match v
                      (List xs)
                        &= xs $ [] 1 2
                      _ false
                  (:err _) false
                u-jv-ok $ match
                  try-decode-map-as (JsonValue :number 42) CodecUnion
                  (:ok v)
                    match v
                      (Number n) (&= n 42)
                      _ false
                  (:err _) false
                u-err $ result:err? $ try-decode-map-as (JsonValue :bool true) CodecUnion
              if (and jv-ok ev-ok pm-ok pm-extra-err u-edn-ok u-jv-ok u-err) 1 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |codec-map-and-union-parity)
            :code $ quote $ assert= 1 (test-codec-map-and-union-parity)
            :tags $ #{} :unit :wasm
        'test-coherent-enum-many-variants $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-coherent-enum-many-variants (n)
            let
                final-stage $ step-coherent-stage n $ CoherentStage :s0 0
                direct-score $ .stage-score final-stage
                trait-score $ &trait-call StageScore :stage-score final-stage
                boxed-score $ .stage-score $ dyn:box final-stage StageScore
              + direct-score $ + trait-score boxed-score
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
          :tests $ [] $ %{} 'TestEntry
            :name |dispatches-coherent-ten-variant-enum-and-dyn-box
            :code $ quote $ assert= 1578 (test-coherent-enum-many-variants 11)
            :tags $ #{} :core :trait :wasm
        'test-coherent-point-containers $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-coherent-point-containers (x)
            reset! *wasm-coherent-point $ MeasuredPoint :value $ + x 9
            let
                points $ [] $ MeasuredPoint :value (+ x 1)
                opt-point $ Some $ MeasuredPoint :value (+ x 2)
                holder $ MeasuredHolder :point $ MeasuredPoint :value (+ x 3)
                param-score $ coherent:point-param-score $ MeasuredPoint :value x
                list-score $ .score $ &list:nth points 0
                opt-score $ match opt-point
                  (:some item) (.score item)
                  (:none) 0
                holder-score $ .score $ :point holder
                ref-score $ &trait-call PointScore :score @*wasm-coherent-point
              + param-score $ + list-score $ + opt-score (+ holder-score ref-score)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |dispatches-coherent-point-across-containers)
            :code $ quote $ assert= 75 (test-coherent-point-containers 10)
            :tags $ #{} :core :trait :wasm
        'test-compact-enum-and-option-niche $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-compact-enum-and-option-niche ()
            let
                n0 $ NicheLink :label |tail :next None
                n1 $ NicheLink :label |head :next $ Some n0
                n2 $ NicheLink :label |copy :next $ :next n1
                p1 $ CompactPacket :Pair true (assert-type 42 Int32) (Some |ok) (assert-type 7 UInt8)
                p2 $ CompactPacket :Pair true (assert-type 42 Int32)
                  Some $ &str:concat |o |k
                  assert-type 7 UInt8
                p-empty $ CompactPacket :Empty
                niche-ok $ and
                    :next n0
                    , .none?
                  (:next n1) .some?
                  =
                    :label $
                      :next n1
                      , .unwrap
                    , |tail
                  =
                    :label $
                      :next n0
                      , .unwrap-or n1
                    , |head
                  match (:next n2)
                    (:some child)
                      = (:label child) |tail
                    (:none) false
                  not $ identical? None None
                  = (:next n0) (:next n0)
                enum-ok $ and (= p1 p2)
                  = (&hash p1) (&hash p2)
                  not= p1 p-empty
                  = (&enum:count p1) 5
                  =
                    assert-type (&enum:nth p1 0) Tag
                    , :Pair
                  (assert-type (&enum:nth p1 3) (Option String))
                    , .some?
                  match p1
                    (:Pair flag num opt small)
                      and flag (= num 42)
                        = opt $ Some |ok
                        = small 7
                    _ false
              if (and niche-ok enum-ok) 1 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |compact-enum-and-option-niche)
            :code $ quote $ assert= 1 (test-compact-enum-and-option-niche)
            :tags $ #{} :unit :wasm
        'test-compare $ %{} 'CodeEntry (:doc "|comparison chain")
          :code $ quote $ defwasm-export test-compare (a b)
            if (&< a b) -1 $ if (&> a b) 1 0
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'test-cos $ %{} 'CodeEntry (:doc "|cos via host import")
          :code $ quote $ defwasm-export test-cos (x) (cos x)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'test-cross-ns $ %{} 'CodeEntry (:doc "|Cross-namespace function call")
          :code $ quote $ defwasm-export test-cross-ns (a b) (helper/add-and-double a b)
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'test-custom-trait-score $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-custom-trait-score (x)
            if
              &=
                point:score-through-helper $ MeasuredPoint :value x
                , x
              , 1 0
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |selects-nominal-trait)
            :code $ quote $ assert= 1 (test-custom-trait-score 42)
            :tags $ #{} :core :wasm
        'test-defref-heap-promotion $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-defref-heap-promotion ()
            reset! *wasm-ref-str $ &str:concat |step- $ to-string 1
            swap! *wasm-ref-str $ fn (s)
              fn-type $ Fn String $ -> String
              &str:concat s |-ok
            reset! *wasm-ref-list $ []
              &str:concat |a- $ to-string 1
              &str:concat |b- $ to-string 2
            swap! *wasm-ref-list $ fn (xs)
              fn-type $ Fn (List String)
                -> $ List String
              &list:concat xs $ [] |c-3
            reset! *wasm-ref-map $ &map:assoc ({}) |k1 $ &str:concat |v- (to-string 1)
            swap! *wasm-ref-map $ fn (m)
              fn-type $ Fn (Map String String)
                -> $ Map String String
              &map:assoc m |k2 |v-2
            reset! *wasm-ref-box $ RefBox :label
              &str:concat |box- $ to-string 7
              , :count 7
            swap! *wasm-ref-box $ fn (b)
              fn-type $ Fn RefBox $ -> RefBox
              RefBox :label
                &str:concat (:label b) |!
                , :count $ &+ (:count b) 1
            reset! *wasm-ref-msg $ RefMsg :tagged 9 $ &str:concat |msg- (to-string 9)
            swap! *wasm-ref-msg $ fn (m)
              fn-type $ Fn RefMsg $ -> RefMsg
              match m
                (:empty) (RefMsg :text |was-empty)
                (:text s) (RefMsg :text s)
                (:tagged c s)
                  RefMsg :tagged (&+ c 1) (&str:concat s |+)
            let
                s-val @*wasm-ref-str
                l-val $ &str:concat (&list:nth @*wasm-ref-list 0)
                  &str:concat |+ $ &list:nth @*wasm-ref-list 2
                m-val $ &str:concat
                  .unwrap-or (.get @*wasm-ref-map |k1) |?
                  &str:concat |+ $ .unwrap-or (.get @*wasm-ref-map |k2) |?
                b-val $ &str:concat (:label @*wasm-ref-box)
                  &str:concat |: $ to-string $ :count @*wasm-ref-box
                e-val $ match @*wasm-ref-msg
                  (:empty) |empty
                  (:text s) s
                  (:tagged c s)
                    &str:concat s $ &str:concat |/ $ to-string c
              &str:concat s-val $ &str:concat |; $ &str:concat l-val
                &str:concat |; $ &str:concat m-val $ &str:concat |;
                  &str:concat b-val $ &str:concat |; e-val
          :examples $ []
          :schema $ quote $ Fn (-> String)
          :tests $ [] $ %{} 'TestEntry (:name |promotes-heap-values)
            :code $ quote $ assert= |step-1-ok;a-1+c-3;v-1+v-2;box-7!:8;msg-9+/10 (test-defref-heap-promotion)
            :tags $ #{} :unit :wasm
        'test-defref-same-turn-old $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-defref-same-turn-old ()
            reset! *wasm-ref-str $ &str:concat |before- $ to-string 1
            let
                old @*wasm-ref-str
              reset! *wasm-ref-str $ &str:concat |after- $ to-string 2
              &str:concat old $ &str:concat |-> @*wasm-ref-str
          :examples $ []
          :schema $ quote $ Fn (-> String)
          :tests $ [] $ %{} 'TestEntry (:name |preserves-old-deref-after-reset)
            :code $ quote $ assert= |before-1->after-2 (test-defref-same-turn-old)
            :tags $ #{} :unit :wasm
        'test-display-by-bin $ %{} 'CodeEntry (:doc "|17 in binary = 0b10001, length 7")
          :code $ quote $ defwasm-export test-display-by-bin ()
            &str:count $ &number:display-by 17 2
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-display-by-count $ %{} 'CodeEntry (:doc "|length of &number:display-by n base")
          :code $ quote $ defwasm-export test-display-by-count (n base)
            &str:count $ &number:display-by n base
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'test-display-by-hex $ %{} 'CodeEntry (:doc "|17 in hex = 0x11, length 4")
          :code $ quote $ defwasm-export test-display-by-hex ()
            &str:count $ &number:display-by 17 16
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-enum-assoc $ %{} 'CodeEntry (:doc "|Enum assoc updates payload by index")
          :code $ quote $ defwasm-export test-enum-assoc ()
            &let
              t $ &enum:assoc (TestEnum :pair 10 20) 1 9
              &+ (&enum:nth t 1) (&enum:nth t 2)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-enum-count $ %{} 'CodeEntry (:doc "|Enum count returns payload count")
          :code $ quote $ defwasm-export test-enum-count ()
            &let
              t $ TestEnum :pair 10 20
              &enum:count t
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-enum-invalid-direct-false $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-enum-invalid-direct-false ()
            .contains? (Some 1) false
          :examples $ []
          :schema $ quote $ Fn (-> Bool)
        'test-enum-invalid-direct-nil $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-enum-invalid-direct-nil ()
            .contains? (Some 1) &unit
          :examples $ []
          :schema $ quote $ Fn (-> Bool)
        'test-enum-invalid-direct-string $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-enum-invalid-direct-string ()
            .contains? (Some 1) |0
          :examples $ []
          :schema $ quote $ Fn (-> Bool)
        'test-enum-invalid-direct-tag $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-enum-invalid-direct-tag ()
            .contains? (Some 1) :zero
          :examples $ []
          :schema $ quote $ Fn (-> Bool)
        'test-enum-invalid-direct-true $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-enum-invalid-direct-true ()
            .contains? (Some 1) true
          :examples $ []
          :schema $ quote $ Fn (-> Bool)
        'test-enum-invalid-helper-false $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-enum-invalid-helper-false ()
            enum-index-helper (Some 1) false
          :examples $ []
          :schema $ quote $ Fn (-> Bool)
        'test-enum-invalid-helper-nil $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-enum-invalid-helper-nil ()
            enum-index-helper (Some 1) &unit
          :examples $ []
          :schema $ quote $ Fn (-> Bool)
        'test-enum-invalid-helper-string $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-enum-invalid-helper-string ()
            enum-index-helper (Some 1) |0
          :examples $ []
          :schema $ quote $ Fn (-> Bool)
        'test-enum-invalid-helper-tag $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-enum-invalid-helper-tag ()
            enum-index-helper (Some 1) :zero
          :examples $ []
          :schema $ quote $ Fn (-> Bool)
        'test-enum-invalid-helper-true $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-enum-invalid-helper-true ()
            enum-index-helper (Some 1) true
          :examples $ []
          :schema $ quote $ Fn (-> Bool)
        'test-enum-invalid-ordered $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-enum-invalid-ordered ()
            .contains?
              do (println |enum-receiver) (Some 1)
              do (println |enum-key) &unit
          :examples $ []
          :schema $ quote $ Fn (-> Bool)
        'test-enum-invalid-trait-false $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-enum-invalid-trait-false ()
            &trait-call Contains :contains? (Some 1) false
          :examples $ []
          :schema $ quote $ Fn (-> Bool)
        'test-enum-invalid-trait-nil $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-enum-invalid-trait-nil ()
            &trait-call Contains :contains? (Some 1) &unit
          :examples $ []
          :schema $ quote $ Fn (-> Bool)
        'test-enum-invalid-trait-string $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-enum-invalid-trait-string ()
            &trait-call Contains :contains? (Some 1) |0
          :examples $ []
          :schema $ quote $ Fn (-> Bool)
        'test-enum-invalid-trait-tag $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-enum-invalid-trait-tag ()
            &trait-call Contains :contains? (Some 1) :zero
          :examples $ []
          :schema $ quote $ Fn (-> Bool)
        'test-enum-invalid-trait-true $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-enum-invalid-trait-true ()
            &trait-call Contains :contains? (Some 1) true
          :examples $ []
          :schema $ quote $ Fn (-> Bool)
        'test-enum-key-error $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-enum-key-error ()
            .contains?
              do (println |enum-receiver) (Some 1)
              do (println |enum-key) (raise |enum-key-error)
          :examples $ []
          :schema $ quote $ Fn (-> Bool)
        'test-enum-map-set-equality $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-enum-map-set-equality ()
            if
              &=
                Some $ &{} :item $ Some 1
                Some $ &{} :item $ Some 1
              if
                &=
                  Some $ #{} 1 2
                  Some $ #{} 2 1
                , 1 0
              , 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-enum-map-set-inequality $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-enum-map-set-inequality ()
            if
              &=
                Some $ &{} :item $ Some 1
                Some $ &{} :item $ Some 2
              , 0 $ if
                &=
                  Some $ #{} 1 2
                  Some $ #{} 1 3
                , 0 1
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-enum-number-index-direct $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-enum-number-index-direct (index)
            .contains? (Some 1) index
          :examples $ []
          :schema $ quote $ Fn Number (-> Bool)
        'test-enum-number-index-helper $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-enum-number-index-helper (index)
            enum-index-helper (Some 1) index
          :examples $ []
          :schema $ quote $ Fn Number (-> Bool)
        'test-enum-number-index-trait $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-enum-number-index-trait (index)
            &trait-call Contains :contains? (Some 1) index
          :examples $ []
          :schema $ quote $ Fn Number (-> Bool)
        'test-enum-receiver-error $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-enum-receiver-error ()
            enum-index-helper
              do (println |enum-receiver) (raise |enum-receiver-error)
              do (println |enum-key) 0
          :examples $ []
          :schema $ quote $ Fn (-> Bool)
        'test-enum-recur-key-error $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-enum-recur-key-error ()
            recur-enum-key-failure? (Some 1) 2
          :examples $ []
          :schema $ quote $ Fn (-> Bool)
        'test-enum-recur-receiver-error $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-enum-recur-receiver-error ()
            recur-enum-receiver-failure? (Some 1) 2
          :examples $ []
          :schema $ quote $ Fn (-> Bool)
        'test-enum-structural-equality $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-enum-structural-equality ()
            if
              &= (Some 1) (Some 1)
              if
                &=
                  [] $ Some 1
                  [] $ Some 1
                if
                  &=
                    &{} :item $ Some 1
                    &{} :item $ Some 1
                  if
                    &=
                      Some $ Some 1
                      Some $ Some 1
                    if (&= None None)
                      if
                        &= (TestEnum :ok 1) (TestEnum :ok 1)
                        , 1 0
                      , 0
                    , 0
                  , 0
                , 0
              , 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-enum-structural-inequality $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-enum-structural-inequality ()
            if
              &= (Some 1) (Some 2)
              , 0 $ if
                &= (TestEnum :ok 1) (TestEnum :err 1)
                , 0 $ if
                  &= None $ Some 1
                  , 0 1
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-enum-sum $ %{} 'CodeEntry
          :doc "|Enum create + nth access: idx 1 and 2 are payloads"
          :code $ quote $ defwasm-export test-enum-sum ()
            &let
              t $ TestEnum :pair 10 20
              &+ (&enum:nth t 1) (&enum:nth t 2)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-enum-trait-invalid-ordered $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-enum-trait-invalid-ordered ()
            &trait-call Contains :contains?
              do (println |enum-receiver) (Some 1)
              do (println |enum-key) &unit
          :examples $ []
          :schema $ quote $ Fn (-> Bool)
        'test-enum-trait-key-error $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-enum-trait-key-error ()
            &trait-call Contains :contains?
              do (println |enum-receiver) (Some 1)
              do (println |enum-key) (raise |enum-key-error)
          :examples $ []
          :schema $ quote $ Fn (-> Bool)
        'test-enum-trait-receiver-error $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-enum-trait-receiver-error ()
            &trait-call Contains :contains?
              do (println |enum-receiver)
                if (= 1 1) (raise |enum-receiver-error) (Some 1)
              do (println |enum-key) 0
          :examples $ []
          :schema $ quote $ Fn (-> Bool)
        'test-enum-update-nth $ %{} 'CodeEntry
          :doc "|update an enum slot by index; an index past the payloads traps"
          :code $ quote $ defwasm-export test-enum-update-nth (i)
            let
                base $ PairA :a 1 2
                updated $ &enum:assoc base i $ &+
                  if (&= i 1) 1 $ if (&= i 2) 2 0
                  , 10
              match updated $
                :a p1 p2
                if (&= i 1) p1 $ if (&= i 2) p2 $ raise |oob
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'test-filter-map-kv $ %{} 'CodeEntry
          :doc "|Typed filter-map-kv keeps two transformed entries and drops one."
          :code $ quote $ defwasm-export test-filter-map-kv ()
            let
                output $ filter-map-kv (&{} :a 1 :b 2 :c 3)
                  fn (k v)
                    if (&> v 1)
                      MapEntryDecision :keep k $ &* v 10
                      MapEntryDecision :drop
              &+ (&map:count output)
                .unwrap $ &map:get output :c
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-find-found $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-find-found ()
            .unwrap-or
              find ([] 1 2 3)
                fn (x) (> x 1)
              , -1
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-find-index-found $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-find-index-found ()
            .unwrap-or
              find-index ([] 1 2 3)
                fn (x) (> x 1)
              , -1
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-find-index-not-found $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-find-index-not-found ()
            .unwrap-or
              find-index ([] 1 2 3)
                fn (x) (> x 9)
              , -1
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-find-not-found $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-find-not-found ()
            .unwrap-or
              find ([] 1 2 3)
                fn (x) (> x 9)
              , -1
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-floor $ %{} 'CodeEntry (:doc "|floor function")
          :code $ quote $ defwasm-export test-floor (x) (floor x)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'test-get-char-code $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-get-char-code (s) (get-char-code s)
          :examples $ []
          :schema $ quote $ Fn String (-> Number)
        'test-gte $ %{} 'CodeEntry (:doc |greater-than-or-equal)
          :code $ quote $ defwasm-export test-gte (a b)
            if (&> a b) 1 $ if (&= a b) 1 0
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'test-hash-number $ %{} 'CodeEntry (:doc "|hash on number returns stable non-zero value")
          :code $ quote $ defwasm-export test-hash-number ()
            if
              &> (&hash 42) 0
              , 1 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-let-chain $ %{} 'CodeEntry (:doc "|chained let bindings")
          :code $ quote $ defwasm-export test-let-chain (x)
            &let
              a $ &* x x
              &let
                b $ &+ a 1
                &* b 2
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'test-list-assoc-after $ %{} 'CodeEntry (:doc "|assoc-after inserts element after index")
          :code $ quote $ defwasm-export test-list-assoc-after ()
            &let
              xs $ &list:assoc-after ([] 10 20 30) 0 99
              &+ (&list:count xs) (&list:nth xs 1)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-list-assoc-before $ %{} 'CodeEntry (:doc "|assoc-before inserts element before index")
          :code $ quote $ defwasm-export test-list-assoc-before ()
            &let
              xs $ &list:assoc-before ([] 10 20 30) 1 99
              &+ (&list:count xs) (&list:nth xs 1)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-list-butlast $ %{} 'CodeEntry (:doc "|butlast drops last element")
          :code $ quote $ defwasm-export test-list-butlast ()
            &list:count $ butlast $ [] 10 20 30
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-list-butlast-empty $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-list-butlast-empty ()
            &list:count $ butlast $ []
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-list-contains $ %{} 'CodeEntry (:doc "|contains checks index bounds")
          :code $ quote $ defwasm-export test-list-contains ()
            &let
              xs $ [] 10 20 30
              &+
                if (&list:contains? xs 2) 1 0
                if (&list:contains? xs 5) 10 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-list-contains-method $ %{} 'CodeEntry (:doc "|.contains-index? dispatches on list")
          :code $ quote $ defwasm-export test-list-contains-method ()
            &+
              if
                .contains-index? ([] 10 20 30) 1
                , 1 0
              if
                .contains-index? ([] 10 20 30) 9
                , 10 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-list-count $ %{} 'CodeEntry (:doc "|list count")
          :code $ quote $ defwasm-export test-list-count ()
            &list:count $ [] 10 20 30
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-list-empty-false $ %{} 'CodeEntry (:doc "|non-empty list not empty")
          :code $ quote $ defwasm-export test-list-empty-false ()
            if
              &list:empty? $ [] 1
              , 1 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-list-empty-method $ %{} 'CodeEntry (:doc "|.empty returns an empty list")
          :code $ quote $ defwasm-export test-list-empty-method ()
            count $ .empty $ [] 10 20 30
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-list-empty-true $ %{} 'CodeEntry (:doc "|empty list is empty")
          :code $ quote $ defwasm-export test-list-empty-true ()
            if
              &list:empty? $ []
              , 1 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-list-empty?-method $ %{} 'CodeEntry (:doc "|.empty? uses generic method dispatch")
          :code $ quote $ defwasm-export test-list-empty?-method ()
            if
              .empty? $ []
              , 1 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-list-first $ %{} 'CodeEntry (:doc "|list first element")
          :code $ quote $ defwasm-export test-list-first ()
            .unwrap $ .first $ [] 42 99
          :examples $ []
          :schema $ quote $ Fn (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |checked-sequence-values)
            :code $ quote $ do
              assert= 42 $ test-list-first
              assert= 5 $ test-list-prepend
              assert= 20 $ test-list-rest-first
              assert= 40 $ test-list-reverse
              assert= 23 $ test-list-slice
              assert= 14 $ test-list-sort-ascending
              assert= 41 $ test-list-sort-descending
              assert= 14 $ test-list-sort-dynamic-callee
              assert= 41 $ test-list-sort-input-immutable
              assert= 0 $ sum-rest-list 0 $ []
              assert= 6 $ sum-rest-list 0 $ [] 1 2 3
              assert= 4 $ test-to-pairs
            :tags $ #{} :core :wasm
        'test-list-first-generic $ %{} 'CodeEntry (:doc "|generic first() on list via invoke")
          :code $ quote $ defwasm-export test-list-first-generic ()
            .unwrap $ first $ [] 42 99
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-list-flat-map-method $ %{} 'CodeEntry (:doc "|typed List .flat-map keeps mapped element order")
          :code $ quote $ defwasm-export test-list-flat-map-method ()
            &let
              xs $
                [] 1 2
                , .flat-map $ fn (x)
                  [] x $ &+ x 10
              &+ (&list:count xs) (&list:nth xs 3)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-list-includes $ %{} 'CodeEntry (:doc "|includes checks value presence")
          :code $ quote $ defwasm-export test-list-includes ()
            &+
              if
                &list:includes? ([] 10 20 30) 20
                , 1 0
              if
                &list:includes? ([] 10 20 30) 99
                , 10 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-list-includes-method $ %{} 'CodeEntry (:doc "|.includes? dispatches on list")
          :code $ quote $ defwasm-export test-list-includes-method ()
            &+
              if
                .includes? ([] 10 20 30) 20
                , 1 0
              if
                .includes? ([] 10 20 30) 99
                , 10 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-list-index-methods $ %{} 'CodeEntry (:doc "|验证 List .get/.nth 在 WASM 中共享有类型的 Option 索引读取。")
          :code $ quote $ defwasm-export test-list-index-methods ()
            let
                xs $ [] 10 20 30
              &+
                .unwrap-or (xs .get 1) -1
                .unwrap-or (xs .get 2) -1
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-list-join-string $ %{} 'CodeEntry
          :doc "|List join-string method and prefix preserve rendering"
          :code $ quote $ defwasm-export test-list-join-string ()
            &+
              &str:count $
                [] 1 2 3
                , .join-string |-
              &str:count $ join-string ([] 1 2 3) |-
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-list-max-empty $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-list-max-empty ()
            .unwrap-or
              .max $ []
              , -1
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-list-nth $ %{} 'CodeEntry (:doc "|list nth element")
          :code $ quote $ defwasm-export test-list-nth (i)
            &list:nth ([] 10 20 30 40) i
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'test-list-prepend $ %{} 'CodeEntry (:doc "|prepend returns correct first elem")
          :code $ quote $ defwasm-export test-list-prepend ()
            .unwrap $ .first $ prepend ([] 10 20) 5
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-list-rest-empty $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-list-rest-empty ()
            &list:count $ &list:rest $ []
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-list-rest-first $ %{} 'CodeEntry (:doc "|first of rest")
          :code $ quote $ defwasm-export test-list-rest-first ()
            .unwrap $ .first $ &list:rest ([] 10 20 30)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-list-rest-generic-first $ %{} 'CodeEntry (:doc "|generic rest() on list via invoke")
          :code $ quote $ defwasm-export test-list-rest-generic-first ()
            .unwrap $ first $ rest ([] 10 20 30)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-list-reverse $ %{} 'CodeEntry (:doc "|reverse a list")
          :code $ quote $ defwasm-export test-list-reverse ()
            &let
              xs $ &list:reverse $ [] 10 20 30
              &+
                .unwrap $ .first xs
                &list:nth xs 2
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-list-slice $ %{} 'CodeEntry (:doc "|slice with start and end")
          :code $ quote $ defwasm-export test-list-slice ()
            &let
              xs $ &list:slice ([] 10 20 30 40 50) 1 4
              &+ (&list:count xs)
                .unwrap $ .first xs
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-list-slice-count $ %{} 'CodeEntry (:doc "|count of &list:slice over a 3-item list")
          :code $ quote $ defwasm-export test-list-slice-count (start end)
            &list:count $ &list:slice ([] 10 20 30) start end
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'test-list-sort-ascending $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-list-sort-ascending ()
            &let
              ys $ sort ([] 4 1 3 2) &-
              +
                * 10 $ .unwrap $ .first ys
                .unwrap $ .last ys
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-list-sort-descending $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-list-sort-descending ()
            &let
              ys $ &list:sort ([] 4 1 3 2)
                fn (a b) (- b a)
              +
                * 10 $ .unwrap $ .first ys
                .unwrap $ .last ys
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-list-sort-dynamic-callee $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-list-sort-dynamic-callee ()
            &let (comparator compare-wasm-ascending)
              &let
                ys $ sort ([] 4 1 3 2) comparator
                +
                  * 10 $ .unwrap $ .first ys
                  .unwrap $ .last ys
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-list-sort-input-immutable $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-list-sort-input-immutable ()
            &let
              xs $ [] 4 1 3 2
              &let
                ys $ sort xs $ fn (a b) (- a b)
                +
                  * 10 $ .unwrap $ .first xs
                  .unwrap $ .first ys
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-list-sort-stable $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-list-sort-stable ()
            &let
              xs $ [] ([] 2 20) ([] 1 10) ([] 2 21) ([] 1 11)
              &let
                ys $ sort xs $ fn (a b)
                  - (&list:nth a 0) (&list:nth b 0)
                +
                  * 1000 $ &list:nth (&list:nth ys 0) 1
                  * 100 $ &list:nth (&list:nth ys 1) 1
                  * 10 $ &list:nth (&list:nth ys 2) 1
                  &list:nth (&list:nth ys 3) 1
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-list?-false $ %{} 'CodeEntry (:doc "|list? on number returns false (0)")
          :code $ quote $ defwasm-export test-list?-false ()
            if (list? 42) 1 0
          :examples $ []
          :schema $ quote $ Fn (-> Number) (:open :reflect)
        'test-list?-true $ %{} 'CodeEntry (:doc "|list? on a list returns true (1)")
          :code $ quote $ defwasm-export test-list?-true ()
            if
              list? $ [] 1 2
              , 1 0
          :examples $ []
          :schema $ quote $ Fn (-> Number) (:open :reflect)
        'test-lte $ %{} 'CodeEntry (:doc |less-than-or-equal)
          :code $ quote $ defwasm-export test-lte (a b)
            if (&< a b) 1 $ if (&= a b) 1 0
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'test-map-bucket-update $ %{} 'CodeEntry
          :doc "|update on collided numeric keys keeps lookup correct"
          :code $ quote $ defwasm-export test-map-bucket-update (a b)
            &let
              m $ &map:assoc (&{} a 10 b 20) b 99
              &+
                .unwrap $ &map:get m a
                .unwrap $ &map:get m b
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'test-map-contains $ %{} 'CodeEntry (:doc "|contains checks key presence")
          :code $ quote $ defwasm-export test-map-contains ()
            &+
              if
                &map:contains? (&{} :a 1 :b 2) :a
                , 1 0
              if
                &map:contains? (&{} :a 1 :b 2) :z
                , 10 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-map-contains-method $ %{} 'CodeEntry (:doc "|.contains-key? dispatches on map")
          :code $ quote $ defwasm-export test-map-contains-method ()
            &+
              if
                .contains-key? (&{} :a 1 :b 2) :a
                , 1 0
              if
                .contains-key? (&{} :a 1 :b 2) :z
                , 10 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-map-count $ %{} 'CodeEntry (:doc "|map count")
          :code $ quote $ defwasm-export test-map-count ()
            &map:count $ &{} :a 1 :b 2 :c 3
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-map-empty-false $ %{} 'CodeEntry (:doc "|non-empty map not empty")
          :code $ quote $ defwasm-export test-map-empty-false ()
            if
              &map:empty? $ &{} :a 1
              , 1 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-map-empty-method $ %{} 'CodeEntry (:doc "|.empty returns an empty map")
          :code $ quote $ defwasm-export test-map-empty-method ()
            count $ .empty $ &{} :a 1 :b 2
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-map-empty-true $ %{} 'CodeEntry (:doc "|empty map is empty")
          :code $ quote $ defwasm-export test-map-empty-true ()
            if
              &map:empty? $ &{}
              , 1 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-map-get $ %{} 'CodeEntry (:doc "|map get by key")
          :code $ quote $ defwasm-export test-map-get ()
            .unwrap $ &map:get (&{} :a 10 :b 20 :c 30) :b
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-map-hash-index1 $ %{} 'CodeEntry (:doc "|second 5 bits of number hash")
          :code $ quote $ defwasm-export test-map-hash-index1 (n)
            bit-and
              bit-shr (&hash n) 5
              , 31
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'test-map-hash-value $ %{} 'CodeEntry (:doc "|raw hash for numeric key")
          :code $ quote $ defwasm-export test-map-hash-value (n) (&hash n)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'test-map-includes $ %{} 'CodeEntry (:doc "|map includes checks value")
          :code $ quote $ defwasm-export test-map-includes ()
            &+
              if
                &map:includes? (&{} :a 10 :b 20) 20
                , 1 0
              if
                &map:includes? (&{} :a 10 :b 20) 99
                , 10 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-map-includes-method $ %{} 'CodeEntry (:doc "|.contains-value? dispatches on map")
          :code $ quote $ defwasm-export test-map-includes-method ()
            &+
              if
                .contains-value? (&{} :a 10 :b 20) 20
                , 1 0
              if
                .contains-value? (&{} :a 10 :b 20) 99
                , 10 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-map-keys-method $ %{} 'CodeEntry
          :doc "|typed `.keys` lowers to `&map:keys` and returns Set<K> across WASM."
          :code $ quote $ defwasm-export test-map-keys-method ()
            &set:count $ .keys $ &{} :a 1 :b 2
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-map-merge $ %{} 'CodeEntry (:doc "|merge two maps, b overrides a")
          :code $ quote $ defwasm-export test-map-merge ()
            &map:count $ &merge (&{} :a 1 :b 2) (&{} :b 3 :c 4)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-map-merge-method $ %{} 'CodeEntry (:doc "|typed Map .merge keeps later-key precedence")
          :code $ quote $ defwasm-export test-map-merge-method ()
            .unwrap $ &map:get
                &{} :a 1 :b 2
                , .merge (&{} :b 3) (&{} :b 99)
              , :b
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-map-merge-value $ %{} 'CodeEntry (:doc "|merge override check via get")
          :code $ quote $ defwasm-export test-map-merge-value ()
            .unwrap $ &map:get
              &merge (&{} :a 1 :b 2) (&{} :b 99)
              , :b
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-map-two-keys-sum $ %{} 'CodeEntry (:doc "|sum lookups for two numeric keys")
          :code $ quote $ defwasm-export test-map-two-keys-sum (a b)
            &let
              m $ &{} a 10 b 20
              &+
                .unwrap $ &map:get m a
                .unwrap $ &map:get m b
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'test-map?-true $ %{} 'CodeEntry (:doc "|map? on map returns true (1)")
          :code $ quote $ defwasm-export test-map?-true ()
            if
              map? $ &{} :a 1
              , 1 0
          :examples $ []
          :schema $ quote $ Fn (-> Number) (:open :reflect)
        'test-match-sub $ %{} 'CodeEntry (:doc "|Match on second variant")
          :code $ quote $ defwasm-export test-match-sub (x y)
            &let
              t $ TestEnum :sub x y
              match t
                (:add a b) (&+ a b)
                (:sub a b) (&- a b)
                _ 0
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'test-match-tag $ %{} 'CodeEntry (:doc "|Match on enum tag")
          :code $ quote $ defwasm-export test-match-tag (x y)
            &let
              t $ TestEnum :add x y
              match t
                (:add a b) (&+ a b)
                (:sub a b) (&- a b)
                _ 0
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'test-match-wildcard $ %{} 'CodeEntry (:doc "|Match falls to wildcard")
          :code $ quote $ defwasm-export test-match-wildcard ()
            &let
              t $ TestEnum :unknown 99
              match t
                (:add a b) (&+ a b)
                _ -1
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-max $ %{} 'CodeEntry (:doc "|max of two numbers")
          :code $ quote $ defwasm-export test-max (a b)
            if (&> a b) a b
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'test-method-get-char-code $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-method-get-char-code (s) (s .get-char-code)
          :examples $ []
          :schema $ quote $ Fn String (-> Number)
        'test-min $ %{} 'CodeEntry (:doc "|min of two numbers")
          :code $ quote $ defwasm-export test-min (a b)
            if (&< a b) a b
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'test-negate $ %{} 'CodeEntry (:doc "|negate from calcit.core")
          :code $ quote $ defwasm-export test-negate (x) (negate x)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'test-not $ %{} 'CodeEntry (:doc "|not operation")
          :code $ quote $ defwasm-export test-not (x) (not x)
          :examples $ []
          :schema $ quote $ Fn Bool (-> Bool)
          :tests $ [] $ %{} 'TestEntry (:name |boolean-not-contract)
            :code $ quote $ do
              assert= true $ test-not false
              assert= false $ test-not true
            :tags $ #{} :core :wasm
        'test-number-compare-method $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-number-compare-method () (.compare 1 2)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-number-predicate-hof-pointer $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-number-predicate-hof-pointer (value)
            count $ filter ([] value 2) number?
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'test-number-predicate-recursion $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-number-predicate-recursion ()
            assert= true $ recursive-number-kind-control 2 1 :unused
            assert= true $ recursive-hof-number-kind 2 ([] 1 2) :unused
            assert= true $ hof-number-argument-shadow 0
            assert= true $ recursive-bool-number-kind 2 false :unused
            assert= true $ recursive-bool-number-kind 2 true :unused
            recursive-number-kind 2 (assert-type 1 Int8) :unused
          :examples $ []
          :schema $ quote $ Fn (-> Bool)
        'test-number?-true $ %{} 'CodeEntry (:doc "|number? on number returns true (1)")
          :code $ quote $ defwasm-export test-number?-true ()
            if (number? 42) 1 0
          :examples $ []
          :schema $ quote $ Fn (-> Number) (:open :reflect)
        'test-option-some-method $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-option-some-method ()
            (Some 1) .some?
          :examples $ []
          :schema $ quote $ Fn (-> Bool)
          :tests $ [] $ %{} 'TestEntry (:name |typed-predicate)
            :code $ quote $ assert= true (test-option-some-method)
            :tags $ #{} :wasm
        'test-option-unwrap-or $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-option-unwrap-or () (None .unwrap-or 7)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-pow $ %{} 'CodeEntry (:doc "|pow via host import")
          :code $ quote $ defwasm-export test-pow (base exp) (pow base exp)
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'test-println $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-println () do (println 42) 1
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-proven-scalar-argument-error $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-proven-scalar-argument-error (flag)
            number? $ if flag
              do (println |scalar-kind-argument-error) (raise |scalar-kind-argument-error)
              , false
          :examples $ []
          :schema $ quote $ Fn Bool (-> Bool) (:open :reflect)
          :tests $ [] $ %{} 'TestEntry (:name |known-bool-false-is-not-number)
            :code $ quote $ assert= false (test-proven-scalar-argument-error false)
            :tags $ #{} :scalar-kind-evidence :unit :wasm
        'test-qualified-symbol-helper $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-qualified-symbol-helper (x)
            if
              &=
                point:score $ MeasuredPoint :value x
                , x
              , 1 0
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |keeps-namespace-identity)
            :code $ quote $ assert= 1 (test-qualified-symbol-helper 42)
            :tags $ #{} :core :wasm
        'test-range $ %{} 'CodeEntry (:doc "|range creates list of numbers")
          :code $ quote $ defwasm-export test-range ()
            &list:count $ range 5
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-range-count $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-range-count (a b step)
            &list:count $ range a b step
          :examples $ []
          :schema $ quote $ Fn Number Number Number (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |accumulates-fractional-step)
            :code $ quote $ &let
              _ $ assert= 11 $ test-range-count 0 1 0.1
              &let
                _ $ assert= 3 $ test-range-count 5 0 -2
                assert= 0 $ test-range-count 3 3 0
            :tags $ #{} :core :wasm
        'test-range-count-from $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-range-count-from (a b)
            &list:count $ range a b
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |keeps-fractional-bounds)
            :code $ quote $ assert= 3 (test-range-count-from 1.5 3.7)
            :tags $ #{} :core :wasm
        'test-range-count-to $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-range-count-to (n)
            &list:count $ range n
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |keeps-fractional-bound)
            :code $ quote $ assert= 3 (test-range-count-to 2.5)
            :tags $ #{} :core :wasm
        'test-range-first-from $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-range-first-from (a b)
            &list:nth (range a b) 0
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |keeps-fractional-base)
            :code $ quote $ assert= 1.5 (test-range-first-from 1.5 3.7)
            :tags $ #{} :core :wasm
        'test-range-last $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-range-last (a b step)
            &let
              xs $ range a b step
              &list:nth xs $ &- (&list:count xs) 1
          :examples $ []
          :schema $ quote $ Fn Number Number Number (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |ends-at-accumulated-value)
            :code $ quote $ assert= 0.9999999999999999 (test-range-last 0 1 0.1)
            :tags $ #{} :core :wasm
        'test-range-sum $ %{} 'CodeEntry (:doc "|range 5 first+last: 0+4=4")
          :code $ quote $ defwasm-export test-range-sum ()
            &let
              xs $ range 5
              &+ (&list:nth xs 0) (&list:nth xs 4)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-range-two-args $ %{} 'CodeEntry (:doc "|range 2 5 creates 3 elements")
          :code $ quote $ defwasm-export test-range-two-args ()
            &list:count $ range 2 5
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-rem $ %{} 'CodeEntry (:doc |remainder)
          :code $ quote $ defwasm-export test-rem (a b) (.rem a b)
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'test-rest-count $ %{} 'CodeEntry (:doc "|rest args count: 3 extras")
          :code $ quote $ defwasm-export test-rest-count ()
            &list:count $ collect-rest 1 2 3 4
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-rest-empty $ %{} 'CodeEntry (:doc "|rest args with no extras: 10+20 = 30")
          :code $ quote $ defwasm-export test-rest-empty () (sum-rest 10 20)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-rest-sum $ %{} 'CodeEntry (:doc "|rest args: 1+2+3+4+5 = 15")
          :code $ quote $ defwasm-export test-rest-sum () (sum-rest 1 2 3 4 5)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-result-ok-method $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-result-ok-method ()
            (Result :ok 1) .ok?
          :examples $ []
          :schema $ quote $ Fn (-> Bool)
          :tests $ [] $ %{} 'TestEntry (:name |typed-predicate)
            :code $ quote $ assert= true (test-result-ok-method)
            :tags $ #{} :wasm
        'test-result-unwrap-or $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-result-unwrap-or ()
            (Result :err 3) .unwrap-or 7
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-round $ %{} 'CodeEntry (:doc "|round function")
          :code $ quote $ defwasm-export test-round (x) (round x)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'test-set-contains-fn $ %{} 'CodeEntry
          :doc "|prefix contains? checks set members; the Set .contains? method was retired in 0.29.0"
          :code $ quote $ defwasm-export test-set-contains-fn ()
            &+
              if
                contains? (#{} 10 20 30) 20
                , 1 0
              if
                contains? (#{} 10 20 30) 99
                , 10 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-set-count $ %{} 'CodeEntry (:doc "|set count")
          :code $ quote $ defwasm-export test-set-count ()
            &set:count $ #{} 10 20 30
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-set-difference $ %{} 'CodeEntry (:doc "|difference removes elements in second set")
          :code $ quote $ defwasm-export test-set-difference ()
            &set:count $ &difference (#{} 10 20 30 40) (#{} 20 40)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-set-difference-empty $ %{} 'CodeEntry (:doc "|difference with disjoint sets keeps all")
          :code $ quote $ defwasm-export test-set-difference-empty ()
            &set:count $ &difference (#{} 10 20) (#{} 30 40)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-set-empty $ %{} 'CodeEntry (:doc "|empty set")
          :code $ quote $ defwasm-export test-set-empty ()
            &+
              if
                &set:empty? $ #{}
                , 1 0
              if
                &set:empty? $ #{} 1
                , 10 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-set-empty-method $ %{} 'CodeEntry (:doc "|.empty returns an empty set")
          :code $ quote $ defwasm-export test-set-empty-method ()
            count $ .empty $ #{} 10 20 30
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-set-exclude $ %{} 'CodeEntry (:doc "|exclude removes element")
          :code $ quote $ defwasm-export test-set-exclude ()
            &set:count $ &exclude (#{} 10 20 30) 20
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-set-include $ %{} 'CodeEntry (:doc "|include adds element")
          :code $ quote $ defwasm-export test-set-include ()
            &set:count $ &include (#{} 10 20) 30
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-set-includes $ %{} 'CodeEntry (:doc "|set includes value")
          :code $ quote $ defwasm-export test-set-includes ()
            &+
              if
                &set:includes? (#{} 10 20 30) 20
                , 1 0
              if
                &set:includes? (#{} 10 20 30) 99
                , 10 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-set-includes-method $ %{} 'CodeEntry (:doc "|.includes? dispatches on set")
          :code $ quote $ defwasm-export test-set-includes-method ()
            &+
              if
                .includes? (#{} 10 20 30) 20
                , 1 0
              if
                .includes? (#{} 10 20 30) 99
                , 10 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-set-max-method $ %{} 'CodeEntry (:doc "|.max dispatches on set")
          :code $ quote $ defwasm-export test-set-max-method ()
            .unwrap-or
              .max $ #{} 10 20 30 15
              , -1
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-set-min-method $ %{} 'CodeEntry (:doc "|.min dispatches on set")
          :code $ quote $ defwasm-export test-set-min-method ()
            .unwrap-or
              .min $ #{} 10 20 30 15
              , -1
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-set-union $ %{} 'CodeEntry (:doc "|union merges two sets")
          :code $ quote $ defwasm-export test-set-union ()
            &set:count $ &union (#{} 10 20) (#{} 20 30 40)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-set-union-method $ %{} 'CodeEntry (:doc "|typed Set .union deduplicates variadic inputs")
          :code $ quote $ defwasm-export test-set-union-method ()
            &set:count $
              #{} 10 20
              , .union (#{} 20 30) (#{} 10 40)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-set-union-same $ %{} 'CodeEntry (:doc "|union of identical sets")
          :code $ quote $ defwasm-export test-set-union-same ()
            &set:count $ &union (#{} 10 20 30) (#{} 10 20 30)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-sin $ %{} 'CodeEntry (:doc "|sin via host import")
          :code $ quote $ defwasm-export test-sin (x) (sin x)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'test-sqrt $ %{} 'CodeEntry (:doc "|sqrt function")
          :code $ quote $ defwasm-export test-sqrt (x) (sqrt x)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'test-static-option-result-inline-closures $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-static-option-result-inline-closures ()
            let
                offset 4
                option-value $ .unwrap-or
                  .map (Some 3)
                    fn (x)
                      fn-type $ Fn Number $ -> Number
                      + x offset
                  , 0
                result-value $ .unwrap-or
                  .map (Result :ok 5)
                    fn (x)
                      fn-type $ Fn Number $ -> Number
                      + x offset
                  , 0
                alias-value $ wasm-apply-via-alias 2 $ fn (x)
                  fn-type $ Fn Number $ -> Number
                  + x offset
                shadow-value $ wasm-apply-after-shadow 2 $ fn (x)
                  fn-type $ Fn Number $ -> Number
                  + x offset
              + option-value result-value alias-value shadow-value
          :examples $ []
          :schema $ quote $ Fn (-> Number)
          :tests $ [] $ %{} 'TestEntry
            :name |specializes-inline-callbacks-across-static-functions
            :code $ quote $ assert= 35 (test-static-option-result-inline-closures)
            :tags $ #{} :core :unit :wasm
        'test-static-option-result-methods $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-static-option-result-methods ()
            let
                option-value $ .unwrap-or
                  .map (Some 3) wasm-add-four
                  , 0
                result-value $ .unwrap-or
                  .map (Result :ok 5) wasm-add-four
                  , 0
              + option-value result-value
          :examples $ []
          :schema $ quote $ Fn (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |lowers-static-trait-methods)
            :code $ quote $ assert= 16 (test-static-option-result-methods)
            :tags $ #{} :core :unit :wasm
        'test-str-character-count $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-str-character-count () (&str:count "|A😀")
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-str-compare-eq $ %{} 'CodeEntry (:doc "|compare equal strings = 0")
          :code $ quote $ defwasm-export test-str-compare-eq () (&str:compare |abc |abc)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-str-compare-gt $ %{} 'CodeEntry (:doc "|compare abd > abc = 1")
          :code $ quote $ defwasm-export test-str-compare-gt () (&str:compare |abd |abc)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-str-compare-lt $ %{} 'CodeEntry (:doc "|compare abc < abd = -1")
          :code $ quote $ defwasm-export test-str-compare-lt () (&str:compare |abc |abd)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-str-concat $ %{} 'CodeEntry (:doc "|concat two strings and return character count")
          :code $ quote $ defwasm-export test-str-concat ()
            &str:count $ &str:concat |foo |bar
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-str-contains-false $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-str-contains-false () (&str:contains? |hello 10)
          :examples $ []
          :schema $ quote $ Fn (-> Bool)
        'test-str-contains-true $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-str-contains-true () (&str:contains? |hello 1)
          :examples $ []
          :schema $ quote $ Fn (-> Bool)
        'test-str-count $ %{} 'CodeEntry (:doc "|string character count")
          :code $ quote $ defwasm-export test-str-count () (&str:count |hello)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-str-empty-false $ %{} 'CodeEntry (:doc "|non-empty string has non-zero count")
          :code $ quote $ defwasm-export test-str-empty-false ()
            &= (&str:count |hi) 0
          :examples $ []
          :schema $ quote $ Fn (-> Bool)
        'test-str-empty-true $ %{} 'CodeEntry (:doc "|rest of 1-char string has 0 characters")
          :code $ quote $ defwasm-export test-str-empty-true ()
            &=
              &str:count $ &str:rest |a
              , 0
          :examples $ []
          :schema $ quote $ Fn (-> Bool)
        'test-str-escape $ %{} 'CodeEntry (:doc "|escape special chars")
          :code $ quote $ defwasm-export test-str-escape ()
            &str:count $ &str:escape |hello
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-str-find-index-found $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-str-find-index-found ()
            .unwrap-or (.find-index |hello |ell) -1
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-str-find-index-not-found $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-str-find-index-not-found ()
            .unwrap-or (.find-index |hello |xyz) -1
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-str-first $ %{} 'CodeEntry
          :doc "|非空字符串的首字符：hello 返回 h；通过 String.first 和 Option.unwrap 显式取值。"
          :code $ quote $ defwasm-export test-str-first ()
            .unwrap $ .first |hello
          :examples $ []
          :schema $ quote $ Fn (-> String)
          :tests $ [] $ %{} 'TestEntry (:name |checked-first-character)
            :code $ quote $ assert= |h (test-str-first)
            :tags $ #{} :core :wasm
        'test-str-generic-loop $ %{} 'CodeEntry
          :doc "|str converts a generic loop element on every iteration"
          :code $ quote $ defwasm-export test-str-generic-loop ()
            &str:compare
              join-items-str $ [] 5 6 7
              , |n567
          :examples $ []
          :schema $ quote $ Fn (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |converts-each-iteration)
            :code $ quote $ assert= 0 (test-str-generic-loop)
            :tags $ #{} :unit :wasm
        'test-str-includes-false $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-str-includes-false () (|hello .includes? |xyz)
          :examples $ []
          :schema $ quote $ Fn (-> Bool)
          :tests $ [] $ %{} 'TestEntry (:name |uses-typed-string-method)
            :code $ quote $ assert= false (|hello .includes? |xyz)
            :tags $ #{} :wasm
        'test-str-includes-true $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-str-includes-true () (|hello .includes? |ell)
          :examples $ []
          :schema $ quote $ Fn (-> Bool)
          :tests $ [] $ %{} 'TestEntry (:name |uses-typed-string-method)
            :code $ quote $ assert= true (|hello .includes? |ell)
            :tags $ #{} :wasm
        'test-str-nth $ %{} 'CodeEntry (:doc "|nth character at index 1 of hello is e")
          :code $ quote $ defwasm-export test-str-nth ()
            if
              =
                .unwrap $ &str:nth |hello 1
                , |e
              , 1 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-str-pad-left $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-str-pad-left ()
            &str:count $ &str:pad-left |hi 5 |-
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-str-pad-right $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-str-pad-right ()
            &str:count $ &str:pad-right |hi 5 |-
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-str-rest $ %{} 'CodeEntry (:doc "|rest of hello has 4 characters")
          :code $ quote $ defwasm-export test-str-rest ()
            &str:count $ &str:rest |hello
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-str-slice $ %{} 'CodeEntry (:doc "|slice 1..4 from abcde = 3 characters (bcd)")
          :code $ quote $ defwasm-export test-str-slice ()
            &str:count $ &str:slice |abcde 1 4
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-str-utf8-byte-count $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-str-utf8-byte-count () (&str:utf8-byte-count "|A😀")
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-string-compare-method $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-string-compare-method () (.compare |abc |abd)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-struct-container-hash $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-struct-container-hash ()
            let
                a $ Point :x 1 :y 2
                b $ Point :x 1 :y 2
                ma $ &{} :a a :b b
                mb $ &{} :b b :a a
                la $ [] a
                lb $ [] b
                sa $ #{} a
                sb $ #{} b
                oa $ Some a
                ob $ Some b
              if
                and
                  = (&hash ma) (&hash mb)
                  = (&hash la) (&hash lb)
                  = (&hash sa) (&hash sb)
                  = (&hash oa) (&hash ob)
                  = (&hash -0) (&hash 0)
                  =
                    .unwrap $ &map:get (&{} -1 8) -1
                    , 8
                , 1 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |definition-identity)
            :code $ quote $ assert= 1 (test-struct-container-hash)
            :tags $ #{} :struct-identity :unit :wasm
        'test-struct-contains-field $ %{} 'CodeEntry
          :doc "|验证 Struct 的类型化字段谓词：已声明的 Tag 字段存在，未声明字段不存在；返回 1 表示全部断言成立。"
          :code $ quote $ defwasm-export test-struct-contains-field ()
            let
                point $ Point :x 1 :y 2
              if
                and (point .contains-field? :x) (point .contains-field? :y)
                  not $ point .contains-field? :missing
                , 1 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |typed-field-predicate)
            :code $ quote $ assert= 1 (test-struct-contains-field)
            :tags $ #{} :unit :wasm
        'test-struct-edn-identity $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-struct-edn-identity ()
            let
                decoded $ try-parse-cirru-edn-as "|%{} :Point (:x 1) (:y 2)" Point
                expected $ Result :ok $ Point :x 1 :y 2
                other $ try-parse-cirru-edn-as "|%{} :Point (:x 1) (:y 2)" test-wasm.nominal/Point
                aliased $ try-parse-cirru-edn-as "|%{} :Point (:x 1) (:y 2)" nominal/Point
              if
                and
                  match decoded
                    (:ok value)
                      = value $ Point :x 1 :y 2
                    (:err _) false
                  = (&hash decoded) (&hash expected)
                  match other
                    (:ok value)
                      = value $ nominal/Point :x 1 :y 2
                    (:err _) false
                  not $ &= decoded other
                  &= other aliased
                , 1 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |definition-identity)
            :code $ quote $ assert= 1 (test-struct-edn-identity)
            :tags $ #{} :struct-identity :unit :wasm
        'test-struct-eq $ %{} 'CodeEntry (:doc "|struct definition equals source struct")
          :code $ quote $ defwasm-export test-struct-eq ()
            &let
              point $ Point :x 1 :y 2
              if
                &=
                  .unwrap $ &struct:definition point
                  , Point
                , 1 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-struct-field-order $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-struct-field-order ()
            let
                point $ Point :y
                  do (println |struct-order-y) 2
                  , :x $ do (println |struct-order-x) 1
              assert= 1 $ :x point
              assert= 2 $ :y point
              , 1
          :examples $ []
          :schema $ quote $ Fn (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |source-field-order)
            :code $ quote $ assert= 1 (test-struct-field-order)
            :tags $ #{} :struct-field-order :unit :wasm
        'test-struct-field-order-failure $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-struct-field-order-failure (flag)
            let
                point $ Point :y
                  do (println |struct-failure-y) (assert= flag 1) 2
                  , :x $ do (println |struct-failure-x) 1
              + (:x point) (:y point)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |source-failure-order)
            :code $ quote $ assert= 0
              try (test-struct-field-order-failure 0)
                fn (error) 0
            :tags $ #{} :struct-field-failure :unit
        'test-struct-field-order-forward $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-struct-field-order-forward ()
            let
                point $ Point :x
                  do (println |struct-order-x) 1
                  , :y $ do (println |struct-order-y) 2
              assert= 1 $ :x point
              assert= 2 $ :y point
              , 1
          :examples $ []
          :schema $ quote $ Fn (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |source-field-order)
            :code $ quote $ assert= 1 (test-struct-field-order-forward)
            :tags $ #{} :struct-field-order :unit :wasm
        'test-struct-field-tag $ %{} 'CodeEntry (:doc "|struct field-tag resolves by index")
          :code $ quote $ defwasm-export test-struct-field-tag ()
            &let
              point $ Point :x 1 :y 2
              if
                &= (&struct:field-tag point 0) :x
                , 1 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-struct-get-name $ %{} 'CodeEntry (:doc "|struct get-name returns struct tag")
          :code $ quote $ defwasm-export test-struct-get-name ()
            &let
              point $ Point :x 1 :y 2
              if
                &= (&struct:get-name point) :Point
                , 1 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-struct-hash $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-struct-hash ()
            let
                a $ NominalPayload :label (&str:concat |he |llo) :point $ Point :x 1 :y 2
                b $ NominalPayload :label (&str:concat |hel |lo) :point $ Point :x 1 :y 2
              if
                and (= a b)
                  = (&hash a) (&hash b)
                , 1 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |definition-identity)
            :code $ quote $ assert= 1 (test-struct-hash)
            :tags $ #{} :struct-identity :unit :wasm
        'test-struct-layout-identity $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-struct-layout-identity ()
            let
                point $ Point :x 1 :y 2
                different $ layout/Point :z 3
              if
                and
                  = (:x point) 1
                  = (:z different) 3
                  &=
                    .unwrap $ &map:get (&struct:to-map different) :z
                    , 3
                  = (&struct:get-name different) :Point
                  not $ .contains-field? different :x
                , 1 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |definition-identity)
            :code $ quote $ assert= 1 (test-struct-layout-identity)
            :tags $ #{} :struct-identity :unit :wasm
        'test-struct-map-key $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-struct-map-key ()
            let
                a $ Point :x 1 :y 2
                b $ Point :x 1 :y 2
                other $ nominal/Point :x 1 :y 2
                m $ &{} a 10 other 20
              if
                and
                  =
                    .unwrap $ &map:get m b
                    , 10
                  =
                    .unwrap $ &map:get m other
                    , 20
                , 1 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |definition-identity)
            :code $ quote $ assert= 1 (test-struct-map-key)
            :tags $ #{} :struct-identity :unit :wasm
        'test-struct-matches-true $ %{} 'CodeEntry (:doc "|struct:matches? returns true for same type")
          :code $ quote $ defwasm-export test-struct-matches-true ()
            &let
              a $ Point :x 1 :y 2
              &let
                b $ Point :x 3 :y 4
                if (&struct:matches? a b) 1 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-struct-nominal-equality $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-struct-nominal-equality ()
            let
                a $ Point :x 1 :y 2
                again $ Point :x 1 :y 2
                other $ nominal/Point :x 1 :y 2
              if
                and (= a again)
                  not $ &= a other
                , 1 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |definition-identity)
            :code $ quote $ assert= 1 (test-struct-nominal-equality)
            :tags $ #{} :struct-identity :unit :wasm
        'test-struct-sum $ %{} 'CodeEntry (:doc "|Struct create + field access")
          :code $ quote $ defwasm-export test-struct-sum (x y)
            &let
              p $ Point :x x :y y
              &+ (:x p) (:y p)
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'test-struct-to-map $ %{} 'CodeEntry (:doc "|struct to-map exposes field values by tag")
          :code $ quote $ defwasm-export test-struct-to-map ()
            &let
              point $ Point :x 1 :y 2
              &let
                m $ &struct:to-map point
                &+
                  .unwrap $ &map:get m :x
                  .unwrap $ &map:get m :y
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-tag-eq $ %{} 'CodeEntry (:doc "|Tag equality — same tags")
          :code $ quote $ defwasm-export test-tag-eq ()
            if (&= :ok :ok) 1 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-tag-neq $ %{} 'CodeEntry (:doc "|Tag inequality — different tags")
          :code $ quote $ defwasm-export test-tag-neq ()
            if (&= :ok :err) 1 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-to-pairs $ %{} 'CodeEntry (:doc "|to-pairs count")
          :code $ quote $ defwasm-export test-to-pairs ()
            &let
              ps $ to-pairs $ &{} :a 1 :b 2
              &+ (.len ps)
                .len $ .unwrap $ .first (.to-list ps)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-to-string-method-value $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-to-string-method-value (x) (x .to-string)
          :examples $ []
          :schema $ quote $ Fn Number (-> String)
          :tests $ [] $ %{} 'TestEntry (:name |preserves-runtime-number-text)
            :code $ quote $ do
              assert= |0.5 $ test-to-string-method-value 0.5
              assert= |0 $ test-to-string-method-value 0
              assert= |-0 $ test-to-string-method-value -0
              assert-type (test-to-string-method-value 0.5) (quote String)
            :tags $ #{} :core :wasm
        'test-to-string-number $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-to-string-number (x)
            if
              &= (to-string x) |42
              , 1 0
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |specializes-runtime-number)
            :code $ quote $ assert= 1 (test-to-string-number 42)
            :tags $ #{} :core :wasm
        'test-to-string-scalars $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export test-to-string-scalars ()
            if
              and
                &= (to-string false) |false
                &= (to-string true) |true
                &= (to-string |hello) |hello
                &= (to-string :ready) |ready
              , 1 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |preserves-scalar-text)
            :code $ quote $ assert= 1 (test-to-string-scalars)
            :tags $ #{} :core :wasm
        'test-turn-string-bool $ %{} 'CodeEntry (:doc "|验证 Bool 转文本在 WASM 与 native 中一致。")
          :code $ quote $ defwasm-export test-turn-string-bool ()
            &let (yes true)
              &let (no false)
                and
                  = (to-string yes) |true
                  = (to-string no) |false
          :examples $ []
          :schema $ quote $ Fn (-> Bool)
          :tests $ [] $ %{} 'TestEntry (:name |bool-text-parity)
            :code $ quote $ assert= true (test-turn-string-bool)
            :tags $ #{} :core :wasm
        'test-turn-string-number $ %{} 'CodeEntry (:doc "|验证整数和小数转文本在 WASM 与 native 中一致。")
          :code $ quote $ defwasm-export test-turn-string-number ()
            and
              = (to-string 42) |42
              = (to-string 1.5) |1.5
              = (to-string 1.5) |1.5
          :examples $ []
          :schema $ quote $ Fn (-> Bool)
          :tests $ [] $ %{} 'TestEntry (:name |number-text-parity)
            :code $ quote $ assert= true (test-turn-string-number)
            :tags $ #{} :core :wasm
        'test-turn-string-string $ %{} 'CodeEntry (:doc "|验证 String 转文本在 WASM 与 native 中一致。")
          :code $ quote $ defwasm-export test-turn-string-string ()
            and
              = (to-string |) |
              = (to-string |hello) |hello
          :examples $ []
          :schema $ quote $ Fn (-> Bool)
          :tests $ [] $ %{} 'TestEntry (:name |string-text-parity)
            :code $ quote $ assert= true (test-turn-string-string)
            :tags $ #{} :core :wasm
        'test-turn-string-tag $ %{} 'CodeEntry (:doc "|验证 Tag 转文本在 WASM 与 native 中一致。")
          :code $ quote $ defwasm-export test-turn-string-tag ()
            &let (name :wasm-name)
              = (to-string name) |wasm-name
          :examples $ []
          :schema $ quote $ Fn (-> Bool)
          :tests $ [] $ %{} 'TestEntry (:name |tag-text-parity)
            :code $ quote $ assert= true (test-turn-string-tag)
            :tags $ #{} :core :wasm
        'test-type-of-enum $ %{} 'CodeEntry (:doc "|type-of enum == :enum tag")
          :code $ quote $ defwasm-export test-type-of-enum ()
            if
              &=
                &type-of $ TestEnum :Pair 1 2
                , :enum
              , 1 0
          :examples $ []
          :schema $ quote $ Fn (-> Number) (:open :reflect)
        'test-type-of-list $ %{} 'CodeEntry (:doc "|type-of list == :list tag")
          :code $ quote $ defwasm-export test-type-of-list ()
            if
              &=
                &type-of $ [] 1 2 3
                , :list
              , 1 0
          :examples $ []
          :schema $ quote $ Fn (-> Number) (:open :reflect)
        'test-type-of-map $ %{} 'CodeEntry (:doc "|type-of map == :map tag")
          :code $ quote $ defwasm-export test-type-of-map ()
            if
              &=
                &type-of $ &{} :a 1
                , :map
              , 1 0
          :examples $ []
          :schema $ quote $ Fn (-> Number) (:open :reflect)
        'test-type-of-number $ %{} 'CodeEntry (:doc "|type-of number == :number tag")
          :code $ quote $ defwasm-export test-type-of-number ()
            if
              &= (&type-of 42) :number
              , 1 0
          :examples $ []
          :schema $ quote $ Fn (-> Number) (:open :reflect)
        'test-type-of-set $ %{} 'CodeEntry (:doc "|type-of set == :set tag")
          :code $ quote $ defwasm-export test-type-of-set ()
            if
              &=
                &type-of $ #{} 1 2
                , :set
              , 1 0
          :examples $ []
          :schema $ quote $ Fn (-> Number) (:open :reflect)
        'wasm-add-four $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export wasm-add-four (x)
            fn-type $ Fn Number $ -> Number
            + x 4
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'wasm-apply-after-shadow $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export wasm-apply-after-shadow (value f)
            let
                before $ f value
                f 7
              + before f
          :examples $ []
          :schema $ quote $ Fn Number
            Fn Number $ -> Number
            -> Number
        'wasm-apply-via-alias $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export wasm-apply-via-alias (value f)
            let
                g f
              g value
          :examples $ []
          :schema $ quote $ Fn Number
            Fn Number $ -> Number
            -> Number
        'wasm-ffi-add $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export wasm-ffi-add (a b) (&+ a b)
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'wasm-ffi-async-echo $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export wasm-ffi-async-echo (text) text
          :examples $ []
          :schema $ quote $ Fn String (-> String) (:async)
        'wasm-ffi-upcase $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export wasm-ffi-upcase (text) (host-string-upcase text)
          :examples $ []
          :schema $ quote $ Fn String (-> String)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns test-wasm.main
          :require (test-wasm.helper :as helper) (test-wasm.nominal :as nominal) (test-wasm.layout :as layout)
    'test-wasm.nominal $ %{} 'FileEntry
      :defs $ {} $ 'Point
        %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Point (:x Number) (:y Number)
          :examples $ []
          :schema $ quote StructDef
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns test-wasm.nominal
    'test-wasm.specialization-fail $ %{} 'FileEntry
      :defs $ {}
        'apply-one $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn apply-one (f) (f 1)
          :examples $ []
          :schema $ quote $ Fn
            Fn Number $ -> Number
            -> Number
        'escape-callback $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn escape-callback (f) f
          :examples $ []
          :schema $ quote $ Fn
            Fn Number $ -> Number
            -> $ Fn Number $ -> Number
        'recursive-callback $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn recursive-callback (n f)
            if (> n 0)
              recursive-callback (- n 1) f
              f n
          :examples $ []
          :schema $ quote $ Fn Number
            Fn Number $ -> Number
            -> Number
        'rest-callback $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn rest-callback (f & xs)
            f $ count xs
          :examples $ []
          :schema $ quote $ Fn
            Fn Number $ -> Number
            & Number
            -> Number
        'test-closure-escape $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn test-closure-escape ()
            escape-callback $ fn (x) (+ x 1)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-dynamic-closure-callee $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn test-dynamic-closure-callee ()
            let
                callee $ if true apply-one apply-one
              callee $ fn (x) (+ x 1)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-recursive-closure-specialization $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn test-recursive-closure-specialization ()
            recursive-callback 1 $ fn (x) (+ x 1)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-rest-closure-specialization $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn test-rest-closure-specialization ()
            rest-callback
              fn (x) (+ x 1)
              , 1 2
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'test-spread-closure-specialization $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn test-spread-closure-specialization ()
            rest-callback
              fn (x) (+ x 1)
              , & $ [] 1 2
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns test-wasm.specialization-fail
    'test-wasm.zzz-collision $ %{} 'FileEntry
      :defs $ {} $ 'point:score
        %{} 'CodeEntry (:doc |)
          :code $ quote $ defn point:score (self) -99
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns test-wasm.zzz-collision

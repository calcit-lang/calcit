
{}
  :about "|Machine-generated snapshot. Do not edit directly — changes will be overwritten. Use `calcit query` to inspect and `calcit edit`/`calcit tree` to modify. Run `calcit docs agents --contract` before mutations; use `--full` for first orientation or changed contract digest. Manual edits must follow format and schema conventions, then run `calcit edit format`."
  :package |bench-suite
  :entries $ {} $ :default
    {} (:init-fn 'bench-suite.main/main!) (:reload-fn 'bench-suite.main/reload!) (:target :native)
      :modules $ []
  :files $ {} $ 'bench-suite.main
    %{} 'FileEntry
      :defs $ {}
        'Expr $ %{} 'CodeEntry
          :code $ quote $ defenum Expr (:lit Number) (:add Expr Expr) (:mul Expr Expr) (:inc Expr)
          :schema $ quote EnumDef
        'Particle $ %{} 'CodeEntry
          :code $ quote $ defstruct Particle (:x Number) (:y Number) (:z Number) (:vx Number) (:vy Number) (:vz Number)
          :schema $ quote StructDef
        'adt-eval $ %{} 'CodeEntry
          :code $ quote $ defn adt-eval (depth)
            eval-expr $ build-expr depth 1
          :schema $ quote $ Fn Number (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |small)
            :code $ quote $ do
              assert= 1198 $ adt-eval 8
            :tags $ #{} :bench :unit
        'append-from-base $ %{} 'CodeEntry
          :code $ quote $ defn append-from-base (base n)
            loop
                i 0
                acc base
              if (>= i n) acc $ recur (+ i 1)
                .append acc $ + i 100
          :schema $ quote $ Fn (List Number) Number
            -> $ List Number
          :tests $ [] $ %{} 'TestEntry (:name |caller-immutability)
            :code $ quote $ let
                orig $ [] 10 20
                grown $ append-from-base orig 3
              assert= ([] 10 20) orig
              assert= ([] 10 20 100 101 102) grown
            :tags $ #{} :bench :unit
        'assoc-from-base $ %{} 'CodeEntry
          :code $ quote $ defn assoc-from-base (base n)
            loop
                i 0
                acc base
              if (>= i n) acc $ recur (+ i 1)
                .assoc acc i $ * i 10
          :schema $ quote $ Fn (Map Number Number) Number
            -> $ Map Number Number
          :tests $ [] $ %{} 'TestEntry (:name |map-caller-immutability)
            :code $ quote $ let
                orig $ {} $ 0 999
                updated $ assoc-from-base orig 3
              assert= (Some 999) (.get orig 0)
              assert= None $ .get orig 1
              assert= (Some 0) (.get updated 0)
              assert= (Some 20) (.get updated 2)
            :tags $ #{} :bench :unit
        'bench-all-checksum $ %{} 'CodeEntry
          :code $ quote $ defn bench-all-checksum ()
            let
                r1 $ fib-recursive 20
                r2 $ sum-loop 1000
                r3 $ adt-eval 8
                r4 $ struct-update 1000
                r5 $ list-pipeline 1000
                r6 $ map-aggregate 1000
              println |fib20: r1 |sum1k: r2 |adt8: r3 |struct1k: r4 |list1k: r5 |map1k: r6
              .rem (+ r1 r2 r3 r4 r5 r6) 1000000007
          :schema $ quote $ Fn (-> Number) (:features :io)
        'build-expr $ %{} 'CodeEntry
          :code $ quote $ defn build-expr (depth seed)
            cond
                <= depth 0
                Expr :lit $ + (.rem seed 7) 1
              (= (.rem depth 3) 0)
                Expr :add
                  build-expr (- depth 1)
                    + (* seed 2) 1
                  build-expr (- depth 1)
                    + (* seed 2) 2
              (= (.rem depth 3) 1)
                Expr :inc $ Expr :add
                  build-expr (- depth 1)
                    + (* seed 2) 1
                  build-expr (- depth 1)
                    + (* seed 2) 3
              true $ Expr :mul
                build-expr (- depth 1)
                  + (* seed 2) 1
                Expr :lit $ + (.rem seed 3) 1
          :schema $ quote $ Fn Number Number (-> Expr)
        'build-range-list $ %{} 'CodeEntry
          :code $ quote $ defn build-range-list (n)
            let
                init-list $ []
              loop
                  i 0
                  acc init-list
                if (>= i n) acc $ recur (+ i 1) (.append acc i)
          :schema $ quote $ Fn Number
            -> $ List Number
        'escaping-history $ %{} 'CodeEntry
          :code $ quote $ defn escaping-history (n)
            let
                init-acc $ []
                init-hist $ []
              loop
                  i 0
                  acc init-acc
                  hist init-hist
                if (>= i n) hist $ recur (+ i 1) (.append acc i) (.append hist acc)
          :schema $ quote $ Fn Number
            -> $ List $ List Number
          :tests $ [] $ %{} 'TestEntry (:name |snapshots-stay-distinct)
            :code $ quote $ let
                snaps $ escaping-history 3
                empty-row $ []
              assert=
                [] empty-row ([] 0) ([] 0 1)
                , snaps
            :tags $ #{} :bench :unit
        'eval-expr $ %{} 'CodeEntry
          :code $ quote $ defn eval-expr (expr)
            match expr
              (:lit v) v
              (:add a b)
                .rem
                  + (eval-expr a) (eval-expr b)
                  , 1000000007
              (:mul a b)
                .rem
                  * (eval-expr a) (eval-expr b)
                  , 1000000007
              (:inc a)
                .rem
                  + (eval-expr a) 1
                  , 1000000007
          :schema $ quote $ Fn Expr (-> Number)
        'fib-recursive $ %{} 'CodeEntry
          :code $ quote $ defn fib-recursive (n)
            if (< n 2) n $ +
              fib-recursive $ - n 1
              fib-recursive $ - n 2
          :schema $ quote $ Fn Number (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |small)
            :code $ quote $ do
              assert= 55 $ fib-recursive 10
              assert= 6765 $ fib-recursive 20
            :tags $ #{} :bench :unit
        'large-map-shared-fork $ %{} 'CodeEntry
          :code $ quote $ defn large-map-shared-fork (n)
            let
                init-map $ {}
                m0 $ loop
                    i 0
                    acc init-map
                  if (>= i n) acc $ recur (+ i 1)
                    .assoc acc (str |item- i) (* i 10)
                m1 $ .assoc (.dissoc m0 |item-5 |item-42) |item-5 7777 |item-extra 8888
              +
                .unwrap-or (.get m0 |item-5) -1
                .unwrap-or (.get m0 |item-42) -1
                .unwrap-or (.get m1 |item-5) -1
                .unwrap-or (.get m1 |item-42) -100
                .unwrap-or (.get m1 |item-extra) -1
                .len m0
                .len m1
          :schema $ quote $ Fn Number (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |shared-persistence)
            :code $ quote $ assert= 17195 (large-map-shared-fork 80)
            :tags $ #{} :bench :unit
        'large-set-ops $ %{} 'CodeEntry
          :code $ quote $ defn large-set-ops (n)
            let
                init-set $ #{}
                s0 $ loop
                    i 0
                    acc init-set
                  if (>= i n) acc $ recur (+ i 1)
                    .include acc $ str |el- i
                s1 $ .include (.exclude s0 |el-3 |el-55) |el-3 |el-extra
                inter $ .intersection s0 s1
                diff $ .difference s0 s1
              +
                if (.includes? s0 |el-55) 1000 0
                if (.includes? s1 |el-55) 2000 0
                if (.includes? s1 |el-extra) 400 0
                .len inter
                * (.len diff) 10
          :schema $ quote $ Fn Number (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |hash-set-persistence)
            :code $ quote $ assert= 1489 (large-set-ops 80)
            :tags $ #{} :bench :unit
        'list-pipeline $ %{} 'CodeEntry
          :code $ quote $ defn list-pipeline (n)
            let
                xs $ build-range-list n
                evens $ .filter xs $ fn (x)
                  = (.rem x 2) 0
                mapped $ .map evens $ fn (x)
                  + (* x 3) 1
              .fold mapped 0 $ fn (acc x)
                .rem (+ acc x) 1000000007
          :schema $ quote $ Fn Number (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |small)
            :code $ quote $ do
              assert= 749000 $ list-pipeline 1000
            :tags $ #{} :bench :unit
        'main! $ %{} 'CodeEntry
          :code $ quote $ defn main! ()
            measure-one |fib_recursive 2178309 $ fn () $ fib-recursive 32
            measure-one |sum_loop 999899587 $ fn () $ sum-loop 200000
            measure-one |adt_eval 66970 $ fn () $ adt-eval 14
            measure-one |struct_update 506498624 $ fn () $ struct-update 50000
            measure-one |list_pipeline 299980000 $ fn () $ list-pipeline 20000
            measure-one |map_aggregate 200010000 $ fn () $ map-aggregate 20000
            , &unit
          :schema $ quote $ Fn (-> Unit) (:features :io)
        'map-aggregate $ %{} 'CodeEntry
          :code $ quote $ defn map-aggregate (n)
            let
                init-map $ {}
                table $ loop
                    i 0
                    acc init-map
                  if (>= i n) acc $ let
                      k $ .rem (* i 17) 256
                      prev $ .unwrap-or (.get acc k) 0
                      next-val $ .rem (+ prev i 1) 1000000007
                    recur (+ i 1) (.assoc acc k next-val)
              loop
                  k 0
                  total 0
                if (>= k 256) total $ recur (+ k 1)
                  .rem
                    + total $ .unwrap-or (.get table k) 0
                    , 1000000007
          :schema $ quote $ Fn Number (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |small)
            :code $ quote $ do
              assert= 500500 $ map-aggregate 1000
            :tags $ #{} :bench :unit
        'map-large $ %{} 'CodeEntry
          :code $ quote $ defn map-large (n buckets)
            let
                init-map $ {}
                table $ loop
                    i 0
                    acc init-map
                  if (>= i n) acc $ let
                      k $ .rem (* i 4099) buckets
                      prev $ .unwrap-or (.get acc k) 0
                      next-val $ .rem (+ prev i 1) 1000000007
                    recur (+ i 1) (.assoc acc k next-val)
              loop
                  k 0
                  total 0
                if (>= k buckets) total $ recur (+ k 1)
                  .rem
                    + total $ .unwrap-or (.get table k) 0
                    , 1000000007
          :schema $ quote $ Fn Number Number (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |large-buckets)
            :code $ quote $ do
              assert= 180300 $ map-large 600 128
              assert= 500500 $ map-large 1000 512
            :tags $ #{} :bench :unit
        'measure-one $ %{} 'CodeEntry
          :code $ quote $ defn measure-one (name expected work)
            let
                warm $ work
              if (not= warm expected)
                raise $ str |checksum-mismatch: name |: warm |!= expected
                let
                    samples $ loop
                        i 0
                        acc $ []
                      if (>= i 5) acc $ let
                          t0 $ monotonic-time-ms
                          res $ work
                          dt $ - (monotonic-time-ms) t0
                        if (not= res expected)
                          raise $ str |checksum-mismatch: name |: res |!= expected
                          recur (+ i 1) (.append acc dt)
                    sorted $ .sort samples $ fn (a b)
                      if (< a b) -1 $ if (> a b) 1 0
                    med $ .unwrap-or (.get sorted 2) 0
                    mn $ .unwrap-or (.get sorted 0) 0
                    mx $ .unwrap-or (.get sorted 4) 0
                  println $ str |BENCH |: name |: med |: mn |: mx |: expected
                  , &unit
          :schema $ quote $ Fn String Number
            Fn $ -> Number
            -> Unit
            :features :io
        'patch-and-merge-loop $ %{} 'CodeEntry
          :code $ quote $ defn patch-and-merge-loop (base-xs base-m)
            let
                patched $ loop
                    i 0
                    xs base-xs
                  if
                    >= i $ .len xs
                    , xs $ recur (+ i 1)
                      .assoc xs i $ * (+ i 1) 100
                merged $ loop
                    i 0
                    m base-m
                  if (>= i 4) m $ recur (+ i 1)
                    .merge m $ {} $ i (+ i 10)
              +
                .unwrap-or (.get patched 0) 0
                .unwrap-or (.get patched 2) 0
                .unwrap-or (.get merged 0) 0
                .unwrap-or (.get merged 3) 0
          :schema $ quote $ Fn (List Number) (Map Number Number) (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |cow-caller-immutability)
            :code $ quote $ let
                orig-xs $ [] 1 2 3
                orig-m $ {} $ 0 999
                res $ patch-and-merge-loop orig-xs orig-m
              assert= ([] 1 2 3) orig-xs
              assert= (Some 999) (.get orig-m 0)
              assert= None $ .get orig-m 3
              assert= 423 res
            :tags $ #{} :bench :unit
        'reload! $ %{} 'CodeEntry
          :code $ quote $ defn reload! () &unit
          :schema $ quote $ Fn (-> Unit)
        'simultaneous-len-sum $ %{} 'CodeEntry
          :code $ quote $ defn simultaneous-len-sum (n)
            let
                init-acc $ []
              loop
                  i 0
                  acc init-acc
                  total 0
                if (>= i n) total $ recur (+ i 1) (.append acc i)
                  + total $ .len acc
          :schema $ quote $ Fn Number (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |reads-pre-mutation-len)
            :code $ quote $ assert= 6 (simultaneous-len-sum 4)
            :tags $ #{} :bench :unit
        'step-particle $ %{} 'CodeEntry
          :code $ quote $ defn step-particle (p i)
            let
                nx $ .rem
                  + (:x p) (:vx p) i
                  , 1000000007
                ny $ .rem
                  + (:y p) (:vy p) (* i 2)
                  , 1000000007
                nz $ .rem
                  + (:z p) (:vz p) (* i 3)
                  , 1000000007
                nvx $ .rem
                  + (:vx p) 1
                  , 97
                nvy $ .rem
                  + (:vy p) 3
                  , 89
                nvz $ .rem
                  + (:vz p) 5
                  , 83
              Particle :x nx :y ny :z nz :vx nvx :vy nvy :vz nvz
          :schema $ quote $ Fn Particle Number (-> Particle)
        'struct-update $ %{} 'CodeEntry
          :code $ quote $ defn struct-update (n)
            let
                init $ Particle :x 1 :y 2 :z 3 :vx 4 :vy 5 :vz 6
              loop
                  i 0
                  p init
                if (>= i n)
                  .rem
                    + (:x p) (:y p) (:z p)
                    , 1000000007
                  recur (+ i 1) (step-particle p i)
          :schema $ quote $ Fn Number (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |small)
            :code $ quote $ do
              assert= 3128822 $ struct-update 1000
            :tags $ #{} :bench :unit
        'sum-loop $ %{} 'CodeEntry
          :code $ quote $ defn sum-loop (n)
            loop
                i 0
                acc 0
              if (>= i n) acc $ recur (+ i 1)
                .rem
                  + acc (* i 3) 1
                  , 1000000007
          :schema $ quote $ Fn Number (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |small)
            :code $ quote $ do
              assert= 145 $ sum-loop 10
              assert= 1499500 $ sum-loop 1000
            :tags $ #{} :bench :unit
      :ns $ %{} 'NsEntry $ :code
        quote $ ns bench-suite.main

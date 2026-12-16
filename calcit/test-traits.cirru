
{}
  :about "|Machine-generated snapshot. Do not edit directly — changes will be overwritten. Use `calcit query` to inspect and `calcit edit`/`calcit tree` to modify. Run `calcit docs agents --contract` before mutations; use `--full` for first orientation or changed contract digest. Manual edits must follow format and schema conventions, then run `calcit edit format`."
  :package |test-traits
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'test-traits.main/main!) (:mode :native) (:reload-fn 'test-traits.main/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'test-traits.assoc $ %{} 'FileEntry
      :defs $ {}
        'Container $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait Container (:types Item)
            .first-item $ Fn Self $ -> Self::Item
          :examples $ []
          :schema $ quote Trait
        'GenericBox $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct GenericBox (:generics T) (:value T) (:impls Container)
          :examples $ []
          :schema $ quote StructDef
        'GenericBoxContainer $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl GenericBox Container
            :types $ Item T
            .first-item $ fn (self)
              hint-fn $ Fn (GenericBox T) (-> T) (:generics T)
              :value self
          :examples $ []
          :schema $ quote Impl
        'IntBox $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct IntBox (:value Number) (:impls Container)
          :examples $ []
          :schema $ quote StructDef
        'IntBoxContainer $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl IntBox Container
            :types $ Item Number
            .first-item $ fn (self)
              hint-fn $ Fn IntBox $ -> Number
              :value self
          :examples $ []
          :schema $ quote Impl
        'KeyValue $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait KeyValue (:types Key Value)
            .lookup $ Fn Self Self::Key $ -> (Option Self::Value)
          :examples $ []
          :schema $ quote Trait
        'NumberBag $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct NumberBag (:first Number) (:second Number) (:impls Iterable)
          :examples $ []
          :schema $ quote StructDef
        'NumberBagIterable $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl NumberBag Iterable
            :types $ Item Number
            .any? $ fn (self pred)
              hint-fn $ Fn NumberBag
                Fn Number (-> Bool) (:features :pass)
                -> Bool
              or
                pred $ :first self
                pred $ :second self
            .every? $ fn (self pred)
              hint-fn $ Fn NumberBag
                Fn Number (-> Bool) (:features :pass)
                -> Bool
              and
                pred $ :first self
                pred $ :second self
            .each $ fn (self f)
              hint-fn $ Fn NumberBag
                Fn Number (-> R) (:features :pass)
                -> Unit
                :generics R
              do
                f $ :first self
                f $ :second self
                , &unit
          :examples $ []
          :schema $ quote Impl
        'NumberBasket $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct NumberBasket
            :items $ List Number
            :impls Filterable Searchable
          :examples $ []
          :schema $ quote StructDef
        'NumberBasketFilterable $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl NumberBasket Filterable
            :types (Item Number) (Output NumberBasket)
            .filter $ fn (self pred)
              hint-fn $ Fn NumberBasket
                Fn Number (-> Bool) (:features :pass)
                -> NumberBasket
              NumberBasket :items $ &list:filter (:items self) pred
          :examples $ []
          :schema $ quote Impl
        'NumberBasketSearchable $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl NumberBasket Searchable
            :types $ Member Number
            .includes? $ fn (self target)
              hint-fn $ Fn NumberBasket Number $ -> Bool
              &list:includes? (:items self) target
          :examples $ []
          :schema $ quote Impl
        'NumberPair $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct NumberPair (:a Number) (:b Number) (:impls Sequence Lookup)
          :examples $ []
          :schema $ quote StructDef
        'NumberPairLookup $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl NumberPair Lookup
            :types (Key Number) (Value Number)
            .get $ fn (self k)
              hint-fn $ Fn NumberPair Number $ -> (Option Number)
              cond
                  &= k 0
                  Some $ :a self
                (&= k 1)
                  Some $ :b self
                true None
          :examples $ []
          :schema $ quote Impl
        'NumberPairSequence $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl NumberPair Sequence
            :types $ Item Number
            .first $ fn (self)
              hint-fn $ Fn NumberPair $ -> (Option Number)
              Some $ :a self
            .last $ fn (self)
              hint-fn $ Fn NumberPair $ -> (Option Number)
              Some $ :b self
            .nth $ fn (self i)
              hint-fn $ Fn NumberPair Number $ -> (Option Number)
              cond
                  &= i 0
                  Some $ :a self
                (&= i 1)
                  Some $ :b self
                true None
          :examples $ []
          :schema $ quote Impl
        'PairStore $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct PairStore (:k String) (:v Number) (:impls KeyValue)
          :examples $ []
          :schema $ quote StructDef
        'PairStoreKV $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl PairStore KeyValue
            :types (Key String) (Value Number)
            .lookup $ fn (self key)
              hint-fn $ Fn PairStore String $ -> (Option Number)
              if
                &= (:k self) key
                Some $ :v self
                , None
          :examples $ []
          :schema $ quote Impl
        'ScoreBoard $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct ScoreBoard
            :entries $ Map Tag Number
            :impls Lookup Updatable Associable Dissociable
          :examples $ []
          :schema $ quote StructDef
        'ScoreBoardAssociable $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl ScoreBoard Associable
            :types (Key Tag) (Value Number)
            .assoc $ fn (self k v)
              hint-fn $ Fn ScoreBoard Tag Number $ -> ScoreBoard
              ScoreBoard :entries $ &map:assoc (:entries self) k v
          :examples $ []
          :schema $ quote Impl
        'ScoreBoardDissociable $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl ScoreBoard Dissociable
            :types $ Key Tag
            .dissoc $ fn (self k)
              hint-fn $ Fn ScoreBoard Tag $ -> ScoreBoard
              ScoreBoard :entries $ &map:dissoc (:entries self) k
          :examples $ []
          :schema $ quote Impl
        'ScoreBoardLookup $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl ScoreBoard Lookup
            :types (Key Tag) (Value Number)
            .get $ fn (self k)
              hint-fn $ Fn ScoreBoard Tag $ -> (Option Number)
              &map:get (:entries self) k
          :examples $ []
          :schema $ quote Impl
        'ScoreBoardUpdatable $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl ScoreBoard Updatable
            :types (Key Tag) (Value Number)
            .update $ fn (self k f)
              hint-fn $ Fn ScoreBoard Tag
                Fn Number (-> Number) (:features :pass)
                -> ScoreBoard
              ScoreBoard :entries $ update (:entries self) k f
          :examples $ []
          :schema $ quote Impl
        'TaggedBox $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum TaggedBox (:text String) (:impls Lookup)
          :examples $ []
          :schema $ quote EnumDef
        'TaggedBoxLookup $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl TaggedBox Lookup
            :types (Key Number) (Value Number)
            .get $ fn (self k)
              hint-fn $ Fn TaggedBox Number $ -> (Option Number)
              if (&= k 0) (Some 42) None
          :examples $ []
          :schema $ quote Impl
        'TextBox $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct TextBox (:text String) (:impls Container)
          :examples $ []
          :schema $ quote StructDef
        'TextBoxContainer $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl TextBox Container
            :types $ Item String
            .first-item $ fn (self)
              hint-fn $ Fn TextBox $ -> String
              :text self
          :examples $ []
          :schema $ quote Impl
        'WrapBox $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct WrapBox (:generics T) (:value T) (:impls Mappable)
          :examples $ []
          :schema $ quote StructDef
        'WrapBoxMappable $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl WrapBox Mappable
            :types (Item T)
              (Mapped B) (WrapBox B)
            .map $ fn (self f)
              hint-fn $ Fn (WrapBox T)
                Fn T (-> B) (:features :pass)
                -> $ WrapBox B
                :generics T B
              WrapBox :value $ f $ :value self
          :examples $ []
          :schema $ quote Impl
        'assoc-core-associable-dissociable-suite $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn assoc-core-associable-dissociable-suite ()
            let
                board $ ScoreBoard :entries $ {} (:alice 10) (:bob 20)
                nums $ [] 4 8 15
                scores $ {} (:x 1) (:y 2)
                board2 $ assoc-via-facade board :carol 30
                board3 $ dissoc-via-facade board2 :alice
                nums2 $ assoc-via-facade nums 1 99
                nums3 $ dissoc-via-facade nums2 0
                scores2 $ assoc-via-facade scores :z 3
                scores3 $ dissoc-via-facade scores2 :x
                scores4 $ dissoc scores2 :x :y
              assert= (Some 30) (lookup-via-get board2 :carol)
              assert= None $ lookup-via-get board3 :alice
              assert= (Some 20) (lookup-via-get board3 :bob)
              assert= ([] 4 99 15) nums2
              assert= ([] 99 15) nums3
              assert= (Some 3) (lookup-via-get scores2 :z)
              assert= None $ lookup-via-get scores3 :x
              assert= (Some 2) (lookup-via-get scores3 :y)
              assert=
                {} $ :z 3
                , scores4
              , 1
          :examples $ []
          :schema $ quote $ Fn (-> Number)
          :tests $ [] $ %{} 'TestEntry
            :name |core-associable-dissociable-custom-struct-and-builtins
            :code $ quote $ assert= 1
              test-traits.assoc/assoc-core-associable-dissociable-suite
            :tags $ #{} :struct-origin-portable :unit
        'assoc-core-filter-search-suite $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn assoc-core-filter-search-suite ()
            let
                basket $ NumberBasket :items $ [] 1 2 3 4
                filtered $ filter-keep basket $ fn (n) (> n 2)
                nums $ [] 1 2 3 4
                tags $ #{} :a :b :c
                scores $ {} (:alice 90) (:bob 60)
              assert= ([] 3 4) (:items filtered)
              assert= ([] 2 4)
                filter-keep nums $ fn (n)
                  = 0 $ .rem n 2
              assert= (#{} :b)
                filter-keep tags $ fn (t) (= t :b)
              assert=
                {} $ :alice 90
                filter-keep scores $ fn (entry)
                  let[] (k v) entry $ > v 80
              assert= true $ search-has? basket 3
              assert= false $ search-has? basket 9
              assert= true $ search-has? nums 2
              assert= false $ search-has? nums 9
              assert= true $ search-has? tags :b
              assert= true $ search-has? scores 90
              assert= false $ search-has? scores 50
              assert= true $ search-has? |calcit-lang |lang
              assert= false $ search-has? |calcit-lang |xyz
              , 1
          :examples $ []
          :schema $ quote $ Fn (-> Number)
          :tests $ [] $ %{} 'TestEntry
            :name |core-filterable-searchable-custom-struct-and-builtins
            :code $ quote $ assert= 1 (test-traits.assoc/assoc-core-filter-search-suite)
            :tags $ #{} :struct-origin-portable :unit
        'assoc-core-iterable-suite $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn assoc-core-iterable-suite ()
            let
                bag $ NumberBag :first 4 :second 8
                nums $ [] 2 4 6
                tags $ #{} :a :b
                scores $ {} (:alice 90) (:bob 75)
              assert= true $ iter-has-match? bag $ fn (n) (> n 5)
              assert= false $ iter-has-match? bag $ fn (n) (> n 10)
              assert= true $ iter-all-match? bag $ fn (n) (> n 0)
              assert= false $ iter-all-match? bag $ fn (n) (> n 5)
              assert= true $ iter-has-match? nums $ fn (n) (> n 5)
              assert= true $ iter-all-match? nums $ fn (n) (> n 0)
              assert= true $ iter-has-match? tags $ fn (t) (= t :b)
              assert= false $ iter-all-match? tags $ fn (t) (= t :a)
              assert= true $ iter-has-match? scores $ fn (entry)
                let[] (k v) entry $ > v 80
              assert= true $ iter-all-match? scores $ fn (entry)
                let[] (k v) entry $ > v 50
              , 1
          :examples $ []
          :schema $ quote $ Fn (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |core-iterable-custom-struct-and-builtins)
            :code $ quote $ assert= 1 (test-traits.assoc/assoc-core-iterable-suite)
            :tags $ #{} :struct-origin-portable :unit
        'assoc-core-lookup-updatable-suite $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn assoc-core-lookup-updatable-suite ()
            let
                board $ ScoreBoard :entries $ {} (:alice 10) (:bob 20)
                nums $ [] 4 8 15
                scores $ {} (:x 1) (:y 2)
                board2 $ update-via-facade board :alice $ fn (n) (+ n 5)
                nums2 $ update-via-facade nums 1 $ fn (n) (+ n 2)
                scores2 $ update-via-facade scores :x inc
              assert= (Some 10) (lookup-via-get board :alice)
              assert= None $ lookup-via-get board :missing
              assert= (Some 15) (lookup-via-get board2 :alice)
              assert= (Some 8) (lookup-via-get nums 1)
              assert= (Some 10) (lookup-via-get nums2 1)
              assert= (Some 1) (lookup-via-get scores :x)
              assert= (Some 2) (lookup-via-get scores2 :x)
              assert= (Some |c) (lookup-via-get |calcit 0)
              , 1
          :examples $ []
          :schema $ quote $ Fn (-> Number)
          :tests $ [] $ %{} 'TestEntry
            :name |core-lookup-updatable-custom-struct-and-builtins
            :code $ quote $ assert= 1
              test-traits.assoc/assoc-core-lookup-updatable-suite
            :tags $ #{} :struct-origin-portable :unit
        'assoc-core-mappable-gat-suite $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn assoc-core-mappable-gat-suite ()
            let
                box-num $ WrapBox :value 10
                box-str $ map-via-facade box-num $ fn (n) (str |v: n)
                box-len $ map box-str $ fn (s) (count s)
                nums $ [] 1 2 3
                strs $ map-via-facade nums $ fn (n) (str |n: n)
                opt-some $ map-via-facade (Some 5)
                  fn (n) (str |o: n)
                opt-none $ map-via-facade
                  assert-type None $ Option Number
                  fn (n) (str |o: n)
                res-ok $ map-via-facade
                  assert-type (Result :ok 7) (Result Number String)
                  fn (n) (str |r: n)
                res-err $ map-via-facade
                  assert-type (Result :err |bad) (Result Number String)
                  fn (n) (str |r: n)
              assert-type box-str $ WrapBox String
              assert-type box-len $ WrapBox Number
              assert-type strs $ List String
              assert-type opt-some $ Option String
              assert-type opt-none $ Option String
              assert-type res-ok $ Result String String
              assert-type res-err $ Result String String
              assert= |v:10 $ :value box-str
              assert= 4 $ :value box-len
              assert= ([] |n:1 |n:2 |n:3) strs
              assert= (Some |o:5) opt-some
              assert= None opt-none
              assert= (Result :ok |r:7) res-ok
              assert= (Result :err |bad) res-err
              , 1
          :examples $ []
          :schema $ quote $ Fn (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |core-mappable-gat-custom-struct-and-builtins)
            :code $ quote $ assert= 1 (test-traits.assoc/assoc-core-mappable-gat-suite)
            :tags $ #{} :struct-origin-portable :unit
        'assoc-core-sequence-suite $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn assoc-core-sequence-suite ()
            let
                pair $ NumberPair :a 7 :b 9
                p-first $ seq-first-item pair
                p-last $ last pair
                p-nth $ nth pair 1
                p-get $ get pair 1
                box $ TaggedBox :text |hi
                b-get $ get box 0
                l-first $ seq-first-item $ [] 10 20
                s-first $ seq-first-item |hello
              assert-type p-first $ Option Number
              assert-type p-last $ Option Number
              assert-type p-nth $ Option Number
              assert-type p-get $ Option Number
              assert-type b-get $ Option Number
              assert-type l-first $ Option Number
              assert-type s-first $ Option String
              assert= (Some 7) p-first
              assert= (Some 9) p-last
              assert= (Some 9) p-nth
              assert= None $ nth pair 2
              assert= (Some 9) p-get
              assert= None $ get pair 2
              assert= (Some 42) b-get
              assert= None $ get box 1
              assert= (Some 10) l-first
              assert= (Some |h) s-first
              , 1
          :examples $ []
          :schema $ quote $ Fn (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |core-sequence-custom-struct-and-builtins)
            :code $ quote $ assert= 1 (test-traits.assoc/assoc-core-sequence-suite)
            :tags $ #{} :unit
        'assoc-generic-box-suite $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn assoc-generic-box-suite ()
            let
                gb $ GenericBox :value 99
                n2 $ take-first gb
              assert-type n2 Number
              assert= 99 n2
              , 1
          :examples $ []
          :schema $ quote $ Fn (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |assoc-types-generic-struct)
            :code $ quote $ assert= 1 (test-traits.assoc/assoc-generic-box-suite)
            :tags $ #{} :unit
        'assoc-portable-suite $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn assoc-portable-suite ()
            let
                ib $ IntBox :value 42
                tb $ TextBox :text |hello
                ps $ PairStore :k |alice :v 100
                n1 $ take-first ib
                s1 $ take-first tb
                opt1 $ wrap-first ib
                found $ fetch-key ps |alice
                missing $ fetch-key ps |bob
              assert-type n1 Number
              assert-type s1 String
              assert-type opt1 $ Option Number
              assert-type found $ Option Number
              assert= 42 n1
              assert= |hello s1
              assert= (Some 42) opt1
              assert= (Some 100) found
              assert= None missing
              , 1
          :examples $ []
          :schema $ quote $ Fn (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |assoc-types-portable-native-js-wasm)
            :code $ quote $ assert= 1 (test-traits.assoc/assoc-portable-suite)
            :tags $ #{} :struct-origin-portable :unit
        'assoc-via-facade $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn assoc-via-facade (coll k v) (assoc coll k v)
          :examples $ []
          :schema $ quote $ Fn T T::Key T::Value (-> T) (:generics T)
            :where $ T Associable
        'dissoc-via-facade $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn dissoc-via-facade (coll k) (dissoc coll k)
          :examples $ []
          :schema $ quote $ Fn T T::Key (-> T) (:generics T)
            :where $ T Dissociable
        'fetch-key $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn fetch-key (store k) (.lookup store k)
          :examples $ []
          :schema $ quote $ Fn T T::Key
            -> $ Option T::Value
            :generics T
            :where $ T KeyValue
        'filter-keep $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn filter-keep (coll pred) (filter coll pred)
          :examples $ []
          :schema $ quote $ Fn T
            Fn T::Item (-> Bool) (:features :pass)
            -> T::Output
            :generics T
            :where $ T Filterable
        'iter-all-match? $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn iter-all-match? (coll pred) (every? coll pred)
          :examples $ []
          :schema $ quote $ Fn T
            Fn T::Item (-> Bool) (:features :pass)
            -> Bool
            :generics T
            :where $ T Iterable
        'iter-has-match? $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn iter-has-match? (coll pred) (any? coll pred)
          :examples $ []
          :schema $ quote $ Fn T
            Fn T::Item (-> Bool) (:features :pass)
            -> Bool
            :generics T
            :where $ T Iterable
        'lookup-via-get $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn lookup-via-get (coll k) (get coll k)
          :examples $ []
          :schema $ quote $ Fn T T::Key
            -> $ Option T::Value
            :generics T
            :where $ T Lookup
        'map-via-facade $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn map-via-facade (coll f) (map coll f)
          :examples $ []
          :schema $ quote $ Fn C
            Fn C::Item (-> B) (:features :pass)
            -> $ C::Mapped B
            :generics C B
            :where $ C Mappable
        'search-has? $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn search-has? (coll target) (includes? coll target)
          :examples $ []
          :schema $ quote $ Fn T T::Member (-> Bool) (:generics T)
            :where $ T Searchable
        'seq-first-item $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn seq-first-item (s) (first s)
          :examples $ []
          :schema $ quote $ Fn T
            -> $ Option T::Item
            :generics T
            :where $ T Sequence
        'take-first $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn take-first (c) (.first-item c)
          :examples $ []
          :schema $ quote $ Fn T (-> T::Item) (:generics T)
            :where $ T Container
        'update-via-facade $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn update-via-facade (coll k f) (update coll k f)
          :examples $ []
          :schema $ quote $ Fn T T::Key
            Fn T::Value (-> T::Value) (:features :pass)
            -> T
            :generics T
            :where $ T Updatable
        'wrap-first $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn wrap-first (c)
            Some $ .first-item c
          :examples $ []
          :schema $ quote $ Fn T
            -> $ Option T::Item
            :generics T
            :where $ T Container
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns test-traits.assoc
    'test-traits.dyn $ %{} 'FileEntry
      :defs $ {}
        'Alert01 $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Alert01 (:msg String) (:impls BaseAlert AlertPlugin calcit.core/Show)
          :examples $ []
          :schema $ quote StructDef
        'Alert01Base $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Alert01 BaseAlert
            .kind $ fn (s)
              hint-fn $ Fn Alert01 $ -> String
              , |base-01
          :examples $ []
          :schema $ quote Impl
        'Alert01Impl $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Alert01 AlertPlugin
            .alert $ fn (s n)
              hint-fn $ Fn Alert01 Number $ -> String
              &str:concat (:msg s)
                &str:concat |: $ to-string n
          :examples $ []
          :schema $ quote Impl
        'Alert01Show $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Alert01 calcit.core/Show
            .show $ fn (s)
              hint-fn $ Fn Alert01 $ -> String
              &str:concat |S1: $ :msg s
          :examples $ []
          :schema $ quote Impl
        'Alert02 $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Alert02 (:code Number) (:impls BaseAlert AlertPlugin calcit.core/Show)
          :examples $ []
          :schema $ quote StructDef
        'Alert02Base $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Alert02 BaseAlert
            .kind $ fn (s)
              hint-fn $ Fn Alert02 $ -> String
              , |base-02
          :examples $ []
          :schema $ quote Impl
        'Alert02Impl $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Alert02 AlertPlugin
            .alert $ fn (s n)
              hint-fn $ Fn Alert02 Number $ -> String
              to-string $ &+ (:code s) n
          :examples $ []
          :schema $ quote Impl
        'Alert02Show $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Alert02 calcit.core/Show
            .show $ fn (s)
              hint-fn $ Fn Alert02 $ -> String
              &str:concat |S2: $ to-string $ :code s
          :examples $ []
          :schema $ quote Impl
        'Alert03 $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Alert03 (:flag Bool) (:impls calcit.core/Show)
          :examples $ []
          :schema $ quote StructDef
        'Alert03Show $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Alert03 calcit.core/Show
            .show $ fn (s)
              hint-fn $ Fn Alert03 $ -> String
              if (:flag s) |S3:on |S3:off
          :examples $ []
          :schema $ quote Impl
        'Alert04 $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Alert04 (:v Number) (:impls calcit.core/Show)
          :examples $ []
          :schema $ quote StructDef
        'Alert04Show $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Alert04 calcit.core/Show
            .show $ fn (s)
              hint-fn $ Fn Alert04 $ -> String
              &str:concat |S4: $ to-string $ :v s
          :examples $ []
          :schema $ quote Impl
        'Alert05 $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Alert05 (:v Number) (:impls calcit.core/Show)
          :examples $ []
          :schema $ quote StructDef
        'Alert05Show $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Alert05 calcit.core/Show
            .show $ fn (s)
              hint-fn $ Fn Alert05 $ -> String
              &str:concat |S5: $ to-string $ :v s
          :examples $ []
          :schema $ quote Impl
        'Alert06 $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Alert06 (:v Number) (:impls calcit.core/Show)
          :examples $ []
          :schema $ quote StructDef
        'Alert06Show $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Alert06 calcit.core/Show
            .show $ fn (s)
              hint-fn $ Fn Alert06 $ -> String
              &str:concat |S6: $ to-string $ :v s
          :examples $ []
          :schema $ quote Impl
        'Alert07 $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Alert07 (:v Number) (:impls calcit.core/Show)
          :examples $ []
          :schema $ quote StructDef
        'Alert07Show $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Alert07 calcit.core/Show
            .show $ fn (s)
              hint-fn $ Fn Alert07 $ -> String
              &str:concat |S7: $ to-string $ :v s
          :examples $ []
          :schema $ quote Impl
        'Alert08 $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Alert08 (:v Number) (:impls calcit.core/Show)
          :examples $ []
          :schema $ quote StructDef
        'Alert08Show $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Alert08 calcit.core/Show
            .show $ fn (s)
              hint-fn $ Fn Alert08 $ -> String
              &str:concat |S8: $ to-string $ :v s
          :examples $ []
          :schema $ quote Impl
        'Alert09 $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Alert09 (:v Number) (:impls calcit.core/Show)
          :examples $ []
          :schema $ quote StructDef
        'Alert09Show $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Alert09 calcit.core/Show
            .show $ fn (s)
              hint-fn $ Fn Alert09 $ -> String
              &str:concat |S9: $ to-string $ :v s
          :examples $ []
          :schema $ quote Impl
        'Alert10 $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Alert10 (:v Number) (:impls calcit.core/Show)
          :examples $ []
          :schema $ quote StructDef
        'Alert10Show $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Alert10 calcit.core/Show
            .show $ fn (s)
              hint-fn $ Fn Alert10 $ -> String
              &str:concat |S10: $ to-string $ :v s
          :examples $ []
          :schema $ quote Impl
        'AlertPlugin $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait AlertPlugin (requires BaseAlert)
            .alert $ Fn Self Number $ -> String
          :examples $ []
          :schema $ quote Trait
        'BaseAlert $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait BaseAlert
            .kind $ Fn Self $ -> String
          :examples $ []
          :schema $ quote Trait
        'dyn-plugin-suite $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn dyn-plugin-suite ()
            let
                shows $ assert-type
                  []
                    dyn:box (Alert01 :msg |hi) calcit.core/Show
                    dyn:box (Alert02 :code 2) calcit.core/Show
                    dyn:box (Alert03 :flag true) calcit.core/Show
                    dyn:box (Alert04 :v 4) calcit.core/Show
                    dyn:box (Alert05 :v 5) calcit.core/Show
                    dyn:box (Alert06 :v 6) calcit.core/Show
                    dyn:box (Alert07 :v 7) calcit.core/Show
                    dyn:box (Alert08 :v 8) calcit.core/Show
                    dyn:box (Alert09 :v 9) calcit.core/Show
                    dyn:box (Alert10 :v 10) calcit.core/Show
                  List $ Dyn Show
                rendered $ map shows $ fn (item) (.show item)
                plugins $ assert-type
                  {}
                    :first $ dyn:box (Alert01 :msg |warn) AlertPlugin
                    :second $ dyn:box (Alert02 :code 30) AlertPlugin
                  Map Tag $ Dyn AlertPlugin
                first-plugin $ .unwrap-or (.get plugins :first)
                  dyn:box (Alert01 :msg |fallback) AlertPlugin
                second-plugin $ .unwrap-or (.get plugins :second)
                  dyn:box (Alert01 :msg |fallback) AlertPlugin
              assert=
                [] |S1:hi |S2:2 |S3:on |S4:4 |S5:5 |S6:6 |S7:7 |S8:8 |S9:9 |S10:10
                , rendered
              assert= |base-01 $ .kind first-plugin
              assert= |base-02 $ read-base-kind second-plugin
              assert= |warn:5 $ .alert first-plugin 5
              assert= |35 $ .alert second-plugin 5
              assert= true $ &=
                dyn:box (Alert01 :msg |hi) calcit.core/Show
                &list:nth shows 0
              assert= false $ &=
                dyn:box (Alert01 :msg |no) calcit.core/Show
                &list:nth shows 0
              , 1
          :examples $ []
          :schema $ quote $ Fn (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |dyn-trait-ten-types-map-and-transitive-requires)
            :code $ quote $ assert= 1 (test-traits.dyn/dyn-plugin-suite)
            :tags $ #{} :struct-origin-portable :unit
        'read-base-kind $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn read-base-kind (x) (.kind x)
          :examples $ []
          :schema $ quote $ Fn T (-> String) (:generics T)
            :where $ T BaseAlert
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns test-traits.dyn
    'test-traits.external $ %{} 'FileEntry
      :defs $ {}
        'Counter $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Counter (:value Number) (:impls CounterOps Add)
          :examples $ []
          :schema $ quote StructDef
        'CounterAddImpl $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Counter Add (.add counter:add)
          :examples $ []
          :schema $ quote Impl
        'CounterOps $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait CounterOps
            .next $ Fn test-traits.external/Counter $ -> test-traits.external/Counter
          :examples $ [] $ quote CounterOps
          :schema $ quote Trait
        'CounterOpsImpl $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Counter CounterOps (.next counter:next)
          :examples $ []
          :schema $ quote Impl
        'SelfBindingBox $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct SelfBindingBox (:value Number) (:impls SelfBindingOps)
          :examples $ []
          :schema $ quote StructDef
        'SelfBindingBoxImpl $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl SelfBindingBox SelfBindingOps
            .describe $ fn (self)
              hint-fn $ Fn Self $ -> String
              , |box
            .identity $ fn (self)
              hint-fn $ Fn Self $ -> Self
              , self
            .pair $ fn (self)
              hint-fn $ Fn Self $ -> (List Self)
              [] self self
            .echo-self $ core/fn (self)
              hint-fn $ Fn Self $ -> Self
              , self
            .keep-self $ fn (self _other)
              hint-fn $ {}
                :args $ [] 'Self 'T
                :return 'Self
                |generics $ [] 'T
              , self
          :examples $ []
          :schema $ quote Impl
          :tests $ []
            %{} 'TestEntry (:name |self-receiver-describe)
              :code $ quote $ let
                  b $ SelfBindingBox :value 7
                assert= |box $ b .describe
              :tags $ #{} :trait :unit
            %{} 'TestEntry (:name |self-return-identity)
              :code $ quote $ let
                  b $ SelfBindingBox :value 7
                assert= b $ b .identity
              :tags $ #{} :trait :unit
            %{} 'TestEntry (:name |self-in-list)
              :code $ quote $ let
                  b $ SelfBindingBox :value 7
                assert= 2 $ count $ b .pair
              :tags $ #{} :trait :unit
            %{} 'TestEntry (:name |self-qualified-core-fn)
              :code $ quote $ let
                  b $ SelfBindingBox :value 7
                assert= b $ b .echo-self
              :tags $ #{} :trait :unit
            %{} 'TestEntry (:name |self-string-key-generics)
              :code $ quote $ let
                  b $ SelfBindingBox :value 7
                assert= b $ b .keep-self |ignored
              :tags $ #{} :trait :unit
        'SelfBindingOps $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait SelfBindingOps
            .describe $ Fn Self $ -> String
            .identity $ Fn Self $ -> Self
            .pair $ Fn Self $ -> (List Self)
            .echo-self $ Fn Self $ -> Self
            .keep-self $ Fn Self T (-> Self) (:generics T)
          :examples $ []
          :schema $ quote Trait
        'counter:add $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn counter:add (self other)
            Counter :value $ + (:value self) (:value other)
          :examples $ []
          :schema $ quote $ Fn Counter Counter (-> Counter)
        'counter:next $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn counter:next (self)
            Counter :value $ inc $ :value self
          :examples $ []
          :schema $ quote $ Fn Counter (-> Counter)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns test-traits.external
          :require $ calcit.core :as core
    'test-traits.identity $ %{} 'FileEntry
      :defs $ {}
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns test-traits.identity
    'test-traits.main $ %{} 'FileEntry
      :defs $ {}
        'AliasFirst $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum AliasFirst (:item Number) (:impls AliasFirstOps)
          :examples $ []
          :schema $ quote EnumDef
          :tests $ [] $ %{} 'TestEntry (:name |distinct-impl-alias-callables)
            :code $ quote $ let
                first-alias $ AliasFirst :item 0
                second-alias $ AliasSecond :item 0
              assert= 11 $ .read-value first-alias
              assert= 22 $ .read-value second-alias
              assert= 11 $ .read-value first-alias
              assert= 22 $ .read-value second-alias
            :tags $ #{} :impl-origin-portable :trait :unit
        'AliasFirstImpl $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl AliasFirst AliasFirstOps
            .read-value $ fn (self)
              hint-fn $ Fn AliasFirst $ -> Number
              , 11
          :examples $ []
          :schema $ quote Impl
        'AliasFirstOps $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait AliasFirstOps
            .read-value $ Fn Self $ -> Number
          :examples $ []
          :schema $ quote Trait
        'AliasGeneric $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum AliasGeneric (:item Number) (:impls AliasGenericOps)
          :examples $ []
          :schema $ quote EnumDef
          :tests $ [] $ %{} 'TestEntry (:name |distinct-impl-generic-callback-returns)
            :code $ quote $ let
                ordinary $ AliasFirst :item 0
                generic $ AliasGeneric :item 0
              assert= 11 $ .read-value ordinary
              assert= 42 $ .read-value generic alias-return-number
              assert= &unit $ .read-value generic alias-return-unit!
              assert= 11 $ .read-value ordinary
              assert= 42 $ .read-value generic alias-return-number
            :tags $ #{} :impl-origin-portable :trait :unit
        'AliasGenericImpl $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl AliasGeneric AliasGenericOps
            .read-value $ fn (self dispatch!)
              hint-fn $ Fn AliasGeneric
                Fn Number $ -> R
                -> R
                :generics R
              dispatch! 0
          :examples $ []
          :schema $ quote Impl
        'AliasGenericOps $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait AliasGenericOps
            .read-value $ Fn Self
              Fn Number $ -> R
              -> R
              :generics R
          :examples $ []
          :schema $ quote Trait
        'AliasSecond $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum AliasSecond (:item Number) (:impls AliasFirstOps)
          :examples $ []
          :schema $ quote EnumDef
        'AliasSecondImpl $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl AliasSecond AliasFirstOps
            .read-value $ fn (self)
              hint-fn $ Fn AliasSecond $ -> Number
              , 22
          :examples $ []
          :schema $ quote Impl
        'BoxCount $ %{} 'CodeEntry (:doc "|Struct with CountTraitA/CountTraitB")
          :code $ quote $ defstruct BoxCount (:n Number) (:impls CountTraitA CountTraitB)
          :examples $ []
          :schema $ quote StructDef
        'BoxCount-CountA $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl BoxCount CountTraitA
            .count $ fn (self)
              hint-fn $ Fn BoxCount $ -> Number
              , 11
          :examples $ []
          :schema $ quote Impl
        'BoxCount-CountB $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl BoxCount CountTraitB
            .count $ fn (self)
              hint-fn $ Fn BoxCount $ -> Number
              , 22
          :examples $ []
          :schema $ quote Impl
        'BoxZap $ %{} 'CodeEntry (:doc "|Struct with MyZapA/MyZapB")
          :code $ quote $ defstruct BoxZap (:name String) (:impls MyZapA MyZapB)
          :examples $ []
          :schema $ quote StructDef
        'BoxZap-MyZapA $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl BoxZap MyZapA (.zap myzap:a)
          :examples $ []
          :schema $ quote Impl
        'ChoiceContains $ %{} 'CodeEntry (:doc "|Enum with ContainsTraitA/ContainsTraitB")
          :code $ quote $ defenum ChoiceContains (:n Number) (:impls ContainsTraitA ContainsTraitB)
          :examples $ []
          :schema $ quote EnumDef
        'ChoiceContains-ContainsA $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl ChoiceContains ContainsTraitA
            .contains? $ fn (self _idx)
              hint-fn $ Fn ChoiceContains Number $ -> Bool
              , false
          :examples $ []
          :schema $ quote Impl
        'ChoiceContains-ContainsB $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl ChoiceContains ContainsTraitB
            .contains? $ fn (self _idx)
              hint-fn $ Fn ChoiceContains Number $ -> Bool
              , true
          :examples $ []
          :schema $ quote Impl
        'ContainsBox $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct ContainsBox (:value Tag) (:impls CustomContains)
          :examples $ []
          :schema $ quote StructDef
        'ContainsBoxImpl $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl ContainsBox CustomContains
            .contains? $ fn (self field) (&= field :virtual)
          :examples $ []
          :schema $ quote Impl
        'ContainsProbe $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum ContainsProbe (:item Number) (:impls ContainsProbeOps)
          :examples $ []
          :schema $ quote EnumDef
        'ContainsProbeImpl $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl ContainsProbe ContainsProbeOps
            .contains? $ fn (self key)
              hint-fn $ Fn ContainsProbe Number $ -> Number
              , 1
          :examples $ []
          :schema $ quote Impl
        'ContainsProbeOps $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait ContainsProbeOps
            .contains? $ Fn Self Number $ -> Number
          :examples $ []
          :schema $ quote Trait
        'ContainsTraitA $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait ContainsTraitA
            .contains? $ Fn Self Number $ -> Bool
          :examples $ []
          :schema $ quote Trait
        'ContainsTraitB $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait ContainsTraitB
            .contains? $ Fn Self Number $ -> Bool
          :examples $ []
          :schema $ quote Trait
        'CoreShowImpl $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Person0 calcit.core/Show (.show core-show:show)
          :examples $ []
          :schema $ quote Impl
        'CoreToStringImpl $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Person0 calcit.core/ToString (.to-string core-show:show)
          :examples $ []
          :schema $ quote Impl
        'CountTraitA $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait CountTraitA
            .count $ Fn Self $ -> Number
          :examples $ []
          :schema $ quote Trait
        'CountTraitB $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait CountTraitB
            .count $ Fn Self $ -> Number
          :examples $ []
          :schema $ quote Trait
        'CustomContains $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait CustomContains
            .contains? $ Fn Self Tag $ -> Bool
          :examples $ []
          :schema $ quote Trait
        'CustomFilter $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait CustomFilter
            .filter $ Fn Self
              Fn Number $ -> Bool
              -> $ List Number
          :examples $ []
          :schema $ quote Trait
        'CustomIncludes $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait CustomIncludes
            .includes? $ Fn Self Tag $ -> Bool
          :examples $ []
          :schema $ quote Trait
        'Demo0 $ %{} 'CodeEntry (:doc "|Enum prototype for tuple trait tests")
          :code $ quote $ defenum Demo (:demo Dynamic)
          :examples $ []
          :schema $ quote EnumDef
        'DemoBar $ %{} 'CodeEntry (:doc "|Enum with MyBar impls")
          :code $ quote $ defenum DemoBar (:demo Number) (:impls MyBar)
          :examples $ []
          :schema $ quote EnumDef
        'DemoZap $ %{} 'CodeEntry (:doc "|Enum with MyZapA/MyZapB")
          :code $ quote $ defenum DemoZap (:demo Number) (:impls MyZapA MyZapB)
          :examples $ []
          :schema $ quote EnumDef
          :tests $ [] $ %{} 'TestEntry
            :name |runtime-ambiguous-method-rejects-dynamic-shadowing
            :code $ quote $ let
                struct-val $ BoxCount :n 0
                enum-val $ ChoiceContains :n 0
                call-struct-count $ fn (x)
                  hint-fn $ Fn AnyStruct $ -> Number
                  .count x
                struct-err $ try
                  do (call-struct-count struct-val) |no-error
                  fn (msg) msg
              assert= true $ includes? struct-err "|ambiguous method"
              assert= true $ includes? struct-err |&trait-call
              assert= 11 $ &trait-call CountTraitA :count struct-val
              assert= 22 $ &trait-call CountTraitB :count struct-val
              assert= false $ &trait-call ContainsTraitA :contains? enum-val 0
              assert= true $ &trait-call ContainsTraitB :contains? enum-val 0
            :tags $ #{} :trait :unit
        'DemoZap-MyZapA $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl DemoZap MyZapA (.zap myzap:a)
          :examples $ []
          :schema $ quote Impl
        'DemoZap-MyZapB $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl DemoZap MyZapB (.zap myzap:b)
          :examples $ []
          :schema $ quote Impl
        'DemoZapA $ %{} 'CodeEntry (:doc "|Enum with MyZapA then MyZapB")
          :code $ quote $ defenum DemoZapA (:demo Number) (:impls MyZapA MyZapB)
          :examples $ []
          :schema $ quote EnumDef
        'DemoZapA-MyZapA $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl DemoZapA MyZapA (.zap myzap:a)
          :examples $ []
          :schema $ quote Impl
        'DemoZapA-MyZapB $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl DemoZapA MyZapB (.zap myzap:b)
          :examples $ []
          :schema $ quote Impl
        'DemoZapB $ %{} 'CodeEntry (:doc "|Enum with MyZapB then MyZapA")
          :code $ quote $ defenum DemoZapB (:demo Number) (:impls MyZapB MyZapA)
          :examples $ []
          :schema $ quote EnumDef
        'DemoZapB-MyZapA $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl DemoZapB MyZapA (.zap myzap:a)
          :examples $ []
          :schema $ quote Impl
        'DemoZapB-MyZapB $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl DemoZapB MyZapB (.zap myzap:b)
          :examples $ []
          :schema $ quote Impl
        'EmptyProbe $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum EmptyProbe (:item Number) (:impls EmptyProbeOps)
          :examples $ []
          :schema $ quote EnumDef
        'EmptyProbeImpl $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl EmptyProbe EmptyProbeOps
            .empty? $ fn (self)
              hint-fn $ Fn EmptyProbe $ -> Number
              , 1
          :examples $ []
          :schema $ quote Impl
        'EmptyProbeOps $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait EmptyProbeOps
            .empty? $ Fn Self $ -> Number
          :examples $ []
          :schema $ quote Trait
        'EmptyStructProbe $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct EmptyStructProbe
          :examples $ []
          :schema $ quote StructDef
        'FilterBox $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct FilterBox
            :items $ List Number
            :impls CustomFilter
          :examples $ []
          :schema $ quote StructDef
        'FilterBoxImpl $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl FilterBox CustomFilter
            .filter $ fn (self pred)
              filter (:items self) pred
          :examples $ []
          :schema $ quote Impl
        'Greeter $ %{} 'CodeEntry
          :doc "|Struct carrying both a required trait impl and its child"
          :code $ quote $ defstruct Greeter (:name String) (:impls Labeled Greeting)
          :examples $ []
          :schema $ quote StructDef
        'Greeting $ %{} 'CodeEntry (:doc "|Trait that requires Labeled")
          :code $ quote $ deftrait Greeting (requires Labeled)
            .greeting $ Fn Self $ -> String
          :examples $ []
          :schema $ quote Trait
          :tests $ []
            %{} 'TestEntry (:name |local-descriptor-call)
              :code $ quote $ let
                  descriptor Greeting
                  receiver $ Greeter :name |Ada
                assert= "|hello Ada" $ &trait-call descriptor :greeting receiver
              :tags $ #{} :trait-metadata :unit
            %{} 'TestEntry (:name |imported-descriptor-call)
              :code $ quote $ assert= |hello-from-metadata
                &trait-call metadata/GreetingAlias :greeting $ MetadataGreeter :name |Ada
              :tags $ #{} :trait-metadata :unit
        'GreetingImpl $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Greeter Greeting
            .greeting $ fn (g)
              if (&struct:matches? g Greeter)
                str "|hello " $ :name g
                raise "|GreetingImpl requires Greeter"
          :examples $ []
          :schema $ quote Impl
        'IncludesBox $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct IncludesBox (:value Tag) (:impls Searchable)
          :examples $ []
          :schema $ quote StructDef
        'IncludesBoxImpl $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl IncludesBox Searchable
            :types $ Member Tag
            .includes? $ fn (self target)
              hint-fn $ Fn IncludesBox Tag $ -> Bool
              = (:value self) target
          :examples $ []
          :schema $ quote Impl
        'IncludesProbe $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum IncludesProbe (:item Number) (:impls IncludesProbeOps)
          :examples $ []
          :schema $ quote EnumDef
        'IncludesProbeImpl $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl IncludesProbe IncludesProbeOps
            .includes? $ fn (self key)
              hint-fn $ Fn IncludesProbe Number $ -> Number
              , 1
          :examples $ []
          :schema $ quote Impl
        'IncludesProbeOps $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait IncludesProbeOps
            .includes? $ Fn Self Number $ -> Number
          :examples $ []
          :schema $ quote Trait
        'Labeled $ %{} 'CodeEntry (:doc "|Parent trait required by Greeting")
          :code $ quote $ deftrait Labeled
            .label $ Fn Self $ -> String
          :examples $ []
          :schema $ quote Trait
        'LabeledImpl $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Greeter Labeled
            .label $ fn (g)
              if (&struct:matches? g Greeter) (:name g) (raise "|LabeledImpl requires Greeter")
          :examples $ []
          :schema $ quote Impl
        'MetadataGreeter $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct MetadataGreeter (:name String) (:impls metadata/Greeting)
          :examples $ []
          :schema $ quote StructDef
        'MetadataGreetingImpl $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl MetadataGreeter metadata/Greeting
            .greeting $ fn (_value) |hello-from-metadata
          :examples $ []
          :schema $ quote Impl
        'MyBar $ %{} 'CodeEntry (:doc "|Trait for tuple override test")
          :code $ quote $ deftrait MyBar (.bar AnyFn)
          :examples $ []
          :schema $ quote Trait
        'MyBarImpl $ %{} 'CodeEntry (:doc "|Trait impl for tuple override test")
          :code $ quote $ defimpl Demo0 MyBar (.bar mybar:bar1)
          :examples $ []
          :schema $ quote Impl
        'MyBarImpl2 $ %{} 'CodeEntry (:doc "|Trait impl for tuple override test")
          :code $ quote $ defimpl DemoBar MyBar (.bar mybar:bar2)
          :examples $ []
          :schema $ quote Impl
        'MyFoo $ %{} 'CodeEntry (:doc "|Trait for deftrait test")
          :code $ quote $ deftrait MyFoo (.foo AnyFn)
          :examples $ []
          :schema $ quote Trait
        'MyFooImpl $ %{} 'CodeEntry (:doc "|Trait impl for deftrait test")
          :code $ quote $ defimpl Person0 MyFoo (.foo myfoo:foo)
          :examples $ []
          :schema $ quote Impl
        'MyFooImpl2 $ %{} 'CodeEntry (:doc "|Trait impl for second MyFoo struct")
          :code $ quote $ defimpl PersonFoo2 MyFoo (.foo myfoo:foo2)
          :examples $ []
          :schema $ quote Impl
        'MyZapA $ %{} 'CodeEntry (:doc "|Trait A for cross-trait method conflict test")
          :code $ quote $ deftrait MyZapA (.zap AnyFn)
          :examples $ []
          :schema $ quote Trait
        'MyZapAImpl $ %{} 'CodeEntry
          :doc "|Trait A impl for cross-trait method conflict test"
          :code $ quote $ defimpl Person0 MyZapA (.zap myzap:a)
          :examples $ []
          :schema $ quote Impl
        'MyZapB $ %{} 'CodeEntry (:doc "|Trait B for cross-trait method conflict test")
          :code $ quote $ deftrait MyZapB (.zap AnyFn)
          :examples $ []
          :schema $ quote Trait
        'MyZapBImpl $ %{} 'CodeEntry
          :doc "|Trait B impl for cross-trait method conflict test"
          :code $ quote $ defimpl BoxZap MyZapB (.zap myzap:b)
          :examples $ []
          :schema $ quote Impl
        'Person0 $ %{} 'CodeEntry (:doc "|Struct used in trait tests")
          :code $ quote $ defstruct Person0 (:name String) (:impls MyFoo calcit.core/Show calcit.core/ToString MyZapA)
          :examples $ []
          :schema $ quote StructDef
          :tests $ [] $ %{} 'TestEntry (:name |preserves-nominal-method-input-after-attachment)
            :code $ quote $ let
                foo-person $ Person0 :name |Alice
                foo2-person $ PersonFoo2 :name |Alice
              assert= "|foo Alice" $ .foo foo-person
              assert= |Person:Alice $ .show foo-person
              assert= "|foo2 Alice" $ .foo foo2-person
            :tags $ #{} :nominal-impl :trait :unit
        'PersonFoo2 $ %{} 'CodeEntry (:doc "|Struct with second MyFoo implementation")
          :code $ quote $ defstruct PersonFoo2 (:name String) (:impls MyFoo)
          :examples $ []
          :schema $ quote StructDef
        'RestBox $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct RestBox (:value Number) (:impls RestBoxOps)
          :examples $ []
          :schema $ quote StructDef
          :tests $ []
            %{} 'TestEntry (:name |direct-method)
              :code $ quote $ assert= 13
                .sum (RestBox :value 10) |numbers $ [] 1 2
              :tags $ #{} :unit
            %{} 'TestEntry (:name |explicit-no-rest)
              :code $ quote $ assert= 10
                &trait-call RestBoxOps :sum (RestBox :value 10) |numbers $ assert-type ([]) (List Number)
              :tags $ #{} :unit
            %{} 'TestEntry (:name |explicit-list)
              :code $ quote $ assert= 13
                explicit-rest-sum (RestBox :value 10) ([] 1 2)
              :tags $ #{} :unit
            %{} 'TestEntry (:name |explicit-empty-list)
              :code $ quote $ assert= 10
                explicit-rest-sum (RestBox :value 10) ([])
              :tags $ #{} :unit
            %{} 'TestEntry (:name |method-list)
              :code $ quote $ let
                  items $ [] 1 2
                assert= 13 $ .sum (RestBox :value 10) |numbers items
              :tags $ #{} :unit
            %{} 'TestEntry (:name |explicit-literal)
              :code $ quote $ assert= 13
                &trait-call RestBoxOps :sum (RestBox :value 10) |numbers $ [] 1 2
              :tags $ #{} :unit
            %{} 'TestEntry (:name |fixed-method-empty-spread)
              :code $ quote $ assert= 2
                &trait-call Countable :count ([] 1 2) & $ []
              :tags $ #{} :unit
            %{} 'TestEntry (:name |single-evaluation)
              :code $ quote $ let
                  calls $ ref 0
                  supply $ fn ()
                    hint-fn $ Fn $ -> (List Number)
                    swap! calls inc
                    [] 1 2
                assert= 13 $ &trait-call RestBoxOps :sum (RestBox :value 10) |numbers $ supply
                assert= 1 $ deref calls
              :tags $ #{} :unit
        'RestBoxImpl $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl RestBox RestBoxOps
            .sum $ fn (self label values)
              hint-fn $ Fn RestBox String (List Number) (-> Number)
              foldl values (:value self) &+
          :examples $ []
          :schema $ quote Impl
        'RestBoxOps $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait RestBoxOps
            .sum $ Fn test-traits.main/RestBox String (List Number) (-> Number)
          :examples $ []
          :schema $ quote Trait
        'ResultBox $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct ResultBox (:value Number) (:impls ResultBoxOps)
          :examples $ []
          :schema $ quote StructDef
          :tests $ []
            %{} 'TestEntry (:name |preserves-nested-method-result)
              :code $ quote $ let
                  box $ ResultBox :value 7
                assert= 7 $ .unwrap $ .find box |x
              :tags $ #{} :trait :unit
            %{} 'TestEntry (:name |preserves-local-method-result)
              :code $ quote $ let
                  box $ ResultBox :value 7
                  found $ .find box |x
                assert= 7 $ found .unwrap
              :tags $ #{} :trait :unit
        'ResultBoxImpl $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl ResultBox ResultBoxOps
            .find $ fn (self text)
              hint-fn $ Fn ResultBox String $ -> (Option Number)
              Some $ :value self
          :examples $ []
          :schema $ quote Impl
        'ResultBoxOps $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait ResultBoxOps
            .find $ Fn test-traits.main/ResultBox String $ -> (Option Number)
          :examples $ []
          :schema $ quote Trait
        'ReviewContains $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum ReviewContains (:item Number) (:impls ReviewContainsOps)
          :examples $ []
          :schema $ quote EnumDef
        'ReviewContainsImpl $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl ReviewContains ReviewContainsOps
            .contains? $ fn (self key)
              hint-fn $ Fn ReviewContains Number $ -> Bool
              , false
          :examples $ []
          :schema $ quote Impl
        'ReviewContainsOps $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait ReviewContainsOps
            .contains? $ Fn Self Number $ -> Bool
          :examples $ []
          :schema $ quote Trait
        'SelfFilter $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait SelfFilter
            .filter $ Fn Self
              Fn Number $ -> Bool
              -> Self
          :examples $ []
          :schema $ quote Trait
        'SelfFilterBox $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct SelfFilterBox
            :items $ List Number
            :impls Filterable
          :examples $ []
          :schema $ quote StructDef
        'SelfFilterBoxImpl $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl SelfFilterBox Filterable
            :types (Item Number) (Output SelfFilterBox)
            .filter $ fn (self pred)
              hint-fn $ Fn SelfFilterBox
                Fn Number (-> Bool) (:features :pass)
                -> SelfFilterBox
              SelfFilterBox :items $ &list:filter (:items self) pred
          :examples $ []
          :schema $ quote Impl
        'SelfInferredEnum $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum SelfInferredEnum (:num Number) (:impls SelfInferredOps)
          :examples $ []
          :schema $ quote EnumDef
        'SelfInferredEnumImpl $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl SelfInferredEnum SelfInferredOps
            .sum-xy $ fn (self)
              match self $
                :num n
                , n
            .shift-xy $ fn (self delta)
              match self $
                :num n
                SelfInferredEnum :num $ + n delta
          :examples $ []
          :schema $ quote Impl
        'SelfInferredOps $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait SelfInferredOps
            .sum-xy $ Fn Self $ -> Number
            .shift-xy $ Fn Self Number $ -> Self
          :examples $ []
          :schema $ quote Trait
        'SelfInferredPoint $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct SelfInferredPoint (:x Number) (:y Number) (:impls SelfInferredOps)
          :examples $ []
          :schema $ quote StructDef
          :tests $ [] $ %{} 'TestEntry (:name |infers-self-in-defimpl-inline-lambda)
            :code $ quote $ let
                p $ SelfInferredPoint :x 3 :y 4
                picked $ SelfInferredEnum :num 10
                shifted-choice $ .shift-xy picked 5
              assert= 7 $ .sum-xy p
              assert= (SelfInferredPoint :x 13 :y 14) (.shift-xy p 10)
              assert= 15 $ + 5 $ .sum-xy picked
              assert= (SelfInferredEnum :num 15) shifted-choice
            :tags $ #{} :trait :unit
        'SelfInferredPointImpl $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl SelfInferredPoint SelfInferredOps
            .sum-xy $ fn (self)
              + (:x self) (:y self)
            .shift-xy $ fn (self delta)
              SelfInferredPoint :x
                + (:x self) delta
                , :y $ + (:y self) delta
          :examples $ []
          :schema $ quote Impl
        'TagKeyProbe $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum TagKeyProbe (:item Tag) (:impls CustomContains)
          :examples $ []
          :schema $ quote EnumDef
        'TagKeyProbeImpl $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl TagKeyProbe CustomContains
            .contains? $ fn (self key) (&= key :virtual)
          :examples $ []
          :schema $ quote Impl
        'add-with-trait $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn add-with-trait (a b) (a .add b)
          :examples $ []
          :schema $ quote $ Fn T T (-> T) (:generics T)
            :where $ T Add
          :tests $ []
            %{} 'TestEntry (:name |dispatches-number-and-string)
              :code $ quote $ do
                assert= 3 $ add-with-trait 1 2
                assert= |ab $ add-with-trait |a |b
              :tags $ #{} :trait :unit
            %{} 'TestEntry (:name |dispatches-custom-add)
              :code $ quote $ let
                  a $ test-traits.external/Counter :value 2
                  b $ test-traits.external/Counter :value 3
                  summed $ add-with-trait a b
                assert= 5 $ :value summed
              :tags $ #{} :trait :unit
        'alias-return-number $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn alias-return-number (value)
            hint-fn $ Fn Number $ -> Number
            + value 42
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'alias-return-unit! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn alias-return-unit! (value)
            hint-fn $ Fn Number $ -> Unit
            assert= 0 value
          :examples $ []
          :schema $ quote $ Fn Number (-> Unit)
        'compare-with-trait $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn compare-with-trait (a b) (a .compare b)
          :examples $ []
          :schema $ quote $ Fn T T (-> Number) (:generics T)
            :where $ T Compare
        'contains-with-trait? $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn contains-with-trait? (x k) (x .contains? k)
          :examples $ []
          :schema $ quote $ Fn T K (-> Bool) (:generics T K)
            :where $ T Contains
        'core-show:show $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn core-show:show (p)
            str |Person: $ :name p
          :examples $ []
          :schema $ quote $ Fn Person0 (-> String)
        'count-with-trait $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn count-with-trait (x) (x .count)
          :examples $ []
          :schema $ quote $ Fn T (-> Number) (:generics T)
            :where $ T Countable
        'describe-greeting $ %{} 'CodeEntry
          :doc "|A Greeting bound also proves the required Labeled methods"
          :code $ quote $ defn describe-greeting (x)
            str (x .greeting) "| / " $ x .label
          :examples $ []
          :schema $ quote $ Fn T (-> String) (:generics T)
            :where $ T Greeting
          :tests $ [] $ %{} 'TestEntry (:name |qualified-trait-receiver)
            :code $ quote $ assert=
              describe-greeting $ Greeter :name |Ada
              , "|hello Ada / Ada"
            :tags $ #{} :trait-bound :unit
        'explicit-core-contains? $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn explicit-core-contains? (value key) (&trait-call Contains :contains? value key)
          :examples $ []
          :schema $ quote $ Fn T Number (-> Bool) (:generics T)
            :where $ T Contains
        'explicit-rest-sum $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn explicit-rest-sum (box items) (&trait-call RestBoxOps :sum box |numbers items)
          :examples $ []
          :schema $ quote $ Fn RestBox (List Number) (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () (&init-builtin-impls!) (println "|Testing built-in traits...")
            ; Test Debug trait - all types should have it
            test-debug-trait
            ; Test deftrait macro
            test-deftrait
            ; Test impl precedence order
            test-impl-precedence-order
            test-enum-impl-precedence-order
            test-cross-trait-method-conflict
            test-explicit-trait-call
            ; Test Eq trait
            test-eq-trait
            ; Test Compare trait
            test-compare-trait
            test-bit-shifts
            ; Test Add trait
            test-add-trait
            ; Test Len/Empty traits
            test-collection-traits
            ; Test Option/Result Mappable
            test-option-result-map
            ; Test assert-traits
            test-assert-trait
            ; Test requires between ordinary traits
            test-trait-requires
            source-impl/test-source-defimpl
            assert= true $ test-qualified-contains-boundary
            println "|All trait tests passed!"
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
          :tests $ [] $ %{} 'TestEntry (:name |builtin-initialization-returns-unit)
            :code $ quote $
              fn ()
                hint-fn $ Fn (-> Unit) (:open :reflect)
                let
                    initial-result $ &init-builtin-impls!
                    repeated-result $ &init-builtin-impls!
                    enum-empty? $ fn (value)
                      hint-fn $ Fn JsonValue $ -> Bool
                      empty? value
                  assert= &unit initial-result
                  assert= &unit repeated-result
                  assert= :unit $ &type-of initial-result
                  assert= :unit $ &type-of repeated-result
                  assert= false $ enum-empty? $ JsonValue :null
                  assert= 3 $ count $ [] 1 2 3
                , &unit
            :tags $ #{} :builtin-init-unit :unit
        'mybar:bar1 $ %{} 'CodeEntry (:doc "|method implementation for MyBarImpl/:bar")
          :code $ quote $ defn mybar:bar1 (_x) |bar1
          :examples $ []
          :schema $ quote $ Fn T (-> String) (:generics T)
          :tests $ [] $ %{} 'TestEntry (:name |preserves-concrete-result)
            :code $ quote $
              fn ()
                hint-fn $ Fn (-> Unit) (:open :reflect)
                let
                    actual $ mybar:bar1 &unit
                  assert= |bar1 actual
                  assert= :string $ &type-of actual
                , &unit
            :tags $ #{} :result-contract-2386 :trait
        'mybar:bar2 $ %{} 'CodeEntry (:doc "|method implementation for MyBarImpl2/:bar")
          :code $ quote $ defn mybar:bar2 (_x) |bar2
          :examples $ []
          :schema $ quote $ Fn T (-> String) (:generics T)
          :tests $ [] $ %{} 'TestEntry (:name |preserves-concrete-result)
            :code $ quote $
              fn ()
                hint-fn $ Fn (-> Unit) (:open :reflect)
                let
                    actual $ mybar:bar2 &unit
                  assert= |bar2 actual
                  assert= :string $ &type-of actual
                , &unit
            :tags $ #{} :result-contract-2386 :trait
        'myfoo:foo $ %{} 'CodeEntry (:doc "|method implementation for MyFoo/:foo")
          :code $ quote $ defn myfoo:foo (p)
            str "|foo " $ :name p
          :examples $ []
          :schema $ quote $ Fn Person0 (-> String)
        'myfoo:foo2 $ %{} 'CodeEntry (:doc "|method implementation for MyFooImpl2/:foo")
          :code $ quote $ defn myfoo:foo2 (p)
            str "|foo2 " $ :name p
          :examples $ []
          :schema $ quote $ Fn PersonFoo2 (-> String)
        'myzap:a $ %{} 'CodeEntry (:doc "|method implementation for MyZapA/:zap")
          :code $ quote $ defn myzap:a (_x) |zapA
          :examples $ []
          :schema $ quote $ Fn T (-> String) (:generics T)
          :tests $ [] $ %{} 'TestEntry (:name |preserves-concrete-result)
            :code $ quote $
              fn ()
                hint-fn $ Fn (-> Unit) (:open :reflect)
                let
                    actual $ myzap:a &unit
                  assert= |zapA actual
                  assert= :string $ &type-of actual
                , &unit
            :tags $ #{} :result-contract-2386 :trait
        'myzap:b $ %{} 'CodeEntry (:doc "|method implementation for MyZapB/:zap")
          :code $ quote $ defn myzap:b (_x) |zapB
          :examples $ []
          :schema $ quote $ Fn T (-> String) (:generics T)
          :tests $ [] $ %{} 'TestEntry (:name |preserves-concrete-result)
            :code $ quote $
              fn ()
                hint-fn $ Fn (-> Unit) (:open :reflect)
                let
                    actual $ myzap:b &unit
                  assert= |zapB actual
                  assert= :string $ &type-of actual
                , &unit
            :tags $ #{} :result-contract-2386 :trait
        'retain-trait-metadata $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn retain-trait-metadata ()
            let
                descriptors $ [] Greeting
                descriptor $ &list:nth descriptors 0
                forward-metadata $ fn (value)
                  hint-fn $ Fn Trait $ -> Trait
                  , value
              forward-metadata $ identity descriptor
          :examples $ []
          :schema $ quote $ Fn (-> Trait)
          :tests $ [] $ %{} 'TestEntry (:name |descriptor-storage)
            :code $ quote $
              fn ()
                hint-fn $ Fn (-> Unit) (:open :reflect)
                let
                    descriptor $ retain-trait-metadata
                  assert= :trait $ &type-of descriptor
                  assert= Greeting descriptor
                , &unit
            :tags $ #{} :trait-metadata :unit
        'test-add-trait $ %{} 'CodeEntry (:doc "|Test Add trait")
          :code $ quote $ defn test-add-trait () (println "|Testing Add trait...") (; Number addition)
            assert= 3 $ + 1 2
            assert= 10 $ + 1 2 3 4
            ; String concatenation $ using str
            assert= "|hello world" $ str-spaced |hello |world
            ; List concatenation
            assert= ([] 1 2 3 4)
              &list:concat ([] 1 2) ([] 3 4)
            assert= ([] 1 2)
              .append ([] 1) 2
            assert= 3 $ add-with-trait 1 2
            assert= |ab $ add-with-trait |a |b
            let
                a $ test-traits.external/Counter :value 2
                b $ test-traits.external/Counter :value 3
              assert= 5 $ :value $ add-with-trait a b
            println "|  Add trait: ✓"
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
        'test-assert-trait $ %{} 'CodeEntry (:doc "|Test assert-traits")
          :code $ quote $ defn test-assert-trait () (println "|Testing assert-traits...")
            let
                x 1
                xs $ [] 1 2 3
                m $ {} (:a 1) (:b 2)
                st $ #{} 1 2 3
                s |hello
                opt $ Some 1
                p $ Person0 :name |Alice
                flag true
                keyword :demo
                nothing &unit
              assert= x $ assert-traits x calcit.core/Debug
              assert= x $ assert-traits x calcit.core/Debug calcit.core/Eq
              assert= xs $ assert-traits xs calcit.core/Mappable
              assert= xs $ assert-traits xs calcit.core/Mappable calcit.core/Debug
              assert= m $ assert-traits m calcit.core/Mappable
              assert= m $ assert-traits m calcit.core/Mappable calcit.core/Debug
              assert= st $ assert-traits st calcit.core/Mappable
              assert= st $ assert-traits st calcit.core/Mappable calcit.core/Debug
              assert= s $ assert-traits s calcit.core/Debug
              assert= s $ assert-traits s calcit.core/Debug calcit.core/Eq
              assert= opt $ assert-traits opt calcit.core/Mappable
              assert= p $ assert-traits p MyFoo
              ; Structs satisfy the built-in Debug trait through the shared struct impls.
              assert= p $ assert-traits p calcit.core/Debug
              ; Person0 has no implementation of the unrelated MyBar trait.
              ; A same-named method from MyZapA must not satisfy the distinct MyZapB trait.
              assert= p $ assert-traits p MyZapA
              assert= flag $ assert-traits flag calcit.core/Debug calcit.core/Eq
              assert= keyword $ assert-traits keyword calcit.core/Debug calcit.core/Eq
              assert= nothing $ assert-traits nothing calcit.core/Debug calcit.core/Eq
            println "|  assert-traits: ✓"
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
        'test-bit-shifts $ %{} 'CodeEntry
          :doc "|Shift counts use their low five bits on every backend"
          :code $ quote $ defn test-bit-shifts ()
            assert= 4 $ bit-shl 1 2
            assert= 1 $ bit-shl 1 32
            assert= 2 $ bit-shl 1 33
            assert= -2147483648 $ bit-shl 1 31
            assert= -2147483648 $ bit-shl 1 -1
            assert= 2 $ bit-shr 8 2
            assert= 8 $ bit-shr 8 32
            assert= -4 $ bit-shr -8 1
            assert= -1 $ bit-shr -8 -1
            assert= 0 $ bit-shr 5 100
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'test-collection-traits $ %{} 'CodeEntry (:doc "|Test Len/Empty/Contains traits for collections")
          :code $ quote $ defn test-collection-traits () (println "|Testing Collection traits (Len, Empty)...") (; Len trait)
            assert= 0 $ count $ []
            assert= 3 $ count $ [] 1 2 3
            assert= 5 $ count |hello
            assert= 2 $ count $ {} (:a 1) (:b 2)
            assert= 3 $ count $ #{} 1 2 3
            ; Empty trait
            assert= true $ empty? $ []
            assert= false $ empty? $ [] 1
            assert= true $ empty? $ {}
            assert= false $ empty? $ {} (:a 1)
            assert= true $ empty? $ #{}
            assert= false $ empty? $ #{} 1
            assert= false $ empty? ||
            assert= false $ empty? |hello
            ; Contains trait
            assert= true $ contains? ([] 1 2 3) 2
            assert= false $ contains? ([] 1 2 3) 4
            assert= true $ contains?
              {} $ :a 1
              , :a
            assert= false $ contains?
              {} $ :a 1
              , :b
            assert= true $ contains? (#{} 1 2 3) 2
            assert= false $ contains? (#{} 1 2 3) 4
            let
                xs $ [] 1 2 3
                m $ {} $ :a 1
                s $ #{} 1 2
                text |abc
                enum_value $ Some 1
                struct_value $ Person0 :name |A
              assert= 3 $ count-with-trait xs
              assert= 1 $ count-with-trait m
              assert= 2 $ count-with-trait s
              assert= 3 $ count-with-trait text
              assert= 2 $ count-with-trait enum_value
              assert= 1 $ count-with-trait struct_value
              assert= true $ contains-with-trait? enum_value 1
              assert= true $ contains-with-trait? struct_value :name
              assert-traits xs Countable
              ; Map and Set left the Contains trait in 0.29.0; the prefix "`contains?`" still accepts them.
              assert-traits m Countable
              assert-traits s Countable
              assert-traits text Countable
              assert-traits enum_value Countable Contains
              assert-traits struct_value Countable Contains
            println "|  Collection traits: ✓"
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
          :tests $ []
            %{} 'TestEntry (:name |empty-receiver-effects-once)
              :code $ quote $ let
                  seen $ ref 0
                assert= false $ empty? $ do
                  reset! seen $ &+ (deref seen) 1
                  , None
                assert= false $ empty? $ do
                  reset! seen $ &+ (deref seen) 1
                  Result :ok 0
                assert= 2 $ deref seen
                assert= true $ throws? $ empty?
                  do
                    reset! seen $ &+ (deref seen) 1
                    raise |empty-input-error
                assert= 3 $ deref seen
              :tags $ #{} :empty-dispatch-boundary :trait :unit
            %{} 'TestEntry (:name |empty-rejects-non-bool-and-nil)
              :code $ quote $ let
                  from-open $ fn (value)
                    hint-fn $ Fn Dynamic (-> Bool) (:open :reflect)
                    empty? value
                assert= true $ from-open $ []
                assert= true $ throws? $ from-open (EmptyProbe :item 1)
                assert= true $ throws? $ from-open &unit
              :tags $ #{} :empty-dispatch-boundary :trait :unit
            %{} 'TestEntry (:name |contains-rejects-non-bool-and-open-key)
              :code $ quote $ let
                  has-open-index $ fn (value key)
                    hint-fn $ Fn Dynamic Dynamic (-> Bool) (:open :reflect)
                    contains? value key
                  from-open $ fn (value key)
                    hint-fn $ Fn Dynamic Dynamic (-> Bool) (:open :reflect)
                    contains? value key
                assert= true $ from-open
                  {} $ :a 1
                  , :a
                assert= true $ throws? $ from-open (ContainsProbe :item 1) 0
                assert= true $ throws? $ has-open-index (Some 1) |bad-key
                assert= true $ throws? $ from-open &unit 0
              :tags $ #{} :contains-dispatch-boundary :trait :unit
            %{} 'TestEntry (:name |contains-keeps-argument-errors)
              :code $ quote $ let
                  seen $ ref 0
                assert= true $ throws? $ contains?
                  do
                    reset! seen $ &+ (deref seen) 1
                    raise |contains-receiver-error
                  do
                    reset! seen $ &+ (deref seen) 10
                    , 0
                assert= 1 $ deref seen
                assert= true $ throws? $ contains?
                  do
                    reset! seen $ &+ (deref seen) 1
                    Some 1
                  do
                    reset! seen $ &+ (deref seen) 10
                    raise |contains-key-error
                assert= 12 $ deref seen
              :tags $ #{} :contains-dispatch-boundary :trait :unit
            %{} 'TestEntry (:name |contains-keeps-open-enum-impl)
              :code $ quote $ let
                  via-explicit $ fn (value)
                    hint-fn $ Fn ReviewContains $ -> Bool
                    &trait-call ReviewContainsOps :contains? value 0
                  via-public $ fn (value)
                    hint-fn $ Fn ReviewContains $ -> Bool
                    contains? value 0
                assert= false $ &trait-call ReviewContainsOps :contains? (ReviewContains :item 1) 0
                assert= false $ via-explicit $ ReviewContains :item 1
                assert= false $ via-public $ ReviewContains :item 1
              :tags $ #{} :contains-dispatch-boundary :trait :unit
            %{} 'TestEntry (:name |struct-empty-and-count-share-semantics)
              :code $ quote $ let
                  empty-value $ EmptyStructProbe
                  filled-value $ Person0 :name |Ada
                assert= 0 $ count empty-value
                assert= 0 $ &trait-call Countable :count empty-value
                assert= true $ .empty? empty-value
                assert= true $ empty? empty-value
                assert= 1 $ count filled-value
                assert= 1 $ &trait-call Countable :count filled-value
                assert= false $ .empty? filled-value
                assert= false $ empty? filled-value
              :tags $ #{} :struct-empty-input-evidence :unit
            %{} 'TestEntry (:name |struct-empty-evaluates-receiver-once)
              :code $ quote $ let
                  check-empty $ fn (value)
                    hint-fn $ Fn AnyStruct $ -> Bool
                    empty? $ do (println |struct-empty-receiver) value
                assert= true $ check-empty $ EmptyStructProbe
                assert= false $ check-empty $ Person0 :name |Ada
              :tags $ #{} :struct-empty-input-evidence :unit
            %{} 'TestEntry (:name |contains-field-and-index-bounds)
              :code $ quote $ let
                  p $ Person0 :name |Ada
                  e $ Demo0 :demo 1
                  has-field? $ fn (v k)
                    hint-fn $ Fn T Tag (-> Bool) (:generics T)
                      :where $ T ContainsField
                    .contains-field? v k
                  has-index? $ fn (v idx)
                    hint-fn $ Fn T Number (-> Bool) (:generics T)
                      :where $ T ContainsIndex
                    .contains-index? v idx
                assert-traits p Countable Contains ContainsField
                assert-traits e Countable Contains ContainsIndex
                assert= true $ has-field? p :name
                assert= false $ has-field? p :missing
                assert= true $ has-index? e 0
                assert= false $ has-index? e 9
              :tags $ #{} :trait :unit
            %{} 'TestEntry (:name |public-predicate-contracts)
              :code $ quote $ let
                  box $ ContainsBox :value :real
                  tagged $ TagKeyProbe :item :real
                assert= true $ contains? tagged :virtual
                assert= false $ contains? tagged :real
                assert= true $ contains? box :virtual
                assert= false $ contains? box :value
                assert= false $ empty? $ [] 1
                assert= true $ contains? ([] 40 50) 1
                assert= false $ contains? ([] 40 50) 50
                assert= true $ contains? |abc 2
                assert= true $ contains?
                  {} $ :a 1
                  , :a
                assert= true $ contains? (#{} :a :b) :b
              :tags $ #{} :predicate-receiver :trait :unit
            %{} 'TestEntry (:name |boxed-predicate-receiver)
              :code $ quote $ let
                  receiver $ dyn:box (ContainsBox :value :real) CustomContains
                assert= true $ contains? receiver :virtual
                assert= false $ contains? receiver :value
              :tags $ #{} :boxed-predicate-receiver :trait :unit
            %{} 'TestEntry (:name |predicate-alias-and-literal-spread)
              :code $ quote $ let
                  pred contains?
                  person $ Person0 :name |Ada
                assert= true $ pred person :name
                assert= false $ pred person :missing
                assert= true $ empty? & $ [] ([])
                assert= true $ contains? & $ [] person :name
              :tags $ #{} :predicate-call-forms :trait :unit
            %{} 'TestEntry (:name |custom-filter-and-includes-contracts)
              :code $ quote $ let
                  box $ FilterBox :items $ [] 1 2 3 4
                  filtered $ .filter box $ fn (n) (> n 2)
                  boxed-filter $ dyn:box box CustomFilter
                  self-box $ SelfFilterBox :items $ [] 1 2 3 4
                  self-filtered $ filter self-box $ fn (n) (> n 2)
                  ibox $ IncludesBox :value :real
                assert-type filtered $ List Number
                assert= ([] 3 4) filtered
                assert= ([] 3 4)
                  .filter boxed-filter $ fn (n) (> n 2)
                assert-type self-filtered SelfFilterBox
                assert=
                  SelfFilterBox :items $ [] 3 4
                  , self-filtered
                assert= true $ includes? ibox :real
                assert= false $ includes? ibox :other
              :tags $ #{} :trait :traversal-receiver :unit
            %{} 'TestEntry
              :name |traversal-preserves-contracts-counts-and-effects
              :code $ quote $ let
                  calls $ ref 0
                  bump! $ fn (ok)
                    hint-fn $ Fn Bool (-> Bool) (:features :state)
                    reset! calls $ &+ (deref calls) 1
                    , ok
                  homog $ assert-type ([] 2 4) (Tuple Number Number)
                assert= false $ any? ([])
                  fn (_x) (bump! true)
                assert= true $ every? ([])
                  fn (_x) (bump! false)
                assert= &unit $ each ([])
                  fn (_x) (bump! true)
                assert= ([])
                  filter ([])
                    fn (_x) (bump! true)
                assert= false $ includes? ([]) :x
                assert= 0 $ deref calls
                assert= true $ any? ([] 1 2 3)
                  fn (x)
                    bump! $ > x 0
                assert= 1 $ deref calls
                reset! calls 0
                assert= false $ every? (#{} 1 2 3)
                  fn (x)
                    bump! $ > x 10
                assert= 1 $ deref calls
                reset! calls 0
                assert= &unit $ each
                  {} (:a 1) (:b 2)
                  fn (pair)
                    let[] (_k v) pair $ bump! $ > v 0
                assert= 2 $ deref calls
                assert= true $ any?
                  {} (:a 1) (:b 2)
                  fn (pair)
                    let[] (_k v) pair $ > v 1
                assert= false $ every?
                  {} (:a 1) (:b 2)
                  fn (pair)
                    let[] (_k v) pair $ > v 1
                assert= ([] 2 4)
                  filter ([] 2 4)
                    fn (x) (> x 0)
                assert= true $ every? homog $ fn (x) (> x 0)
                assert= true $ includes? homog 2
                assert= true $ includes? |abc |b
                assert= false $ includes? |abc |z
              :tags $ #{} :trait :traversal-receiver :unit
            %{} 'TestEntry (:name |traversal-alias-and-literal-spread)
              :code $ quote $ let
                  a any?
                  ev every?
                  ea each
                  flt filter
                  inc? includes?
                  box $ SelfFilterBox :items $ [] 1 2 3
                  ibox $ IncludesBox :value :ok
                assert= true $ a ([] 1 2)
                  fn (x) (> x 1)
                assert= true $ ev (#{} 2 4)
                  fn (x) (> x 1)
                assert= &unit $ ea
                  {} $ :a 1
                  fn (_pair) &unit
                assert=
                  SelfFilterBox :items $ [] 2 3
                  flt box $ fn (x) (> x 1)
                assert= true $ inc? ibox :ok
                assert= true $ any? & $ [] ([] 1 2)
                  fn (x)
                    hint-fn $ Fn Number $ -> Bool
                    > x 1
                assert= true $ every? & $ [] ([] 2 3)
                  fn (x)
                    hint-fn $ Fn Number $ -> Bool
                    > x 1
                assert= &unit $ each & $ [] ([] 1 2)
                  fn (_x) &unit
                assert= ([] 2 3)
                  filter & $ [] ([] 1 2 3)
                    fn (x)
                      hint-fn $ Fn Number $ -> Bool
                      > x 1
                assert= true $ includes? & $ [] ibox :ok
              :tags $ #{} :trait :traversal-receiver :unit
        'test-compare-trait $ %{} 'CodeEntry (:doc "|Test Compare trait")
          :code $ quote $ defn test-compare-trait () (println "|Testing Compare trait...") (; Number comparison)
            assert= true $ < 1 2
            assert= true $ > 2 1
            assert= true $ <= 1 1
            assert= true $ >= 2 2
            ; String comparison $ lexicographic
            assert= -1 $ &compare |apple |banana
            assert= 1 $ &compare |zebra |apple
            ; composite values compare by their elements, never by display text
            assert= -1 $ &compare ([] 2) ([] 10)
            assert= 1 $ &compare ([] 10) ([] 2)
            assert= 0 $ &compare ([] 1 2) ([] 1 2)
            assert= -1 $ &compare ([]) ([] 0)
            assert= -1 $ &compare ([] 1) ([] 1 0)
            assert= -1 $ &compare ([] 1 2) ([] 1 3)
            assert= -1 $ &compare
              [] $ [] 2
              [] $ [] 10
            assert= -1 $ &compare (#{} 2 3) (#{} 2 3 4)
            assert= -1 $ &compare (#{} 2 3) (#{} 2 10)
            assert= 1 $ &compare (#{} 10 3) (#{} 2 4)
            assert= 0 $ &compare (#{} 3 2) (#{} 2 3)
            assert= -1 $ &compare
              {} $ :a 2
              {} $ :a 10
            assert= -1 $ &compare
              {} $ :a 1
              {} (:a 1) (:b 1)
            assert= 1 $ &compare
              {} $ :b 1
              {} $ :a 1
            assert= 0 $ &compare
              {} (:a 1) (:b 2)
              {} (:b 2) (:a 1)
            do
              assert= -1 $ .compare 1 2
              assert= 0 $ .compare 2 2
              assert= 1 $ .compare 3 2
              assert= -1 $ .compare |apple |banana
              assert= 1 $ .compare |zebra |apple
              assert= -1 $ compare-with-trait 1 2
              assert= -1 $ compare-with-trait |a |b
              assert-traits 1 Compare
              assert-traits |a Compare
            println "|  Compare trait: ✓"
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
        'test-cross-trait-method-conflict $ %{} 'CodeEntry (:doc "|Test method conflict across traits")
          :code $ quote $ defn test-cross-trait-method-conflict () (println "|Testing cross-trait method conflict...")
            let
                pa $ BoxZap :name |Alice
                ta $ DemoZapA :demo 1
                tb $ DemoZapB :demo 1
              assert-traits pa MyZapA MyZapB
              assert-traits ta MyZapA MyZapB
              assert-traits tb MyZapA MyZapB
              assert= |zapB $ &trait-call MyZapB :zap pa
              assert= |zapA $ &trait-call MyZapA :zap pa
              assert= |zapB $ &trait-call MyZapB :zap ta
              assert= |zapA $ &trait-call MyZapA :zap tb
            println "|  cross-trait conflict: ✓"
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
        'test-debug-trait $ %{} 'CodeEntry (:doc "||Test Debug trait for built-in types")
          :code $ quote $ defn test-debug-trait () (println "|Testing Debug trait...") (; All built-in types should be debuggable)
            assert= |true $ str true
            assert= |false $ str false
            do
              assert= |42 $ str 42
              let
                  n 42
                assert= |42 $ n .debug
            assert= |hello $ str |hello
            assert= |:tag $ str :tag
            assert= "|([] 1 2 3)" $ str $ [] 1 2 3
            assert= "|({} (:a 1))" $ str $ {} (:a 1)
            ; assert= "|(#{} 1 2)" $ str $ #{} 1 2
            let
                p $ Person0 :name |Alice
              assert-traits p calcit.core/Show
              assert= |Person:Alice $ p .show
            println "|  Debug trait: ✓"
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
        'test-deftrait $ %{} 'CodeEntry (:doc "|Test deftrait macro")
          :code $ quote $ defn test-deftrait () (println "|Testing deftrait macro...")
            assert= :trait $ &type-of MyFoo
            let
                p $ Person0 :name |Alice
              assert= "|foo Alice" $ p .foo
              println "|  deftrait: ✓"
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io) (:open :reflect)
          :tests $ []
            %{} 'TestEntry (:name |computed-method-metadata-evaluates-once)
              :code $ quote $
                fn ()
                  hint-fn $ Fn (-> Unit) (:open :reflect)
                  let
                      calls $ ref 0
                      signature $ fn () (swap! calls inc)
                        quote $ :: 'Fn $ {}
                          :args $ [] 'Number
                          :return 'Number
                      built $ &trait::new :ComputedSignature $ []
                        [] :value $ signature
                    assert= :trait $ &type-of built
                    assert= 1 @calls
                  , &unit
              :tags $ #{} :trait :unit
            %{} 'TestEntry (:name |accepts-external-field-pair)
              :code $ quote $ assert= false
                throws-at-expansion? $ deftrait Host $ :icons 'Dynamic
            %{} 'TestEntry (:name |rejects-nested-field-pair)
              :code $ quote $ assert= true
                throws-at-expansion? $ deftrait Host $
                  :icons 'Dynamic
        'test-enum-impl-precedence-order $ %{} 'CodeEntry (:doc "|Test enum impl precedence order")
          :code $ quote $ defn test-enum-impl-precedence-order () (println "|Testing enum impl precedence order...")
            let
                t $ DemoBar :demo 1
              assert-traits t MyBar
              assert= |bar2 $ t .bar
            println "|  tuple precedence: ✓"
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
        'test-eq-trait $ %{} 'CodeEntry (:doc "|Test Eq trait")
          :code $ quote $ defn test-eq-trait () (println "|Testing Eq trait...") (; Value equality)
            assert= true $ = 1 1
            assert= true $ = |hello |hello
            assert= true $ = :tag :tag
            assert= true $ = ([] 1 2) ([] 1 2)
            assert= true $ =
              {} $ :a 1
              {} $ :a 1
            ; Inequality
            assert= false $ = 1 2
            assert= false $ = |hello |world
            assert= false $ = ([] 1 2) ([] 1 2 3)
            println "|  Eq trait: ✓"
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
        'test-explicit-trait-call $ %{} 'CodeEntry (:doc "|Test explicit trait-call for disambiguation")
          :code $ quote $ defn test-explicit-trait-call () (println "|Testing explicit trait-call...")
            let
                p $ BoxZap :name |Alice
              assert-traits p MyZapA MyZapB
              ; strict dispatch requires the nominal trait origin to be explicit
              assert= |zapB $ &trait-call MyZapB :zap p
              ; "`&trait-call`" selects by trait, bypassing "`.method`" ambiguity
              assert= |zapA $ &trait-call MyZapA :zap p
              assert= |zapB $ &trait-call MyZapB :zap p
            let
                p $ Person0 :name |Bob
                call-zap-b $ fn (x)
                  hint-fn $ Fn AnyStruct (-> Dynamic) (:open :reflect)
                  &trait-call MyZapB :zap x
              assert= |zapA $ &trait-call MyZapA :zap p
            let
                xs $ [] 1 2 3
                flag true
              assert= 3 $ &trait-call calcit.core/Countable :count xs
              assert= |true $ &trait-call calcit.core/Debug :debug flag
              assert= true $ &trait-call calcit.core/Eq :eq? flag true
            let
                t $ DemoZap :demo 1
              assert-traits t MyZapA MyZapB
              assert= |zapB $ &trait-call MyZapB :zap t
              assert= |zapA $ &trait-call MyZapA :zap t
              assert= |zapB $ &trait-call MyZapB :zap t
            println "|  explicit trait-call: ✓"
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
          :tests $ []
            %{} 'TestEntry (:name |count-with-proven-list)
              :code $ quote $ assert= 2
                &trait-call calcit.core/Countable :count $ [] 1 2
              :tags $ #{} :trait :unit
            %{} 'TestEntry (:name |preserves-declared-generic-bound)
              :code $ quote $ let
                  count-items $ fn (x)
                    hint-fn $ Fn T (-> Number) (:generics T)
                      :where $ T Countable
                    &trait-call calcit.core/Countable :count x
                assert= 2 $ count-items $ [] 1 2
              :tags $ #{} :trait :unit
            %{} 'TestEntry (:name |preserves-concrete-result)
              :code $ quote $
                fn ()
                  hint-fn $ Fn (-> Unit) (:open :reflect)
                  let
                      actual $ test-explicit-trait-call
                    assert= &unit actual
                    assert= :unit $ &type-of actual
                  , &unit
              :tags $ #{} :result-contract-2386 :trait
            %{} 'TestEntry (:name |nominal-enum-constructor-retains-impl)
              :code $ quote $ assert= |bar2
                &trait-call MyBar :bar $ DemoBar :demo $ do (println |nominal-enum-direct-payload) 1
              :tags $ #{} :impl-origin-portable :nominal-proc-evidence :trait
            %{} 'TestEntry (:name |nominal-enum-binding-retains-trait-origins)
              :code $ quote $ let
                  value $ DemoZapA :demo $ do (println |nominal-enum-bound-payload) 1
                assert= |zapA $ &trait-call MyZapA :zap value
                assert= |zapB $ &trait-call MyZapB :zap value
              :tags $ #{} :impl-origin-portable :nominal-proc-evidence :trait
            %{} 'TestEntry (:name |core-number-range)
              :code $ quote $ do
                assert= true $ &trait-call Contains :contains? (Some 1) 0
                assert= true $ &trait-call Contains :contains? (Some 1) -0
                assert= true $ &trait-call Contains :contains? (Some 1) 1.5
                assert= false $ &trait-call Contains :contains? (Some 1) 2
                assert= false $ &trait-call Contains :contains? (Some 1) -1
                assert= false $ &trait-call Contains :contains? (Some 1) (/ 1 0)
                assert= false $ &trait-call Contains :contains? (Some 1) (/ -1 0)
                assert= false $ &trait-call Contains :contains? (Some 1) (sqrt -1)
              :tags $ #{} :explicit-trait-identity-2342 :impl-origin-portable
            %{} 'TestEntry (:name |core-family-helper)
              :code $ quote $ do
                assert= true $ explicit-core-contains? (Some 1) 0
                assert= true $ explicit-core-contains? (Some 1) 1.5
                assert= false $ explicit-core-contains? (Some 1) 2
              :tags $ #{} :explicit-trait-identity-2342 :impl-origin-portable
            %{} 'TestEntry (:name |finite-nested-trait-call)
              :code $ quote $ assert= true
                &trait-call Contains :contains? (Some 1)
                  if
                    &trait-call Contains :contains? (Some 1) 0
                    , 0 2
              :tags $ #{} :explicit-trait-identity-2342 :impl-origin-portable
        'test-impl-precedence-order $ %{} 'CodeEntry (:doc "|Test impl precedence order")
          :code $ quote $ defn test-impl-precedence-order () (println "|Testing impl precedence order...")
            let
                p $ PersonFoo2 :name |Alice
              assert= "|foo2 Alice" $ p .foo
            println "|  precedence: ✓"
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
        'test-option-result-map $ %{} 'CodeEntry (:doc "|Test Mappable trait for Option/Result")
          :code $ quote $ defn test-option-result-map () (println "|Testing Option/Result Mappable...")
            let
                opt-some $ Some 1
                opt-none $ assert-type None $ Option Number
                res-ok $ Result :ok 1
                res-err $ assert-type (Result :err |oops) (Result Number String)
                step $ fn (x)
                  hint-fn $ Fn Number $ -> Number
                  inc x
              assert-type opt-some $ Option Number
              assert-type opt-none $ Option Number
              assert-type res-ok $ Result Number String
              assert-type res-err $ Result Number String
              assert= (Some 2) (opt-some .map step)
              assert= None $ opt-none .map step
              assert= (Result :ok 2) (res-ok .map step)
              assert= (Result :err |oops) (res-err .map step)
              assert= (Some 2)
                opt-some .map $ fn (x) (inc x)
            let
                opt-some $ Some 1
                opt-none $ assert-type None $ Option Number
                res-ok $ Result :ok 1
                res-err $ assert-type (Result :err |oops) (Result Number String)
                to-some $ fn (x)
                  hint-fn $ Fn Number $ -> (Option Number)
                  Some $ inc x
                to-ok $ fn (x)
                  hint-fn $ Fn Number $ -> (Result Number String)
                  Result :ok $ inc x
              assert= true $ opt-some .some?
              assert= true $ opt-none .none?
              assert= 1 $ opt-some .unwrap-or 9
              assert= 9 $ opt-none .unwrap-or 9
              assert= (Some 2) (opt-some .and-then to-some)
              assert= None $ opt-none .and-then to-some
              assert= true $ res-ok .ok?
              assert= true $ res-err .err?
              assert= 1 $ res-ok .unwrap-or 9
              assert= 9 $ res-err .unwrap-or 9
              assert= 1 $
                res-ok .unwrap-or 9
                , .round
              assert= 9 $
                res-err .unwrap-or 9
                , .round
              assert= 9 $
                  assert-type None $ Option Number
                  , .unwrap-or 9
                , .round
              assert= (Result :ok 2) (res-ok .and-then to-ok)
              assert= (Result :err |oops) (res-err .and-then to-ok)
              assert= (Result :ok 1) (res-ok .map-err to-tag)
              assert= (Result :err :oops) (res-err .map-err to-tag)
            let
                open-map $ assert-type
                  {} (:a 1) (:b |x)
                  Map Tag Dynamic
                open-list $ assert-type ([] 1 |x) (List Dynamic)
                present $ get open-map :a
              do
                assert= (Some 1) present
                assert= (Some |x) (nth open-list 1)
                assert= 1 $ .unwrap-or present 0
                assert= 1 $ .fold present
                  fn () 0
                  fn (value) value
                assert= 1 $ if-let (value present) value 0
                assert= true $ &=
                  .unwrap-or (first open-list) 0
                  , 1
                assert= true $ &= 1 $ .unwrap-or (first open-list) 0
                assert=
                  [] ([] 0 1) ([] 1 |x)
                  map-indexed open-list $ fn (idx value) ([] idx value)
            println "|  Option/Result map: ✓"
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
        'test-qualified-contains-boundary $ %{} 'CodeEntry (:doc "|验证同名 trait 方法在显式调用与 Contains 泛型约束下保持各自来源。")
          :code $ quote $ defn test-qualified-contains-boundary ()
            let
                box $ ContainsBox :value :x
              and (&trait-call CustomContains :contains? box :virtual)
                not $ &trait-call CustomContains :contains? box :value
                &trait-call Contains :contains? box :value
                not $ &trait-call Contains :contains? box :virtual
                contains-with-trait? box :value
          :examples $ []
          :schema $ quote $ Fn (-> Bool)
          :tests $ [] $ %{} 'TestEntry (:name |dispatches-by-bound-trait)
            :code $ quote $ assert= true (test-qualified-contains-boundary)
            :tags $ #{} :predicate :trait :unit
        'test-to-string-custom $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn test-to-string-custom ()
            let
                p $ Person0 :name |Alice
              assert= |Person:Alice $ to-string p
              to-string p
          :examples $ []
          :schema $ quote $ Fn (-> String)
          :tests $ [] $ %{} 'TestEntry (:name |dispatches-custom-to-string)
            :code $ quote $ assert= |Person:Alice (test-to-string-custom)
            :tags $ #{} :trait :unit
        'test-trait-requires $ %{} 'CodeEntry (:doc "|Test requires between ordinary traits")
          :code $ quote $ defn test-trait-requires ()
            let
                g $ Greeter :name |Ada
              assert= "|hello Ada / Ada" $ describe-greeting g
              assert= g $ assert-traits g Greeting
              assert= g $ assert-traits g Labeled
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'throws-at-expansion? $ %{} 'CodeEntry
          :doc "|Evaluate macro rejection during expansion and emit only its boolean result for shared backend replay."
          :code $ quote $ defmacro throws-at-expansion? (form)
            let
                failed? $ throws? $ macroexpand form
              quasiquote ~failed?
          :examples $ []
          :schema $ quote $ Macro Syntax
            -> $ Expr Bool
        'trait-listener-host $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn trait-listener-host (value)
            unsafe-coerce value $ Fn test-traits.main/Greeter $ -> Unit
          :examples $ []
          :schema $ quote $ Fn Dynamic
            -> $ Fn Greeter $ -> Unit
            :features :js-ffi
          :tests $ [] $ %{} 'TestEntry (:name |nominal-trait-callback)
            :code $ quote $
              fn ()
                hint-fn $ Fn (-> Unit) (:open :reflect)
                assert= :fn $ &type-of $ trait-listener-host
                  fn (value) &unit
                , &unit
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns test-traits.main
          :require
            calcit.test :refer $ throws?
            test-traits.metadata :as metadata
            test-traits.source-impl :as source-impl
    'test-traits.metadata $ %{} 'FileEntry
      :defs $ {}
        'Greeting $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait Greeting
            .greeting $ Fn Self $ -> String
          :examples $ []
          :schema $ quote Trait
        'GreetingAlias $ %{} 'CodeEntry (:doc |)
          :code $ quote $ def GreetingAlias Greeting
          :examples $ []
          :schema $ quote Trait
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns test-traits.metadata
    'test-traits.source-gauge $ %{} 'FileEntry
      :defs $ {}
        'Gauge $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait Gauge
            .reading $ Fn Self $ -> Number
          :examples $ []
          :schema $ quote Trait
        'Meter-Gauge $ %{} 'CodeEntry
          :doc "|Written in the trait's namespace; found because `Meter` lists `Gauge` in `(:impls …)`."
          :code $ quote $ defimpl si/Meter Gauge (.reading si/meter:reading)
          :examples $ []
          :schema $ quote Impl
        'read-gauge $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn read-gauge (x) (.reading x)
          :examples $ []
          :schema $ quote $ Fn T (-> Number) (:generics T)
            :where $ T Gauge
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns test-traits.source-gauge
          :require $ test-traits.source-impl :as si
    'test-traits.source-impl $ %{} 'FileEntry
      :defs $ {}
        'Meter $ %{} 'CodeEntry
          :doc "|Lists its traits; each `defimpl Meter …` is looked up in this namespace or the trait's."
          :code $ quote $ defstruct Meter (:value Number) (:impls Add g/Gauge)
          :examples $ []
          :schema $ quote StructDef
        'Meter-Add $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Meter Add (.add meter:add)
          :examples $ []
          :schema $ quote Impl
        'meter:add $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn meter:add (self other)
            Meter :value $ + (:value self) (:value other)
          :examples $ []
          :schema $ quote $ Fn Meter Meter (-> Meter)
        'meter:reading $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn meter:reading (self) (:value self)
          :examples $ []
          :schema $ quote $ Fn Meter (-> Number)
        'test-source-defimpl $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn test-source-defimpl ()
            let
                total $ .add (Meter :value 1) (Meter :value 2)
              assert= 3 $ .reading total
              assert= 3 $ g/read-gauge total
            println "|defimpl Type Trait attaches through (:impls …)"
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns test-traits.source-impl
          :require $ test-traits.source-gauge :as g
    'test-traits.struct-identity $ %{} 'FileEntry
      :defs $ {} $ 'comparison-contract?
        %{} 'CodeEntry (:doc |)
          :code $ quote $ defn comparison-contract? () true
          :examples $ []
          :schema $ quote $ Fn (-> Bool)
          :tests $ []
            %{} 'TestEntry (:name |distinguishes-local-field-nominal-origins)
              :code $ quote $ let
                  left $ test-traits.struct-left/make-holder
                  right $ test-traits.struct-right/make-holder
                assert= false $ = left right
                assert= false $ = 0 $ &compare left right
              :tags $ #{} :struct-definition-equality :unit
            %{} 'TestEntry (:name |distinguishes-source-nominal-origins)
              :code $ quote $ let
                  left $ test-traits.struct-left/definition
                  right $ test-traits.struct-right/definition
                  values $ {} (left |left) (right |right)
                assert= false $ = left right
                assert= false $ = 0 $ &compare left right
                assert= 2 $ count $ #{} left right
                assert= (Some |left) (.get values left)
                assert= (Some |right) (.get values right)
              :tags $ #{} :struct-definition-equality :unit
            %{} 'TestEntry
              :name |distinguishes-qualified-builtin-spelled-nominal-types
              :code $ quote $ let
                  left $ test-traits.struct-left/make-qualified-holder
                  right $ test-traits.struct-right/make-qualified-holder
                assert= false $ = left right
                assert= false $ = 0 $ &compare left right
                assert= 2 $ count $ #{} left right
              :tags $ #{} :struct-definition-equality :unit
            %{} 'TestEntry
              :name |distinguishes-builtin-marker-from-qualified-nominal-type
              :code $ quote $ let
                  builtin $ test-traits.struct-left/make-builtin-holder
                  nominal $ test-traits.struct-left/make-qualified-holder
                assert= false $ = builtin nominal
                assert= false $ = 0 $ &compare builtin nominal
                assert= 2 $ count $ #{} builtin nominal
              :tags $ #{} :struct-definition-equality :unit
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns test-traits.struct-identity
    'test-traits.struct-left $ %{} 'FileEntry
      :defs $ {}
        'BuiltinHolder $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Holder (:value StructDef)
          :examples $ []
          :schema $ quote StructDef
        'GenericBox $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct GenericBox (:generics T) (:value T)
          :examples $ []
          :schema $ quote StructDef
        'Point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Point (:x Number)
          :examples $ []
          :schema $ quote StructDef
          :tests $ []
            %{} 'TestEntry (:name |matches-known-origin-and-value-pattern)
              :code $ quote $ let
                  point $ test-traits.struct-left/Point :x 2
                assert= true $ &struct:matches? point test-traits.struct-left/Point
                assert= true $ &struct:matches? point $ test-traits.struct-left/Point :x 9
                assert= 3 $ test-traits.struct-left/read-origin-point point
              :tags $ #{} :struct-origin :struct-origin-portable :unit
            %{} 'TestEntry (:name |rejects-foreign-owner-with-identical-fields)
              :code $ quote $ assert= false
                &struct:matches? (test-traits.struct-right/Point :x 2) test-traits.struct-left/Point
              :tags $ #{} :struct-origin :struct-origin-portable :unit
            %{} 'TestEntry
              :name |rejects-foreign-payload-before-numeric-consumption
              :code $ quote $ assert= "|expected test-traits.struct-left/Point"
                try
                  test-traits.struct-left/read-origin-point $ test-traits.struct-text/Point :x |wrong
                  fn (message) message
              :tags $ #{} :struct-origin :unit
            %{} 'TestEntry (:name |preserves-alias-decoration-and-field-update)
              :code $ quote $ let
                  point $ test-traits.struct-left/PointAlias :x 2
                assert= true $ &struct:matches? point test-traits.struct-left/Point
                assert= 3 $ test-traits.struct-left/read-origin-point point
                assert= 5 $ test-traits.struct-left/read-origin-point $ .assoc point :x 4
              :tags $ #{} :struct-origin :unit
            %{} 'TestEntry (:name |does-not-recover-owner-from-edn-roundtrip)
              :code $ quote $
                fn ()
                  hint-fn $ Fn (-> Unit) (:open :reflect)
                  let
                      restored $ .unwrap $ &try-parse-cirru-edn Result
                        format-cirru-edn $ test-traits.struct-left/Point :x 2
                    if (&struct? restored)
                      assert= false $ &struct:matches? restored test-traits.struct-left/Point
                      raise "|expected restored Struct"
                  , &unit
              :tags $ #{} :struct-origin :unit
            %{} 'TestEntry (:name |preserves-generic-declaration-matching)
              :code $ quote $ do
                assert= true $ &struct:matches? (test-traits.struct-left/GenericBox :value 1) test-traits.struct-left/GenericBox
                assert= true $ &struct:matches? (test-traits.struct-left/GenericBox :value |one) test-traits.struct-left/GenericBox
              :tags $ #{} :struct-origin :struct-origin-portable :unit
            %{} 'TestEntry
              :name |distinguishes-definition-and-value-target-parameters
              :code $ quote $ let
                  definition-match $ fn (value target)
                    hint-fn $ Fn AnyStruct StructDef $ -> Bool
                    &struct:matches? value target
                  value-match $ fn (value target)
                    hint-fn $ Fn AnyStruct AnyStruct $ -> Bool
                    &struct:matches? value target
                  point $ test-traits.struct-left/Point :x 2
                  alias test-traits.struct-left/PointAlias
                assert= true $ definition-match point alias
                assert= false $ definition-match point test-traits.struct-right/Point
                assert= true $ value-match point $ test-traits.struct-left/Point :x 9
                assert= false $ value-match point $ test-traits.struct-right/Point :x 9
              :tags $ #{} :struct-origin :struct-origin-portable :unit
            %{} 'TestEntry (:name |struct-match-keeps-qualified-origin)
              :code $ quote $ let
                  read $ fn (value)
                    hint-fn $ Fn AnyStruct $ -> Number
                    struct-match value
                      test-traits.struct-left/Point current $ &+ (:x current) 1
                      _ other 0
                  point $ test-traits.struct-left/Point :x 2
                assert= 3 $ read point
                assert= 0 $ read $ test-traits.struct-right/Point :x 2
                assert= 0 $ read $ test-traits.struct-text/Point :x |wrong
                assert= true $ identical? point $ struct-match point (test-traits.struct-left/Point current current)
                  _ other $ raise "|expected same-origin branch"
              :tags $ #{} :struct-origin :struct-origin-portable :unit
        'PointAlias $ %{} 'CodeEntry (:doc |)
          :code $ quote $ def PointAlias Point
          :examples $ []
          :schema $ quote StructDef
        'PointHolder $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Holder (:point Point)
          :examples $ []
          :schema $ quote StructDef
        'QualifiedHolder $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Holder (:value test-traits.struct-left/StructDef)
          :examples $ []
          :schema $ quote StructDef
        'StructDef $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct StructDef (:value Number)
          :examples $ []
          :schema $ quote StructDef
        'definition $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn definition () Point
          :examples $ []
          :schema $ quote $ Fn (-> StructDef)
        'jsobject $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct jsobject (:value Number)
          :examples $ []
          :schema $ quote StructDef
        'make-builtin-holder $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-builtin-holder () BuiltinHolder
          :examples $ []
          :schema $ quote $ Fn (-> StructDef)
        'make-holder $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-holder () PointHolder
          :examples $ []
          :schema $ quote $ Fn (-> StructDef)
        'make-qualified-holder $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-qualified-holder () QualifiedHolder
          :examples $ []
          :schema $ quote $ Fn (-> StructDef)
        'read-origin-point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn read-origin-point (value)
            if (&struct:matches? value Point)
              &+ (:x value) 1
              raise "|expected test-traits.struct-left/Point"
          :examples $ []
          :schema $ quote $ Fn AnyStruct (-> Number) (:open :reflect)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns test-traits.struct-left
    'test-traits.struct-right $ %{} 'FileEntry
      :defs $ {}
        'Point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Point (:x Number)
          :examples $ []
          :schema $ quote StructDef
        'PointHolder $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Holder (:point Point)
          :examples $ []
          :schema $ quote StructDef
        'QualifiedHolder $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Holder (:value test-traits.struct-right/StructDef)
          :examples $ []
          :schema $ quote StructDef
        'StructDef $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct StructDef (:value Number)
          :examples $ []
          :schema $ quote StructDef
        'definition $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn definition () Point
          :examples $ []
          :schema $ quote $ Fn (-> StructDef)
        'make-holder $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-holder () PointHolder
          :examples $ []
          :schema $ quote $ Fn (-> StructDef)
        'make-qualified-holder $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-qualified-holder () QualifiedHolder
          :examples $ []
          :schema $ quote $ Fn (-> StructDef)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns test-traits.struct-right
    'test-traits.struct-text $ %{} 'FileEntry
      :defs $ {} $ 'Point
        %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Point (:x String)
          :examples $ []
          :schema $ quote StructDef
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns test-traits.struct-text

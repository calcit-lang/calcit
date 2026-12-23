
{}
  :about "|Machine-generated snapshot. Do not edit directly — changes will be overwritten. Use `calcit query` to inspect and `calcit edit`/`calcit tree` to modify. Run `calcit docs agents --contract` before mutations; use `--full` for first orientation or changed contract digest. Manual edits must follow format and schema conventions, then run `calcit edit format`."
  :package |test-edn
  :entries $ {} $ :default
    {} (:init-fn 'test-edn.main/main!) (:mode :native) (:reload-fn 'test-edn.main/reload!)
      :modules $ [] |./util.cirru
  :files $ {}
    'test-edn.main $ %{} 'FileEntry
      :defs $ {}
        'A $ %{} 'CodeEntry
          :code $ quote $ defstruct A (:a Dynamic)
          :schema $ quote StructDef
        'A-typed-person $ %{} 'CodeEntry
          :code $ quote $ def A-typed-person (parse-cirru-edn-as "|%{} :Person (:age 23) (:name |Top)" Person)
          :schema $ quote Person
        'AttrScalar $ %{} 'CodeEntry
          :code $ quote $ defunion AttrScalar String Tag Number Bool
          :schema $ quote UnionDef
        'BooleanFields $ %{} 'CodeEntry $ :code
          quote $ deftype BooleanFields $ MapOf Bool
        'Box $ %{} 'CodeEntry
          :code $ quote $ defstruct Box (:generics T) (:value T)
          :schema $ quote StructDef
        'DemoEnum $ %{} 'CodeEntry
          :code $ quote $ defenum DemoEnum (:ok) (:err String)
          :schema $ quote EnumDef
        'JsonOrNumber $ %{} 'CodeEntry
          :code $ quote $ defunion JsonOrNumber JsonValue Number
          :schema $ quote UnionDef
        'MapOf $ %{} 'CodeEntry $ :code
          quote $ deftype MapOf (:generics T) (Map Tag T)
        'NumberOrString $ %{} 'CodeEntry
          :code $ quote $ defunion NumberOrString Number String
          :schema $ quote UnionDef
        'OptOrString $ %{} 'CodeEntry
          :code $ quote $ defunion OptOrString (Option Number) String
          :schema $ quote UnionDef
        'Person $ %{} 'CodeEntry
          :code $ quote $ defstruct Person (:name String) (:age Number)
          :schema $ quote StructDef
        'Response $ %{} 'CodeEntry
          :code $ quote $ defstruct Response (:code Number)
            :message $ Option String
            :body Dynamic
          :schema $ quote StructDef
        'Team $ %{} 'CodeEntry
          :code $ quote $ defstruct Team
            :members $ :: 'List Person
          :schema $ quote StructDef
        'WireOrNumber $ %{} 'CodeEntry
          :code $ quote $ defunion WireOrNumber EdnValue Number
          :schema $ quote UnionDef
        'WireRow $ %{} 'CodeEntry
          :code $ quote $ defstruct WireRow (:id Number)
          :schema $ quote StructDef
        'WireRowOrMap $ %{} 'CodeEntry
          :code $ quote $ defunion WireRowOrMap test-edn.main/WireRow (Map String Number)
          :schema $ quote UnionDef
        'main! $ %{} 'CodeEntry
          :code $ quote $ defn main! () (log-title "|Testing edn") (test-edn) (test-edn-comment)
            inside-eval: $ test-symbol
            test-static-edn
            test-typed-edn
            test-imported-typed-edn
            test-imported-type-names
            test-top-level-typed-edn
            test-runtime-map-decode
          :schema $ quote $ Fn (-> Unit) (:features :io)
        'reload! $ %{} 'CodeEntry
          :code $ quote $ defn reload! () &unit
          :schema $ quote $ Fn (-> Unit)
        'test-edn $ %{} 'CodeEntry
          :code $ quote $ defn test-edn ()
            let
                edn-demo "|%{} :Person (:age 23) (:name |Chen)"
              ; "no stable order"
              assert=
                count $ to-lispy-string $ %{} Person (:name |Chen) (:age 23)
                count "|(%{} :Person (:name |Chen) (:age 23))"
              ; "no stable order"
              assert= (count edn-demo)
                count $ trim $ format-cirru-edn
                  %{} Person (:name |Chen) (:age 23)
              ; "untyped parse output is not a nominal Person on the native runtime, decode with a type to compare"
              assert= (parse-cirru-edn-as edn-demo Person)
                %{} Person (:name |Chen) (:age 23)
              assert= 'a $ parse-cirru-edn-as "|do 'a" Symbol
              assert=
                {} $ :code $ cirru-quote (+ 1 2 3)
                parse-cirru-edn-as "|{} $ :code $ quote (+ 1 2 3)" $ Map Tag CirruQuote
              assert= (Some 1)
                parse-cirru-edn-as "|%:: :Option :some 1" $ Option Number
              assert= :cirru-quote $ &type-of $ parse-cirru "|a b"
              let
                  tree $ parse-cirru "|a b"
                  t0 $ &cirru-nth tree 0
                  t00 $ &cirru-nth t0 0
                assert= :list $ &cirru-type t0
                assert= :leaf $ &cirru-type t00
              println $ parse-cirru "|a b"
              println $ &cirru-nth (parse-cirru "|a b") 0
              assert= "|{} $ :code $ quote (+ 1 2 3)" $ trim $ format-cirru-edn
                {} $ :code $ :: 'quote ([] |+ |1 |2 |3)
              assert= "|{} $ :code $ quote (+ 1 2 3)" $ trim $ format-cirru-edn
                {} $ :code $ cirru-quote (+ 1 2 3)
              assert= "|[] 'a" $ trim $ format-cirru-edn ([] 'a)
              assert= "|do 's" $ trim $ format-cirru-edn 's
              assert=
                trim $ format-cirru-edn $ {} (:a 1) (:b 2) (:Z 3) (:D 4)
                , "|{} (:D 4) (:Z 3) (:a 1) (:b 2)"
              assert=
                trim $ format-cirru-edn $ {} (|a 1) (|b 2) (|Z 3) (|D 4)
                , "|{} (|D 4) (|Z 3) (|a 1) (|b 2)"
              assert=
                trim $ format-cirru-edn $ {} (:c 2) (:a1 0)
                  :b $ [] 1 2
                  :a 1
                , "|{} (:a 1) (:a1 0) (:c 2)\n  :b $ [] 1 2"
              assert= "|:: '&core-list-methods $ [] 1 2 3" $ trim $ format-cirru-edn
                :: &core-list-methods $ [] 1 2 3
              assert= "|:: 'test" $ trim $ format-cirru-edn (:: :test)
              assert= "|:: 'test :a :b" $ trim $ format-cirru-edn (:: :test :a :b)
              let
                  enum-ok $ parse-cirru-edn-as "|%:: :DemoEnum :ok" DemoEnum
                assert= :ok $ &enum:nth enum-ok 0
                assert= "|%:: 'DemoEnum 'ok" $ trim $ format-cirru-edn enum-ok
              let
                  enum-err $ parse-cirru-edn-as "|%:: :DemoEnum :err |oops" DemoEnum
                assert= :err $ &enum:nth enum-err 0
                assert= "|%:: 'DemoEnum 'err |oops" $ trim $ format-cirru-edn enum-err
              assert= "|do \"|a b\"" $ trim $ format-cirru-edn "|a b"
              assert= "|do |hello" $ trim $ format-cirru-edn |hello
          :schema $ quote $ Fn (-> Unit) (:features :io)
        'test-edn-comment $ %{} 'CodeEntry
          :code $ quote $ defn test-edn-comment () (log-title "|Testing edn comment")
            assert=
              [] 1 2 (; comment) 3
              parse-cirru-edn-as "|[] 1 2 (; comment) 3" $ List Number
            assert=
              {} (:a 1) (:b 2) (; comment)
              parse-cirru-edn-as "|{} (:a 1) (:b 2)" $ Map Tag Number
            assert= (Some 1)
              parse-cirru-edn-as "|%:: :Option :some (; comment) 1" $ Option Number
          :schema $ quote $ Fn (-> Unit) (:features :io)
        'test-imported-type-names $ %{} 'CodeEntry
          :code $ quote $ defn test-imported-type-names ()
            let
                referred $ parse-cirru-edn-as "|%{} :External (:label |linked)" External
                aliased $ parse-cirru-edn-as "|%{} :External (:label |linked)" schema/External
                qualified $ parse-cirru-edn-as "|%{} :External (:label |linked)" test-edn.schema/External
                foreign $ try-parse-cirru-edn-as "|%{} :Person (:handle |ada)" schema/Person
              assert= (External :label |linked) referred
              assert= referred aliased
              assert= referred qualified
              assert= (&struct:definition aliased) (&struct:definition qualified)
              assert= true $ match foreign
                (:ok value)
                  = value $ schema/Person :handle |ada
                (:err _) false
              assert= true $ .ok? $ try-parse-cirru-edn-as "|%{} :Person (:age 23) (:name |Ada)" Person
              assert= true $ .err? $ try-parse-cirru-edn-as "|%{} :Person (:age 23) (:name |Ada)" schema/Person
              assert= true $ .err? $ try-parse-cirru-edn-as "|%{} :Person (:handle |ada)" Person
              assert=
                Result :ok $ Some $ Person :age 23 :name |Ada
                try-parse-cirru-edn-as "|%:: :Option :some (%{} :Person (:age 23) (:name |Ada))" $ Option Person
              assert=
                Result :ok $ Some referred
                try-parse-cirru-edn-as "|%:: :Option :some (%{} :External (:label |linked))" $ Option External
              assert=
                Result :ok $ Result :ok $ Person :age 23 :name |Ada
                try-parse-cirru-edn-as "|%:: :Result :ok (%{} :Person (:age 23) (:name |Ada))" $ Result Person String
              assert= referred $ decode-map-as
                {} $ :label |linked
                , schema/External
              , &unit
          :schema $ quote $ Fn (-> Unit)
          :tests $ [] $ %{} 'TestEntry (:name |imported-type-names)
            :code $ quote $ test-imported-type-names
            :tags $ #{} :unit
        'test-imported-typed-edn $ %{} 'CodeEntry
          :code $ quote $ defn test-imported-typed-edn ()
            assert=
              %{} External $ :label |linked
              parse-cirru-edn-as "|%{} :External (:label |linked)" External
          :schema $ quote $ Fn (-> Unit)
        'test-runtime-map-decode $ %{} 'CodeEntry
          :code $ quote $ defn test-runtime-map-decode ()
            let
                response $ decode-map-as
                  {} (:code 200) (:message |ok)
                    :body $ {} $ :kind :json
                  , Response
                no-message $ decode-map-as
                  {} (:code 204)
                    :body $ {} $ :kind :json
                  , Response
                prewrapped $ decode-map-as
                  {} (:code 201)
                    :message $ Some |already
                    :body $ {} $ :kind :json
                  , Response
              assert= 200 $ :code response
              ; a bare decoder target inside a loop's recursive-input preparation stays a type position
              assert= 1 $ loop
                  n 0
                  value None
                if (&< n 1)
                  recur 1 $ Some $ count
                    decode-map-as ([] 7) (List Number)
                  value .unwrap-or 0
              assert= (Some |ok) (:message response)
              assert= None $ :message no-message
              assert= (Some |already) (:message prewrapped)
              assert= true $ try
                do
                  decode-map-as
                    {} $ :message |ok
                    , Response
                  , false
                fn (_error) true
              assert= true $ try
                do
                  decode-map-as
                    {} (:code 200) (:extra true)
                    , Response
                  , false
                fn (_error) true
            let
                value $ DemoEnum :err |oops
                wire $ format-cirru-edn value
                parsed $ parse-cirru-edn-as wire DemoEnum
              assert= value $ decode-map-as value DemoEnum
              assert= value $ decode-map-as parsed DemoEnum
              assert= true $ .err? $ try-decode-map-as (:: :err |oops) DemoEnum
              assert= true $ .err? $ try-parse-cirru-edn-as "|%:: :DemoEnum :err 42" DemoEnum
              , &unit
            do
              assert= true $ result:ok? $ try-decode-map-as
                {} $ :show? true
                , BooleanFields
              assert= true $ result:err? $ try-decode-map-as
                {} $ :show? |bad
                , BooleanFields
              assert= true $ result:ok? $ try-parse-cirru-edn-as "|{} (:show? true)" BooleanFields
              assert= true $ result:err? $ try-parse-cirru-edn-as "|{} (:show? |bad)" BooleanFields
              , &unit
          :schema $ quote $ Fn (-> Unit)
          :tests $ []
            %{} 'TestEntry (:name |nominal-enum-boundary)
              :code $ quote $ test-runtime-map-decode
              :tags $ #{} :unit
            %{} 'TestEntry (:name |closed-wire-parity)
              :code $ quote $ do
                assert= true $ .ok? $ try-decode-map-as
                  .unwrap $ edn:parse "|do 7"
                  , Number
                assert= true $ .ok? $ try-decode-map-as
                  .unwrap $ edn:parse "|[] 1 2"
                  List Number
                assert= true $ .err? $ try-decode-map-as
                  .unwrap $ edn:parse "|[] 1 false"
                  List Number
                assert= true $ .ok? $ try-decode-map-as
                  .unwrap $ edn:parse "|[] ([] 1 2) ([] 3)"
                  List $ List Number
                assert= true $ .ok? $ try-decode-map-as
                  .unwrap $ edn:parse "|do 7"
                  , EdnValue
                assert= true $ .ok? $ try-decode-map-as
                  .unwrap $ json:parse |[1,2]
                  List Number
                assert= true $ .err? $ try-decode-map-as
                  .unwrap $ json:parse |[1,false]
                  List Number
              :tags $ #{} :closed-wire :unit
            %{} 'TestEntry (:name |closed-wire-containers)
              :code $ quote $ do
                assert= true $ .ok? $ try-decode-map-as
                  .unwrap $ json:parse "|{\"a\":[1,2]}"
                  Map String $ List Number
                assert= true $ .err? $ try-decode-map-as
                  .unwrap $ json:parse "|{\"a\":[1,false]}"
                  Map String $ List Number
                assert= true $ .ok? $ try-decode-map-as
                  .unwrap $ edn:parse "|{} (:a ([] 1 2))"
                  Map Tag $ List Number
                assert= true $ .none? $ .unwrap
                  try-decode-map-as
                    .unwrap $ json:parse |null
                    Option Number
                assert= true $ .some? $ .unwrap
                  try-decode-map-as
                    .unwrap $ json:parse |7
                    Option Number
                assert= true $ .some? $ .unwrap
                  try-decode-map-as
                    .unwrap $ edn:parse "|do nil"
                    Option EdnValue
                assert= true $ .ok? $ try-decode-map-as
                  .unwrap $ json:parse "|{\"name\":\"Ada\",\"age\":3,\"extra\":1}"
                  , test-edn.main/Person
                assert= true $ .err? $ try-decode-map-as
                  .unwrap $ json:parse "|{\"name\":\"Ada\"}"
                  , test-edn.main/Person
                assert= (Person :name |tag :age 3)
                  .unwrap $ try-decode-map-as
                    .unwrap $ edn:parse "|{} (:name |tag) (|name |string) (:age 3)"
                    , test-edn.main/Person
              :tags $ #{} :closed-wire :unit
            %{} 'TestEntry (:name |closed-wire-union)
              :code $ quote $ do
                let
                    raw $ .unwrap $ edn:parse "|do 7"
                    out $ .unwrap $ try-decode-map-as raw test-edn.main/WireOrNumber
                  assert= true $ identical? raw out
                let
                    raw $ .unwrap $ json:parse |7
                    out $ .unwrap $ try-decode-map-as raw test-edn.main/JsonOrNumber
                  assert= true $ identical? raw out
              :tags $ #{} :closed-wire :unit
            %{} 'TestEntry (:name |closed-wire-union-dispatch)
              :code $ quote $ do
                assert= 7 $ .unwrap $ try-decode-map-as
                  .unwrap $ edn:parse "|do 7"
                  , test-edn.main/NumberOrString
                assert=
                  {} $ |id 7
                  .unwrap $ try-decode-map-as
                    .unwrap $ json:parse "|{\"id\":7}"
                    , test-edn.main/WireRowOrMap
              :tags $ #{} :closed-wire :unit
            %{} 'TestEntry (:name |closed-wire-nominal-map-key)
              :code $ quote $ do
                let
                    value $ .unwrap $ edn:parse "|{} (:a 1)"
                    decoded $ try-decode-map-as value $ Map EdnValue Number
                  assert= (Some 1)
                    .get (.unwrap decoded) (EdnValue :tag |a)
              :tags $ #{} :closed-wire :unit
            %{} 'TestEntry (:name |plain-edn-into-edn-value)
              :code $ quote $ do
                let
                    plain-res $ try-parse-cirru-edn-as "|{} (:root ({} (:nil nil) (:flag true) (:num 42) (:text |hi) (:tag :ok) (:sym 'alpha) (:items ([] 1 |two :three)) (:uniq (#{} :a :b)))) (:other false)" $ Map Tag EdnValue
                  assert= true $ .ok? plain-res
                  let
                      m0 $ .unwrap plain-res
                      wire $ format-cirru-edn m0
                      rt $ try-parse-cirru-edn-as wire $ Map Tag EdnValue
                    assert= (Result :ok m0) rt
                    assert= (Result :ok m0)
                      try-decode-map-as
                        encode-map-as m0 $ Map Tag EdnValue
                        Map Tag EdnValue
                assert=
                  Result :ok $ EdnValue :list $ [] (EdnValue :number 7)
                  try-parse-cirru-edn-as "|%:: :EdnValue :list ([] (%:: :EdnValue :number 7))" EdnValue
                assert= true $ .ok? $ try-decode-map-as
                  {} $ :a $ {} (:n 1) (:t :k)
                  Map Tag EdnValue
                assert= true $ .err? $ try-parse-cirru-edn-as "|%{} :Person (:age 1) (:name |A)" EdnValue
                assert= true $ .err? $ try-parse-cirru-edn-as "|%:: :DemoEnum :err |oops" EdnValue
                assert= true $ .err? $ try-parse-cirru-edn-as "|:: :a 1" EdnValue
              :tags $ #{} :closed-wire :unit
            %{} 'TestEntry (:name |closed-wire-raw-nil-option)
              :code $ quote $ do
                assert=
                  Result :ok $ {} (:label None)
                    :count $ Some 3
                  try-decode-map-as
                    .unwrap $ edn:parse "|{} (:label nil) (:count 3)"
                    Map Tag $ Option AttrScalar
                assert= (Result :ok None)
                  try-decode-map-as
                    .unwrap $ edn:parse "|do nil"
                    Option AttrScalar
                assert= true $ result:err? $ try-decode-map-as
                  {} $ :label $ [] 1
                  Map Tag $ Option AttrScalar
                , &unit
              :tags $ #{} :closed-wire :unit
            %{} 'TestEntry (:name |closed-wire-union-option-nil)
              :code $ quote $ let
                  run! $ fn ()
                    fn-type $ Fn (-> Unit) (:open :host)
                    assert= (Result :ok None)
                      try-decode-map-as
                        .unwrap $ json:parse |null
                        , test-edn.main/OptOrString
                    assert= (Result :ok None)
                      try-decode-map-as
                        .unwrap $ edn:parse "|do nil"
                        , test-edn.main/OptOrString
                    assert=
                      Result :ok $ {} (:a None) (:b |ok)
                        :c $ Some 3
                      try-decode-map-as
                        {} (:a nil) (:b |ok)
                          :c $ Some 3
                        Map Tag test-edn.main/OptOrString
                    assert= true $ .err? $ try-decode-map-as 7 test-edn.main/OptOrString
                    , &unit
                run!
              :tags $ #{} :closed-wire :unit
            %{} 'TestEntry (:name |plain-map-unknown-fields-parity)
              :code $ quote $ let
                  run! $ fn ()
                    fn-type $ Fn (-> Unit) (:open :host)
                    assert=
                      Result :ok $ Person :name |Ada :age 3
                      try-decode-map-as
                        {} (:name |Ada) (:age 3)
                        , test-edn.main/Person
                    assert=
                      Result :ok $ Person :name |Ada :age 3
                      try-decode-map-as
                        {} (|name |Ada) (|age 3)
                        , test-edn.main/Person
                    assert= true $ .err? $ try-decode-map-as
                      {} (:name |Ada) (:age 3) (:extra 1)
                      , test-edn.main/Person
                    assert= true $ .err? $ try-decode-map-as
                      {} (|name |Ada) (|age 3) (|extra 1)
                      , test-edn.main/Person
                    let
                        dup-map $ assoc
                          assoc
                            assoc
                              assert-type ({}) (Map AttrScalar AttrScalar)
                              , :name |Ada
                            , |name |Bob
                          , :age 3
                      assert= true $ .err? $ try-decode-map-as dup-map test-edn.main/Person
                    assert= true $ .err? $ try-decode-map-as
                      {} $ :members $ []
                        {} (:name |Ada) (:age 3) (:extra 1)
                      , test-edn.main/Team
                    assert=
                      Result :ok $ Person :name |Ada :age 3
                      try-decode-map-as
                        .unwrap $ edn:parse "|{} (:name |Ada) (:age 3) (:extra 1)"
                        , test-edn.main/Person
                    assert=
                      Result :ok $ Person :name |Ada :age 3
                      try-decode-map-as
                        .unwrap $ json:parse "|{\"name\":\"Ada\",\"age\":3,\"extra\":1}"
                        , test-edn.main/Person
                    , &unit
                run!
              :tags $ #{} :closed-wire :unit
        'test-static-edn $ %{} 'CodeEntry
          :code $ quote $ defn test-static-edn ()
            let
                p0 $ Person :name |Ada :age 23
                p-wire $ format-cirru-edn-as p0 Person
                e-ok $ DemoEnum :ok
                e-err $ DemoEnum :err |oops
                b0 $ &buffer 0xca 0xfe 0x01
                b-empty $ &buffer
              assert= "|{} (:age 23) (:name |Ada)" p-wire
              assert= (Result :ok p0) (try-parse-cirru-edn-as p-wire Person)
              assert= "|do :ok" $ format-cirru-edn-as e-ok DemoEnum
              assert= "|:: :err |oops" $ format-cirru-edn-as e-err DemoEnum
              assert= (Result :ok e-ok) (try-parse-cirru-edn-as "|do :ok" DemoEnum)
              assert= (Result :ok e-err) (try-parse-cirru-edn-as "|:: :err |oops" DemoEnum)
              assert= (Result :ok e-err) (try-parse-cirru-edn-as "|[] :err |oops" DemoEnum)
              assert= (Result :ok e-ok)
                try-decode-map-as
                  .unwrap $ edn:parse "|do :ok"
                  , DemoEnum
              assert= (Result :ok e-err)
                try-decode-map-as
                  .unwrap $ edn:parse "|[] :err |oops"
                  , DemoEnum
              assert= "|buf cafe01" $ format-cirru-edn-as b0 Buffer
              assert= |buf $ format-cirru-edn-as b-empty Buffer
              assert= "|buf cafe01" $ trim $ format-cirru-edn b0
              assert= (Result :ok b0) (try-parse-cirru-edn-as "|buf cafe01" Buffer)
              assert= (Result :ok b0) (try-parse-cirru-edn-as "|buf |cafe01" Buffer)
              assert= (Result :ok b0) (try-parse-cirru-edn-as "|buf ca fe 01" Buffer)
              assert= (Result :ok b-empty) (try-parse-cirru-edn-as |buf Buffer)
              , &unit
          :schema $ quote $ Fn (-> Unit)
          :tests $ [] $ %{} 'TestEntry (:name |static-edn-roundtrip)
            :code $ quote $ test-static-edn
            :tags $ #{} :unit
        'test-symbol $ %{} 'CodeEntry
          :code $ quote $ defn test-symbol () (log-title "|Testing symbol to edn")
            assert= (&extract-code-into-edn 'aa)
              {} (:ns |test-edn.main) (:kind :symbol) (:val |aa) (:at-def |test-symbol)
                :location $ [] 4 1 1
            let
                data $ [] 1 2 $ &{} :a 1
              assert=
                format-to-lisp $ &data-to-code data
                , "|([] 1 2 (&{} :a 1))"
            let
                data $ #{} 1 2 3
                rendered $ format-to-lisp $ &data-to-code data
              assert= true $ .starts-with? rendered "|(#{}"
              assert= true $ .includes? rendered |1
              assert= true $ .includes? rendered |2
              assert= true $ .includes? rendered |3
            let
                d $ [] :t 's
              assert=
                format-to-lisp $ &data-to-code d
                , "|([] :t (quote s))"
            let
                code $ quote $ + 1 2
              assert=
                format-to-lisp $ &data-to-code code
                , "|([] (quote +) 1 2)"
          :schema $ quote $ Fn (-> Unit) (:features :io)
        'test-top-level-typed-edn $ %{} 'CodeEntry
          :code $ quote $ defn test-top-level-typed-edn ()
            assert=
              %{} Person (:name |Top) (:age 23)
              , A-typed-person
          :schema $ quote $ Fn (-> Unit)
        'test-typed-edn $ %{} 'CodeEntry
          :code $ quote $ defn test-typed-edn ()
            let
                person $ parse-cirru-edn-as "|%{} :Person (:age 23) (:name |Ada)" Person
                people $ parse-cirru-edn-as "|[] $ %{} :Person (:age 23) (:name |Ada)" $ List Person
                team $ parse-cirru-edn-as "|%{} :Team (:members ([] (%{} :Person (:age 23) (:name |Ada))))" Team
                boxed $ parse-cirru-edn-as "|%{} :Box (:value |hello)" $ Box String
                enum-value $ parse-cirru-edn-as "|%:: :DemoEnum :err |oops" DemoEnum
              assert=
                %{} Person (:name |Ada) (:age 23)
                , person
              assert= ([] person) people
              assert=
                %{} Team $ :members $ [] person
                , team
              assert=
                %{} Box $ :value |hello
                , boxed
              assert= :err $ &enum:nth enum-value 0
              assert= true $ try
                do
                  parse-cirru-edn-as "|[] $ %{} :Person (:age |old) (:name |Ada)" $ List Person
                  , false
                fn (error) true
              assert= true $ try
                do (parse-cirru-edn-as "|%{} :Person (:name |Ada)" Person) false
                fn (error) true
              assert= true $ try
                do
                  parse-cirru-edn-as "|#{} (%{} :Person (:age 23) (:name |Ada)) (%{} :Person (:name |Ada) (:age 23))" $ Set Person
                  , false
                fn (error) true
              assert= true $ try
                do
                  parse-cirru-edn-as "|{} ((%{} :Person (:age 23) (:name |Ada)) |first) ((%{} :Person (:name |Ada) (:age 23)) |second)" $ Map Person String
                  , false
                fn (error) true
              assert= (#{} 1)
                parse-cirru-edn-as "|#{} 1 1" $ Set Number
              assert=
                {} $ :a |second
                parse-cirru-edn-as "|{} (:a |first) (:a |second)" $ Map Tag String
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry $ :code
        quote $ ns test-edn.main $ :require
          util.core :refer $ inside-eval: log-title
          test-edn.schema :refer $ External
          test-edn.schema :as schema
    'test-edn.schema $ %{} 'FileEntry
      :defs $ {}
        'External $ %{} 'CodeEntry
          :code $ quote $ defstruct External (:label String)
          :schema $ quote StructDef
        'Person $ %{} 'CodeEntry
          :code $ quote $ defstruct Person (:handle String)
          :schema $ quote StructDef
      :ns $ %{} 'NsEntry $ :code
        quote $ ns test-edn.schema


{}
  :about "|Machine-generated snapshot. Do not edit directly — changes will be overwritten. Use `calcit query` to inspect and `calcit edit`/`calcit tree` to modify. Run `calcit docs agents --contract` before mutations; use `--full` for first orientation or changed contract digest. Manual edits must follow format and schema conventions, then run `calcit edit format`."
  :package |calcit
  :entries $ {} $ :default
    {} (:init-fn 'calcit.core/println!) (:mode :native) (:reload-fn 'calcit.core/println!)
      :modules $ []
  :files $ {}
    'calcit.core $ %{} 'FileEntry
      :defs $ {}
        '#{} $ %{} 'CodeEntry
          :doc "|internal function for creating sets\nSyntax: (#{} & elements)\nParams: elements (any, variadic)\nReturns: set\nCreates new set from provided elements"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn (& T)
            -> $ Set T
            :generics T
          :tags $ #{} :builtin :internal
        '%{} $ %{} 'CodeEntry
          :doc "|Construct a struct value. Use a StructDef for nominal values or `_` for an anonymous struct."
          :code $ quote $ defmacro %{} (R & xs)
            if
              not $ and (list? xs) (internal/&iter-list-every? xs list?)
              raise $ str-spaced "|%{} expects field entries in list, got:" xs
            &let
              args $ &list:concat & xs
              if (&= R '_)
                quasiquote $ ?{} ~@args
                quasiquote $ &%{} ~R ~@args
          :examples $ [] $ quote
            let
                Point $ defstruct Point (:x Number) (:y Number)
                rec $ %{} Point (:x 1) (:y 2)
              assert= 1 $ :x rec
          :schema $ quote $ Macro Syntax (& SyntaxList)
            -> $ Expr Struct
          :tags $ #{} :dynamic :macro
        '& $ %{} 'CodeEntry
          :doc "|internal syntax for spreading in function definition and call\nSyntax: (& rest-args) in params or (f & args) in calls\nParams: varies based on context\nReturns: varies based on context\nMarks rest parameters or argument spreading"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn Syntax (-> Syntax)
          :tags $ #{} :builtin :internal :macro :syntax
        '&%{} $ %{} 'CodeEntry
          :doc "|Internal native constructor for a struct value from a StructDef and field/value pairs."
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn StructDef (& Dynamic) (-> Struct) (:open :intrinsic)
          :tags $ #{} :builtin :dynamic :internal
        '&* $ %{} 'CodeEntry
          :doc "|internal function for multiplication\nSyntax: (&* a b)\nParams: a (number), b (number)\nReturns: number\nMultiplies two numbers together, supports integers and floats"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn Number Number (-> Number)
          :tags $ #{} :builtin :internal
        '&+ $ %{} 'CodeEntry
          :doc "|internal function for addition\nSyntax: (&+ a b)\nParams: a (number), b (number)\nReturns: number\nAdds two numbers together, supports integers and floats"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn Number Number (-> Number)
          :tags $ #{} :builtin :internal
          :tests $ []
            %{} 'TestEntry (:name |preserves-primitive-schema-in-local-binding)
              :code $ quote $ let
                  f2 &+
                assert-type f2 $ Fn Number Number $ -> Number
                assert= 3 $ f2 1 2
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |keeps-f64-precision-and-overflows-to-inf)
              :code $ quote $ do
                assert= 9007199254740992 $ &+ 9007199254740991 1
                assert= true $ = 9007199254740992 $ &+ 9007199254740992 1
                assert= |inf $ to-string $ &* 1e308 10
                assert= |-inf $ to-string $ &* 1e308 -10
              :tags $ #{} :core :unit
        '&- $ %{} 'CodeEntry
          :doc "|internal function for subtraction\nSyntax: (&- a b)\nParams: a (number), b (number)\nReturns: number\nSubtracts second number from first, supports integers and floats"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn Number Number (-> Number)
          :tags $ #{} :builtin :internal
        '&/ $ %{} 'CodeEntry
          :doc "|internal function for division\nSyntax: (&/ a b)\nParams: a (number), b (number)\nReturns: number\nDivides first number by second, returns float result"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn Number Number (-> Number)
          :tags $ #{} :builtin :internal
          :tests $ [] $ %{} 'TestEntry (:name |divides-by-zero-to-nonfinite)
            :code $ quote $ do
              assert= |inf $ to-string $ &/ 1 0
              assert= |-inf $ to-string $ &/ -1 0
              assert= |NaN $ to-string $ &/ 0 0
              assert= |-0 $ to-string $ &/ -1 (&/ 1 0)
            :tags $ #{} :core :unit
        '&< $ %{} 'CodeEntry
          :doc "|internal function for less than comparison\nSyntax: (&< a b & values)\nParams: a (number), b (number), values (number, variadic)\nReturns: boolean\nReturns true if values are in ascending order"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn Number Number (-> Bool)
          :tags $ #{} :builtin :internal
          :tests $ [] $ %{} 'TestEntry (:name |compares-nan-as-unordered)
            :code $ quote $ let
                not-a-number $ &/ 0 0
              assert= false $ &< not-a-number 1
              assert= false $ &> not-a-number 1
              assert= false $ &< 1 not-a-number
              assert= false $ &< -0 0
              assert= true $ &< 1e308 $ &/ 1 0
            :tags $ #{} :core :unit
        '&<= $ %{} 'CodeEntry (:doc "|Less than or equal comparison for two values")
          :code $ quote $ defn &<= (a b)
            assert "|expects numbers for &<=" $ and (number? a) (number? b)
            if (&< a b) true $ &= a b
          :examples $ []
            quote $ assert= true $ &<= 3 5
            quote $ assert= true $ &<= 5 5
            quote $ assert= false $ &<= 5 3
          :schema $ quote $ Fn Number Number (-> Bool)
          :tags $ #{} :internal
        '&= $ %{} 'CodeEntry
          :doc "|Open-boundary structural deep-equality predicate `(&= a b)` without an `Eq` constraint.\nCompares scalars by value (`0` equals `-0`, `NaN` equals `NaN`), collections, structs, enums (including anonymous `::` tuples), `CirruQuote`, and `Buffer` recursively by structure/value, and `Fn`, `Ref`, and `BufList` by identity/path. Rejects host handles (`ExternalObject` / `FfiResource`) statically with `E_FN_ARG_TYPE_MISMATCH` (use `identical?`). Supported across Native, JS, and WASM (WASM requires non-colliding or boxed scalar ABI evidence and rejects colliding unboxed `Dynamic` scalars with `E_WASM_TARGET`)."
          :code $ quote &runtime-implementation
          :examples $ []
            quote $ &= (assert-type :k Dynamic) (assert-type :k Dynamic)
            quote $ assert= true $ &= (Some 1) (Some 1)
          :schema $ quote $ Fn A B (-> Bool) (:generics A B)
          :tags $ #{} :builtin
          :tests $ []
            %{} 'TestEntry (:name |compares-open-values-and-tuples-across-backends)
              :code $ quote $ let
                  dyn-tag $ assert-type :k Dynamic
                  dyn-str $ assert-type |k Dynamic
                  dyn-list $ assert-type ([] :a |b) Dynamic
                  dyn-map-a $ assert-type
                    {} (:a |one) (:b |two)
                    , Dynamic
                  dyn-map-b $ assert-type
                    {} (:b |two) (:a |one)
                    , Dynamic
                do
                  assert= true $ &= 0 -0
                  assert= false $ &= :k |k
                  assert= false $ &= dyn-tag dyn-str
                  assert= true $ &= dyn-tag :k
                  assert= true $ &= dyn-list $ [] :a |b
                  assert= true $ &= dyn-map-a dyn-map-b
                  assert= true $ &=
                    :: :entry 1 $ [] :x
                    :: :entry 1 $ [] :x
                  assert= false $ &= (:: :entry 1) (:: :entry 2)
                  assert= false $ &= (:: :entry 1) ([] :entry 1)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |compares-cirru-quotes-and-entry-structs)
              :code $ quote $ let
                  MockCodeEntry $ defstruct MockCodeEntry (:doc String) (:code CirruQuote)
                  MockFileEntry $ defstruct MockFileEntry (:ns Dynamic) (:defs Dynamic)
                  q1 $ cirru-quote $ + 1 2
                  q2 $ cirru-quote $ + 1 2
                  q3 $ cirru-quote $ + 1 3
                  c1 $ MockCodeEntry :doc |ok :code q1
                  c2 $ MockCodeEntry :doc |ok :code q2
                  c3 $ MockCodeEntry :doc |changed :code q2
                  f1 $ MockFileEntry :ns
                    {} (:doc |ns)
                      :code $ cirru-quote $ ns app.main
                    , :defs $ &{} 'main! c1
                  f2 $ MockFileEntry :ns
                    {}
                      :code $ cirru-quote $ ns app.main
                      :doc |ns
                    , :defs $ &{} 'main! c2
                  f3 $ MockFileEntry :ns
                    {} (:doc |ns)
                      :code $ cirru-quote $ ns app.main
                    , :defs $ &{} 'main! c3
                  not-a-number $ &/ 0 0
                do
                  assert= true $ &= q1 q2
                  assert= false $ &= q1 q3
                  assert= true $ &= (assert-type q1 Dynamic) (assert-type q2 Dynamic)
                  assert= true $ &= (assert-type f1 Dynamic) (assert-type f2 Dynamic)
                  assert= false $ &= (assert-type f1 Dynamic) (assert-type f3 Dynamic)
                  assert= true $ &= not-a-number not-a-number
              :tags $ #{} :core :unit
        '&> $ %{} 'CodeEntry
          :doc "|internal function for greater than comparison\nSyntax: (&> a b & values)\nParams: a (number), b (number), values (number, variadic)\nReturns: boolean\nReturns true if values are in descending order"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn Number Number (-> Bool)
          :tags $ #{} :builtin :internal
        '&>= $ %{} 'CodeEntry (:doc "|Greater than or equal comparison for two values")
          :code $ quote $ defn &>= (a b)
            assert "|expects numbers for &>=" $ and (number? a) (number? b)
            if (&> a b) true $ &= a b
          :examples $ []
            quote $ assert= true $ &>= 5 3
            quote $ assert= true $ &>= 5 5
            quote $ assert= false $ &>= 3 5
          :schema $ quote $ Fn Number Number (-> Bool)
          :tags $ #{} :internal
        '&assert-then $ %{} 'CodeEntry
          :doc "|Internal assertion continuation with the same failure message and output as assert."
          :code $ quote $ defmacro &assert-then (message xs success)
            quasiquote $ &let ()
              if
                not $ string? ~message
                raise $ str-spaced "|expects 1st argument to be string, got:" ~message
              if ~xs ~success $ &let ()
                eprintln "|Failed assertion:" $ format-to-lisp $ quote ~xs
                raise $ ~ $ &str:concat (&str:concat message "| ") (format-to-lisp xs)
          :schema $ quote $ Macro (Expr M) (Expr Bool) (Expr T)
            -> $ Expr T
            :generics M T
          :tags $ #{} :internal :macro
        '&assert-traits $ %{} 'CodeEntry (:doc "|运行时检查值是否具有所需的名义 trait 实现，成功时返回原值。")
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn T Trait (-> T) (:generics T)
          :tags $ #{} :builtin :control :internal
        '&atom:deref $ %{} 'CodeEntry
          :doc "|internal function for dereferencing a Ref\nSyntax: (&atom:deref r)\nParams: r (Ref)\nReturns: current value held by the Ref"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn (Ref T) (-> T) (:generics T)
          :tags $ #{} :builtin :internal :state
        '&buf-list:concat $ %{} 'CodeEntry
          :doc "|internal function for appending all elements of a list onto a mutable buffer list\\nSyntax: (&buf-list:concat buf xs)\\nParams: buf (buf-list), xs (list)\\nReturns: buf-list\\nMutates buf by appending all elements from xs; returns the same buf"
          :code $ quote &runtime-implementation
          :examples $ [] $ quote
            let
                buf $ &buf-list:new
              &buf-list:concat buf $ [] 1 2 3
              assert= 3 $ &buf-list:count buf
          :schema $ quote $ Fn (BufList T) (List T)
            -> $ BufList T
            :generics T
          :tags $ #{} :builtin :internal :state
        '&buf-list:count $ %{} 'CodeEntry
          :doc "|internal function for getting the element count of a mutable buffer list\\nSyntax: (&buf-list:count buf)\\nParams: buf (buf-list)\\nReturns: number\\nReturns the number of elements currently in the buffer"
          :code $ quote &runtime-implementation
          :examples $ [] $ quote
            let
                buf $ &buf-list:new
              &buf-list:push buf 42
              assert= 1 $ &buf-list:count buf
          :schema $ quote $ Fn (BufList T) (-> Number) (:generics T)
          :tags $ #{} :builtin :internal :state
        '&buf-list:new $ %{} 'CodeEntry
          :doc "|internal function for creating a new mutable buffer list\\nSyntax: (&buf-list:new)\\nParams: none\\nReturns: buf-list\\nCreates a new empty mutable append-only buffer list, used for efficient incremental accumulation before converting to an immutable list"
          :code $ quote &runtime-implementation
          :examples $ [] $ quote
            assert= 0 $ &buf-list:count $ &buf-list:new
          :schema $ quote $ Fn
            -> $ BufList Never
          :tags $ #{} :builtin :internal :state
        '&buf-list:push $ %{} 'CodeEntry
          :doc "|internal function for pushing an item onto a mutable buffer list\\nSyntax: (&buf-list:push buf item)\\nParams: buf (buf-list), item (any)\\nReturns: buf-list\\nMutates buf by appending item to end; returns the same buf"
          :code $ quote &runtime-implementation
          :examples $ [] $ quote
            let
                buf $ &buf-list:new
              &buf-list:push buf 10
              &buf-list:push buf 20
              assert= 2 $ &buf-list:count buf
          :schema $ quote $ Fn (BufList T) T
            -> $ BufList T
            :generics T
          :tags $ #{} :builtin :internal :state
        '&buf-list:to-list $ %{} 'CodeEntry
          :doc "|internal function for converting a mutable buffer list to an immutable list\\nSyntax: (&buf-list:to-list buf)\\nParams: buf (buf-list)\\nReturns: list\\nFreezes the mutable buffer into a regular immutable list"
          :code $ quote &runtime-implementation
          :examples $ [] $ quote
            let
                buf $ &buf-list:new
              &buf-list:push buf 1
              &buf-list:push buf 2
              assert= ([] 1 2) (&buf-list:to-list buf)
          :schema $ quote $ Fn (BufList T)
            -> $ List T
            :generics T
          :tags $ #{} :builtin :internal :state
          :tests $ []
            %{} 'TestEntry (:name |freezes-homogeneous-numbers-in-order)
              :code $ quote $ let
                  buf $ &buf-list:new
                &buf-list:push buf 10
                assert-type buf $ BufList Number
                &buf-list:concat buf $ [] 20 30
                let
                    frozen $ &buf-list:to-list buf
                  assert-type frozen $ List Number
                  &buf-list:push buf 40
                  assert= 4 $ &buf-list:count buf
                  assert= ([] 10 20 30) frozen
                  assert= ([] 10 20 30 40) (&buf-list:to-list buf)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |freezes-homogeneous-strings-in-order)
              :code $ quote $ let
                  buf $ &buf-list:new
                &buf-list:push buf |a
                assert-type buf $ BufList String
                &buf-list:concat buf $ [] |b |c
                let
                    frozen $ &buf-list:to-list buf
                  assert-type frozen $ List String
                  assert= 3 $ &buf-list:count buf
                  assert= ([] |a |b |c) frozen
              :tags $ #{} :core :unit
        '&buffer $ %{} 'CodeEntry
          :doc "|internal function for buffer operations\nSyntax: (&buffer & bytes)\nParams: bytes (zero or more BufferByte values: byte numbers 0..=255 or two-digit hex strings)\nReturns: buffer object\nCreates an immutable binary buffer (0 arguments produces an empty buffer)"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn (& BufferByte) (-> Buffer)
          :tags $ #{} :builtin :internal :state
          :tests $ []
            %{} 'TestEntry (:name |empty-buffer-roundtrip-and-length)
              :code $ quote $ let
                  empty-buf $ &buffer
                  from-empty $ .to-utf8-bytes |
                  sample $ &buffer |0a |ff 1
                assert= empty-buf from-empty
                assert= "|(&buffer)" $ .debug empty-buf
                assert= 0 $ .len empty-buf
                assert= 0 $ .count empty-buf
                assert= 0 $ count empty-buf
                assert= 0 $ &buffer:count empty-buf
                assert= 3 $ .len sample
                assert= 3 $ .count sample
                assert= 3 $ count sample
                assert= 3 $ &buffer:count sample
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |mixed-number-and-hex-string-bytes)
              :code $ quote $ let
                  from-nums $ &buffer 10 255 1
                  from-hex $ &buffer |0a |ff |01
                  mixed $ &buffer |0a 255 |01
                assert-type mixed Buffer
                assert= from-nums from-hex
                assert= from-nums mixed
                assert= "|(&buffer 0a ff 01)" $ .debug mixed
              :tags $ #{} :core :unit
        '&buffer:count $ %{} 'CodeEntry
          :doc "|internal primitive for getting the byte length of a Buffer; public code should use .len or count.\nSyntax: (&buffer:count buf)\nParams: buf (Buffer)\nReturns: Number"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn Buffer (-> Number)
          :tags $ #{} :builtin :internal
        '&buffer:from-utf8 $ %{} 'CodeEntry
          :doc "|internal primitive for encoding a String as UTF-8 bytes into an immutable Buffer; public code should use the String .to-utf8-bytes method.\nSyntax: (&buffer:from-utf8 s)\nParams: s (String)\nReturns: Buffer"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn String (-> Buffer)
          :tags $ #{} :builtin :internal
        '&buffer:to-utf8 $ %{} 'CodeEntry
          :doc "|internal primitive for decoding a Buffer as strict UTF-8 text; public code should use the Buffer .to-utf8 method.\nSyntax: (&buffer:to-utf8 Result buf)\nParams: Result (EnumDef), buf (Buffer)\nReturns: Result<String, String>"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn EnumDef Buffer
            -> $ Result String String
          :tags $ #{} :builtin :internal
        '&call-spread $ %{} 'CodeEntry
          :doc "|internal syntax for handling & spreading in function calls\nSyntax: (&call-spread fn args)\nParams: fn (function), args (list with spread)\nReturns: function call result\nHandles argument spreading in function calls"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn Fn (& Syntax) (-> T) (:generics T)
          :tags $ #{} :builtin :internal :macro :syntax
        '&case $ %{} 'CodeEntry
          :code $ quote $ defmacro &case (item default pattern & others)
            if
              not $ and (list? pattern)
                &= 2 $ &list:count pattern
              raise $ str-spaced "|`case` expects pattern in a pair, got:" pattern
            let
                x $ &list:nth pattern 0
                branch $ &list:nth pattern 1
              quasiquote $ if (&= ~item ~x) ~branch $ ~
                if (&list:empty? others) default $ quasiquote $ &case ~item ~default ~@others
          :schema $ quote $ Macro (Expr A) (Expr B) SyntaxList (& SyntaxList)
            -> $ Expr T
            :generics A B T
          :tags $ #{} :internal :macro
        '&cirru-nth $ %{} 'CodeEntry
          :doc "|internal function for Cirru nth operation\nSyntax: (&cirru-nth cirru-list index)\nParams: cirru-list (cirru quote list), index (number)\nReturns: cirru node\nGets nth element from Cirru list node, errors if index is out of bounds"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn CirruQuote Number (-> CirruQuote)
          :tags $ #{} :builtin :internal :macro :non-static-core
        '&cirru-quote:leaf-text $ %{} 'CodeEntry
          :doc "|internal function for reading the token of a leaf Cirru quote; not a public entry, use the CirruQuote .leaf-text method (Option<String>) instead.\nSyntax: (&cirru-quote:leaf-text quote)\nParams: quote (cirru-quote)\nReturns: the original token text of a leaf root, without interpreting a leading colon or bar\nRaises a type error for a list root"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn CirruQuote (-> String)
          :tags $ #{} :builtin :internal :macro :non-static-core
        '&cirru-quote:to-list $ %{} 'CodeEntry
          :doc "|internal function for converting Cirru quote to list; not a public entry, use the CirruQuote .to-list method (Option<List>) or .leaf-text (Option<String>) instead.\nSyntax: (&cirru-quote:to-list quote)\nParams: quote (cirru-quote)\nReturns: list for list roots, converting the tree recursively and keeping leaves as token strings\nRaises a type error for a leaf root since 0.33.0; earlier versions returned the token String although the schema says List"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn CirruQuote
            -> $ List CirruNode
          :tags $ #{} :builtin :internal :macro :non-static-core
        '&cirru-type $ %{} 'CodeEntry
          :doc "|internal function for getting Cirru type\nSyntax: (&cirru-type cirru-node)\nParams: cirru-node (cirru quote)\nReturns: keyword (:leaf or :list)\nReturns type of Cirru node, either :leaf for atoms or :list for expressions"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn CirruQuote (-> Tag)
          :tags $ #{} :builtin :internal :macro :non-static-core
        '&compare $ %{} 'CodeEntry
          :doc "|internal function for native comparison\nSyntax: (&compare a b)\nParams: a (any), b (any)\nReturns: number (-1, 0, or 1)\nPerforms three-way comparison returning -1 (less), 0 (equal), or 1 (greater)"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn A B (-> Number) (:generics A B)
          :tags $ #{} :builtin :internal
          :tests $ []
            %{} 'TestEntry (:name |orders-cross-type-values)
              :code $ quote $ do
                assert= -1 $ &compare 1 |1
                assert= 1 $ &compare |1 1
                assert= 0 $ &compare 1 1
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |orders-strings)
              :code $ quote $ do
                assert= -1 $ &compare |a |b
                assert= 1 $ &compare |b |a
                assert= 0 $ &compare |a |a
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |distinguishes-tag-from-string)
              :code $ quote $ do
                assert= -1 $ &compare :a |a
                assert= 1 $ &compare |a :a
                assert= 0 $ &compare :a :a
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |orders-nan-last)
              :code $ quote $ let
                  not-a-number $ sqrt -1
                assert= 1 $ &compare not-a-number 1
                assert= -1 $ &compare 1 not-a-number
                assert= 1 $ &compare not-a-number $ &/ 1 0
                assert= 0 $ &compare not-a-number not-a-number
                assert= 0 $ &compare 0 -0
                assert= -1 $ &compare (&/ -1 0) -1
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |orders-runtime-built-strings)
              :code $ quote $ let
                  later $ &str:concat |a |z
                  earlier $ &str:concat |a |b
                do
                  assert= 1 $ &compare later earlier
                  assert= -1 $ &compare earlier later
                  assert= 0 $ &compare later $ &str:concat |a |z
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |orders-unicode-scalars-for-strings)
              :code $ quote $ let
                  bmp-high $ char-from-code 57344
                  astral "|😀"
                do
                  assert= -1 $ &compare bmp-high astral
                  assert= 1 $ &compare astral bmp-high
                  assert= 0 $ &compare astral "|😀"
              :tags $ #{} :core :unicode :unit
            %{} 'TestEntry (:name |orders-unicode-scalars-for-tags)
              :code $ quote $ let
                  bmp-tag $ &turn-tag $ char-from-code 57344
                  astral-tag $ &turn-tag "|😀"
                do
                  assert= -1 $ &compare bmp-tag astral-tag
                  assert= 1 $ &compare astral-tag bmp-tag
                  assert= 0 $ &compare astral-tag $ &turn-tag "|😀"
              :tags $ #{} :core :unicode :unit
            %{} 'TestEntry (:name |orders-fractions-in-heap-address-range)
              :code $ quote $ do
                assert= -1 $ &compare 16392.5 16392.75
                assert= 1 $ &compare 16392.75 16392.5
                assert= 0 $ &compare 16392.5 16392.5
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |orders-numbers-before-runtime-strings)
              :code $ quote $ let
                  text $ &str:concat |a |z
                do
                  assert= -1 $ &compare 7 text
                  assert= 1 $ &compare text 7
                  assert= -1 $ &compare 1.5 text
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |orders-cirru-quotes-and-traits)
              :code $ quote $ let
                  t1 $ deftrait CompareTraitA $ .label
                    Fn Self $ -> String
                  t2 $ deftrait CompareTraitB $ .label
                    Fn Self $ -> String
                  ord12 $ &compare t1 t2
                  ord21 $ &compare t2 t1
                do
                  assert= -1 $ &compare (quote a) (quote b)
                  assert= 1 $ &compare (quote b) (quote a)
                  assert= -1 $ &compare (quote a)
                    quote $ a
                  assert= 1 $ &compare
                    quote $ a
                    quote a
                  assert= -1 $ &compare
                    quote $ a
                    quote $ a b
                  assert= -1 $ &compare
                    quote $ a b
                    quote $ a c
                  assert= 0 $ &compare
                    quote $ a
                    quote $ a
                  assert= 0 $ &compare t1 t1
                  assert "|distinct traits compare nonzero" $ not $ &= 0 ord12
                  assert= ord12 $ negate ord21
              :tags $ #{} :core :unit
        '&core-any-box-impls $ %{} 'CodeEntry
          :doc "|Built-in implementation list for closed Any boxes: Debug only."
          :code $ quote $ def &core-any-box-impls
            [] $ &impl::new Debug internal/&core-debug-impl
          :schema $ quote $ List Impl
          :tags $ #{} :internal
          :tests $ []
            %{} 'TestEntry (:name |any-box-roundtrip-scalars-and-debug)
              :code $ quote $ let
                  box-num $ any:box 42
                  box-tag $ any:box :ok
                  box-bool $ any:box true
                  box-nil $ any:box nil
                  box-unit $ any:box &unit
                assert= :any-box $ &type-of box-num
                assert= "|(&any-box)" $ .debug box-num
                assert= "|(&any-box)" $ str box-num
                match (any:downcast box-num Number)
                  (:some v)
                    assert= 43 $ &+ v 1
                  (:none) (assert= true false)
                match (any:downcast box-num String)
                  (:some _) (assert= true false)
                  (:none) (assert= true true)
                match (any:downcast box-tag Tag)
                  (:some v) (assert= :ok v)
                  (:none) (assert= true false)
                match (any:downcast box-bool Bool)
                  (:some v) (assert= true v)
                  (:none) (assert= true false)
                match (any:downcast box-nil Nil)
                  (:some v) (assert= nil v)
                  (:none) (assert= true false)
                match (any:downcast box-unit Unit)
                  (:some v) (assert= &unit v)
                  (:none) (assert= true false)
              :tags $ #{} :core :unit
            %{} 'TestEntry
              :name |any-box-distinguishes-int32-number-and-false-zero
              :code $ quote $ let
                  b-false $ any:box false
                  b-zero $ any:box 0
                  b-i32 $ any:box $ assert-type 42 Int32
                  b-num $ any:box 42
                  b-s1 $ any:box |hello
                  b-s2 $ any:box $ &str:concat |hel |lo
                  b-s3 $ any:box |world
                assert= false $ &= b-false b-zero
                assert= false $ &= b-i32 b-num
                assert= true $ &= b-s1 b-s2
                assert= false $ &= b-s1 b-s3
                assert= (&hash b-s1) (&hash b-s2)
                match (any:downcast b-i32 Number)
                  (:some _) (assert= true false)
                  (:none) (assert= true true)
                match (any:downcast b-i32 Int32)
                  (:some v)
                    assert= (assert-type 42 Int32) v
                  (:none) (assert= true false)
                match (any:downcast b-num Int32)
                  (:some _) (assert= true false)
                  (:none) (assert= true true)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |any-box-containers-option-result-and-union)
              :code $ quote $ let
                  nums $ assert-type ([] 1 2 3) (List Number)
                  b-list $ any:box nums
                  opt $ assert-type (Some 9) (Option Number)
                  b-opt $ any:box opt
                  res $ assert-type (Result :ok |done) (Result String Number)
                  b-res $ any:box res
                  jv $ JsonValue :number 7
                  b-jv $ any:box jv
                  cn $ assert-type |leaf CirruNode
                  b-cn $ any:box cn
                match
                  any:downcast b-list $ List Number
                  (:some xs)
                    assert= ([] 1 2 3) xs
                  (:none) (assert= true false)
                match
                  any:downcast b-list $ List String
                  (:some _) (assert= true false)
                  (:none) (assert= true true)
                match
                  any:downcast b-opt $ Option Number
                  (:some inner)
                    match inner
                      (:some n) (assert= 9 n)
                      (:none) (assert= true false)
                  (:none) (assert= true false)
                match
                  any:downcast b-opt $ Option String
                  (:some _) (assert= true false)
                  (:none) (assert= true true)
                match
                  any:downcast b-res $ Result String Number
                  (:some inner)
                    match inner
                      (:ok s) (assert= |done s)
                      (:err _) (assert= true false)
                  (:none) (assert= true false)
                match (any:downcast b-jv JsonValue)
                  (:some parsed) (assert= jv parsed)
                  (:none) (assert= true false)
                match (any:downcast b-cn CirruNode)
                  (:some node)
                    match node
                      (String s) (assert= |leaf s)
                      (List _) (assert= true false)
                  (:none) (assert= true false)
                match (any:downcast b-cn String)
                  (:some _) (assert= true false)
                  (:none) (assert= true true)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |any-box-heterogeneous-map-string-any)
              :code $ quote $ let
                  m1 $ assert-type
                    {}
                      |count $ any:box 1
                      |label $ any:box |ok
                      |items $ any:box $ assert-type ([] 10 20) (List Number)
                    Map String Any
                  m2 $ assert-type
                    {}
                      |count $ any:box 1
                      |label $ any:box $ &str:concat |o |k
                      |items $ any:box $ assert-type ([] 10 20) (List Number)
                    Map String Any
                assert= m1 m2
                match (get m1 |count)
                  (:some b)
                    match (any:downcast b Number)
                      (:some v) (assert= 1 v)
                      (:none) (assert= true false)
                  (:none) (assert= true false)
                match (get m1 |label)
                  (:some b)
                    match (any:downcast b String)
                      (:some v) (assert= |ok v)
                      (:none) (assert= true false)
                  (:none) (assert= true false)
                match (get m1 |items)
                  (:some b)
                    match
                      any:downcast b $ List Number
                      (:some v)
                        assert= ([] 10 20) v
                      (:none) (assert= true false)
                  (:none) (assert= true false)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |any-box-roundtrip-dyn-trait)
              :code $ quote $ let
                  d-str $ dyn:box 42 ToString
                  d-cnt $ dyn:box |hello Countable
                  b-str $ any:box d-str
                  b-cnt $ any:box d-cnt
                assert= :any-box $ &type-of b-str
                assert= "|(&any-box)" $ .debug b-str
                assert= false $ &= b-str b-cnt
                match
                  any:downcast b-str $ Dyn ToString
                  (:some item)
                    do
                      assert= |42 $ .to-string item
                      assert= "|(&dyn ToString)" $ &str item
                      assert= true $ &= item d-str
                  (:none) (assert= true false)
                match
                  any:downcast b-str $ Dyn Countable
                  (:some _) (assert= true false)
                  (:none) (assert= true true)
                match
                  any:downcast b-cnt $ Dyn Countable
                  (:some item)
                    do
                      assert= 5 $ .count item
                      assert= "|(&dyn Countable)" $ &str item
                      assert= true $ &= item d-cnt
                  (:none) (assert= true false)
                match
                  any:downcast b-cnt $ Dyn ToString
                  (:some _) (assert= true false)
                  (:none) (assert= true true)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |preserves-scalar-identity-through-replacements)
              :code $ quote $ let
                  apply-many $ fn (base changes)
                    fn-type $ Fn Any
                      List $ Option Any
                      -> Any
                    match (destruct-list changes)
                      (:none) base
                      (:some change rest)
                        match change
                          (:none) (recur base rest)
                          (:some replacement) (recur replacement rest)
                  bool-result $ apply-many (any:box 1)
                    []
                      Some $ any:box false
                      Some $ any:box true
                  num-result $ apply-many (any:box false)
                    []
                      Some $ any:box 1
                      Some $ any:box 0
                  false-result $ apply-many (any:box true)
                    []
                      Some $ any:box 0
                      Some $ any:box false
                  one-result $ apply-many (any:box 0)
                    []
                      Some $ any:box true
                      Some $ any:box 1
                assert= (Some true) (any:downcast bool-result Bool)
                assert= None $ any:downcast bool-result Number
                assert= (Some 0) (any:downcast num-result Number)
                assert= None $ any:downcast num-result Bool
                assert= (Some false) (any:downcast false-result Bool)
                assert= None $ any:downcast false-result Number
                assert= (Some 1) (any:downcast one-result Number)
                assert= None $ any:downcast one-result Bool
              :tags $ #{} :core :unit
        '&core-buf-list-impls $ %{} 'CodeEntry
          :doc "|Built-in implementation list for BufList: Debug."
          :code $ quote $ def &core-buf-list-impls
            [] $ &impl::new Debug internal/&core-debug-impl
          :schema $ quote $ List Impl
          :tags $ #{} :internal
          :tests $ [] $ %{} 'TestEntry (:name |implements-debug-for-buf-list)
            :code $ quote $ let
                buf $ &buf-list:new
              assert= "|(&buf-list count=0)" $ buf .debug
              &buf-list:push buf 1
              assert= "|(&buf-list count=1)" $ buf .debug
            :tags $ #{} :core :unit
        '&core-buffer-impls $ %{} 'CodeEntry
          :doc "|Built-in implementation list for Buffer: public methods plus Debug, Eq, Hash, Len and Countable."
          :code $ quote $ def &core-buffer-impls
            [] &core-buffer-methods (&impl::new Debug internal/&core-debug-impl) (&impl::new Eq internal/&core-eq-impl) (&impl::new Hash internal/&core-hash-impl) (&impl::new Len internal/&core-len-buffer-impl) (&impl::new Countable internal/&core-countable-buffer-impl)
          :schema $ quote $ List Impl
          :tags $ #{} :internal
          :tests $ [] $ %{} 'TestEntry (:name |implements-debug-eq-and-hash-for-buffer)
            :code $ quote $ let
                a $ &buffer 10 255
                b $ &buffer 10 255
                c $ &buffer 10 1
                zero-buf $ &buffer 0
                empty-buf $ &buffer
              assert= "|(&buffer 0a ff)" $ a .debug
              assert= "|(&buffer 00)" $ zero-buf .debug
              assert= "|(&buffer)" $ empty-buf .debug
              assert= 2 $ a .len
              assert= 2 $ a .count
              assert= 2 $ count a
              assert= 0 $ empty-buf .len
              assert= 0 $ count empty-buf
              assert= true $ a .eq? b
              assert= false $ a .eq? c
              assert= true $ = a b
              assert= false $ = a c
              assert= (hash a) (a .hash)
              assert= (hash a) (hash b)
              assert= ([] a c)
                distinct $ [] a b c
              assert-traits a Debug Eq Hash Len Countable
            :tags $ #{} :core :unit
        '&core-buffer-methods $ %{} 'CodeEntry
          :doc "|Buffer 公开方法：.to-utf8 严格按 UTF-8 解码并返回 Result<String, String>。"
          :code $ quote $ def &core-buffer-methods
            &impl::new :&core-buffer-methods $ :: :to-utf8 buffer:to-utf8
          :schema $ quote Impl
          :tags $ #{} :internal
          :tests $ [] $ %{} 'TestEntry (:name |exposes-buffer-methods)
            :code $ quote $ do
              assert= :method $ &type-of .to-utf8
              assert= (Result :ok |hi)
                .to-utf8 $ str:to-utf8-bytes |hi
            :tags $ #{} :core :unit
        '&core-cirru-quote-impls $ %{} 'CodeEntry
          :doc "|Built-in implementation list for CirruQuote: public methods plus Debug/Eq/Hash."
          :code $ quote $ def &core-cirru-quote-impls
            [] &core-cirru-quote-methods (&impl::new Debug internal/&core-debug-impl) (&impl::new Eq internal/&core-eq-impl) (&impl::new Hash internal/&core-hash-impl)
          :schema $ quote $ List Impl
          :tags $ #{} :internal
        '&core-cirru-quote-methods $ %{} 'CodeEntry
          :doc "|CirruQuote 公开方法：.list?、.leaf?、.to-list、.leaf-text；形状不匹配时返回 :none，不抛错。"
          :code $ quote $ def &core-cirru-quote-methods
            &impl::new :&core-cirru-quote-methods (:: :list? cirru-quote:list?) (:: :leaf? cirru-quote:leaf?) (:: :to-list cirru-quote:to-list) (:: :leaf-text cirru-quote:leaf-text)
          :schema $ quote Impl
          :tags $ #{} :internal
          :tests $ []
            %{} 'TestEntry (:name |exposes-cirru-quote-methods)
              :code $ quote $ let
                  q-leaf $ cirru-quote x
                  q-list $ cirru-quote $ x y
                do
                  assert= :method $ &type-of .list?
                  assert= false $ fn? .list?
                  assert= true $ .leaf? q-leaf
                  assert= false $ .list? q-leaf
                  assert= (Some |x) (.leaf-text q-leaf)
                  assert= true $ .list? q-list
                  assert=
                    Some $ [] |x |y
                    .to-list q-list
              :tags $ #{} :core :unit
            %{} 'TestEntry (:expect-trap |quote-receiver-failed) (:name |propagates-receiver-errors)
              :code $ quote $ let
                  broken-quote $ fn ()
                    fn-type $ Fn $ -> CirruQuote
                    raise |quote-receiver-failed
                .to-list $ broken-quote
              :tags $ #{} :cirru-quote-contract :core :unit
            %{} 'TestEntry (:expect-trap |quote-receiver-failed) (:name |propagates-leaf-text-receiver-error)
              :code $ quote $ let
                  broken-quote $ fn ()
                    fn-type $ Fn $ -> CirruQuote
                    raise |quote-receiver-failed
                .leaf-text $ broken-quote
              :tags $ #{} :cirru-quote-contract :core :unit
            %{} 'TestEntry (:expect-trap |quote-receiver-failed) (:name |propagates-list-pred-receiver-error)
              :code $ quote $ let
                  broken-quote $ fn ()
                    fn-type $ Fn $ -> CirruQuote
                    raise |quote-receiver-failed
                .list? $ broken-quote
              :tags $ #{} :cirru-quote-contract :core :unit
            %{} 'TestEntry (:expect-trap |quote-receiver-failed) (:name |propagates-leaf-pred-receiver-error)
              :code $ quote $ let
                  broken-quote $ fn ()
                    fn-type $ Fn $ -> CirruQuote
                    raise |quote-receiver-failed
                .leaf? $ broken-quote
              :tags $ #{} :cirru-quote-contract :core :unit
        '&core-def-impls $ %{} 'CodeEntry
          :doc "|Built-in implementation list for first-class definition/trait/impl metadata values: Debug, Eq and Hash."
          :code $ quote $ def &core-def-impls
            [] (&impl::new Debug internal/&core-debug-impl) (&impl::new Eq internal/&core-eq-impl) (&impl::new Hash internal/&core-hash-impl)
          :schema $ quote $ List Impl
          :tags $ #{} :internal
          :tests $ []
            %{} 'TestEntry (:name |implements-debug-eq-and-hash-for-def-values)
              :code $ quote $ let
                  sample-impl $ &impl::new :SampleImpl
                  other-impl $ &impl::new :OtherImpl
                assert= true $ >
                  count $ FsPath .debug
                  , 0
                assert= true $ FsPath .eq? FsPath
                assert= false $ &= FsPath HttpBody
                assert= (hash FsPath) (FsPath .hash)
                assert= true $ >
                  count $ HttpBody .debug
                  , 0
                assert= true $ HttpBody .eq? HttpBody
                assert= (hash HttpBody) (HttpBody .hash)
                assert= true $ >
                  count $ CirruNode .debug
                  , 0
                assert= true $ CirruNode .eq? CirruNode
                assert= (hash CirruNode) (CirruNode .hash)
                assert= true $ >
                  count $ Hash .debug
                  , 0
                assert= true $ Hash .eq? Hash
                assert= false $ Hash .eq? Eq
                assert= (hash Hash) (Hash .hash)
                assert= true $ >
                  count $ sample-impl .debug
                  , 0
                assert= true $ sample-impl .eq? sample-impl
                assert= false $ sample-impl .eq? other-impl
                assert= (hash sample-impl) (sample-impl .hash)
                assert-traits FsPath Debug Eq Hash
                assert-traits HttpBody Debug Eq Hash
                assert-traits CirruNode Debug Eq Hash
                assert-traits Hash Debug Eq Hash
                assert-traits sample-impl Debug Eq Hash
                let
                    m1 .list?
                    m2 .leaf?
                  assert= true $ = m1 m1
                  assert= false $ = m1 m2
                  assert= true $ m1 .eq? m1
                  assert= false $ m1 .eq? m2
                  assert= (hash m1) (m1 .hash)
                  assert= |.list? $ m1 .debug
                  assert-traits m1 Debug Eq Hash
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |verifies-builtin-trait-assertions)
              :code $ quote $ let
                  u &unit
                  t :alpha
                  b false
                  n nil
                  buf $ &buf-list:new
                assert-traits u Debug Eq Hash Compare
                assert-traits t Debug Eq Hash Compare ToString
                assert-traits b Debug Eq Hash Compare ToString
                assert-traits n Debug Eq Hash Compare
                assert-traits buf Debug
              :tags $ #{} :core :unit
            %{} 'TestEntry
              :name |struct-def-trait-dispatch-ignores-instance-impls
              :code $ quote $ let
                  fs-path $ FsPath :value |demo.txt
                  opt-some $ Some 1
                assert= (hash FsPath) (FsPath .hash)
                assert= (hash Option) (Option .hash)
                assert= (hash FsPath) (&trait-call Hash :hash FsPath)
                assert= (hash Option) (&trait-call Hash :hash Option)
                assert= true $ &= FsPath $ assert-traits FsPath Debug
                assert= true $ &= FsPath $ assert-traits FsPath Eq
                assert= true $ &= FsPath $ assert-traits FsPath Hash
                assert= true $ &= Option $ assert-traits Option Hash
                assert= true $ &= fs-path $ assert-traits fs-path FsPathOps
                assert= true $ &= opt-some $ assert-traits opt-some OptionOps
                assert= true $ >
                  count $ &trait-call Debug :debug FsPath
                  , 0
                assert= true $ try
                  do (assert-traits FsPath FsPathOps) false
                  fn (_err) true
                assert= true $ try
                  do (assert-traits Option OptionOps) false
                  fn (_err) true
              :tags $ #{} :core :unit
        '&core-enum-impls $ %{} 'CodeEntry (:doc "|Built-in implementation list for enum values.")
          :code $ quote $ def &core-enum-impls
            [] &core-enum-methods (&impl::new Debug internal/&core-debug-impl) (&impl::new Eq internal/&core-eq-impl) (&impl::new Hash internal/&core-hash-impl) (&impl::new Countable internal/&core-countable-enum-impl) (&impl::new Contains internal/&core-contains-enum-impl) (&impl::new ContainsIndex internal/&core-contains-index-enum-impl)
              &impl::new Sequence
                :: :&associated-types $ [] $ [] :Item 'Dynamic
                :: :first $ fn (x)
                  fn-type $ Fn T
                    -> $ Option Dynamic
                    :generics T
                    :open :reflect
                  if
                    &= 0 $ &enum:count x
                    , None $ Some $ &enum:nth x 0
                :: :last $ fn (x)
                  fn-type $ Fn T
                    -> $ Option Dynamic
                    :generics T
                    :open :reflect
                  if
                    &= 0 $ &enum:count x
                    , None $ Some $ &enum:nth x
                      &- (&enum:count x) 1
                :: :nth $ fn (x i)
                  fn-type $ Fn T Number
                    -> $ Option Dynamic
                    :generics T
                    :open :reflect
                  if
                    and (number? i) (&>= i 0)
                      &< i $ &enum:count x
                    Some $ &enum:nth x i
                    , None
              &impl::new Lookup
                :: :&associated-types $ [] ([] :Key 'Number) ([] :Value 'Dynamic)
                :: :get $ fn (x i)
                  fn-type $ Fn T Number
                    -> $ Option Dynamic
                    :generics T
                    :open :reflect
                  if
                    and (number? i) (&>= i 0)
                      &< i $ &enum:count x
                    Some $ &enum:nth x i
                    , None
              &impl::new Updatable
                :: :&associated-types $ [] ([] :Key 'Number) ([] :Value 'Dynamic)
                :: :update $ fn (x k f)
                  fn-type $ Fn T Number
                    Fn Dynamic (-> Dynamic) (:features :pass)
                    -> T
                    :generics T
                    :open :reflect
                  &enum:assoc x k $ f $ &enum:nth x k
              &impl::new Associable
                :: :&associated-types $ [] ([] :Key 'Number) ([] :Value 'Dynamic)
                :: :assoc &enum:assoc
              &impl::new ContainsKey
                :: :&associated-types $ [] $ [] :Key 'Number
                :: :contains? $ fn (x k)
                  fn-type $ Fn T Number (-> Bool) (:generics T)
                  if (number? k)
                    if (&>= k 0)
                      &< k $ &enum:count x
                      , false
                    raise "|Enum .contains? expected a Number index"
              &impl::new EmptyCheck $ :: :empty? $ fn (x)
                fn-type $ Fn T (-> Bool) (:generics T)
                &= 0 $ &enum:count x
          :schema $ quote $ List Impl
          :tags $ #{} :internal
          :tests $ []
            %{} 'TestEntry (:name |count-has-one-dispatch-origin)
              :code $ quote $ let
                  count-of $ fn (v)
                    fn-type $ Fn T (-> Number) (:generics T)
                      :where $ T Countable
                    .count v
                assert= 2 $ count-of $ Some 1
                assert= 1 $ count-of None
              :tags $ #{} :unit
            %{} 'TestEntry (:name |contains-has-one-dispatch-origin)
              :code $ quote $ let
                  has-index? $ fn (v i)
                    fn-type $ Fn JsonValue Number $ -> Bool
                    .contains? v i
                assert= true $ has-index? (JsonValue :number 1) 1
                assert= false $ has-index? (JsonValue :number 1) 2
                assert= false $ has-index? (JsonValue :number 1) -1
                assert= true $ has-index? (JsonValue :null) 0
              :tags $ #{} :unit
            %{} 'TestEntry (:name |contains-preserves-number-range)
              :code $ quote $ let
                  has-index? $ fn (value index)
                    fn-type $ Fn JsonValue Number $ -> Bool
                    .contains? value index
                  present $ JsonValue :number 1
                  absent $ JsonValue :null
                assert= true $ has-index? present 0
                assert= true $ has-index? present -0
                assert= true $ has-index? present 1
                assert= true $ has-index? present 1.5
                assert= false $ has-index? present 2
                assert= false $ has-index? present -0.5
                assert= false $ has-index? present $ / 1 0
                assert= false $ has-index? present $ / -1 0
                assert= false $ has-index? present $ / 0 0
                assert= true $ has-index? absent 0
                assert= true $ has-index? absent 0.5
                assert= false $ has-index? absent 1
              :tags $ #{} :enum-contains :unit
            %{} 'TestEntry (:name |contains-specializes-generic-number-keys)
              :code $ quote $ let
                  has-index? $ fn (value key)
                    fn-type $ Fn JsonValue K (-> Bool) (:generics K)
                    .contains? value key
                  present $ JsonValue :number 1
                assert= true $ has-index? present 0
                assert= true $ has-index? present -0
                assert= true $ has-index? present 1.5
                assert= false $ has-index? present 2
                assert= false $ has-index? present $ / 0 0
              :tags $ #{} :enum-contains :unit
        '&core-enum-methods $ %{} 'CodeEntry
          :code $ quote $ def &core-enum-methods
            &impl::new :&core-enum-methods (:: :assoc &enum:assoc)
              :: :empty? $ defn &enum:empty?-impl (x)
                fn-type $ Fn T (-> Bool) (:generics T)
                &= 0 $ &enum:count x
              :: :contains? $ fn (x k)
                fn-type $ Fn T K (-> Bool) (:generics T K)
                if (number? k)
                  if (&>= k 0)
                    &< k $ &enum:count x
                    , false
                  raise "|Enum .contains? expected a Number index"
          :schema $ quote Impl
          :tags $ #{} :internal
          :tests $ []
            %{} 'TestEntry (:name |enum-empty-option-tag-count)
              :code $ quote $ let
                  no-payload None
                  some-payload $ Some 1
                assert= false $ empty? no-payload
                assert= false $ empty? some-payload
                assert= 1 $ count no-payload
                assert= 2 $ count some-payload
              :tags $ #{} :core :enum-empty-proof :unit
            %{} 'TestEntry (:name |enum-empty-result-tag-count)
              :code $ quote $ let
                  ok-payload $ Result :ok 0
                  err-payload $ Result :err |error
                assert= false $ empty? ok-payload
                assert= false $ empty? err-payload
                assert= 2 $ count ok-payload
                assert= 2 $ count err-payload
              :tags $ #{} :core :enum-empty-proof :unit
        '&core-fn-impls $ %{} 'CodeEntry (:doc "|Built-in implementation list for fn")
          :code $ quote $ def &core-fn-impls
            [] &core-fn-methods $ &impl::new Debug internal/&core-debug-impl
          :schema $ quote $ List Impl
          :tags $ #{} :internal
        '&core-fn-methods $ %{} 'CodeEntry
          :code $ quote $ def &core-fn-methods
            &impl::new :&core-fn-methods
              :: :call $ defn &fn:call (f & args)
                fn-type $ Fn Fn (& Dynamic) (-> Dynamic) (:features :pass) (:open :reflect)
                f & args
              :: :call-args $ defn &fn:call-args (f args)
                fn-type $ Fn Fn (List T) (-> Dynamic) (:generics T) (:features :pass) (:open :reflect)
                f & args
              :: :map &fn:map
              :: :bind &fn:bind
              :: :mappend &fn:mappend
              :: :apply &fn:apply
          :schema $ quote Impl
          :tags $ #{} :internal
          :tests $ []
            %{} 'TestEntry (:name |typed-invocation)
              :code $ quote $ let
                  f $ fn (v)
                    fn-type $ Fn Number $ -> Number
                    &+ v 1
                  keep $ fn (x)
                    fn-type $ Fn T (-> T) (:generics T)
                    , x
                assert= 42 $ assert-type (.call f 41) Number
                assert= (f 41) (f .call 41)
                assert= |ok $ assert-type (.call keep |ok) String
                assert= 42 $ assert-type
                  .call-args f $ [] 41
                  , Number
              :tags $ #{} :core :fn-invocation :unit
            %{} 'TestEntry (:name |invocation-evaluation-order)
              :code $ quote $ let
                  state $ ref 0
                  step $ fn (n)
                    fn-type $ Fn Number (-> Number) (:features :state)
                    reset! state $ &+ (&* @state 10) n
                    , n
                  f $ fn (a b)
                    fn-type $ Fn Number Number $ -> Number
                    &+ a b
                  value $ .call
                    do (step 1) f
                    step 2
                    step 3
                assert= ([] 5 123) ([] value @state)
              :tags $ #{} :core :fn-invocation :unit
        '&core-list-impls $ %{} 'CodeEntry
          :doc "|Built-in implementation list for list\nNOTE: ordering matters; &core-list-methods must come before internal/&core-add-list-impl, otherwise list .add may be shadowed by Add trait :add."
          :code $ quote $ def &core-list-impls
            [] &core-list-methods (&impl::new Debug internal/&core-debug-impl) (&impl::new Eq internal/&core-eq-impl) (&impl::new Hash internal/&core-hash-impl) (&impl::new Add internal/&core-add-list-impl) (&impl::new Len internal/&core-len-list-impl)
              &impl::new Mappable
                :: :&associated-types $ [] ([] :Item 'T)
                  [] ([] :Mapped 'B)
                    quote $ List B
                :: :map &list:map
              &impl::new Countable internal/&core-countable-list-impl
              &impl::new Sliceable $ :: :slice internal/&slice-list
              &impl::new Emptyable $ :: :empty &list:empty
              &impl::new Sequence
                :: :&associated-types $ [] $ [] :Item 'T
                :: :first &list:first
                :: :last &list:last
                :: :nth internal/&seq-list-nth
              &impl::new Lookup
                :: :&associated-types $ [] ([] :Key 'Number) ([] :Value 'T)
                :: :get internal/&seq-list-nth
              &impl::new Iterable
                :: :&associated-types $ [] $ [] :Item 'T
                :: :any? internal/&iter-list-any?
                :: :every? internal/&iter-list-every?
                :: :each internal/&iter-list-each
              &impl::new Filterable
                :: :&associated-types $ [] ([] :Item 'T)
                  [] :Output $ quote $ List T
                :: :filter &list:filter
              &impl::new Searchable
                :: :&associated-types $ [] $ [] :Member 'T
                :: :includes? &list:includes?
              &impl::new Updatable
                :: :&associated-types $ [] ([] :Key 'Number) ([] :Value 'T)
                :: :update internal/&update-list
              &impl::new Associable
                :: :&associated-types $ [] ([] :Key 'Number) ([] :Value 'T)
                :: :assoc &list:assoc
              &impl::new Dissociable
                :: :&associated-types $ [] $ [] :Key 'Number
                :: :dissoc &list:dissoc
              &impl::new ContainsKey
                :: :&associated-types $ [] $ [] :Key 'Number
                :: :contains? &list:contains?
              &impl::new EmptyCheck $ :: :empty? &list:empty?
          :schema $ quote $ List Impl
          :tags $ #{} :internal
        '&core-list-methods $ %{} 'CodeEntry
          :code $ quote $ def &core-list-methods
            &impl::new :&core-list-methods (:: :append append) (:: :assoc &list:assoc) (:: :assoc-after &list:assoc-after) (:: :assoc-before &list:assoc-before) (:: :butlast butlast) (:: :concat &list:concat) (:: :contains-index? &list:contains?) (:: :drop drop) (:: :empty &list:empty) (:: :empty? &list:empty?) (:: :filter-not filter-not) (:: :find find) (:: :find-index find-index) (:: :find-last &list:find-last) (:: :find-last-index &list:find-last-index) (:: :flat-map mapcat) (:: :fold fold) (:: :foldl foldl) (:: :group-by group-by) (:: :index-of index-of) (:: :intersperse intersperse) (:: :join-string join-string) (:: :last-index-of &list:last-index-of) (:: :map &list:map) (:: :map-indexed map-indexed) (:: :mappend &list:mappend) (:: :max &list:max) (:: :min &list:min) (:: :prepend prepend) (:: :reverse &list:reverse) (:: :slice internal/&slice-list) (:: :sort sort) (:: :sort-by &list:sort-by) (:: :take take) (:: :take-last take-last) (:: :to-set &list:to-set) (:: :rest &list:rest) (:: :dissoc &list:dissoc) (:: :to-list identity) (:: :map-pair &list:map-pair) (:: :filter-pair &list:filter-pair) (:: :apply &list:apply) (:: :flatten &list:flatten) (:: :chunks chunks) (:: :zip zip) (:: :enumerate enumerate) (:: :find-map find-map) (:: :partition partition) (:: :frequencies frequencies) (:: :distinct distinct) (:: :take-while take-while) (:: :drop-while drop-while) (:: :unzip unzip) (:: :min-by list:min-by) (:: :max-by list:max-by) (:: :split-at list:split-at) (:: :windows list:windows) (:: :dedup list:dedup) (:: :try-map try-map) (:: :try-fold try-fold)
          :schema $ quote Impl
          :tags $ #{} :internal
        '&core-map-impls $ %{} 'CodeEntry (:doc "|Built-in implementation list for map")
          :code $ quote $ def &core-map-impls
            [] &core-map-methods (&impl::new Debug internal/&core-debug-impl) (&impl::new Eq internal/&core-eq-impl) (&impl::new Hash internal/&core-hash-impl) (&impl::new Len internal/&core-len-map-impl)
              &impl::new Mappable
                :: :&associated-types $ []
                  [] :Item $ quote $ Tuple K V
                  [] ([] :Mapped 'B)
                    quote $ Map Dynamic Dynamic
                :: :map &map:map
              &impl::new Countable internal/&core-countable-map-impl
              &impl::new Emptyable $ :: :empty &map:empty
              &impl::new Lookup
                :: :&associated-types $ [] ([] :Key 'K) ([] :Value 'V)
                :: :get &map:get
              &impl::new Iterable
                :: :&associated-types $ [] $ [] :Item
                  quote $ Tuple K V
                :: :any? internal/&iter-map-any?
                :: :every? internal/&iter-map-every?
                :: :each internal/&iter-map-each
              &impl::new Filterable
                :: :&associated-types $ []
                  [] :Item $ quote $ Tuple K V
                  [] :Output $ quote $ Map K V
                :: :filter &map:filter
              &impl::new Searchable
                :: :&associated-types $ [] $ [] :Member 'V
                :: :includes? &map:includes?
              &impl::new Updatable
                :: :&associated-types $ [] ([] :Key 'K) ([] :Value 'V)
                :: :update internal/&update-map
              &impl::new Associable
                :: :&associated-types $ [] ([] :Key 'K) ([] :Value 'V)
                :: :assoc &map:assoc
              &impl::new Dissociable
                :: :&associated-types $ [] $ [] :Key 'K
                :: :dissoc &map:dissoc
              &impl::new ContainsKey
                :: :&associated-types $ [] $ [] :Key 'K
                :: :contains? &map:contains?
              &impl::new EmptyCheck $ :: :empty? &map:empty?
          :schema $ quote $ List Impl
          :tags $ #{} :internal
        '&core-map-methods $ %{} 'CodeEntry
          :code $ quote $ def &core-map-methods
            &impl::new :&core-map-methods (:: :assoc &map:assoc) (:: :common-keys &map:common-keys) (:: :contains-key? &map:contains?) (:: :contains-value? &map:includes?) (:: :destruct destruct-map) (:: :diff-keys &map:diff-keys) (:: :diff-new &map:diff-new) (:: :diff-triple &map:diff-triple) (:: :dissoc &map:dissoc) (:: :empty &map:empty) (:: :empty? &map:empty?) (:: :filter-kv &map:filter-kv) (:: :filter-map-kv filter-map-kv) (:: :keys &map:keys) (:: :map &map:map) (:: :map-list &map:map-list) (:: :merge merge) (:: :to-list &map:to-list) (:: :to-map identity) (:: :to-pairs to-pairs) (:: :distinct-values distinct-values) (:: :map-values map-values) (:: :filter-values filter-values) (:: :merge-with merge-with) (:: :filter-keys filter-keys) (:: :map-keys map-keys) (:: :pick map:pick) (:: :omit map:omit) (:: :get-or map:get-or) (:: :invert map:invert)
          :schema $ quote Impl
          :tags $ #{} :internal
        '&core-number-impls $ %{} 'CodeEntry (:doc "|Built-in implementation list for number")
          :code $ quote $ def &core-number-impls
            [] &core-number-methods (&impl::new Debug internal/&core-debug-impl) (&impl::new Eq internal/&core-eq-impl) (&impl::new Hash internal/&core-hash-impl) (&impl::new Add internal/&core-add-number-impl) (&impl::new Multiply internal/&core-multiply-number-impl) (&impl::new Compare internal/&core-compare-number-impl)
              &impl::new ToString $ :: :to-string &turn-string
              &impl::new Emptyable $ :: :empty &number:empty
          :schema $ quote $ List Impl
          :tags $ #{} :internal
        '&core-number-methods $ %{} 'CodeEntry
          :code $ quote $ def &core-number-methods
            &impl::new :&core-number-methods (:: :ceil ceil) (:: :empty &number:empty) (:: :floor floor) (:: :format &number:format) (:: :display-by &number:display-by) (:: :inc inc) (:: :pow pow) (:: :round round) (:: :integer? integer?) (:: :fract &number:fract) (:: :sqrt sqrt) (:: :negate negate) (:: :rem &number:rem) (:: :compare &compare)
          :schema $ quote Impl
          :tags $ #{} :internal
        '&core-ref-impls $ %{} 'CodeEntry
          :doc "|Built-in implementation list for Ref: public methods plus Debug."
          :code $ quote $ def &core-ref-impls
            [] &core-ref-methods $ &impl::new Debug internal/&core-debug-impl
          :schema $ quote $ List Impl
          :tags $ #{} :internal
          :tests $ [] $ %{} 'TestEntry (:name |implements-debug-for-ref)
            :code $ quote $ let
                r-num $ ref 1
                r-nil $ ref nil
                r-unit $ ref &unit
              assert= true $ .starts-with? (r-num .debug) "|(&ref "
              assert= true $ .starts-with? (r-nil .debug) "|(&ref "
              assert= true $ .starts-with? (r-unit .debug) "|(&ref "
              assert-traits r-num Debug
            :tags $ #{} :core :unit
        '&core-ref-methods $ %{} 'CodeEntry
          :code $ quote $ def &core-ref-methods
            &impl::new :&core-ref-methods $ :: :deref &atom:deref
          :schema $ quote Impl
          :tags $ #{} :internal
        '&core-scalar-impls $ %{} 'CodeEntry
          :doc "|Built-in nominal Debug/Eq/Hash/Compare implementation list for Unit and Nil"
          :code $ quote $ def &core-scalar-impls
            [] (&impl::new Debug internal/&core-debug-impl) (&impl::new Eq internal/&core-eq-impl) (&impl::new Hash internal/&core-hash-impl) (&impl::new Compare internal/&core-compare-impl)
          :schema $ quote $ List Impl
          :tags $ #{} :internal
          :tests $ []
            %{} 'TestEntry (:name |implements-unit-eq-hash-compare)
              :code $ quote $ let
                  u &unit
                assert= true $ u .eq? &unit
                assert= (hash &unit) (u .hash)
                assert= 0 $ u .compare &unit
                assert= 0 $ compare u &unit
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |implements-unit-debug)
              :code $ quote $ assert= |&unit (&unit .debug)
              :tags $ #{} :core :unit
        '&core-set-impls $ %{} 'CodeEntry (:doc "|Built-in implementation list for set")
          :code $ quote $ def &core-set-impls
            [] &core-set-methods (&impl::new Debug internal/&core-debug-impl) (&impl::new Eq internal/&core-eq-impl) (&impl::new Hash internal/&core-hash-impl) (&impl::new Len internal/&core-len-set-impl)
              &impl::new Mappable
                :: :&associated-types $ [] ([] :Item 'T)
                  [] ([] :Mapped 'B)
                    quote $ Set B
                :: :map &set:map
              &impl::new Countable internal/&core-countable-set-impl
              &impl::new Emptyable $ :: :empty &set:empty
              &impl::new Iterable
                :: :&associated-types $ [] $ [] :Item 'T
                :: :any? internal/&iter-set-any?
                :: :every? internal/&iter-set-every?
                :: :each internal/&iter-set-each
              &impl::new Filterable
                :: :&associated-types $ [] ([] :Item 'T)
                  [] :Output $ quote $ Set T
                :: :filter &set:filter
              &impl::new Searchable
                :: :&associated-types $ [] $ [] :Member 'T
                :: :includes? &set:includes?
              &impl::new ContainsKey
                :: :&associated-types $ [] $ [] :Key 'T
                :: :contains? &set:includes?
              &impl::new EmptyCheck $ :: :empty? &set:empty?
          :schema $ quote $ List Impl
          :tags $ #{} :internal
        '&core-set-methods $ %{} 'CodeEntry
          :code $ quote $ def &core-set-methods
            &impl::new :&core-set-methods (:: :destruct destruct-set) (:: :difference difference) (:: :empty &set:empty) (:: :empty? &set:empty?) (:: :exclude exclude) (:: :include include) (:: :intersection intersection) (:: :map &set:map) (:: :max &set:max) (:: :min &set:min) (:: :to-list &set:to-list) (:: :to-set identity) (:: :union union) (:: :subset? subset?) (:: :superset? superset?) (:: :disjoint? disjoint?) (:: :symmetric-difference symmetric-difference)
          :schema $ quote Impl
          :tags $ #{} :internal
        '&core-string-impls $ %{} 'CodeEntry (:doc "|Built-in implementation list for string")
          :code $ quote $ def &core-string-impls
            [] &core-string-methods (&impl::new Debug internal/&core-debug-impl) (&impl::new Eq internal/&core-eq-impl) (&impl::new Hash internal/&core-hash-impl) (&impl::new Add internal/&core-add-string-impl) (&impl::new Len internal/&core-len-string-impl) (&impl::new Countable internal/&core-countable-string-impl) (&impl::new Compare internal/&core-compare-string-impl)
              &impl::new Sliceable $ :: :slice internal/&slice-string
              &impl::new ToString $ :: :to-string &turn-string
              &impl::new Emptyable $ :: :empty &str:empty
              &impl::new Sequence
                :: :&associated-types $ [] $ [] :Item 'String
                :: :first &str:first
                :: :last internal/&seq-str-last
                :: :nth internal/&seq-str-nth
              &impl::new Lookup
                :: :&associated-types $ [] ([] :Key 'Number) ([] :Value 'String)
                :: :get internal/&seq-str-nth
              &impl::new Searchable
                :: :&associated-types $ [] $ [] :Member 'String
                :: :includes? &str:includes?
              &impl::new ContainsKey
                :: :&associated-types $ [] $ [] :Key 'Number
                :: :contains? &str:contains?
              &impl::new EmptyCheck $ :: :empty? &str:empty?
          :schema $ quote $ List Impl
          :tags $ #{} :internal
        '&core-string-methods $ %{} 'CodeEntry
          :code $ quote $ def &core-string-methods
            &impl::new :&core-string-methods (:: :blank? blank?) (:: :utf8-byte-count &str:utf8-byte-count) (:: :empty &str:empty) (:: :ends-with? ends-with?) (:: :parse-float parse-float) (:: :replace &str:replace) (:: :split split) (:: :split-lines split-lines) (:: :starts-with? starts-with?) (:: :strip-prefix strip-prefix) (:: :strip-suffix strip-suffix) (:: :slice internal/&slice-string) (:: :trim trim) (:: :empty? &str:empty?) (:: :contains-index? &str:contains?) (:: :rest &str:rest) (:: :pad-left &str:pad-left) (:: :pad-right &str:pad-right) (:: :find-index str-find-index) (:: :get-char-code get-char-code) (:: :escape &str:escape) (:: :mappend &str:concat) (:: :compare &str:compare) (:: :parse-cirru try-parse-cirru) (:: :parse-cirru-list try-parse-cirru-list) (:: :to-utf8-bytes str:to-utf8-bytes) (:: :repeat str-repeat) (:: :split-once split-once) (:: :chars str:chars) (:: :rsplit-once rsplit-once)
          :schema $ quote Impl
          :tags $ #{} :internal
        '&core-struct-impls $ %{} 'CodeEntry (:doc "|Built-in implementation list for struct values.")
          :code $ quote $ def &core-struct-impls
            [] &core-struct-methods (&impl::new Debug internal/&core-debug-impl) (&impl::new Eq internal/&core-eq-impl) (&impl::new Hash internal/&core-hash-impl) (&impl::new Countable internal/&core-countable-struct-impl) (&impl::new Contains internal/&core-contains-struct-impl) (&impl::new ContainsField internal/&core-contains-field-struct-impl)
              &impl::new ContainsKey
                :: :&associated-types $ [] $ [] :Key 'Tag
                :: :contains? &struct:contains?
              &impl::new EmptyCheck $ :: :empty? $ fn (x)
                fn-type $ Fn Struct $ -> Bool
                &= 0 $ &struct:count x
          :schema $ quote $ List Impl
          :tags $ #{} :internal
        '&core-struct-methods $ %{} 'CodeEntry
          :code $ quote $ def &core-struct-methods
            &impl::new :&core-struct-methods (:: :count &struct:count) (:: :contains? &struct:contains?) (:: :assoc &struct:assoc) (:: :to-map &struct:to-map)
              :: :empty? $ defn &struct:empty?-impl (x)
                fn-type $ Fn Struct $ -> Bool
                &= 0 $ &struct:count x
              :: :update $ defn &struct:update-impl (x k f)
                fn-type $ Fn Struct Tag
                  Fn Dynamic (-> Dynamic) (:features :pass)
                  -> Struct
                  :open :reflect
                if (&struct:contains? x k)
                  &struct:assoc x k $ f $ &struct:get x k
                  , x
          :schema $ quote Impl
          :tags $ #{} :internal
        '&core-text-scalar-impls $ %{} 'CodeEntry
          :doc "|Bool、Tag 与 Symbol 的内建实现；Nil 与 Unit 使用不包含 ToString 的 &core-scalar-impls。"
          :code $ quote $ def &core-text-scalar-impls
            [] (&impl::new Debug internal/&core-debug-impl) (&impl::new Eq internal/&core-eq-impl) (&impl::new Hash internal/&core-hash-impl) (&impl::new Compare internal/&core-compare-impl)
              &impl::new ToString $ :: :to-string &turn-string
          :schema $ quote $ List Impl
          :tags $ #{} :internal
          :tests $ []
            %{} 'TestEntry (:name |implements-eq-hash-compare-for-tag-bool-nil)
              :code $ quote $ let
                  t :alpha
                  b false
                  n nil
                assert= true $ t .eq? :alpha
                assert= false $ b .eq? true
                assert= true $ n .eq? nil
                assert= (hash :alpha) (t .hash)
                assert= (hash false) (b .hash)
                assert= (hash nil) (n .hash)
                assert= -1 $ t .compare :beta
                assert= -1 $ b .compare true
                assert= 0 $ n .compare nil
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |implements-debug-for-tag-bool-nil)
              :code $ quote $ let
                  t :alpha
                  b false
                  n nil
                assert= |:alpha $ t .debug
                assert= |false $ b .debug
                assert= | $ n .debug
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |implements-debug-eq-hash-compare-for-symbol)
              :code $ quote $ let
                  s 'alpha
                assert= |'alpha $ s .debug
                assert= true $ s .eq? 'alpha
                assert= false $ s .eq? 'beta
                assert= (hash 'alpha) (s .hash)
                assert= -1 $ s .compare 'beta
                assert= 1 $ compare 'beta s
                assert-traits s Debug Eq Hash Compare ToString
              :tags $ #{} :core :unit
        '&cwd $ %{} 'CodeEntry (:doc "|读取当前工作目录路径的内部实现。")
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn (-> String) (:features :io)
          :tags $ #{} :builtin :env :internal :io :wasi
        '&data-to-code $ %{} 'CodeEntry
          :doc "|internal function for converting data to code\nSyntax: (&data-to-code data)\nParams: data (EDN data)\nReturns: quoted code\nConverts EDN data structure back to executable code"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn Dynamic (-> Dynamic) (:open :decode)
          :tags $ #{} :builtin :internal :macro :meta :non-static-core
        '&dbg-print $ %{} 'CodeEntry
          :doc "|Internal output of the `dbg` macro. Prints one line; it is not an `:io` effect, the entry `:feature-policy` key `:dbg` controls it instead."
          :code $ quote $ defn &dbg-print (text) (println text)
          :schema $ quote $ Fn String (-> Unit)
          :tags $ #{} :internal :log
        '&difference $ %{} 'CodeEntry
          :doc "|internal function for set difference\nSyntax: (&difference set1 set2)\nParams: set1 (set), set2 (set)\nReturns: set\nReturns elements in set1 but not in set2"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn (Set T) (Set U)
            -> $ Set T
            :generics T U
          :tags $ #{} :builtin :internal
        '&display-stack $ %{} 'CodeEntry (:doc "|打印当前调用栈并返回 Unit。可以省略参数。历史调用的参数按从左到右求值，值不进入栈输出。")
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn (& T) (-> Unit) (:generics T)
          :tags $ #{} :builtin :internal :io :log
          :tests $ [] $ %{} 'TestEntry (:name |returns-unit-and-evaluates-legacy-arguments)
            :code $ quote $ let
                trace $ &display-stack $ do (println |stack-argument) 42
              assert-type trace Unit
              assert= &unit trace
              assert= &unit $ &display-stack
            :tags $ #{} :core :unit
        '&doseq $ %{} 'CodeEntry
          :doc "|Internal side-effect traversal macro. Iterates over a binding pair, executes the body for each element, and returns Unit."
          :code $ quote $ defmacro &doseq (pair & body)
            if
              not $ and (list? pair)
                &= 2 $ &list:count pair
              raise $ str-spaced "|doseq expects a pair, got:" pair
            let
                name $ &list:nth pair 0
                xs0 $ &list:nth pair 1
              quasiquote $ foldl ~xs0 &unit $ defn doseq-fn% (_acc ~name) ~@body &unit
          :examples $ [] $ quote
            let
                seen $ ref $ assert-type ([]) (List Number)
              &doseq
                n $ [] 1 2
                reset! seen $ append @seen n
              assert= ([] 1 2) @seen
          :schema $ quote $ Macro SyntaxList (& Syntax)
            -> $ Expr Unit
          :tags $ #{} :effect :internal :macro
          :tests $ []
            %{} 'TestEntry (:name |returns-unit-after-body)
              :code $ quote $ assert= &unit
                &doseq
                  x $ [] 1 2
                  &+ x 1
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |applies-side-effects-per-item)
              :code $ quote $ let
                  *counted $ ref 0
                do
                  &doseq
                    n $ range 5
                    swap! *counted &+ n
                  assert= 10 @*counted
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |types-range-index-in-body)
              :code $ quote $ let
                  *counted $ ref 0
                do
                  &doseq
                    idx $ range 3
                    assert-type idx Number
                    swap! *counted &+ $ option:unwrap $ nth ([] 0 1 2) idx
                  assert= 3 @*counted
              :tags $ #{} :core :unit
        '&edn:attach-children $ %{} 'CodeEntry
          :doc "|Internal helper: attach indented child Cirru nodes to a line's AST, descending into trailing $ tail lists."
          :code $ quote $ defn &edn:attach-children (nodes dollar-depth children)
            if
              &= 0 $ &list:count children
              , nodes $ if (&> dollar-depth 0)
                let
                    n $ &list:count nodes
                  if (&= n 0) (&list:concat nodes children)
                    let
                        last-idx $ &- n 1
                        last-node $ &list:nth nodes last-idx
                      match last-node
                        (:list inner)
                          let
                              updated $ &edn:attach-children inner (&- dollar-depth 1) children
                            &list:assoc nodes last-idx $ &edn:cirru-node :list updated
                        (:leaf _) (&list:concat nodes children)
                &list:concat nodes children
          :schema $ quote $ Fn (List calcit.core/&edn:cirru-node) Number (List calcit.core/&edn:cirru-node)
            -> $ List calcit.core/&edn:cirru-node
          :tags $ #{} :internal
        '&edn:cirru-node $ %{} 'CodeEntry
          :doc "|Internal Cirru syntax tree node for pure-Calcit Cirru EDN parsing."
          :code $ quote $ def &edn:cirru-node
            defenum &edn:cirru-node (:leaf String)
              :list $ List calcit.core/&edn:cirru-node
          :schema $ quote EnumDef
          :tags $ #{} :internal
        '&edn:cirru-to-value $ %{} 'CodeEntry
          :doc "|Internal helper: convert a parsed Cirru tree node into a closed EdnValue."
          :code $ quote $ defn &edn:cirru-to-value (node depth)
            if (&> depth 32)
              Result :err "|E_WASM_EDN_SYNTAX: Cirru EDN nesting exceeds depth limit"
              match node
                (:leaf text)
                  if (= text |nil)
                    Result :ok $ EdnValue :nil
                    if (= text |true)
                      Result :ok $ EdnValue :bool true
                      if (= text |false)
                        Result :ok $ EdnValue :bool false
                        if
                          &= 0 $ &str:count text
                          Result :err "|E_WASM_EDN_SYNTAX: empty EDN token"
                          let
                              first-ch $ &str:slice text 0 1
                            if
                              or (= first-ch ||) (= first-ch "|\"")
                              Result :ok $ EdnValue :string $ &str:rest text
                              if (= first-ch |:)
                                Result :ok $ EdnValue :tag $ &str:rest text
                                if (= first-ch |')
                                  Result :ok $ EdnValue :symbol $ &str:rest text
                                  match (&parse-float text)
                                    (:some n)
                                      if
                                        &= 0 $ &- n n
                                        Result :ok $ EdnValue :number n
                                        Result :err $ str "|E_WASM_EDN_SYNTAX: non-finite number: " text
                                    (:none)
                                      Result :err $ str "|E_WASM_EDN_SYNTAX: unknown EDN token: " text
                (:list xs)
                  let
                      n $ &list:count xs
                    if (&= n 0) (Result :err "|E_WASM_EDN_SYNTAX: empty EDN form")
                      match (&list:nth xs 0)
                        (:list _) (Result :err "|E_WASM_EDN_SYNTAX: expected EDN form head token")
                        (:leaf head)
                          if (= head |do)
                            if (&= n 2)
                              &edn:cirru-to-value (&list:nth xs 1) (&+ depth 1)
                              Result :err "|E_WASM_EDN_SYNTAX: do form expects exactly 1 value"
                            if (= head |[])
                              &edn:decode-list xs 1 n ([]) (&+ depth 1)
                              if (= head |#{})
                                &edn:decode-set xs 1 n (#{}) (&+ depth 1)
                                if (= head |{})
                                  &edn:decode-map xs 1 n ({}) (&+ depth 1)
                                  Result :err $ str "|E_WASM_EDN_SYNTAX: unsupported EDN form: " head
          :schema $ quote $ Fn calcit.core/&edn:cirru-node Number
            -> $ Result EdnValue String
          :tags $ #{} :internal
        '&edn:comment-node? $ %{} 'CodeEntry
          :doc "|Internal helper: check whether a Cirru node is a (; ...) comment list."
          :code $ quote $ defn &edn:comment-node? (node)
            match node
              (:leaf _) false
              (:list xs)
                if
                  &= 0 $ &list:count xs
                  , false $ match (&list:nth xs 0)
                    (:leaf head) (= head |;)
                    (:list _) false
          :schema $ quote $ Fn calcit.core/&edn:cirru-node (-> Bool)
          :tags $ #{} :internal
        '&edn:decode-list $ %{} 'CodeEntry
          :doc "|Internal helper: decode Cirru list items into EdnValue :list."
          :code $ quote $ defn &edn:decode-list (xs idx total acc depth)
            if (&>= idx total)
              Result :ok $ EdnValue :list acc
              let
                  item $ &list:nth xs idx
                if (&edn:comment-node? item)
                  recur xs (&+ idx 1) total acc depth
                  match (&edn:cirru-to-value item depth)
                    (:ok val)
                      recur xs (&+ idx 1) total (&list:append acc val) depth
                    (:err msg) (Result :err msg)
          :schema $ quote $ Fn (List calcit.core/&edn:cirru-node) Number Number (List EdnValue) Number
            -> $ Result EdnValue String
          :tags $ #{} :internal
        '&edn:decode-map $ %{} 'CodeEntry
          :doc "|Internal helper: decode Cirru map entry pairs into EdnValue :map."
          :code $ quote $ defn &edn:decode-map (xs idx total acc depth)
            if (&>= idx total)
              Result :ok $ EdnValue :map acc
              let
                  entry $ &list:nth xs idx
                if (&edn:comment-node? entry)
                  recur xs (&+ idx 1) total acc depth
                  match entry
                    (:leaf _)
                      Result :err "|E_WASM_EDN_SYNTAX: map entry must be a key-value pair"
                    (:list pair)
                      if
                        not $ &= 2 $ &list:count pair
                        Result :err "|E_WASM_EDN_SYNTAX: map entry must have 2 elements"
                        match
                          &edn:cirru-to-value (&list:nth pair 0) depth
                          (:err msg) (Result :err msg)
                          (:ok k)
                            match
                              &edn:cirru-to-value (&list:nth pair 1) depth
                              (:err msg) (Result :err msg)
                              (:ok v)
                                recur xs (&+ idx 1) total (&map:assoc acc k v) depth
          :schema $ quote $ Fn (List calcit.core/&edn:cirru-node) Number Number (Map EdnValue EdnValue) Number
            -> $ Result EdnValue String
          :tags $ #{} :internal
        '&edn:decode-set $ %{} 'CodeEntry
          :doc "|Internal helper: decode Cirru set items into EdnValue :set."
          :code $ quote $ defn &edn:decode-set (xs idx total acc depth)
            if (&>= idx total)
              Result :ok $ EdnValue :set acc
              let
                  item $ &list:nth xs idx
                if (&edn:comment-node? item)
                  recur xs (&+ idx 1) total acc depth
                  match (&edn:cirru-to-value item depth)
                    (:ok val)
                      recur xs (&+ idx 1) total (&include acc val) depth
                    (:err msg) (Result :err msg)
          :schema $ quote $ Fn (List calcit.core/&edn:cirru-node) Number Number (Set EdnValue) Number
            -> $ Result EdnValue String
          :tags $ #{} :internal
        '&edn:escape-cirru-str $ %{} 'CodeEntry
          :doc "|Internal helper: escape a string using Cirru double-quoted escapes (\\n, \\t, \\r, \\\", \\\\)."
          :code $ quote $ defn &edn:escape-cirru-str (text idx total acc)
            if (&>= idx total) acc $ let
                ch $ &str:slice text idx $ &+ idx 1
                escaped $ if (= ch |\) |\\ $ if (= ch "|\"") "|\\\""
                  if (= ch "|\n") |\n $ if (= ch "|\t") |\t $ if (= ch "|") |\r ch
              recur text (&+ idx 1) total $ &str:concat acc escaped
          :schema $ quote $ Fn String Number Number String (-> String)
          :tags $ #{} :internal
        '&edn:fold-lines $ %{} 'CodeEntry
          :doc "|Internal helper: fold indented Cirru line entries into nested Cirru nodes."
          :code $ quote $ defn &edn:fold-lines (lines idx total min-indent acc depth)
            if (&> depth 32)
              Result :err "|E_WASM_EDN_SYNTAX: Cirru indentation exceeds depth limit"
              if (&>= idx total)
                Result :ok $ &edn:fold-result :nodes acc :idx idx
                let
                    entry $ &list:nth lines idx
                    indent $ :indent entry
                  if (&< indent min-indent)
                    Result :ok $ &edn:fold-result :nodes acc :idx idx
                    if (&> indent min-indent)
                      Result :err "|E_WASM_EDN_SYNTAX: unexpected Cirru indentation jump"
                      match
                        &edn:fold-lines lines (&+ idx 1) total (&+ min-indent 1) ([]) (&+ depth 1)
                        (:err msg) (Result :err msg)
                        (:ok child-res)
                          let
                              merged $ &edn:attach-children (:nodes entry) (:dollar-depth entry) (:nodes child-res)
                              next-acc $ if (:is-comma entry) (&list:concat acc merged)
                                &list:append acc $ &edn:cirru-node :list merged
                            recur lines (:idx child-res) total min-indent next-acc depth
          :schema $ quote $ Fn (List calcit.core/&edn:line-entry) Number Number Number (List calcit.core/&edn:cirru-node) Number
            -> $ Result calcit.core/&edn:fold-result String
          :tags $ #{} :internal
        '&edn:fold-result $ %{} 'CodeEntry
          :doc "|Internal struct carrying folded Cirru nodes and next line index."
          :code $ quote $ def &edn:fold-result
            defstruct &edn:fold-result
              :nodes $ List calcit.core/&edn:cirru-node
              :idx Number
          :schema $ quote StructDef
          :tags $ #{} :internal
        '&edn:format-expr $ %{} 'CodeEntry
          :doc "|Internal recursive formatter for closed EdnValue in nested Cirru EDN expression position."
          :code $ quote $ defn &edn:format-expr (value)
            match value
              (:nil) |nil
              (:bool b) (if b |true |false)
              (:number n) (json-stringify n)
              (:string s)
                &edn:format-leaf $ &str:concat || s
              (:tag t)
                &edn:format-leaf $ &str:concat |: t
              (:symbol s)
                &edn:format-leaf $ &str:concat |' s
              (:list xs)
                if (&list:empty? xs) "|([])" $ str "|([] "
                  join-string
                    &list:map xs $ fn (item)
                      fn-type $ Fn EdnValue $ -> String
                      &edn:format-expr item
                    , "| "
                  , "|)"
              (:set xs)
                if
                  &= 0 $ &set:count xs
                  , "|(#{})" $ str "|(#{} "
                    join-string
                      &list:map (&set:to-list xs)
                        fn (item)
                          fn-type $ Fn EdnValue $ -> String
                          &edn:format-expr item
                      , "| "
                    , "|)"
              (:map m)
                if (&map:empty? m) "|({})" $ str "|({} "
                  join-string
                    map-list-kv m $ fn (k v)
                      fn-type $ Fn EdnValue EdnValue $ -> String
                      str "|(" (&edn:format-expr k) "| " (&edn:format-expr v) "|)"
                    , "| "
                  , "|)"
          :schema $ quote $ Fn EdnValue (-> String)
          :tags $ #{} :internal
        '&edn:format-leaf $ %{} 'CodeEntry
          :doc "|Internal helper: format a Cirru EDN leaf token, quoting with Cirru escapes when required."
          :code $ quote $ defn &edn:format-leaf (text)
            let
                n $ &str:count text
              if (&= n 0) "|\"\"" $ let
                  needs-quote $ &edn:leaf-needs-quote? text 0 n
                if needs-quote
                  &str:concat "|\"" $ &str:concat (&edn:escape-cirru-str text 0 n |) "|\""
                  , text
          :schema $ quote $ Fn String (-> String)
          :tags $ #{} :internal
        '&edn:leaf-needs-quote? $ %{} 'CodeEntry
          :doc "|Internal helper: check whether a Cirru leaf string contains whitespace, parens, quotes, backslashes, or control characters."
          :code $ quote $ defn &edn:leaf-needs-quote? (text idx total)
            if (&>= idx total) false $ let
                ch $ &str:slice text idx $ &+ idx 1
                code $ get-char-code ch
              if
                or (&<= code 32) (&= code 127) (= ch "|\"") (= ch "|(") (= ch "|)") (= ch |\)
                , true $ recur text (&+ idx 1) total
          :schema $ quote $ Fn String Number Number (-> Bool)
          :tags $ #{} :internal
        '&edn:line-entry $ %{} 'CodeEntry
          :doc "|Internal struct for a parsed Cirru line with indentation level and trailing $ depth."
          :code $ quote $ def &edn:line-entry
            defstruct &edn:line-entry (:indent Number) (:is-comma Bool) (:dollar-depth Number)
              :nodes $ List calcit.core/&edn:cirru-node
          :schema $ quote StructDef
          :tags $ #{} :internal
        '&edn:parse-lines $ %{} 'CodeEntry
          :doc "|Internal helper: parse Cirru source lines into indentation-annotated line entries."
          :code $ quote $ defn &edn:parse-lines (raw-lines idx total acc)
            if (&>= idx total) (Result :ok acc)
              let
                  raw $ &list:nth raw-lines idx
                  raw-len $ &str:count raw
                  line $ if
                    and (&> raw-len 0)
                      =
                        &str:slice raw (&- raw-len 1) raw-len
                        , "|"
                    &str:slice raw 0 $ &- raw-len 1
                    , raw
                  len $ &str:count line
                  spaces $ &edn:skip-spaces line 0 len
                if (&>= spaces len)
                  recur raw-lines (&+ idx 1) total acc
                  if
                    not $ &= 0 $ &number:rem spaces 2
                    Result :err "|E_WASM_EDN_SYNTAX: odd Cirru indentation"
                    let
                        indent $ &/ spaces 2
                      match
                        &edn:parse-seq line len spaces false ([]) 0
                        (:err msg) (Result :err msg)
                        (:ok seq-res)
                          let
                              parsed-nodes $ :nodes seq-res
                              node-count $ &list:count parsed-nodes
                              first-is-comma $ if (&> node-count 0)
                                match (&list:nth parsed-nodes 0)
                                  (:leaf s) (= s |,)
                                  (:list _) false
                                , false
                              final-nodes $ if first-is-comma (&list:rest parsed-nodes) parsed-nodes
                              entry $ &edn:line-entry :indent indent :is-comma first-is-comma :dollar-depth (:dollar-depth seq-res) :nodes final-nodes
                            recur raw-lines (&+ idx 1) total $ &list:append acc entry
          :schema $ quote $ Fn (List String) Number Number (List calcit.core/&edn:line-entry)
            -> $ Result (List calcit.core/&edn:line-entry) String
          :tags $ #{} :internal
        '&edn:parse-pure $ %{} 'CodeEntry
          :doc "|Pure-Calcit Cirru EDN parser into closed EdnValue, used by WASM/WASI lowering of edn:parse without Dynamic."
          :code $ quote $ defn &edn:parse-pure (source)
            if
              &> (&str:utf8-byte-count source) 65536
              Result :err "|E_WASM_EDN_INPUT_LIMIT: Cirru EDN input exceeds 65536 bytes"
              let
                  raw-lines $ split-lines source
                match
                  &edn:parse-lines raw-lines 0 (&list:count raw-lines) ([])
                  (:err msg) (Result :err msg)
                  (:ok entries)
                    let
                        entry-count $ &list:count entries
                      if (&= 0 entry-count) (Result :err "|E_WASM_EDN_SYNTAX: empty Cirru EDN input")
                        match
                          &edn:fold-lines entries 0 entry-count 0 ([]) 0
                          (:err msg) (Result :err msg)
                          (:ok folded)
                            let
                                top-nodes $ :nodes folded
                              if
                                not $ &= 1 $ &list:count top-nodes
                                Result :err "|E_WASM_EDN_SYNTAX: expected a single top-level Cirru EDN expression"
                                &edn:cirru-to-value (&list:nth top-nodes 0) 0
          :schema $ quote $ Fn String
            -> $ Result EdnValue String
          :tags $ #{} :internal
        '&edn:parse-quoted $ %{} 'CodeEntry
          :doc "|Internal helper: parse a double-quoted Cirru string token with backslash escapes."
          :code $ quote $ defn &edn:parse-quoted (line len pos acc)
            if (&>= pos len) (Result :err "|E_WASM_EDN_SYNTAX: unclosed string literal")
              let
                  ch $ &str:slice line pos $ &+ pos 1
                if (= ch "|\"")
                  Result :ok $ &edn:parse-quoted-result :text acc :pos $ &+ pos 1
                  if (= ch |\)
                    if
                      &>= (&+ pos 1) len
                      Result :err "|E_WASM_EDN_SYNTAX: trailing backslash in string"
                      let
                          esc $ &str:slice line (&+ pos 1) (&+ pos 2)
                          decoded $ if (= esc |n) "|\n" $ if (= esc |t) "|\t"
                            if (= esc |r) "|" $ if (= esc "|\"") "|\"" $ if (= esc |\) |\ esc
                        recur line len (&+ pos 2) (&str:concat acc decoded)
                    recur line len (&+ pos 1) (&str:concat acc ch)
          :schema $ quote $ Fn String Number Number String
            -> $ Result calcit.core/&edn:parse-quoted-result String
          :tags $ #{} :internal
        '&edn:parse-quoted-result $ %{} 'CodeEntry
          :doc "|Internal struct carrying parsed quoted string text and next index."
          :code $ quote $ def &edn:parse-quoted-result
            defstruct &edn:parse-quoted-result (:text String) (:pos Number)
          :schema $ quote StructDef
          :tags $ #{} :internal
        '&edn:parse-seq $ %{} 'CodeEntry
          :doc "|Internal helper: parse a sequence of Cirru tokens on a single line or inside parentheses."
          :code $ quote $ defn &edn:parse-seq (line len pos in-paren acc depth)
            if (&> depth 32)
              Result :err "|E_WASM_EDN_SYNTAX: Cirru nesting exceeds depth limit"
              let
                  p $ &edn:skip-spaces line pos len
                if (&>= p len)
                  if in-paren (Result :err "|E_WASM_EDN_SYNTAX: unclosed parenthesis")
                    Result :ok $ &edn:parse-seq-result :nodes acc :pos p :dollar-depth 0
                  let
                      ch $ &str:slice line p $ &+ p 1
                    if (= ch "|)")
                      if in-paren
                        Result :ok $ &edn:parse-seq-result :nodes acc :pos (&+ p 1) :dollar-depth 0
                        Result :err "|E_WASM_EDN_SYNTAX: unexpected ')'"
                      if (= ch "|(")
                        match
                          &edn:parse-seq line len (&+ p 1) true ([]) (&+ depth 1)
                          (:err msg) (Result :err msg)
                          (:ok child)
                            recur line len (:pos child) in-paren
                              &list:append acc $ &edn:cirru-node :list $ :nodes child
                              , depth
                        if (= ch "|\"")
                          match
                            &edn:parse-quoted line len (&+ p 1) |
                            (:err msg) (Result :err msg)
                            (:ok q)
                              recur line len (:pos q) in-paren
                                &list:append acc $ &edn:cirru-node :leaf $ :text q
                                , depth
                          let
                              end-p $ &edn:scan-token-end line p len
                            if (&<= end-p p)
                              Result :err "|E_WASM_EDN_SYNTAX: unexpected delimiter or tab in Cirru EDN"
                              let
                                  tok $ &str:slice line p end-p
                                if (= tok |$)
                                  match
                                    &edn:parse-seq line len end-p in-paren ([]) (&+ depth 1)
                                    (:err msg) (Result :err msg)
                                    (:ok tail)
                                      let
                                          new-nodes $ &list:append acc $ &edn:cirru-node :list (:nodes tail)
                                          new-pos $ :pos tail
                                          new-depth $ &+ 1 $ :dollar-depth tail
                                        Result :ok $ &edn:parse-seq-result :nodes new-nodes :pos new-pos :dollar-depth new-depth
                                  recur line len end-p in-paren
                                    &list:append acc $ &edn:cirru-node :leaf tok
                                    , depth
          :schema $ quote $ Fn String Number Number Bool (List calcit.core/&edn:cirru-node) Number
            -> $ Result calcit.core/&edn:parse-seq-result String
          :tags $ #{} :internal
        '&edn:parse-seq-result $ %{} 'CodeEntry
          :doc "|Internal struct carrying parsed Cirru sequence nodes, cursor position, and trailing $ depth."
          :code $ quote $ def &edn:parse-seq-result
            defstruct &edn:parse-seq-result
              :nodes $ List calcit.core/&edn:cirru-node
              :pos Number
              :dollar-depth Number
          :schema $ quote StructDef
          :tags $ #{} :internal
        '&edn:scan-token-end $ %{} 'CodeEntry
          :doc "|Internal helper: scan to the end of an unquoted Cirru token."
          :code $ quote $ defn &edn:scan-token-end (line pos len)
            if (&>= pos len) pos $ let
                ch $ &str:slice line pos $ &+ pos 1
              if
                or (= ch "| ") (= ch "|\t") (= ch "|(") (= ch "|)") (= ch "|\"")
                , pos $ recur line (&+ pos 1) len
          :schema $ quote $ Fn String Number Number (-> Number)
          :tags $ #{} :internal
        '&edn:skip-spaces $ %{} 'CodeEntry
          :doc "|Internal helper: skip ASCII space characters in a Cirru line."
          :code $ quote $ defn &edn:skip-spaces (line pos len)
            if (&>= pos len) pos $ let
                ch $ &str:slice line pos $ &+ pos 1
              if (= ch "| ")
                recur line (&+ pos 1) len
                , pos
          :schema $ quote $ Fn String Number Number (-> Number)
          :tags $ #{} :internal
        '&enum-def:has-variant? $ %{} 'CodeEntry (:doc "|Test whether an EnumDef declares a variant.")
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn EnumDef Tag (-> Bool)
          :tags $ #{} :builtin :internal
        '&enum-def:new $ %{} 'CodeEntry
          :doc "|Create an EnumDef from a name and declared variants."
          :code $ quote &runtime-implementation
          :examples $ [] $ quote
            &enum-def:new :Result ([] :ok :number) ([] :err :string)
          :schema $ quote $ Fn Tag Dynamic (& Dynamic) (-> EnumDef) (:open :reflect)
          :tags $ #{} :builtin :internal
          :tests $ [] $ %{} 'TestEntry (:name |reads-variants-with-and-without-metadata)
            :code $ quote $ let
                plain $ &enum-def:new :Plain ([] :empty)
                  [] :value $ quote Number
                generic $ &enum-def:new :Generic
                  [] $ quote T
                  [] :value $ quote T
              assert= true $ &enum-def:has-variant? plain :empty
              assert= 1 $ &enum-def:variant-arity plain :value
              assert= 1 $ &enum-def:variant-arity generic :value
            :tags $ #{} :core :enum-definition-equality :unit
        '&enum-def:variant-arity $ %{} 'CodeEntry (:doc "|Read the payload arity of an EnumDef variant.")
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn EnumDef Tag (-> Number)
          :tags $ #{} :builtin :internal
        '&enum:assoc $ %{} 'CodeEntry (:doc "|Associate a payload position on an enum value.")
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn T Number Dynamic (-> T) (:generics T) (:open :reflect)
          :tags $ #{} :builtin :internal
          :tests $ []
            %{} 'TestEntry (:name |keeps-bool-identity-after-erased-enum-update)
              :code $ quote $ let
                  replace $ fn (value flag)
                    fn-type $ Fn (Option Bool) Bool (-> Dynamic) (:open :reflect)
                    &enum:nth (&enum:assoc value 1 flag) 1
                  first-key $ replace (Some true) false
                  second-key $ replace (Some false) true
                if (bool? first-key)
                  do (assert= false first-key)
                    assert= true $ contains? (&{} first-key |found) false
                    assert= true $ contains? (&{} false |found) first-key
                  assert= |expected-bool $ &type-of first-key
                if (bool? second-key) (assert= true second-key)
                  assert= |expected-bool $ &type-of second-key
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |retag-preserves-field-type)
              :code $ quote $ let
                  field $ fn (value i)
                    fn-type $ Fn Dynamic Number (-> Dynamic) (:open :reflect)
                    &enum:nth value i
                  renamed? $ fn (value)
                    fn-type $ Fn Dynamic (-> Bool) (:open :reflect)
                    match value
                      (:renamed _) true
                      _ false
                  original $ Some false
                  changed $ &enum:assoc original 0 :renamed
                  payload $ field changed 1
                assert= false $ renamed? original
                assert= true $ renamed? changed
                if (bool? payload) (assert= false payload)
                  assert= :bool $ &type-of payload
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |boxed-bool-enum-updates)
              :code $ quote $ let
                  field $ fn (v i)
                    fn-type $ Fn Dynamic Number (-> Dynamic) (:open :reflect)
                    &enum:nth v i
                  verify $ fn (v)
                    fn-type $ Fn Dynamic (-> Bool) (:open :reflect)
                    if (bool? v) (not v) false
                  boxed $ field (Some false) 1
                  source $ Some 9
                assert= true $ verify $ field
                  &enum:assoc source 1 $ assert-type false Dynamic
                  , 1
                assert= true $ verify $ field (&enum:assoc source 0 boxed) 0
                assert= true $ verify $ field
                  &enum:assoc (:: :old) 0 boxed
                  , 0
                assert= true $ verify $ field
                  &enum:assoc (Some true) 1 boxed
                  , 1
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |updates-payload-at-index-1)
              :code $ quote $ let
                  source $ Some 9
                  updated $ &enum:assoc source 1 42
                assert= (Some 42) updated
                match updated
                  (:some v) (assert= 42 v)
                  (:none) (assert= true false)
              :tags $ #{} :core :unit
        '&enum:count $ %{} 'CodeEntry
          :doc "|Count tag and payload positions in an enum value."
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn T (-> Number) (:generics T)
          :tags $ #{} :builtin :internal
        '&enum:definition $ %{} 'CodeEntry
          :doc "|Return `Option :some EnumDef` for a nominal enum value and `Option :none` for an anonymous enum."
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn T
            -> $ Option EnumDef
            :generics T
          :tags $ #{} :builtin :internal
          :tests $ [] $ %{} 'TestEntry (:name |nominal-definition-evidence)
            :code $ quote $ let
                value $ Some 1
              assert= (Some Option) (&enum:definition value)
              assert-type (&enum:definition value) (Option EnumDef)
              assert= None $ &enum:definition $ :: :anonymous 1
            :tags $ #{} :nominal-definition-proof :unit
        '&enum:impls $ %{} 'CodeEntry
          :doc "|Return implementations attached to an enum value."
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn T
            -> $ List Impl
            :generics T
          :tags $ #{} :builtin :internal
        '&enum:nth $ %{} 'CodeEntry
          :doc "|Read a tag or payload position from an enum value."
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn Dynamic Number (-> Dynamic) (:open :reflect)
          :tags $ #{} :builtin :internal
        '&enum:params $ %{} 'CodeEntry (:doc "|Return enum payload parameters as a list.")
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn Dynamic (-> List) (:open :reflect)
          :tags $ #{} :builtin :internal
        '&enum:validate $ %{} 'CodeEntry
          :doc "|Validate an enum value against its definition.\nReturns &unit when validation succeeds; raises an error otherwise."
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn T Tag (-> Unit) (:generics T)
          :tags $ #{} :builtin :dynamic :internal
        '&env-map $ %{} 'CodeEntry (:doc "|读取全部环境变量为 Map<String, String> 的内部实现。")
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn
            -> $ Map String String
            :features :io
          :tags $ #{} :builtin :env :internal :io :wasi
        '&exclude $ %{} 'CodeEntry
          :doc "|internal function for excluding from set\nSyntax: (&exclude set element)\nParams: set (set), element (any)\nReturns: set\nReturns new set with element excluded"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn (Set T) U
            -> $ Set T
            :generics T U
          :tags $ #{} :builtin :internal
          :tests $ [] $ %{} 'TestEntry (:name |retains-receiver-member-type)
            :code $ quote $ do
              assert= (#{} 2)
                assert-type
                  &exclude (#{} 1 2) 1
                  Set Number
              assert= (#{} 1 2)
                assert-type
                  &exclude (#{} 1 2) |absent
                  Set Number
              assert= (#{})
                &exclude (#{}) |absent
            :tags $ #{} :core :unit
        '&extract-code-into-edn $ %{} 'CodeEntry
          :doc "|internal function for extracting code into EDN\nSyntax: (&extract-code-into-edn code)\nParams: code (quoted code)\nReturns: EDN data structure\nExtracts code structure into EDN format for serialization"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn Dynamic (-> Dynamic) (:open :reflect)
          :tags $ #{} :builtin :internal :macro :meta :non-static-core
          :tests $ [] $ %{} 'TestEntry (:name |rejects-runtime-only-values)
            :code $ quote $ assert= :failed
              try
                do
                  &extract-code-into-edn $ &buffer 0 255
                  , :returned
                fn (_error) :failed
            :tags $ #{} :core :unit
        '&fn:apply $ %{} 'CodeEntry (:doc "|internal helper for fn :apply method entry")
          :code $ quote $ defn &fn:apply (f g)
            fn (x)
              fn-type $ Fn A $ -> C
              g x $ f x
          :schema $ quote $ Fn
            Fn A $ -> B
            Fn A B $ -> C
            -> $ Fn A $ -> C
            :generics A B C
          :tags $ #{} :internal
          :tests $ []
            %{} 'TestEntry (:name |preserves-unary-argument-order)
              :code $ quote $ let
                  producer $ fn (x)
                    fn-type $ Fn Number $ -> Number
                    &* x 2
                  consumer $ fn (left right)
                    fn-type $ Fn Number Number $ -> Number
                    &- left right
                  direct $ &fn:apply producer consumer
                  method $ .apply producer consumer
                assert-type direct $ Fn Number $ -> Number
                assert-type method $ Fn Number $ -> Number
                assert= -3 $ direct 3
                assert= -3 $ method 3
              :tags $ #{} :core :fn-bind-apply-contract :unit
            %{} 'TestEntry (:name |retains-string-input-and-nominal-result)
              :code $ quote $ let
                  producer $ fn (text)
                    fn-type $ Fn String $ -> Number
                    .len text
                  consumer $ fn (text size)
                    fn-type $ Fn String Number $ -> FsPath
                    FsPath :value $ str text |: size
                  direct $ &fn:apply producer consumer
                  method $ .apply producer consumer
                  input |ab
                assert-type direct $ Fn String $ -> FsPath
                assert-type method $ Fn String $ -> FsPath
                assert= (FsPath :value |ab:2) (direct input)
                assert= (FsPath :value |ab:2) (method input)
                assert= (FsPath :value |:0) (method |)
                assert= |ab input
                assert= |ab:2 $ :value $ direct input
                assert= |ab:2 $ :value $ method input
              :tags $ #{} :core :fn-bind-apply-contract :unit
            %{} 'TestEntry (:name |keeps-named-primitive-functions)
              :code $ quote $ let
                  direct $ &fn:apply inc &-
                  method $ .apply inc &-
                assert-type direct $ Fn Number $ -> Number
                assert-type method $ Fn Number $ -> Number
                assert= -1 $ direct 3
                assert= -1 $ method 3
              :tags $ #{} :core :fn-bind-apply-contract :unit
            %{} 'TestEntry (:name |preserves-lazy-construction-and-effects)
              :code $ quote $ let
                  trace $ ref $ [] 0
                  source-calls $ ref 0
                  producer $ fn (x)
                    fn-type $ Fn Number $ -> Number
                    reset! trace $ append (deref trace) 1
                    &* x 2
                  consumer $ fn (left right)
                    fn-type $ Fn Number Number $ -> Number
                    reset! trace $ append (deref trace) 2
                    &- left right
                  method $ .apply
                    do (swap! source-calls inc)
                      reset! trace $ append (deref trace) 3
                      , producer
                    do (swap! source-calls inc)
                      reset! trace $ append (deref trace) 4
                      , consumer
                assert= 2 $ deref source-calls
                assert= ([] 0 3 4) (deref trace)
                assert= -3 $ method 3
                assert= ([] 0 3 4 1 2) (deref trace)
                assert= -4 $ method 4
                assert= ([] 0 3 4 1 2 1 2) (deref trace)
                assert= 2 $ deref source-calls
              :tags $ #{} :core :fn-bind-apply-contract :unit
            %{} 'TestEntry (:expect-trap |producer-failed) (:name |propagates-both-callback-failures)
              :code $ quote $ let
                  producer $ fn (x)
                    fn-type $ Fn Number $ -> Number
                    raise |producer-failed
                  consumer $ fn (left right)
                    fn-type $ Fn Number Number $ -> Number
                    raise |consumer-must-not-run
                  method $ .apply producer consumer
                method 3
              :tags $ #{} :core :fn-bind-apply-contract :unit
            %{} 'TestEntry (:expect-trap |consumer-failed) (:name |propagates-consumer-failure)
              :code $ quote $ let
                  safe-producer $ fn (x)
                    fn-type $ Fn Number $ -> Number
                    &* x 2
                  bad-consumer $ fn (left right)
                    fn-type $ Fn Number Number $ -> Number
                    assert= 3 left
                    assert= 6 right
                    raise |consumer-failed
                  failed $ .apply safe-producer bad-consumer
                failed 3
              :tags $ #{} :core :fn-bind-apply-contract :unit
        '&fn:bind $ %{} 'CodeEntry (:doc "|internal helper for fn :bind method entry")
          :code $ quote $ defn &fn:bind (m f)
            fn (x)
              fn-type $ Fn A $ -> C
              f (m x) x
          :schema $ quote $ Fn
            Fn A $ -> B
            Fn B A $ -> C
            -> $ Fn A $ -> C
            :generics A B C
          :tags $ #{} :internal
          :tests $ []
            %{} 'TestEntry (:name |preserves-unary-argument-order)
              :code $ quote $ let
                  producer $ fn (x)
                    fn-type $ Fn Number $ -> Number
                    &* x 2
                  consumer $ fn (left right)
                    fn-type $ Fn Number Number $ -> Number
                    &- left right
                  direct $ &fn:bind producer consumer
                  method $ .bind producer consumer
                assert-type direct $ Fn Number $ -> Number
                assert-type method $ Fn Number $ -> Number
                assert= 3 $ direct 3
                assert= 3 $ method 3
              :tags $ #{} :core :fn-bind-apply-contract :unit
            %{} 'TestEntry (:name |retains-string-input-and-nominal-result)
              :code $ quote $ let
                  producer $ fn (text)
                    fn-type $ Fn String $ -> Number
                    .len text
                  consumer $ fn (size text)
                    fn-type $ Fn Number String $ -> FsPath
                    FsPath :value $ str size |: text
                  direct $ &fn:bind producer consumer
                  method $ .bind producer consumer
                  input |ab
                assert-type direct $ Fn String $ -> FsPath
                assert-type method $ Fn String $ -> FsPath
                assert= (FsPath :value |2:ab) (direct input)
                assert= (FsPath :value |2:ab) (method input)
                assert= (FsPath :value |0:) (method |)
                assert= |ab input
                assert= |2:ab $ :value $ direct input
                assert= |2:ab $ :value $ method input
              :tags $ #{} :core :fn-bind-apply-contract :unit
            %{} 'TestEntry (:name |keeps-named-primitive-functions)
              :code $ quote $ let
                  direct $ &fn:bind inc &-
                  method $ .bind inc &-
                assert-type direct $ Fn Number $ -> Number
                assert-type method $ Fn Number $ -> Number
                assert= 1 $ direct 3
                assert= 1 $ method 3
              :tags $ #{} :core :fn-bind-apply-contract :unit
            %{} 'TestEntry (:name |preserves-lazy-construction-and-effects)
              :code $ quote $ let
                  trace $ ref $ [] 0
                  source-calls $ ref 0
                  producer $ fn (x)
                    fn-type $ Fn Number $ -> Number
                    reset! trace $ append (deref trace) 1
                    &* x 2
                  consumer $ fn (left right)
                    fn-type $ Fn Number Number $ -> Number
                    reset! trace $ append (deref trace) 2
                    &- left right
                  method $ .bind
                    do (swap! source-calls inc)
                      reset! trace $ append (deref trace) 3
                      , producer
                    do (swap! source-calls inc)
                      reset! trace $ append (deref trace) 4
                      , consumer
                assert= 2 $ deref source-calls
                assert= ([] 0 3 4) (deref trace)
                assert= 3 $ method 3
                assert= ([] 0 3 4 1 2) (deref trace)
                assert= 4 $ method 4
                assert= ([] 0 3 4 1 2 1 2) (deref trace)
                assert= 2 $ deref source-calls
              :tags $ #{} :core :fn-bind-apply-contract :unit
            %{} 'TestEntry (:expect-trap |producer-failed) (:name |propagates-both-callback-failures)
              :code $ quote $ let
                  producer $ fn (x)
                    fn-type $ Fn Number $ -> Number
                    raise |producer-failed
                  consumer $ fn (left right)
                    fn-type $ Fn Number Number $ -> Number
                    raise |consumer-must-not-run
                  method $ .bind producer consumer
                method 3
              :tags $ #{} :core :fn-bind-apply-contract :unit
            %{} 'TestEntry (:expect-trap |consumer-failed) (:name |propagates-consumer-failure)
              :code $ quote $ let
                  safe-producer $ fn (x)
                    fn-type $ Fn Number $ -> Number
                    &* x 2
                  bad-consumer $ fn (left right)
                    fn-type $ Fn Number Number $ -> Number
                    assert= 6 left
                    assert= 3 right
                    raise |consumer-failed
                  failed $ .bind safe-producer bad-consumer
                failed 3
              :tags $ #{} :core :fn-bind-apply-contract :unit
        '&fn:map $ %{} 'CodeEntry (:doc "|internal helper for fn :map method entry")
          :code $ quote $ defn &fn:map (f g)
            fn (x)
              fn-type $ Fn A $ -> C
              f $ g x
          :schema $ quote $ Fn
            Fn B $ -> C
            Fn A $ -> B
            -> $ Fn A $ -> C
            :generics A B C
          :tags $ #{} :internal
          :tests $ []
            %{} 'TestEntry (:name |preserves-direct-and-method-composition-order)
              :code $ quote $ let
                  f $ fn (x)
                    fn-type $ Fn Number $ -> Number
                    &* x 2
                  g $ fn (x)
                    fn-type $ Fn Number $ -> Number
                    &+ x 1
                assert= 8 $
                  &fn:map f g
                  , 3
                assert= 8 $
                  .map f g
                  , 3
              :tags $ #{} :core :fn-map-contract :unit
            %{} 'TestEntry (:name |retains-string-input-and-result-signatures)
              :code $ quote $ let
                  f $ fn (value)
                    fn-type $ Fn Number $ -> String
                    str |len= value
                  g $ fn (text)
                    fn-type $ Fn String $ -> Number
                    .len text
                  direct $ &fn:map f g
                  method $ .map f g
                  input |ab
                assert-type direct $ Fn String $ -> String
                assert-type method $ Fn String $ -> String
                assert= |len=2 $ direct input
                assert= |len=2 $ method input
                assert= |len=0 $ method |
                assert= |ab input
              :tags $ #{} :core :fn-map-contract :unit
            %{} 'TestEntry (:name |retains-nominal-result-signature)
              :code $ quote $ let
                  f $ fn (text)
                    fn-type $ Fn String $ -> FsPath
                    FsPath :value text
                  g $ fn (value)
                    fn-type $ Fn Number $ -> String
                    str value
                  method $ .map f g
                assert-type method $ Fn Number $ -> FsPath
                assert= |4 $ :value $ method 4
              :tags $ #{} :core :fn-map-contract :unit
            %{} 'TestEntry (:name |preserves-construction-and-callback-effects)
              :code $ quote $ let
                  trace $ ref $ [] 0
                  source-calls $ ref 0
                  f $ fn (x)
                    fn-type $ Fn Number $ -> Number
                    reset! trace $ append (deref trace) 1
                    &* x 2
                  g $ fn (x)
                    fn-type $ Fn Number $ -> Number
                    reset! trace $ append (deref trace) 2
                    &+ x 1
                  method $ .map
                    do (swap! source-calls inc)
                      reset! trace $ append (deref trace) 3
                      , f
                    do (swap! source-calls inc)
                      reset! trace $ append (deref trace) 4
                      , g
                assert= 2 $ deref source-calls
                assert= ([] 0 3 4) (deref trace)
                assert= 8 $ method 3
                assert= ([] 0 3 4 2 1) (deref trace)
                assert= 10 $ method 4
                assert= ([] 0 3 4 2 1 2 1) (deref trace)
                assert= 2 $ deref source-calls
              :tags $ #{} :core :fn-map-contract :unit
            %{} 'TestEntry (:expect-trap |mapper-failed) (:name |propagates-mapper-and-receiver-errors)
              :code $ quote $ let
                  f $ fn (x)
                    fn-type $ Fn Number $ -> Number
                    raise |receiver-must-not-run
                  bad-g $ fn (x)
                    fn-type $ Fn Number $ -> Number
                    raise |mapper-failed
                  mapper-failure $ .map f bad-g
                mapper-failure 3
              :tags $ #{} :core :fn-map-contract :unit
            %{} 'TestEntry (:name |keeps-named-and-generic-function-contracts)
              :code $ quote $ do
                let
                    direct $ &fn:map str inc
                    method $ .map str inc
                  assert-type direct $ Fn Number $ -> String
                  assert-type method $ Fn Number $ -> String
                  assert= |4 $ direct 3
                  assert= |4 $ method 3
                let
                    direct $ &fn:map str identity
                    method $ .map str identity
                  assert-type direct $ Fn Number $ -> String
                  assert-type method $ Fn Number $ -> String
                  assert= |3 $ direct 3
                  assert= |3 $ method 3
                let
                    direct $ &fn:map identity identity
                    method $ .map identity identity
                  assert-type direct $ Fn Number $ -> Number
                  assert-type method $ Fn Number $ -> Number
                  assert= 3 $ direct 3
                  assert= 3 $ method 3
              :tags $ #{} :core :fn-map-contract :unit
            %{} 'TestEntry (:name |transports-explicit-open-results)
              :code $ quote $ let
                  f $ fn (x)
                    fn-type $ Fn Number $ -> Dynamic
                    , x
                  g $ fn (x)
                    fn-type $ Fn Number $ -> Number
                    &+ x 1
                  method $ .map f g
                assert-type method $ Fn Number $ -> Dynamic
                assert= 4 $ method 3
              :tags $ #{} :core :fn-map-contract :unit
            %{} 'TestEntry (:expect-trap |receiver-failed) (:name |propagates-receiver-error)
              :code $ quote $ let
                  bad-f $ fn (x)
                    fn-type $ Fn Number $ -> Number
                    assert= 4 x
                    raise |receiver-failed
                  g $ fn (x)
                    fn-type $ Fn Number $ -> Number
                    &+ x 1
                  receiver-failure $ .map bad-f g
                receiver-failure 3
              :tags $ #{} :core :fn-map-contract :unit
        '&fn:mappend $ %{} 'CodeEntry (:doc "|internal helper for fn :mappend method entry")
          :code $ quote $ defn &fn:mappend (f g)
            fn (x)
              fn-type $ {} $ :args ([] 'A)
              &let
                v1 $ f x
                &let
                  v2 $ g x
                  if
                    and (list? v1) (list? v2)
                    &list:concat v1 v2
                    if
                      and (map? v1) (map? v2)
                      merge v1 v2
                      if
                        and (set? v1) (set? v2)
                        union v1 v2
                        if (string? v1) (&str:concat v1 v2) (.mappend v1 v2)
          :schema $ quote $ Fn
            Fn A $ -> B
            Fn A $ -> B
            -> Fn
            :generics A B
          :tags $ #{} :internal
          :tests $ []
            %{} 'TestEntry (:name |combines-lists-maps-sets-and-strings)
              :code $ quote $ do
                assert= ([] 1 2 1 3)
                  (&fn:mappend (fn (x) ([] 1 x)) (fn (x) ([] 1 (+ x 1))))
                    , 2
                assert=
                  {} (:a 2) (:b 1)
                  (&fn:mappend (fn (x) ({} (:a 1) (:b 1))) (fn (x) ({} (:a x))))
                    , 2
                assert= (#{} 1 2 3)
                  (&fn:mappend (fn (x) (#{} 1 x)) (fn (x) (#{} x 3)))
                    , 2
                assert= |n=2 $
                  &fn:mappend
                    fn (x) |n=
                    fn (x) (str x)
                  , 2
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |method-mappend-matches-direct-call)
              :code $ quote $ &let
                h $ .mappend
                  fn (x) ([] x)
                  fn (x)
                    [] $ * x 10
                assert= ([] 3 30) (h 3)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |falls-back-to-the-result-mappend-method)
              :code $ quote $ &let
                h $ &fn:mappend
                  fn (x)
                    fn (y) ([] x y)
                  fn (x)
                    fn (y) ([] y)
                assert= ([] 1 2 2)
                  (h 1) 2
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |calls-f-then-g-once-without-changing-input)
              :code $ quote $ let
                  input $ [] 1
                  *log $ ref $ assert-type ([]) (List Dynamic)
                  h $ &fn:mappend
                    fn (xs)
                      swap! *log $ fn (items)
                        append items $ [] :f xs
                      append xs 2
                    fn (xs)
                      swap! *log $ fn (items)
                        append items $ [] :g xs
                      [] 3
                assert= ([] 1 2 3) (h input)
                assert= ([] 1) input
                assert=
                  []
                    [] :f $ [] 1
                    [] :g $ [] 1
                  , @*log
              :tags $ #{} :core :unit
            %{} 'TestEntry
              :name |rejects-mismatched-results-and-propagates-failures
              :code $ quote $ let
                  fails? $ fn (thunk)
                    try
                      do (thunk) false
                      fn (message) true
                do
                  assert= true $ fails? $ fn ()
                    (&fn:mappend (fn (x) ([] x)) (fn (x) x))
                      , 1
                  assert= true $ fails? $ fn ()
                    (&fn:mappend (fn (x) ({} (:a x))) (fn (x) x))
                      , 1
                  assert= true $ fails? $ fn ()
                    (&fn:mappend (fn (x) (#{} x)) (fn (x) x))
                      , 1
                  assert= |g-failed $ try
                      &fn:mappend
                        fn (x) ([] x)
                        fn (x) (raise |g-failed)
                      , 1
                    fn (message) message
              :tags $ #{} :core :unit
        '&fold-step $ %{} 'CodeEntry
          :doc "|Internal tagged step result for &list:foldl-shortcut: :continue carries the next accumulator (A), :stop carries the early return result (R)."
          :code $ quote $ def &fold-step
            &enum-def:new :&fold-step ([] 'A 'R) ([] :continue 'A) ([] :stop 'R)
          :schema $ quote EnumDef
          :tags $ #{} :internal
        '&fs-create-dir-all $ %{} 'CodeEntry
          :doc "|内部递归目录创建边界；显式接收 Result 原型和宿主错误前缀，供 FsPath wrapper 与 backend lowering 使用。"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn EnumDef String String
            -> $ Result Unit String
            :features :io
          :tags $ #{} :builtin :file :internal :io :wasi
        '&fs-exists? $ %{} 'CodeEntry
          :doc "|内部路径存在检查边界；供 FsPath .exists? 与 backend lowering 使用。"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn String (-> Bool) (:features :io)
          :tags $ #{} :builtin :file :internal :io :wasi
        '&fs-read-bytes $ %{} 'CodeEntry
          :doc "|内部 二进制 文件读取边界；显式接收 Result 原型和宿主错误前缀，供 FsPath wrapper 与 backend lowering 使用。"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn EnumDef String String
            -> $ Result Buffer String
          :tags $ #{} :builtin :file :internal :io :wasi
        '&fs-read-dir $ %{} 'CodeEntry
          :doc "|内部目录枚举原语。根据传入的 enum 定义包装结果，用传入的 struct 定义构造每个子路径，可选第 5 个 Bool 参数控制是否递归（默认 false）。已知构造器时，检查器从定义推断返回类型；否则结果保持开放。公开的 FsPath .read-dir / .walk-dir 返回 Result<List<FsPath>, String>。"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn EnumDef StructDef String String Bool (-> Dynamic) (:open :intrinsic)
          :tags $ #{} :builtin :file :internal :io :wasi
          :tests $ [] $ %{} 'TestEntry (:name |missing-path-returns-typed-result-err)
            :code $ quote $ let
                shallow $ &fs-read-dir Result FsPath |/calcit-core-missing-dir-3612 "|read-dir failed"
                walked $ &fs-read-dir Result FsPath |/calcit-core-missing-dir-3612 "|walk-dir failed" true
              assert-type shallow $ Result (List FsPath) String
              assert-type walked $ Result (List FsPath) String
              assert= true $ .err? shallow
              assert= true $ .err? walked
            :tags $ #{} :core :unit
        '&fs-read-text $ %{} 'CodeEntry
          :doc "|内部 UTF-8 文件读取边界；显式接收 Result 原型和宿主错误前缀，供 FsPath wrapper 与 backend lowering 使用。"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn EnumDef String String
            -> $ Result String String
          :tags $ #{} :builtin :file :internal :io :wasi
        '&fs-remove-file $ %{} 'CodeEntry
          :doc "|内部文件删除边界；显式接收 Result 原型和宿主错误前缀，供 FsPath wrapper 与 backend lowering 使用。"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn EnumDef String String
            -> $ Result Unit String
            :features :io
          :tags $ #{} :builtin :file :internal :io :wasi
        '&fs-rename $ %{} 'CodeEntry
          :doc "|内部文件重命名边界；显式接收 Result 原型和宿主错误前缀，供 FsPath wrapper 与 backend lowering 使用。"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn EnumDef String String String
            -> $ Result Unit String
            :features :io
          :tags $ #{} :builtin :file :internal :io :wasi
        '&fs-write-bytes $ %{} 'CodeEntry
          :doc "|内部 二进制 文件写入边界；显式接收 Result 原型和宿主错误前缀，供 FsPath wrapper 与 backend lowering 使用。"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn EnumDef String Buffer String
            -> $ Result Unit String
          :tags $ #{} :builtin :file :internal :io :wasi
        '&fs-write-text $ %{} 'CodeEntry
          :doc "|内部 UTF-8 文件写入边界；显式接收 Result 原型和宿主错误前缀，供 FsPath wrapper 与 backend lowering 使用。"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn EnumDef String String String
            -> $ Result Unit String
          :tags $ #{} :builtin :file :internal :io :wasi
        '&get-args $ %{} 'CodeEntry (:doc "|读取宿主进程参数的内部实现。")
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn
            -> $ List String
            :features :env :io
          :tags $ #{} :builtin :env :internal :io :wasi
        '&get-calcit-backend $ %{} 'CodeEntry
          :doc "|internal function for getting Calcit backend\nSyntax: (&get-calcit-backend)\nParams: none\nReturns: keyword indicating backend\nReturns current backend like :cr (Calcit Runner) or :js (JavaScript)"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn (-> Tag)
          :tags $ #{} :builtin :internal :io :non-static-core
        '&get-calcit-running-mode $ %{} 'CodeEntry
          :doc "|internal function for getting Calcit running mode\nSyntax: (&get-calcit-running-mode)\nParams: none\nReturns: keyword indicating mode\nReturns current running mode like :dev, :release, or :test"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn (-> Tag)
          :tags $ #{} :builtin :internal :io
        '&get-def-doc $ %{} 'CodeEntry
          :doc "|internal function for reading definition doc metadata (cr/eval runtime only)\nSyntax: (&get-def-doc ns/def)\nParams: target (string or symbol in `ns/def` form)\nReturns: string\nReturns the `:doc` text stored on a loaded definition, or empty string when missing. Not available in calcit-js."
          :code $ quote &runtime-implementation
          :examples $ [] $ quote
            assert= true $ includes? (&get-def-doc |calcit.core/map) |map
          :schema $ quote $ Fn Dynamic (-> String) (:open :reflect)
          :tags $ #{} :builtin :dynamic :internal :io :meta
        '&get-def-schema $ %{} 'CodeEntry
          :doc "|internal function for reading definition schema metadata (cr/eval runtime only)\nSyntax: (&get-def-schema ns/def)\nParams: target (string or symbol in `ns/def` form)\nReturns: EDN data\nReturns the `:schema` value stored on a loaded definition as EDN data. Not available in calcit-js."
          :code $ quote &runtime-implementation
          :examples $ [] $ quote
            assert= :Fn $ &enum:nth (&get-def-schema |calcit.core/map) 0
          :schema $ quote $ Fn Dynamic (-> Dynamic) (:open :reflect)
          :tags $ #{} :builtin :dynamic :internal :io :meta
        '&get-env $ %{} 'CodeEntry
          :doc "|internal function for getting environment variables\nSyntax: (&get-env var-name)\nParams: var-name (string)\nReturns: Option<String>\nReturns `Option :some value` when the variable is set and `Option :none` when it is not"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn String
            -> $ Option String
          :tags $ #{} :builtin :env :internal :io :wasi
          :tests $ [] $ %{} 'TestEntry (:name |missing-variable-is-none)
            :code $ quote $ assert= None (&get-env |__CALCIT_PRIMITIVE_ENV_MISSING_1554__)
            :tags $ #{} :core :env-proof :unit
        '&get-in $ %{} 'CodeEntry
          :doc "|Internal traversal primitive over open data (Map, List, String, Enum, Struct). Returns `Option :some value`; a missing path or a nil encountered during traversal gives `Option :none`. Public get-in is the Struct-rejecting API."
          :code $ quote $ defn &get-in (base path)
            if
              not $ list? path
              raise $ str-spaced "|expects path in a list, got:" path
            if (nil? base) None $ &list-match-internal path (Some base) (y0 ys)
              cond
                  map? base
                  match (&map:get base y0)
                    (:some value) (recur value ys)
                    (:none) None
                (list? base)
                  if
                    and (number? y0) (&>= y0 0)
                      &< y0 $ &list:count base
                    recur (&get-raw base y0) ys
                    , None
                (string? base)
                  if (number? y0)
                    match (&str:nth base y0)
                      (:some value) (recur value ys)
                      (:none) None
                    &get-raw base y0
                true $ recur (&get-raw base y0) ys
          :schema $ quote $ Fn Dynamic (List K)
            -> $ Option Dynamic
            :generics K
            :open :reflect
          :tags $ #{} :internal
          :tests $ [] $ %{} 'TestEntry (:name |handles-empty-path-and-nil-base)
            :code $ quote $ do
              assert= (Some 9)
                &get-in 9 $ []
              assert= None $ &get-in nil $ []
              assert= (Some 2)
                &get-in
                  &{} :a $ &{} :b 2
                  [] :a :b
              assert= (Some false)
                &get-in (&{} :a false) ([] :a)
              assert= None $ &get-in (&{} :a nil) ([] :a)
              assert= None $ &get-in
                &{} :a $ &{}
                [] :a :missing
              assert= (Some 4)
                &get-in
                  &{} :a $ [] 3 4
                  [] :a 1
              assert= None $ &get-in ([]) ([] 0)
              assert= None $ &get-in ([] 3 4) ([] 2)
              assert= None $ &get-in ([] 3 4) ([] -1)
              assert= None $ &get-in ([] 3 4) ([] :missing)
              assert= None $ &get-in
                &{} :a $ [] 3 4
                [] :a 9
              assert= None $ &get-in
                &{} :a $ [] 3 4
                [] :a 9 :child
              assert= (Some false)
                &get-in ([] false 0) ([] 0)
              assert= (Some 0)
                &get-in ([] false 0) ([] 1)
              assert= (Some |b)
                &get-in |abc $ [] 1
              assert= None $ &get-in |abc $ [] 9
            :tags $ #{} :core :unit
        '&get-os $ %{} 'CodeEntry
          :doc "|internal function for getting OS information\nSyntax: (&get-os)\nParams: none\nReturns: keyword indicating OS\nReturns current operating system like :linux, :macos, :windows"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn (-> Tag)
          :tags $ #{} :builtin :internal :io :non-static-core
        '&get-raw $ %{} 'CodeEntry
          :doc "|Internal raw lookup dispatcher for collection algorithms and typed Struct traversal. Public optional lookups use get/get-in; required Struct fields use (:field value)."
          :code $ quote $ defn &get-raw (base k)
            cond
                list? base
                if (number? k) (&list:nth base k) (raise "|&get-raw expected a Number index for list")
              (map? base)
                match (&map:get base k)
                  (:some value) value
                  (:none) (raise "|&get-raw key not found in map")
              (string? base)
                if (number? k)
                  match (&str:nth base k)
                    (:some value) value
                    (:none) (raise "|&get-raw string index out of bounds")
                  raise "|&get-raw expected a Number index for string"
              (enum? base)
                if (number? k) (&enum:nth base k) (raise "|&get-raw expected a Number index for enum")
              (&struct? base)
                if (tag? k) (&struct:get base k) (raise "|&get-raw expected a Tag field for struct")
              true $ raise "|&get-raw expected a collection or struct"
          :schema $ quote $ Fn Dynamic Dynamic (-> Dynamic) (:open :reflect)
          :tags $ #{} :internal
        '&hash $ %{} 'CodeEntry
          :doc "|internal function for hashing\nSyntax: (&hash value)\nParams: value (any)\nReturns: number (hash code)\nComputes hash code for any Calcit value for use in hash tables"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn T (-> Number) (:generics T)
          :tags $ #{} :builtin :internal
          :tests $ [] $ %{} 'TestEntry (:name |ignores-insertion-order)
            :code $ quote $ assert=
              &hash $ &{} :a 1 :b 2 3 :c
              &hash $ &{} 3 :c :a 1 :b 2
            :tags $ #{} :core :unit
        '&http-stream-response! $ %{} 'CodeEntry
          :doc "|内部 HTTP 流式响应写出入口：在 --world http 由 Perceus WASI 直接编译为增量分块输出，在 Native/JS 使用内存缓冲模拟以便编写纯 Calcit :tests。"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn StructDef StructDef EnumDef Number (List HttpHeader)
            Fn HttpStreamWriter
              -> $ Result Unit String
              :features :pass
            -> $ Result HttpResponse String
          :tags $ #{} :builtin :internal
        '&http-stream-write! $ %{} 'CodeEntry (:doc "|内部 HTTP 流式响应 UTF-8 文本分块写出原语。")
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn HttpStreamWriter String
            -> $ Result Unit String
          :tags $ #{} :builtin :internal
        '&http-stream-write-bytes! $ %{} 'CodeEntry (:doc "|内部 HTTP 流式响应二进制 Buffer 分块写出原语。")
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn HttpStreamWriter Buffer
            -> $ Result Unit String
          :tags $ #{} :builtin :internal
        '&impl::new $ %{} 'CodeEntry
          :doc "|internal function for creating trait impl records\nSyntax: (&impl::new trait-or-name (method value) ...)\nParams: trait-or-name (trait/tag/symbol/string), method entries (pairs)\nReturns: impl\nAccepts method key as .method, :tag, symbol, or string"
          :code $ quote &runtime-implementation
          :examples $ [] $ quote
            ; &impl::new DemoTrait $ :: :label $ fn (x) x
          :schema $ quote $ Fn Dynamic (& Dynamic) (-> Impl) (:open :reflect)
          :tags $ #{} :builtin :internal
        '&impl:get $ %{} 'CodeEntry
          :doc "|internal function for getting impl entry by name\nSyntax: (&impl:get impl name)\nParams: impl (impl), name (tag/string/symbol/.method)\nReturns: any\nReturns impl entry value by method name"
          :code $ quote &runtime-implementation
          :examples $ [] $ quote (; &impl:get DemoImpl .label)
          :schema $ quote $ Fn Impl Dynamic (-> Dynamic) (:open :reflect)
          :tags $ #{} :builtin :internal
        '&impl:nth $ %{} 'CodeEntry
          :doc "|internal function for getting impl entry by index\nSyntax: (&impl:nth impl index)\nParams: impl (impl), index (number)\nReturns: any\nReturns impl entry value by index"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn Impl Number (-> Dynamic) (:open :reflect)
          :tags $ #{} :builtin :internal
        '&impl:origin $ %{} 'CodeEntry
          :doc "|Internal primitive for reading the trait origin stored on an impl: `Option :some Trait`, or `Option :none` for an inherent impl."
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn Impl
            -> $ Option Trait
          :tags $ #{} :builtin :internal
        '&include $ %{} 'CodeEntry
          :doc "|向集合加入一个元素，返回同类型的新集合。元素类型与集合一致；空集合从新元素推断类型。需要混合元素时，使用显式开放的 Set Dynamic。"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn (Set T) T
            -> $ Set T
            :generics T
          :tags $ #{} :builtin :internal
          :tests $ []
            %{} 'TestEntry (:name |infers-member-type-from-empty-set)
              :code $ quote $ assert= (#{} 1)
                assert-type
                  &include (#{}) 1
                  Set Number
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |allows-explicitly-open-members)
              :code $ quote $ assert= (#{} 1 |x)
                assert-type
                  &include
                    assert-type (#{} 1) (Set Dynamic)
                    , |x
                  Set Dynamic
              :tags $ #{} :core :unit
        '&init-builtin-impls! $ %{} 'CodeEntry
          :code $ quote $ defn &init-builtin-impls! ()
            ; "this function to make sure builtin impls are loaded"
            identity &core-number-impls
            identity &core-string-impls
            identity &core-set-impls
            identity &core-list-impls
            identity &core-map-impls
            identity &core-fn-impls
            identity &core-enum-impls
            identity &core-struct-impls
            identity &core-scalar-impls
            identity &core-cirru-quote-impls
            identity &core-any-box-impls
            identity &core-text-scalar-impls
            identity &core-ref-impls
            identity &core-buffer-impls
            identity &core-buf-list-impls
            identity &core-def-impls
            identity Add
            identity Compare
            identity Debug
            identity Eq
            identity Hash
            identity Len
            identity Mappable
            identity Multiply
            identity Show
            identity Sliceable
            identity ToString
            if
              &= (&get-calcit-backend) :js
              register-calcit-builtin-impls $ calcit.js/&js-object :number &core-number-impls :string &core-string-impls :set &core-set-impls :list &core-list-impls :map &core-map-impls :fn &core-fn-impls :enum &core-enum-impls :struct &core-struct-impls :scalar &core-scalar-impls :cirru-quote &core-cirru-quote-impls :ref &core-ref-impls :text-scalar &core-text-scalar-impls :anyBox &core-any-box-impls :buffer &core-buffer-impls :buf-list &core-buf-list-impls :def &core-def-impls
            , &unit
          :schema $ quote $ Fn (-> Unit)
          :tags $ #{} :effect :internal
        '&inspect-type $ %{} 'CodeEntry (:doc "|预处理阶段打印表达式的推断类型。")
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn T Tag (-> Unit) (:generics T)
          :tags $ #{} :builtin :dynamic :internal
        '&js-callable:check $ %{} 'CodeEntry
          :doc "|internal JavaScript primitive for checking a JavaScript function (`typeof value === \"function\"`) at the js-callable boundary.\nSyntax: (&js-callable:check f)\nParams: f (js-object)\nReturns: js-callable"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn JsObject (-> JsCallable)
          :tags $ #{} :builtin :internal :js-ffi
        '&js-str:char-code-at $ %{} 'CodeEntry
          :doc "|internal JavaScript primitive for reading a UTF-16 code unit via String.prototype.charCodeAt(index).\nSyntax: (&js-str:char-code-at s idx)\nParams: s (string), idx (number)\nReturns: Option Number"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn String Number
            -> $ Option Number
          :tags $ #{} :builtin :internal :js-ffi
        '&js-str:check $ %{} 'CodeEntry
          :doc "|internal JavaScript primitive for checking a String value at the js-string boundary.\nSyntax: (&js-str:check s)\nParams: s (string)\nReturns: string"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn String (-> String)
          :tags $ #{} :builtin :internal :js-ffi
        '&js-str:replace $ %{} 'CodeEntry
          :doc "|internal JavaScript primitive for calling String.prototype.replace(pattern, replacement) with single-match string semantics.\nSyntax: (&js-str:replace s pattern replacement)\nParams: s (string), pattern (string), replacement (string)\nReturns: string"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn String String String (-> String)
          :tags $ #{} :builtin :internal :js-ffi
        '&js-str:replace-regex $ %{} 'CodeEntry
          :doc "|internal JavaScript primitive for calling String.prototype.replace(regex, callback) with a RegExp and 1-argument string callback.\nSyntax: (&js-str:replace-regex s regex callback)\nParams: s (string), regex (JsObject RegExp), callback (Fn String (-> String))\nReturns: string"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn String JsObject
            Fn String $ -> String
            -> String
          :tags $ #{} :builtin :internal :js-ffi
        '&js-str:to-lower-case $ %{} 'CodeEntry
          :doc "|internal JavaScript primitive for calling String.prototype.toLowerCase() on a validated string.\nSyntax: (&js-str:to-lower-case s)\nParams: s (string)\nReturns: string"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn String (-> String)
          :tags $ #{} :builtin :internal :js-ffi
        '&js-str:to-upper-case $ %{} 'CodeEntry
          :doc "|internal JavaScript primitive for calling String.prototype.toUpperCase() on a validated string.\nSyntax: (&js-str:to-upper-case s)\nParams: s (string)\nReturns: string"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn String (-> String)
          :tags $ #{} :builtin :internal :js-ffi
        '&json:pretty-at $ %{} 'CodeEntry
          :doc "|Internal recursive pretty-printer for closed JsonValue with 2-space indentation."
          :code $ quote $ defn &json:pretty-at (value depth)
            match value
              (:null) |null
              (:bool b) (if b |true |false)
              (:number n) (json-stringify n)
              (:string s) (json-stringify s)
              (:array xs)
                if (&list:empty? xs) |[] $ let
                    next-depth $ &+ depth 1
                    pad $ join-string (repeat "|  " next-depth) |
                    close-pad $ join-string (repeat "|  " depth) |
                    items $ &list:map xs $ fn (item)
                      fn-type $ Fn JsonValue $ -> String
                      str pad $ &json:pretty-at item next-depth
                  str "|[\n" (join-string items "|,\n") "|\n" close-pad |]
              (:object m)
                if (&map:empty? m) |{} $ let
                    next-depth $ &+ depth 1
                    pad $ join-string (repeat "|  " next-depth) |
                    close-pad $ join-string (repeat "|  " depth) |
                    items $ map-list-kv m $ fn (k v)
                      fn-type $ Fn String JsonValue $ -> String
                      str pad (json-stringify k) "|: " $ &json:pretty-at v next-depth
                  str "|{\n" (join-string items "|,\n") "|\n" close-pad |}
          :schema $ quote $ Fn JsonValue Number (-> String)
          :tags $ #{} :internal
        '&let $ %{} 'CodeEntry
          :doc "|internal syntax for local binding (binds only 1 local)\nSyntax: (&let [binding value] body)\nParams: binding (symbol), value (any), body (expression)\nReturns: result of body with binding in scope\nCreates a local binding for a single variable"
          :code $ quote &runtime-implementation
          :examples $ []
            quote $ assert= 6 $ &let
              x $ + 1 2
              * x 2
            quote $ assert= |done $ &let (label |done) label
          :schema $ quote $ Fn Syntax (& Syntax) (-> T) (:generics T)
          :tags $ #{} :builtin :internal :syntax
        '&list-match-internal $ %{} 'CodeEntry
          :doc "|Internal list walk: pass an already bound List, one empty-branch expression, a (head tail) pair, and the nonempty body expressions."
          :code $ quote $ defmacro &list-match-internal (v branch1 pair & branch2)
            quasiquote $ if (&list:empty? ~v) ~branch1 $ &let
                ~ $ &list:nth pair 0
                &list:nth ~v 0
              &let
                  ~ $ &list:nth pair 1
                  &list:slice ~v 1
                &let () ~@branch2
          :schema $ quote $ Macro (Expr A) (Expr B) SyntaxList (& Syntax)
            -> $ Expr T
            :generics A B T
          :tags $ #{} :internal :macro
          :tests $ [] $ %{} 'TestEntry
            :name |uses-natural-branches-and-preserves-expression-order
            :code $ quote $ let
                empty-list $ []
                full-list $ [] 5 6
              assert= 7 $ &list-match-internal empty-list (&+ 3 4) (head tail) (raise |unselected)
              assert= 11 $ &list-match-internal full-list (raise |unselected) (head tail)
                assert= ([] 6) tail
                &+ head $ &list:nth tail 0
            :tags $ #{} :core :unit
        '&list:append $ %{} 'CodeEntry
          :code $ quote $ &runtime-implementation
          :schema $ quote $ Fn (List T) T
            -> $ List T
            :generics T
          :tags $ #{} :builtin :internal
        '&list:apply $ %{} 'CodeEntry
          :doc "|Internal List<T> apply helper. Every function must accept T and return one shared U; results are concatenated as List<U>. Mixed input/function types must be normalized or split before calling."
          :code $ quote $ defn &list:apply (xs fs)
            &list:concat & $ map fs $ fn (f)
              map xs $ fn (x) (f x)
          :schema $ quote $ Fn (List T)
            List $ Fn T $ -> U
            -> $ List U
            :generics T U
          :tags $ #{} :internal
          :tests $ [] $ %{} 'TestEntry (:name |preserves-homogeneous-function-result-types)
            :code $ quote $ do
              assert-type
                  [] 1 2
                  , .apply $ [] str $ fn (x)
                    str $ * x 2
                List String
              assert= ([] |1 |2 |2 |4)
                ([] 1 2) .apply $ [] str $ fn (x)
                  str $ * x 2
        '&list:assoc $ %{} 'CodeEntry
          :doc "|internal function for list association\nSyntax: (&list:assoc list index element)\nParams: list (list), index (number), element (any)\nReturns: list\nReturns new list with element at specified index"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn (List T) Number T
            -> $ List T
            :generics T
          :tags $ #{} :builtin :internal
          :tests $ []
            %{} 'TestEntry (:name |updates-list-item-by-index)
              :code $ quote $ assert= ([] 1 3)
                &list:assoc ([] 1 2) 1 3
              :tags $ #{} :core :unit
            %{} 'TestEntry (:expect-trap true) (:name |rejects-out-of-range-index)
              :code $ quote $ &list:assoc ([] 1 2) 5 9
              :tags $ #{} :core :unit
        '&list:assoc-after $ %{} 'CodeEntry
          :doc "|internal function for associating after element\nSyntax: (&list:assoc-after list target element)\nParams: list (list), target (any), element (any)\nReturns: list\nInserts element after first occurrence of target"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn (List T) Number T
            -> $ List T
            :generics T
          :tags $ #{} :builtin :internal
        '&list:assoc-before $ %{} 'CodeEntry
          :doc "|internal function for associating before element\nSyntax: (&list:assoc-before list target element)\nParams: list (list), target (any), element (any)\nReturns: list\nInserts element before first occurrence of target"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn (List T) Number T
            -> $ List T
            :generics T
          :tags $ #{} :builtin :internal
        '&list:butlast $ %{} 'CodeEntry
          :code $ quote $ &runtime-implementation
          :schema $ quote $ Fn (List T)
            -> $ List T
            :generics T
          :tags $ #{} :builtin :internal
          :tests $ [] $ %{} 'TestEntry (:name |drops-list-tail)
            :code $ quote $ assert= ([] 1 2)
              &list:butlast $ [] 1 2 3
            :tags $ #{} :core :unit
        '&list:concat $ %{} 'CodeEntry
          :doc "|internal function for concatenating lists\nSyntax: (&list:concat list1 list2)\nParams: list1 (list), list2 (list)\nReturns: list\nReturns new list with elements from both lists"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn
            & $ List T
            -> $ List T
            :generics T
          :tags $ #{} :builtin :internal
          :tests $ []
            %{} 'TestEntry (:name |concatenates-many-lists)
              :code $ quote $ assert= ([] 1 2 4 5 7 8)
                &list:concat ([] 1 2) ([] 4 5) ([] 7 8)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |spreads-runtime-list-of-lists)
              :code $ quote $ let
                  xs $ [] ([] 3) ([] 4 5)
                  none $ &list:rest $ [] ([] 9)
                assert= ([] 1 2 3 4 5)
                  &list:concat ([] 1 2) & xs
                assert= ([] 3 4 5) (&list:concat & xs)
                assert= ([] 1 2)
                  &list:concat ([] 1 2) & none
                assert= ([]) (&list:concat & none)
                assert= ([] 1)
                  &list:concat $ [] 1
                assert= ([] 1 2 3)
                  &list:concat ([] 1) & $ [] ([] 2) ([] 3)
              :tags $ #{} :core :unit
        '&list:contains? $ %{} 'CodeEntry
          :doc "|内部原语：按索引检查 List 是否包含该位置。参数为 List<T> 和 Number 索引，返回 Bool；只有范围内的整数索引有效。应用代码首选 .contains-index?；检查元素是否存在请用 .includes?。"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn (List T) Number (-> Bool) (:generics T)
          :tags $ #{} :builtin :internal
          :tests $ [] $ %{} 'TestEntry (:name |checks-list-index-bounds)
            :code $ quote $ do
              assert= true $ &list:contains? ([] :a :b :c) 1
              assert= false $ &list:contains? ([] :a :b :c) 3
              assert= false $ &list:contains? ([] :a :b :c) -1
              assert= false $ &list:contains? ([] :a :b :c) 0.5
              assert= false $ &list:contains? ([] :a :b :c) (/ 1 0)
              assert= false $ &list:contains? ([] :a :b :c) (/ 0 0)
            :tags $ #{} :core :unit
        '&list:count $ %{} 'CodeEntry
          :doc "|internal function for counting list elements\nSyntax: (&list:count list)\nParams: list (list)\nReturns: number\nReturns number of elements in list"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn (List T) (-> Number) (:generics T)
          :tags $ #{} :builtin :internal
        '&list:dissoc $ %{} 'CodeEntry
          :doc "|internal function for list dissociation\nSyntax: (&list:dissoc list index)\nParams: list (list), index (number)\nReturns: list\nReturns new list without element at specified index"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn (List T) Number
            -> $ List T
            :generics T
          :tags $ #{} :builtin :internal
          :tests $ []
            %{} 'TestEntry (:name |removes-list-item-by-index)
              :code $ quote $ assert= ([] :a :b)
                &list:dissoc ([] :a :b :c) 2
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |removes-index-directly)
              :code $ quote $ assert= ([] :a :c)
                &list:dissoc ([] :a :b :c) 1
              :tags $ #{} :core :unit
        '&list:distinct $ %{} 'CodeEntry
          :doc "|internal function for getting distinct list elements\nSyntax: (&list:distinct list)\nParams: list (list)\nReturns: list\nReturns new list with duplicate elements removed"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn (List T)
            -> $ List T
            :generics T
            :where $ T Eq Hash
          :tags $ #{} :builtin :internal
        '&list:empty $ %{} 'CodeEntry (:doc "|internal helper for list :empty method entry")
          :code $ quote $ defn &list:empty (_xs) ([])
          :schema $ quote $ Fn (List T)
            -> $ List T
            :generics T
          :tags $ #{} :internal
        '&list:empty? $ %{} 'CodeEntry
          :doc "|internal function for checking if list is empty\nSyntax: (&list:empty? list)\nParams: list (list)\nReturns: boolean\nReturns true if list has no elements"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn (List T) (-> Bool) (:generics T)
          :tags $ #{} :builtin :internal
        '&list:filter $ %{} 'CodeEntry
          :code $ quote $ defn &list:filter (xs f)
            reduce xs ([])
              defn %&list:filter (acc x)
                fn-type $ Fn (List T) T $ -> (List T)
                if (f x) (append acc x) acc
          :schema $ quote $ Fn (List T)
            Fn T (-> Bool) (:features :pass)
            -> $ List T
            :generics T
          :tags $ #{} :internal
          :tests $ [] $ %{} 'TestEntry (:name |filters-list-items)
            :code $ quote $ assert= ([] 3 4)
              &list:filter ([] 1 2 3 4)
                fn (x) (> x 2)
            :tags $ #{} :core :unit
        '&list:filter-pair $ %{} 'CodeEntry
          :code $ quote $ defn &list:filter-pair (xs f)
            &list:filter xs $ defn %filter-pair (pair)
              fn-type $ Fn P (-> Bool) (:generics P)
              if (list? pair)
                if
                  &= 2 $ &list:count pair
                  &let
                    kept $ f (&list:nth pair 0) (&list:nth pair 1)
                    if (bool? kept) kept $ raise "|filter-pair expected a Bool from the callback"
                  raise "|filter-pair expected a 2-element list pair"
                raise "|filter-pair expected a 2-element list pair"
          :schema $ quote $ Fn
            List $ Tuple K V
            Fn K V (-> Bool) (:features :pass)
            -> $ List $ Tuple K V
            :generics K V
            :cases
              Fn
                List $ Tuple K V
                Fn K V (-> Bool) (:features :pass)
                -> $ List $ Tuple K V
                :generics K V
              Fn
                List $ List E
                Fn E E (-> Bool) (:features :pass)
                -> $ List $ List E
                :generics E
          :tags $ #{} :internal
          :tests $ []
            %{} 'TestEntry (:name |filters-key-value-pairs)
              :code $ quote $ assert=
                [] $ [] :b 12
                &list:filter-pair
                  [] ([] :a 2) ([] :b 12)
                  fn (k v)
                    if (number? v) (> v 10) false
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |filters-typed-map-entries-and-tuples)
              :code $ quote $ let
                  m $ assert-type (&{} |a 2 |b 12) (Map String Number)
                  from-map $ &list:filter-pair (&map:to-list m)
                    fn (k v) (> v 10)
                  tuples $ assert-type
                    [] ([] :a 2) ([] :b 12)
                    List $ Tuple Tag Number
                  from-tuples $ &list:filter-pair tuples $ fn (k v) (> v 10)
                assert-type from-map $ List $ Tuple String Number
                assert-type from-tuples $ List $ Tuple Tag Number
                assert=
                  [] $ [] |b 12
                  , from-map
                assert=
                  [] $ [] :b 12
                  , from-tuples
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |filters-homogeneous-list-pairs)
              :code $ quote $ let
                  xs $ assert-type
                    [] ([] 1 2) ([] 3 12)
                    List $ List Number
                  kept $ &list:filter-pair xs $ fn (k v) (> v 10)
                assert-type kept $ List $ List Number
                assert=
                  [] $ [] 3 12
                  , kept
              :tags $ #{} :core :unit
            %{} 'TestEntry (:expect-trap |filter-callback-failed) (:name |preserves-empty-input-and-errors)
              :code $ quote $ do
                assert= ([])
                  &list:filter-pair ([])
                    fn (k v) (raise |unexpected-callback)
                &list:filter-pair
                  assert-type
                    [] $ [] :a 1
                    List $ Tuple Tag Number
                  fn (k v) (raise |filter-callback-failed)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:expect-trap true) (:name |rejects-short-pair-element)
              :code $ quote $ &list:filter-pair
                [] $ [] :a
                fn (k v) true
              :tags $ #{} :core :unit
            %{} 'TestEntry (:expect-trap true) (:name |rejects-oversized-pair-element)
              :code $ quote $ &list:filter-pair
                assert-type
                  [] $ [] 1 2 3
                  List $ List Number
                fn (k v) (> v 0)
              :tags $ #{} :core :unit
        '&list:find-index-from $ %{} 'CodeEntry
          :code $ quote $ defn &list:find-index-from (xs f i)
            if
              &>= i $ &list:count xs
              , None $ if
                f $ &list:nth xs i
                Some i
                recur xs f $ &+ i 1
          :schema $ quote $ Fn (List T)
            Fn T (-> Bool) (:features :pass)
            , Number
              -> $ Option Number
              :generics T
        '&list:find-last $ %{} 'CodeEntry
          :code $ quote $ defn &list:find-last (xs f)
            foldr-shortcut xs None None $ fn (_acc x)
              if (f x)
                ControlFlow :break $ Some x
                ControlFlow :continue None
          :schema $ quote $ Fn (List T)
            Fn T (-> Bool) (:features :pass)
            -> $ Option T
            :generics T
          :tags $ #{} :internal
          :tests $ []
            %{} 'TestEntry (:name |finds-last-matching-item)
              :code $ quote $ assert= (Some 9)
                &list:find-last ([] 1 3 5 7 9)
                  fn (x) (> x 5)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |finds-last-no-match)
              :code $ quote $ assert= None
                &list:find-last ([] 1 3 5)
                  fn (x) (> x 8)
              :tags $ #{} :core :unit
        '&list:find-last-index $ %{} 'CodeEntry
          :code $ quote $ defn &list:find-last-index (xs f)
            let
                index $ foldr-shortcut xs
                  dec $ .len xs
                  , -1 $ fn (idx x)
                    if (f x) (ControlFlow :break idx)
                      ControlFlow :continue $ &- idx 1
              if (< index 0) None $ Some index
          :schema $ quote $ Fn (List T)
            Fn T (-> Bool) (:features :pass)
            -> $ Option Number
            :generics T
          :tags $ #{} :internal
          :tests $ []
            %{} 'TestEntry (:name |finds-last-index-boundaries)
              :code $ quote $ do
                assert= (Some 4)
                  &list:find-last-index ([] 1 3 5 7 9)
                    fn (x) (> x 5)
                assert= None $ &list:find-last-index ([] 1 3)
                  fn (x) (> x 8)
                assert= (Some 2)
                  &list:find-last-index ([] 1 3 5 7)
                    fn (x) (&= x 5)
                assert= (Some 0)
                  &list:find-last-index ([] 1 3 5)
                    fn (x) (&= x 1)
                assert= None $ &list:find-last-index ([])
                  fn (x) (&= x 1)
                assert= (Some 2)
                  &list:last-index-of ([] :a :b :target :other) :target
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |right-to-left-short-circuit)
              :code $ quote $ assert= (Some 2)
                &list:find-last-index ([] 1 2 3 4)
                  fn (value)
                    if (< value 3) (raise |predicate-ran-before-or-after-match) (&= value 3)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |empty-does-not-call-predicate)
              :code $ quote $ assert= None
                &list:find-last-index ([])
                  fn (_value) (raise |predicate-ran-on-empty)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |preserves-input-after-match-and-miss)
              :code $ quote $ let
                  xs $ [] 1 2 3 4
                assert= (Some 2)
                  &list:find-last-index xs $ fn (value) (&= value 3)
                assert= ([] 1 2 3 4) xs
                assert= None $ &list:find-last-index xs $ fn (value) (> value 10)
                assert= ([] 1 2 3 4) xs
              :tags $ #{} :core :unit
        '&list:first $ %{} 'CodeEntry
          :doc "|internal function for getting first list element\nSyntax: (&list:first list)\nParams: list (list)\nReturns: Option<T>\nReturns `Option :some first-element`, or `Option :none` for an empty list"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn (List T)
            -> $ Option T
            :generics T
          :tags $ #{} :builtin :internal
          :tests $ []
            %{} 'TestEntry (:name |returns-some-first-element)
              :code $ quote $ assert= (Some 1)
                &list:first $ [] 1 2
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |returns-none-for-empty-list)
              :code $ quote $ assert= None
                &list:first $ []
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |keeps-nil-first-element-distinct-from-empty)
              :code $ quote $ do
                assert= (Some nil)
                  &list:first $ [] nil
                assert= (Some false)
                  &list:first $ [] false
              :tags $ #{} :core :unit
        '&list:flatten $ %{} 'CodeEntry
          :code $ quote $ defn &list:flatten (xs)
            if (list? xs)
              &list:concat & $ map xs &list:flatten
              [] xs
          :schema $ quote $ Fn Dynamic
            -> $ List Dynamic
            :open :reflect
          :tags $ #{} :internal
          :tests $ [] $ %{} 'TestEntry (:name |flattens-nested-lists-and-sets)
            :code $ quote $ assert=
              [] 1 2 3 4 5 6 7 8
              &list:flatten $ [] 1 2
                [] 3 4 $ [] 5 6
                , 7 8
            :tags $ #{} :core :unit
        '&list:foldl $ %{} 'CodeEntry
          :code $ quote $ &runtime-implementation
          :schema $ quote $ Fn (List T) U
            Fn U T (-> U) (:features :pass)
            -> U
            :generics T U
          :tags $ #{} :builtin :internal
          :tests $ [] $ %{} 'TestEntry (:name |keeps-map-key-and-value-types)
            :code $ quote $ assert= 5
              &list:foldl
                {} (:a 2) (:b 3)
                , 0 $ fn (acc entry)
                  let[] (k v) entry (assert-type k Tag) (assert-type v Number) (&+ acc v)
            :tags $ #{} :core :unit
        '&list:foldl-shortcut $ %{} 'CodeEntry
          :doc "|Short-circuit left fold over a List, Set, or Map. Map reducers receive a two-item List. The reducer returns &fold-step (:continue A or :stop R), or legacy :: Bool payload (false continues with A, true stops and returns R). Exhaustion returns the supplied default (R). Accumulator A and result R are distinct."
          :code $ quote $ &runtime-implementation
          :schema $ quote $ Fn Dynamic Dynamic Dynamic Fn (-> Dynamic) (:open :intrinsic)
          :tags $ #{} :builtin :internal
          :tests $ []
            %{} 'TestEntry (:name |proven-shortcut-bool)
              :code $ quote $ let
                  result $ &list:foldl-shortcut ([] 1 2) true true $ fn (acc item) (:: true false)
                assert-type result Bool
                assert= false result
              :tags $ #{} :core :shortcut-fold-proof :unit
            %{} 'TestEntry (:name |proven-shortcut-payload)
              :code $ quote $ let
                  result $ &list:foldl-shortcut ([] 1 2 3) 0 99 $ fn (acc item)
                    let
                        next $ + acc item
                      if (= item 2) (:: true next) (:: false next)
                assert-type result Number
                assert= 3 result
              :tags $ #{} :core :shortcut-fold-proof :unit
            %{} 'TestEntry (:name |shortcut-default-and-source)
              :code $ quote $ let
                  items $ [] 1 2 3
                assert= 99 $ &list:foldl-shortcut items 0 99 $ fn (acc item)
                  :: false $ + acc item
                assert= ([] 1 2 3) items
              :tags $ #{} :core :shortcut-fold-proof :unit
            %{} 'TestEntry (:name |shortcut-empty-default)
              :code $ quote $ let
                  result $ &list:foldl-shortcut ([]) 0 99 $ fn (acc item) (:: true 0)
                assert-type result Number
                assert= 99 result
              :tags $ #{} :core :shortcut-fold-proof :unit
            %{} 'TestEntry (:name |shortcut-right-order)
              :code $ quote $ let
                  result $ foldr-shortcut ([] 1 2 3) 0 99 $ fn (acc item) (ControlFlow :break item)
                assert-type result Number
                assert= 3 result
              :tags $ #{} :core :shortcut-fold-proof :unit
            %{} 'TestEntry (:name |open-receiver-proven-bool)
              :code $ quote $ let
                  all-proven $ fn (xs predicate)
                    fn-type $ Fn Dynamic
                      Fn Dynamic $ -> Bool
                      -> Bool
                    &list:foldl-shortcut xs true true $ fn (acc item)
                      if (predicate item) (:: false acc) (:: true false)
                  answer $ all-proven ([] 1)
                    fn (item) true
                assert-type answer Bool
                assert= true answer
              :tags $ #{} :open-fold-proof :unit
            %{} 'TestEntry (:name |open-receiver-empty-default)
              :code $ quote $ let
                  reduce-open $ fn (xs)
                    fn-type $ Fn Dynamic $ -> Number
                    &list:foldl-shortcut xs 0 7 $ fn (acc item) (:: false acc)
                  answer $ reduce-open $ []
                assert-type answer Number
                assert= 7 answer
              :tags $ #{} :open-fold-proof :unit
            %{} 'TestEntry (:name |open-receiver-ordinary-fold)
              :code $ quote $ let
                  reduce-open $ fn (xs)
                    fn-type $ Fn Dynamic $ -> Number
                    foldl xs 0 $ fn (acc item) (&+ acc 1)
                  answer $ reduce-open $ [] 1 2
                assert-type answer Number
                assert= 2 answer
              :tags $ #{} :open-fold-proof :unit
            %{} 'TestEntry (:name |fold-step-distinct-acc-and-result-stop)
              :code $ quote $ let
                  result $ &list:foldl-shortcut ([] 1 2 3) 0 |missing $ fn (acc item)
                    let
                        next $ + acc item
                      if (&= item 2) (&fold-step :stop |found) (&fold-step :continue next)
                assert-type result String
                assert= |found result
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |fold-step-distinct-acc-and-result-exhaust)
              :code $ quote $ let
                  result $ &list:foldl-shortcut ([] 1 2 3) 0 |missing $ fn (acc item)
                    &fold-step :continue $ + acc item
                assert-type result String
                assert= |missing result
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |fold-step-distinct-acc-and-option-result)
              :code $ quote $ let
                  result $ &list:foldl-shortcut ([] 1 2 3 4) 0 None $ fn (acc item)
                    let
                        next $ + acc item
                      if (&>= next 4)
                        &fold-step :stop $ Some next
                        &fold-step :continue next
                assert-type result $ Option Number
                assert= (Some 6) result
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |fold-step-empty-skips-callback)
              :code $ quote $ let
                  *calls $ ref 0
                  result $ &list:foldl-shortcut ([]) 0 |empty $ fn (acc item)
                    swap! *calls $ fn (n) (+ n 1)
                    &fold-step :stop |bad
                assert-type result String
                assert= |empty result
                assert= 0 $ deref *calls
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |fold-step-stops-without-calling-after-stop)
              :code $ quote $ let
                  *seen $ ref $ assert-type ([]) (List Number)
                  result $ &list:foldl-shortcut ([] 1 2 3 4) 0 |missing $ fn (acc item) (swap! *seen append item)
                    let
                        next $ + acc item
                      if (&= item 2) (&fold-step :stop |stopped) (&fold-step :continue next)
                assert-type result String
                assert= |stopped result
                assert= ([] 1 2) (deref *seen)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |fold-step-typed-fn-value)
              :code $ quote $ let
                  step $ fn (acc item)
                    fn-type $ Fn Number Number $ -> (calcit.core/&fold-step Number String)
                    let
                        next $ + acc item
                      if (&>= next 5) (&fold-step :stop |hit) (&fold-step :continue next)
                  result $ &list:foldl-shortcut ([] 1 2 3 4) 0 |miss step
                assert-type result String
                assert= |hit result
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |legacy-bool-distinct-acc-and-result)
              :code $ quote $ let
                  result $ &list:foldl-shortcut ([] 1 2 3) 0 |missing $ fn (acc item)
                    let
                        next $ + acc item
                      if (&= item 2) (:: true |found) (:: false next)
                assert-type result String
                assert= |found result
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |fold-step-set-and-map)
              :code $ quote $ let
                  set-res $ &list:foldl-shortcut (#{} 1 2 3) 0 |no $ fn (acc item)
                    if (&= item 2) (&fold-step :stop |yes)
                      &fold-step :continue $ + acc item
                  map-res $ &list:foldl-shortcut
                    {} (:a 1) (:b 2)
                    , 0 |no $ fn (acc entry)
                      if
                        &= (&list:nth entry 1) 2
                        &fold-step :stop |yes
                        &fold-step :continue $ + acc 1
                assert-type set-res String
                assert= |yes set-res
                assert-type map-res String
                assert= |yes map-res
              :tags $ #{} :core :unit
            %{} 'TestEntry (:expect-trap |boom) (:name |fold-step-callback-raise)
              :code $ quote $ &list:foldl-shortcut ([] 1 2) 0 |fallback
                fn (acc item) (raise |boom)
              :tags $ #{} :core :unit
        '&list:includes? $ %{} 'CodeEntry
          :doc "|内部原语：检查 List 中是否包含指定元素，参数为 List<T> 和 T，返回 Bool。它与按 Number 索引检查范围的 &list:contains? 不同；业务代码优先使用接收者方法 .includes?。"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn (List T) T (-> Bool) (:generics T)
            :where $ T Eq
          :tags $ #{} :builtin :internal
          :tests $ []
            %{} 'TestEntry (:name |checks-list-elements)
              :code $ quote $ do
                assert= true $ &list:includes? ([] :a :b :c) :b
                assert= false $ &list:includes? ([] :a :b :c) :d
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |finds-nan-elements)
              :code $ quote $ let
                  not-a-number $ sqrt -1
                assert= true $ &list:includes? ([] 1 not-a-number) not-a-number
                assert= false $ &list:includes? ([] 1 2) not-a-number
              :tags $ #{} :core :unit
        '&list:index-of-from $ %{} 'CodeEntry
          :code $ quote $ defn &list:index-of-from (xs item i)
            if
              &>= i $ &list:count xs
              , None $ if
                &= item $ &list:nth xs i
                Some i
                recur xs item $ &+ i 1
          :schema $ quote $ Fn (List T) T Number
            -> $ Option Number
            :generics T
            :where $ T Eq
        '&list:last $ %{} 'CodeEntry
          :doc "|Internal last-element reader: `Option :some last-element`, or `Option :none` for an empty list."
          :code $ quote $ &runtime-implementation
          :schema $ quote $ Fn (List T)
            -> $ Option T
            :generics T
          :tags $ #{} :builtin :internal
          :tests $ []
            %{} 'TestEntry (:name |returns-some-last-element)
              :code $ quote $ assert= (Some 2)
                &list:last $ [] 1 2
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |returns-none-for-empty-list)
              :code $ quote $ assert= None
                &list:last $ []
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |keeps-nil-last-element-distinct-from-empty)
              :code $ quote $ assert= (Some nil)
                &list:last $ [] 1 nil
              :tags $ #{} :core :unit
        '&list:last-index-of $ %{} 'CodeEntry
          :code $ quote $ defn &list:last-index-of (xs item)
            &list:find-last-index xs $ defn %last-index-of (x)
              fn-type $ Fn T $ -> Bool
              &= item x
          :schema $ quote $ Fn (List T) T
            -> $ Option Number
            :generics T
            :where $ T Eq
          :tags $ #{} :internal
        '&list:map $ %{} 'CodeEntry
          :code $ quote $ defn &list:map (xs f)
            foldl xs ([])
              defn %&list:map (acc x)
                fn-type $ Fn (List U) T $ -> (List U)
                append acc $ f x
          :schema $ quote $ Fn (List T)
            Fn T (-> U) (:features :pass)
            -> $ List U
            :generics T U
          :tags $ #{} :internal
          :tests $ []
            %{} 'TestEntry (:name |maps-items-with-function)
              :code $ quote $ assert= ([] 4 5 6)
                &list:map ([] 1 2 3)
                  fn (x) (+ x 3)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |typed-empty-accumulator)
              :code $ quote $ do
                assert= ([])
                  &list:map ([]) &str
                assert= ([] |1 |2)
                  &list:map ([] 1 2) &str
                assert-type
                  &list:map ([] 1 2) &str
                  List String
              :tags $ #{} :generic-fold-proof :unit
        '&list:map-pair $ %{} 'CodeEntry
          :code $ quote $ defn &list:map-pair (xs f)
            &list:map xs $ defn %map-pair (pair)
              fn-type $ Fn P (-> R) (:generics P)
              if (list? pair)
                if
                  &= 2 $ &list:count pair
                  f (&list:nth pair 0) (&list:nth pair 1)
                  raise "|map-pair expected a 2-element list pair"
                raise "|map-pair expected a 2-element list pair"
          :schema $ quote $ Fn
            List $ Tuple K V
            Fn K V (-> R) (:features :pass)
            -> $ List R
            :generics K V R
            :cases
              Fn
                List $ Tuple K V
                Fn K V (-> R) (:features :pass)
                -> $ List R
                :generics K V R
              Fn
                List $ List E
                Fn E E (-> R) (:features :pass)
                -> $ List R
                :generics E R
          :tags $ #{} :internal
          :tests $ []
            %{} 'TestEntry (:name |maps-key-value-pairs)
              :code $ quote $ assert=
                [] ([] :a 11) ([] :b 12)
                &list:map-pair
                  [] ([] :a 1) ([] :b 2)
                  fn (k v)
                    [] k $ +
                      let
                          numeric-value v
                        if (number? numeric-value) numeric-value $ raise "|Expected a Number"
                      , 10
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |uses-strict-named-call)
              :code $ quote $ assert=
                [] ([] :a 1) ([] :b 11)
                &list:map-pair
                  [] ([] :a 2) ([] :b 12)
                  fn (k n)
                    [] k $ &- n 1
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |preserves-list-result-with-open-map-payload)
              :code $ quote $ let
                  consume $ fn (pairs)
                    fn-type $ Fn
                      List $ List Dynamic
                      -> Number
                    count pairs
                  produce $ fn (tasks)
                    fn-type $ Fn
                      Map String $ Map Tag Dynamic
                      -> Number
                    consume $ &list:map-pair (&map:to-list tasks)
                      fn (k task) ([] k 4)
                assert= 1 $ produce $ {}
                  |task-1 $ {} $ :text |example
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |preserves-scalar-result-and-empty-input)
              :code $ quote $ let
                  produce $ fn (tasks)
                    fn-type $ Fn
                      Map String $ Map Tag Dynamic
                      -> $ List Number
                    &list:map-pair (&map:to-list tasks)
                      fn (k task) 4
                assert= ([] 4)
                  produce $ {} $ |task-1
                    {} $ :text |example
                assert= ([])
                  &list:map-pair ([])
                    fn (k v) (raise |unexpected-callback)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |preserves-order-input-and-errors)
              :code $ quote $ let
                  input $ [] ([] :a 1) ([] :b 2)
                  calls $ ref $ assert-type ([]) (List Dynamic)
                  result $ &list:map-pair input $ fn (k v)
                    swap! calls $ fn (items) (append items k)
                    [] k v
                assert= input result
                assert= ([] :a :b) (deref calls)
                assert=
                  [] ([] :a 1) ([] :b 2)
                  , input
                assert= |pair-callback-failed $ try
                  &list:map-pair input $ fn (k v) (raise |pair-callback-failed)
                  fn (error) error
                assert= :rejected $ try
                  do
                    &list:map-pair
                      [] $ [] :a
                      fn (k v) ([] k v)
                    , :returned
                  fn (error) :rejected
                assert= :rejected $ try
                  do
                    &list:map-pair
                      assert-type
                        [] $ [] 1 2 3
                        List $ List Number
                      fn (k v) (+ k v)
                    , :returned
                  fn (error) :rejected
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |maps-distinct-map-to-list-entries)
              :code $ quote $ let
                  m $ assert-type (&{} |a 1 |b 2) (Map String Number)
                  values $ &list:map-pair (&map:to-list m)
                    fn (k v) (+ v 10)
                  labels $ &list:map-pair (&map:to-list m)
                    fn (k v) (str k |= v)
                assert-type values $ List Number
                assert-type labels $ List String
                assert= (#{} 11 12) (&list:to-set values)
                assert= (#{} |a=1 |b=2) (&list:to-set labels)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |maps-fixed-tuple-and-homogeneous-list-pairs)
              :code $ quote $ let
                  tuples $ assert-type
                    [] ([] :a 1) ([] :b 2)
                    List $ Tuple Tag Number
                  tuple-out $ &list:map-pair tuples $ fn (k v) (+ v 10)
                  lists $ assert-type
                    [] ([] 1 2) ([] 3 4)
                    List $ List Number
                  list-out $ &list:map-pair lists $ fn (k v) (+ k v)
                assert-type tuple-out $ List Number
                assert-type list-out $ List Number
                assert= ([] 11 12) tuple-out
                assert= ([] 3 7) list-out
              :tags $ #{} :core :unit
        '&list:mappend $ %{} 'CodeEntry (:doc "|internal helper for list :mappend method entry")
          :code $ quote $ defn &list:mappend (x y) (&list:concat x y)
          :schema $ quote $ Fn (List T) (List T)
            -> $ List T
            :generics T
          :tags $ #{} :internal
        '&list:max $ %{} 'CodeEntry
          :code $ quote $ defn &list:max (xs)
            if (&list:empty? xs) None $ Some $ &list:max-loop (&list:rest xs) (&list:nth xs 0)
          :schema $ quote $ Fn (List Number)
            -> $ Option Number
          :tags $ #{} :internal
        '&list:max-loop $ %{} 'CodeEntry
          :code $ quote $ defn &list:max-loop (xs acc)
            if (&list:empty? xs) acc $ &let
              x $ &list:nth xs 0
              recur (&list:rest xs)
                if (&> x acc) x acc
          :schema $ quote $ Fn (List Number) Number (-> Number)
          :tags $ #{} :internal
        '&list:min $ %{} 'CodeEntry
          :code $ quote $ defn &list:min (xs)
            if (&list:empty? xs) None $ Some $ &list:min-loop (&list:rest xs) (&list:nth xs 0)
          :schema $ quote $ Fn (List Number)
            -> $ Option Number
          :tags $ #{} :internal
        '&list:min-loop $ %{} 'CodeEntry
          :code $ quote $ defn &list:min-loop (xs acc)
            if (&list:empty? xs) acc $ &let
              x $ &list:nth xs 0
              recur (&list:rest xs)
                if (&< x acc) x acc
          :schema $ quote $ Fn (List Number) Number (-> Number)
          :tags $ #{} :internal
        '&list:nth $ %{} 'CodeEntry
          :doc "|Internal List<T> index primitive. A valid index returns T; invalid indexes fail instead of returning nil. User code should use nth for Option<T>."
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn (List T) Number (-> T) (:generics T)
          :tags $ #{} :builtin :internal
          :tests $ []
            %{} 'TestEntry (:name |returns-nth-directly)
              :code $ quote $ assert= :b
                &list:nth ([] :a :b :c) 1
              :tags $ #{} :core :unit
            %{} 'TestEntry (:expect-trap true) (:name |rejects-non-integer-index)
              :code $ quote $ &list:nth ([] 1 2 3) 1.5
              :tags $ #{} :core :unit
            %{} 'TestEntry (:expect-trap true) (:name |rejects-negative-index)
              :code $ quote $ &list:nth ([] 1 2 3) -1
              :tags $ #{} :core :unit
        '&list:prepend $ %{} 'CodeEntry
          :code $ quote $ &runtime-implementation
          :schema $ quote $ Fn (List T) T
            -> $ List T
            :generics T
          :tags $ #{} :builtin :internal
        '&list:range $ %{} 'CodeEntry
          :code $ quote $ &runtime-implementation
          :schema $ quote $ Fn Number Number Number
            -> $ List Number
          :tags $ #{} :builtin :internal
        '&list:rest $ %{} 'CodeEntry
          :doc "|internal function for getting rest of list\nSyntax: (&list:rest list)\nParams: list (list)\nReturns: list\nReturns list without first element"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn (List T)
            -> $ List T
            :generics T
          :tags $ #{} :builtin :internal
          :tests $ [] $ %{} 'TestEntry (:name |drops-list-head)
            :code $ quote $ assert= ([] 2 3 4)
              &list:rest $ [] 1 2 3 4
            :tags $ #{} :core :unit
        '&list:reverse $ %{} 'CodeEntry
          :doc "|internal function for reversing lists\nSyntax: (&list:reverse list)\nParams: list (list)\nReturns: list\nReturns new list with elements in reverse order"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn (List T)
            -> $ List T
            :generics T
          :tags $ #{} :builtin :internal
          :tests $ []
            %{} 'TestEntry (:name |reverses-list-order)
              :code $ quote $ assert= ([] 4 3 2 1)
                &list:reverse $ [] 1 2 3 4
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |rejects-nil-input)
              :code $ quote $ let
                  as-dynamic $ fn ()
                    fn-type $ Fn $ -> Dynamic
                    , nil
                assert= :failed $ try
                  do
                    &list:reverse $ as-dynamic
                    , :ok
                  fn (_err) :failed
              :tags $ #{} :core :unit
        '&list:slice $ %{} 'CodeEntry
          :doc "|internal function for slicing lists\nSyntax: (&list:slice list start end)\nParams: list (list), start (number), end (number)\nReturns: list\nReturns sublist from start to end index"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn (List T) Number Number
            -> $ List T
            :generics T
          :tags $ #{} :builtin :internal
          :tests $ []
            %{} 'TestEntry (:name |slices-list-with-exclusive-end)
              :code $ quote $ assert= ([] :b :c :d)
                &list:slice ([] :a :b :c :d) 1 4
              :tags $ #{} :core :unit
            %{} 'TestEntry (:expect-trap true) (:name |rejects-fractional-bounds)
              :code $ quote $ &list:slice ([] 1 2 3 4) 0.5 2
              :tags $ #{} :core :unit
        '&list:sort $ %{} 'CodeEntry
          :code $ quote $ &runtime-implementation
          :schema $ quote $ Fn (List T)
            Fn T T (-> Number) (:features :pass)
            -> $ List T
            :generics T
          :tags $ #{} :builtin :internal
          :tests $ [] $ %{} 'TestEntry (:name |sorts-with-comparator)
            :code $ quote $ assert= ([] 1 2 3 4)
              &list:sort ([] 4 1 3 2)
                fn (a b) (- a b)
            :tags $ #{} :core :unit
        '&list:sort-by $ %{} 'CodeEntry
          :code $ quote $ defn &list:sort-by (xs f)
            if (tag? f)
              sort xs $ defn %&list:sort-by (a b)
                &compare (&get-raw a f) (&get-raw b f)
              sort xs $ defn %&list:sort-by (a b)
                &compare (f a) (f b)
          :schema $ quote $ Fn (List T) Dynamic
            -> $ List T
            :generics T
            :open :intrinsic
            :cases
              Fn (List T)
                Fn T (-> K) (:features :pass)
                -> $ List T
                :generics T K
                :where $ K Compare
              Fn (List T) Tag
                -> $ List T
                :generics T
          :tags $ #{} :internal
          :tests $ []
            %{} 'TestEntry (:name |sorts-by-function-key)
              :code $ quote $ do
                assert= ([] 1 2 3 4)
                  &list:sort-by ([] 4 1 3 2) identity
                assert= ([] 1 2 3)
                  .sort-by ([] 3 1 2) identity
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |method-syntax-sort-by-with-hinted-key-fn)
              :code $ quote $ assert= ([] 1 2 3)
                .sort-by ([] 3 1 2)
                  fn (x)
                    fn-type $ Fn Number $ -> Number
                    , x
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |selects-fn-and-tag-cases-and-empty-input)
              :code $ quote $ let
                  empty-nums $ assert-type ([]) (List Number)
                  entries $ map-entries $ &{} |b 2 |a 1
                  nums $ assert-type ([] 3 1 2) (List Number)
                assert= ([])
                  &list:sort-by empty-nums $ fn (x) (raise |unexpected-sort-callback)
                assert= ([] 3 2 1)
                  &list:sort-by nums $ fn (x) (&* x -1)
                assert= ([] 1 2)
                  map (&list:sort-by entries :value)
                    fn (entry) (:value entry)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |local-alias-selects-fn-and-tag-cases)
              :code $ quote $ let
                  order &list:sort-by
                  entries $ map-entries $ &{} |b 2 |a 1
                  nums $ assert-type ([] 3 1 2) (List Number)
                assert= ([] 3 2 1)
                  order nums $ fn (x) (&* x -1)
                assert= ([] 1 2)
                  map (order entries :value)
                    fn (entry) (:value entry)
              :tags $ #{} :core :unit
        '&list:to-set $ %{} 'CodeEntry
          :doc "|internal function for converting list to set\nSyntax: (&list:to-set list)\nParams: list (list)\nReturns: set\nConverts list to set, removing duplicates"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn (List T)
            -> $ Set T
            :generics T
            :where $ T Eq Hash
          :tags $ #{} :builtin :internal
          :tests $ [] $ %{} 'TestEntry (:name |deduplicates-list-members)
            :code $ quote $ assert= (#{} 1)
              &list:to-set $ [] 1 1 1 1
            :tags $ #{} :core :unit
        '&list? $ %{} 'CodeEntry (:doc "|检查值是否为 List，其他值返回 false。")
          :code $ quote $ def &list? &runtime-implementation
          :schema $ quote $ Fn T (-> Bool) (:generics T)
          :tags $ #{} :builtin :dynamic :internal
          :tests $ []
            %{} 'TestEntry (:name |recognizes-list-values)
              :code $ quote $ do
                assert= true $ &list? $ []
                assert= true $ &list? $ [] 1 2
                assert= false $ &list? $ &{} |key 1
                assert= false $ &list? 1
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |preserves-generic-observer-contract)
              :code $ quote $ let
                  check $ fn (x)
                    fn-type $ Fn T (-> Bool) (:generics T)
                    &list? x
                assert= true $ check $ [] 1 2
                assert= false $ check |abc
                assert= false $ check true
                assert= false $ check $ &{} :a 1
              :tags $ #{} :core :unit
        '&map:assoc $ %{} 'CodeEntry
          :doc "|internal function for map association\nSyntax: (&map:assoc map key value & key-values)\nParams: map (map), key (any), value (any), key-values (any, variadic)\nReturns: map\nReturns new map with key-value associations"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn (Map K V) K V (& Dynamic)
            -> $ Map K V
            :generics K V
            :open :intrinsic
          :tags $ #{} :builtin :internal
          :tests $ []
            %{} 'TestEntry (:name |associates-map-entry-directly)
              :code $ quote $ assert= (&{} :a 1 :b 2)
                &map:assoc (&{} :a 1) :b 2
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |associates-all-pairs-in-order)
              :code $ quote $ let
                  base $ do (println |base) (&{} :a 0)
                  updated $ &map:assoc base
                    do (println |key-one) :a
                    do (println |value-one) 1
                    do (println |key-two) :b
                    do (println |value-two) 2
                    do (println |key-three) :a
                    do (println |value-three) 3
                assert= (&{} :a 0) base
                assert= (&{} :a 3 :b 2) updated
              :tags $ #{} :core :unit
        '&map:common-keys $ %{} 'CodeEntry
          :doc "|internal function for map common keys\nSyntax: (&map:common-keys map1 map2)\nParams: map1 (map), map2 (map)\nReturns: set\nReturns keys common to both maps"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn (Map K V) (Map K W)
            -> $ Set K
            :generics K V W
          :tags $ #{} :builtin :internal
          :tests $ [] $ %{} 'TestEntry (:name |reports-shared-map-keys)
            :code $ quote $ assert= (#{} :a)
              &map:common-keys (&{} :a 1 :b 2) (&{} :a 2 :c 3)
            :tags $ #{} :core :unit
        '&map:contains? $ %{} 'CodeEntry
          :doc "|internal function for checking if map contains key\nSyntax: (&map:contains? map key)\nParams: map (map), key (any)\nReturns: boolean\nReturns true if map contains key"
          :code $ quote &runtime-implementation
          :examples $ [] $ quote
            assert= true $
              {} $ :key 1
              , .contains-key? :key
          :schema $ quote $ Fn (Map K V) K (-> Bool) (:generics K V)
          :tags $ #{} :builtin :internal
        '&map:count $ %{} 'CodeEntry
          :doc "|internal function for counting map entries\nSyntax: (&map:count map)\nParams: map (map)\nReturns: number\nReturns number of key-value pairs in map"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn (Map K V) (-> Number) (:generics K V)
          :tags $ #{} :builtin :internal
        '&map:destruct $ %{} 'CodeEntry
          :doc "|内部 Map 解构。返回 MapDestruct<K,V>：非空时为 MapDestruct :some key value rest-map，空时为 MapDestruct :none。选择顺序未指定，输入不变。"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn (Map K V)
            -> $ MapDestruct K V
            :generics K V
          :tags $ #{} :builtin :internal
          :tests $ []
            %{} 'TestEntry (:name |exposes-pairs-and-folds)
              :code $ quote $ let
                  m $ &{} :a 1 :b 2 :c 3 :d 4
                match (&map:destruct m)
                  (:some key value remaining-map)
                    do (assert-type key Tag) (assert-type value Number)
                      assert-type remaining-map $ Map Tag Number
                      assert= (Some value) (&map:get m key)
                      assert= (&map:dissoc m key) remaining-map
                      assert= 3 $ count remaining-map
                      assert= 4 $ count m
                  (:none) (raise |expected-non-empty-map)
                assert= 10 $ foldl m 0 $ fn (acc pair)
                  let[] (k v) pair $ &+ acc v
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |returns-none-for-empty-map)
              :code $ quote $ assert= (MapDestruct :none)
                &map:destruct $ &{}
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |preserves-falsey-and-wrapped-payloads)
              :code $ quote $ do
                assert=
                  MapDestruct :some nil false $ &{}
                  &map:destruct $ &{} nil false
                assert=
                  MapDestruct :some 0 | $ &{}
                  &map:destruct $ &{} 0 |
                assert=
                  MapDestruct :some :key (Some false) (&{})
                  &map:destruct $ &{} :key $ Some false
                assert=
                  MapDestruct :some :key None $ &{}
                  &map:destruct $ &{} :key None
              :tags $ #{} :core :unit
        '&map:diff-keys $ %{} 'CodeEntry
          :doc "|internal function for map diff keys\nSyntax: (&map:diff-keys map1 map2)\nParams: map1 (map), map2 (map)\nReturns: set\nReturns keys that differ between maps"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn (Map K V) (Map K W)
            -> $ Set K
            :generics K V W
          :tags $ #{} :builtin :internal
          :tests $ [] $ %{} 'TestEntry (:name |reports-left-only-map-keys)
            :code $ quote $ assert= (#{} :b)
              &map:diff-keys (&{} :a 1 :b 2) (&{} :a 2 :c 3)
            :tags $ #{} :core :unit
        '&map:diff-new $ %{} 'CodeEntry
          :doc "|internal function for map diff new\nSyntax: (&map:diff-new map1 map2)\nParams: map1 (map), map2 (map)\nReturns: map\nReturns entries of map1 whose keys are absent from map2"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn (Map K V) (Map K W)
            -> $ Map K W
            :generics K V W
          :tags $ #{} :builtin :internal
          :tests $ [] $ %{} 'TestEntry (:name |keeps-keys-only-in-left-map)
            :code $ quote $ assert= (&{} :c 3)
              &map:diff-new (&{} :a 1 :b 2 :c 3) (&{} :a 2 :b 3)
            :tags $ #{} :core :unit
        '&map:diff-triple $ %{} 'CodeEntry
          :doc "|Single-pass map diff returning [drop-keys new-diff common-triples].\nSyntax: (&map:diff-triple a b)\nParams: a (map), b (map)\nReturns: Tuple (Set K) (Map K W) (List (Tuple K V W)) since 0.35.0 (#2549); a list before\nThe three slots:\n  - drop-keys: set of keys in `a` but not in `b`\n  - new-diff: map of entries in `b` but not in `a`\n  - common-triples: list of [k va vb] for every key present in both maps\n\nMore efficient than calling &map:diff-keys, &map:diff-new, and &map:common-keys separately,\nas it only traverses both maps twice instead of 3+ times."
          :code $ quote &runtime-implementation
          :examples $ []
            quote $ let
                triple $ &map:diff-triple (&{} :a 1 :b 2) (&{} :a 2 :c 3)
                common $ &list:nth triple 2
              if (list? common)
                [] (&list:nth triple 0) (&list:nth triple 1) (count common)
                raise |expected-common-list
            quote $ let
                triple $ &map:diff-triple (&{} :x 10 :y 20) (&{} :x 10 :y 99 :z 30)
                drop-keys $ &list:nth triple 0
                new-diff $ &list:nth triple 1
                common-triples $ &list:nth triple 2
              [] drop-keys new-diff common-triples
          :schema $ quote $ Fn (Map K V) (Map K W)
            -> $ Tuple (Set K) (Map K W)
              List $ Tuple K V W
            :generics K V W
          :tags $ #{} :builtin :internal
          :tests $ []
            %{} 'TestEntry (:name |returns-diff-sets-and-common-triples)
              :code $ quote $ do
                let
                    triple $ &map:diff-triple (&{} :a 1 :b 2) (&{} :a 2 :c 3)
                    common $ &list:nth triple 2
                  assert= (#{} :b) (&list:nth triple 0)
                  assert= (&{} :c 3) (&list:nth triple 1)
                  assert= ([] :a 1 2) (&list:nth common 0)
                  if (list? common)
                    assert= 1 $ count common
                    raise |expected-common-list
                let
                    same $ &map:diff-triple (&{} :a 1 :b 2) (&{} :a 1 :b 2)
                    common $ &list:nth same 2
                  assert= (#{}) (&list:nth same 0)
                  assert= (&{}) (&list:nth same 1)
                  if (list? common)
                    assert= 2 $ count common
                    raise |expected-common-list
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |retains-typed-slots-with-list-representation)
              :code $ quote $ let
                  typed-diff $ fn (a b)
                    fn-type $ Fn (Map Tag Number) (Map Tag String)
                      -> $ Tuple (Set Tag) (Map Tag String)
                        List $ Tuple Tag Number String
                    &map:diff-triple a b
                  triple $ typed-diff
                    {} (:same 1) (:drop 2)
                    {} (:same |new) (:add |added)
                  common $ &list:nth triple 2
                  entry $ &list:nth common 0
                assert= (#{} :drop) (&list:nth triple 0)
                assert=
                  {} $ :add |added
                  &list:nth triple 1
                assert= 1 $ count common
                assert= :same $ &list:nth entry 0
                assert= 1 $ &list:nth entry 1
                assert= |new $ &list:nth entry 2
                assert= :list $ &type-of triple
                assert= :list $ &type-of entry
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |compares-common-values-by-tag-field)
              :code $ quote $ let
                  old $ {}
                    :profile $ {} $ :name |Ada
                    :items $ [] 1 2
                  new $ {}
                    :profile $ {} $ :name |Ada
                    :items $ [] 1 3
                  rows $ &list:nth (&map:diff-triple old new) 2
                match (destruct-list rows)
                  (:none) (assert |expected-two-common-keys false)
                  (:some first-row rest-rows)
                    do
                      assert=
                        &= :profile $ &list:nth first-row 0
                        &= (&list:nth first-row 1) (&list:nth first-row 2)
                      match (destruct-list rest-rows)
                        (:none) (assert |expected-second-common-key false)
                        (:some second-row tail)
                          do
                            assert=
                              &= :profile $ &list:nth second-row 0
                              &= (&list:nth second-row 1) (&list:nth second-row 2)
                            assert= 0 $ &list:count tail
              :tags $ #{} :core :unit
        '&map:dissoc $ %{} 'CodeEntry
          :doc "|internal function for map dissociation\nSyntax: (&map:dissoc map key & keys)\nParams: map (Map<K,V>), key (K), keys (K, variadic)\nReturns: Map<K,V>\nReturns new map without specified keys"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn (Map K V) K (& K)
            -> $ Map K V
            :generics K V
          :tags $ #{} :builtin :internal
          :tests $ [] $ %{} 'TestEntry (:name |removes-map-keys-directly)
            :code $ quote $ assert= (&{} :a 1)
              &map:dissoc (&{} :a 1 :b 2) :b
            :tags $ #{} :core :unit
        '&map:empty $ %{} 'CodeEntry
          :doc "|internal helper for producing an empty map value while preserving method signature shape"
          :code $ quote $ defn &map:empty (_xs) (&{})
          :schema $ quote $ Fn (Map K V)
            -> $ Map K V
            :generics K V
          :tags $ #{} :internal
        '&map:empty? $ %{} 'CodeEntry
          :doc "|internal function for checking if map is empty\nSyntax: (&map:empty? map)\nParams: map (map)\nReturns: boolean\nReturns true if map has no entries"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn (Map K V) (-> Bool) (:generics K V)
          :tags $ #{} :builtin :internal
          :tests $ [] $ %{} 'TestEntry (:name |checks-empty-map-directly)
            :code $ quote $ do
              assert= true $ &map:empty? $ &{}
              assert= false $ &map:empty? $ &{} :a 1
            :tags $ #{} :core :unit
        '&map:filter $ %{} 'CodeEntry
          :code $ quote $ defn &map:filter (xs f)
            &map:fold-kv xs (&map:empty xs)
              defn %&map:filter (acc key value)
                fn-type $ Fn (Map K V) K V $ -> (Map K V)
                if
                  f $ [] key value
                  &map:assoc acc key value
                  , acc
          :schema $ quote $ Fn (Map K V)
            Fn (Tuple K V) (-> Bool) (:features :pass)
            -> $ Map K V
            :generics K V
          :tags $ #{} :internal
          :tests $ []
            %{} 'TestEntry (:name |filters-map-pairs-directly)
              :code $ quote $ assert= (&{} :b 2)
                &map:filter (&{} :a 1 :b 2)
                  fn (pair)
                    >
                      let
                          numeric-value $ &list:nth pair 1
                        if (number? numeric-value) numeric-value $ raise "|Expected a Number"
                      , 1
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |visits-original-pairs-once-in-order)
              :code $ quote $ let
                  source $ &{} :a 1 :b 2 :c 3
                  seen $ ref $ assert-type ([])
                    List $ Tuple Tag Number
                let
                    filtered $ &map:filter source $ fn (pair)
                      swap! seen $ fn (items) (&list:append items pair)
                      , true
                  assert= (&map:to-list source) @seen
                  assert= source filtered
              :tags $ #{} :core :lexical-binder :unit
            %{} 'TestEntry (:name |empty-map-skips-predicate)
              :code $ quote $ assert= (&{})
                &map:filter (&{})
                  fn (pair) (raise "|Unexpected predicate on empty Map")
              :tags $ #{} :core :lexical-binder :unit
            %{} 'TestEntry (:name |passes-typed-entry-tuples)
              :code $ quote $ let
                  kept $ &map:filter (&{} :a 1 :b 2)
                    fn (pair)
                      let[] (key value) pair $ and (tag? key) (> value 1)
                assert-type kept $ Map Tag Number
                assert= (&{} :b 2) kept
              :tags $ #{} :core :lexical-binder :unit
        '&map:filter-kv $ %{} 'CodeEntry
          :code $ quote $ defn &map:filter-kv (xs f)
            &map:fold-kv xs (&map:empty xs)
              fn (acc key value)
                fn-type $ Fn (Map K V) K V $ -> (Map K V)
                if (f key value) (&map:assoc acc key value) acc
          :schema $ quote $ Fn (Map K V)
            Fn K V (-> Bool) (:features :pass)
            -> $ Map K V
            :generics K V
          :tags $ #{} :internal
          :tests $ []
            %{} 'TestEntry (:name |filters-map-keys-and-values)
              :code $ quote $ assert= (&{} :b 2)
                &map:filter-kv (&{} :a 1 :b 2)
                  fn (k v) (> v 1)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:expect-trap |filter-callback-failed) (:name |preserves-typed-fields-and-effects)
              :code $ quote $ let
                  input $ {}
                    |a $ FsPath :value |first
                    |b $ FsPath :value |second
                  calls $ ref 0
                  selected $ input .filter-kv $ fn (key path) (swap! calls inc)
                    and (= key |b)
                      = (:value path) |second
                assert-type selected $ Map String FsPath
                assert=
                  {} $ |b $ FsPath :value |second
                  , selected
                assert= 2 $ deref calls
                assert= ({})
                  &map:filter-kv ({})
                    fn (key value) (raise |empty-filter-must-not-run)
                input .filter-kv $ fn (key value) (raise |filter-callback-failed)
              :tags $ #{} :core :map-kv-proof :unit
        '&map:fold-kv $ %{} 'CodeEntry
          :doc "|内部 Map 键值 fold，直接传递 accumulator、key、value，保留类型关系；应用代码使用已有 map-list-kv、filter-map-kv 或 Map .filter-kv。"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn (Map K V) A
            Fn A K V (-> A) (:features :pass)
            -> A
            :generics K V A
          :tags $ #{} :builtin :internal
        '&map:get $ %{} 'CodeEntry
          :doc "|internal function for getting map value\nSyntax: (&map:get map key)\nParams: map (map), key (any)\nReturns: Option<V>\nReturns `Option :some value` for a present key (including a nil value) and `Option :none` for a missing key"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn (Map K V) K
            -> $ Option V
            :generics K V
          :tags $ #{} :builtin :internal
          :tests $ []
            %{} 'TestEntry (:name |returns-some-for-present-key)
              :code $ quote $ assert= (Some 1)
                &map:get (&{} :a 1) :a
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |returns-none-for-missing-key)
              :code $ quote $ assert= None
                &map:get (&{} :a 1) :z
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |keeps-nil-value-distinct-from-missing-key)
              :code $ quote $ do
                assert= (Some nil)
                  &map:get (&{} :a nil) :a
                assert= (Some false)
                  &map:get (&{} :a false) :a
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |empty-map-accepts-unconstrained-key)
              :code $ quote $ assert= None
                &map:get ({}) |missing
              :tags $ #{} :core :unit
        '&map:includes? $ %{} 'CodeEntry
          :doc "|Internal function for checking whether a map includes a value. Syntax: (&map:includes? map value). Returns true when any map value equals the supplied value."
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn (Map K V) V (-> Bool) (:generics K V)
          :tags $ #{} :alias :builtin :internal
        '&map:keys $ %{} 'CodeEntry
          :doc "|Internal typed Map<K,V> key projection. Returns Set<K>; user code should call `.keys`."
          :code $ quote $ &runtime-implementation
          :schema $ quote $ Fn (Map K V)
            -> $ Set K
            :generics K V
          :tags $ #{} :builtin :internal
        '&map:map $ %{} 'CodeEntry
          :code $ quote $ defn &map:map (xs f)
            &map:fold-kv xs
              assert-type ({}) (Map K2 V2)
              fn (acc key value)
                fn-type $ Fn (Map K2 V2) K V $ -> (Map K2 V2)
                &let
                  result $ f $ [] key value
                  assert "|expected pair returned when mapping hashmap" $ and (list? result)
                    &= 2 $ &list:count result
                  &map:assoc acc (&list:nth result 0) (&list:nth result 1)
          :schema $ quote $ Fn (Map K V)
            Fn (Tuple K V)
              -> $ Tuple K2 V2
              :features :pass
            -> $ Map K2 V2
            :generics K V K2 V2
          :tags $ #{} :internal
          :tests $ []
            %{} 'TestEntry (:name |maps-map-pairs-directly)
              :code $ quote $ assert= (&{} :a 11 :b 12)
                &map:map (&{} :a 1 :b 2)
                  fn (pair)
                    [] (&list:nth pair 0)
                      + 10 $ let
                          numeric-value $ &list:nth pair 1
                        if (number? numeric-value) numeric-value $ raise "|Expected a Number"
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |maps-pair-callback-with-key-and-value)
              :code $ quote $ assert= (&{} :b 1 :c 2)
                &map:map (&{} :a 1 :b 2)
                  fn (pair)
                    []
                      if
                        &= :a $ &list:nth pair 0
                        , :b :c
                      &list:nth pair 1
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |infers-result-keys-and-values-from-the-pair)
              :code $ quote $ let
                  renamed $ &map:map (&{} :a 1 :b 2)
                    fn (pair)
                      let[] (key value) pair $ [] value key
                assert-type renamed $ Map Number Tag
                assert= (&{} 1 :a 2 :b) renamed
              :tags $ #{} :core :lexical-binder :unit
        '&map:map-list $ %{} 'CodeEntry
          :code $ quote $ defn &map:map-list (xs f)
            map-list-kv xs $ fn (key value)
              fn-type $ Fn K V $ -> U
              f $ [] key value
          :schema $ quote $ Fn (Map K V)
            Fn (Tuple K V) (-> U) (:features :pass)
            -> $ List U
            :generics K V U
          :tags $ #{} :internal
          :tests $ [] $ %{} 'TestEntry (:name |maps-map-pairs-to-list)
            :code $ quote $ assert=
              #{} ([] :a 11) ([] :b 12)
              &list:to-set $ &map:map-list (&{} :a 1 :b 2)
                fn (pair)
                  [] (&list:nth pair 0)
                    + 10 $ let
                        numeric-value $ &list:nth pair 1
                      if (number? numeric-value) numeric-value $ raise "|Expected a Number"
            :tags $ #{} :core :unit
        '&map:to-list $ %{} 'CodeEntry
          :doc "|internal function for converting map to list\nSyntax: (&map:to-list map)\nParams: map (map)\nReturns: list\nConverts map to list of [key value] pairs"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn (Map K V)
            -> $ List $ Tuple K V
            :generics K V
          :tags $ #{} :builtin :internal
          :tests $ []
            %{} 'TestEntry (:name |returns-map-pairs-directly)
              :code $ quote $ assert=
                [] $ [] :a 1
                &map:to-list $ &{} :a 1
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |keeps-key-and-value-types)
              :code $ quote $ let
                  entries $ &map:to-list $ &{} :a 1
                assert-type entries $ List $ Tuple Tag Number
                let[] (k v) (&list:nth entries 0)
                  assert= 2 $ &+ v 1
                  assert= |a $ to-string k
              :tags $ #{} :core :unit
        '&map:vals $ %{} 'CodeEntry
          :code $ quote $ &runtime-implementation
          :schema $ quote $ Fn (Map K V)
            -> $ List V
            :generics K V
          :tags $ #{} :builtin :internal
          :tests $ [] $ %{} 'TestEntry (:name |returns-map-values-directly)
            :code $ quote $ assert= ([] 1)
              &map:vals $ &{} :a 1
            :tags $ #{} :core :unit
        '&max $ %{} 'CodeEntry
          :code $ quote $ defn &max (a b)
            assert "|expects numbers for &max" $ and (number? a) (number? b)
            if (&> a b) a b
          :schema $ quote $ Fn Number Number (-> Number)
          :tags $ #{} :internal
        '&merge $ %{} 'CodeEntry
          :doc "|internal function for merging maps\nSyntax: (&merge map1 map2 & maps)\nParams: map1 (map), map2 (map), maps (map, variadic)\nReturns: map\nMerges multiple maps, later values override earlier ones"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn (Map K V) (Map K V)
            & $ Map K V
            -> $ Map K V
            :generics K V
          :tags $ #{} :builtin :internal
          :tests $ [] $ %{} 'TestEntry (:name |rejects-nil-operand)
            :code $ quote $ let
                as-dynamic $ fn ()
                  fn-type $ Fn $ -> Dynamic
                  , nil
              assert= :failed $ try
                do
                  &merge (as-dynamic) (&{} :a 1)
                  , :ok
                fn (_err) :failed
              assert= :failed $ try
                do
                  &merge (&{} :a 1) (as-dynamic)
                  , :ok
                fn (_err) :failed
            :tags $ #{} :core :unit
        '&min $ %{} 'CodeEntry
          :code $ quote $ defn &min (a b)
            assert "|expects numbers for &min" $ and (number? a) (number? b)
            if (&< a b) a b
          :schema $ quote $ Fn Number Number (-> Number)
          :tags $ #{} :internal
        '&number:display-by $ %{} 'CodeEntry
          :doc "|internal function for number display by base\nSyntax: (&number:display-by n base)\nParams: n (non-negative safe integer), base (2, 8 or 16)\nReturns: string\nDisplays n exactly with a 0b, 0o or 0x prefix; other inputs raise an error"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn Number Number (-> String)
          :tags $ #{} :builtin :internal
          :tests $ []
            %{} 'TestEntry (:name |renders-number-bases)
              :code $ quote $ do
                assert= |0b10001 $ &number:display-by 17 2
                assert= |0o21 $ &number:display-by 17 8
                assert= |0x11 $ &number:display-by 17 16
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |formats-non-negative-safe-integers)
              :code $ quote $ do
                assert= |0b0 $ &number:display-by 0 2
                assert= |0x100000000 $ &number:display-by 4294967296 16
                assert= |0o40000000000 $ &number:display-by 4294967296 8
                assert= |0x1fffffffffffff $ &number:display-by 9007199254740991 16
              :tags $ #{} :core :unit
            %{} 'TestEntry (:expect-trap true) (:name |rejects-out-of-domain-values)
              :code $ quote $ &number:display-by -255 2
              :tags $ #{} :core :unit
            %{} 'TestEntry (:expect-trap true) (:name |rejects-fractional-value)
              :code $ quote $ &number:display-by 1.5 16
              :tags $ #{} :core :unit
            %{} 'TestEntry (:expect-trap true) (:name |rejects-unsafe-integer)
              :code $ quote $ &number:display-by 9007199254740992 16
              :tags $ #{} :core :unit
            %{} 'TestEntry (:expect-trap true) (:name |rejects-unsupported-radix)
              :code $ quote $ &number:display-by 17 10
              :tags $ #{} :core :unit
        '&number:empty $ %{} 'CodeEntry (:doc "|internal helper for number :empty method entry")
          :code $ quote $ defn &number:empty (_x) 0
          :schema $ quote $ Fn Number (-> Number)
          :tags $ #{} :internal
          :tests $ [] $ %{} 'TestEntry (:name |returns-zero)
            :code $ quote $ assert= 0 (&number:empty 1.1)
            :tags $ #{} :core :unit
        '&number:fits? $ %{} 'CodeEntry (:doc "|内部数值 refinement 边界检查；仅供公开受检转换函数使用。")
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn Number Tag (-> Bool)
          :tags $ #{} :builtin :internal :numeric
        '&number:format $ %{} 'CodeEntry
          :doc "|internal function for number formatting\nSyntax: (&number:format n decimals)\nParams: n (number), decimals (number)\nReturns: string\nFormats number with the requested decimal places"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn Number Number (-> String)
          :tags $ #{} :builtin :internal
          :tests $ []
            %{} 'TestEntry (:name |formats-decimal-places)
              :code $ quote $ assert= |1.235 (&number:format 1.23456789 3)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:expect-trap true) (:name |rejects-digits-past-100)
              :code $ quote $ do
                assert= |1.0 $ &number:format 1 1
                &number:format 1 101
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |rounds-ties-away-from-zero)
              :code $ quote $ do
                assert= |3 $ &number:format 2.5 0
                assert= |-3 $ &number:format -2.5 0
                assert= |1 $ &number:format 0.5 0
                assert= |-1 $ &number:format -0.5 0
                assert= |0.13 $ &number:format 0.125 2
                assert= |-0.13 $ &number:format -0.125 2
                assert= |1.00 $ &number:format 1.005 2
                assert= |2.67 $ &number:format 2.675 2
              :tags $ #{} :core :unit
        '&number:fract $ %{} 'CodeEntry
          :doc "|internal function for number fractional part\nSyntax: (&number:fract n)\nParams: n (number)\nReturns: number\nReturns fractional part of number (n - floor(n))"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn Number (-> Number)
          :tags $ #{} :builtin :internal
          :tests $ [] $ %{} 'TestEntry (:name |returns-fractional-part)
            :code $ quote $ assert= 0.8 (&number:fract 1.8)
            :tags $ #{} :core :unit
        '&number:rem $ %{} 'CodeEntry
          :doc "|internal function for number remainder\nSyntax: (&number:rem a b)\nParams: a (safe integer), b (non-zero safe integer)\nReturns: number\nReturns the truncated remainder of a divided by b, taking the sign of a. Fractions, values beyond +/-9007199254740991 and a zero divisor raise an error on every backend."
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn Number Number (-> Number)
          :tags $ #{} :builtin :internal
          :tests $ []
            %{} 'TestEntry (:name |calculates-truncated-remainder)
              :code $ quote $ do
                assert= 1 $ &number:rem 33 4
                assert= 2 $ &number:rem 11 3
                assert= -1 $ &number:rem -7 3
                assert= 1 $ &number:rem 7 -3
                assert= -1 $ .rem -7 -3
                assert= 0 $ &number:rem -2147483648 -1
                assert= 4 $ &number:rem 4294967296 7
                assert= 1 $ &number:rem 9007199254740991 10
                assert= -1 $ &number:rem -9007199254740991 10
                assert= (&/ 1 0)
                  &/ 1 $ &number:rem -4 2
                assert= 0 $ &number:rem 0 5
                assert= (&/ 1 0)
                  &/ 1 $ &number:rem -0 5
              :tags $ #{} :core :unit
            %{} 'TestEntry (:expect-trap "|&number:rem divisor must not be zero") (:name |rejects-zero-and-non-safe-integers)
              :code $ quote $ &number:rem 1 0
              :tags $ #{} :core :unit
            %{} 'TestEntry (:expect-trap "|&number:rem requires safe integers") (:name |rejects-fractional-operand)
              :code $ quote $ &number:rem 5.5 2
              :tags $ #{} :core :unit
            %{} 'TestEntry (:expect-trap "|&number:rem requires safe integers") (:name |rejects-non-finite-operand)
              :code $ quote $ &number:rem (&/ 1 0) 2
              :tags $ #{} :core :unit
        '&parse-float $ %{} 'CodeEntry
          :doc "|internal function for parsing float\nSyntax: (parse-float s)\nParams: s (string)\nReturns: Option<Number>\nParses string as floating point number: `Option :some number`, or `Option :none` if invalid"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn String
            -> $ Option Number
          :tags $ #{} :builtin :internal
          :tests $ []
            %{} 'TestEntry (:name |returns-some-number-for-numeric-text)
              :code $ quote $ do
                assert= (Some 1.5) (&parse-float |1.5)
                assert= (Some 0) (&parse-float |0)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |returns-none-for-invalid-text)
              :code $ quote $ do
                assert= None $ &parse-float |x
                assert= None $ &parse-float |
              :tags $ #{} :core :unit
        '&read-dir $ %{} 'CodeEntry
          :doc "|返回排序后的目录条目路径。第二个 Bool 参数控制是否递归，省略时只读取直接子条目。支持 native 和配置了目录注入的 Node 宿主。"
          :code $ quote $ def &read-dir &runtime-implementation
          :schema $ quote $ Fn String Bool
            -> $ List String
          :tags $ #{} :builtin :file :internal :io :wasi
          :tests $ [] $ %{} 'TestEntry (:name |lists-sorted-paths-with-optional-recursion)
            :code $ quote $ do
              assert= ([] |tests/fixtures/read-dir/child.txt) (&read-dir |tests/fixtures/read-dir)
              assert= false $ &list:includes? (&read-dir |tests/fixtures false) |tests/fixtures/read-dir/child.txt
              assert= true $ &list:includes? (&read-dir |tests/fixtures true) |tests/fixtures/read-dir/child.txt
            :tags $ #{} :core :unit
        '&read-file $ %{} 'CodeEntry
          :doc "|读取 UTF-8 文本，宿主读取失败时抛出错误。Native 读取文件系统，Node 使用文件宿主注入，浏览器读取 localStorage。"
          :code $ quote $ def &read-file &runtime-implementation
          :schema $ quote $ Fn String (-> String)
          :tags $ #{} :builtin :file :internal :io :wasi
        '&read-stdin-line $ %{} 'CodeEntry
          :doc "|从 stdin 同步读取单行并剥离尾部 \\n / \\r\\n 的内部实现；EOF 返回 Option :none。"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn
            -> $ Option String
            :features :io
          :tags $ #{} :builtin :internal :io :wasi
        '&read-stdin-text $ %{} 'CodeEntry (:doc "|内部有界 stdin 文本边界，显式接收 Result 与错误消息。")
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn EnumDef String
            -> $ Result String String
          :tags $ #{} :builtin :internal :io :wasi
        '&reset-gensym-index! $ %{} 'CodeEntry
          :doc "|internal function for resetting gensym index\nSyntax: (&reset-gensym-index!)\nParams: none\nReturns: nil\nResets the global gensym counter to 0 for deterministic symbol generation"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn (-> Unit)
          :tags $ #{} :builtin :effect :internal :macro :non-static-core
        '&section-by-loop $ %{} 'CodeEntry
          :code $ quote $ defn &section-by-loop (xs acc n)
            if
              &<= (&list:count xs) n
              if (&list:empty? xs) acc $ append acc xs
              recur (drop xs n)
                append acc $ take xs n
                , n
          :schema $ quote $ Fn (List T)
            List $ List T
            , Number
              -> $ List $ List T
              :generics T
          :tags $ #{} :internal
        '&secure-random-bytes $ %{} 'CodeEntry
          :doc "|内部安全随机字节入口；显式接收 Result 类型原型，仅供 public wrapper 与 backend lowering 使用。"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn EnumDef Number String
            -> $ Result Buffer String
          :tags $ #{} :builtin :crypto :internal :wasi
        '&set:count $ %{} 'CodeEntry
          :doc "|internal function for counting set elements\nSyntax: (&set:count set)\nParams: set (set)\nReturns: number\nReturns number of elements in set"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn (Set T) (-> Number) (:generics T)
          :tags $ #{} :builtin :internal
          :tests $ [] $ %{} 'TestEntry (:name |counts-set-members)
            :code $ quote $ assert= 3
              &set:count $ #{} 1 2 3
            :tags $ #{} :core :unit
        '&set:destruct $ %{} 'CodeEntry
          :doc "|内部 Set 解构。返回 SetDestruct<T>：非空时为 SetDestruct :some item rest-set，空时为 SetDestruct :none。选择顺序未指定，输入不变。"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn (Set T)
            -> $ SetDestruct T
            :generics T
          :tags $ #{} :builtin :internal
          :tests $ []
            %{} 'TestEntry (:name |returns-member-and-rest)
              :code $ quote $ match
                &set:destruct $ #{} 7
                (:some item remaining-set)
                  do (assert-type item Number)
                    assert-type remaining-set $ Set Number
                    assert= 7 item
                    assert= (#{}) remaining-set
                (:none) (raise |expected-non-empty-set)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |returns-none-for-empty-set)
              :code $ quote $ assert= (SetDestruct :none)
                &set:destruct $ #{}
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |preserves-falsey-and-wrapped-members)
              :code $ quote $ do
                assert=
                  SetDestruct :some nil $ #{}
                  &set:destruct $ #{} nil
                assert=
                  SetDestruct :some false $ #{}
                  &set:destruct $ #{} false
                assert=
                  SetDestruct :some 0 $ #{}
                  &set:destruct $ #{} 0
                assert=
                  SetDestruct :some | $ #{}
                  &set:destruct $ #{} |
                assert=
                  SetDestruct :some (Some false) (#{})
                  &set:destruct $ #{} $ Some false
                assert=
                  SetDestruct :some None $ #{}
                  &set:destruct $ #{} None
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |preserves-input-and-remainder)
              :code $ quote $ let
                  items $ #{} 1 2 3
                match (&set:destruct items)
                  (:some item remaining-set)
                    do
                      assert= true $ &set:includes? items item
                      assert= false $ &set:includes? remaining-set item
                      assert= (&exclude items item) remaining-set
                      assert= 2 $ count remaining-set
                      assert= 3 $ count items
                  (:none) (raise |expected-non-empty-set)
              :tags $ #{} :core :unit
        '&set:empty $ %{} 'CodeEntry (:doc "|internal helper for set :empty method entry")
          :code $ quote $ defn &set:empty (_xs) (#{})
          :schema $ quote $ Fn (Set T)
            -> $ Set T
            :generics T
          :tags $ #{} :internal
          :tests $ [] $ %{} 'TestEntry (:name |returns-empty-set)
            :code $ quote $ assert= (#{})
              &set:empty $ #{} 1 2 3
            :tags $ #{} :core :unit
        '&set:empty? $ %{} 'CodeEntry
          :doc "|internal function for checking if set is empty\nSyntax: (&set:empty? set)\nParams: set (set)\nReturns: boolean\nReturns true if set has no elements"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn (Set T) (-> Bool) (:generics T)
          :tags $ #{} :builtin :internal
          :tests $ [] $ %{} 'TestEntry (:name |checks-empty-sets)
            :code $ quote $ do
              assert= true $ &set:empty? $ #{}
              assert= false $ &set:empty? $ #{} 1
            :tags $ #{} :core :unit
        '&set:filter $ %{} 'CodeEntry
          :code $ quote $ defn &set:filter (xs f)
            reduce (&set:to-list xs) (#{})
              defn %&set:filter (acc x)
                fn-type $ Fn (Set T) T $ -> (Set T)
                if (f x) (&include acc x) acc
          :schema $ quote $ Fn (Set T)
            Fn T (-> Bool) (:features :pass)
            -> $ Set T
            :generics T
          :tags $ #{} :internal
        '&set:includes? $ %{} 'CodeEntry
          :doc "|internal function for checking if set includes element\nSyntax: (&set:includes? set element)\nParams: set (set), element (any)\nReturns: boolean\nReturns true if set includes element"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn (Set T) T (-> Bool) (:generics T)
          :tags $ #{} :builtin :internal
          :tests $ [] $ %{} 'TestEntry (:name |checks-set-membership)
            :code $ quote $ do
              assert= true $ &set:includes? (#{} 1 2 3) 1
              assert= false $ &set:includes? (#{} 1 2 3) 4
            :tags $ #{} :core :unit
        '&set:intersection $ %{} 'CodeEntry
          :doc "|internal function for set intersection\nSyntax: (&set:intersection set1 set2)\nParams: set1 (set), set2 (set)\nReturns: set\nReturns elements common to both sets"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn (Set T) (Set U)
            -> $ Set T
            :generics T U
          :tags $ #{} :builtin :internal
          :tests $ [] $ %{} 'TestEntry (:name |intersects-sets)
            :code $ quote $ assert= (#{} 2)
              &set:intersection (#{} 1 2) (#{} 2 3)
            :tags $ #{} :core :unit
        '&set:map $ %{} 'CodeEntry
          :code $ quote $ defn &set:map (xs f)
            reduce (&set:to-list xs) (#{})
              defn %&set:map (acc x)
                fn-type $ Fn (Set U) T $ -> (Set U)
                &include acc $ f x
          :schema $ quote $ Fn (Set T)
            Fn T (-> U) (:features :pass)
            -> $ Set U
            :generics T U
          :tags $ #{} :internal
        '&set:max $ %{} 'CodeEntry
          :code $ quote $ defn &set:max (xs)
            &list:max $ &set:to-list xs
          :schema $ quote $ Fn (Set Number)
            -> $ Option Number
          :tags $ #{} :internal
          :tests $ [] $ %{} 'TestEntry (:name |finds-largest-set-member)
            :code $ quote $ do
              assert= (Some 4)
                &set:max $ #{} 1 2 3 4
              assert= None $ &set:max $ #{}
            :tags $ #{} :core :unit
        '&set:min $ %{} 'CodeEntry
          :code $ quote $ defn &set:min (xs)
            &list:min $ &set:to-list xs
          :schema $ quote $ Fn (Set Number)
            -> $ Option Number
          :tags $ #{} :internal
          :tests $ [] $ %{} 'TestEntry (:name |finds-smallest-set-member)
            :code $ quote $ do
              assert= (Some 1)
                &set:min $ #{} 1 2 3 4
              assert= None $ &set:min $ #{}
            :tags $ #{} :core :unit
        '&set:to-list $ %{} 'CodeEntry
          :doc "|internal function for converting set to list\nSyntax: (&set:to-list set)\nParams: set (set)\nReturns: list\nConverts set to list of elements"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn (Set T)
            -> $ List T
            :generics T
          :tags $ #{} :builtin :internal
          :tests $ [] $ %{} 'TestEntry (:name |converts-set-to-list)
            :code $ quote $ assert= 3
              count $ &set:to-list $ #{} 1 2 3
            :tags $ #{} :core :unit
        '&short-fn-has-placeholder? $ %{} 'CodeEntry
          :doc "|Internal helper for `\\` to scan a form for `%` or `%2` without crossing into nested `\\` or `quote` forms."
          :code $ quote $ defn &short-fn-has-placeholder? (node target)
            if (list? node)
              &list-match-internal node false (head _tail)
                if
                  or (&= head '\) (&= head 'calcit.core/\) (&= head 'quote) (&= head 'calcit.core/quote)
                  , false $ loop
                      body node
                    &list-match-internal body false (b0 bs)
                      if (&short-fn-has-placeholder? b0 target) true $ recur bs
              &= node target
          :schema $ quote $ Fn T Symbol (-> Bool) (:generics T)
          :tags $ #{} :internal
        '&stdin-tty? $ %{} 'CodeEntry (:doc "|检查 stdin 是否为交互式终端 (TTY) 的内部实现。")
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn (-> Bool) (:features :io)
          :tags $ #{} :builtin :internal :io :wasi
        '&stdout-tty? $ %{} 'CodeEntry (:doc "|检查 stdout 是否为交互式终端 (TTY) 的内部实现。")
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn (-> Bool) (:features :io)
          :tags $ #{} :builtin :internal :io :wasi
        '&str $ %{} 'CodeEntry (:doc "|将首个实参格式化为字符串。额外实参仍按顺序求值，但不参与格式化。")
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn T (& Dynamic) (-> String) (:generics T) (:open :reflect)
          :tags $ #{} :builtin :internal
          :tests $ []
            %{} 'TestEntry (:name |converts-values-to-strings)
              :code $ quote $ do
                assert= :string $ &type-of $ &str 1
                assert= |1 $ &str 1
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |evaluates-trailing-arguments)
              :code $ quote $ do
                assert= |7 $ &str
                  do (println |str-first) 7
                  do (println |str-trailing-one) 8
                  do (println |str-trailing-two) 9
                assert= |7 $ .debug 7
              :tags $ #{} :core :str-arity :unit
            %{} 'TestEntry
              :name |accepts-generic-first-and-heterogeneous-trailing-args
              :code $ quote $ let
                  render $ fn (x)
                    fn-type $ Fn T (-> String) (:generics T)
                    &str x
                assert-type (render 42) String
                assert= |42 $ render 42
                assert= |hi $ render |hi
                assert= |true $ render true
                assert= |42 $ &str 42 |ignored true :extra
              :tags $ #{} :core :unit
        '&str-spaced $ %{} 'CodeEntry
          :doc "|内部 String 拼接函数；仅供 str-spaced 在过滤 nil、完成文本转换后调用。head? 表示首项是否免于前置空格。"
          :code $ quote $ defn &str-spaced (head? x0 & xs)
            let
                prefix $ if head? x0 $ &str:concat "| " x0
              if (&list:empty? xs) prefix $ &str:concat prefix $ &str-spaced false (&list:nth xs 0) & (&list:rest xs)
          :schema $ quote $ Fn Bool String (& String) (-> String)
          :tags $ #{} :internal
          :tests $ [] $ %{} 'TestEntry (:name |nonempty-rest-contract)
            :code $ quote $ do
              assert= |A $ &str-spaced true |A
              assert= "| A" $ &str-spaced false |A
              assert= "|A B" $ &str-spaced true |A |B
              assert= "| A B" $ &str-spaced false |A |B
              assert= "| B" $ &str-spaced true | |B
            :tags $ #{} :tail-return-proof :unit
        '&str:compare $ %{} 'CodeEntry
          :doc "|internal function for string comparison\nSyntax: (&str:compare a b)\nParams: a (string), b (string)\nReturns: number\nCompares strings lexicographically, returns -1, 0, or 1"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn String String (-> Number)
          :tags $ #{} :builtin :internal
          :tests $ [] $ %{} 'TestEntry (:name |orders-and-compares-equal-strings)
            :code $ quote $ do
              assert= -1 $ &str:compare |a |b
              assert= 1 $ &str:compare |b |a
              assert= 0 $ &str:compare |a |a
            :tags $ #{} :core :unit
        '&str:concat $ %{} 'CodeEntry
          :doc "|internal function for string concatenation\nSyntax: (&str:concat a b)\nParams: a (any value), b (any value)\nReturns: string\nConcatenates two strings together"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn A B (-> String) (:generics A B)
          :tags $ #{} :builtin :internal
          :tests $ []
            %{} 'TestEntry (:name |concatenates-string-and-number-values)
              :code $ quote $ do
                assert= |ab $ &str:concat |a |b
                assert= |12 $ &str:concat 1 2
              :tags $ #{} :core :unit
            %{} 'TestEntry (:expect-trap true) (:name |rejects-nil-operand)
              :code $ quote $ &str:concat |a nil
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |formats-scalar-tag-and-unit-consistently)
              :code $ quote $ do
                assert= |:footrue $ &str:concat :foo true
                assert= |false:bar $ &str:concat false :bar
                assert= |:a&unit $ &str:concat :a &unit
                assert= |12.5 $ &str:concat 1 2.5
                assert= |:tag $ str :tag
                assert= |true:ok $ str true :ok
                assert= |true,false $ join-string ([] true false) |,
                assert= |:a,:b $ join-string ([] :a :b) |,
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |accepts-independent-generic-operands)
              :code $ quote $ let
                  join2 $ fn (a b)
                    fn-type $ Fn A B (-> String) (:generics A B)
                    &str:concat a b
                assert-type (join2 :k 42) String
                assert= |:k42 $ join2 :k 42
                assert= |true! $ join2 true |!
                assert= |x&unit $ join2 |x &unit
              :tags $ #{} :core :unit
        '&str:contains? $ %{} 'CodeEntry
          :doc "|String 索引谓词的内部实现，检查 Unicode 标量索引是否有效；应用代码首选 text .contains-index? index。检查子串请用 text .includes? fragment。"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn String Number (-> Bool)
          :tags $ #{} :builtin :internal
          :tests $ [] $ %{} 'TestEntry (:name |checks-character-index)
            :code $ quote $ do
              assert= true $ &str:contains? |abcd 0
              assert= false $ &str:contains? |abcd 4
            :tags $ #{} :core :unit
        '&str:count $ %{} 'CodeEntry
          :doc "|internal function for string character count\nSyntax: (&str:count s)\nParams: s (string)\nReturns: number\nReturns number of characters in string"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn String (-> Number)
          :tags $ #{} :builtin :internal
          :tests $ [] $ %{} 'TestEntry (:name |counts-characters)
            :code $ quote $ do
              assert= 3 $ &str:count |abc
              assert= 2 $ &str:count "|中文"
              assert= 1 $ &str:count "|😀"
            :tags $ #{} :core :unit
        '&str:empty $ %{} 'CodeEntry (:doc "|internal helper for string :empty method entry")
          :code $ quote $ defn &str:empty (_) |
          :schema $ quote $ Fn String (-> String)
          :tags $ #{} :internal
          :tests $ [] $ %{} 'TestEntry (:name |returns-empty-string)
            :code $ quote $ assert= | (&str:empty |a)
            :tags $ #{} :core :unit
        '&str:empty? $ %{} 'CodeEntry
          :doc "|internal function for checking if string is empty\nSyntax: (&str:empty? s)\nParams: s (string)\nReturns: boolean\nReturns true if string has zero length"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn String (-> Bool)
          :tags $ #{} :builtin :internal
          :tests $ [] $ %{} 'TestEntry (:name |checks-empty-strings)
            :code $ quote $ do
              assert= true $ &str:empty? |
              assert= false $ &str:empty? |a
            :tags $ #{} :core :unit
        '&str:escape $ %{} 'CodeEntry
          :doc "|internal function for string escaping\nSyntax: (&str:escape s)\nParams: s (string)\nReturns: string\nEscapes special characters in string for safe output"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn String (-> String)
          :tags $ #{} :builtin :internal
          :tests $ [] $ %{} 'TestEntry (:name |escapes-quoted-strings)
            :code $ quote $ assert= "|\"a \\\"\"" (&str:escape "|a \"")
            :tags $ #{} :core :unit
        '&str:find-index $ %{} 'CodeEntry
          :doc "|内部字符串搜索 primitive：返回首次匹配的 Unicode 标量索引，未找到返回 -1，空 pattern 返回 0。公开调用优先使用返回 Option<Number> 的 str-find-index 或 .find-index。"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn String String (-> Number)
          :tags $ #{} :builtin :internal
          :tests $ [] $ %{} 'TestEntry (:name |finds-substring-index)
            :code $ quote $ do
              assert= 1 $ &str:find-index |abc |b
              assert= -1 $ &str:find-index |abc |z
            :tags $ #{} :core :unit
        '&str:first $ %{} 'CodeEntry
          :doc "|internal function for getting first character\nSyntax: (&str:first s)\nParams: s (string)\nReturns: Option<String>\nReturns `Option :some first-character`, or `Option :none` for an empty string"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn String
            -> $ Option String
          :tags $ #{} :builtin :internal
          :tests $ []
            %{} 'TestEntry (:name |returns-some-first-character)
              :code $ quote $ assert= (Some |a) (&str:first |abc)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |returns-none-for-empty-string)
              :code $ quote $ assert= None (&str:first |)
              :tags $ #{} :core :unit
        '&str:includes? $ %{} 'CodeEntry
          :doc "|String .includes? 的内部实现，检查是否包含子串；应用代码优先使用 text .includes? fragment。不要与 String .contains? 的字符索引检查混淆。"
          :code $ quote &runtime-implementation
          :examples $ [] $ quote
            assert= true $ |abc .includes? |b
          :schema $ quote $ Fn String String (-> Bool)
          :tags $ #{} :alias :builtin :internal
          :tests $ [] $ %{} 'TestEntry (:name |checks-substring-membership)
            :code $ quote $ do
              assert= true $ &str:includes? |abcd |bc
              assert= false $ &str:includes? |abcd |z
            :tags $ #{} :core :unit
        '&str:nth $ %{} 'CodeEntry
          :doc "|internal function for getting nth character\nSyntax: (&str:nth s index)\nParams: s (string), index (number)\nReturns: Option<String>\nReturns `Option :some character` at the index, or `Option :none` if the index is out of bounds"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn String Number
            -> $ Option String
          :tags $ #{} :builtin :internal
          :tests $ []
            %{} 'TestEntry (:name |returns-unicode-character-by-index)
              :code $ quote $ do
                assert= (Some "|中") (&str:nth "|中文" 0)
                assert= (Some "|文") (&str:nth "|中文" 1)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |returns-none-when-out-of-bounds)
              :code $ quote $ do
                assert= None $ &str:nth |abc 3
                assert= None $ &str:nth | 0
              :tags $ #{} :core :unit
        '&str:pad-left $ %{} 'CodeEntry
          :doc "|internal function for left padding string\nSyntax: (&str:pad-left s length pad-char)\nParams: s (string), length (number), pad-char (string)\nReturns: string\nPads string on left to the given length in Unicode scalars (like count) by repeating the pad string; NaN, negative lengths and an empty pad string return s unchanged"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn String Number String (-> String)
          :tags $ #{} :builtin :internal
          :tests $ []
            %{} 'TestEntry (:name |pads-from-left)
              :code $ quote $ do
                assert= |00000a $ &str:pad-left |a 6 |0
                assert= |12312a $ &str:pad-left |a 6 |123
              :tags $ #{} :core :unit
            %{} 'TestEntry (:expect-trap true) (:name |bounds-the-target-length)
              :code $ quote $ do
                assert= |a $ &str:pad-left |a (&/ 0 0) |-
                assert= |a $ &str:pad-left |a -3 |-
                &str:pad-left |a (&/ 1 0) |-
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |counts-unicode-scalars)
              :code $ quote $ do
                assert= "|abc中文" $ &str:pad-left "|中文" 5 |abc
                assert= "|😀😀a" $ &str:pad-left |a 3 "|😀"
                assert= "|中😀中a" $ &str:pad-left |a 4 "|中😀"
                assert= "|😀" $ &str:pad-left "|😀" 1 |-
                assert= 4 $ count $ &str:pad-left "|😀" 4.9 "|é"
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |pads-nothing-for-empty-pattern-or-length)
              :code $ quote $ do
                assert= "|中文" $ &str:pad-left "|中文" 8 |
                assert= |a $ &str:pad-left |a (&/ 0 0) |-
                assert= |a $ &str:pad-left |a -3 |-
                assert= | $ &str:pad-left | 0 |-
              :tags $ #{} :core :unit
        '&str:pad-right $ %{} 'CodeEntry
          :doc "|internal function for right padding string\nSyntax: (&str:pad-right s length pad-char)\nParams: s (string), length (number), pad-char (string)\nReturns: string\nPads string on right to the given length in Unicode scalars (like count) by repeating the pad string; NaN, negative lengths and an empty pad string return s unchanged"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn String Number String (-> String)
          :tags $ #{} :builtin :internal
          :tests $ []
            %{} 'TestEntry (:name |pads-from-right)
              :code $ quote $ do
                assert= |a00000 $ &str:pad-right |a 6 |0
                assert= |a12312 $ &str:pad-right |a 6 |123
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |counts-unicode-scalars)
              :code $ quote $ do
                assert= "|中文abc" $ &str:pad-right "|中文" 5 |abc
                assert= "|a😀😀" $ &str:pad-right |a 3 "|😀"
                assert= "|a中😀中" $ &str:pad-right |a 4 "|中😀"
                assert= "|😀" $ &str:pad-right "|😀" 1 |-
                assert= 4 $ count $ &str:pad-right "|😀" 4.9 "|é"
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |pads-nothing-for-empty-pattern-or-length)
              :code $ quote $ do
                assert= "|中文" $ &str:pad-right "|中文" 8 |
                assert= |a $ &str:pad-right |a (&/ 0 0) |-
                assert= |a $ &str:pad-right |a -3 |-
                assert= | $ &str:pad-right | 0 |-
              :tags $ #{} :core :unit
            %{} 'TestEntry (:expect-trap true) (:name |bounds-the-target-length)
              :code $ quote $ &str:pad-right |a (&/ 1 0) |-
              :tags $ #{} :core :unit
        '&str:replace $ %{} 'CodeEntry
          :doc "|internal function for string replacement\nSyntax: (&str:replace s pattern replacement)\nParams: s (string), pattern (string), replacement (string)\nReturns: string\nReplaces all occurrences of pattern with replacement"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn String String String (-> String)
          :tags $ #{} :builtin :internal
          :tests $ [] $ %{} 'TestEntry (:name |replaces-all-matches)
            :code $ quote $ do
              assert= |Abcd $ &str:replace |abcd |a |A
              assert= |AbAd $ &str:replace |abad |a |A
            :tags $ #{} :core :unit
        '&str:rest $ %{} 'CodeEntry
          :doc "|internal function for getting rest of string\nSyntax: (&str:rest s)\nParams: s (string)\nReturns: string\nReturns string without first character"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn String (-> String)
          :tags $ #{} :builtin :internal
          :tests $ [] $ %{} 'TestEntry (:name |drops-first-character)
            :code $ quote $ do
              assert= |bc $ &str:rest |abc
              assert= | $ &str:rest |
            :tags $ #{} :core :unit
        '&str:slice $ %{} 'CodeEntry
          :doc "|internal function for string slicing\nSyntax: (&str:slice s start end)\nParams: s (string), start (number), end (number)\nReturns: string\nExtracts substring from start to end index"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn String Number Number (-> String)
          :tags $ #{} :builtin :internal
          :tests $ []
            %{} 'TestEntry (:name |slices-unicode-character-ranges)
              :code $ quote $ do
                assert= |bc $ &str:slice |abcd 1 3
                assert= "|文字" $ &str:slice "|中文字符串" 1 3
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |scalar-slice-boundaries)
              :code $ quote $ do
                assert= | $ slice "|😀中" 0 $ Some 0
                assert= ([])
                  slice ([] 1 2) 0 $ Some 0
                assert= | $ .slice "|😀中" 0 $ Some 0
                assert= | $ &str:rest |
                assert= | $ &str:rest "|😀"
                assert= "|文" $ &str:rest "|中文"
                assert= None $ &str:nth "|😀" 100000000000000000000
                assert= false $ &str:contains? "|😀" 100000000000000000000
                assert= | $ &str:slice "|😀" 100000000000000000000 100000000000000000000
                assert= "|😀" $ &str:slice "|😀" 0 100000000000000000000
                assert= | $ &str:slice "|😀中" 1 1
                assert= "|😀" $ &str:slice "|😀" 0 1
                assert= "|中" $ &str:slice
                  do (println |unicode-receiver) "|😀中"
                  do (println |unicode-start) 1
                  do (println |unicode-end) 99
              :tags $ #{} :core :unicode :unit
            %{} 'TestEntry (:expect-trap true) (:name |scalar-slice-invalid-evaluation)
              :code $ quote $ &str:slice
                do (println |unicode-invalid-receiver) "|😀中"
                do (println |unicode-invalid-start) -1
                do (println |unicode-invalid-end) 99
              :tags $ #{} :core :unicode :unit
        '&str:utf8-byte-count $ %{} 'CodeEntry
          :doc "|Return the UTF-8 wire byte length of a String in O(1) on native/WASM and one linear pass on JavaScript. Prefer receiver method .utf8-byte-count in application code."
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn String (-> Number)
          :tags $ #{} :builtin :internal
          :tests $ []
            %{} 'TestEntry (:name |counts-utf8-wire-bytes)
              :code $ quote $ do
                assert= 3 $ &str:utf8-byte-count |abc
                assert= 2 $ &str:utf8-byte-count "|é"
                assert= 3 $ &str:utf8-byte-count "|中"
                assert= 4 $ &str:utf8-byte-count "|😀"
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |named-call-counts-wire-bytes)
              :code $ quote $ assert= 5 (&str:utf8-byte-count "|A😀")
              :tags $ #{} :core :unit
        '&struct-def:new $ %{} 'CodeEntry
          :doc "|内部结构体定义构造器。名称后可以跟字段类型及可选默认值、泛型和 where 元数据。用户代码使用 defstruct。"
          :code $ quote &runtime-implementation
          :examples $ [] $ quote
            &struct-def:new :Person ([] :name :string) ([] :age :number)
          :schema $ quote $ Fn Tag (& Dynamic) (-> StructDef) (:open :reflect)
          :tags $ #{} :builtin :internal
        '&struct-match-internal $ %{} 'CodeEntry
          :code $ quote $ defmacro &struct-match-internal (value & body)
            if (&list:empty? body)
              quasiquote $ eprintln "|[Warn] struct-match found no matched case, missing `_` case?" ~value
              &let
                pair $ &list:nth body 0
                if
                  not $ list? pair
                  raise $ str-spaced "|struct-match expected arm in list, got:" pair
                if
                  not $ &<= 3 $ &list:count pair
                  raise $ str-spaced "|struct-match expected (StructDef binding & body) or (_ binding & body), got:" pair
                let
                    pattern $ &list:nth pair 0
                  if
                    not $ or (&struct? pattern) (symbol? pattern)
                    raise $ str-spaced "|struct-match expected struct or symbol as pattern, got:" pattern
                  if (&= pattern '_)
                    &let () $ quasiquote $ &let
                        ~ $ &list:nth pair 1
                        , ~value
                      ~@ $ &list:slice pair 2
                    &let () $ quasiquote $ if (&struct:matches? ~value ~pattern)
                      &let
                          ~ $ &list:nth pair 1
                          , ~value
                        ~@ $ &list:slice pair 2
                      &struct-match-internal ~value $ ~@ $ &list:rest body
          :schema $ quote $ Macro (Expr A) (& SyntaxList)
            -> $ Expr T
            :generics A T
          :tags $ #{} :internal :macro
        '&struct:assoc $ %{} 'CodeEntry (:doc "|Associate a declared field on a struct value.")
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn Struct Dynamic Dynamic (-> Struct) (:open :decode)
          :tags $ #{} :builtin :internal
        '&struct:assoc-at $ %{} 'CodeEntry (:doc "|更新指定索引的结构体字段。字段标签必须与索引匹配，字段值仍按已声明的字段类型检查。")
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn Struct Number Tag Dynamic (-> Struct) (:open :reflect)
          :tags $ #{} :builtin :internal
        '&struct:contains? $ %{} 'CodeEntry (:doc "|Test whether a struct value declares a field.")
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn Struct Dynamic (-> Bool) (:open :reflect)
          :tags $ #{} :builtin :internal
        '&struct:count $ %{} 'CodeEntry (:doc "|Count fields in a struct value.")
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn Struct (-> Number)
          :tags $ #{} :builtin :internal
        '&struct:definition $ %{} 'CodeEntry
          :doc "|Return `Option :some StructDef` for a nominal struct value and `Option :none` for an anonymous struct."
          :code $ quote &runtime-implementation
          :examples $ [] $ quote
            let
                User $ defstruct User $ :name String
                user $ User :name |Alice
              assert= (Some User) (&struct:definition user)
          :schema $ quote $ Fn Struct
            -> $ Option StructDef
          :tags $ #{} :builtin :internal
        '&struct:extend-as $ %{} 'CodeEntry (:doc "|Extend a struct value with a declared field.")
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn Struct Tag Tag Dynamic (-> Struct) (:open :decode)
          :tags $ #{} :builtin :dynamic :internal
        '&struct:field-tag $ %{} 'CodeEntry (:doc "|读取指定索引的结构体字段标签。")
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn Struct Number (-> Tag)
          :tags $ #{} :builtin :internal
        '&struct:from-map $ %{} 'CodeEntry
          :doc "|Construct a struct value from a StructDef and map."
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn StructDef Map (-> Struct) (:open :decode)
          :tags $ #{} :builtin :dynamic :internal
        '&struct:get $ %{} 'CodeEntry
          :doc "|Read a required declared field from a struct value."
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn Struct Tag (-> Dynamic) (:open :reflect)
          :tags $ #{} :builtin :internal
        '&struct:get-name $ %{} 'CodeEntry (:doc "|Return the name tag of a struct value.")
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn Struct (-> Tag)
          :tags $ #{} :builtin :internal
        '&struct:impls $ %{} 'CodeEntry
          :doc "|Return implementations attached to a struct value."
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn Struct
            -> $ List Impl
          :tags $ #{} :builtin :internal
        '&struct:matches? $ %{} 'CodeEntry
          :doc "|Test whether a struct value matches a struct pattern."
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn Struct Dynamic (-> Bool) (:open :reflect)
          :tags $ #{} :builtin :internal
        '&struct:nth $ %{} 'CodeEntry (:doc "|读取指定索引的结构体字段。可选标签用于验证索引仍指向编译时选定的字段。")
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn Struct Number Tag (-> Dynamic) (:open :reflect)
          :tags $ #{} :builtin :internal
        '&struct:to-map $ %{} 'CodeEntry (:doc "|Convert a struct value to a map.")
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn Struct
            -> $ Map Tag Dynamic
            :open :reflect
          :tags $ #{} :builtin :internal
        '&struct:try-to-map $ %{} 'CodeEntry
          :doc "|Checked non-throwing wire-struct map extractor returning Option<Map<Tag, Dynamic>> (`Some` for structs, `None` otherwise)."
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn Dynamic
            -> $ Option $ Map Tag Dynamic
            :open :decode
          :tags $ #{} :builtin :dynamic :internal
        '&struct:try-with $ %{} 'CodeEntry
          :doc "|Checked non-throwing struct field update returning `Result S String`. Validates receiver, field key(s), and declared field types without raising."
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn S K V (& Dynamic)
            -> $ Result S String
            :generics S K V
            :open :decode
          :tags $ #{} :builtin :internal
        '&struct:with $ %{} 'CodeEntry (:doc "|Return a struct value with updated fields.")
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn Struct Dynamic Dynamic (& Dynamic) (-> Struct) (:open :decode)
          :tags $ #{} :builtin :internal
        '&struct:with-at $ %{} 'CodeEntry (:doc "|按索引批量更新结构体。接收零组或多组索引、字段标签和值，空更新返回等值结构体。")
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn Struct (& Dynamic) (-> Struct) (:open :decode)
          :tags $ #{} :builtin :internal
          :tests $ [] $ %{} 'TestEntry (:name |zero-and-multiple-updates)
            :code $ quote $ let
                pair $ MapEntry :key 1 :value 2
              assert= 1 $ :key $ &struct:with-at pair
              assert= 2 $ :value $ &struct:with-at pair
              assert= 3 $ :key $ &struct:with-at pair 0 :key 3 1 :value 4
              assert= 4 $ :value $ &struct:with-at pair 0 :key 3 1 :value 4
            :tags $ #{} :core :indexed-struct-update :unit
        '&struct? $ %{} 'CodeEntry
          :doc "|Internal runtime predicate checking whether a value is a struct; used by calcit.core collection operations and struct-match. Application code should use nominal match or try-struct->map."
          :code $ quote $ def &struct? &runtime-implementation
          :schema $ quote $ Fn T (-> Bool) (:generics T) (:guard Struct)
          :tags $ #{} :builtin :dynamic :internal
        '&trait-call $ %{} 'CodeEntry (:doc "|按指定 trait 和方法名分派调用。已知的名义实现和方法由编译器独立检查。")
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn Trait Dynamic Dynamic (& Dynamic) (-> Dynamic) (:open :reflect)
          :tags $ #{} :builtin :internal
        '&trait::new $ %{} 'CodeEntry
          :doc "|internal function for creating trait values\nSyntax: (&trait::new name methods [requires] [associated-types])\nParams: name (tag/symbol), methods (list of specs), optional requires list, optional associated type names\nReturns: trait\nCreates a trait definition value"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn Dynamic List (List Trait) List (-> Trait) (:open :reflect)
          :tags $ #{} :builtin :internal
        '&try-parse-cirru $ %{} 'CodeEntry
          :doc "|内部 Cirru 解析边界；显式接收 Result 原型，将语法失败收敛为 Result :err，供 try-parse-cirru 使用。"
          :code $ quote $ def &try-parse-cirru &runtime-implementation
          :schema $ quote $ Fn EnumDef String
            -> $ Result CirruQuote String
          :tags $ #{} :builtin :dynamic :internal
        '&try-parse-cirru-list $ %{} 'CodeEntry
          :doc "|内部 Cirru 列表解析边界；显式接收 Result 原型，将语法失败收敛为 Result :err，供 try-parse-cirru-list 使用。"
          :code $ quote $ def &try-parse-cirru-list &runtime-implementation
          :schema $ quote $ Fn EnumDef String
            -> $ Result (List CirruNode) String
          :tags $ #{} :builtin :dynamic :internal
        '&try-parse-edn-value $ %{} 'CodeEntry
          :doc "|内部封闭 Cirru EDN 解析边界；显式接收 Result 与 EdnValue 原型，将语法失败收敛为 Result :err，供 edn:parse 与 backend lowering 使用。"
          :code $ quote $ def &try-parse-edn-value &runtime-implementation
          :schema $ quote $ Fn EnumDef EnumDef String
            -> $ Result EdnValue String
          :tags $ #{} :builtin :internal
        '&try-parse-json-value $ %{} 'CodeEntry
          :doc "|内部封闭 JSON 解析边界；显式接收 Result 与 JsonValue 原型，将语法失败收敛为 Result :err，供 json:parse 与 backend lowering 使用。"
          :code $ quote $ def &try-parse-json-value &runtime-implementation
          :schema $ quote $ Fn EnumDef EnumDef String
            -> $ Result JsonValue String
          :tags $ #{} :builtin :internal
        '&turn-string $ %{} 'CodeEntry
          :doc "|内部标量转换 primitive，仅供内建 ToString 实现使用；支持 Bool、Number、String、Tag、Symbol（0.47.0 起不再接受 nil）。应用代码使用 to-string。"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn String (-> String)
            :cases
              Fn Bool $ -> String
              Fn Number $ -> String
              Fn String $ -> String
              Fn Tag $ -> String
              Fn Symbol $ -> String
          :tags $ #{} :builtin :internal
          :tests $ [] $ %{} 'TestEntry (:name |converts-builtin-scalars)
            :code $ quote $ do
              assert-type (&turn-string true) String
              assert= |true $ &turn-string true
              assert= |false $ &turn-string false
              assert= |42 $ &turn-string 42
              assert= |hello $ &turn-string |hello
              assert= |ready $ &turn-string :ready
            :tags $ #{} :core :unit
        '&turn-tag $ %{} 'CodeEntry
          :doc "|Internal runtime primitive converting string/symbol/tag to a Tag; used by to-tag and calcit.core macros. Application code should use static tag literals or to-tag."
          :code $ quote $ def &turn-tag &runtime-implementation
          :schema $ quote $ Fn T (-> Tag) (:generics T)
          :tags $ #{} :builtin :dynamic :internal
        '&type-of $ %{} 'CodeEntry
          :doc "|Internal runtime primitive for inspecting a value's runtime tag; used by calcit.core predicates and macros. Application code should use nominal match, any:downcast, or js-value:as-*."
          :code $ quote $ def &type-of &runtime-implementation
          :schema $ quote $ Fn T (-> Tag) (:generics T)
          :tags $ #{} :builtin :dynamic :internal
        '&union $ %{} 'CodeEntry
          :doc "|合并两个集合，返回去重后的新集合。两侧使用同一元素类型；空集合可从另一侧推断类型。需要合并多个集合时使用 union，需要混合元素时使用显式开放的 Set Dynamic。"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn (Set T) (Set T)
            -> $ Set T
            :generics T
          :tags $ #{} :builtin :internal
          :tests $ []
            %{} 'TestEntry (:name |allows-explicitly-open-operand)
              :code $ quote $ let
                  numbers $ #{} 1
                  strings $ assert-type (#{} |x) (Set Dynamic)
                assert= (#{} 1 |x)
                  assert-type (&union numbers strings) (Set Dynamic)
                assert= (#{} 1 |x)
                  assert-type (&union strings numbers) (Set Dynamic)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |infers-member-type-with-empty-operand)
              :code $ quote $ do
                assert= (#{} 1)
                  assert-type
                    &union (#{}) (#{} 1)
                    Set Number
                assert= (#{} 1)
                  assert-type
                    &union (#{} 1) (#{})
                    Set Number
              :tags $ #{} :core :unit
        '&union-def:new $ %{} 'CodeEntry
          :doc "|内部联合类型构造器。名称后至少跟两个类型形式，成员由联合类型预处理校验。用户代码使用 defunion。"
          :code $ quote &runtime-implementation
          :examples $ [] $ quote (&union-def:new :CssValue 'String 'Number)
          :schema $ quote $ Fn Tag Dynamic Dynamic (& Dynamic) (-> UnionDef) (:open :reflect)
          :tags $ #{} :builtin :internal
        '&unreachable! $ %{} 'CodeEntry (:doc "|编译器内部的不可到达分支入口，接收包含调用位置的错误消息。")
          :code $ quote $ def &unreachable! &runtime-implementation
          :schema $ quote $ Fn String (-> Never)
          :tags $ #{} :builtin :control :internal
        '&wait-ms $ %{} 'CodeEntry
          :doc "|内部同步等待边界；显式接收 Result 原型和宿主错误前缀，供 public wrapper 与 backend lowering 使用。"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn EnumDef Number String
            -> $ Result Unit String
          :tags $ #{} :builtin :internal :io :time :wasi
        '&{} $ %{} 'CodeEntry
          :doc "|internal function for creating maps\nSyntax: (&{} & key-value-pairs)\nParams: key-value-pairs (any, variadic)\nReturns: map\nCreates new map from key-value pairs"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn (& Dynamic) (-> Map) (:open :intrinsic)
          :tags $ #{} :builtin :internal
        '' $ %{} 'CodeEntry (:doc "|alias for []")
          :code $ quote $ def ' []
          :schema $ quote $ Fn (& T)
            -> $ List T
            :generics T
          :tags $ #{} :alias :internal
          :tests $ [] $ %{} 'TestEntry (:name |constructs-list-from-arguments)
            :code $ quote $ assert= ([] 1 2 3) (' 1 2 3)
            :tags $ #{} :core :unit
        '* $ %{} 'CodeEntry (:doc "|Multiply numbers together")
          :code $ quote $ defn * (x & ys) (reduce ys x &*)
          :examples $ []
            quote $ assert= 6 $ * 2 3
            quote $ assert= 24 $ * 2 3 4
            quote $ assert= 2 $ * 2
            quote $ assert= 24 $ * 2 3 4
            quote $ assert= 30 $ * 5 6
            quote $ assert= 1 $ * 1
          :schema $ quote $ Fn Number (& Number) (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |multiplies-variadic-numbers)
            :code $ quote $ assert= 24 (* 1 2 3 4)
            :tags $ #{} :core :unit
        '+ $ %{} 'CodeEntry
          :doc "|Mathematical addition operation\\nFunction: Calculates the sum of one or more numbers\\nParams: x (number), ys (variadic args, list of numbers)\\nReturns: number - sum of all arguments\\nNotes: Supports any number of arguments, requires at least one argument"
          :code $ quote $ defn + (x & ys) (reduce ys x &+)
          :examples $ []
            quote $ quote $ assert= 6 (+ 1 2 3)
            quote $ quote $ assert= 15 (+ 5 10)
          :schema $ quote $ Fn Number (& Number) (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |adds-variadic-numbers)
            :code $ quote $ assert= 10 (+ 1 2 3 4)
            :tags $ #{} :core :unit
        '- $ %{} 'CodeEntry
          :code $ quote $ defn - (x & ys)
            if (&list:empty? ys) (&- 0 x) (reduce ys x &-)
          :examples $ []
            quote $ assert= 5 $ - 10 3 2
            quote $ assert= -5 $ - 5
          :schema $ quote $ Fn Number (& Number) (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |subtracts-and-negates)
            :code $ quote $ do
              assert= 4 $ - 10 1 2 3
              assert= -2 $ - 2
            :tags $ #{} :core :unit
        '-> $ %{} 'CodeEntry
          :doc "|Thread-first macro\nSyntax: (-> value step1 step2 ...)\nEvaluates the value through each step by inserting it as the first argument and returns the final result."
          :code $ quote $ defmacro -> (base & xs)
            if (&list:empty? xs) (quasiquote ~base)
              &let
                x0 $ &list:nth xs 0
                if
                  and (list? x0) (&list:empty? x0)
                  raise "|-> expects non-empty list step"
                if
                  and
                    not $ list? x0
                    not $ thread-step? x0
                  raise $ str-spaced "|-> expects symbol/tag/fn/method or list step, got:" x0
                if (list? x0)
                  recur
                    &list:concat
                      [] (&list:nth x0 0) base
                      &list:rest x0
                    , & $ &list:rest xs
                  recur ([] x0 base) & $ &list:rest xs
          :examples $ []
            quote $ assert= 3 $ -> 1 inc inc
            quote $ assert= 9 $ -> 2 inc (* 3)
          :schema $ quote $ Macro (Expr A) (& Syntax)
            -> $ Expr T
            :generics A T
          :tags $ #{} :macro
        '->% $ %{} 'CodeEntry (:doc "|pass value as `%` into several expressions")
          :code $ quote $ defmacro ->% (base & xs)
            if (&list:empty? xs) base $ let
                tail $ &list:nth xs $ &- (&list:count xs) 1
                pairs $ &list:concat
                  [] $ [] '% base
                  map (butlast xs)
                    defn %->% (x) ([] '% x)
              quasiquote $ let ~pairs ~tail
          :schema $ quote $ Macro (Expr A) (& Syntax)
            -> $ Expr T
            :generics A T
          :tags $ #{} :macro
        '->> $ %{} 'CodeEntry
          :doc "|thread macro passing value at end of each expression"
          :code $ quote $ defmacro ->> (base & xs)
            if (&list:empty? xs) (quasiquote ~base)
              &let
                x0 $ &list:nth xs 0
                if
                  and (list? x0) (&list:empty? x0)
                  raise "|->> expects non-empty list step"
                if
                  and
                    not $ list? x0
                    not $ thread-step? x0
                  raise $ str-spaced "|->> expects symbol/tag/fn/method or list step, got:" x0
                if (list? x0)
                  &call-spread recur (append x0 base) & $ &list:rest xs
                  &call-spread recur ([] x0 base) & $ &list:rest xs
          :schema $ quote $ Macro (Expr A) (& Syntax)
            -> $ Expr T
            :generics A T
          :tags $ #{} :macro
        '/ $ %{} 'CodeEntry (:doc |dividing)
          :code $ quote $ defn / (x & ys)
            if (&list:empty? ys) (&/ 1 x) (reduce ys x &/)
          :examples $ []
            quote $ / 12 3 2
            quote $ / 8
          :schema $ quote $ Fn Number (& Number) (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |divides-and-inverts)
            :code $ quote $ do
              assert= 15 $ / 360 2 3 4
              assert= 0.5 $ / 2
            :tags $ #{} :core :unit
        '/= $ %{} 'CodeEntry
          :doc "|Alias of not= for two values of the same static type. Mixed-type callers must normalize values or narrow them before comparing."
          :code $ quote $ defn /= (a b) (not= a b)
          :examples $ []
            quote $ assert= true $ /= 1 2
            quote $ assert= false $ /= :same :same
          :schema $ quote $ Fn T T (-> Bool) (:generics T)
            :where $ T Eq
          :tests $ [] $ %{} 'TestEntry (:name |homogeneous-inequality-alias)
            :code $ quote $ do
              assert= true $ /= 1 2
              assert= false $ /= :same :same
            :tags $ #{} :core :unit
        ': $ %{} 'CodeEntry
          :doc "|Low-level macro sugar expanding to `::` and normalizing the variant tag with `&turn-tag`. User code should prefer nominal `defenum` constructors (`Option :some v`, `Result :ok v`, `MyEnum :variant payload`)."
          :code $ quote $ defmacro : (tag & args)
            if
              not $ or (tag? tag) (symbol? tag) (string? tag)
              raise $ str-spaced "|: expects tag/symbol/string for tag, got:" tag
            quasiquote $ ::
              ~ $ &turn-tag tag
              ~@ args
          :examples $ []
            quote $ assert= (:: :point 1 2) (: :point 1 2)
            quote $ assert= (:: :name |calcit) (: |name |calcit)
          :schema $ quote $ Macro Syntax (& Syntax)
            -> $ Expr Dynamic
          :tags $ #{} :macro
        ':: $ %{} 'CodeEntry
          :doc "|Low-level internal enum constructor used by `calcit.core` and nominal coercion when the target parameter is a named `defenum`. User code should construct nominal `defenum` values directly (e.g. `Result :ok value`)."
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn Dynamic (& Dynamic) (-> Dynamic) (:open :intrinsic)
          :tags $ #{} :builtin :dynamic :internal
        '< $ %{} 'CodeEntry
          :code $ quote $ defn < (x & ys)
            if
              &= 1 $ &list:count ys
              &< x $ &list:nth ys 0
              foldl-compare ys x &<
          :schema $ quote $ Fn Number (& Number) (-> Bool)
          :tests $ [] $ %{} 'TestEntry (:name |compares-ascending-chain)
            :code $ quote $ do
              assert= true $ < 1 2 3 4 5
              assert= false $ < 3 2
            :tags $ #{} :core :unit
        '<= $ %{} 'CodeEntry
          :doc "|Less than or equal comparison, supports multiple arguments"
          :code $ quote $ defn <= (x & ys)
            if
              &= 1 $ &list:count ys
              &<= x $ &list:nth ys 0
              foldl-compare ys x &<=
          :examples $ []
            quote $ assert= true $ <= 3 5
            quote $ assert= true $ <= 3 3
            quote $ assert= true $ <= 1 2 3 4
          :schema $ quote $ Fn Number (& Number) (-> Bool)
        '= $ %{} 'CodeEntry
          :doc "|Equality predicate for one or more values of the same static type. Returns true only when every argument is equal, short-circuiting on the first mismatch. Mixed-type callers must normalize values, use a type predicate for category checks, or pattern-match nominal values before comparing."
          :code $ quote $ defn = (x & ys)
            if
              &= 1 $ &list:count ys
              &= x $ &list:nth ys 0
              foldl-compare ys x &=
          :examples $ []
            quote $ assert= true $ = 3 3 3
            quote $ assert= false $ = 1 2
            quote $ assert= true $ = ([] 1 2) ([] 1 2)
          :schema $ quote $ Fn T (& T) (-> Bool) (:generics T)
            :where $ T Eq
          :tests $ []
            %{} 'TestEntry (:name |homogeneous-variadic-equality)
              :code $ quote $ do
                assert= true $ = 3 3 3
                assert= true $ = ([] 1 2) ([] 1 2)
                assert= true $ = (Some 1) (Some 1)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |compares-open-binding-symmetrically)
              :code $ quote $ let
                  x $ assert-type 1 Dynamic
                assert= true $ &= x 1
                assert= true $ &= 1 x
                assert= false $ &= 2 x
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |compares-nested-option-and-enum)
              :code $ quote $ do
                assert= true $ = (Some "|你好") (Some "|你好")
                assert= false $ = (Some "|甲") (Some "|乙")
                assert= true $ = None None
                assert= true $ =
                  [] $ Some 1
                  [] $ Some 1
                assert= true $ =
                  {} $ :value $ Some 1
                  {} $ :value $ Some 1
                let
                    ok-1 $ assert-type
                      Result :ok $ Some 1
                      Result (Option Number) (Option Number)
                    err-1 $ assert-type
                      Result :err $ Some 1
                      Result (Option Number) (Option Number)
                    ok-2 $ assert-type
                      Result :ok $ Some 2
                      Result (Option Number) (Option Number)
                  assert= true $ = ok-1 ok-1
                  assert= false $ = ok-1 err-1
                  assert= false $ = ok-1 ok-2
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |fractions-in-heap-address-range-stay-numbers)
              :code $ quote $ let
                  text $ &str:concat |a |b
                do
                  assert= true $ &= 16392.5 16392.5
                  assert= false $ &= 16392.5 16392.75
                  assert= false $ &= 16392.75 16392.5
                  assert= false $ &= 16392.5 16392
                  assert= false $ &= 16392.5 text
                  assert= false $ &= text 16392.5
                  assert= true $ &= text $ &str:concat |a |b
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |treats-nan-as-equal-value)
              :code $ quote $ let
                  not-a-number $ sqrt -1
                assert= true $ &= not-a-number not-a-number
                assert= true $ &= 0 -0
                assert= false $ &= not-a-number 0
                assert= true $ &= ([] 1 not-a-number) ([] 1 not-a-number)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |distinguishes-disjoint-scalar-kinds)
              :code $ quote $ let
                  x $ assert-type 1 Dynamic
                  z $ assert-type 0 Dynamic
                  f $ assert-type false Dynamic
                assert= false $ &= x true
                assert= false $ &= true x
                assert= false $ &= z false
                assert= false $ &= false z
                assert= false $ &= z nil
                assert= false $ &= nil z
                assert= false $ &= f nil
                assert= false $ &= nil f
                assert= false $ &= :a x
                assert= false $ &= x :a
                assert= true $ not $ &= x true
                assert= true $ not $ &= z false
                assert= true $ not $ &= z nil
                assert= true $ not $ &= f nil
                assert= false $ &=
                  do (println |left) 1
                  do (println |right) true
              :tags $ #{} :core :unit
            %{} 'TestEntry
              :name |compares-nested-sets-and-collections-structurally
              :code $ quote $ let
                  a $ #{} (#{} 1 2) (#{} 3 4)
                  b $ #{} (#{} 4 3) (#{} 2 1)
                  c $ #{} (#{} 1 2) (#{} 3 5)
                  deduped $ #{} (#{} 1 2) (#{} 2 1)
                  nested-lists $ #{} ([] 1 2) ([] 3 4)
                  nested-lists-b $ #{} ([] 3 4) ([] 1 2)
                  set-key-map $ {}
                      #{} 1 2
                      , 10
                    (#{} 3 4) 20
                assert= true $ = a b
                assert= true $ &= a b
                assert= false $ = a c
                assert= true $ not= a c
                assert= 1 $ count deduped
                assert= true $ .includes? a $ #{} 2 1
                assert= false $ .includes? a $ #{} 1 3
                assert= true $ includes? a $ #{} 2 1
                assert= true $ = nested-lists nested-lists-b
                assert= true $ .includes? nested-lists $ [] 1 2
                assert= true $ =
                  #{} (#{} 1 2) (#{} 3 4)
                  union
                    #{} $ #{} 1 2
                    #{} (#{} 2 1) (#{} 4 3)
                assert= true $ =
                  #{} $ #{} 3 4
                  difference a $ #{} $ #{} 2 1
                assert= true $ =
                  #{} $ #{} 1 2
                  intersection a $ #{} (#{} 2 1) (#{} 9)
                assert= (Some 10)
                  &map:get set-key-map $ #{} 2 1
              :tags $ #{} :core :unit
        '> $ %{} 'CodeEntry
          :doc "|Greater-than comparison for one or more numbers\nReturns true only when the value strictly decreases across every argument."
          :code $ quote $ defn > (x & ys)
            if
              &= 1 $ &list:count ys
              &> x $ &list:nth ys 0
              foldl-compare ys x &>
          :examples $ []
            quote $ assert= true $ > 5 3
            quote $ assert= false $ > 3 5
            quote $ assert= true $ > 8 4 2 1
            quote $ assert= false $ > 2 2
          :schema $ quote $ Fn Number (& Number) (-> Bool)
          :tests $ [] $ %{} 'TestEntry (:name |compares-descending-chain)
            :code $ quote $ assert= true (> 10 8 6 4)
            :tags $ #{} :core :unit
        '>= $ %{} 'CodeEntry
          :doc "|Greater-than-or-equal comparison for one or more numbers"
          :code $ quote $ defn >= (x & ys)
            if
              &= 1 $ &list:count ys
              &>= x $ &list:nth ys 0
              foldl-compare ys x &>=
          :examples $ []
            quote $ assert= true $ >= 5 3
            quote $ assert= true $ >= 5 5
            quote $ assert= false $ >= 3 5
          :schema $ quote $ Fn Number (& Number) (-> Bool)
        '?{} $ %{} 'CodeEntry (:doc "|内部匿名 Struct 构造器。交替接收字段标签和值，并检查重复字段。")
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn (& Dynamic) (-> Struct) (:open :intrinsic)
          :tags $ #{} :builtin :dynamic :internal
        'Add $ %{} 'CodeEntry (:doc "|Core trait: Add")
          :code $ quote $ deftrait Add
            .add $ Fn Self Self $ -> Self
          :schema $ quote Trait
          :tags $ #{} :trait
        'Associable $ %{} 'CodeEntry
          :doc "|按键或索引写入新值并返回新集合的能力（关联类型 Key 与 Value，不修改原值）。.assoc 接收 Self::Key 与 Self::Value 并返回 Self。内建实现覆盖 Map、List、同质 Tuple 与 Enum。"
          :code $ quote $ deftrait Associable (:types Key Value)
            .assoc $ Fn Self Self::Key Self::Value $ -> Self
          :schema $ quote Trait
          :tags $ #{} :trait
        'BufferByte $ %{} 'CodeEntry
          :doc "|A single byte operand accepted by &buffer: either a byte Number (0..=255) or a two-digit hex String (such as |0a or |ff)."
          :code $ quote $ defunion BufferByte Number String
          :schema $ quote UnionDef
          :tags $ #{} :core :type
          :tests $ [] $ %{} 'TestEntry (:name |accepts-number-and-string-members)
            :code $ quote $ let
                describe $ fn (x)
                  fn-type $ Fn BufferByte $ -> String
                  match x
                    (Number n) (str |num: n)
                    (String s) (str |hex: s)
              assert= |num:10 $ describe 10
              assert= |hex:ff $ describe |ff
            :tags $ #{} :core :unit
        'CirruNode $ %{} 'CodeEntry
          :doc "|A Cirru tree as plain data: a leaf is its token String, a list is a List of nodes. Since 0.35.0 it is the element type of CirruQuote .to-list and .parse-cirru-list results (#2556)."
          :code $ quote $ defunion CirruNode String (List CirruNode)
          :schema $ quote UnionDef
          :tests $ [] $ %{} 'TestEntry (:name |decodes-parsed-cirru-rows)
            :code $ quote $ do
              assert=
                [] $ [] |a ([] |b |c) ([])
                decode-map-as (parse-cirru-list "|a (b c) ()") (List CirruNode)
              assert= false $ result:ok? $ try-decode-map-as ([] |a 1) (List CirruNode)
            :tags $ #{} :core :unit
        'Compare $ %{} 'CodeEntry
          :doc "|Core trait for three-way comparison returning -1, 0, or 1. Number, String, Tag, Bool, Symbol, Nil, and Unit implement it."
          :code $ quote $ deftrait Compare
            .compare $ Fn Self Self $ -> Number
          :schema $ quote Trait
          :tags $ #{} :trait
        'Contains $ %{} 'CodeEntry
          :doc "|Struct 与 Enum 的旧存在性 trait（Struct 查字段、Enum 查位置）。Map 与 Set 已在 0.29.0 移出：Map 键用 .contains-key?，Map 值用 .contains-value?，Set 成员用 .includes?；前缀函数 contains? 仍接受 Map 与 Set。"
          :code $ quote $ deftrait Contains
            .contains? $ Fn Self K (-> Bool) (:generics K)
          :schema $ quote Trait
          :tags $ #{} :trait
        'ContainsField $ %{} 'CodeEntry
          :doc "|Struct 字段存在性 trait：仅接受 Tag 字段名，返回 Bool；与旧 Contains 的跨类型命题区分。"
          :code $ quote $ deftrait ContainsField
            .contains-field? $ Fn Struct Tag $ -> Bool
          :schema $ quote Trait
        'ContainsIndex $ %{} 'CodeEntry
          :doc "|Enum 位置存在性 trait：索引必须是非负有限整数；与旧 Contains 的宽松范围判断不同。"
          :code $ quote $ deftrait ContainsIndex
            .contains-index? $ Fn Self Number $ -> Bool
          :schema $ quote Trait
        'ContainsKey $ %{} 'CodeEntry
          :doc "|按关联键/索引类型检查存在性的能力（关联类型 Key）。用于前缀函数 contains?：List、String、Tuple 与 Enum 的 Key 为 Number（索引位置），Map 的 Key 为 K，Set 的 Key 为 T（元素），Struct 的 Key 为 Tag（字段名）。与按值/子串搜索的 Searchable 及旧 Contains trait 区分。"
          :code $ quote $ deftrait ContainsKey (:types Key)
            .contains? $ Fn Self Self::Key $ -> Bool
          :schema $ quote Trait
          :tags $ #{} :trait
        'ControlFlow $ %{} 'CodeEntry
          :doc "|Step result returned by fold-while and foldr-shortcut reducers: :continue carries the next accumulator, :break stops the fold and returns its value."
          :code $ quote $ def ControlFlow
            defenum ControlFlow (:generics A) (:continue A) (:break A)
          :examples $ [] $ quote
            assert= 3 $ fold-while ([] 1 2 3) 0 $ fn (acc x)
              if (>= acc 3) (ControlFlow :break acc)
                ControlFlow :continue $ + acc x
          :schema $ quote EnumDef
          :tags $ #{} :data
        'Countable $ %{} 'CodeEntry (:doc "|Core trait: Countable")
          :code $ quote $ deftrait Countable
            .count $ Fn Self $ -> Number
          :schema $ quote Trait
          :tags $ #{} :trait
          :tests $ [] $ %{} 'TestEntry (:name |dyn-countable-dispatches-ten-concrete-types)
            :code $ quote $ let
                xs $ assert-type
                  [] (dyn:box |hello Countable)
                    dyn:box ([] 1 2 3) Countable
                    dyn:box ([] |a |b) Countable
                    dyn:box
                      {} (:a 1) (:b 2)
                      , Countable
                    dyn:box
                      {} $ |k 9
                      , Countable
                    dyn:box (#{} :x :y :z) Countable
                    dyn:box (Some 7) Countable
                    dyn:box (Result :ok |yes) Countable
                    dyn:box (StreamConsumeError :total-limit) Countable
                    dyn:box
                      JsonValue :array $ [] $ JsonValue :null
                      , Countable
                  List $ Dyn Countable
                counts $ map xs $ fn (item) (.count item)
              assert=
                [] 5 3 2 2 1 3 2 2 1 2
                , counts
              assert= :dyn-trait $ &type-of $ &list:nth xs 0
              assert= "|(&dyn Countable)" $ &str $ &list:nth xs 0
            :tags $ #{} :core :unit
        'Debug $ %{} 'CodeEntry
          :doc "|Core trait: Debug. All built-in Calcit values implement this diagnostic representation."
          :code $ quote $ deftrait Debug
            .debug $ Fn Self $ -> String
          :schema $ quote Trait
          :tags $ #{} :trait
        'Deserialize $ %{} 'CodeEntry (:doc "|Core trait: Deserialize")
          :code $ quote $ deftrait Deserialize
            .deserialize $ Fn String (-> T) (:generics T)
          :schema $ quote Trait
          :tags $ #{} :trait
        'Dissociable $ %{} 'CodeEntry
          :doc "|按键或索引移除条目并返回新集合的能力（关联类型 Key，不修改原值）。.dissoc 接收 Self::Key 并返回 Self。内建实现覆盖 Map、List 与同质 Tuple。"
          :code $ quote $ deftrait Dissociable (:types Key)
            .dissoc $ Fn Self Self::Key $ -> Self
          :schema $ quote Trait
          :tags $ #{} :trait
        'EdnValue $ %{} 'CodeEntry
          :doc "|Closed recursive nominal Cirru EDN value ADT across Native, JS, and WASM/WASI without Dynamic. Variants: :nil, :bool Bool, :number Number, :string String, :tag String, :symbol String, :list (List EdnValue), :set (Set EdnValue), :map (Map EdnValue EdnValue). Tags and symbols carry String names so arbitrary runtime Cirru EDN data parses identically across all targets including WASM/WASI. Use `edn:parse` to parse Cirru EDN text into `Result EdnValue String`, and `.to-edn` (or `edn:format`) to format."
          :code $ quote $ def EdnValue
            defenum EdnValue (:nil) (:bool Bool) (:number Number) (:string String) (:tag String) (:symbol String)
              :list $ List EdnValue
              :set $ Set EdnValue
              :map $ Map EdnValue EdnValue
              :impls EdnValueOps
          :examples $ []
            quote $ edn:parse "|{} (:ok true) (:items ([] 1 |a nil))"
            quote $ .to-edn $ EdnValue :list
              [] (EdnValue :tag |k) (EdnValue :number 1)
          :schema $ quote EnumDef
          :tags $ #{} :core :data
          :tests $ []
            %{} 'TestEntry
              :name |constructs-matches-and-compares-recursive-edn-values
              :code $ quote $ let
                  sample $ EdnValue :map $ {}
                      EdnValue :tag |name
                      EdnValue :string |calcit
                    (EdnValue :tag |ok) (EdnValue :bool true)
                    (EdnValue :tag |sym) (EdnValue :symbol |foo)
                    (EdnValue :tag |items)
                      EdnValue :list $ [] (EdnValue :number 1) (EdnValue :nil)
                    (EdnValue :tag |tags)
                      EdnValue :set $ #{} (EdnValue :tag |a) (EdnValue :number 0) (EdnValue :bool false)
                    (EdnValue :list ([] (EdnValue :number 1)))
                      EdnValue :string |list-key
                do (assert-type sample EdnValue) (assert= sample sample)
                  assert= false $ = sample $ EdnValue :nil
                  assert= 6 $ match sample
                    (:map m) (&map:count m)
                    _ 0
                  assert= (Result :ok sample)
                    edn:parse $ .to-edn sample
                  assert= (Result :ok sample)
                    edn:parse $ edn:format sample
              :tags $ #{} :core :unit
            %{} 'TestEntry
              :name |parses-and-formats-scalars-collections-and-multiline-cirru-edn
              :code $ quote $ do
                assert=
                  Result :ok $ EdnValue :nil
                  edn:parse "|do nil"
                assert=
                  Result :ok $ EdnValue :bool true
                  edn:parse "|do true"
                assert=
                  Result :ok $ EdnValue :bool false
                  edn:parse "|do false"
                assert=
                  Result :ok $ EdnValue :number -12.5
                  edn:parse "|do -12.5"
                assert=
                  Result :ok $ EdnValue :number 1
                  edn:parse "|do +1"
                assert=
                  Result :ok $ EdnValue :number 1
                  edn:parse "|do 01"
                assert=
                  Result :ok $ EdnValue :number 1
                  edn:parse "|do 1."
                assert=
                  Result :ok $ EdnValue :number 0.5
                  edn:parse "|do .5"
                let
                    ctrl $ str |a (char-from-code 8) |b
                    ctrl-val $ EdnValue :map $ {}
                        EdnValue :string ctrl
                        EdnValue :tag ctrl
                  assert= (Result :ok ctrl-val)
                    edn:parse $ .to-edn ctrl-val
                assert=
                  Result :ok $ EdnValue :string "|hello world\n\"ok\""
                  edn:parse "|do \"|hello world\\n\\\"ok\\\"\""
                assert=
                  Result :ok $ EdnValue :tag |unseen-dynamic-tag
                  edn:parse "|do :unseen-dynamic-tag"
                assert=
                  Result :ok $ EdnValue :symbol |unseen-symbol
                  edn:parse "|do 'unseen-symbol"
                assert=
                  Result :ok $ EdnValue :list $ []
                  edn:parse |[]
                assert=
                  Result :ok $ EdnValue :set $ #{}
                  edn:parse |#{}
                assert=
                  Result :ok $ EdnValue :map $ {}
                  edn:parse |{}
                assert= "|do nil" $ .to-edn $ EdnValue :nil
                assert= "|do :ok" $ .to-edn $ EdnValue :tag |ok
                assert= "|do 'sym" $ .to-edn $ EdnValue :symbol |sym
                assert= "|do \"|a b\"" $ .to-edn $ EdnValue :string "|a b"
                let
                    multiline "|{}\n  ; comment\n  :a $ []\n    , 1\n    , |中文😀\n  :b $ #{} :x :y\n"
                    expected $ EdnValue :map $ {}
                        EdnValue :tag |a
                        EdnValue :list $ [] (EdnValue :number 1) (EdnValue :string "|中文😀")
                      (EdnValue :tag |b)
                        EdnValue :set $ #{} (EdnValue :tag |x) (EdnValue :tag |y)
                  do
                    assert= (Result :ok expected) (edn:parse multiline)
                    assert= (Result :ok expected) (&edn:parse-pure multiline)
                    assert= (Result :ok expected)
                      edn:parse $ .to-edn expected
              :tags $ #{} :core :unit
            %{} 'TestEntry
              :name |rejects-invalid-syntax-overflow-and-unsupported-forms
              :code $ quote $ do
                assert= true $ .err? $ edn:parse |
                assert= true $ .err? $ edn:parse "|("
                assert= true $ .err? $ edn:parse "|do unknown-bare-word"
                assert= true $ .err? $ edn:parse "|do 1e400"
                assert= true $ .err? $ edn:parse "|{} :a"
                assert= true $ .err? $ edn:parse "|%{} 'Point (:x 1)"
                assert= true $ .err? $ &edn:parse-pure "|do 1e400"
                assert= true $ .err? $ &edn:parse-pure "|("
                assert= true $ .err? $ &edn:parse-pure "|[]\t1"
                assert= true $ .err? $ edn:parse "|[]\t1"
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |stage22-edn-value-nested-roundtrip-and-errors)
              :code $ quote $ let
                  nested $ EdnValue :map $ {}
                      EdnValue :tag |meta
                      EdnValue :map $ {}
                          EdnValue :tag |kind
                          EdnValue :tag |nested
                        (EdnValue :tag |count) (EdnValue :number 3)
                    (EdnValue :tag |items)
                      EdnValue :list $ [] (EdnValue :string |alpha) (EdnValue :bool true) (EdnValue :nil)
                    (EdnValue :tag |labels)
                      EdnValue :set $ #{} (EdnValue :tag |v1) (EdnValue :symbol |s1)
                assert-type nested EdnValue
                assert= (Result :ok nested)
                  edn:parse $ .to-edn nested
                assert= (Result :ok nested)
                  edn:parse $ edn:format nested
                assert= true $ .err? $ edn:parse "|{} :odd"
                assert= true $ .err? $ edn:parse "|do 1e500"
              :tags $ #{} :core :stage22 :unit
        'EdnValueOps $ %{} 'CodeEntry
          :doc "|Internal method contract for closed EdnValue formatting."
          :code $ quote $ deftrait EdnValueOps
            .to-edn $ Fn EdnValue $ -> String
          :schema $ quote Trait
          :tags $ #{} :internal :trait
        'EdnValueOpsImpl $ %{} 'CodeEntry (:doc "|Internal EdnValue method implementation.")
          :code $ quote $ defimpl EdnValue EdnValueOps (.to-edn edn:format)
          :schema $ quote Impl
          :tags $ #{} :internal :trait-impl
        'EmptyCheck $ %{} 'CodeEntry
          :doc "|判断接收者是否为空的能力，.empty? 返回 Bool。用于前缀函数 empty?；内建实现覆盖 List、Map、Set、String、Tuple、Struct 与 Enum。与创建同类型空值的 Emptyable（.empty）区分，Number 不实现 EmptyCheck。"
          :code $ quote $ deftrait EmptyCheck
            .empty? $ Fn Self $ -> Bool
          :schema $ quote Trait
          :tags $ #{} :trait
        'Emptyable $ %{} 'CodeEntry
          :doc "|产生与接收者保持同一类型的空值。Self 是方法自身声明的接收者泛型，不是新语法；泛型函数通过 Emptyable 约束调用 .empty。内建实现覆盖 Number、String、List、Map、Set。"
          :code $ quote $ deftrait Emptyable
            .empty $ Fn Self $ -> Self
          :schema $ quote Trait
          :tags $ #{} :trait
        'Eq $ %{} 'CodeEntry (:doc "|Core trait: Eq")
          :code $ quote $ deftrait Eq
            .eq? $ Fn Self Self $ -> Bool
          :schema $ quote Trait
          :tags $ #{} :trait
        'FfiResponse $ %{} 'CodeEntry
          :doc "|Nominal wrapper for an exactly-once native async response capability."
          :code $ quote $ def FfiResponse
            defstruct FfiResponse (:raw NativeAsyncCapability) (:impls FfiResponseOps)
          :schema $ quote StructDef
          :tags $ #{} :core :data :ffi :native-ffi
        'FfiResponseOps $ %{} 'CodeEntry
          :doc "|Internal method contract for native async response capabilities."
          :code $ quote $ deftrait FfiResponseOps
            .resolve! $ Fn FfiResponse T (-> Unit) (:generics T)
            .reject! $ Fn FfiResponse T (-> Unit) (:generics T)
          :schema $ quote Trait
          :tags $ #{} :internal :native-ffi :trait
        'FfiResponseOpsImpl $ %{} 'CodeEntry
          :doc "|Internal implementation of native async response methods."
          :code $ quote $ defimpl FfiResponse FfiResponseOps (.resolve! ffi-response:resolve) (.reject! ffi-response:reject)
          :schema $ quote Impl
          :tags $ #{} :internal :native-ffi :trait-impl
        'FfiTask $ %{} 'CodeEntry
          :doc "|Nominal wrapper for a cancellable native async task capability."
          :code $ quote $ def FfiTask
            defstruct FfiTask (:raw NativeAsyncCapability) (:impls FfiTaskOps)
          :schema $ quote StructDef
          :tags $ #{} :core :data :ffi :native-ffi
        'FfiTaskOps $ %{} 'CodeEntry
          :doc "|Internal method contract for native async task capabilities."
          :code $ quote $ deftrait FfiTaskOps
            .cancel! $ Fn FfiTask $ -> Unit
            .cancel-with! $ Fn FfiTask T (-> Unit) (:generics T)
          :schema $ quote Trait
          :tags $ #{} :internal :native-ffi :trait
        'FfiTaskOpsImpl $ %{} 'CodeEntry
          :doc "|Internal implementation of native async task methods."
          :code $ quote $ defimpl FfiTask FfiTaskOps (.cancel! ffi-task:cancel) (.cancel-with! ffi-task:cancel-with)
          :schema $ quote Impl
          :tags $ #{} :internal :native-ffi :trait-impl
        'Filterable $ %{} 'CodeEntry
          :doc "|可按谓词过滤的集合能力（关联类型 Item 与 Output）。支持 .filter；内建实现覆盖 List<T>（Item = T、Output = List T）、Set<T>（Item = T、Output = Set T）、Map<K, V>（Item = Tuple K V、Output = Map K V）以及同质 Tuple（Output = List T）。"
          :code $ quote $ deftrait Filterable (:types Item Output)
            .filter $ Fn Self
              Fn Self::Item (-> Bool) (:features :pass)
              -> Self::Output
          :schema $ quote Trait
          :tags $ #{} :trait
          :tests $ [] $ %{} 'TestEntry (:name |generic-filterable-bounds-list-set-map)
            :code $ quote $ let
                keep-matching $ fn (coll pred)
                  fn-type $ Fn T
                    Fn T::Item (-> Bool) (:features :pass)
                    -> T::Output
                    :generics T
                    :where $ T Filterable
                  filter coll pred
                nums $ [] 1 2 3 4
                tags $ #{} :a :b :c
                scores $ {} (:alice 90) (:bob 60)
              assert= ([] 2 4)
                keep-matching nums $ fn (n)
                  = 0 $ .rem n 2
              assert= (#{} :b)
                keep-matching tags $ fn (t) (= t :b)
              assert=
                {} $ :alice 90
                keep-matching scores $ fn (entry)
                  let[] (k v) entry $ > v 80
            :tags $ #{} :core :unit
        'FsPath $ %{} 'CodeEntry
          :doc "|Nominal UTF-8 host filesystem path. Construct with fs:path; file effects are exposed on FsPath rather than String."
          :code $ quote $ def FsPath
            defstruct FsPath (:value String) (:impls FsPathOps)
          :schema $ quote StructDef
          :tags $ #{} :core :data :wasi
        'FsPathOps $ %{} 'CodeEntry (:doc "|Internal method contract for FsPath values.")
          :code $ quote $ deftrait FsPathOps
            .exists? $ Fn FsPath (-> Bool) (:features :io)
            .read-bytes $ Fn FsPath
              -> $ Result Buffer String
              :features :io
            .write-bytes! $ Fn FsPath Buffer
              -> $ Result Unit String
              :features :io
            .read-text $ Fn FsPath $ -> (Result String String)
            .write-text! $ Fn FsPath String $ -> (Result Unit String)
            .create-dir-all! $ Fn FsPath
              -> $ Result Unit String
              :features :io
            .remove-file! $ Fn FsPath
              -> $ Result Unit String
              :features :io
            .rename! $ Fn FsPath FsPath
              -> $ Result Unit String
              :features :io
            .read-dir $ Fn FsPath $ ->
              Result (List FsPath) String
            .walk-dir $ Fn FsPath $ ->
              Result (List FsPath) String
            .to-string $ Fn FsPath $ -> String
          :schema $ quote Trait
          :tags $ #{} :internal :trait :wasi
        'FsPathOpsImpl $ %{} 'CodeEntry (:doc "|Internal FsPath method implementation.")
          :code $ quote $ defimpl FsPath FsPathOps (.exists? fs-path:exists?) (.read-bytes fs-path:read-bytes) (.write-bytes! fs-path:write-bytes) (.read-text fs-path:read-text) (.write-text! fs-path:write-text) (.create-dir-all! fs-path:create-dir-all) (.remove-file! fs-path:remove-file) (.rename! fs-path:rename) (.read-dir fs-path:read-dir) (.walk-dir fs-path:walk-dir) (.to-string fs-path:to-string)
          :schema $ quote Impl
          :tags $ #{} :internal :trait-impl :wasi
        'Hash $ %{} 'CodeEntry
          :doc "|Core trait: Hash. Value-equality types implement .hash returning Number consistent with Eq."
          :code $ quote $ deftrait Hash
            .hash $ Fn Self $ -> Number
          :schema $ quote Trait
          :tags $ #{} :trait
          :tests $ []
            %{} 'TestEntry (:name |hashes-values-consistently-across-types)
              :code $ quote $ let
                  o1 $ Some 1
                  o2 $ Some 1
                  o3 $ Some 2
                assert= (hash 42) (.hash 42)
                assert= (hash |hello) (.hash |hello)
                assert= (hash :ready) (.hash :ready)
                assert= (hash true) (.hash true)
                assert= (hash nil) (.hash nil)
                assert= (hash &unit) (.hash &unit)
                assert=
                  hash $ [] 1 2
                  .hash $ [] 1 2
                assert=
                  hash $ {} $ :a 1
                  .hash $ {} $ :a 1
                assert=
                  hash $ #{} 1 2
                  .hash $ #{} 1 2
                assert= (hash o1) (hash o2)
                assert= false $ = (hash o1) (hash o3)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |hashes-closed-defunion-values)
              :code $ quote $ let
                  hash-of $ fn (v)
                    fn-type $ Fn T (-> Number) (:generics T)
                      :where $ T Hash
                    v .hash
                  hash-node $ fn (node)
                    fn-type $ Fn CirruNode $ -> Number
                    hash node
                  t $ Result :ok |a
                  r1 $ Result :ok |ok
                  r2 $ Result :ok |ok
                assert=
                  hash-of $ Some 1
                  hash $ Some 1
                assert= (hash t) (.hash t)
                assert= (hash r1) (hash r2)
                assert= (hash-node |leaf) (hash |leaf)
                assert=
                  hash-node $ [] |fn $ [] |x
                  hash $ [] |fn $ [] |x
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |dyn-hash-dispatches-heterogeneous-values)
              :code $ quote $ let
                  xs $ assert-type
                    [] (dyn:box 42 Hash) (dyn:box 16384 Hash) (dyn:box |hello Hash) (dyn:box :ready Hash) (dyn:box true Hash) (dyn:box nil Hash) (dyn:box &unit Hash)
                      dyn:box ([] 1 2) Hash
                      dyn:box (Some 7) Hash
                      dyn:box (JsonValue :number 9) Hash
                    List $ Dyn Hash
                  hashes $ map xs $ fn (item) (.hash item)
                  expected $ [] (hash 42) (hash 16384) (hash |hello) (hash :ready) (hash true) (hash nil) (hash &unit)
                    hash $ [] 1 2
                    hash $ Some 7
                    hash $ JsonValue :number 9
                assert= expected hashes
                assert= (hash 16384)
                  &trait-call Hash :hash $ &list:nth xs 1
              :tags $ #{} :core :unit
        'HttpBody $ %{} 'CodeEntry
          :doc "|Nominal HTTP message body: :empty, :text String, or :bytes Buffer."
          :code $ quote $ defenum HttpBody (:empty) (:text String) (:bytes Buffer)
          :schema $ quote EnumDef
          :tags $ #{} :core :data
          :tests $ []
            %{} 'TestEntry (:name |constructs-and-matches-variants)
              :code $ quote $ do
                assert= :empty $ match (HttpBody :empty)
                  (:empty) :empty
                  _ :other
                assert= |hi $ match (HttpBody :text |hi)
                  (:text s) s
                  _ |
                assert= (&buffer 1 2)
                  match
                    HttpBody :bytes $ &buffer 1 2
                    (:bytes b) b
                    _ $ &buffer
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |constructs-and-matches-empty-and-text)
              :code $ quote $ do
                let
                    empty-body $ HttpBody :empty
                    text-body $ HttpBody :text |hello
                  assert= |empty $ match empty-body
                    (:empty) |empty
                    (:text s) s
                    (:bytes _b) |bytes
                  assert= |hello $ match text-body
                    (:empty) |empty
                    (:text s) s
                    (:bytes _b) |bytes
              :tags $ #{} :core :unit
        'HttpHeader $ %{} 'CodeEntry
          :doc "|Nominal HTTP header entry with UTF-8 field name and value."
          :code $ quote $ defstruct HttpHeader (:name String) (:value String)
          :schema $ quote StructDef
          :tags $ #{} :core :data
          :tests $ [] $ %{} 'TestEntry (:name |constructs-and-reads-fields)
            :code $ quote $ let
                h $ HttpHeader :name |content-type :value |application/json
              assert= |content-type $ :name h
              assert= |application/json $ :value h
            :tags $ #{} :core :unit
        'HttpMethod $ %{} 'CodeEntry
          :doc "|Nominal HTTP request method corresponding to wasi:http/types.method."
          :code $ quote $ defenum HttpMethod (:get) (:head) (:post) (:put) (:delete) (:connect) (:options) (:trace) (:patch) (:other String)
          :schema $ quote EnumDef
          :tags $ #{} :core :data
          :tests $ [] $ %{} 'TestEntry (:name |matches-standard-and-custom-methods)
            :code $ quote $ do
              assert= :get $ match (HttpMethod :get)
                (:get) :get
                _ :other
              assert= |PURGE $ match (HttpMethod :other |PURGE)
                (:other s) s
                _ |
            :tags $ #{} :core :unit
        'HttpRequest $ %{} 'CodeEntry
          :doc "|Nominal incoming HTTP request passed to WASI HTTP handlers."
          :code $ quote $ defstruct HttpRequest (:method HttpMethod) (:path String)
            :headers $ List HttpHeader
            :body HttpBody
          :schema $ quote StructDef
          :tags $ #{} :core :data
          :tests $ [] $ %{} 'TestEntry (:name |constructs-request-with-nominal-fields)
            :code $ quote $ let
                req $ HttpRequest :method (HttpMethod :post) :path |/items :headers
                  [] $ HttpHeader :name |accept :value |application/json
                  , :body $ HttpBody :text |ok
              assert= (HttpMethod :post) (:method req)
              assert= |/items $ :path req
              assert= 1 $ count $ :headers req
              assert= (HttpBody :text |ok) (:body req)
            :tags $ #{} :core :unit
        'HttpResponse $ %{} 'CodeEntry
          :doc "|Nominal outgoing HTTP response returned by WASI HTTP handlers."
          :code $ quote $ defstruct HttpResponse (:status Number)
            :headers $ List HttpHeader
            :body HttpBody
          :schema $ quote StructDef
          :tags $ #{} :core :data
          :tests $ [] $ %{} 'TestEntry (:name |constructs-response-with-nominal-fields)
            :code $ quote $ let
                resp $ HttpResponse :status 200 :headers
                  [] $ HttpHeader :name |content-type :value |text/plain
                  , :body $ HttpBody :empty
              assert= 200 $ :status resp
              assert= 1 $ count $ :headers resp
              assert= (HttpBody :empty) (:body resp)
            :tags $ #{} :core :unit
        'HttpStreamWriter $ %{} 'CodeEntry
          :doc "|单次 HTTP 流式响应写出令牌。仅由 http-stream-response! 构造并传入其同步回调，配合 http-stream-write! 或 http-stream-write-bytes! 增量刷写响应分块（如 SSE text/event-stream）；回调结束后自动失效，不可直接构造。"
          :code $ quote $ def HttpStreamWriter
            defstruct HttpStreamWriter $ :_id Int64
          :schema $ quote StructDef
          :tags $ #{} :core :data
        'Iterable $ %{} 'CodeEntry
          :doc "|可遍历集合能力（关联类型 Item）。支持 .any?、.every? 与 .each；内建实现覆盖 List<T>（Item = T）、Set<T>（Item = T）与 Map<K, V>（Item = Tuple K V）。"
          :code $ quote $ deftrait Iterable (:types Item)
            .any? $ Fn Self
              Fn Self::Item (-> Bool) (:features :pass)
              -> Bool
            .every? $ Fn Self
              Fn Self::Item (-> Bool) (:features :pass)
              -> Bool
            .each $ Fn Self
              Fn Self::Item (-> R) (:features :pass)
              -> Unit
              :generics R
          :schema $ quote Trait
          :tags $ #{} :trait
          :tests $ [] $ %{} 'TestEntry (:name |generic-iterable-bounds-list-set-map)
            :code $ quote $ let
                has-match? $ fn (coll pred)
                  fn-type $ Fn T
                    Fn T::Item (-> Bool) (:features :pass)
                    -> Bool
                    :generics T
                    :where $ T Iterable
                  any? coll pred
                all-match? $ fn (coll pred)
                  fn-type $ Fn T
                    Fn T::Item (-> Bool) (:features :pass)
                    -> Bool
                    :generics T
                    :where $ T Iterable
                  every? coll pred
                visit-all! $ fn (coll f)
                  fn-type $ Fn T
                    Fn T::Item (-> R) (:features :pass)
                    -> Unit
                    :generics T R
                    :where $ T Iterable
                  each coll f
                nums $ [] 2 4 6
                tags $ #{} :a :b
                scores $ {} (:alice 90) (:bob 75)
              assert= true $ has-match? nums $ fn (n) (> n 5)
              assert= true $ all-match? nums $ fn (n)
                = 0 $ .rem n 2
              assert= true $ has-match? tags $ fn (t) (= t :b)
              assert= false $ all-match? tags $ fn (t) (= t :a)
              assert= true $ has-match? scores $ fn (entry)
                let[] (k v) entry $ > v 80
              assert= true $ all-match? scores $ fn (entry)
                let[] (k v) entry $ > v 50
              assert= &unit $ visit-all! nums $ fn (n) (+ n 1)
            :tags $ #{} :core :unit
        'JsCallable $ %{} 'CodeEntry
          :doc "|Typed opaque JavaScript callable handle. Construct from a JavaScript host value via `js-callable` inside a `:js-ffi` adapter; validates `typeof value === \"function\"` at runtime without weakening `js-cast`."
          :code $ quote $ def JsCallable (defstruct JsCallable)
          :schema $ quote StructDef
          :tags $ #{} :core :data :interop :js-ffi
        'JsDictScalar $ %{} 'CodeEntry
          :doc "|Trait for nominal `defstruct` / `defenum` values (such as bitflags or wire enums) that encode directly to a JavaScript primitive (`Number`, `String`, or `Bool`) inside `(to-js-dict value)`. Implement `.to-js-scalar` returning `JsDictScalarValue` (`Number`, `String`, or `Bool`)."
          :code $ quote $ deftrait JsDictScalar
            .to-js-scalar $ Fn Self $ -> calcit.core/JsDictScalarValue
          :schema $ quote Trait
          :tags $ #{} :core :trait
        'JsDictScalarValue $ %{} 'CodeEntry
          :doc "|Closed untagged union of JavaScript primitive scalar values (`Number`, `String`, `Bool`) returned by `JsDictScalar/.to-js-scalar`."
          :code $ quote $ defunion JsDictScalarValue Number String Bool
          :schema $ quote UnionDef
          :tags $ #{} :core :data
        'JsString $ %{} 'CodeEntry
          :doc "|Typed JavaScript string interop boundary view. Construct from a statically known String via `js-string` inside a `:js-ffi` adapter; exposes JS `String.prototype` methods without weakening `js-cast`."
          :code $ quote $ def JsString
            defstruct JsString (:value String) (:impls JsStringOps)
          :schema $ quote StructDef
          :tags $ #{} :core :data :interop :js-ffi
        'JsStringOps $ %{} 'CodeEntry
          :doc "|Internal method contract for JsString JavaScript interop views."
          :code $ quote $ deftrait JsStringOps
            .to-upper-case $ Fn JsString $ -> String
            .to-lower-case $ Fn JsString $ -> String
            .replace $ Fn JsString String String $ -> String
            .replace-regex $ Fn JsString JsObject
              Fn String $ -> String
              -> String
            .char-code-at $ Fn JsString Number $ -> (Option Number)
          :schema $ quote Trait
          :tags $ #{} :internal :js-ffi :trait
        'JsStringOpsImpl $ %{} 'CodeEntry (:doc "|Internal JsString method implementation.")
          :code $ quote $ defimpl JsString JsStringOps (.to-upper-case js-string:to-upper-case) (.to-lower-case js-string:to-lower-case) (.replace js-string:replace) (.replace-regex js-string:replace-regex) (.char-code-at js-string:char-code-at)
          :schema $ quote Impl
          :tags $ #{} :internal :js-ffi :trait-impl
        'JsValue $ %{} 'CodeEntry
          :doc "|Opaque JavaScript host value boundary (`:js-ffi`). Wrap an untyped host boundary value via `js-value:from` or an `:ffi :js` / `defexternal` binding, then narrow without throwing via `js-value:as-string`, `js-value:as-number`, `js-value:as-bool`, `js-value:as-object`, `js-value:as-array`, `js-value:as-buffer`, `js-value:as-callable`, or `js-value:nullish?`."
          :code $ quote $ def JsValue (defstruct JsValue)
          :schema $ quote StructDef
          :tags $ #{} :core :data :interop :js-ffi
        'JsonValue $ %{} 'CodeEntry
          :doc "|Closed recursive nominal JSON value ADT across Native, JS, and WASM/WASI without Dynamic. Variants: :null, :bool Bool, :number Number, :string String, :array (List JsonValue), :object (Map String JsonValue). Use `json:parse` to parse JSON text into `Result JsonValue String`, and `.to-json` / `.to-json-pretty` (or `json:stringify` / `json:pretty`) to format."
          :code $ quote $ def JsonValue
            defenum JsonValue (:null) (:bool Bool) (:number Number) (:string String)
              :array $ List JsonValue
              :object $ Map String JsonValue
              :impls JsonValueOps
          :examples $ []
            quote $ json:parse "|{\"ok\":true,\"items\":[1,\"a\",null]}"
            quote $ .to-json $ JsonValue :array
              [] (JsonValue :number 1) (JsonValue :null)
          :schema $ quote EnumDef
          :tags $ #{} :core :data
          :tests $ []
            %{} 'TestEntry
              :name |constructs-matches-and-compares-recursive-variants
              :code $ quote $ let
                  empty-arr $ JsonValue :array $ []
                  empty-obj $ JsonValue :object $ {}
                  nested $ JsonValue :object $ {}
                    |null $ JsonValue :null
                    |flag $ JsonValue :bool true
                    |count $ JsonValue :number 42
                    |name $ JsonValue :string |calcit
                    |items $ JsonValue :array $ [] (JsonValue :number 1) (JsonValue :bool false) empty-arr empty-obj
                  describe $ fn (v)
                    fn-type $ Fn JsonValue $ -> String
                    match v
                      (:null) |null
                      (:bool b) (if b |true |false)
                      (:number n) (to-string n)
                      (:string s) s
                      (:array xs)
                        str |array: $ count xs
                      (:object m)
                        str |object: $ count m
                assert= (JsonValue :null) (JsonValue :null)
                assert= false $ = (JsonValue :null) (JsonValue :bool false)
                assert= false $ = (JsonValue :number 0) (JsonValue :bool false)
                assert= |null $ describe $ JsonValue :null
                assert= |true $ describe $ JsonValue :bool true
                assert= |42 $ describe $ JsonValue :number 42
                assert= |calcit $ describe $ JsonValue :string |calcit
                assert= |array:0 $ describe empty-arr
                assert= |object:5 $ describe nested
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |roundtrips-json-text-and-reports-syntax-errors)
              :code $ quote $ let
                  sample "|{\"a\":1,\"b\":[true,false,null,\"hi\\n\\\"q\\\"\"],\"c\":{}}"
                  parsed $ json:parse sample
                  expected $ JsonValue :object $ {}
                    |a $ JsonValue :number 1
                    |b $ JsonValue :array $ [] (JsonValue :bool true) (JsonValue :bool false) (JsonValue :null) (JsonValue :string "|hi\n\"q\"")
                    |c $ JsonValue :object $ {}
                assert-type parsed $ Result JsonValue String
                assert= (Result :ok expected) parsed
                match parsed
                  (:ok v)
                    do
                      assert= (Result :ok expected)
                        json:parse $ .to-json v
                      assert= (Result :ok expected)
                        json:parse $ .to-json-pretty v
                      assert= (Result :ok expected)
                        json:parse $ json:stringify v
                      assert= (Result :ok expected)
                        json:parse $ json:pretty v
                  (:err msg) (raise msg)
                assert= true $ .err? $ json:parse |{
                assert= true $ .err? $ json:parse "|[1, 2"
                assert= true $ .err? $ json:parse |
                assert= true $ .err? $ json:parse "|1 2"
              :tags $ #{} :core :unit
            %{} 'TestEntry
              :name |formats-compact-and-pretty-json-deterministically
              :code $ quote $ do
                assert= |null $ .to-json $ JsonValue :null
                assert= |true $ .to-json $ JsonValue :bool true
                assert= |false $ .to-json $ JsonValue :bool false
                assert= |42 $ .to-json $ JsonValue :number 42
                assert= |1.5 $ .to-json $ JsonValue :number 1.5
                assert= "|\"hello\\nworld\"" $ .to-json $ JsonValue :string "|hello\nworld"
                assert= |[] $ .to-json $ JsonValue :array ([])
                assert= |{} $ .to-json $ JsonValue :object ({})
                assert= |[1,true,null] $ .to-json $ JsonValue :array
                  [] (JsonValue :number 1) (JsonValue :bool true) (JsonValue :null)
                assert= "|{\"k\":1}" $ .to-json $ JsonValue :object
                  {} $ |k $ JsonValue :number 1
                assert= "|{\n  \"k\": [\n    1,\n    \"x\"\n  ]\n}" $ .to-json-pretty $ JsonValue :object
                  {} $ |k $ JsonValue :array
                    [] (JsonValue :number 1) (JsonValue :string |x)
              :tags $ #{} :core :unit
            %{} 'TestEntry
              :name |handles-duplicate-keys-arbitrary-keys-unicode-and-overflow
              :code $ quote $ do
                assert=
                  Result :ok $ JsonValue :object $ {}
                    |dup $ JsonValue :number 2
                  json:parse "|{\"dup\":1,\"dup\":2}"
                assert=
                  Result :ok $ JsonValue :object $ {}
                    "|unseen dynamic key 中文" $ JsonValue :string "|中文😀"
                  json:parse "|{\"unseen dynamic key \\u4e2d\\u6587\":\"\\u4e2d\\u6587\\uD83D\\uDE00\"}"
                assert=
                  Result :ok $ JsonValue :array $ [] (JsonValue :number -0.25) (JsonValue :number 1e-5) (JsonValue :number 1000000)
                  json:parse "|[-0.25, 1e-5, 1e6]"
                assert= true $ .err? $ json:parse |1e400
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |stage22-json-value-nested-roundtrip-and-errors)
              :code $ quote $ let
                  nested $ JsonValue :object $ {}
                    |meta $ JsonValue :object $ {}
                      |kind $ JsonValue :string |nested
                      |count $ JsonValue :number 3
                    |items $ JsonValue :array $ [] (JsonValue :string |alpha) (JsonValue :bool true) (JsonValue :null)
                    |empty $ JsonValue :array $ []
                assert-type nested JsonValue
                assert= (Result :ok nested)
                  json:parse $ .to-json nested
                assert= (Result :ok nested)
                  json:parse $ .to-json-pretty nested
                assert= true $ .err? $ json:parse "|{\"unterminated\":"
                assert= true $ .err? $ json:parse "|[1, 2,]"
              :tags $ #{} :core :stage22 :unit
        'JsonValueOps $ %{} 'CodeEntry
          :doc "|Internal method contract for closed JsonValue formatting."
          :code $ quote $ deftrait JsonValueOps
            .to-json $ Fn JsonValue $ -> String
            .to-json-pretty $ Fn JsonValue $ -> String
          :schema $ quote Trait
          :tags $ #{} :internal :trait
        'JsonValueOpsImpl $ %{} 'CodeEntry (:doc "|Internal JsonValue method implementation.")
          :code $ quote $ defimpl JsonValue JsonValueOps (.to-json json:stringify) (.to-json-pretty json:pretty)
          :schema $ quote Impl
          :tags $ #{} :internal :trait-impl
        'Len $ %{} 'CodeEntry (:doc "|Core trait: Len")
          :code $ quote $ deftrait Len
            .len $ Fn Self $ -> Number
          :schema $ quote Trait
          :tags $ #{} :trait
        'ListDestruct $ %{} 'CodeEntry
          :doc "|Nominal result of destruct-list: none, or a head element with the remaining list."
          :code $ quote $ defenum ListDestruct (:generics T)
            :some T $ List T
            :none
          :schema $ quote EnumDef
          :tags $ #{} :data
        'Lookup $ %{} 'CodeEntry
          :doc "|按键或索引查询值的能力（关联类型 Key 与 Value）。.get 接收 Self::Key 并返回 Option<Self::Value>。内建实现覆盖 Map、List、String 与 Enum。"
          :code $ quote $ deftrait Lookup (:types Key Value)
            .get $ Fn Self Self::Key $ -> (calcit.core/Option Self::Value)
          :schema $ quote Trait
          :tags $ #{} :trait
          :tests $ [] $ %{} 'TestEntry (:name |generic-lookup-bounds-map-list-string)
            :code $ quote $ let
                fetch $ fn (coll k)
                  fn-type $ Fn T T::Key
                    -> $ Option T::Value
                    :generics T
                    :where $ T Lookup
                  .get coll k
                scores $ {} (:alice 95) (:bob 80)
                nums $ [] 4 8 15
                word |calcit
                r-map $ fetch scores :alice
                r-list $ fetch nums 2
                r-str $ fetch word 0
              assert-type r-map $ Option Number
              assert-type r-list $ Option Number
              assert-type r-str $ Option String
              assert= (Some 95) r-map
              assert= None $ fetch scores :missing
              assert= (Some 15) r-list
              assert= None $ fetch nums 9
              assert= (Some |c) r-str
            :tags $ #{} :core :unit
        'MapDestruct $ %{} 'CodeEntry
          :doc "|Nominal result of destruct-map: none, or a key, value, and remaining map."
          :code $ quote $ defenum MapDestruct (:generics K V)
            :some K V $ Map K V
            :none
          :schema $ quote EnumDef
          :tags $ #{} :data
        'MapEntry $ %{} 'CodeEntry
          :doc "|保留键和值各自类型的具名 Map 条目，可用于排序和索引映射；不改变旧的 &map:to-list 返回值。"
          :code $ quote $ defstruct MapEntry (:generics K V) (:key K) (:value V)
          :schema $ quote StructDef
          :tags $ #{} :data
        'MapEntryDecision $ %{} 'CodeEntry
          :doc "|Typed decision returned by filter-map-kv: :keep supplies the output key/value and :drop omits the input entry."
          :code $ quote $ def MapEntryDecision
            defenum MapEntryDecision (:generics K V) (:keep K V) (:drop)
          :schema $ quote EnumDef
          :tags $ #{} :data
        'Mappable $ %{} 'CodeEntry (:doc "|Core trait: Mappable")
          :code $ quote $ deftrait Mappable
            :types Item $ Mapped B
            .map $ Fn Self
              Fn Self::Item (-> B) (:features :pass)
              -> $ Self::Mapped B
              :generics B
          :schema $ quote Trait
          :tags $ #{} :trait
        'Multiply $ %{} 'CodeEntry (:doc "|Core trait: Multiply")
          :code $ quote $ deftrait Multiply
            .multiply $ Fn Self Self $ -> Self
          :schema $ quote Trait
          :tags $ #{} :trait
        'NativeAsyncCapability $ %{} 'CodeEntry
          :doc "|Opaque host-issued native async capability handle (`:native-ffi`). Issued by the native async FFI host runtime (e.g. `&call-dylib-edn-fn` task handles and response callbacks) and sealed into `FfiTask` / `FfiResponse` via `ffi:task` / `ffi:response`; cannot be constructed directly in Calcit code."
          :code $ quote $ def NativeAsyncCapability (defstruct NativeAsyncCapability)
          :schema $ quote StructDef
          :tags $ #{} :core :data :ffi :native-ffi
        'None $ %{} 'CodeEntry
          :doc "|Shorthand for `Option :none`, the empty nominal Option<T>. A bare `None` is rewritten to `Option :none` during preprocessing, so it takes T from the expected type like the long form."
          :code $ quote $ def None None
          :examples $ [] $ quote (assert= None None)
          :schema $ quote $ Option Never
          :tags $ #{} :data
          :tests $ [] $ %{} 'TestEntry (:name |accepts-distinct-expected-option-types)
            :code $ quote $ let
                missing-number $ fn ()
                  fn-type $ Fn $ -> (Option Number)
                  , None
                missing-text $ fn ()
                  fn-type $ Fn $ -> (Option String)
                  , calcit.core/None
              assert= 42 $ .unwrap-or (missing-number) 42
              assert= |fallback $ .unwrap-or (missing-text) |fallback
            :tags $ #{} :core :unit
        'Option $ %{} 'CodeEntry
          :doc "|Calcit 泛型 Option<T> 的 nominal Enum 定义：用作公开 schema，也可直接调用 Option :some value 或 Option :none 构造值；已知接收者上优先使用 .method。"
          :code $ quote $ def Option
            defenum Option (:generics T) (:some T) (:none) (:impls Mappable OptionOps)
          :schema $ quote EnumDef
          :tags $ #{} :data
          :tests $ []
            %{} 'TestEntry (:name |matches-payloads-and-rejects-arity-mismatch)
              :code $ quote $ do
                assert= 1 $ match (Some 1)
                  (:some x) x
                  (:none) 0
                assert= 0 $ match None
                  (:some x) x
                  (:none) 0
                assert= :a-one $ match (:: :a 1)
                  (:a x) :a-one
                  (:b x y) :b-two
                  _ :no-match
                assert= :no-match $ match (:: :a 1 2)
                  (:a x) :a-one
                  (:b x y) :b-two
                  _ :no-match
              :tags $ #{} :core :unit
            %{} 'TestEntry (:expect-trap |boom) (:name |direct-construction-preserves-value-and-failure)
              :code $ quote $ do
                assert= (Some 3) (Some 3)
                assert= None None
                assert= 3 $ .unwrap $ Some 3
                Some $ raise |boom
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |direct-construction-preserves-value)
              :code $ quote $ do
                assert= (Some 3) (Some 3)
                assert= None None
                assert= 3 $ .unwrap $ Some 3
                assert= 0 $ .unwrap-or None 0
              :tags $ #{} :core :unit
            %{} 'TestEntry (:expect-trap true) (:name |unwrap-none-traps)
              :code $ quote $ .unwrap
                assert-type None $ Option Number
              :tags $ #{} :core :unit
        'OptionMappableImpl $ %{} 'CodeEntry (:doc "|Trait impl for Mappable on Option")
          :code $ quote $ defimpl Option Mappable
            :types (Item T)
              (Mapped B) (Option B)
            .map option:map
          :schema $ quote Impl
          :tags $ #{} :trait-impl
        'OptionOps $ %{} 'CodeEntry (:doc "|Internal method contract for Option values.")
          :code $ quote $ deftrait OptionOps
            .some? $ Fn (Option T) (-> Bool) (:generics T)
            .none? $ Fn (Option T) (-> Bool) (:generics T)
            .unwrap $ Fn (Option T) (-> T) (:generics T)
            .unwrap-or $ Fn (Option T) T (-> T) (:generics T)
            .unwrap-or-else $ Fn (Option T)
              Fn (-> T) (:features :pass)
              -> T
              :generics T
            .and-then $ Fn (Option T)
              Fn T $ -> $ Option U
              -> $ Option U
              :generics T U
            .or $ Fn (Option T) (Option T)
              -> $ Option T
              :generics T
            .or-else $ Fn (Option T)
              Fn $ -> $ Option T
              -> $ Option T
              :generics T
            .filter $ Fn (Option T)
              Fn T (-> Bool) (:features :pass)
              -> $ Option T
              :generics T
            .zip $ Fn (Option T) (Option U)
              -> $ Option $ Tuple T U
              :generics T U
            .ok-or $ Fn (Option T) E
              -> $ Result T E
              :generics T E
            .ok-or-else $ Fn (Option T)
              Fn (-> E) (:features :pass)
              -> $ Result T E
              :generics T E
            .fold $ Fn (Option T)
              Fn $ -> U
              Fn T $ -> U
              -> U
              :generics T U
            .flatten $ Fn
              Option $ Option T
              -> $ Option T
              :generics T
          :schema $ quote Trait
          :tags $ #{} :internal :trait
        'OptionOpsImpl $ %{} 'CodeEntry (:doc "|Internal Option method implementation.")
          :code $ quote $ defimpl Option OptionOps (.some? option:some?) (.none? option:none?) (.unwrap option:unwrap) (.unwrap-or option:unwrap-or) (.unwrap-or-else option:unwrap-or-else) (.and-then option:and-then) (.or option:or) (.or-else option:or-else) (.filter option:filter) (.zip option:zip) (.ok-or option:ok-or) (.ok-or-else option:ok-or-else) (.fold option:fold) (.flatten option:flatten)
          :schema $ quote Impl
          :tags $ #{} :internal :trait-impl
        'PathError $ %{} 'CodeEntry
          :doc "|get-in 的失败值：:missing 表示路径不存在或遍历中遇到 nil；:shape 携带说明，表示中间值不是可遍历的集合。"
          :code $ quote $ def PathError
            defenum PathError (:missing) (:shape String)
          :schema $ quote EnumDef
          :tags $ #{} :data
          :tests $ [] $ %{} 'TestEntry (:name |distinguishes-missing-from-shape)
            :code $ quote $ do
              assert= (PathError :missing) (PathError :missing)
              assert= false $ = (PathError :missing) (PathError :shape |x)
            :tags $ #{} :core :unit
        'ReadableByteStream $ %{} 'CodeEntry
          :doc "|Component Model 只读字节流标记类型。仅允许作为 async defwasm-export 的唯一直接参数；值由主机拥有，Calcit 代码不能构造、复制或访问原始句柄。"
          :code $ quote $ def ReadableByteStream (defstruct ReadableByteStream)
          :schema $ quote StructDef
          :tags $ #{} :data :internal :wasi
        'Result $ %{} 'CodeEntry
          :doc "|Calcit 泛型 Result<T,E> 的 nominal Enum 定义：用作公开 schema，也可直接调用 Result :ok value 或 Result :err error 构造值；已知接收者上优先使用 .method。"
          :code $ quote $ def Result
            defenum Result (:generics T E) (:ok T) (:err E) (:impls Mappable ResultOps)
          :schema $ quote EnumDef
          :tags $ #{} :data
          :tests $ []
            %{} 'TestEntry (:expect-trap |boom) (:name |direct-construction-preserves-value-and-failure)
              :code $ quote $ do
                assert= 3 $ .unwrap-or (Result :ok 3) 0
                assert= 0 $ .unwrap-or (Result :err |bad) 0
                Result :ok $ raise |boom
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |constructor-branch-evidence)
              :code $ quote $ let
                  project $ fn (input)
                    fn-type $ Fn (Result Number String)
                      -> $ Result Number String
                    match input
                      (:ok value) (Result :ok value)
                      (:err reason) (Result :err reason)
                  choose $ fn (flag)
                    fn-type $ Fn Bool $ -> (Result Number String)
                    if flag (Result :ok 1) (Result :err |failed)
                assert= (Result :ok 1)
                  project $ Result :ok 1
                assert= (Result :err |failed)
                  project $ Result :err |failed
                assert= (Result :ok 1) (choose true)
                assert= (Result :err |failed) (choose false)
              :tags $ #{} :nominal-branch-proof :unit
            %{} 'TestEntry (:name |combinators-and-error-pipeline)
              :code $ quote $ let
                  ok $ assert-type (Result :ok 3) (Result Number String)
                  err $ assert-type (Result :err |bad) (Result Number String)
                  parse-positive $ fn (raw)
                    fn-type $ Fn String $ -> (Result Number String)
                    -> (parse-float raw)
                      .and-then $ fn (n)
                        if (> n 0) (Result :ok n) (Result :err |non-positive)
                      .map $ fn (n) (* n 10)
                      .map-err $ fn (msg) (str "|invalid: " msg)
                assert= true $ .ok? ok
                assert= false $ .err? ok
                assert= false $ .ok? err
                assert= true $ .err? err
                assert= 3 $ .unwrap-or ok 0
                assert= 0 $ .unwrap-or err 0
                assert= (Result :ok 25) (parse-positive |2.5)
                assert= (Result :err "|invalid: non-positive") (parse-positive |-1)
                assert= true $ .err? $ parse-positive |bad
                assert= (Result :ok 99)
                  .or-else (parse-positive |bad)
                    fn () $ Result :ok 99
              :tags $ #{} :core :unit
        'ResultMappableImpl $ %{} 'CodeEntry (:doc "|Trait impl for Mappable on Result")
          :code $ quote $ defimpl Result Mappable
            :types (Item T)
              (Mapped B) (Result B E)
            .map result:map
          :schema $ quote Impl
          :tags $ #{} :trait-impl
        'ResultOps $ %{} 'CodeEntry (:doc "|Internal method contract for Result values.")
          :code $ quote $ deftrait ResultOps
            .ok? $ Fn (Result T E) (-> Bool) (:generics T E)
            .err? $ Fn (Result T E) (-> Bool) (:generics T E)
            .ok $ Fn (Result T E)
              -> $ Option T
              :generics T E
            .err $ Fn (Result T E)
              -> $ Option E
              :generics T E
            .unwrap $ Fn (Result T E) (-> T) (:generics T E)
            .unwrap-err $ Fn (Result T E) (-> E) (:generics T E)
            .unwrap-or $ Fn (Result T E) T (-> T) (:generics T E)
            .unwrap-or-else $ Fn (Result T E)
              Fn E (-> T) (:features :pass)
              -> T
              :generics T E
            .and-then $ Fn (Result T E)
              Fn T $ -> $ Result U E
              -> $ Result U E
              :generics T U E
            .map-err $ Fn (Result T E)
              Fn E $ -> F
              -> $ Result T F
              :generics T E F
            .or $ Fn (Result T E) (Result T F)
              -> $ Result T F
              :generics T E F
            .or-else $ Fn (Result T E)
              Fn $ -> $ Result T E
              -> $ Result T E
              :generics T E
            .fold $ Fn (Result T E)
              Fn E (-> U) (:features :pass)
              Fn T (-> U) (:features :pass)
              -> U
              :generics T E U
            .flatten $ Fn
              Result (Result T E) E
              -> $ Result T E
              :generics T E
          :schema $ quote Trait
          :tags $ #{} :internal :trait
        'ResultOpsImpl $ %{} 'CodeEntry (:doc "|Internal Result method implementation.")
          :code $ quote $ defimpl Result ResultOps (.ok? result:ok?) (.err? result:err?) (.ok result:ok) (.err result:err) (.unwrap result:unwrap) (.unwrap-err result:unwrap-err) (.unwrap-or result:unwrap-or) (.unwrap-or-else result:unwrap-or-else) (.and-then result:and-then) (.map-err result:map-err) (.or result:or) (.or-else result:or-else) (.fold result:fold) (.flatten result:flatten)
          :schema $ quote Impl
          :tags $ #{} :internal :trait-impl
        'RuntimeMapMeta $ %{} 'CodeEntry
          :code $ quote $ defstruct RuntimeMapMeta (:kind Tag)
          :schema $ quote Struct
        'RuntimeMapResponse $ %{} 'CodeEntry
          :doc "|Internal codec fixture struct for encode-map-as/decode-map-as tests. Payload type T is parameterized so typed responses preserve their wire map shape without a Dynamic field."
          :code $ quote $ defstruct RuntimeMapResponse (:generics T) (:code Number)
            :message $ Option String
            :body T
            :meta $ Option RuntimeMapMeta
          :schema $ quote Struct
          :tags $ #{} :data :internal
        'Searchable $ %{} 'CodeEntry
          :doc "|可按值/子串检索包含关系的能力（关联类型 Member）。支持 .includes?；内建实现覆盖 List<T>（Member = T）、Set<T>（Member = T）、Map<K, V>（Member = V）与 String（Member = String）。"
          :code $ quote $ deftrait Searchable (:types Member)
            .includes? $ Fn Self Self::Member $ -> Bool
          :schema $ quote Trait
          :tags $ #{} :trait
          :tests $ [] $ %{} 'TestEntry (:name |generic-searchable-bounds-list-set-map-string)
            :code $ quote $ let
                has-value? $ fn (coll target)
                  fn-type $ Fn T T::Member (-> Bool) (:generics T)
                    :where $ T Searchable
                  includes? coll target
              assert= true $ has-value? ([] 10 20 30) 20
              assert= false $ has-value? ([] 10 20 30) 99
              assert= true $ has-value? (#{} :a :b) :b
              assert= true $ has-value?
                {} (:alice 90) (:bob 60)
                , 90
              assert= false $ has-value?
                {} (:alice 90) (:bob 60)
                , 50
              assert= true $ has-value? |hello-world |world
              assert= false $ has-value? |hello-world |xyz
            :tags $ #{} :core :unit
        'Sequence $ %{} 'CodeEntry
          :doc "|有序序列访问能力（关联类型 Item）。支持 .first、.last 与按 Number 索引的 .nth，均返回 Option<Self::Item>。内建实现覆盖 List、String 与 Enum。"
          :code $ quote $ deftrait Sequence (:types Item)
            .first $ Fn Self $ -> (calcit.core/Option Self::Item)
            .last $ Fn Self $ -> (calcit.core/Option Self::Item)
            .nth $ Fn Self Number $ -> (calcit.core/Option Self::Item)
          :schema $ quote Trait
          :tags $ #{} :trait
          :tests $ [] $ %{} 'TestEntry (:name |generic-sequence-bounds-list-and-string)
            :code $ quote $ let
                head-of $ fn (seq)
                  fn-type $ Fn T
                    -> $ Option T::Item
                    :generics T
                    :where $ T Sequence
                  .first seq
                tail-of $ fn (seq)
                  fn-type $ Fn T
                    -> $ Option T::Item
                    :generics T
                    :where $ T Sequence
                  .last seq
                at-index $ fn (seq idx)
                  fn-type $ Fn T Number
                    -> $ Option T::Item
                    :generics T
                    :where $ T Sequence
                  .nth seq idx
                nums $ [] 10 20 30
                word |hello
                h-num $ head-of nums
                t-num $ tail-of nums
                m-num $ at-index nums 1
                h-str $ head-of word
                t-str $ tail-of word
                m-str $ at-index word 4
              assert-type h-num $ Option Number
              assert-type t-num $ Option Number
              assert-type m-num $ Option Number
              assert-type h-str $ Option String
              assert-type t-str $ Option String
              assert-type m-str $ Option String
              assert= (Some 10) h-num
              assert= (Some 30) t-num
              assert= (Some 20) m-num
              assert= (Some |h) h-str
              assert= (Some |o) t-str
              assert= (Some |o) m-str
              assert= None $ at-index nums 9
              assert= None $ at-index word 9
            :tags $ #{} :core :unit
        'Serialize $ %{} 'CodeEntry (:doc "|Core trait: Serialize")
          :code $ quote $ deftrait Serialize
            .serialize $ Fn Self $ -> String
          :schema $ quote Trait
          :tags $ #{} :trait
        'SetDestruct $ %{} 'CodeEntry
          :doc "|Nominal result of destruct-set: none, or an element with the remaining set."
          :code $ quote $ defenum SetDestruct (:generics T)
            :some T $ Set T
            :none
          :schema $ quote EnumDef
          :tags $ #{} :data
        'Show $ %{} 'CodeEntry
          :doc "|Core trait: Show. User-facing presentation is opt-in; implement it explicitly with defimpl."
          :code $ quote $ deftrait Show
            .show $ Fn Self $ -> String
          :schema $ quote Trait
          :tags $ #{} :trait
        'Sliceable $ %{} 'CodeEntry
          :doc "|切片保持 receiver 类型的能力。slice 方法接收 receiver、Number 起点、Option<Number> 终点并返回原 receiver 类型；省略末尾 Option 自动补 none。List/String 使用内部适配器，自定义实现显式匹配 some/none，不需要 Countable。"
          :code $ quote $ deftrait Sliceable
            .slice $ Fn Self Number (Option Number) (-> Self)
          :schema $ quote Trait
          :tags $ #{} :trait
        'Some $ %{} 'CodeEntry
          :doc "|Shorthand for `Option :some value`. A call `Some x` is rewritten to `Option :some x` during preprocessing; the function value also works where a callback is expected."
          :code $ quote $ defn Some (x) (Some x)
          :examples $ [] $ quote
            assert= (Some 1) (Some 1)
          :schema $ quote $ Fn T
            -> $ Option T
            :generics T
          :tags $ #{} :data
        'StreamConsumeError $ %{} 'CodeEntry (:doc "|有界字节流消费失败。:total-limit 表示输入超过调用方声明的总字节上限。")
          :code $ quote $ def StreamConsumeError
            defenum StreamConsumeError $ :total-limit
          :schema $ quote EnumDef
          :tags $ #{} :data
        'StringDestruct $ %{} 'CodeEntry
          :doc "|Nominal result of destruct-str: none, or the first character with the remaining string."
          :code $ quote $ defenum StringDestruct (:some String String) (:none)
          :schema $ quote EnumDef
          :tags $ #{} :data
        'ToString $ %{} 'CodeEntry
          :doc "|标量转文本的类型契约；与 Show 的用户展示、Debug 的诊断表示不同。仅有明确实现的值支持 .to-string。"
          :code $ quote $ deftrait ToString
            .to-string $ Fn Self $ -> String
          :schema $ quote Trait
          :tags $ #{} :trait
          :tests $ [] $ %{} 'TestEntry
            :name |dyn-to-string-handles-scalars-equality-and-where
            :code $ quote $ let
                as-text $ fn (x)
                  fn-type $ Fn T (-> String) (:generics T)
                    :where $ T ToString
                  .to-string x
                xs $ [] (dyn:box 42 ToString) (dyn:box |ok ToString) (dyn:box true ToString) (dyn:box false ToString) (dyn:box :ready ToString)
                rendered $ map xs as-text
              assert= ([] |42 |ok |true |false |ready) rendered
              assert= true $ &= (dyn:box 42 ToString) (dyn:box 42 ToString)
              assert= false $ &= (dyn:box 1 ToString) (dyn:box true ToString)
              assert= false $ &= (dyn:box 0 ToString) (dyn:box false ToString)
              assert= "|(&dyn ToString)" $ &str $ &list:nth xs 0
              assert= :dyn-trait $ &type-of $ &list:nth xs 0
            :tags $ #{} :core :unit
        'Updatable $ %{} 'CodeEntry
          :doc "|按键或索引更新集合并返回新值的能力（关联类型 Key 与 Value，不修改原值）。.update 接收 Self::Key 与 (Fn Self::Value (-> Self::Value)) 并返回 Self。内建实现覆盖 Map、List、同质 Tuple 与 Enum。"
          :code $ quote $ deftrait Updatable (:types Key Value)
            .update $ Fn Self Self::Key
              Fn Self::Value (-> Self::Value) (:features :pass)
              -> Self
          :schema $ quote Trait
          :tags $ #{} :trait
          :tests $ [] $ %{} 'TestEntry (:name |generic-updatable-bounds-map-and-list)
            :code $ quote $ let
                bump $ fn (coll k f)
                  fn-type $ Fn T T::Key
                    Fn T::Value (-> T::Value) (:features :pass)
                    -> T
                    :generics T
                    :where $ T Updatable
                  update coll k f
                scores $ {} (:alice 10) (:bob 20)
                nums $ [] 4 8 15
                next-scores $ bump scores :alice inc
                next-nums $ bump nums 1 $ fn (n) (+ n 2)
              assert-type next-scores $ Map Tag Number
              assert-type next-nums $ List Number
              assert=
                {} (:alice 11) (:bob 20)
                , next-scores
              assert= ([] 4 10 15) next-nums
              assert= scores $ bump scores :missing inc
              assert= nums $ bump nums 9 inc
            :tags $ #{} :core :unit
        '[] $ %{} 'CodeEntry
          :doc "|internal function for creating lists\nSyntax: ([] & elements)\nParams: elements (any, variadic)\nReturns: list\nCreates new list from provided elements"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn (& T)
            -> $ List T
            :generics T
          :tags $ #{} :builtin :internal
        '\ $ %{} 'CodeEntry
          :doc "|Short anonymous function macro supporting `%` and `%2` placeholders without legacy `?` nil-injecting parameters."
          :code $ quote $ defmacro \ (& xs)
            if (&list:empty? xs) (raise "|\\ expects function body")
            if (&short-fn-has-placeholder? xs '%2)
              quasiquote $ defn %\ (% %2) ~xs
              if (&short-fn-has-placeholder? xs '%)
                quasiquote $ defn %\ (%) ~xs
                quasiquote $ defn %\ () ~xs
          :examples $ []
            quote $ assert= 3 $
              \ + 1 %
              , 2
            quote $ assert= 5 $
              \ + % %2
              , 2 3
          :schema $ quote $ Macro (& Syntax)
            -> $ Expr Fn
          :tags $ #{} :macro
          :tests $ [] $ %{} 'TestEntry (:name |emits-exact-arity-without-optional-params)
            :code $ quote $ do
              assert= 7 $
                \ + 3 4
              assert= 5 $
                \ + 2 %
                , 3
              assert= 9 $
                \ + % %2
                , 4 5
              assert=
                [] $ [] 1 2
                map
                  [] $ [] 2 1
                  \ sort % $ \ - % %2
            :tags $ #{} :core :unit
        'abs $ %{} 'CodeEntry
          :code $ quote $ defn abs (x)
            if (&< x 0) (&- 0 x) x
          :schema $ quote $ Fn Number (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |normalizes-negative-magnitude)
            :code $ quote $ assert= 4 (abs -4)
            :tags $ #{} :core :unit
        'and $ %{} 'CodeEntry
          :doc "|Logical conjunction macro for Bool expressions with left-to-right short-circuit evaluation.\nReturns true when every condition evaluates to true, false otherwise. Rejects non-Bool conditions statically and at runtime."
          :code $ quote $ defmacro and (item & xs)
            if (&list:empty? xs)
              quasiquote $ if ~item true false
              quasiquote $ if ~item
                and
                  ~ $ &list:nth xs 0
                  ~@ $ &list:rest xs
                , false
          :examples $ []
            quote $ assert= false $ and true false true
            quote $ assert= true $ and (&> 3 1) (&< 1 2)
          :schema $ quote $ Macro (Expr Bool)
            & $ Expr Bool
            -> $ Expr Bool
          :tags $ #{} :macro
          :tests $ []
            %{} 'TestEntry (:name |bool-operands-infer-bool)
              :code $ quote $ let
                  both $ and (&> 2 1) (&< 1 2) (&= 1 1)
                assert-type both Bool
                assert= true both
              :tags $ #{} :core :types :unit
            %{} 'TestEntry (:name |rejects-non-bool-operands-at-runtime)
              :code $ quote $ let
                  as-bool $ fn (v)
                    fn-type $ Fn Dynamic (-> Bool) (:features :js-ffi)
                    unsafe-coerce v Bool
                assert= true $ try
                  &let ()
                    and (as-bool 0) true
                    , false
                  fn (_e) true
                assert= true $ try
                  &let ()
                    and (as-bool nil) true
                    , false
                  fn (_e) true
                assert= true $ try
                  &let ()
                    and true $ as-bool |text
                    , false
                  fn (_e) true
                assert= true $ try
                  &let ()
                    and $ as-bool &unit
                    , false
                  fn (_e) true
              :tags $ #{} :core :truthiness :unit
            %{} 'TestEntry (:name |evaluates-bool-conjunction)
              :code $ quote $ do
                assert= true $ and true
                assert= false $ and false
                assert= true $ and (&> 10 9) (&> 10 8)
                assert= false $ and (&> 10 11) (&> 10 8)
                assert= false $ and (&> 10 9) (&> 10 11)
                assert= false $ and false $ raise |unselected
                assert= true $ and true true true
                assert= false $ and true false $ raise |unselected
              :tags $ #{} :core :truthiness :unit
            %{} 'TestEntry (:name |short-circuits-side-effects)
              :code $ quote $ let
                  effects $ ref 0
                  hit $ fn ()
                    reset! effects $ inc $ deref effects
                    , true
                  miss $ fn ()
                    reset! effects $ inc $ deref effects
                    , false
                assert= true $ and (hit) (hit)
                assert= 2 $ deref effects
                assert= false $ and (miss) (hit)
                assert= 3 $ deref effects
              :tags $ #{} :core :truthiness :unit
        'any? $ %{} 'CodeEntry
          :doc "|checks if any element in collection satisfies the predicate function, returns true on first match, short-circuits evaluation"
          :code $ quote $ defn any? (xs f) (.any? xs f)
          :examples $ []
            quote $ assert= true $ any? ([] 1 2 3 4) even?
            quote $ assert= false $ any? ([] 1 3 5 7) even?
            quote $ assert= false $ any? ([]) even?
            quote $ assert= false $ any? ([] 1 2 3)
              fn (x) (> x 10)
            quote $ assert= true $ any? ([] 5 15 25)
              fn (x) (> x 10)
          :schema $ quote $ Fn T
            Fn T::Item (-> Bool) (:features :pass)
            -> Bool
            :generics T
            :where $ T Iterable
          :tests $ []
            %{} 'TestEntry (:name |shortlists-list-members)
              :code $ quote $ assert= true
                any? ([] 1 2 3 4)
                  fn (x) (> x 3)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |short-circuits-list-set-and-map)
              :code $ quote $ let
                  calls $ ref 0
                  predicate $ fn (item)
                    reset! calls $ inc $ deref calls
                    , true
                assert= true $ any? ([] 1 2 3) predicate
                assert= 1 $ deref calls
                reset! calls 0
                assert= true $ any? (#{} 1 2 3) predicate
                assert= 1 $ deref calls
                reset! calls 0
                assert= true $ any?
                  {} (:a 1) (:b 2) (:c 3)
                  , predicate
                assert= 1 $ deref calls
                reset! calls 0
                assert= false $ any? ([]) predicate
                assert= false $ any? (#{}) predicate
                assert= false $ any? ({}) predicate
                assert= 0 $ deref calls
              :tags $ #{} :unit
        'append $ %{} 'CodeEntry
          :doc "|internal function for appending to list\nSyntax: (append list element)\nParams: list (list), element (any)\nReturns: list\nReturns new list with element added at end"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn (List T) T
            -> $ List T
            :generics T
          :tags $ #{} :builtin :internal
          :tests $ []
            %{} 'TestEntry (:name |adds-list-item-at-end)
              :code $ quote $ assert= ([] 1 2 3 4)
                append ([] 1 2 3) 4
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |method-spellings-preserve-list-semantics)
              :code $ quote $ do
                assert= ([] 1 2 3)
                  ([] 1 2) .append 3
                assert= ([] 1 2 3 4)
                  ([] 1 2) .concat $ [] 3 4
                assert= 3 $
                  [] 1 2 3
                  , .len
                assert= 2 $
                  {} (:a 1) (:b 2)
                  , .len
                assert= 2 $
                  #{} :a :b
                  , .len
                assert= 3 $ "|a😀b" .len
              :tags $ #{} :core :naming-contract :unit
            %{} 'TestEntry (:name |infers-item-type-from-empty-list)
              :code $ quote $ do
                assert= ([] 1)
                  assert-type
                    append ([]) 1
                    List Number
                assert= ([] 1)
                  assert-type
                    &list:append ([]) 1
                    List Number
              :tags $ #{} :core :unit
        'assert $ %{} 'CodeEntry
          :doc "|Assert that a Bool expression evaluates to true, raise with a message when false, and return Unit on success."
          :code $ quote $ defmacro assert (message xs)
            if
              if (string? xs)
                not $ string? message
                , false
              quasiquote $ assert ~xs ~message
              quasiquote $ &assert-then ~message ~xs &unit
          :examples $ []
            quote $ assert "|x should be positive" $ > 1 0
            quote $ assert "|list should not be empty" $ not
              empty? $ [] 1
          :schema $ quote $ Macro (Expr A) (Expr B)
            -> $ Expr Unit
            :generics A B
          :tags $ #{} :control :log :macro
          :tests $ []
            %{} 'TestEntry (:expect-trap "|unchanged false") (:name |keeps-unit-and-original-failure-text)
              :code $ quote $ do
                assert= &unit $ assert |unchanged true
                assert= &unit $ assert true |unchanged
                assert |unchanged false
              :tags $ #{} :core :struct-match-guard :unit
            %{} 'TestEntry (:name |returns-unit-on-true)
              :code $ quote $ do
                assert= &unit $ assert |unchanged true
                assert= &unit $ assert true |unchanged
              :tags $ #{} :core :unit
            %{} 'TestEntry (:expect-trap "|unchanged false") (:name |keeps-original-failure-text-value-first)
              :code $ quote $ assert false |unchanged
              :tags $ #{} :core :struct-match-guard :unit
        'assert-detect $ %{} 'CodeEntry
          :doc "|Assert that a value satisfies a predicate, raise with details when false, and return Unit on success."
          :code $ quote $ defmacro assert-detect (f code)
            &let
              v $ gensym |v
              quasiquote $ &let (~v ~code)
                if (~f ~v) &unit $ &let () (eprintln)
                  eprintln
                    format-to-lisp $ quote ~code
                    , "|does not satisfy:"
                      format-to-lisp $ quote ~f
                      , "| <--------"
                  eprintln "|  value is:" ~v
                  raise "|Not satisfied in assertion!"
          :examples $ []
            quote $ assert-detect number? $ + 1 2
            quote $ assert-detect list? $ [] 1 2 3
            quote $ assert-detect even? $ * 2 5
          :schema $ quote $ Macro (Expr F) (Expr T)
            -> $ Expr Unit
            :generics F T
          :tags $ #{} :control :log :macro
        'assert-type $ %{} 'CodeEntry
          :doc "|internal syntax for type assertion at preprocessing stage\nSyntax: (assert-type expr type-expr)\nParams: expr (any), type-expr (type annotation)\nReturns: evaluated result of expr\nAsserts that expr matches the given type annotation during static analysis"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn T Syntax (-> T) (:generics T)
          :tags $ #{} :builtin :internal :macro :meta :syntax
          :tests $ []
            %{} 'TestEntry (:name |proven-scalar)
              :code $ quote $ let
                  x 3
                assert-type x Number
                assert= 4 $ + x 1
              :tags $ #{} :assert-boundary :assert-scalar-wasm :unit
            %{} 'TestEntry (:name |proven-list-payload)
              :code $ quote $ let
                  xs $ [] 1 2
                assert-type xs $ List Number
                assert= 3 $ xs .fold 0 +
              :tags $ #{} :assert-boundary :unit
            %{} 'TestEntry (:name |proven-bare-list-payload)
              :code $ quote $ let
                  xs $ [] 1 2
                assert-type xs $ List Number
                assert= 3 $ xs .fold 0 +
              :tags $ #{} :assert-boundary :unit
            %{} 'TestEntry (:name |preserves-concrete-evidence)
              :code $ quote $ let
                  x 3
                assert-type x Dynamic
                assert= 4 $ + x 1
              :tags $ #{} :assert-boundary :assert-scalar-wasm :unit
            %{} 'TestEntry (:name |proven-literal-expression)
              :code $ quote $ assert= 3 (assert-type 3 Number)
              :tags $ #{} :assert-boundary :assert-scalar-wasm :unit
            %{} 'TestEntry (:name |proven-call-expression)
              :code $ quote $ assert= 3
                assert-type (+ 1 2) Number
              :tags $ #{} :assert-boundary :assert-scalar-wasm :unit
            %{} 'TestEntry (:name |proven-list-expression)
              :code $ quote $ assert= ([] 1 2)
                assert-type ([] 1 2) (List Number)
              :tags $ #{} :assert-boundary :unit
            %{} 'TestEntry (:name |proven-generic-identity)
              :code $ quote $ assert= 3
                let
                    keep-value $ fn (x)
                      fn-type $ Fn T (-> T) (:generics T)
                      assert-type x T
                  keep-value 3
              :tags $ #{} :assert-boundary :unit
            %{} 'TestEntry (:name |preserves-explicit-open-identity)
              :code $ quote $ assert= |value
                let
                    keep-value $ fn (x)
                      fn-type $ Fn Dynamic $ -> Dynamic
                      assert-type x Dynamic
                  keep-value |value
              :tags $ #{} :assert-boundary :unit
            %{} 'TestEntry (:name |proven-bare-union-expression)
              :code $ quote $ do
                assert= |leaf $ assert-type |leaf calcit.core/CirruNode
                assert= ([] |leaf)
                  assert-type ([] |leaf) (List CirruNode)
              :tags $ #{} :assert-boundary :unit
        'assert= $ %{} 'CodeEntry
          :doc "|asserts that two values are equal, raises error showing both values if not"
          :code $ quote $ defmacro assert= (a b)
            &let
              va $ gensym |va
              &let
                vb $ gensym |vb
                quasiquote $ &let (~va ~a)
                  &let (~vb ~b)
                    if
                      not $ &= (unsafe-coerce ~va 'Dynamic) (unsafe-coerce ~vb 'Dynamic)
                      &let () (eprintln) (eprintln "|Left: " ~va)
                        eprintln "|      " $ format-to-lisp $ quote ~a
                        eprintln |Right: ~vb
                        eprintln "|      " $ format-to-lisp $ quote ~b
                        raise "|not equal in assertion!"
                      , &unit
          :examples $ []
            quote $ assert= 4 $ + 2 2
            quote $ assert= |hello $ str |hel |lo
            quote $ assert= ([] 1 2 3) (range 1 4)
          :schema $ quote $ Macro (Expr A) (Expr B)
            -> $ Expr Unit
            :generics A B
          :tags $ #{} :control :log :macro
          :tests $ [] $ %{} 'TestEntry (:name |wrapped-raise-unit)
            :code $ quote $ let
                check $ fn ()
                  fn-type $ Fn $ -> Unit
                  assert= 1 1
              assert-type (check) Unit
              check
            :tags $ #{} :tail-return-proof :unit
        'assoc $ %{} 'CodeEntry
          :doc "|Associate a key or index in maps, lists, enums, and structs."
          :code $ quote $ defn assoc (x k v) (.assoc x k v)
          :examples $ []
            quote $ assert= (&{} :a 1 :b 2)
              assoc (&{} :a 1) :b 2
            quote $ assert= ([] 10 2 3)
              assoc ([] 1 2 3) 0 10
            quote $ assert= (&{} :a 1 :b 3)
              assoc (&{} :a 1 :b 2) :b 3
          :schema $ quote $ Fn T T::Key T::Value (-> T) (:generics T)
            :where $ T Associable
          :tests $ []
            %{} 'TestEntry (:name |replaces-map-value)
              :code $ quote $ assert= (&{} :a 3 :b 2)
                assoc (&{} :a 1 :b 2) :a 3
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |adds-map-key)
              :code $ quote $ assert= (&{} :a 1 :b 2 :c 3)
                assoc (&{} :a 1 :b 2) :c 3
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |preserves-struct-through-option-match)
              :code $ quote $ let
                  Draft $ defstruct Draft (:text String) (:mono? Bool)
                  original $ Draft :text |old :mono? false
                  drafts $ {} $ |a original
                  changed $ match (get drafts |a)
                    (:some draft)
                      assoc drafts |a $ -> draft (assoc :text |new) (assoc :mono? true)
                    (:none) drafts
                assert=
                  {} $ |a $ Draft :text |new :mono? true
                  , changed
                assert-type changed $ Map String Draft
                assert= changed $ match (.get drafts |a)
                  (:some draft)
                    .assoc drafts |a $ -> draft (assoc :text |new) (assoc :mono? true)
                  (:none) drafts
                assert= None $ get drafts |missing
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |empty-map-infers-first-entry)
              :code $ quote $ let
                  result $ assoc ({}) |k 1
                assert-type result $ Map String Number
                assert=
                  {} $ |k 1
                  , result
                assert= (Some 1) (get result |k)
                assert= None $ get result |missing
              :tags $ #{} :core :empty-map :unit
            %{} 'TestEntry (:name |aliased-empty-map-matches-method)
              :code $ quote $ let
                  source-map $ {}
                  result $ assoc source-map :ready true
                  method-result $ .assoc source-map :ready true
                assert-type result $ Map Tag Bool
                assert-type method-result $ Map Tag Bool
                assert= method-result result
                assert= ({}) source-map
              :tags $ #{} :core :empty-map :unit
            %{} 'TestEntry (:name |empty-map-keeps-option-payload)
              :code $ quote $ let
                  result $ assoc ({}) |value $ Some 3
                assert-type result $ Map String $ Option Number
                assert=
                  Some $ Some 3
                  get result |value
                assert= None $ get result |missing
              :tags $ #{} :core :empty-map :unit
            %{} 'TestEntry (:name |empty-map-arguments-evaluated-once-in-order)
              :code $ quote $ let
                  calls $ ref 0
                  make-map $ fn () (assert= 0 @calls) (swap! calls inc) ({})
                  make-key $ fn () (assert= 1 @calls) (swap! calls inc) |k
                  make-value $ fn () (assert= 2 @calls) (swap! calls inc) 7
                  result $ assoc (make-map) (make-key) (make-value)
                assert-type result $ Map String Number
                assert=
                  {} $ |k 7
                  , result
                assert= 3 @calls
              :tags $ #{} :core :empty-map :unit
        'bit-and $ %{} 'CodeEntry
          :doc "|internal function for bitwise AND\nSyntax: (bit-and a b)\nParams: a (integer), b (integer)\nReturns: integer\nPerforms bitwise AND operation on two integers"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn Number Number (-> Number)
          :tags $ #{} :builtin :internal
          :tests $ []
            %{} 'TestEntry (:name |combines-bits)
              :code $ quote $ do
                assert= 7 $ bit-and 15 7
                assert= 0 $ bit-and 16 7
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |accepts-i32-boundaries)
              :code $ quote $ do
                assert= 0 $ bit-and -2147483648 2147483647
                assert= -1 $ bit-or -2147483648 2147483647
                assert= -2147483648 $ bit-not 2147483647
                assert= 0 $ bit-and -0 1
              :tags $ #{} :core :unit
            %{} 'TestEntry (:expect-trap true) (:name |rejects-non-i32-operands)
              :code $ quote $ bit-and 4294967296 1
              :tags $ #{} :core :unit
            %{} 'TestEntry (:expect-trap true) (:name |rejects-fractional-operand)
              :code $ quote $ bit-and 5.5 3
              :tags $ #{} :core :unit
            %{} 'TestEntry (:expect-trap true) (:name |rejects-nan-xor-operand)
              :code $ quote $ bit-xor (&/ 0 0) 1
              :tags $ #{} :core :unit
        'bit-not $ %{} 'CodeEntry
          :doc "|internal function for bitwise NOT\nSyntax: (bit-not n)\nParams: n (integer)\nReturns: integer\nPerforms bitwise NOT operation (complement) on integer"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn Number (-> Number)
          :tags $ #{} :builtin :internal
          :tests $ [] $ %{} 'TestEntry (:name |complements-bits)
            :code $ quote $ do
              assert= -17 $ bit-not 16
              assert= -1 $ bit-not 0
            :tags $ #{} :core :unit
        'bit-or $ %{} 'CodeEntry
          :doc "|internal function for bitwise OR\nSyntax: (bit-or a b)\nParams: a (integer), b (integer)\nReturns: integer\nPerforms bitwise OR operation on two integers"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn Number Number (-> Number)
          :tags $ #{} :builtin :internal
          :tests $ [] $ %{} 'TestEntry (:name |merges-bits)
            :code $ quote $ do
              assert= 15 $ bit-or 15 7
              assert= 23 $ bit-or 16 7
            :tags $ #{} :core :unit
        'bit-shl $ %{} 'CodeEntry
          :doc "|internal function for bit shift left\nSyntax: (bit-shl n shift)\nParams: n (integer), shift (integer)\nReturns: integer\nShifts bits of n left by shift positions"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn Number Number (-> Number)
          :tags $ #{} :builtin :internal
          :tests $ []
            %{} 'TestEntry (:name |shifts-left)
              :code $ quote $ do
                assert= 4 $ bit-shl 2 1
                assert= 16 $ bit-shl 4 2
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |masks-shift-count-to-five-bits)
              :code $ quote $ do
                assert= -2147483648 $ bit-shl 1 31
                assert= 1 $ bit-shl 1 32
                assert= -2147483648 $ bit-shl 1 -1
                assert= -4 $ bit-shr -8 1
              :tags $ #{} :core :unit
        'bit-shr $ %{} 'CodeEntry
          :doc "|internal function for bit shift right\nSyntax: (bit-shr n shift)\nParams: n (integer), shift (integer)\nReturns: integer\nShifts bits of n right by shift positions"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn Number Number (-> Number)
          :tags $ #{} :builtin :internal
          :tests $ [] $ %{} 'TestEntry (:name |shifts-right)
            :code $ quote $ do
              assert= 1 $ bit-shr 2 1
              assert= 1 $ bit-shr 4 2
            :tags $ #{} :core :unit
        'bit-xor $ %{} 'CodeEntry
          :doc "|internal function for bitwise XOR\nSyntax: (bit-xor a b)\nParams: a (integer), b (integer)\nReturns: integer\nPerforms bitwise XOR operation on two integers"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn Number Number (-> Number)
          :tags $ #{} :builtin :internal
          :tests $ [] $ %{} 'TestEntry (:name |toggles-different-bits)
            :code $ quote $ do
              assert= 8 $ bit-xor 15 7
              assert= 23 $ bit-xor 16 7
            :tags $ #{} :core :unit
        'blank? $ %{} 'CodeEntry
          :doc "|internal function for checking if string is blank\nSyntax: (blank? s)\nParams: s (string)\nReturns: boolean\nReturns true if string is empty or contains only whitespace"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn String (-> Bool)
          :tags $ #{} :builtin :internal
          :tests $ [] $ %{} 'TestEntry (:name |detects-empty-and-space)
            :code $ quote $ do
              assert= true $ blank? |
              assert= true $ blank? "| "
              assert= true $ blank? "|  "
              assert= true $ blank? "|\n"
              assert= true $ blank? "|\n "
              assert= false $ blank? |1
              assert= false $ blank? "| 1"
              assert= false $ blank? "|1 "
            :tags $ #{} :core :unit
        'bool? $ %{} 'CodeEntry
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn T (-> Bool) (:generics T) (:guard Bool)
          :tags $ #{} :builtin :dynamic :internal
        'buffer:to-utf8 $ %{} 'CodeEntry
          :doc "|Buffer 的内部方法实现；公开代码使用 .to-utf8。严格按 UTF-8 解码 Buffer，合法字节返回 Result :ok String，非法 UTF-8 序列返回 Result :err String 而不静默替换为 U+FFFD。"
          :code $ quote $ defn buffer:to-utf8 (buf) (&buffer:to-utf8 Result buf)
          :examples $ [] $ quote
            .to-utf8 $ &buffer |e4 |b8 |ad
          :schema $ quote $ Fn Buffer
            -> $ Result String String
          :tags $ #{} :internal
          :tests $ [] $ %{} 'TestEntry (:name |decodes-valid-utf8-and-rejects-invalid-bytes)
            :code $ quote $ do
              assert= (Result :ok "|你好")
                .to-utf8 $ &buffer 228 189 160 229 165 189
              assert= (Result :ok "|😀")
                .to-utf8 $ &buffer |f0 |9f |98 |80
              assert=
                Result :ok $ str (char-from-code 0xfeff) |a
                .to-utf8 $ &buffer |ef |bb |bf |61
              assert= true $ result:err? $ .to-utf8 (&buffer |ff)
              assert= true $ result:err? $ .to-utf8 (&buffer |e4 |b8)
              assert= true $ result:err? $ .to-utf8 (&buffer |c0 |af)
              assert= true $ result:err? $ .to-utf8 (&buffer |ed |a0 |80)
            :tags $ #{} :core :unit
        'buffer? $ %{} 'CodeEntry (:doc "|checks if value is a Buffer")
          :code $ quote $ defn buffer? (x)
            &= (&type-of x) :buffer
          :schema $ quote $ Fn T (-> Bool) (:generics T) (:guard Buffer)
          :tags $ #{} :dynamic
          :tests $ [] $ %{} 'TestEntry (:name |narrows-checked-buffer)
            :code $ quote $ let
                accept-buffer $ fn (value)
                  fn-type $ Fn Dynamic
                    -> $ Result String String
                    :open :decode
                  if (buffer? value) (.to-utf8 value) (Result :err |not-buffer)
              assert= (Result :ok "|你好")
                accept-buffer $ &buffer 228 189 160 229 165 189
              assert= (Result :err |not-buffer) (accept-buffer |not-a-buffer)
              assert= true $ result:err? $ accept-buffer (&buffer |ff)
            :tags $ #{} :core :unit
        'butlast $ %{} 'CodeEntry
          :doc "|internal function for getting all but last element\nSyntax: (butlast list)\nParams: list (list)\nReturns: list\nReturns new list without the last element"
          :code $ quote &runtime-implementation
          :examples $ []
            quote $ assert= ([] 1 2)
              butlast $ [] 1 2 3
            quote $ assert= ([])
              butlast $ []
          :schema $ quote $ Fn (List T)
            -> $ List T
            :generics T
          :tags $ #{} :builtin :internal
          :tests $ []
            %{} 'TestEntry (:name |drops-last-list-item)
              :code $ quote $ do
                assert= ([] 1 2)
                  butlast $ [] 1 2 3
                assert= ([])
                  butlast $ []
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |rejects-nil-input)
              :code $ quote $ let
                  as-dynamic $ fn ()
                    fn-type $ Fn $ -> Dynamic
                    , nil
                assert= :failed $ try
                  do
                    butlast $ as-dynamic
                    , :ok
                  fn (_err) :failed
              :tags $ #{} :core :unit
        'case $ %{} 'CodeEntry
          :doc "|Match a value against pattern/result pairs. Raises when no pattern matches instead of returning nil."
          :code $ quote $ defmacro case (item & patterns)
            if (&list:empty? patterns) (raise "|case expects at least 1 pattern")
            if
              not $ and (list? patterns) (internal/&iter-list-every? patterns list?)
              raise $ str-spaced "|case expects pattern pairs in list, got:" patterns
            if
              not $ internal/&iter-list-every? patterns $ fn (pair)
                &= 2 $ &list:count pair
              raise $ str-spaced "|case expects each pattern as pair, got:" patterns
            if
              internal/&iter-list-every? patterns $ fn (pair)
                fn-type $ Fn (List Syntax) (-> Bool)
                &let
                  p $ &list:nth pair 0
                  or (tag? p) (string? p) (number? p) (bool? p)
              quasiquote $ match ~item ~@patterns
              &let
                v $ gensym |v
                quasiquote $ &let (~v ~item)
                  &case ~v
                    raise $ str-spaced |case |found |no |matching |pattern |for: ~v
                    , ~@patterns
          :schema $ quote $ Macro (Expr A) (& SyntaxList)
            -> $ Expr T
            :generics A T
          :tags $ #{} :macro
          :tests $ []
            %{} 'TestEntry (:name |matches-tag-or-falls-to-expression)
              :code $ quote $ let
                  detect-x $ fn (x)
                    case x (1 |one) (2 |two) (x |else)
                do
                  assert= (detect-x 1) |one
                  assert= (detect-x 2) |two
                  assert= (detect-x 3) |else
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |literal-match-evaluates-once)
              :code $ quote $ do
                assert= |hit $ match :b (:a |miss) (:b |hit)
                assert= |hit $ match 2 (1 |miss) (2 |hit)
                ; "the matched value is evaluated once"
                let
                    counter $ ref 0
                  match
                    do (swap! counter &+ 1) :a
                    :a |a
                    _ |other
                  assert= 1 $ deref counter
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |literal-patterns-use-match)
              :code $ quote $ let
                  pick $ fn (x)
                    match x (:mount |m) (:update |u) (|text |s) (1 |n) (true |b) (nil |nil) (_ |other)
                assert= |m $ pick :mount
                assert= |u $ pick :update
                assert= |s $ pick |text
                assert= |n $ pick 1
                assert= |b $ pick true
                assert= |nil $ pick nil
                assert= |other $ pick :unknown
                assert= |other $ pick 2
              :tags $ #{} :core :unit
        'ceil $ %{} 'CodeEntry
          :doc "|公开的向上舍入函数。ceil n 接收 Number，返回不小于 n 的最小整数值，返回类型仍为 Number；不执行整数 refinement 转换。"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn Number (-> Number)
          :tags $ #{} :builtin
          :tests $ []
            %{} 'TestEntry (:name |rounds-up)
              :code $ quote $ assert= 2 (ceil 1.1)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |ceils-positive-fraction)
              :code $ quote $ assert= 2 (ceil 1.1)
              :tags $ #{} :core :unit
        'char-from-code $ %{} 'CodeEntry
          :doc "|internal function for creating character from code\nSyntax: (char-from-code code)\nParams: code (number)\nReturns: string\nCreates character from Unicode code point"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn Number (-> String)
          :tags $ #{} :builtin :internal
          :tests $ []
            %{} 'TestEntry (:name |creates-unicode-character)
              :code $ quote $ do
                assert= |a $ char-from-code 97
                assert= "|汉" $ char-from-code 27721
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |roundtrips-astral-scalar)
              :code $ quote $ do
                assert= "|😀" $ char-from-code 128512
                assert= "|😀" $ char-from-code $ get-char-code "|😀"
                assert= 1114111 $ get-char-code $ char-from-code 1114111
              :tags $ #{} :core :unit
            %{} 'TestEntry (:expect-trap true) (:name |rejects-invalid-scalars)
              :code $ quote $ char-from-code 55296
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |preserves-source-line-terminators)
              :code $ quote $ assert=
                str (char-from-code 9) (char-from-code 13) (char-from-code 10) (char-from-code 13) (char-from-code 10) (char-from-code 8232) (char-from-code 8233) "|tail\\\""
                str
                  do (println |unicode-source-prefix) "|\t\n\n  "
                  do (println |unicode-source-suffix) "|tail\\\""
              :tags $ #{} :core :source-string :unit
            %{} 'TestEntry (:expect-trap true) (:name |rejects-out-of-range-scalar)
              :code $ quote $ char-from-code 1114112
              :tags $ #{} :core :unit
            %{} 'TestEntry (:expect-trap true) (:name |rejects-fractional-scalar)
              :code $ quote $ char-from-code 1.5
              :tags $ #{} :core :unit
        'chunks $ %{} 'CodeEntry
          :doc "|将 List 按固定长度 n 切成连续的子 List，最后一段可以更短；n 必须是不小于 1 的数字，否则抛出错误。"
          :code $ quote $ defn chunks (xs0 n)
            if (>= n 1)
              &section-by-loop xs0 ([]) n
              raise $ str-spaced "|expected positive number, got:" n
          :schema $ quote $ Fn (List T) Number
            -> $ List $ List T
            :generics T
          :tests $ []
            %{} 'TestEntry (:name |splits-list-into-fixed-sections)
              :code $ quote $ assert=
                [] ([] 0 1 2) ([] 3 4 5) ([] 6 7 8) ([] 9)
                chunks (range 10) 3
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |keeps-short-lists-whole)
              :code $ quote $ assert=
                [] $ [] 1 2
                chunks ([] 1 2) 5
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |empty-list-has-no-sections)
              :code $ quote $ assert= ([])
                chunks ([]) 3
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |supports-list-method-syntax)
              :code $ quote $ let
                  xs $ [] 1 2 3 4 5
                  res $ .chunks xs 2
                assert-type res $ List $ List Number
                assert=
                  [] ([] 1 2) ([] 3 4) ([] 5)
                  , res
              :tags $ #{} :core :unit
        'cirru-quote:leaf-text $ %{} 'CodeEntry
          :doc "|CirruQuote 的内部方法实现；公开代码使用 .leaf-text。根节点为 leaf 时返回 (:some text)，text 为原 token 文本，不解析前导冒号或竖线；根节点为 list 时返回 :none。"
          :code $ quote $ defn cirru-quote:leaf-text (x)
            if
              &= :leaf $ &cirru-type x
              Some $ &cirru-quote:leaf-text x
              , None
          :schema $ quote $ Fn CirruQuote
            -> $ Option String
          :tags $ #{} :internal
          :tests $ []
            %{} 'TestEntry (:name |keeps-token-text)
              :code $ quote $ do
                assert= (Some |x)
                  .leaf-text $ cirru-quote x
                assert= (Some |:k)
                  .leaf-text $ cirru-quote :k
                assert= (Some ||x)
                  .leaf-text $ cirru-quote |x
                assert= (Some "|中文")
                  .leaf-text $ cirru-quote "中文"
                assert= None $ .leaf-text $ cirru-quote (a b)
                assert= None $ .leaf-text $ cirru-quote ()
                assert-type
                  .leaf-text $ cirru-quote x
                  Option String
              :tags $ #{} :core :unit
            %{} 'TestEntry (:expect-trap |boom) (:name |evaluates-receiver-once)
              :code $ quote $ let
                  *calls $ ref 0
                assert= (Some "|中文")
                  .leaf-text $ do
                    reset! *calls $ inc @*calls
                    cirru-quote "中文"
                assert= 1 @*calls
                assert= None $ .leaf-text $ do
                  reset! *calls $ inc @*calls
                  cirru-quote $ a b
                assert= 2 @*calls
                .leaf-text $ do
                  reset! *calls $ inc @*calls
                  assert= 3 @*calls
                  raise |boom
                  cirru-quote x
              :tags $ #{} :cirru-quote-contract :core :unit
        'cirru-quote:leaf? $ %{} 'CodeEntry
          :doc "|CirruQuote 的内部方法实现；公开代码使用 .leaf?。根节点为 leaf 时返回 true。"
          :code $ quote $ defn cirru-quote:leaf? (x)
            &= :leaf $ &cirru-type x
          :schema $ quote $ Fn CirruQuote (-> Bool)
          :tags $ #{} :internal
        'cirru-quote:list? $ %{} 'CodeEntry
          :doc "|CirruQuote 的内部方法实现；公开代码使用 .list?。根节点为 list 时返回 true。"
          :code $ quote $ defn cirru-quote:list? (x)
            &= :list $ &cirru-type x
          :schema $ quote $ Fn CirruQuote (-> Bool)
          :tags $ #{} :internal
          :tests $ [] $ %{} 'TestEntry (:name |reports-root-shape)
            :code $ quote $ do
              assert= true $ .list? $ cirru-quote (a b)
              assert= true $ .list? $ cirru-quote ()
              assert= false $ .list? $ cirru-quote x
              assert= true $ .leaf? $ cirru-quote x
              assert= false $ .leaf? $ cirru-quote (a b)
              assert= false $ .leaf? $ cirru-quote ()
            :tags $ #{} :core :unit
        'cirru-quote:to-list $ %{} 'CodeEntry
          :doc "|CirruQuote 的内部方法实现；公开代码使用 .to-list。根节点为 list 时返回 (:some rows)，按原树递归转换为 List，叶子保持原 token 文本；根节点为 leaf 时返回 :none。结果与同一文本 .parse-cirru-list 的 :ok 值结构相同。"
          :code $ quote $ defn cirru-quote:to-list (x)
            if
              &= :list $ &cirru-type x
              Some $ &cirru-quote:to-list x
              , None
          :schema $ quote $ Fn CirruQuote
            -> $ Option $ List CirruNode
          :tags $ #{} :internal
          :tests $ []
            %{} 'TestEntry (:name |converts-list-roots-only)
              :code $ quote $ do
                assert=
                  Some $ []
                  .to-list $ cirru-quote $
                assert=
                  Some $ [] |a $ [] |b ([] |c)
                  .to-list $ cirru-quote $ a
                    b $ c
                assert=
                  Some $ [] |:k ||x "|中文"
                  .to-list $ cirru-quote $ :k |x "中文"
                assert= None $ .to-list $ cirru-quote x
                assert-type
                  .to-list $ cirru-quote $ a b
                  Option $ List Dynamic
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |matches-parse-cirru-list)
              :code $ quote $ let
                  text "|:k |x (中文 a.b) () (nested (deeper leaf))"
                match (.parse-cirru text)
                  (:ok tree)
                    match (.parse-cirru-list text)
                      (:ok rows)
                        assert= (Some rows) (.to-list tree)
                      (:err message) (raise message)
                  (:err message) (raise message)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |converts-stored-subtrees)
              :code $ quote $ match (.parse-cirru "|a :b")
                (:ok tree)
                  let
                      line $ &cirru-nth tree 0
                      token $ &cirru-nth line 1
                    do
                      assert= None $ .leaf-text line
                      assert= (Some |:b) (.leaf-text token)
                      assert= None $ .to-list token
                      assert=
                        Some $ [] |a |:b
                        .to-list line
                (:err message) (raise message)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:expect-trap |boom) (:name |evaluates-receivers-once)
              :code $ quote $ let
                  *calls $ ref 0
                assert=
                  Some $ [] |a |b
                  .to-list $ do
                    reset! *calls $ inc @*calls
                    cirru-quote $ a b
                assert= 1 @*calls
                assert= None $ .to-list $ do
                  reset! *calls $ inc @*calls
                  cirru-quote token
                assert= 2 @*calls
                assert= true $ .list? $ do
                  reset! *calls $ inc @*calls
                  cirru-quote $ a b
                assert= 3 @*calls
                assert= true $ .leaf? $ do
                  reset! *calls $ inc @*calls
                  cirru-quote token
                assert= 4 @*calls
                .to-list $ do
                  reset! *calls $ inc @*calls
                  assert= 5 @*calls
                  raise |boom
                  cirru-quote $ a b
              :tags $ #{} :cirru-quote-contract :core :unit
        'cirru-quote? $ %{} 'CodeEntry
          :code $ quote $ defn cirru-quote? (x)
            &= (&type-of x) :cirru-quote
          :schema $ quote $ Fn T (-> Bool) (:generics T) (:guard CirruQuote)
          :tags $ #{} :dynamic
          :tests $ [] $ %{} 'TestEntry (:name |narrows-checked-quote-constructor)
            :code $ quote $ let
                QuoteBox $ defstruct QuoteBox $ :code CirruQuote
                construct $ fn (value)
                  fn-type $ Fn Dynamic $ -> AnyStruct
                  if (cirru-quote? value) (QuoteBox :code value) (raise "|Expected CirruQuote")
              let
                  quoted $ parse-cirru |value
                assert= (QuoteBox :code quoted) (construct quoted)
              assert= :rejected $ try
                do (construct |not-a-quote) :accepted
                fn (error) :rejected
            :tags $ #{} :core :js :native :shared :unit
        'compare $ %{} 'CodeEntry
          :doc "|按 Compare 合同比较两个同类型值，返回 -1、0 或 1；泛型参数须声明 Compare 约束（要求同型双操作数，不跨异构 defunion 传播）。低层 &compare 仍接受任意 Dynamic。"
          :code $ quote $ defn compare (a b) (.compare a b)
          :examples $ []
            quote $ assert= -1 $ compare 1 2
            quote $ assert= 0 $ compare |a |a
            quote $ assert= -1 $ compare :a :b
          :schema $ quote $ Fn T T (-> Number) (:generics T)
            :where $ T Compare
          :tags $ #{} :core
          :tests $ [] $ %{} 'TestEntry (:name |compares-ordered-values-with-trait-bound)
            :code $ quote $ let
                cmp-pair $ fn (x y)
                  fn-type $ Fn T T (-> Number) (:generics T)
                    :where $ T Compare
                  compare x y
              assert= -1 $ cmp-pair 1 2
              assert= 1 $ cmp-pair 2 1
              assert= 0 $ cmp-pair 2 2
              assert= -1 $ cmp-pair |a |b
              assert= -1 $ cmp-pair :a :b
              assert= -1 $ cmp-pair :b ":😀"
              assert= 1 $ cmp-pair ":😀" :b
              assert= 0 $ cmp-pair ":😀" ":😀"
              assert= -1 $ cmp-pair false true
              assert= 0 $ cmp-pair false false
              assert= 0 $ cmp-pair nil nil
              assert= 0 $ cmp-pair &unit &unit
            :tags $ #{} :core :unit
        'concat $ %{} 'CodeEntry
          :code $ quote $ defn concat (& args)
            &list-match-internal args ([]) (a0 as) (&list:concat a0 & as)
          :examples $ [] $ quote
            assert= ([] 1 2 3 4 5)
              concat ([] 1 2) ([] 3 4) ([] 5)
          :schema $ quote $ Fn
            & $ List T
            -> $ List T
            :generics T
          :tests $ [] $ %{} 'TestEntry (:name |joins-many-lists)
            :code $ quote $ do
              assert= ([] 1 2 4 5 7 8)
                concat ([] 1 2) ([] 4 5) ([] 7 8)
              assert= ([]) (concat)
              assert= ([] 1)
                concat $ [] 1
            :tags $ #{} :core :unit
        'cond $ %{} 'CodeEntry
          :doc "|Multi-branch conditional macro. Requires a final true branch so unmatched control flow cannot return nil."
          :code $ quote $ defmacro cond (& pairs)
            if (&list:empty? pairs) (raise "|cond expects at least 1 (condition branch) pair")
            &let
              pair $ &list:nth pairs 0
              if
                not $ and (list? pair)
                  &= 2 $ &list:count pair
                raise $ str-spaced "|cond expects a pair, got:" pair
              &let
                else $ &list:rest pairs
                &let
                  expr $ &list:nth pair 0
                  &let
                    branch $ &list:nth pair 1
                    if
                      if (empty? else) (= true expr) false
                      , branch $ quasiquote $ if ~expr ~branch
                        ~ $ if (&list:empty? else) (raise |cond-requires-a-final-true-branch)
                          quasiquote $ cond ~@else
          :examples $ []
            quote $ assert= :small $ cond
                &< 2 1
                , :nope
              (&< 2 5) :small
              true :fallback
            quote $ assert= :fallback $ cond (false :branch) (true :fallback)
          :schema $ quote $ Macro (& SyntaxList)
            -> $ Expr T
            :generics T
          :tags $ #{} :macro
          :tests $ [] $ %{} 'TestEntry (:name |picks-first-truthy-clause)
            :code $ quote $ let
                compare-x $ fn (x)
                  cond
                      &> x 10
                      , |>10
                    (&> x 5) |>5
                    true |<=5
              do
                assert= (compare-x 11) |>10
                assert= (compare-x 10) |>5
                assert= (compare-x 6) |>5
                assert= (compare-x 4) |<=5
            :tags $ #{} :core :unit
        'conj $ %{} 'CodeEntry
          :doc "|Appends values to the end of a list, returning a new list\nSupports adding multiple values by chaining additional arguments."
          :code $ quote $ defn conj (xs y0 & ys)
            foldl ys (append xs y0) append
          :examples $ []
            quote $ assert= ([] 1 2 3)
              conj ([] 1 2) 3
            quote $ assert= ([] 1 2 3 4)
              conj ([] 1) 2 3 4
          :schema $ quote $ Fn (List T) T (& T)
            -> $ List T
            :generics T
          :tests $ []
            %{} 'TestEntry (:name |appends-all-list-items)
              :code $ quote $ assert= ([] 1 2 3 4 5)
                conj ([] 1 2 3) 4 5
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |appends-concrete-value-to-open-list)
              :code $ quote $ let
                  xs $ assert-type ([] 1 |x) (List Dynamic)
                assert= ([] 1 |x :ready) (conj xs :ready)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |preserves-order-and-source-with-rest-spread)
              :code $ quote $ let
                  original $ [] 1 2
                  extra $ [] 4 5
                assert= ([] 7)
                  conj ([]) 7
                assert= ([] 1 2 3) (conj original 3)
                assert= ([] 1 2 3 4 5) (conj original 3 & extra)
                assert= ([] 1 2) original
              :tags $ #{} :core :unit
        'consume-readable-byte-stream $ %{} 'CodeEntry
          :doc "|在 Component async export 中有界消费只读字节流。max-total-bytes 与 max-chunk-bytes 必须是正整数字面量；on-chunk 必须是顶层同步 (Buffer) -> Bool，返回 false 表示成功提前停止。该调用必须是导出函数唯一的主体表达式。"
          :code $ quote $ defn consume-readable-byte-stream (stream max-total-bytes max-chunk-bytes on-chunk)
            raise "|consume-readable-byte-stream is only available inside a scoped async Component export"
          :schema $ quote $ Fn ReadableByteStream Number Number
            Fn Buffer (-> Bool) (:features :pass)
            -> $ Result Unit StreamConsumeError
          :tags $ #{} :internal
        'contains-field? $ %{} 'CodeEntry
          :doc "|检查 Struct 是否声明给定 Tag 字段，返回 Bool；字段不存在返回 false。旧 .contains? 兼容更宽的动态字段名，不构成跨目标类型保证。"
          :code $ quote $ defn contains-field? (value field)
            fn-type $ Fn Struct Tag $ -> Bool
            &struct:contains? value field
          :schema $ quote $ Fn Struct Tag (-> Bool)
          :tests $ [] $ %{} 'TestEntry (:name |checks-tag-field-and-missing-field)
            :code $ quote $ let
                Point $ defstruct Point (:x Number) (:y Number)
                point $ Point :x 1 :y 2
              assert-type (point .contains-field? :x) Bool
              assert= true $ point .contains-field? :x
              assert= true $ contains-field? point :y
              assert= false $ point .contains-field? :missing
              assert= true $ &struct:contains? point |x
              assert= true $ &struct:contains? point 'x
            :tags $ #{} :core :naming-contract :unit
        'contains-index? $ %{} 'CodeEntry
          :doc "|检查 Enum 的有效位置（tag 为 0，payload 自 1 起）：仅非负、有限整数且小于 count 时返回 true；负数、小数、非有限或越界返回 false。旧 .contains? 的小数行为不同，不能无条件迁移。"
          :code $ quote $ defn contains-index? (value index)
            fn-type $ Fn T Number (-> Bool) (:generics T)
              :where $ T ContainsIndex
            .contains-index? value index
          :schema $ quote $ Fn T Number (-> Bool) (:generics T)
            :where $ T ContainsIndex
          :tests $ [] $ %{} 'TestEntry
            :name |checks-enum-position-and-legacy-fractional-boundary
            :code $ quote $ do
              assert-type
                contains-index? (Some 7) 1
                , Bool
              assert-type
                  Some 7
                  , .contains-index? 1
                , Bool
              assert= true $ contains-index? (Some 7) 0
              assert= true $
                Some 7
                , .contains-index? 0
              assert= true $
                Some 7
                , .contains-index? 1
              assert= false $
                Some 7
                , .contains-index? 2
              assert= false $
                Some 7
                , .contains-index? -1
              assert= false $
                Some 7
                , .contains-index? 0.5
              assert= false $
                Some 7
                , .contains-index? $ / 1 0
              assert= false $
                Some 7
                , .contains-index? $ / 0 0
              assert= true $ .contains-index? None 0
              assert= false $ .contains-index? None 1
            :tags $ #{} :core :naming-contract :unit
        'contains-symbol? $ %{} 'CodeEntry
          :code $ quote $ defn contains-symbol? (xs y)
            if (list? xs)
              loop
                  body xs
                &list-match-internal body false (b0 bs)
                  if (contains-symbol? b0 y) true $ recur bs
              &= xs y
          :schema $ quote $ Fn T Symbol (-> Bool) (:generics T)
          :tests $ [] $ %{} 'TestEntry (:name |finds-nested-symbol-and-handles-empty-list)
            :code $ quote $ do
              assert= false $ contains-symbol? ([]) (quote a)
              assert= true $ contains-symbol?
                quote $ b $ a c
                quote a
              assert= false $ contains-symbol?
                quote $ b $ c d
                quote a
            :tags $ #{} :core :unit
        'contains? $ %{} 'CodeEntry
          :doc "|Check whether a collection contains a key or index. Nil is not a collection."
          :code $ quote $ defn contains? (x k)
            if (list? x)
              if (number? k) (&list:contains? x k) (raise "|contains? on a list expected a Number index")
              if (string? x)
                if (number? k) (&str:contains? x k) (raise "|contains? on a string expected a Number index")
                if (map? x) (&map:contains? x k)
                  if (set? x) (&set:includes? x k)
                    &let
                      result $ .contains? x k
                      if (bool? result) result $ raise "|contains? expected a Bool from the receiver .contains? method"
          :examples $ []
            quote $ assert= true $ contains? ([] :a :b) 1
            quote $ assert= true $ contains?
              {} $ :a 1
              , :a
            quote $ assert= true $ contains? (#{} 1 2 3) 2
          :schema $ quote $ Fn T T::Key (-> Bool) (:generics T)
            :where $ T ContainsKey
          :tests $ []
            %{} 'TestEntry (:name |finds-map-key)
              :code $ quote $ assert= true
                contains? (&{} :a 1 :b 2) :a
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |checks-open-map-keys-and-set-members)
              :code $ quote $ assert= ([] true true false false)
                []
                  contains? (&{} :a 1) :a
                  contains? (#{} :a) :a
                  contains? (&{} :b :a) :a
                  contains? (#{} :b) :a
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |checks-string-indices)
              :code $ quote $ do
                assert= true $ contains? |abcd 0
                assert= false $ contains? |abcd 4
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |distinguishes-index-key-and-member)
              :code $ quote $ do
                assert= true $
                  [] 10 20
                  , .contains-index? 1
                assert= false $
                  [] 10 20
                  , .includes? 1
                assert= false $
                  [] 10 20
                  , .contains-index? 10
                assert= true $
                  [] 10 20
                  , .includes? 10
                assert= true $
                  {} $ :key :value
                  , .contains-key? :key
                assert= false $
                  {} $ :key :value
                  , .contains-value? :key
                assert= false $
                  {} $ :key :value
                  , .contains-key? :value
                assert= true $
                  {} $ :key :value
                  , .contains-value? :value
                assert= true $ "|😀a" .contains-index? 1
                assert= true $ "|😀a" .includes? |a
                assert= true $
                  #{} 10 20
                  , .includes? 10
                assert= true $
                  #{} 10 20
                  , .includes? 10
              :tags $ #{} :core :naming-contract :unit
            %{} 'TestEntry
              :name |distinguishes-explicit-index-key-and-value-methods
              :code $ quote $ do
                assert= true $
                  [] 10 20
                  , .contains-index? 1
                assert= false $
                  [] 10 20
                  , .contains-index? 10
                assert= true $
                  [] 10 20
                  , .includes? 10
                assert= false $
                  []
                  , .contains-index? 0
                assert= false $
                  [] 10 20
                  , .contains-index? -1
                assert= false $
                  [] 10 20
                  , .contains-index? 0.5
                assert= false $
                  [] 10 20
                  , .contains-index? $ / 1 0
                assert= false $
                  [] 10 20
                  , .contains-index? $ / 0 0
                assert= true $ "|😀a" .contains-index? 1
                assert= false $ "|😀a" .contains-index? 2
                assert= true $ "|😀a" .includes? |a
                assert= false $ | .contains-index? 0
                assert= true $
                  {} $ |key |value
                  , .contains-key? |key
                assert= false $
                  {} $ |key |value
                  , .contains-key? |value
                assert= true $
                  {} $ |key |value
                  , .contains-value? |value
                assert= false $
                  {} $ |key |value
                  , .contains-value? |key
                assert= false $
                  {}
                  , .contains-key? :missing
                assert= false $
                  {}
                  , .contains-value? :missing
                assert= true $
                  {} $ :id 7
                  , .contains-key? :id
                assert= true $
                  {} $ :id 7
                  , .contains-value? 7
              :tags $ #{} :core :naming-contract :unit
            %{} 'TestEntry (:name |rejects-non-number-list-index)
              :code $ quote $ let
                  fns $ assert-type ([] contains?) (List Dynamic)
                  dyn-contains $ assert-type (&list:nth fns 0)
                    Fn Dynamic Dynamic (-> Bool) (:open :reflect)
                  open-keys $ assert-type ([] :a) (List Dynamic)
                  open-key $ &list:nth open-keys 0
                do
                  assert= |rejected $ try
                    dyn-contains ([] 1 2) open-key
                    fn (message) |rejected
                  assert= |rejected $ try (dyn-contains |ab open-key)
                    fn (message) |rejected
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |finds-nan-keys)
              :code $ quote $ let
                  not-a-number $ sqrt -1
                assert= true $ contains? (#{} not-a-number) not-a-number
                assert= true $ contains? (#{} 0) -0
                assert= (#{} not-a-number)
                  include (#{} not-a-number) not-a-number
                assert= true $ contains?
                  {} $ not-a-number 1
                  , not-a-number
                assert=
                  {} $ not-a-number 2
                  .assoc
                    {} $ not-a-number 1
                    , not-a-number 2
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |enum-numeric-indices-survive-trait-lowering)
              :code $ quote $ let
                  value $ Some 1
                assert=
                  [] true true true true false false false false false
                  [] (.contains? value 0) (.contains? value -0) (.contains? value 1) (.contains? value 1.5) (.contains? value 2) (.contains? value -1)
                    .contains? value $ / 1 0
                    .contains? value $ / -1 0
                    .contains? value $ sqrt -1
                assert= true $ .contains? None 0
                assert= false $ .contains? None 1
              :tags $ #{} :core :enum-numeric-evidence :unit
            %{} 'TestEntry (:name |enum-generic-number-indices-remain-executable)
              :code $ quote $ let
                  value $ JsonValue :number 1
                  has-index $ fn (value key)
                    fn-type $ Fn JsonValue K (-> Bool) (:generics K)
                    .contains? value key
                assert=
                  [] true true true true false false false false false
                  [] (has-index value 0) (has-index value -0) (has-index value 1) (has-index value 1.5) (has-index value 2) (has-index value -1)
                    has-index value $ / 1 0
                    has-index value $ / -1 0
                    has-index value $ sqrt -1
              :tags $ #{} :core :enum-numeric-evidence :unit
            %{} 'TestEntry (:name |public-nominal-enum-indices)
              :code $ quote $ let
                  value $ Some 1
                assert= ([] true true true false false true false)
                  [] (contains? value 0) (contains? value 1) (contains? value 1.5) (contains? value 2) (contains? value -1) (contains? None 0) (contains? None 1)
              :tags $ #{} :core :enum-numeric-evidence :unit
            %{} 'TestEntry (:name |enum-index-proof-keeps-map-keys-and-identity)
              :code $ quote $ do
                assert= true $ contains? (&{} nil 1) nil
                assert= true $ contains? (&{} false 1) false
                assert= true $ contains? (&{} true 1) true
                assert= true $ identical? nil nil
                assert= true $ identical? false false
                assert= true $ identical? :same :same
              :tags $ #{} :core :enum-numeric-evidence :unit
            %{} 'TestEntry (:name |public-enum-some-zero)
              :code $ quote $ let
                  has-index $ fn (value index)
                    fn-type $ Fn JsonValue Number $ -> Bool
                    contains? value index
                assert= true $ has-index (JsonValue :number 1) 0
              :tags $ #{} :public-enum-result-evidence :unit
            %{} 'TestEntry (:name |public-enum-some-one)
              :code $ quote $ let
                  has-index $ fn (value index)
                    fn-type $ Fn JsonValue Number $ -> Bool
                    contains? value index
                assert= true $ has-index (JsonValue :number 1) 1
              :tags $ #{} :public-enum-result-evidence :unit
            %{} 'TestEntry (:name |public-enum-some-fraction)
              :code $ quote $ let
                  has-index $ fn (value index)
                    fn-type $ Fn JsonValue Number $ -> Bool
                    contains? value index
                assert= true $ has-index (JsonValue :number 1) 1.5
              :tags $ #{} :public-enum-result-evidence :unit
            %{} 'TestEntry (:name |public-enum-some-end)
              :code $ quote $ let
                  has-index $ fn (value index)
                    fn-type $ Fn JsonValue Number $ -> Bool
                    contains? value index
                assert= false $ has-index (JsonValue :number 1) 2
              :tags $ #{} :public-enum-result-evidence :unit
            %{} 'TestEntry (:name |public-enum-some-negative)
              :code $ quote $ let
                  has-index $ fn (value index)
                    fn-type $ Fn JsonValue Number $ -> Bool
                    contains? value index
                assert= false $ has-index (JsonValue :number 1) -1
              :tags $ #{} :public-enum-result-evidence :unit
            %{} 'TestEntry (:name |public-enum-none-zero)
              :code $ quote $ let
                  has-index $ fn (value index)
                    fn-type $ Fn JsonValue Number $ -> Bool
                    contains? value index
                assert= true $ has-index (JsonValue :null) 0
              :tags $ #{} :public-enum-result-evidence :unit
            %{} 'TestEntry (:name |public-enum-none-one)
              :code $ quote $ let
                  has-index $ fn (value index)
                    fn-type $ Fn JsonValue Number $ -> Bool
                    contains? value index
                assert= false $ has-index (JsonValue :null) 1
              :tags $ #{} :public-enum-result-evidence :unit
            %{} 'TestEntry (:name |public-enum-generic-index-keeps-number-evidence)
              :code $ quote $ let
                  has-index $ fn (value index)
                    fn-type $ Fn JsonValue K (-> Bool) (:generics K)
                    contains? value index
                  value $ JsonValue :number 1
                assert= ([] true false false false false)
                  [] (has-index value -0) (has-index value 2)
                    has-index value $ / 1 0
                    has-index value $ / -1 0
                    has-index value $ sqrt -1
              :tags $ #{} :public-enum-result-evidence :unit
            %{} 'TestEntry (:name |public-enum-evaluates-receiver-then-key-once)
              :code $ quote $ let
                  has-index $ fn (value index)
                    fn-type $ Fn JsonValue Number $ -> Bool
                    contains?
                      do (println |contains-receiver) value
                      do (println |contains-key) index
                assert= true $ has-index (JsonValue :number 1) 1
                assert= false $ has-index (JsonValue :null) 1
              :tags $ #{} :public-enum-result-evidence :unit
            %{} 'TestEntry (:name |public-enum-if-retains-nominal)
              :code $ quote $ let
                  has-index $ fn (value index flag)
                    fn-type $ Fn JsonValue Number Bool $ -> Bool
                    contains? (if flag value value) index
                assert= true $ has-index (JsonValue :number 1) 1 true
              :tags $ #{} :public-enum-result-evidence :unit
            %{} 'TestEntry (:name |public-enum-let-retains-nominal)
              :code $ quote $ let
                  has-index $ fn (value index flag)
                    fn-type $ Fn JsonValue Number Bool $ -> Bool
                    contains?
                      let
                          copied value
                        , copied
                      , index
                assert= true $ has-index (JsonValue :number 1) 1 true
              :tags $ #{} :public-enum-result-evidence :unit
            %{} 'TestEntry (:name |public-enum-shadow-does-not-leak)
              :code $ quote $ let
                  has-index $ fn (value index flag)
                    fn-type $ Fn JsonValue Number Bool $ -> Bool
                    do
                      assert= false $ contains?
                        let
                            value $ JsonValue :null
                          , value
                        , index
                      contains? value index
                assert= true $ has-index (JsonValue :number 1) 1 true
              :tags $ #{} :public-enum-result-evidence :unit
            %{} 'TestEntry (:name |proves-bool-on-typed-receivers)
              :code $ quote $ let
                  has-index $ fn (value index)
                    fn-type $ Fn JsonValue Number $ -> Bool
                    contains? value index
                assert= ([] true false true)
                  []
                    assert-type
                      contains? (&{} :a 1) :a
                      , Bool
                    assert-type
                      contains? ([] :a) 1
                      , Bool
                    has-index (JsonValue :number 42) 1
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |generic-contains-key-and-higher-order)
              :code $ quote $ let
                  has-key? $ fn (coll k)
                    fn-type $ Fn T T::Key (-> Bool) (:generics T)
                      :where $ T ContainsKey
                    contains? coll k
                  apply-contains $ fn (pred coll k)
                    fn-type $ Fn
                      Fn T K $ -> Bool
                      , T K (-> Bool) (:generics T K)
                    pred coll k
                assert= false $ has-key? ([]) 0
                assert= false $ has-key? ([] 10 20) 2
                assert= false $ has-key? ([] 10 20) -1
                assert= true $ has-key? ([] 10 20) 1
                assert= false $ has-key? | 0
                assert= false $ has-key? |ab 2
                assert= true $ has-key? |ab 1
                assert= false $ has-key?
                  assert-type ({}) (Map Tag Number)
                  , :a
                assert= true $ has-key?
                  {} (:a 1) (:b 2)
                  , :a
                assert= false $ has-key?
                  {} (:a 1) (:b 2)
                  , :c
                assert= false $ has-key?
                  assert-type (#{}) (Set Number)
                  , 1
                assert= true $ has-key? (#{} 1 2) 2
                assert= false $ has-key? (#{} 1 2) 3
                assert= true $ apply-contains contains? ([] 10 20) 0
                assert= false $ apply-contains contains? ([] 10 20) 99
                assert= true $ apply-contains contains?
                  {} $ :k 1
                  , :k
                assert= true $ apply-contains contains? (#{} :x) :x
                assert= true $ apply-contains contains? |abc 0
                assert= false $ apply-contains contains? |abc 9
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |custom-container-and-single-eval-order)
              :code $ quote $ let
                  *log $ ref $ [] :start
                assert= false $ contains?
                  do
                    swap! *log $ fn (xs) (append xs :recv)
                    [] 1 2
                  do
                    swap! *log $ fn (xs) (append xs :key)
                    , 5
                assert= ([] :start :recv :key) @*log
              :tags $ #{} :core :unit
        'cos $ %{} 'CodeEntry
          :doc "|公开的余弦函数。cos n 接收以弧度表示的 Number，返回 Number；保留原有非有限数语义。"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn Number (-> Number)
          :tags $ #{} :builtin
          :tests $ []
            %{} 'TestEntry (:name |evaluates-zero-and-half-turn)
              :code $ quote $ do
                assert= 1 $ cos 0
                assert= -1 $ round $ cos 3.141592653589793
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |satisfies-pythagorean-identity)
              :code $ quote $ assert= 1
                &+
                  pow (sin 1) 2
                  pow (cos 1) 2
              :tags $ #{} :core :unit
        'count $ %{} 'CodeEntry
          :doc "|按 Countable 合同计数，返回 Number；集合与字符串使用原有长度单位，Struct 计字段数，Enum 包含 tag。泛型参数须声明 Countable 约束，Dynamic 使用前须收窄；nil 不作为空集合。"
          :code $ quote $ defn count (x)
            if (list? x) (&list:count x) (.count x)
          :examples $ []
            quote $ assert= 4 $ count ([] 1 2 3 4)
            quote $ assert= 5 $ count |hello
          :schema $ quote $ Fn T (-> Number) (:generics T)
            :where $ T Countable
          :tests $ []
            %{} 'TestEntry (:name |counts-set-members)
              :code $ quote $ assert= 4
                count $ #{} 1 2 3 4
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |counts-string-characters)
              :code $ quote $ assert= 4 (count |good)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |empty-and-collection-counts)
              :code $ quote $ do
                assert= 0 $ count $ []
                assert= 3 $ count $ [] 1 2 3
                assert= 0 $ count $ {}
                assert= 2 $ count $ {} (:a 1) (:b 2)
                assert= 2 $ count $ #{} 1 1 2
                assert= 0 $ count |
                assert= 3 $ count "|A😀𠮷"
              :tags $ #{} :core :count-contract :unit
            %{} 'TestEntry (:name |nominal-field-and-tag-counts)
              :code $ quote $ do
                assert= 1 $ count $ FsPath :value |a.txt
                assert= 1 $ count None
                assert= 2 $ count $ Some 42
                assert= 2 $ count $ Result :ok 42
              :tags $ #{} :core :count-contract :unit
            %{} 'TestEntry (:name |string-keeps-countable-after-method-retirement)
              :code $ quote $ do
                assert= 3 $ count "|A😀𠮷"
                assert= 3 $ .len "|A😀𠮷"
                assert= 3 $ &trait-call Countable :count "|A😀𠮷"
              :tags $ #{} :core :count-contract :unit
        'cwd $ %{} 'CodeEntry (:doc "|返回当前工作目录路径字符串。")
          :code $ quote $ defn cwd () (&cwd)
          :schema $ quote $ Fn (-> String) (:features :io)
          :tags $ #{} :env :io :wasi
          :tests $ [] $ %{} 'TestEntry (:name |returns-non-empty-string)
            :code $ quote $ do
              assert= true $ string? $ cwd
              assert= true $ >
                count $ cwd
                , 0
            :tags $ #{} :core :env :unit
        'data-definition-bound-form $ %{} 'CodeEntry
          :doc "|Read the `{} (T Debug) ...` bounds of defstruct or defenum: each bound starts with a type variable, which may be written bare as in the generics list."
          :code $ quote $ defmacro data-definition-bound-form (form)
            quasiquote $ &let (%bound-form ~form)
              if (list? %bound-form)
                &list:map %bound-form $ fn (%entry)
                  if
                    and (list? %entry)
                      not $ empty? %entry
                    &list:assoc %entry 0 $ data-definition-type-form $ &list:nth %entry 0
                    , %entry
                , %bound-form
          :schema $ quote $ Macro Syntax
            -> $ Expr T
            :generics T
          :tags $ #{} :macro
        'data-definition-clause? $ %{} 'CodeEntry
          :doc "|Whether the first of the data-definition entries is the clause named by `tag`, such as `(:generics T)`."
          :code $ quote $ defn data-definition-clause? (entries tag)
            if (empty? entries) false $ &let
              entry $ &list:nth entries 0
              and (list? entry)
                not $ empty? entry
                &= tag $ &list:nth entry 0
          :schema $ quote $ Fn
            List $ List Syntax
            , Tag (-> Bool)
          :tags $ #{} :non-static-core
        'data-definition-clauses $ %{} 'CodeEntry
          :doc "|Read the leading `(:generics T …)` and `(:where (T Debug) …)` clauses of defstruct or defenum, the same clauses a `Fn` type takes, into the generics list and bounds map the macros expand. Entries without these clauses are returned unchanged."
          :code $ quote $ defn data-definition-clauses (entries)
            if
              internal/&iter-list-any? entries $ fn (entry)
                and (list? entry)
                  not $ empty? entry
                  &= :impls $ &list:nth entry 0
              raise "|`(:impls …)` attaches implementations only to a top-level struct or enum definition; move the type definition and its `defimpl` to the top level, or box an implementing value with `(Dyn Trait)` (`dyn:box`)"
            if (data-definition-clause? entries :generics)
              &let
                generics $ &list:rest $ &list:nth entries 0
                if (empty? generics)
                  raise "|`(:generics)` needs at least one type variable, e.g. `(:generics T)`"
                  &let
                    rest-entries $ &list:rest entries
                    if (data-definition-clause? rest-entries :where)
                      prepend
                        prepend (&list:rest rest-entries)
                          prepend
                            &list:rest $ &list:nth rest-entries 0
                            , '{}
                        , generics
                      prepend rest-entries generics
              if (data-definition-clause? entries :where)
                raise "|`(:where …)` follows a `(:generics …)` clause, e.g. `(:generics T) (:where (T Debug))`"
                , entries
          :schema $ quote $ Fn
            List $ List Syntax
            -> $ List $ List Syntax
          :tags $ #{} :non-static-core
        'data-definition-form $ %{} 'CodeEntry
          :doc "|Normalize wrapped forms used by data-definition macros"
          :code $ quote $ defn data-definition-form (entry)
            if
              and (list? entry)
                not $ empty? entry
                &= [] $ &list:nth entry 0
              &list:rest entry
              if
                and (list? entry)
                  &= 1 $ count entry
                  list? $ &list:nth entry 0
                raise "|data definition forms already receive a list from indentation; remove the extra outer parentheses"
                , entry
          :schema $ quote $ Fn Syntax (-> Syntax)
            :cases
              Fn (List Syntax)
                -> $ List Syntax
              Fn Syntax $ -> Syntax
          :tags $ #{} :non-static-core
        'data-definition-malformed-nesting? $ %{} 'CodeEntry
          :doc "|Detect suspicious nested forms that usually come from wrong indentation in data-definition macros"
          :code $ quote $ defn data-definition-malformed-nesting? (form)
            if
              and (list? form)
                &= 1 $ count form
                list? $ &list:nth form 0
              &let
                child $ data-definition-form $ &list:nth form 0
                and (list? child)
                  not $ empty? child
                  or
                    tag? $ &list:nth child 0
                    and
                      not $ tag? $ &list:nth child 0
                      internal/&iter-list-every? (&list:rest child)
                        fn (bound)
                          &let
                            items $ data-definition-form bound
                            and (list? items)
                              &= 2 $ count items
              , false
          :schema $ quote $ Fn Syntax (-> Bool)
          :tags $ #{} :non-static-core
        'data-definition-type-form $ %{} 'CodeEntry
          :doc "|Read one declared type of defstruct, defenum or defunion. A bare symbol is a type name and is quoted so the macro never evaluates it. Other forms, such as `'Number` or a compound type written `quote $ List Number`, pass through unchanged."
          :code $ quote $ defmacro data-definition-type-form (form)
            quasiquote $ &let (%type-form ~form)
              if (symbol? %type-form) ([] 'quote %type-form) %type-form
          :schema $ quote $ Macro Syntax
            -> $ Expr T
            :generics T
          :tags $ #{} :macro
        'data-definition-type-forms $ %{} 'CodeEntry
          :doc "|Apply data-definition-type-form to each form of a list, such as the generic parameters of defstruct or defenum."
          :code $ quote $ defmacro data-definition-type-forms (forms)
            quasiquote $ &let (%type-forms ~forms)
              if (list? %type-forms)
                &list:map %type-forms $ fn (%form) (data-definition-type-form %form)
                , %type-forms
          :schema $ quote $ Macro Syntax
            -> $ Expr T
            :generics T
          :tags $ #{} :macro
        'data-definition-where-form? $ %{} 'CodeEntry
          :doc "|Detect optional where-map form after generic parameters in data-definition macros"
          :code $ quote $ defn data-definition-where-form? (tail-forms)
            if (empty? tail-forms) false $ &let
              candidate $ data-definition-form $ &list:nth tail-forms 0
              and (list? candidate)
                not $ empty? candidate
                not $ tag? $ &list:nth candidate 0
                internal/&iter-list-every? (&list:rest candidate)
                  fn (bound)
                    &let
                      items $ data-definition-form bound
                      and (list? items)
                        &= 2 $ count items
          :schema $ quote $ Fn (List Syntax) (-> Bool)
          :tags $ #{} :non-static-core
        'dbg $ %{} 'CodeEntry
          :doc "|Print the source form and value of an expression, then return the value. Debugging helper; the expression is evaluated once."
          :code $ quote $ defmacro dbg (x)
            &let
              v $ if
                = :eval $ &get-calcit-running-mode
                gensym |v
                , '_log_tmp
              quasiquote $ &let (~v ~x)
                &dbg-print $ str-spaced
                  format-to-lisp $ quote ~x
                  , |=> ~v
                ~ v
          :examples $ [] $ quote
            assert= 3 $ dbg $ + 1 2
          :schema $ quote $ Macro (Expr T)
            -> $ Expr T
            :capabilities :platform-read
            :generics T
          :tags $ #{} :log :macro
          :tests $ []
            %{} 'TestEntry (:name |returns-the-value)
              :code $ quote $ do
                assert= 3 $ dbg $ + 1 2
                assert= 57 $ dbg $ + 1
                  dbg $ * 7 8
                assert= 2 $ let
                    n 2
                  dbg n
                assert= |a $ dbg |a
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |evaluates-once)
              :code $ quote $ let
                  *count $ ref 0
                assert= 1 $ dbg $ swap! *count inc
                assert= 1 $ deref *count
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |registered-stdout-returns-unit)
              :code $ quote $ do
                assert= &unit $ println
                assert= &unit $ echo
                assert= &unit $ println |unit-stdout
                assert= &unit $ echo |unit-echo
              :tags $ #{} :core :log :unit
            %{} 'TestEntry
              :name |registered-log-preserves-zero-bool-and-tag-formatting
              :code $ quote $ do
                assert= &unit $ println 0 false :unit-log-tag
              :tags $ #{} :core :log :unit
            %{} 'TestEntry (:name |registered-log-preserves-nil-arguments)
              :code $ quote $ assert= &unit (println nil |unit-log-nil-middle nil)
              :tags $ #{} :core :log :unit
            %{} 'TestEntry (:name |registered-log-callback-returns-unit)
              :code $ quote $ assert= ([] &unit &unit)
                map ([] |callback-a |callback-b)
                  fn (message)
                    fn-type $ Fn String $ -> Unit
                    println message
              :tags $ #{} :core :log :unit
            %{} 'TestEntry (:name |registered-stderr-returns-unit)
              :code $ quote $ do
                assert= &unit $ eprintln
                assert= &unit $ eprintln |unit-stderr
              :tags $ #{} :core :log :unit
            %{} 'TestEntry (:name |registered-log-arguments-evaluate-once-in-order)
              :code $ quote $ assert= &unit
                println
                  do (echo |log-first-argument) |first
                  do (echo |log-second-argument) |second
              :tags $ #{} :core :log :unit
            %{} 'TestEntry (:expect-trap |log-argument-failed) (:name |registered-log-propagates-argument-error)
              :code $ quote $ println |must-not-print (raise |log-argument-failed)
              :tags $ #{} :core :log :unit
        'dec $ %{} 'CodeEntry (:doc "|Decrements a number by 1")
          :code $ quote $ defn dec (x) (&- x 1)
          :examples $ []
            quote $ assert= 4 $ dec 5
            quote $ assert= -1 $ dec 0
            quote $ assert= -4 $ dec -3
          :schema $ quote $ Fn Number (-> Number)
        'decode-map-as $ %{} 'CodeEntry
          :doc "|Decode an evaluated Calcit value into a typed Struct or other closed data shape. Syntax: (decode-map-as value TypeExpr). Struct maps are decoded recursively; already-nominal Struct inputs are rejected at compile time. Unknown keys and missing required fields fail with a path. Missing Option fields become `Option :none` and present raw values become `Option :some value`. Explicit Dynamic leaves are allowed only at this runtime boundary. Native and JavaScript accept open host/wire inputs; Perceus WASM/WASI enforces closed `JsonValue`, `EdnValue`, `Map`, or `List` wire inputs with full static closure."
          :code $ quote $ def decode-map-as &runtime-implementation
          :examples $ []
            quote $ let
                response $ decode-map-as
                  {} (:code 200) (:message |ok)
                    :body $ {} $ :kind :json
                  RuntimeMapResponse $ Map Tag Tag
              assert= 200 $ :code response
              assert= (Some |ok) (:message response)
            quote $ assert=
              Some $ RuntimeMapMeta :kind :nested
              :meta $ decode-map-as
                {} (:code 202)
                  :meta $ {} $ :kind :nested
                  :body $ {} $ :kind :json
                RuntimeMapResponse $ Map Tag Tag
          :schema $ quote $ Fn Dynamic Syntax (-> T) (:generics T) (:open :decode)
          :tags $ #{} :builtin :internal :meta :syntax
          :tests $ []
            %{} 'TestEntry (:name |decodes-struct-and-option)
              :code $ quote $ do
                let
                    response $ decode-map-as
                      {} (:code 200) (:message |ok)
                        :body $ {} $ :kind :json
                      RuntimeMapResponse $ Map Tag Tag
                    missing $ decode-map-as
                      {} (:code 204)
                        :body $ {} $ :kind :json
                      RuntimeMapResponse $ Map Tag Tag
                  assert= 200 $ :code response
                  assert= (Some |ok) (:message response)
                  assert= None $ :message missing
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |preserves-dynamic-and-prewrapped-option)
              :code $ quote $ do
                let
                    response $ decode-map-as
                      {} (:code 201)
                        :message $ Some |already
                        :body $ {} $ :kind :json
                      RuntimeMapResponse Dynamic
                  assert= 201 $ :code response
                  assert= (Some |already) (:message response)
                  assert= true $ map? $ :body response
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |nested-struct-option)
              :code $ quote $ do
                assert= 202 $ :code $ decode-map-as
                  {} (:code 202)
                    :meta $ {} $ :kind :nested
                    :body $ {} $ :kind :json
                  RuntimeMapResponse $ Map Tag Tag
                assert=
                  Some $ RuntimeMapMeta :kind :nested
                  :meta $ decode-map-as
                    {} (:code 202)
                      :meta $ {} $ :kind :nested
                      :body $ {} $ :kind :json
                    RuntimeMapResponse $ Map Tag Tag
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |decodes-inside-typed-first)
              :code $ quote $ assert= |abc
                option:unwrap-or
                  first $ decode-map-as ([] |abc) (List String)
                  , |
              :tags $ #{} :core :unit
            %{} 'TestEntry
              :expect-trap "|decode-map-as failed at $[1]: expected number, got string"
              :name |decodes-bare-compound-type
              :code $ quote $ decode-map-as ([] 1 |wrong) (List Number)
              :tags $ #{} :core :unit
            %{} 'TestEntry
              :expect-trap "|decode-map-as failed at $: expected nil, got number"
              :name |preserves-operation-and-nested-error-path
              :code $ quote $ decode-map-as
                do (println |decode-map-as-input-evaluated) 1
                , 'Nil
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |preserves-validated-enum-identity)
              :code $ quote $ do
                let
                    original $ StringDestruct :some |x |tail
                    decoded $ decode-map-as original 'StringDestruct
                    original-option $ Some 3
                    decoded-option $ decode-map-as original-option $ Option Number
                  assert-type decoded 'StringDestruct
                  assert= true $ identical? original decoded
                  assert-type decoded-option $ Option Number
                  assert= true $ identical? original-option decoded-option
              :tags $ #{} :core :types :unit
            %{} 'TestEntry (:name |preserves-nan-identity)
              :code $ quote $ do
                let
                    not-a-number $ &/ 0 0
                    original-option $ Some not-a-number
                    decoded-option $ decode-map-as original-option $ Option Number
                    original-result $ Result :ok not-a-number
                    decoded-result $ decode-map-as original-result $ Result Number String
                  assert-type decoded-option $ Option Number
                  assert-type decoded-result $ Result Number String
                  assert= true $ identical? original-option decoded-option
                  assert= true $ identical? original-result decoded-result
              :tags $ #{} :core :types :unit
            %{} 'TestEntry (:name |preserves-constructed-struct-in-enum-payload)
              :code $ quote $ do
                let
                    original-meta $ RuntimeMapMeta :kind :nested
                    original-result $ Result :ok original-meta
                    decoded-result $ decode-map-as original-result $ Result RuntimeMapMeta String
                  assert= true $ identical? original-meta $ result:unwrap-or decoded-result (RuntimeMapMeta :kind :fallback)
              :tags $ #{} :core :types :unit
            %{} 'TestEntry (:name |preserves-validated-container-identity)
              :code $ quote $ let
                  original-map $ {}
                    :a $ [] 1
                    :b $ [] 2 3
                  decoded-map $ decode-map-as original-map $ Map Tag (List Number)
                  original-tuple $ [] 1 |ok
                  decoded-tuple $ decode-map-as original-tuple $ Tuple Number String
                  original-set $ #{} :a :b
                  decoded-set $ decode-map-as original-set $ Set Tag
                assert-type decoded-map $ Map Tag $ List Number
                assert= true $ identical? original-map decoded-map
                assert-type decoded-tuple $ Tuple Number String
                assert= true $ identical? original-tuple decoded-tuple
                assert-type decoded-set $ Set Tag
                assert= true $ identical? original-set decoded-set
              :tags $ #{} :core :types :unit
            %{} 'TestEntry
              :name |stage22-closed-nested-struct-enum-option-list-map
              :code $ quote $ let
                  meta $ RuntimeMapMeta :kind :nested
                  entry-some $ MapEntry :key |present :value $ Some meta
                  entry-none $ MapEntry :key |absent :value None
                  ok-res $ Result :ok meta
                  err-res $ Result :err |boom
                  rows $ [] meta $ RuntimeMapMeta :kind :leaf
                  nested-map $ {}
                    |a $ [] 1 2
                    |b $ [] 3
                assert= meta $ decode-map-as (encode-map-as meta RuntimeMapMeta) RuntimeMapMeta
                assert= entry-some $ decode-map-as
                  encode-map-as entry-some $ MapEntry String $ Option RuntimeMapMeta
                  MapEntry String $ Option RuntimeMapMeta
                assert= entry-none $ decode-map-as
                  encode-map-as entry-none $ MapEntry String $ Option RuntimeMapMeta
                  MapEntry String $ Option RuntimeMapMeta
                assert= ok-res $ decode-map-as
                  encode-map-as ok-res $ Result RuntimeMapMeta String
                  Result RuntimeMapMeta String
                assert= err-res $ decode-map-as
                  encode-map-as err-res $ Result RuntimeMapMeta String
                  Result RuntimeMapMeta String
                assert= rows $ decode-map-as
                  encode-map-as rows $ List RuntimeMapMeta
                  List RuntimeMapMeta
                assert= nested-map $ decode-map-as
                  encode-map-as nested-map $ Map String $ List Number
                  Map String $ List Number
              :tags $ #{} :core :stage22 :unit
            %{} 'TestEntry (:name |decodes-closed-json-and-edn-values)
              :code $ quote $ match (json:parse "|{\"key\":\"wire\",\"value\":7}")
                (:ok jv)
                  let
                      entry $ decode-map-as jv $ MapEntry String Number
                    assert-type entry $ MapEntry String Number
                    assert= |wire $ :key entry
                    assert= 7 $ :value entry
                (:err msg) (raise msg)
              :tags $ #{} :core :unit
            %{} 'TestEntry
              :expect-trap "|decode-map-as failed at $: expected number, got string"
              :name |preserves-operation-error-string-to-number
              :code $ quote $ decode-map-as |wrong 'Number
              :tags $ #{} :core :unit
            %{} 'TestEntry
              :expect-trap "|decode-map-as failed at $[1]: expected number, got string"
              :name |preserves-nested-list-error-path
              :code $ quote $ decode-map-as ([] 1 |wrong) (List Number)
              :tags $ #{} :core :unit
        'def $ %{} 'CodeEntry (:doc "|special macro to expose value to definition")
          :code $ quote $ defmacro def (_name x) x
          :schema $ quote $ Macro SyntaxSymbol (Expr T)
            -> $ Expr T
            :generics T
          :tags $ #{} :macro
        'defenum $ %{} 'CodeEntry
          :doc "|Define an EnumDef with a closed set of variants."
          :code $ quote $ defmacro defenum (name & variants)
            assert "|defenum expects name as tag/symbol" $ or (tag? name) (symbol? name)
            assert "|defenum expects variants in list" $ and (list? variants) (internal/&iter-list-every? variants list?)
            &let
              variants $ data-definition-clauses variants
              &let
                first-variant $ if (empty? variants) ([]) (&list:nth variants 0)
                &let
                  variants $ if
                    and
                      &= 1 $ count variants
                      list? first-variant
                      not $ &list:empty? first-variant
                      &= '{} $ &list:nth first-variant 0
                    &list:map (&list:rest first-variant)
                      fn (item)
                        fn-type $ Fn Syntax $ -> (List Syntax)
                        if (list? item) item $ raise "|defenum expects variants in list"
                    , variants
                  &let
                    first-variant $ if (empty? variants) ([]) (&list:nth variants 0)
                    &let
                      generics $ if
                        and (list? first-variant)
                          not $ empty? first-variant
                          not $ tag? $ &list:nth first-variant 0
                        data-definition-type-forms $ if
                          &= [] $ &list:nth first-variant 0
                          &list:rest first-variant
                          , first-variant
                        []
                      &let
                        tail-forms $ if (empty? generics) variants $ &list:rest variants
                        &let
                          has-where-form? $ data-definition-where-form? tail-forms
                          &let
                            where-form $ if has-where-form?
                              data-definition-bound-form $ data-definition-form $ &list:nth tail-forms 0
                              {}
                            &let
                              variant-forms $ if has-where-form? (&list:rest tail-forms) tail-forms
                              assert "|defenum expects each variant as (:tag & payloads); check indentation if one variant was nested under another" $ internal/&iter-list-every? variant-forms $ fn (variant)
                                &let
                                  items $ data-definition-form variant
                                  and
                                    &>= (count items) 1
                                    tag? $ &list:nth items 0
                              assert "|defenum found malformed nested payload syntax; check indentation around variants" $ internal/&iter-list-every? variant-forms $ fn (variant)
                                &let
                                  items $ data-definition-form variant
                                  internal/&iter-list-every? (&list:rest items)
                                    fn (payload-form)
                                      not $ data-definition-malformed-nesting? payload-form
                              &let
                                normalized $ &list:map variant-forms $ fn (variant)
                                  &let
                                    items $ data-definition-form variant
                                    &let
                                      variant-tag $ &list:nth items 0
                                      &let
                                        payload-forms $ &list:map
                                          &list:map (&list:rest items)
                                            fn (t) (data-definition-type-form t)
                                          fn (t)
                                            if (list? t)
                                              quasiquote $ quote $ ~ t
                                              , t
                                        quasiquote $ [] (~ variant-tag) (~@ payload-forms)
                                if (empty? generics)
                                  if has-where-form?
                                    quasiquote $ &enum-def:new
                                      ~ $ &turn-tag name
                                      ~ where-form
                                      ~@ normalized
                                    quasiquote $ &enum-def:new
                                      ~ $ &turn-tag name
                                      ~@ normalized
                                  if has-where-form?
                                    quasiquote $ &enum-def:new
                                      ~ $ &turn-tag name
                                      [] ~@generics
                                      ~ where-form
                                      ~@ normalized
                                    quasiquote $ &enum-def:new
                                      ~ $ &turn-tag name
                                      [] ~@generics
                                      ~@ normalized
          :examples $ [] $ quote
            defenum Result (:generics T E) (:ok T) (:err E)
          :schema $ quote $ Macro Syntax (& SyntaxList)
            -> $ Expr EnumDef
          :tags $ #{} :macro
          :tests $ [] $ %{} 'TestEntry (:name |reads-payload-types-as-type-syntax)
            :code $ quote $ let
                bare $ defenum Shape (:generics T) (:circle Number)
                  :poly $ List Number
                  :tagged T String
                  :none
                ; 0.41 positional generics stay accepted until 0.43 $ #2700
                quoted $ defenum Shape (:generics T) (:circle Number)
                  :poly $ List Number
                  :tagged T String
                  :none
              assert= quoted bare
              assert= 2 $ match (bare :circle 2)
                (:circle r) r
                _ 0
            :tags $ #{} :core :unit
        'defimpl $ %{} 'CodeEntry
          :doc "|macro for implementing a trait for a struct or enum\nSyntax: (defimpl Type Trait (:types (Item T) ...) (.method value) ...)\nParams: Type (struct/enum definition symbol), Trait (nominal trait symbol), optional (:types ...) associated type bindings, method pairs\nReturns: impl value\nNotes: declare the type and its `defimpl` at the top level and list the trait in `(:impls Trait …)` so the compiler attaches it automatically from the type's or trait's namespace; `(Dyn Trait)` (`dyn:box`) only boxes values whose type already implements the trait. The retired `defimpl ImplName Trait` form fails with E_LEGACY_SYNTAX; legacy tag names/origins fail with E_LEGACY_DEFIMPL_TAG.\nExpands to &impl::new"
          :code $ quote $ defmacro defimpl (name trait & pairs)
            if
              not $ symbol? name
              raise $ str-spaced "|defimpl expects an impl name symbol (E_LEGACY_DEFIMPL_TAG); legacy tag names are retired. Actual:" name "|Fix: rewrite as (defimpl Type Trait ...)."
            if
              not $ symbol? trait
              raise $ str-spaced "|defimpl expects a nominal trait symbol (E_LEGACY_DEFIMPL_TAG); legacy tag origins are retired, define the trait with deftrait and pass its symbol. Actual:" trait "|Fix: rewrite as (defimpl Type Trait ...)."
            assert "|defimpl expects method pairs" $ and (list? pairs) (internal/&iter-list-every? pairs list?)
            &let
              types-entry? $ fn (entry)
                fn-type $ Fn (List T) (-> Bool) (:generics T)
                and
                  not $ &list:empty? entry
                  &= :types $ &list:nth entry 0
              &let
                type-clauses $ &list:filter pairs types-entry?
                &let
                  method-pairs $ &list:filter pairs $ fn (pair)
                    fn-type $ Fn (List T) (-> Bool) (:generics T)
                    not $ types-entry? pair
                  do
                    assert "|defimpl expects (.method value) pairs" $ internal/&iter-list-every? method-pairs $ fn (pair)
                      &let
                        items $ if
                          and
                            not $ &list:empty? pair
                            &= [] $ &list:nth pair 0
                          &list:rest pair
                          if
                            and
                              not $ &list:empty? pair
                              &= (quote ::) (&list:nth pair 0)
                            &list:rest pair
                            , pair
                        and
                          &= 2 $ &list:count items
                          &= :method $ &type-of $ &list:nth items 0
                    &let
                      assoc-bindings $ &list:concat & $ &list:map type-clauses
                        fn (clause)
                          &let
                            bindings $ &list:rest clause
                            do
                              assert "|defimpl :types expects at least one (Name Type) binding" $ not $ &list:empty? bindings
                              &list:map bindings $ fn (binding)
                                do
                                  assert "|defimpl :types expects (Name Type) pairs" $ and (list? binding)
                                    &= 2 $ &list:count binding
                                  let
                                      n0 $ &list:nth binding 0
                                      t0 $ &list:nth binding 1
                                      k0 $ if (tag? n0) n0 $ if (symbol? n0) (&turn-tag n0)
                                        if
                                          and (list? n0)
                                            &>= (&list:count n0) 2
                                          let
                                              parts $ &list:map n0 $ fn (part)
                                                if (tag? part) part $ if (symbol? part) (&turn-tag part)
                                                  raise $ str-spaced "|defimpl :types GAT expects symbol or tag, got:" part
                                            quasiquote $ [] ~@parts
                                          raise $ str-spaced "|defimpl :types expects associated type name or (Name Param...), got:" n0
                                      t1 $ internal/normalize-trait-type t0
                                    quasiquote $ [] ~k0 $ quote ~t1
                      &let
                        mapped-methods $ &list:map method-pairs $ fn (pair)
                          &let
                            items $ if
                              and
                                not $ &list:empty? pair
                                &= [] $ &list:nth pair 0
                              &list:rest pair
                              if
                                and
                                  not $ &list:empty? pair
                                  &= (quote ::) (&list:nth pair 0)
                                &list:rest pair
                                , pair
                            do
                              assert "|defimpl expects (.method value) pairs" $ &= 2 $ &list:count items
                              let
                                  k0 $ &list:nth items 0
                                  v0 $ &list:nth items 1
                                  key $ if
                                    &= :method $ &type-of k0
                                    let
                                        s $ format-to-lisp k0
                                      &turn-tag $ &str:slice s 1 $ &str:count s
                                    raise $ str-spaced "|defimpl expects .method key, got:" k0
                                quasiquote $ [] ~key ~v0
                        if (&list:empty? assoc-bindings)
                          quasiquote $ def ~name $ &impl::new (~ trait) (~@ mapped-methods)
                          quasiquote $ def ~name $ &impl::new (~ trait)
                            [] :&associated-types $ [] ~@assoc-bindings
                            ~@ mapped-methods
          :examples $ [] $ quote
            ; defimpl Person Greet $ .greet $ fn (self)
              str "|hi " $ :name self
          :schema $ quote $ Macro Syntax Syntax (& Syntax)
            -> $ Expr Impl
          :tags $ #{} :macro
        'defmacro $ %{} 'CodeEntry
          :doc "|internal syntax for defining macros\nSyntax: (defmacro name [args] body)\nParams: name (symbol), args (list of symbols), body (expression)\nReturns: macro definition\nDefines a macro that transforms code at compile time"
          :code $ quote &runtime-implementation
          :examples $ [] $ quote
            ; defmacro identity-macro (x) (quasiquote ~x)
          :schema $ quote $ Fn Dynamic Dynamic Dynamic (-> Dynamic) (:open :intrinsic)
          :tags $ #{} :builtin :internal :macro :syntax
        'defn $ %{} 'CodeEntry
          :doc "|internal syntax for defining functions\nSyntax: (defn name [args] body)\nParams: name (symbol), args (list of symbols), body (expression)\nReturns: function definition\nDefines a named function with parameters and body expression"
          :code $ quote &runtime-implementation
          :examples $ [] $ quote
            defn my-add (p1 p2) (+ p1 p2)
          :schema $ quote $ Fn Dynamic Dynamic Dynamic (-> Dynamic) (:open :intrinsic)
          :tags $ #{} :builtin :internal :syntax
        'defref $ %{} 'CodeEntry
          :doc "|定义命名空间级 Ref<T>：(defref name initial-value)。首次求值时计算初始值，热重载时保留已有状态；读写与 ref 创建的局部 Ref 相同。"
          :code $ quote &runtime-implementation
          :examples $ [] $ quote (; defref *counter 0)
          :schema $ quote $ Fn Symbol T
            -> $ Ref T
            :generics T
          :tags $ #{} :builtin :state :syntax
        'defstruct $ %{} 'CodeEntry
          :doc "|Define a StructDef with fixed fields and field types. A field may take a literal default as a third item, as in `(:port 'Number 8080)`; constructors and struct literal rewrites fill an omitted field with it."
          :code $ quote $ defmacro defstruct (name & pairs)
            assert "|defstruct expects name as tag/symbol" $ or (tag? name) (symbol? name)
            assert "|defstruct expects pairs in list" $ and (list? pairs) (internal/&iter-list-every? pairs list?)
            &let
              pairs $ data-definition-clauses pairs
              &let
                first-pair $ if (empty? pairs) ([]) (&list:nth pairs 0)
                &let
                  pairs $ if
                    and
                      &= 1 $ count pairs
                      list? first-pair
                      not $ &list:empty? first-pair
                      &= '{} $ &list:nth first-pair 0
                    &list:map (&list:rest first-pair)
                      fn (item)
                        fn-type $ Fn Syntax $ -> (List Syntax)
                        if (list? item) item $ raise "|defstruct expects pairs in list"
                    , pairs
                  &let
                    first-pair $ if (empty? pairs) ([]) (&list:nth pairs 0)
                    &let
                      generics $ if
                        and (list? first-pair)
                          not $ empty? first-pair
                          not $ tag? $ &list:nth first-pair 0
                        data-definition-type-forms $ if
                          &= [] $ &list:nth first-pair 0
                          &list:rest first-pair
                          , first-pair
                        []
                      &let
                        tail-forms $ if (empty? generics) pairs $ &list:rest pairs
                        &let
                          has-where-form? $ data-definition-where-form? tail-forms
                          &let
                            where-form $ if has-where-form?
                              data-definition-bound-form $ data-definition-form $ &list:nth tail-forms 0
                              {}
                            &let
                              field-pairs $ if has-where-form? (&list:rest tail-forms) tail-forms
                              assert "|defstruct expects each field as (:field type) or (:field type default); check indentation if one field was nested under another" $ internal/&iter-list-every? field-pairs $ fn (pair)
                                &let
                                  items $ data-definition-form pair
                                  and (list? items)
                                    or
                                      &= 2 $ count items
                                      &= 3 $ count items
                                    tag? $ &list:nth items 0
                              assert "|defstruct found malformed nested field syntax; check indentation around field pairs" $ internal/&iter-list-every? field-pairs $ fn (pair)
                                fn-type $ Fn (List Syntax) (-> Bool)
                                &let
                                  items $ data-definition-form pair
                                  not $ data-definition-malformed-nesting? $ &list:nth items 1
                              &let
                                normalized $ map field-pairs $ fn (pair)
                                  fn-type $ Fn (List Syntax)
                                    -> $ List Syntax
                                  &let
                                    items $ data-definition-form pair
                                    &let
                                      field-name $ &list:nth items 0
                                      &let
                                        type-form $ data-definition-type-form $ &list:nth items 1
                                        &let
                                          field-form $ if (list? type-form)
                                            if
                                              and
                                                &= 2 $ count type-form
                                                or
                                                  syntax? $ &list:nth type-form 0
                                                  symbol? $ &list:nth items 1
                                              if
                                                loop
                                                    i 0
                                                    n $ &list:count generics
                                                  if (&>= i n) false $ if
                                                    &= (&list:nth generics i) type-form
                                                    , true $ recur (&+ i 1) n
                                                quasiquote $ [] (~ field-name)
                                                  quote $ ~ type-form
                                                quasiquote $ [] (~ field-name) (~ type-form)
                                              quasiquote $ [] (~ field-name)
                                                quote $ ~ type-form
                                            quasiquote $ [] (~ field-name) (~ type-form)
                                          if
                                            &= 3 $ &list:count items
                                            &list:append field-form $ quasiquote $ quote
                                              ~ $ &list:nth items 2
                                            , field-form
                                if (empty? generics)
                                  if has-where-form?
                                    quasiquote $ &struct-def:new
                                      ~ $ &turn-tag name
                                      ~ where-form
                                      ~@ normalized
                                    quasiquote $ &struct-def:new
                                      ~ $ &turn-tag name
                                      ~@ normalized
                                  if has-where-form?
                                    quasiquote $ &struct-def:new
                                      ~ $ &turn-tag name
                                      [] ~@generics
                                      ~ where-form
                                      ~@ normalized
                                    quasiquote $ &struct-def:new
                                      ~ $ &turn-tag name
                                      [] ~@generics
                                      ~@ normalized
          :examples $ [] $ quote
            defstruct Person (:name String) (:age Number)
          :schema $ quote $ Macro Syntax (& SyntaxList)
            -> $ Expr StructDef
          :tags $ #{} :macro
          :tests $ []
            %{} 'TestEntry (:name |local-definition-constructs-directly)
              :code $ quote $ let
                  Draft $ defstruct Draft (:text String) (:mono? Bool)
                  draft $ Draft :text |old :mono? false
                  Shape $ defenum Shape (:circle Number) (:dot)
                  shape $ Shape :circle 2
                assert= |old $ :text draft
                assert= false $ :mono? draft
                assert= (Some Draft) (&struct:definition draft)
                assert= draft $ %{} Draft (:text |old) (:mono? false)
                assert= 2 $ match shape
                  (:circle r) r
                  (:dot) 0
                assert= (Shape :dot) (Shape :dot)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |reads-member-types-as-type-syntax)
              :code $ quote $ let
                  Item $ defstruct Item $ :n Number
                  bare $ defstruct Box (:generics T)
                    :where $ T Debug
                    :value T
                    :count Number 0
                    :items $ List Item
                    :table $ Map String $ List Number
                  ; 0.41 positional generics and bounds stay accepted until 0.43 $ #2700
                  quoted $ defstruct Box (:generics T)
                    :where $ T Debug
                    :value T
                    :count Number 0
                    :items $ List Item
                    :table $ Map String $ List Number
                assert= quoted bare
                assert= 0 $ :count $ bare :value |a :items ([]) :table ({})
              :tags $ #{} :core :unit
        'deftrait $ %{} 'CodeEntry
          :doc "|定义 trait。普通方法使用 `.method` 键，例如 `deftrait Shape $ .draw $ Fn Shape (-> Unit)`；只有带 `:ffi {:kind :external-object}` 的宿主属性使用 `:field` 键。省略完整签名时，`:fn` 表示动态函数类型。`(:types Item ...)` 子句声明关联类型，方法签名中可用 `Self::Item` 引用。`(requires Parent)` 子句声明父 trait（每个子句一个，可重复），具备本 trait 的值也须具备父 trait；旧写法 `('requires Parent)` 仍然接受。展开为 `&trait::new`。"
          :code $ quote $ defmacro deftrait (name & entries)
            if (internal/&iter-list-every? entries list?) &unit $ raise "|deftrait expects each method as (method type) pair"
            &let
              requires-entry? $ fn (entry)
                fn-type $ Fn (List T) (-> Bool) (:generics T)
                and
                  not $ &list:empty? entry
                  &let
                    head $ &list:nth entry 0
                    or
                      &= (quote requires) head
                      &= (quote 'requires) head
              &let
                types-entry? $ fn (entry)
                  fn-type $ Fn (List T) (-> Bool) (:generics T)
                  and
                    not $ &list:empty? entry
                    &= :types $ &list:nth entry 0
                &let
                  parents $ &list:map (&list:filter entries requires-entry?)
                    fn (entry)
                      if
                        &= 2 $ &list:count entry
                        &list:nth entry 1
                        raise $ str-spaced "|deftrait expects (requires Trait) with one trait, got:" $ format-to-lisp entry
                  &let
                    assoc-types $ &list:concat & $ &list:map (&list:filter entries types-entry?)
                      fn (entry)
                        &let
                          names $ &list:rest entry
                          do
                            if (&list:empty? names)
                              raise "|deftrait :types expects at least one associated type name"
                              , &unit
                            &list:map names $ fn (raw-name)
                              if (tag? raw-name) raw-name $ if (symbol? raw-name) (&turn-tag raw-name)
                                if
                                  and (list? raw-name)
                                    &>= (&list:count raw-name) 2
                                  let
                                      parts $ &list:map raw-name $ fn (part)
                                        if (tag? part) part $ if (symbol? part) (&turn-tag part)
                                          raise $ str-spaced "|deftrait :types GAT expects symbol or tag, got:" part
                                    quasiquote $ [] ~@parts
                                  raise $ str-spaced "|deftrait :types expects associated type name or (Name Param...), got:" raw-name
                    &let
                      normalized $ &list:map
                        &list:filter entries $ fn (entry)
                          fn-type $ Fn (List T) (-> Bool) (:generics T)
                          and
                            not $ requires-entry? entry
                            not $ types-entry? entry
                        fn (entry)
                          &let
                            items $ if
                              and
                                not $ &list:empty? entry
                                &= [] $ &list:nth entry 0
                              &list:rest entry
                              , entry
                            do
                              if
                                &= 2 $ &list:count items
                                , &unit $ raise $ str-spaced "|deftrait expects each method as (method type), got:" (format-to-lisp entry)
                              let
                                  m0 $ &list:nth items 0
                                  t0 $ &list:nth items 1
                                  k0 $ if (tag? m0) m0 $ if
                                    &= :method $ &type-of m0
                                    let
                                        s $ format-to-lisp m0
                                      &turn-tag $ &str:slice s 1 $ &str:count s
                                    raise $ str-spaced "|deftrait expects method key as :tag or .method, got:" m0
                                  t1 $ internal/normalize-trait-type t0
                                quasiquote $ [] ~k0 $ quote ~t1
                      if (&list:empty? assoc-types)
                        if (&list:empty? parents)
                          quasiquote $ def ~name $ &trait::new
                            ~ $ &turn-tag name
                            [] ~@normalized
                          quasiquote $ def ~name $ &trait::new
                            ~ $ &turn-tag name
                            [] ~@normalized
                            [] ~@parents
                        quasiquote $ def ~name $ &trait::new
                          ~ $ &turn-tag name
                          [] ~@normalized
                          [] ~@parents
                          [] ~@assoc-types
          :examples $ [] $ quote
            ; deftrait Greet $ .greet $ Fn Self (-> String)
          :schema $ quote $ Macro Syntax (& SyntaxList)
            -> $ Expr Trait
          :tags $ #{} :macro
          :tests $ [] $ %{} 'TestEntry (:name |requires-head-accepts-bare-and-quoted)
            :code $ quote $ do
              assert=
                macroexpand $ quote $ deftrait Child (requires Parent)
                  .label $ quote $ Fn (-> String)
                macroexpand $ quote $ deftrait Child ('requires Parent)
                  .label $ quote $ Fn (-> String)
              assert "|requires clause changes the expansion" $ not $ &=
                macroexpand $ quote $ deftrait Child (requires Parent)
                  .label $ quote $ Fn (-> String)
                macroexpand $ quote $ deftrait Child
                  .label $ quote $ Fn (-> String)
            :tags $ #{} :core :unit
        'deftype $ %{} 'CodeEntry
          :doc "|定义类型别名：(deftype Name Type) 或带泛型的 (deftype Name (:generics A B) Type)，Type 按类型语法读取，如 `Tuple Number Number Number`。在 schema、fn-type、assert-type 里写 Name 或 (Name Arg ...) 时展开成 Type；泛型参数个数必须一致。运行时值是 quote 后的类型表达式，只用于查看。"
          :code $ quote $ defmacro deftype (name & clauses)
            assert "|deftype expects the alias name as a symbol" $ symbol? name
            &let
              n $ &list:count clauses
              &let
                generics-clause? $ fn (form)
                  fn-type $ Fn Syntax $ -> Bool
                  if (list? form)
                    if
                      &> (&list:count form) 0
                      &= :generics $ &list:nth form 0
                      , false
                    , false
                if (&= n 1)
                  quasiquote $ quote $ ~ (&list:nth clauses 0)
                  if
                    and (&= n 2)
                      generics-clause? $ &list:nth clauses 0
                    quasiquote $ quote $ ~ (&list:nth clauses 1)
                    raise "|deftype expects (deftype Name Type) or (deftype Name (:generics A ...) Type)"
          :examples $ []
            quote $ ; deftype Vec3 $ Tuple Number Number Number
            quote $ ; deftype Pair (:generics A B) (Tuple A B)
          :schema $ quote $ Macro Syntax (& Syntax)
            -> $ Expr T
            :generics T
          :tags $ #{} :macro :type
        'deftype-slot $ %{} 'CodeEntry
          :doc "|Declare a named compile-time type slot supplied by a library. Syntax: (deftype-slot :slot-name). Applications should bind the slot for each entry with calcit config set-type-slot; an unbound slot falls back to :dynamic."
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn Tag (-> Unit)
          :tags $ #{} :builtin :internal :meta :state :syntax
        'defunion $ %{} 'CodeEntry
          :doc "|定义闭合的无标签联合类型：(defunion Name MemberA MemberB ...)，成员按类型语法读取，如 `String`；复合类型直接写，如 `List Number`（0.37.0 起带 quote 的 `quote $ List Number` 加载时报 E_LEGACY_SYNTAX）。运行时值没有包装，联合类型的值就是某个成员的值；使用前必须用 match 的类型模式拆出成员。成员至少两个，不能是 Dynamic、Nil、Option，每种运行时类型最多出现一次。"
          :code $ quote $ defmacro defunion (name & members)
            assert "|defunion expects name as tag/symbol" $ or (tag? name) (symbol? name)
            assert "|defunion expects at least two member types" $ &>= (&list:count members) 2
            quasiquote $ &union-def:new
              ~ $ &turn-tag name
              ~@ $ &list:map members $ fn (m) (data-definition-type-form m)
          :examples $ [] $ quote (; defunion CssValue String Number)
          :schema $ quote $ Macro Syntax (& Syntax)
            -> $ Expr UnionDef
          :tags $ #{} :macro :type
          :tests $ [] $ %{} 'TestEntry (:name |reads-member-types-as-type-syntax)
            :code $ quote $ let
                bare $ defunion Cell String $ List Number
                quoted $ defunion Cell String $ List Number
              assert= quoted bare
            :tags $ #{} :core :unit
        'deref $ %{} 'CodeEntry
          :doc "|Reads Ref<T> without erasing its payload type. Prefer receiver syntax `.deref` in user code; custom host or nominal dereference behavior belongs to a typed method implementation."
          :code $ quote $ defn deref (*a) (&atom:deref *a)
          :examples $ []
            quote $ let
                state $ ref 1
              assert= 1 $ deref state
            quote $ let
                counter $ ref 0
              reset! counter 5
              assert= 5 $ deref counter
          :schema $ quote $ Fn (Ref T) (-> T) (:generics T)
          :tags $ #{} :builtin :internal :state
          :tests $ []
            %{} 'TestEntry (:name |named-call-preserves-ref-payload)
              :code $ quote $ let
                  *typed-counter $ ref 1
                assert= 1 $ deref *typed-counter
                reset! *typed-counter 2
                assert= 2 $ deref *typed-counter
              :tags $ #{} :core :types :unit
            %{} 'TestEntry (:name |closure-reads-shared-local-ref)
              :code $ quote $ let
                  left $ ref 1
                  alias left
                  right $ ref 1
                  read-left $ fn () $ deref left
                assert= 3 $ reset! alias 3
                assert= 3 $ read-left
                assert= 1 $ deref right
              :tags $ #{} :core :state :unit
        'destruct-list $ %{} 'CodeEntry
          :doc "|Split a list into the nominal ListDestruct<T> enum."
          :code $ quote $ defn destruct-list (xs)
            if (empty? xs) (ListDestruct :none)
              ListDestruct :some (&list:nth xs 0) (&list:rest xs)
          :examples $ []
            quote $ assert=
              ListDestruct :some 1 $ [] 2
              destruct-list $ [] 1 2
            quote $ assert= (ListDestruct :none)
              destruct-list $ []
          :schema $ quote $ Fn (List T)
            -> $ ListDestruct T
            :generics T
          :tests $ []
            %{} 'TestEntry (:name |splits-head-and-tail)
              :code $ quote $ do
                assert=
                  :: :parts 1 $ [] 2 3
                  match
                    destruct-list $ [] 1 2 3
                    (:none) (:: :empty)
                    (:some item tail) (:: :parts item tail)
                assert= (:: :empty)
                  match
                    destruct-list $ []
                    (:none) (:: :empty)
                    (:some item tail) (:: :parts item tail)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |matches-bound-list-subject)
              :code $ quote $ let
                  head-or $ fn (fallback xs)
                    fn-type $ Fn Number (List Number) (-> Number)
                    &+ 0 $ match (destruct-list xs)
                      (:some h _) h
                      (:none) fallback
                  tail-size $ fn (xs)
                    fn-type $ Fn (List Number) (-> Number)
                    match (destruct-list xs)
                      (:some _ t) (&list:count t)
                      (:none) -1
                  head-and-count $ fn (xs)
                    fn-type $ Fn (List Number)
                      -> $ List Number
                    match (destruct-list xs)
                      (:none) ([])
                      (:some h t)
                        [] h $ &list:count t
                assert= 7 $ head-or 7 $ []
                assert= 3 $ head-or 7 $ [] 3
                assert= 1 $ head-or 7 $ [] 1 2
                assert= -1 $ tail-size $ []
                assert= 0 $ tail-size $ [] 9
                assert= 2 $ tail-size $ [] 9 8 7
                assert= ([])
                  head-and-count $ []
                assert= ([] 4 0)
                  head-and-count $ [] 4
                assert= ([] 4 2)
                  head-and-count $ [] 4 5 6
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |matches-bound-list-subject-in-recur)
              :code $ quote $ let
                  sum-from $ fn (acc xs)
                    fn-type $ Fn Number (List Number) (-> Number)
                    match (destruct-list xs)
                      (:none) acc
                      (:some h t)
                        recur (&+ acc h) t
                assert= 0 $ sum-from 0 $ []
                assert= 5 $ sum-from 0 $ [] 5
                assert= 10 $ sum-from 0 $ [] 1 2 3 4
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |matches-bound-list-subject-as-statement)
              :code $ quote $ let
                  report $ fn (xs)
                    fn-type $ Fn (List Number) (-> Number)
                    match (destruct-list xs)
                      (:none) (println |empty)
                      (:some h _) (println h)
                    &list:count xs
                assert= 0 $ report $ []
                assert= 1 $ report $ [] 7
                assert= 2 $ report $ [] 8 9
              :tags $ #{} :core :unit
        'destruct-map $ %{} 'CodeEntry
          :doc "|Split a map into the nominal MapDestruct<K,V> enum."
          :code $ quote $ defn destruct-map (xs) (&map:destruct xs)
          :examples $ []
            quote $ assert= (MapDestruct :none)
              destruct-map $ &{}
            quote $ assert= 1 $ match
              destruct-map $ &{} :a 1
              (:some _key value _rest) value
              (:none) 0
          :schema $ quote $ Fn (Map K V)
            -> $ MapDestruct K V
            :generics K V
          :tests $ []
            %{} 'TestEntry (:name |splits-entry-and-remainder)
              :code $ quote $ do
                assert= (:: :parts true true 1)
                  match
                    destruct-map $ &{} :a 1 :b 2
                    (:none) (:: :empty)
                    (:some key value tail)
                      :: :parts (tag? key) (number? value) (count tail)
                assert= (:: :empty)
                  match
                    destruct-map $ &{}
                    (:none) (:: :empty)
                    (:some key value tail)
                      :: :parts $ count tail
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |forwards-without-naming-result-type)
              :code $ quote $ let
                  data $ &{} :key 1
                assert= (destruct-map data) (&map:destruct data)
              :tags $ #{} :core :unit
        'destruct-set $ %{} 'CodeEntry
          :doc "|Split a set into the nominal SetDestruct<T> enum."
          :code $ quote $ defn destruct-set (xs) (&set:destruct xs)
          :examples $ []
            quote $ assert= (SetDestruct :none)
              destruct-set $ #{}
            quote $ assert= 2 $ match
              destruct-set $ #{} 2
              (:some item _rest) item
              (:none) 0
          :schema $ quote $ Fn (Set T)
            -> $ SetDestruct T
            :generics T
          :tests $ []
            %{} 'TestEntry (:name |splits-item-and-remainder)
              :code $ quote $ do
                assert= (:: :parts true 2)
                  match
                    destruct-set $ #{} 1 2 3
                    (:none) (:: :empty)
                    (:some item tail)
                      :: :parts (number? item) (count tail)
                assert= (:: :empty)
                  match
                    destruct-set $ #{}
                    (:none) (:: :empty)
                    (:some item tail)
                      :: :parts (number? item) (count tail)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |forwards-without-naming-result-type)
              :code $ quote $ let
                  data $ #{} 1
                assert= (destruct-set data) (&set:destruct data)
              :tags $ #{} :core :unit
        'destruct-str $ %{} 'CodeEntry
          :doc "|Split a string into the nominal StringDestruct enum."
          :code $ quote $ defn destruct-str (s)
            if (&= s |) (StringDestruct :none)
              StringDestruct :some (&str:slice s 0 1) (&str:rest s)
          :examples $ []
            quote $ assert= (StringDestruct :some |1 |23) (destruct-str |123)
            quote $ assert= (StringDestruct :none) (destruct-str |)
          :schema $ quote $ Fn String (-> StringDestruct)
          :tests $ [] $ %{} 'TestEntry (:name |splits-non-empty-and-empty)
            :code $ quote $ do
              assert= (:: :parts |1 |23)
                match (destruct-str |123)
                  (:none) (:: :empty)
                  (:some s0 ss) (:: :parts s0 ss)
              assert= (:: :empty)
                match (destruct-str |)
                  (:none) (:: :empty)
                  (:some s0 ss) (:: :parts s0 ss)
            :tags $ #{} :core :unit
        'difference $ %{} 'CodeEntry
          :doc "|Returns the set difference of base and all other sets"
          :code $ quote $ defn difference (base & xs)
            reduce xs base $ fn (acc item) (&difference acc item)
          :examples $ []
            quote $ assert= (#{} 1)
              difference (#{} 1 2 3) (#{} 2 3 4)
            quote $ assert= (#{} 1 2)
              difference (#{} 1 2 3 4) (#{} 3 4 5)
          :schema $ quote $ Fn (Set T)
            & $ Set T
            -> $ Set T
            :generics T
          :tests $ [] $ %{} 'TestEntry (:name |subtracts-all-sets)
            :code $ quote $ assert= (#{} 3)
              difference (#{} 1 2 3) (#{} 1) (#{} 2)
            :tags $ #{} :core :unit
        'disjoint? $ %{} 'CodeEntry (:doc "|判断两个 Set<T> 是否不相交（不包含任何公共元素）；空集与任意同类型集合均不相交。")
          :code $ quote $ defn disjoint? (xs ys)
            let
                xs-smaller $ <= (&set:count xs) (&set:count ys)
                small $ if xs-smaller xs ys
                large $ if xs-smaller ys xs
              loop
                  items $ &set:to-list small
                fn-type $ Fn (List T) (-> Bool)
                if (&list:empty? items) true $ if
                  &set:includes? large $ &list:nth items 0
                  , false $ recur (&list:rest items)
          :examples $ [] $ quote
            disjoint? (#{} 1 2) (#{} 3 4)
          :schema $ quote $ Fn (Set T) (Set T) (-> Bool) (:generics T)
          :tests $ [] $ %{} 'TestEntry (:name |checks-disjoint-relation-and-method-syntax)
            :code $ quote $ let
                a $ #{} 1 2
                b $ #{} 3 4 5
                c $ #{} 2 3
                empty-s $ assert-type (#{}) (Set Number)
                res-fn $ disjoint? a b
                res-method $ .disjoint? b a
              assert-type res-fn Bool
              assert-type res-method Bool
              assert= true res-fn
              assert= true res-method
              assert= true $ .disjoint? a empty-s
              assert= true $ .disjoint? empty-s a
              assert= true $ .disjoint? empty-s empty-s
              assert= false $ .disjoint? a c
              assert= false $ .disjoint? b c
              assert= false $ .disjoint? a a
            :tags $ #{} :core :unit
        'dissoc $ %{} 'CodeEntry
          :code $ quote $ defn dissoc (x k & rest-keys)
            if (&list:empty? rest-keys) (.dissoc x k)
              if (list? x) (raise "|dissoc on a list expected exactly one index")
                foldl rest-keys (.dissoc x k)
                  fn (acc next-k) (.dissoc acc next-k)
          :schema $ quote $ Fn T T::Key (& T::Key) (-> T) (:generics T)
            :where $ T Dissociable
          :tests $ []
            %{} 'TestEntry (:name |removes-multiple-map-keys)
              :code $ quote $ assert= (&{} :d 5)
                dissoc
                  &{} :a 1 :b 2 :c 3 :d 5
                  , :a :b :c
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |ignores-missing-map-key)
              :code $ quote $ assert= (&{} :a 1)
                dissoc (&{} :a 1) :missing
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |spreads-list-keys)
              :code $ quote $ assert=
                {} $ :c 3
                dissoc
                  {} (:a 1) (:b 2) (:c 3)
                  , & $ [] :a :b
              :tags $ #{} :core :spread-boundary :unit
            %{} 'TestEntry (:name |explicitly-converts-set-keys)
              :code $ quote $ assert=
                {} $ :c 3
                dissoc
                  {} (:a 1) (:b 2) (:c 3)
                  , & $ .to-list $ #{} :a :b
              :tags $ #{} :core :spread-boundary :unit
            %{} 'TestEntry (:name |preserves-unspread-arguments)
              :code $ quote $ assert=
                {} $ :d 4
                dissoc
                  {} (:a 1) (:b 2) (:c 3) (:d 4)
                  , :a & ([] :b) :c
              :tags $ #{} :core :spread-boundary :unit
            %{} 'TestEntry (:name |supports-multiple-list-spreads)
              :code $ quote $ assert=
                {} $ :c 3
                dissoc
                  {} (:a 1) (:b 2) (:c 3)
                  , & ([] :a) & $ [] :b
              :tags $ #{} :core :spread-boundary :unit
            %{} 'TestEntry (:name |empty-list-spread-keeps-map)
              :code $ quote $ assert=
                {} $ :a 1
                dissoc
                  {} $ :a 1
                  , :missing & $ []
              :tags $ #{} :core :spread-boundary :unit
            %{} 'TestEntry (:name |local-function-list-spread)
              :code $ quote $ assert= 6
                let
                    sum $ fn (x y z) (+ x y z)
                  sum & $ [] 1 2 3
              :tags $ #{} :core :spread-boundary :unit
            %{} 'TestEntry (:name |preserves-heterogeneous-list-spread)
              :code $ quote $ assert= ([] 1 |two)
                [] & $ [] 1 |two
              :tags $ #{} :core :spread-boundary :unit
            %{} 'TestEntry (:expect-trap |spread-failed) (:name |fixed-call-spread-evaluates-arguments-once)
              :code $ quote $ do
                assert= ([] 3 |ab)
                  let
                      *order $ ref |
                      f $ fn (a b)
                        fn-type $ Fn Number Number $ -> Number
                        + a b
                      result $ f & $ []
                        do
                          reset! *order $ str @*order |a
                          , 1
                        do
                          reset! *order $ str @*order |b
                          , 2
                    [] result @*order
                let
                    *order $ ref |
                    result $
                      do
                        reset! *order $ str @*order |r
                        {} (|a 1) (|b 2) (|c 3) (|d 4)
                      , .dissoc
                        do
                          reset! *order $ str @*order |a
                          , |a
                        , &
                          do
                            reset! *order $ str @*order |s
                            [] |b
                          do
                            reset! *order $ str @*order |c
                            , |c
                  assert=
                    {} $ |d 4
                    , result
                  assert= |rasc @*order
                  reset! *order |
                  ({} (|a 1))
                    , .dissoc
                      do
                        reset! *order $ str @*order |a
                        , |a
                      , &
                        do (assert= |a @*order)
                          if true (raise |spread-failed) ([] |b)
                        do $ if true (raise |trailing-arg-must-not-run) |c
                  , &unit
              :tags $ #{} :core :spread-proof :unit
            %{} 'TestEntry (:name |fixed-call-direct-evaluates-arguments-once)
              :code $ quote $ assert= ([] 3 |ab)
                let
                    *order $ ref |
                    f $ fn (a b)
                      fn-type $ Fn Number Number $ -> Number
                      + a b
                    result $ f
                      do
                        reset! *order $ str @*order |a
                        , 1
                      do
                        reset! *order $ str @*order |b
                        , 2
                  [] result @*order
              :tags $ #{} :core :spread-proof :unit
            %{} 'TestEntry (:name |method-spread-keeps-fixed-and-tail-keys)
              :code $ quote $ let
                  m $ {} (|a 1) (|b 2) (|c 3)
                  expected $ {} $ |c 3
                  remove-tail $ fn (source key tail)
                    fn-type $ Fn (Map String Number) String (List String)
                      -> $ Map String Number
                    source .dissoc key & tail
                assert= expected $ m .dissoc |a & $ [] |b
                assert= expected $ .dissoc m |a & $ [] |b
                assert= expected $ remove-tail m |a $ [] |b
              :tags $ #{} :core :method-spread :unit
            %{} 'TestEntry (:name |method-spread-keeps-multiple-and-empty-lists)
              :code $ quote $ let
                  m $ {} (|a 1) (|b 2) (|c 3) (|d 4) (|e 5)
                assert=
                  {} $ |e 5
                  m .dissoc |a & ([] |b) |c & ([]) & $ [] |d
                assert= m $ m .dissoc |missing & $ []
              :tags $ #{} :core :method-spread :unit
            %{} 'TestEntry (:name |method-spread-keeps-other-collection-arguments)
              :code $ quote $ do
                assert= ([] 1 2 3 4)
                  ([] 1) .concat ([] 2) & $ [] ([] 3) ([] 4)
                assert=
                  {} (|a 1) (|b 2) (|c 3)
                  ({} (|a 1))
                    , .merge
                      {} $ |b 2
                      , & $ [] $ {} (|c 3)
              :tags $ #{} :core :method-spread :unit
            %{} 'TestEntry (:name |removes-list-index)
              :code $ quote $ assert= ([] 1 3)
                dissoc ([] 1 2 3) 1
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |evaluates-arguments-once-in-order)
              :code $ quote $ let
                  calls $ ref 0
                  make-map $ fn () (assert= 0 @calls) (swap! calls inc)
                    {} (:a 1) (:b 2) (:c 3)
                  make-k1 $ fn () (assert= 1 @calls) (swap! calls inc) :a
                  make-k2 $ fn () (assert= 2 @calls) (swap! calls inc) :b
                  result $ dissoc (make-map) (make-k1) (make-k2)
                assert-type result $ Map Tag Number
                assert=
                  {} $ :c 3
                  , result
                assert= 3 @calls
                let
                    list-calls $ ref 0
                    make-list $ fn () (assert= 0 @list-calls) (swap! list-calls inc) ([] 10 20 30)
                    make-idx $ fn () (assert= 1 @list-calls) (swap! list-calls inc) 1
                    list-result $ dissoc (make-list) (make-idx)
                  assert-type list-result $ List Number
                  assert= ([] 10 30) list-result
                  assert= 2 @list-calls
              :tags $ #{} :core :unit
        'distinct $ %{} 'CodeEntry
          :code $ quote $ defn distinct (x) (&list:distinct x)
          :schema $ quote $ Fn (List T)
            -> $ List T
            :generics T
            :where $ T Eq Hash
          :tests $ []
            %{} 'TestEntry (:name |keeps-first-occurrence-order)
              :code $ quote $ assert= ([] 1 2 3)
                distinct $ [] 1 2 3 1 2
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |supports-list-method-syntax)
              :code $ quote $ let
                  xs $ [] 3 1 2 1 3 2 4
                  res $ .distinct xs
                assert-type res $ List Number
                assert= ([] 3 1 2 4) res
              :tags $ #{} :core :unit
        'distinct-values $ %{} 'CodeEntry (:doc "|取得 Map 中去重后的值集合，返回 Set；重复值只出现一次，顺序不保证。")
          :code $ quote $ defn distinct-values (x)
            &list:to-set $ &map:vals x
          :examples $ []
            quote $ assert= (#{} 1 2)
              distinct-values $ {} (:a 1) (:b 2)
            quote $ assert= (#{})
              distinct-values $ {}
          :schema $ quote $ Fn (Map K V)
            -> $ Set V
            :generics K V
            :where $ V Eq Hash
          :tests $ []
            %{} 'TestEntry (:name |deduplicates-values)
              :code $ quote $ assert= (#{} 1 2)
                distinct-values $ &{} :a 1 :b 2 :c 2
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |empty-map)
              :code $ quote $ assert= (#{})
                distinct-values $ &{}
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |receiver-method)
              :code $ quote $ assert= (#{} 1 2)
                (&{} :a 1 :b 2 :c 2) .distinct-values
              :tags $ #{} :core :unit
        'do $ %{} 'CodeEntry
          :doc "|Evaluates expressions sequentially and returns the last result\nUseful for grouping side effects or multiple steps where only the final value matters."
          :code $ quote $ defmacro do (& body)
            ; println |body: $ format-to-lisp body
            if (empty? body) (raise "|empty do is not okay")
            quasiquote $ &let () $ ~@ body
          :examples $ []
            quote $ assert= 3 $ do (inc 1) (+ 1 2)
            quote $ assert= |world $ do (str |hello) (str |world)
          :schema $ quote $ Macro
            & $ Expr T
            -> $ Expr T
            :generics T
          :tags $ #{} :macro
          :tests $ []
            %{} 'TestEntry (:name |supports-multiple-fn-body-without-do)
              :code $ quote $ let
                  state $ ref 0
                  f $ fn () (reset! state 1) (deref state)
                assert= 1 $ assert-type (f) Number
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |supports-multiple-let-body-without-do)
              :code $ quote $ let
                  state $ ref 0
                assert= 1 $ let
                    x 1
                  reset! state x
                  assert-type (deref state) Number
              :tags $ #{} :core :unit
        'drop $ %{} 'CodeEntry
          :code $ quote $ defn drop (xs n)
            slice xs n $ Some $ &list:count xs
          :schema $ quote $ Fn (List T) Number
            -> $ List T
            :generics T
          :tests $ [] $ %{} 'TestEntry (:name |drops-list-prefix)
            :code $ quote $ assert= ([] 4 5 6 7 8 9)
              drop (range 10) 4
            :tags $ #{} :core :unit
        'drop-while $ %{} 'CodeEntry
          :doc "|从 List<T> 开头丢弃连续满足谓词 pred 的元素，遇到第一个不满足的元素即短路停止并返回剩余后缀 List<T>。"
          :code $ quote $ defn drop-while (xs0 pred)
            loop
                xs xs0
              fn-type $ Fn (List T)
                -> $ List T
              if (&list:empty? xs) xs $ if
                pred $ &list:nth xs 0
                recur $ &list:rest xs
                , xs
          :examples $ [] $ quote
            assert= ([] 3 1)
              drop-while ([] 1 2 3 1)
                fn (x) (< x 3)
          :schema $ quote $ Fn (List T)
            Fn T (-> Bool) (:features :pass)
            -> $ List T
            :generics T
          :tests $ []
            %{} 'TestEntry (:name |drops-prefix-while-predicate-holds)
              :code $ quote $ let
                  suffix $ drop-while ([] 1 2 3 4 5)
                    fn (x)
                      if (= x 4) (raise |drop-while-must-short-circuit) (< x 3)
                  all-dropped $ drop-while ([] 1 2 3)
                    fn (x) (< x 10)
                  none-dropped $ drop-while ([] 5 1 2)
                    fn (x) (< x 3)
                  empty-res $ drop-while
                    assert-type ([]) (List Number)
                    fn (_x) (raise |empty-drop-while) true
                assert-type suffix $ List Number
                assert= ([] 3 4 5) suffix
                assert= ([]) all-dropped
                assert= ([] 5 1 2) none-dropped
                assert= ([]) empty-res
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |supports-list-method-syntax)
              :code $ quote $ let
                  xs $ [] 1 2 3 4 1 2
                  res $ .drop-while xs $ fn (x) (< x 3)
                assert-type res $ List Number
                assert= ([] 3 4 1 2) res
              :tags $ #{} :core :unit
        'each $ %{} 'CodeEntry
          :doc "|Iterate over a collection, apply a function for side effects, and return Unit."
          :code $ quote $ defn each (xs f) (.each xs f)
          :examples $ [] $ quote
            assert= &unit $ each ([] 1 2 3)
              fn (x) (&+ x 1)
          :schema $ quote $ Fn T
            Fn T::Item (-> R) (:features :pass)
            -> Unit
            :generics T R
            :where $ T Iterable
          :tests $ []
            %{} 'TestEntry (:name |returns-unit-after-callbacks)
              :code $ quote $ assert= &unit
                each ([] 1 2)
                  fn (x) x
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |empty-does-not-call-callback)
              :code $ quote $ assert= &unit
                each ([])
                  fn (x) (raise |empty-each-called-callback)
              :tags $ #{} :core :unit
        'edn:format $ %{} 'CodeEntry
          :doc "|Format a closed `EdnValue` into Cirru EDN text. User code can also call `.to-edn` on `EdnValue`."
          :code $ quote $ defn edn:format (value)
            match value
              (:nil) "|do nil"
              (:bool b) (if b "|do true" "|do false")
              (:number n)
                str "|do " $ json-stringify n
              (:string s)
                str "|do " $ &edn:format-leaf $ &str:concat || s
              (:tag t)
                str "|do " $ &edn:format-leaf $ &str:concat |: t
              (:symbol s)
                str "|do " $ &edn:format-leaf $ &str:concat |' s
              (:list xs)
                if (&list:empty? xs) |[] $ str "|[] " $ join-string
                  &list:map xs $ fn (item)
                    fn-type $ Fn EdnValue $ -> String
                    &edn:format-expr item
                  , "| "
              (:set xs)
                if
                  &= 0 $ &set:count xs
                  , |#{} $ str "|#{} " $ join-string
                    &list:map (&set:to-list xs)
                      fn (item)
                        fn-type $ Fn EdnValue $ -> String
                        &edn:format-expr item
                    , "| "
              (:map m)
                if (&map:empty? m) |{} $ str "|{} " $ join-string
                  map-list-kv m $ fn (k v)
                    fn-type $ Fn EdnValue EdnValue $ -> String
                    str "|(" (&edn:format-expr k) "| " (&edn:format-expr v) "|)"
                  , "| "
          :examples $ [] $ quote
            edn:format $ EdnValue :list $ [] (EdnValue :tag |a) (EdnValue :number 1)
          :schema $ quote $ Fn EdnValue (-> String)
          :tags $ #{} :core :data
        'edn:parse $ %{} 'CodeEntry
          :doc "|Parse Cirru EDN text into closed nominal `Result<EdnValue, String>` without `Dynamic`. Syntax, overflow, or unsupported-form errors return `Result :err String`. Works across Native, JS, and WASM/WASI."
          :code $ quote $ defn edn:parse (source) (&try-parse-edn-value Result EdnValue source)
          :examples $ []
            quote $ edn:parse "|{} (:a 1) (:b ([] true nil))"
            quote $ edn:parse "|("
          :schema $ quote $ Fn String
            -> $ Result EdnValue String
          :tags $ #{} :core :data
        'empty $ %{} 'CodeEntry
          :code $ quote $ defn empty (x) (.empty x)
          :examples $ []
            quote $ assert= ([])
              empty $ [] 1 2 3
            quote $ assert= | $ empty |abc
          :schema $ quote $ Fn T (-> T) (:generics T)
            :where $ T Emptyable
          :tests $ []
            %{} 'TestEntry (:name |empties-number)
              :code $ quote $ assert= 0 (empty 1.1)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |empties-string-with-capability)
              :code $ quote $ assert= | (empty |Ada)
              :tags $ #{} :core :lexical-binder :unit
            %{} 'TestEntry (:name |preserves-list-member-contract)
              :code $ quote $ let
                  result $ empty $ [] 1 2
                assert-type result $ List Number
                assert= ([]) result
              :tags $ #{} :core :lexical-binder :unit
            %{} 'TestEntry (:name |preserves-map-key-value-contract)
              :code $ quote $ let
                  result $ empty $ &{} :name |Ada
                assert-type result $ Map Tag String
                assert= (&{}) result
              :tags $ #{} :core :lexical-binder :unit
            %{} 'TestEntry (:name |preserves-set-member-contract)
              :code $ quote $ let
                  result $ empty $ #{} |a |b
                assert-type result $ Set String
                assert= (#{}) result
              :tags $ #{} :core :lexical-binder :unit
            %{} 'TestEntry (:name |methods-preserve-primitive-empty-values)
              :code $ quote $ do
                assert= 0 $ .empty 17
                assert= | $ .empty |Ada
                assert= ([])
                  .empty $ [] 1
                assert= (&{})
                  .empty $ &{} :a 1
                assert= (#{})
                  .empty $ #{} 1
              :tags $ #{} :core :lexical-binder :unit
        'empty? $ %{} 'CodeEntry
          :doc "|Check whether a collection or string is empty. Nil is rejected instead of being treated as empty."
          :code $ quote $ defn empty? (x)
            if (list? x) (&list:empty? x)
              &let
                result $ .empty? x
                if (bool? result) result $ raise "|empty? expected a Bool from the receiver .empty? method"
          :examples $ []
            quote $ assert= true $ empty? ([])
            quote $ assert= false $ empty? ([] 1)
          :schema $ quote $ Fn T (-> Bool) (:generics T)
            :where $ T EmptyCheck
          :tests $ []
            %{} 'TestEntry (:name |recognizes-empty-map)
              :code $ quote $ assert= true
                empty? $ &{}
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |recognizes-empty-string)
              :code $ quote $ do
                assert= true $ empty? |
                assert= false $ empty? |a
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |recognizes-empty-set)
              :code $ quote $ do
                assert= true $ empty? $ #{}
                assert= false $ empty? $ #{} 1
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |empty-list-and-map)
              :code $ quote $ do
                assert= true $ empty? $ []
                assert= false $ empty? $ [] 1
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |proves-bool-on-typed-receivers)
              :code $ quote $ assert= ([] true false)
                []
                  assert-type
                    empty? $ &{}
                    , Bool
                  assert-type
                    empty? $ [] :a
                    , Bool
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |generic-empty-check-custom-and-higher-order)
              :code $ quote $ let
                  is-empty? $ fn (coll)
                    fn-type $ Fn T (-> Bool) (:generics T)
                      :where $ T EmptyCheck
                    empty? coll
                  apply-empty $ fn (pred coll)
                    fn-type $ Fn
                      Fn T $ -> Bool
                      , T (-> Bool) (:generics T)
                        :where $ T EmptyCheck
                    pred coll
                  *log $ ref $ [] :start
                  xss $ assert-type
                    [] ([]) ([] 1)
                    List $ List Number
                assert= true $ is-empty? $ []
                assert= false $ is-empty? $ [] 1
                assert= true $ is-empty? $ {}
                assert= false $ is-empty? $ {} (:a 1)
                assert= true $ is-empty? $ #{}
                assert= false $ is-empty? $ #{} :a
                assert= true $ is-empty? |
                assert= false $ is-empty? |a
                assert= true $ apply-empty empty? $ []
                assert= false $ apply-empty empty? $ [] 1
                assert= ([] true false) (map xss empty?)
                assert= false $ empty? $ do
                  swap! *log $ fn (xs) (append xs :empty-arg)
                  [] 1
                assert= ([] :start :empty-arg) @*log
              :tags $ #{} :core :unit
        'encode-map-as $ %{} 'CodeEntry
          :doc "|Encode a typed value into the open data shape that `decode-map-as` reads back, so `decode-map-as (encode-map-as x T) T` equals `x`. Syntax: (encode-map-as value TypeExpr). Structs become tag-keyed maps; an `Option :some x` struct field stores `x` and an `Option :none` field is left out. Enum values keep their nominal form with encoded payloads; lists, tuples, sets, maps and union members are encoded by their declared shape. The value must already have the declared type: a known mismatch is rejected during preprocessing with E_CODEC_DERIVE; in native and JavaScript, a union whose members share one map shape fails at runtime instead of encoding ambiguously, while WASM and WASI reject `Union`, `Ref`, `Symbol`, `Buffer`, and `CirruQuote` shape nodes during compilation with E_WASM_EDN_SHAPE before evaluating the value. Use `format-cirru-edn` or `calcit.js/to-js-data` on the result to write it out."
          :code $ quote $ def encode-map-as &runtime-implementation
          :examples $ [] $ quote
            assert=
              {} (:code 200) (:message |ok)
                :body $ {} $ :kind :json
              encode-map-as
                RuntimeMapResponse :code 200 :message (Some |ok) :body
                  {} $ :kind :json
                  , :meta None
                RuntimeMapResponse $ Map Tag Tag
          :schema $ quote $ Fn T Syntax (-> Dynamic) (:generics T) (:open :decode)
          :tags $ #{} :builtin :internal :meta :syntax
          :tests $ []
            %{} 'TestEntry (:name |round-trips-struct-and-option)
              :code $ quote $ do
                let
                    full $ RuntimeMapResponse :code 202 :message (Some |ok) :body
                      {} $ :kind :json
                      , :meta $ Some (RuntimeMapMeta :kind :nested)
                    missing $ RuntimeMapResponse :code 204 :message None :body
                      {} $ :kind :json
                      , :meta None
                  assert=
                    {} (:code 202) (:message |ok)
                      :body $ {} $ :kind :json
                      :meta $ {} $ :kind :nested
                    encode-map-as full $ RuntimeMapResponse $ Map Tag Tag
                  assert=
                    {} (:code 204)
                      :body $ {} $ :kind :json
                    encode-map-as missing $ RuntimeMapResponse $ Map Tag Tag
                  assert= full $ decode-map-as
                    encode-map-as full $ RuntimeMapResponse $ Map Tag Tag
                    RuntimeMapResponse $ Map Tag Tag
                  assert= missing $ decode-map-as
                    encode-map-as missing $ RuntimeMapResponse $ Map Tag Tag
                    RuntimeMapResponse $ Map Tag Tag
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |encodes-structs-inside-enum-payloads)
              :code $ quote $ do
                let
                    meta $ %{} RuntimeMapMeta $ :kind :nested
                    ok $ Result :ok meta
                    rows $ [] meta meta
                  assert=
                    Result :ok $ {} $ :kind :nested
                    encode-map-as ok $ Result RuntimeMapMeta String
                  assert= ok $ decode-map-as
                    encode-map-as ok $ Result RuntimeMapMeta String
                    Result RuntimeMapMeta String
                  assert=
                    []
                      {} $ :kind :nested
                      {} $ :kind :nested
                    encode-map-as rows $ List RuntimeMapMeta
                  assert= None $ encode-map-as None $ Option RuntimeMapMeta
                  assert= 7 $ encode-map-as (Some 7) (Option Number)
                  assert= (Some 7)
                    decode-map-as
                      encode-map-as (Some 7) (Option Number)
                      Option Number
                  assert= (Some None)
                    encode-map-as (Some None) (Option Dynamic)
                  assert= (Some None)
                    decode-map-as
                      encode-map-as (Some None) (Option Dynamic)
                      Option Dynamic
                  assert= 7 $ encode-map-as (Some 7) (Option Dynamic)
                  assert= (Some 7)
                    decode-map-as
                      encode-map-as (Some 7) (Option Dynamic)
                      Option Dynamic
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |round-trips-json-codec)
              :code $ quote $ do
                let
                    present $ %{} MapEntry (:key |count)
                      :value $ Some 42
                    absent $ %{} MapEntry (:key |empty) (:value None)
                    ok-entry $ Result :ok $ %{} MapEntry (:key |ok) (:value 7)
                    encoded-present $ encode-map-as present $ MapEntry String (Option Number)
                    encoded-absent $ encode-map-as absent $ MapEntry String (Option Number)
                    encoded-ok $ encode-map-as ok-entry $ Result (MapEntry String Number) String
                    json-present $ json-stringify encoded-present
                    json-absent $ json-pretty encoded-absent
                    json-ok $ json-stringify encoded-ok
                    parsed-present $ .unwrap-or (json:parse json-present) (JsonValue :null)
                    parsed-absent $ .unwrap-or (json:parse json-absent) (JsonValue :null)
                  assert= (Result :ok present)
                    try-decode-map-as parsed-present $ MapEntry String $ Option Number
                  assert= absent $ decode-map-as parsed-absent $ MapEntry String (Option Number)
                  assert= present $ decode-map-as parsed-present $ MapEntry String (Option Number)
                  assert= "|[\"ok\",{\"key\":\"ok\",\"value\":7}]" json-ok
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |stage22-closed-nested-shapes-roundtrip)
              :code $ quote $ let
                  meta $ RuntimeMapMeta :kind :nested
                  entry-some $ MapEntry :key |item :value $ Some meta
                  entry-none $ MapEntry :key |empty :value None
                  ok-res $ Result :ok entry-some
                  err-res $ Result :err |failed
                  nested-map $ {}
                    |first $ [] meta
                    |second $ [] $ RuntimeMapMeta :kind :leaf
                assert= (Result :ok meta)
                  try-decode-map-as (encode-map-as meta RuntimeMapMeta) RuntimeMapMeta
                assert= (Result :ok entry-some)
                  try-decode-map-as
                    encode-map-as entry-some $ MapEntry String $ Option RuntimeMapMeta
                    MapEntry String $ Option RuntimeMapMeta
                assert= (Result :ok entry-none)
                  try-decode-map-as
                    encode-map-as entry-none $ MapEntry String $ Option RuntimeMapMeta
                    MapEntry String $ Option RuntimeMapMeta
                assert= (Result :ok ok-res)
                  try-decode-map-as
                    encode-map-as ok-res $ Result
                      MapEntry String $ Option RuntimeMapMeta
                      , String
                    Result
                      MapEntry String $ Option RuntimeMapMeta
                      , String
                assert= (Result :ok err-res)
                  try-decode-map-as
                    encode-map-as err-res $ Result
                      MapEntry String $ Option RuntimeMapMeta
                      , String
                    Result
                      MapEntry String $ Option RuntimeMapMeta
                      , String
                assert= (Result :ok nested-map)
                  try-decode-map-as
                    encode-map-as nested-map $ Map String $ List RuntimeMapMeta
                    Map String $ List RuntimeMapMeta
              :tags $ #{} :core :stage22 :unit
            %{} 'TestEntry (:name |infers-closed-encoded-shapes)
              :code $ quote $ let
                  meta $ RuntimeMapMeta :kind :nested
                  rows $ [] meta
                  ok-meta $ Result :ok meta
                  enc-meta $ encode-map-as meta RuntimeMapMeta
                  enc-rows $ encode-map-as rows $ List RuntimeMapMeta
                  enc-ok $ encode-map-as ok-meta $ Result RuntimeMapMeta String
                assert-type enc-meta $ Map Tag Tag
                assert-type enc-rows $ List $ Map Tag Tag
                assert-type enc-ok $ Result (Map Tag Tag) String
                assert= (Result :ok meta) (try-decode-map-as enc-meta RuntimeMapMeta)
                assert= (Result :ok rows)
                  try-decode-map-as enc-rows $ List RuntimeMapMeta
                assert= (Result :ok ok-meta)
                  try-decode-map-as enc-ok $ Result RuntimeMapMeta String
              :tags $ #{} :core :unit
        'ends-with? $ %{} 'CodeEntry
          :doc "|internal function for checking string suffix\nSyntax: (ends-with? s suffix)\nParams: s (string), suffix (string)\nReturns: boolean\nReturns true if string ends with suffix"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn String String (-> Bool)
          :tags $ #{} :builtin :internal
          :tests $ [] $ %{} 'TestEntry (:name |checks-suffix)
            :code $ quote $ do
              assert= true $ ends-with? |01234 |34
              assert= false $ ends-with? |01234 |23
            :tags $ #{} :core :unit
        'enum-def? $ %{} 'CodeEntry
          :doc "|Predicate that checks whether a value is an enum definition."
          :code $ quote $ defn enum-def? (x)
            &= (&type-of x) :enum-def
          :examples $ []
            quote $ assert= true $ enum-def? Option
            quote $ assert= false $ enum-def? (Result :ok 1)
          :schema $ quote $ Fn T (-> Bool) (:generics T) (:guard EnumDef)
          :tags $ #{} :dynamic
        'enum-definition $ %{} 'CodeEntry (:doc "|Return Option<EnumDef> for an enum value.")
          :code $ quote $ defn enum-definition (tuple) (&enum:definition tuple)
          :examples $ []
            quote $ assert= (Some Option)
              enum-definition $ Some 1
            quote $ assert= None $ enum-definition (:: :plain 1)
          :schema $ quote $ Fn T
            -> $ Option EnumDef
            :generics T
          :tests $ []
            %{} 'TestEntry (:name |distinct-definition-names)
              :code $ quote $ let
                  left $ defenum Left $ :item String
                  right $ defenum Right $ :item String
                  alias left
                  equal-definition? $ fn (a b)
                    fn-type $ Fn EnumDef EnumDef $ -> Bool
                    = a b
                assert= false $ equal-definition? left right
                assert= true $ equal-definition? left alias
                assert= -1 $ &compare left right
                assert= 1 $ &compare right left
              :tags $ #{} :enum-definition-equality :unit
            %{} 'TestEntry (:name |definition-schema-equality)
              :code $ quote $ let
                  original $ defenum Entry $ :item String
                  equivalent $ defenum Entry $ :item String
                  different $ defenum Entry $ :item Number
                  arity $ defenum Entry $ :item String String
                  equal-definition? $ fn (a b)
                    fn-type $ Fn EnumDef EnumDef $ -> Bool
                    = a b
                assert= true $ equal-definition? original equivalent
                assert= false $ equal-definition? original different
                assert= false $ equal-definition? original arity
                assert= (&hash original) (&hash equivalent)
                assert= 0 $ &compare original equivalent
                assert= 1 $ &compare original different
                assert= -1 $ &compare original arity
              :tags $ #{} :enum-definition-equality :unit
            %{} 'TestEntry (:name |definition-collection-keys)
              :code $ quote $ let
                  original $ defenum Entry $ :item String
                  equivalent $ defenum Entry $ :item String
                  different $ defenum Entry $ :item Number
                  entries $ {} (original |text) (different |number)
                assert= 2 $ count entries
                assert= (Some |text) (get entries equivalent)
                assert= (Some |number) (get entries different)
                assert= 2 $ count $ #{} original equivalent different
              :tags $ #{} :enum-definition-equality :unit
        'enum? $ %{} 'CodeEntry
          :doc "|Predicate that checks enum values. Passing an EnumDef reports a migration error. Prefer nominal `match` on `defenum`/`defunion` in application code."
          :code $ quote &runtime-implementation
          :examples $ []
            quote $ assert= true $ enum? (Result :ok 1)
            quote $ assert= false $ enum?
              {} $ :ok 1
          :schema $ quote $ Fn T (-> Bool) (:generics T)
          :tags $ #{} :builtin :dynamic :internal
          :tests $ []
            %{} 'TestEntry (:name |keeps-generic-input-open-after-branch-join)
              :code $ quote $ let
                  classify $ fn (data)
                    fn-type $ Fn T (-> Tag) (:generics T)
                    let
                        op $ if (enum? data) data data
                      if (enum? op) :enum :other
                assert= ([] :other :other :enum)
                  [] (classify 1)
                    classify $ [] 1
                    classify $ Some 1
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |anonymous-head-identity)
              :code $ quote $ do
                assert= false $ &= (:: true) (:: :AAA)
                assert= true $ &= (:: true 3) (:: true 3)
                assert= false $ &= (:: false) (:: true)
                assert= true $ bool? $ &enum:nth (:: false) 0
                assert= false $ tag? $ &enum:nth (:: false) 0
                assert= true $ tag? $ &enum:nth (:: :AAA) 0
                assert= false $ bool? $ &enum:nth (:: :AAA) 0
              :tags $ #{} :enum-head-identity :unit
            %{} 'TestEntry (:name |narrows-generic-typevar-in-open-decode)
              :code $ quote $ let
                  is-option? $ fn (value)
                    fn-type $ Fn V (-> Bool) (:generics V) (:open :decode)
                    if (enum? value)
                      &= (&enum:definition value) (Some Option)
                      , false
                  enum-arity $ fn (value)
                    fn-type $ Fn V (-> Number) (:generics V) (:open :decode)
                    if (enum? value) (&enum:count value) 0
                  describe-enum $ fn (value)
                    fn-type $ Fn V (-> Tag) (:generics V) (:open :decode)
                    if (enum? value)
                      match value
                        (:some _) :some-variant
                        (:none) :none-variant
                        _ :other-enum
                      , :not-enum
                assert= true $ is-option? $ Some 42
                assert= true $ is-option? None
                assert= false $ is-option? $ Result :ok 1
                assert= false $ is-option? 42
                assert= 2 $ enum-arity $ Some 42
                assert= 1 $ enum-arity None
                assert= 0 $ enum-arity |text
                assert= :some-variant $ describe-enum $ Some 42
                assert= :none-variant $ describe-enum None
                assert= :other-enum $ describe-enum $ Result :ok 1
                assert= :not-enum $ describe-enum 42
              :tags $ #{} :core :unit
        'enumerate $ %{} 'CodeEntry
          :doc "|将 List<T> 的每个元素与其从 0 开始的索引配对，返回新 List<Tuple<Number, T>>。"
          :code $ quote $ defn enumerate (xs0)
            map-indexed xs0 $ fn (idx item)
              fn-type $ Fn Number T $ -> (Tuple Number T)
              [] idx item
          :examples $ [] $ quote
            assert=
              [] ([] 0 |a) ([] 1 |b)
              enumerate $ [] |a |b
          :schema $ quote $ Fn (List T)
            -> $ List $ Tuple Number T
            :generics T
          :tests $ []
            %{} 'TestEntry (:name |pairs-elements-with-zero-based-indices)
              :code $ quote $ let
                  indexed $ enumerate $ [] |a |b |c
                  empty-res $ enumerate $ assert-type ([]) (List String)
                assert-type indexed $ List $ Tuple Number String
                assert-type empty-res $ List $ Tuple Number String
                assert= 3 $ .len indexed
                let[] (i0 v0) (&list:nth indexed 0) (assert= 0 i0) (assert= |a v0)
                let[] (i1 v1) (&list:nth indexed 1) (assert= 1 i1) (assert= |b v1)
                let[] (i2 v2) (&list:nth indexed 2) (assert= 2 i2) (assert= |c v2)
                assert= ([]) empty-res
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |supports-list-method-syntax)
              :code $ quote $ let
                  xs $ [] |x |y
                  res $ .enumerate xs
                assert-type res $ List $ Tuple Number String
                assert=
                  [] ([] 0 |x) ([] 1 |y)
                  , res
              :tags $ #{} :core :unit
        'env-map $ %{} 'CodeEntry (:doc "|返回包含所有环境变量的 Map<String, String>。")
          :code $ quote $ defn env-map () (&env-map)
          :schema $ quote $ Fn
            -> $ Map String String
            :features :io
          :tags $ #{} :env :io :wasi
          :tests $ [] $ %{} 'TestEntry (:name |returns-string-map)
            :code $ quote $ let
                env $ env-map
              assert= true $ map? env
              assert= true $ every? (.keys env) string?
              assert= true $ every? (.distinct-values env) string?
            :tags $ #{} :core :env :unit
        'even? $ %{} 'CodeEntry (:doc "|check if number is even?")
          :code $ quote $ defn even? (n)
            &= 0 $ &number:rem n 2
          :schema $ quote $ Fn Number (-> Bool)
        'every? $ %{} 'CodeEntry
          :doc "|Checks whether every element of a collection satisfies a predicate, short-circuiting on the first failure."
          :code $ quote $ defn every? (xs f) (.every? xs f)
          :examples $ []
            quote $ assert= true $ every? ([] 2 4 6)
              defn %even (x)
                &= 0 $ .rem x 2
            quote $ assert= false $ every? ([] 1 2 3)
              defn %gt1 (x) (&> x 1)
          :schema $ quote $ Fn T
            Fn T::Item (-> Bool) (:features :pass)
            -> Bool
            :generics T
            :where $ T Iterable
          :tests $ []
            %{} 'TestEntry (:name |checks-every-set-member)
              :code $ quote $ assert= true
                every? (#{} 1 2 3)
                  fn (x) (> x 0)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |checks-every-list-member)
              :code $ quote $ assert= true
                every? ([] 1 2 3 4)
                  fn (x) (> x 0)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |short-circuits-list-set-and-map)
              :code $ quote $ let
                  calls $ ref 0
                  predicate $ fn (item)
                    reset! calls $ inc $ deref calls
                    , false
                assert= false $ every? ([] 1 2 3) predicate
                assert= 1 $ deref calls
                reset! calls 0
                assert= false $ every? (#{} 1 2 3) predicate
                assert= 1 $ deref calls
                reset! calls 0
                assert= false $ every?
                  {} (:a 1) (:b 2) (:c 3)
                  , predicate
                assert= 1 $ deref calls
                reset! calls 0
                assert= true $ every? ([]) predicate
                assert= true $ every? (#{}) predicate
                assert= true $ every? ({}) predicate
                assert= 0 $ deref calls
              :tags $ #{} :unit
        'exclude $ %{} 'CodeEntry
          :doc "|Removes values from a collection by repeatedly calling `&exclude` for each provided item."
          :code $ quote $ defn exclude (base & xs)
            reduce xs base $ fn (acc item) (&exclude acc item)
          :schema $ quote $ Fn (Set T) (& T)
            -> $ Set T
            :generics T
          :tests $ []
            %{} 'TestEntry (:name |removes-set-members)
              :code $ quote $ assert= (#{} 3)
                exclude (#{} 1 2 3) 1 2
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |distinguishes-disjoint-scalar-kinds)
              :code $ quote $ do
                assert= (#{} 2)
                  &exclude (#{} 1 2) 1
                assert= (#{} 1)
                  &exclude
                    do (println |receiver) (#{} 1)
                    do (println |target) true
                assert= (#{} false)
                  &exclude (#{} false) 0
                assert= (#{} :alpha)
                  &exclude (#{} :alpha) 78
                assert= (#{})
                  &exclude (#{}) false
              :tags $ #{} :core :unit
        'ffi-response:reject $ %{} 'CodeEntry
          :doc "|Reject a wrapped native async response exactly once."
          :code $ quote $ defn ffi-response:reject (self value)
            &ffi-response-reject (:raw self) value
          :schema $ quote $ Fn FfiResponse T (-> Unit) (:generics T)
          :tags $ #{} :effect :ffi :internal :native-ffi
          :tests $ [] $ %{} 'TestEntry (:name |method-preserves-capability-error)
            :code $ quote $ assert= true
              try
                do
                  .reject!
                    ffi:response $ unsafe-coerce nil 'NativeAsyncCapability
                    , |value
                  , false
                fn (message)
                  fn-type $ Fn String $ -> Bool
                  and
                    or (.includes? message |capability) (.includes? message |NativeAsyncCapability)
                    if
                      = :js $ &get-calcit-backend
                      .includes? message |&ffi-response-reject
                      , true
            :tags $ #{} :core :unit
        'ffi-response:resolve $ %{} 'CodeEntry
          :doc "|Resolve a wrapped native async response exactly once."
          :code $ quote $ defn ffi-response:resolve (self value)
            &ffi-response-resolve (:raw self) value
          :schema $ quote $ Fn FfiResponse T (-> Unit) (:generics T)
          :tags $ #{} :effect :ffi :internal :native-ffi
          :tests $ [] $ %{} 'TestEntry (:name |method-preserves-capability-error)
            :code $ quote $ assert= true
              try
                do
                  .resolve!
                    ffi:response $ unsafe-coerce nil 'NativeAsyncCapability
                    , |value
                  , false
                fn (message)
                  fn-type $ Fn String $ -> Bool
                  and
                    or (.includes? message |capability) (.includes? message |NativeAsyncCapability)
                    if
                      = :js $ &get-calcit-backend
                      .includes? message |&ffi-response-resolve
                      , true
            :tags $ #{} :core :unit
        'ffi-task:cancel $ %{} 'CodeEntry
          :doc "|Cancel a wrapped native async task with the default reason. Validate and preserve the actual native Unit result; host errors propagate."
          :code $ quote $ defn ffi-task:cancel (self)
            decode-map-as
              &ffi-task-cancel $ :raw self
              , 'Unit
          :schema $ quote $ Fn FfiTask (-> Unit)
          :tags $ #{} :effect :ffi :internal :native-ffi
          :tests $ []
            %{} 'TestEntry (:name |checked-unit-preserves-actual-value)
              :code $ quote $ assert= &unit (decode-map-as &unit 'Unit)
              :tags $ #{} :cancel-proof :core :unit
            %{} 'TestEntry
              :expect-trap "|decode-map-as failed at $: expected &unit, got nil"
              :name |checked-unit-rejects-nil
              :code $ quote $ decode-map-as nil 'Unit
              :tags $ #{} :cancel-proof :core :unit
            %{} 'TestEntry
              :expect-trap "|decode-map-as failed at $: expected &unit, got number"
              :name |checked-unit-rejects-number
              :code $ quote $ decode-map-as 1 'Unit
              :tags $ #{} :cancel-proof :core :unit
            %{} 'TestEntry
              :expect-trap "|decode-map-as failed at $: expected &unit, got string"
              :name |checked-unit-rejects-string
              :code $ quote $ decode-map-as |wrong 'Unit
              :tags $ #{} :cancel-proof :core :unit
            %{} 'TestEntry (:name |default-method-preserves-capability-error)
              :code $ quote $ assert= true
                try
                  do
                    .cancel! $ ffi:task $ unsafe-coerce nil 'NativeAsyncCapability
                    , false
                  fn (message)
                    fn-type $ Fn String $ -> Bool
                    or (.includes? message |capability) (.includes? message |NativeAsyncCapability)
              :tags $ #{} :cancel-proof :core :unit
        'ffi-task:cancel-with $ %{} 'CodeEntry
          :doc "|Cancel a wrapped native async task with an explicit EDN-compatible reason. Evaluate the reason and native cancellation once, validate the actual Unit result, and preserve host errors."
          :code $ quote $ defn ffi-task:cancel-with (self reason)
            decode-map-as
              &ffi-task-cancel (:raw self) reason
              , 'Unit
          :schema $ quote $ Fn FfiTask T (-> Unit) (:generics T)
          :tags $ #{} :effect :ffi :internal :native-ffi
          :tests $ []
            %{} 'TestEntry (:name |explicit-method-preserves-capability-error)
              :code $ quote $ assert= true
                try
                  do
                    .cancel-with!
                      ffi:task $ unsafe-coerce nil 'NativeAsyncCapability
                      , :shutdown
                    , false
                  fn (message)
                    fn-type $ Fn String $ -> Bool
                    or (.includes? message |capability) (.includes? message |NativeAsyncCapability)
              :tags $ #{} :cancel-proof :core :unit
            %{} 'TestEntry (:name |reason-evaluates-once-before-host-error)
              :code $ quote $ let
                  attempts $ ref 0
                assert= true $ try
                  do
                    .cancel-with!
                      ffi:task $ unsafe-coerce nil 'NativeAsyncCapability
                      let ()
                        reset! attempts $ inc $ deref attempts
                        , :shutdown
                    , false
                  fn (message)
                    fn-type $ Fn String $ -> Bool
                    or (.includes? message |capability) (.includes? message |NativeAsyncCapability)
                assert=
                  if
                    = :js $ &get-calcit-backend
                    , 1 0
                  deref attempts
              :tags $ #{} :cancel-proof :core :unit
            %{} 'TestEntry (:name |reason-error-propagates-before-host-call)
              :code $ quote $ assert= true
                try
                  do
                    .cancel-with!
                      ffi:task $ unsafe-coerce nil 'NativeAsyncCapability
                      raise |cancel-reason-failed
                    , false
                  fn (message)
                    fn-type $ Fn String $ -> Bool
                    if
                      = :js $ &get-calcit-backend
                      = message |cancel-reason-failed
                      .includes? message |NativeAsyncCapability
              :tags $ #{} :cancel-proof :core :unit
        'ffi:response $ %{} 'CodeEntry
          :doc "|Wrap a host-issued NativeAsyncCapability response handle at a native FFI adapter boundary into the closed nominal FfiResponse struct."
          :code $ quote $ defn ffi:response (raw) (FfiResponse :raw raw)
          :examples $ []
            quote $ fn (raw)
              fn-type $ Fn NativeAsyncCapability $ -> FfiResponse
              ffi:response raw
            quote $ fn (raw)
              fn-type $ Fn NativeAsyncCapability $ ->
                Fn $ -> Unit
              let
                  response $ ffi:response raw
                fn () $ response.resolve! :ok
            quote $ fn (raw)
              fn-type $ Fn NativeAsyncCapability $ ->
                Fn $ -> Unit
              let
                  response $ ffi:response raw
                fn () $ response.reject! :error
          :schema $ quote $ Fn NativeAsyncCapability (-> FfiResponse)
          :tags $ #{} :core :ffi :native-ffi
          :tests $ []
            %{} 'TestEntry (:name |wraps-response-capability)
              :code $ quote $ let
                  wrap $ fn (raw)
                    fn-type $ Fn NativeAsyncCapability $ -> FfiResponse
                    let
                        response $ ffi:response raw
                      assert-type response 'FfiResponse
                      , response
                assert-type wrap $ Fn NativeAsyncCapability $ -> FfiResponse
                , true
              :tags $ #{} :unit
            %{} 'TestEntry (:name |effect-method-contract)
              :code $ quote $ let
                  wrap $ fn (raw)
                    fn-type $ Fn NativeAsyncCapability $ -> Bool
                    let
                        response $ ffi:response raw
                        resolve $ fn () $ response.resolve! :ok
                        reject $ fn () $ response.reject! :error
                      assert-type resolve $ Fn $ -> Unit
                      assert-type reject $ Fn $ -> Unit
                      , true
                assert-type wrap $ Fn NativeAsyncCapability $ -> Bool
                , true
              :tags $ #{} :unit
        'ffi:task $ %{} 'CodeEntry
          :doc "|Wrap a host-issued NativeAsyncCapability task handle at a native FFI adapter boundary into the closed nominal FfiTask struct."
          :code $ quote $ defn ffi:task (raw) (FfiTask :raw raw)
          :examples $ []
            quote $ fn (raw)
              fn-type $ Fn NativeAsyncCapability $ -> FfiTask
              ffi:task raw
            quote $ fn (raw)
              fn-type $ Fn NativeAsyncCapability $ ->
                Fn $ -> Unit
              let
                  task $ ffi:task raw
                fn () $ task.cancel!
            quote $ fn (raw)
              fn-type $ Fn NativeAsyncCapability $ ->
                Fn $ -> Unit
              let
                  task $ ffi:task raw
                fn () $ task.cancel-with! :shutdown
          :schema $ quote $ Fn NativeAsyncCapability (-> FfiTask)
          :tags $ #{} :core :ffi :native-ffi
          :tests $ []
            %{} 'TestEntry (:name |wraps-task-capability)
              :code $ quote $ let
                  wrap $ fn (raw)
                    fn-type $ Fn NativeAsyncCapability $ -> FfiTask
                    let
                        task $ ffi:task raw
                      assert-type task 'FfiTask
                      , task
                assert-type wrap $ Fn NativeAsyncCapability $ -> FfiTask
                , true
              :tags $ #{} :unit
            %{} 'TestEntry (:name |effect-method-contract)
              :code $ quote $ let
                  wrap $ fn (raw)
                    fn-type $ Fn NativeAsyncCapability $ -> Bool
                    let
                        task $ ffi:task raw
                        cancel $ fn () $ task.cancel!
                        cancel-with $ fn () $ task.cancel-with! :shutdown
                      assert-type cancel $ Fn $ -> Unit
                      assert-type cancel-with $ Fn $ -> Unit
                      , true
                assert-type wrap $ Fn NativeAsyncCapability $ -> Bool
                , true
              :tags $ #{} :unit
        'filter $ %{} 'CodeEntry
          :doc "|Builds a new collection containing only the elements where the predicate returns truthy, preserving the original collection type when possible."
          :code $ quote $ defn filter (xs f) (.filter xs f)
          :examples $ []
            quote $ assert= ([] 2 4)
              filter ([] 1 2 3 4 5)
                defn %even? (x)
                  &= 0 $ .rem x 2
            quote $ assert= ([] |bb |ccc)
              filter ([] |a |bb |ccc)
                defn %long? (s)
                  &> (&str:count s) 1
          :schema $ quote $ Fn T
            Fn T::Item (-> Bool) (:features :pass)
            -> T::Output
            :generics T
            :where $ T Filterable
          :tests $ []
            %{} 'TestEntry (:name |filters-map-pairs)
              :code $ quote $ assert= (&{} :c 3 :d 4)
                filter
                  &{} :a 1 :b 2 :c 3 :d 4
                  fn (pair)
                    let[] (k v) pair $ > v 2
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |filters-set-members)
              :code $ quote $ assert= (#{} 7 9)
                filter (#{} 1 3 5 7 9)
                  fn (x) (> x 5)
              :tags $ #{} :core :unit
        'filter-keys $ %{} 'CodeEntry
          :doc "|保留 Map<K, V> 中键满足谓词 pred 的全部条目并返回新 Map<K, V>，不修改原 Map。"
          :code $ quote $ defn filter-keys (xs pred)
            &map:fold-kv xs ({})
              fn (acc key value)
                fn-type $ Fn (Map K V) K V $ -> (Map K V)
                if (pred key) (&map:assoc acc key value) acc
          :examples $ [] $ quote
            assert=
              {} (|ab 2) (|ac 3)
              filter-keys
                {} (|ab 2) (|b 1) (|ac 3)
                fn (k) (.starts-with? k |a)
          :schema $ quote $ Fn (Map K V)
            Fn K (-> Bool) (:features :pass)
            -> $ Map K V
            :generics K V
          :tests $ []
            %{} 'TestEntry (:name |keeps-entries-matching-key-predicate)
              :code $ quote $ let
                  input $ {} (1 |one) (2 |two) (3 |three)
                  kept $ filter-keys input $ fn (k) (>= k 2)
                  none-kept $ filter-keys input $ fn (k) (> k 10)
                  empty-res $ filter-keys
                    assert-type ({}) (Map Number String)
                    fn (_k) (raise |empty-filter-keys) true
                assert-type kept $ Map Number String
                assert=
                  {} (2 |two) (3 |three)
                  , kept
                assert= ({}) none-kept
                assert= ({}) empty-res
                assert=
                  {} (1 |one) (2 |two) (3 |three)
                  , input
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |supports-map-method-syntax)
              :code $ quote $ let
                  m $ {} (:a 1) (:b 2) (:c 3)
                  res $ .filter-keys m $ fn (k) (not= k :b)
                assert-type res $ Map Tag Number
                assert=
                  {} (:a 1) (:c 3)
                  , res
              :tags $ #{} :core :unit
        'filter-map $ %{} 'CodeEntry
          :doc "|按顺序对 List 每个元素调用返回 Option<U> 的函数 f，保留所有 :some 的内部值并按原顺序组成新 List<U>，丢弃 :none。"
          :code $ quote $ defn filter-map (xs0 f)
            loop
                acc $ []
                xs xs0
              fn-type $ Fn (List U) (List T)
                -> $ List U
              if (&list:empty? xs) acc $ match
                f $ &list:nth xs 0
                (:some value)
                  recur (append acc value) (&list:rest xs)
                (:none)
                  recur acc $ &list:rest xs
          :examples $ [] $ quote
            assert= ([] |2 |4)
              filter-map ([] 1 2 3 4)
                fn (x)
                  if
                    = 0 $ .rem x 2
                    Some $ str x
                    , None
          :schema $ quote $ Fn (List T)
            Fn T
              -> $ Option U
              :features :pass
            -> $ List U
            :generics T U
          :tests $ [] $ %{} 'TestEntry (:name |collects-some-values-in-order)
            :code $ quote $ let
                kept $ filter-map ([] 1 2 3 4)
                  fn (x)
                    if
                      = 0 $ .rem x 2
                      Some $ str x
                      , None
                none-kept $ filter-map ([] 1 2 3)
                  fn (_x)
                    assert-type None $ Option String
                empty-kept $ filter-map
                  assert-type ([]) (List Number)
                  fn (_x) (raise |empty-filter-map) (Some |x)
              assert-type kept $ List String
              assert-type none-kept $ List String
              assert= ([] |2 |4) kept
              assert= ([]) none-kept
              assert= ([]) empty-kept
            :tags $ #{} :core :unit
        'filter-map-kv $ %{} 'CodeEntry
          :doc "|Transforms and filters map entries with a typed MapEntryDecision callback. Return :keep with the output key/value or :drop to omit an entry."
          :code $ quote $ defn filter-map-kv (xs f)
            &map:fold-kv xs ({})
              fn (acc key value)
                fn-type $ Fn (Map R S) K V $ -> (Map R S)
                match (f key value)
                  (:keep next-key next-value) (&map:assoc acc next-key next-value)
                  (:drop) acc
          :schema $ quote $ Fn (Map K V)
            Fn K V
              -> $ MapEntryDecision R S
              :features :pass
            -> $ Map R S
            :generics K V R S
          :tests $ []
            %{} 'TestEntry (:name |transforms-and-drops)
              :code $ quote $ do
                assert=
                  {} (:b 20) (:c 30)
                  filter-map-kv
                    {} (:a 1) (:b 2) (:c 3)
                    fn (k v)
                      if (> v 1)
                        MapEntryDecision :keep k $ * v 10
                        MapEntryDecision :drop
                assert= ({})
                  filter-map-kv
                    {} $ :a 1
                    fn (k v) (MapEntryDecision :drop)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:expect-trap |callback-failed) (:name |skips-empty-and-propagates-failure)
              :code $ quote $ do
                assert= (&{})
                  filter-map-kv (&{})
                    fn (_k _v) (raise |empty-map-callback-must-not-run)
                filter-map-kv (&{} :a 1)
                  fn (_k _v) (raise |callback-failed)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |preserves-generic-callback-map-types)
              :code $ quote $ let
                  input $ {} $ :a 1
                  selected $ filter-map-kv input $ fn (id value)
                    MapEntryDecision :keep (to-string id) (str value)
                assert-type selected $ Map String String
                assert= (Some |1) (&map:get selected |a)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |preserves-captured-generic-relations)
              :code $ quote $ let
                  choose $ fn (xs f)
                    fn-type $ Fn (Map K V)
                      Fn K V $ -> $ MapEntryDecision R S
                      -> $ Map R S
                      :generics K V R S
                    xs .filter-map-kv f
                  selected $ choose
                    {}
                      :a $ FsPath :value |first
                      :b $ FsPath :value |second
                    fn (key path)
                      MapEntryDecision :keep (to-string key) (:value path)
                assert-type selected $ Map String String
                assert=
                  {} (|a |first) (|b |second)
                  , selected
              :tags $ #{} :core :map-kv-proof :unit
            %{} 'TestEntry (:name |preserves-collision-iterator-last-value)
              :code $ quote $ let
                  input $ {} (:a 1) (:b 2) (:c 3)
                  values $ map-list-kv input $ fn (key value) value
                  result $ input .filter-map-kv $ fn (key value) (MapEntryDecision :keep :shared value)
                assert-type result $ Map Tag Number
                assert=
                  {} $ :shared $ -> values (.last) (.unwrap)
                  , result
              :tags $ #{} :core :map-kv-proof :unit
            %{} 'TestEntry (:name |skips-empty-map-without-calling-callback)
              :code $ quote $ assert= (&{})
                filter-map-kv (&{})
                  fn (_k _v) (raise |empty-map-callback-must-not-run)
              :tags $ #{} :core :unit
        'filter-not $ %{} 'CodeEntry
          :code $ quote $ defn filter-not (xs f)
            filter xs $ defn %filter-not (x)
              not $ f x
          :schema $ quote $ Fn (List T)
            Fn T (-> Bool) (:features :pass)
            -> $ List T
            :generics T
          :tests $ [] $ %{} 'TestEntry (:name |filters-matching-list-members)
            :code $ quote $ assert= ([] 0 1 2 3)
              filter-not (range 10)
                fn (x) (> x 3)
            :tags $ #{} :core :unit
        'filter-values $ %{} 'CodeEntry
          :doc "|保留 Map<K, V> 中值满足谓词 pred 的全部条目并返回新 Map<K, V>，不修改原 Map。"
          :code $ quote $ defn filter-values (xs pred)
            &map:fold-kv xs ({})
              fn (acc key value)
                fn-type $ Fn (Map K V) K V $ -> (Map K V)
                if (pred value) (&map:assoc acc key value) acc
          :examples $ [] $ quote
            assert=
              {} (:b 2) (:c 3)
              filter-values
                {} (:a 1) (:b 2) (:c 3)
                fn (v) (> v 1)
          :schema $ quote $ Fn (Map K V)
            Fn V (-> Bool) (:features :pass)
            -> $ Map K V
            :generics K V
          :tests $ []
            %{} 'TestEntry (:name |keeps-entries-matching-value-predicate)
              :code $ quote $ let
                  input $ {} (:a 1) (:b 2) (:c 3)
                  kept $ filter-values input $ fn (v) (> v 1)
                  none-kept $ filter-values input $ fn (v) (> v 10)
                  empty-res $ filter-values
                    assert-type ({}) (Map Tag Number)
                    fn (_v) (raise |empty-filter-values) true
                assert-type kept $ Map Tag Number
                assert=
                  {} (:b 2) (:c 3)
                  , kept
                assert= ({}) none-kept
                assert= ({}) empty-res
                assert=
                  {} (:a 1) (:b 2) (:c 3)
                  , input
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |supports-map-method-syntax)
              :code $ quote $ let
                  input $ {} (:a 1) (:b 2) (:c 3)
                  res $ .filter-values input $ fn (v) (>= v 2)
                assert-type res $ Map Tag Number
                assert=
                  {} (:b 2) (:c 3)
                  , res
              :tags $ #{} :core :unit
        'find $ %{} 'CodeEntry (:doc "|Find the first matching list item as Option<T>.")
          :code $ quote $ defn find (xs f)
            match (&list:find-index-from xs f 0)
              (:some i)
                Some $ &list:nth xs i
              (:none) None
          :examples $ []
            quote $ assert= (Some 2)
              find ([] 1 2 3)
                fn (x) (> x 1)
            quote $ assert= None $ find ([] 1 2 3)
              fn (x) (> x 9)
          :schema $ quote $ Fn (List T)
            Fn T (-> Bool) (:features :pass)
            -> $ Option T
            :generics T
          :tests $ [] $ %{} 'TestEntry (:name |returns-first-matching-list-member)
            :code $ quote $ assert= (Some 6)
              find (range 10)
                fn (x) (> x 5)
            :tags $ #{} :core :unit
        'find-index $ %{} 'CodeEntry
          :doc "|Find the first matching list index as Option<Number>."
          :code $ quote $ defn find-index (xs f) (&list:find-index-from xs f 0)
          :examples $ []
            quote $ assert= (Some 1)
              find-index ([] 1 2 3)
                fn (x) (> x 1)
            quote $ assert= None $ find-index ([] 1 2 3)
              fn (x) (> x 9)
          :schema $ quote $ Fn (List T)
            Fn T (-> Bool) (:features :pass)
            -> $ Option Number
            :generics T
          :tests $ [] $ %{} 'TestEntry (:name |returns-first-matching-list-index)
            :code $ quote $ assert= (Some 6)
              find-index (range 10)
                fn (x) (> x 5)
            :tags $ #{} :core :unit
        'find-map $ %{} 'CodeEntry
          :doc "|按顺序对 List 元素调用返回 Option<U> 的函数 f，返回第一个 :some 结果并短路停止；若全部返回 :none 或列表为空则返回 Option :none。"
          :code $ quote $ defn find-map (xs0 f)
            loop
                xs xs0
              fn-type $ Fn (List T)
                -> $ Option U
              if (&list:empty? xs) None $ match
                f $ &list:nth xs 0
                (:some value) (Some value)
                (:none)
                  recur $ &list:rest xs
          :examples $ [] $ quote
            assert= (Some 20)
              find-map ([] 1 2 3)
                fn (x)
                  if (> x 1)
                    Some $ * x 10
                    , None
          :schema $ quote $ Fn (List T)
            Fn T
              -> $ Option U
              :features :pass
            -> $ Option U
            :generics T U
          :tests $ []
            %{} 'TestEntry (:name |returns-first-some-and-short-circuits)
              :code $ quote $ let
                  hit $ find-map ([] 1 2 3)
                    fn (x)
                      cond
                          = x 1
                          , None
                        (= x 2)
                          Some $ str |hit: x
                        true $ raise |find-map-must-short-circuit
                  miss $ find-map ([] 1 2)
                    fn (x)
                      if (> x 10)
                        Some $ str x
                        , None
                  empty-res $ find-map
                    assert-type ([]) (List Number)
                    fn (_x) (raise |empty-find-map) (Some |never)
                assert-type hit $ Option String
                assert-type miss $ Option String
                assert= (Some |hit:2) hit
                assert= None miss
                assert= None empty-res
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |supports-list-method-syntax)
              :code $ quote $ let
                  xs $ [] 1 2 3 4
                  found $ .find-map xs $ fn (x)
                    if (> x 2)
                      Some $ &* x 10
                      , None
                  missing $ .find-map xs $ fn (x)
                    if (> x 10) (Some x) None
                assert-type found $ Option Number
                assert-type missing $ Option Number
                assert= (Some 30) found
                assert= None missing
              :tags $ #{} :core :unit
        'first $ %{} 'CodeEntry
          :doc "|Return the first item as Option<T>; empty collections produce none."
          :code $ quote $ defn first (x) (.first x)
          :examples $ []
            quote $ assert= (Some 1)
              first $ [] 1 2 3
            quote $ assert= (Some |h) (first |hello)
            quote $ assert= None $ first ([])
          :schema $ quote $ Fn T
            -> $ Option T::Item
            :generics T
            :where $ T Sequence
          :tests $ []
            %{} 'TestEntry (:name |returns-first-or-none)
              :code $ quote $ do
                assert= (Some 1)
                  first $ [] 1 2 3
                assert= None $ first $ []
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |returns-first-string-character)
              :code $ quote $ assert= (Some |a) (first |abc)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |preserves-option-payload-through-lowering)
              :code $ quote $ let
                  words $ [] |first |last
                  title $ option:unwrap-or (first words) |empty
                  ending $ option:unwrap-or (last words) |empty
                assert-type title String
                assert-type ending String
                assert= false $ blank? title
                assert= false $ blank? ending
                assert= |first title
                assert= |last ending
                assert= |empty $ option:unwrap-or
                  first $ []
                  , |empty
                assert= |empty $ option:unwrap-or
                  last $ []
                  , |empty
                assert= (Some nil)
                  first $ [] nil
                assert= (Some nil)
                  last $ [] nil
                assert= false $ blank? $ option:unwrap-or (first "|中文") |empty
                assert= false $ blank? $ option:unwrap-or (last "|中文") |empty
                assert= false $ blank? $ option:unwrap-or (nth "|中文" 1) |empty
                assert= "|中" $ option:unwrap-or (get "|中文" 0) |empty
                assert= |empty $ option:unwrap-or (get "|中文" 9) |empty
                assert= |empty $ option:unwrap-or (first |) |empty
                assert= (Some "|文") (last "|中文")
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |retains-proven-sequence-payload)
              :code $ quote $ do
                assert-type
                  first $ [] 1 2
                  Option Number
                assert-type (first |abc) (Option String)
                assert= (Some 1)
                  first $ [] 1 2
                assert= (Some |a) (first |abc)
              :tags $ #{} :core :types :unit
        'floor $ %{} 'CodeEntry
          :doc "|公开的向下舍入函数。floor n 接收 Number，返回不大于 n 的最大整数值，返回类型仍为 Number；不执行整数 refinement 转换。"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn Number (-> Number)
          :tags $ #{} :builtin
          :tests $ []
            %{} 'TestEntry (:name |rounds-down)
              :code $ quote $ assert= 1 (floor 1.8)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |floors-positive-fraction)
              :code $ quote $ assert= 1 (floor 1.1)
              :tags $ #{} :core :unit
        'fn $ %{} 'CodeEntry
          :doc "|macro for anonymous functions\nSyntax: (fn (args...) body...)\nParams: args (parameter list), body (expressions)\nReturns: anonymous function\nCreates an anonymous function, shorter than defn"
          :code $ quote $ defmacro fn (args & body)
            if
              not $ list? args
              raise $ str-spaced "|fn expects args in list, got:" args
            if (&list:empty? body)
              quasiquote $ defn f% ~args &unit
              quasiquote $ defn f% ~args ~@body
          :examples $ []
            quote $ map ([] 1 2 3)
              fn (x) (* x 2)
            quote $ filter ([] 1 2 3 4 5)
              fn (n) (> n 2)
          :schema $ quote $ Macro SyntaxList (& Syntax)
            -> $ Expr T
            :generics T
          :tags $ #{} :macro
          :tests $ [] $ %{} 'TestEntry (:name |async-scope-keeps-local-callbacks-sync)
            :code $ quote $ let
                accept-sync $ fn (callback)
                  fn-type $ Fn
                    Fn Number Number $ -> Unit
                    -> Unit
                  assert= true $ fn? callback
                  , &unit
                explicit-sync $ fn ()
                  fn-type $ Fn (-> Unit) (:async)
                  accept-sync $ fn (current previous)
                    fn-type $ {}
                      :args $ [] 'Number 'Number
                      :return 'Unit
                      :async false
                    , &unit
                implicit-sync $ fn ()
                  fn-type $ Fn (-> Unit) (:async)
                  accept-sync $ fn (current previous) &unit
                accept-async $ fn (callback)
                  fn-type $ Fn
                    Fn Number Number (-> Unit) (:async)
                    -> Unit
                  assert= true $ fn? callback
                  , &unit
              assert= true $ fn? explicit-sync
              assert= true $ fn? implicit-sync
              assert= &unit $ accept-async $ fn (current previous)
                fn-type $ Fn Number Number (-> Unit) (:async)
                , &unit
            :tags $ #{} :core :unit
        'fn-type $ %{} 'CodeEntry
          :doc "|优先在拥有源码的 fn/defn 函数体内使用 (fn-type schema)，由编译器检查函数实现的参数和返回合同。类型直接写在 fn-type 后面，不需要 quote：`fn-type $ Fn 参数… (-> 返回)`，可带 :generics、:where、:async、:features 子句；只标记异步时写 `fn-type Async`。旧名 `hint-fn` 已于 0.69.0 退役（报 `E_REMOVED_SYNTAX`），可用 `calcit edit format` 自动改写为 `fn-type`。\n表达式本身返回 &unit（Unit），不创建、包装或返回函数；需要传递回调时直接传递函数值，并将 fn-type 写在该函数体中。\n限制：错误 wrapper、参数数量或旧子句写法会在预处理时拒绝；声明合同不替代动态值的可调用性证明。"
          :code $ quote &runtime-implementation
          :examples $ []
            quote $ let
                increment $ fn (n)
                  fn-type $ Fn Number $ -> Number
                  &+ n 1
              assert= 4 $ increment 3
            quote $ let
                same $ fn (value)
                  fn-type $ Fn T (-> T) (:generics T)
                  , value
              assert= |text $ same |text
              assert= (Some 42)
                same $ Some 42
          :schema $ quote $ Fn Syntax (-> Unit)
          :tags $ #{} :async :builtin :internal :macro :syntax
          :tests $ []
            %{} 'TestEntry (:name |callable-return-contract)
              :code $ quote $ let
                  pass-number $ fn (x)
                    fn-type $ Fn Number $ -> Number
                    , x
                  keep $ fn (callback)
                    fn-type $ Fn AnyFn $ -> AnyFn
                    , callback
                assert= 3 $
                  keep pass-number
                  , 3
              :tags $ #{} :return-boundary
            %{} 'TestEntry (:name |dynamic-storage-return-contract)
              :code $ quote $ let
                  keep $ fn (value)
                    fn-type $ Fn Dynamic $ -> Dynamic
                    , value
                assert= |hello $ keep |hello
                assert= ([] 1 2)
                  keep $ [] 1 2
              :tags $ #{} :return-boundary
            %{} 'TestEntry (:name |explicit-unit-return-contract)
              :code $ quote $ let
                  finish $ fn (callback)
                    fn-type $ Fn AnyFn $ -> Unit
                    , &unit
                assert= &unit $ finish $ fn (x) x
              :tags $ #{} :return-boundary
            %{} 'TestEntry (:name |fixed-callback-call-contract)
              :code $ quote $ let
                  apply-one $ fn (callback value)
                    fn-type $ Fn
                      Fn Number $ -> Number
                      , Number $ -> Number
                    callback value
                assert= 4 $ apply-one
                  fn (x) (+ x 1)
                  , 3
              :tags $ #{} :call-boundary
            %{} 'TestEntry (:name |named-callback-call-contract)
              :code $ quote $ let
                  apply-one $ fn (callback value)
                    fn-type $ Fn
                      Fn Number $ -> Number
                      , Number $ -> Number
                    callback value
                assert= 8 $ apply-one inc 7
              :tags $ #{} :call-boundary
            %{} 'TestEntry (:name |empty-list-call-contract)
              :code $ quote $ let
                  count-values $ fn (xs)
                    fn-type $ Fn (List Number) (-> Number)
                    .len xs
                assert= 0 $ count-values $ []
              :tags $ #{} :call-boundary
            %{} 'TestEntry (:name |dynamic-storage-call-contract)
              :code $ quote $ let
                  keep $ fn (value)
                    fn-type $ Fn Dynamic $ -> Dynamic
                    , value
                assert= |hello $ keep |hello
                assert= ([] 1 2)
                  keep $ [] 1 2
              :tags $ #{} :call-boundary
            %{} 'TestEntry (:name |generic-callback-call-contract)
              :code $ quote $ let
                  apply-generic $ fn (callback value)
                    fn-type $ Fn
                      Fn T $ -> T
                      , T (-> T) (:generics T)
                    callback value
                  identity-number $ fn (x)
                    fn-type $ Fn Number $ -> Number
                    , x
                assert= 3 $ apply-generic identity-number 3
              :tags $ #{} :call-boundary
            %{} 'TestEntry (:name |async-tail-return-contract)
              :code $ quote $ let
                  load $ fn (x)
                    fn-type $ Fn Number (-> Number) (:async)
                    , x
                  forward $ fn (x)
                    fn-type $ Fn Number (-> Number) (:async)
                    load x
                assert= true $ fn? forward
                , forward
              :tags $ #{} :async-return-boundary
            %{} 'TestEntry (:name |metadata-is-unit)
              :code $ quote $ let
                  metadata $ fn-type $ Fn Number (-> Number)
                assert-type metadata Unit
                assert= &unit metadata
              :tags $ #{} :hint-value-boundary
            %{} 'TestEntry (:name |hinted-body-is-callable)
              :code $ quote $ let
                  invoke $ fn (callback)
                    fn-type $ Fn
                      Fn Number $ -> Number
                      -> Number
                    callback 3
                assert= 4 $ invoke $ fn (x)
                  fn-type $ Fn Number $ -> Number
                  + x 1
              :tags $ #{} :hint-value-boundary
            %{} 'TestEntry (:name |trailing-body-metadata)
              :code $ quote $ let
                  f $ fn () 3 $ fn-type
                    Fn $ -> Number
                assert= 3 $ f
              :tags $ #{} :hint-value-boundary
            %{} 'TestEntry (:name |typed-callable-to-open-storage)
              :code $ quote $ let
                  keep $ fn (callback)
                    fn-type $ Fn AnyFn $ -> AnyFn
                    , callback
                  identity-number $ fn (x)
                    fn-type $ Fn Number $ -> Number
                    , x
                assert= true $ fn? $ keep identity-number
              :tags $ #{} :call-boundary :concrete-call-proof
            %{} 'TestEntry (:name |checked-number-to-concrete-call)
              :code $ quote $ let
                  increment $ fn (n)
                    fn-type $ Fn Number $ -> Number
                    &+ n 1
                  decode-and-increment $ fn (value)
                    fn-type $ Fn Dynamic $ -> Number
                    match (try-decode-map-as value 'Number)
                      (:ok n) (increment n)
                      (:err reason) (raise reason)
                assert= 4 $ decode-and-increment 3
              :tags $ #{} :call-boundary :concrete-call-proof
            %{} 'TestEntry (:name |concrete-call-after-cond-expansion)
              :code $ quote $ let
                  choose $ fn (flag)
                    fn-type $ Fn Bool $ -> Number
                    cond (flag 1) (true 2)
                assert= 1 $ choose true
                assert= 2 $ choose false
              :tags $ #{} :call-boundary :concrete-call-proof
            %{} 'TestEntry (:name |literal-spread-call-contract)
              :code $ quote $ let
                  sink $ fn (n)
                    fn-type $ Fn Number $ -> Number
                    , n
                assert= 3 $ sink & $ [] 3
                assert= 4 $ &+ 1 & $ [] 3
                assert= 3 $ &+ & ([] 1) 2
                assert= 5 $ &+ & ([] 2) & $ [] 3
                assert= 6 $ sink & ([]) 6
              :tags $ #{} :call-boundary :concrete-call-proof
            %{} 'TestEntry (:name |literal-spread-into-rest-local)
              :code $ quote $ let
                  collect $ fn (a & xs) (&list:count xs)
                assert= 1 $ collect & $ [] 0 9
                assert= 2 $ collect 0 & $ [] 8 9
              :tags $ #{} :call-boundary
            %{} 'TestEntry (:name |plain-call-into-rest-local)
              :code $ quote $ let
                  collect $ fn (a & xs) (&list:count xs)
                assert= 1 $ collect 0 9
                assert= 0 $ collect 0
                assert= 3 $ collect 0 7 8 9
              :tags $ #{} :call-boundary
            %{} 'TestEntry (:name |iife-with-rest-param)
              :code $ quote $ do
                assert= 2 $
                  fn (a & xs) (&list:count xs)
                  , 1 2 3
                assert= 0 $
                  fn (a & xs) (&list:count xs)
                  , 1
                assert= 2 $
                  fn (a & xs) (&list:count xs)
                  , 1 2 3
              :tags $ #{} :call-boundary
            %{} 'TestEntry (:name |iife-rest-param-recur)
              :code $ quote $ do
                assert= 2 $
                  fn (n & xs)
                    if (&> n 0)
                      recur (&- n 1) n n
                      &list:count xs
                  , 2
              :tags $ #{} :call-boundary
            %{} 'TestEntry (:name |rest-callee-in-hof)
              :code $ quote $ do
                assert= 6 $ foldl ([] 1 2 3) 0 +
                assert= ([] 1 2)
                  map ([] 1 2) +
                assert= ([] 1 2)
                  foldl ([] 1 2) ([]) conj
                assert= ([] 1 2)
                  foldl
                    [] ([] 1) ([] 2)
                    []
                    , concat
                assert= ([] |a |b)
                  map ([] |a |b) str
                assert= ([] 1 1)
                  map ([] 1 2)
                    fn (& xs) (&list:count xs)
                assert= 2 $ foldl ([] 3 4) 0 $ fn (acc & xs)
                  &+ acc $ &list:count xs
              :tags $ #{} :call-boundary
            %{} 'TestEntry (:name |plain-call-rest-fn-value)
              :code $ quote $ let
                  f +
                  g inc
                assert= 3 $ f 1 2
                assert= 6 $ f 1 2 3
                assert= 4 $ f 4
                assert= 2 $ g 1
                assert= ([] 1 2)
                  map ([] 1 2) f
              :tags $ #{} :call-boundary
            %{} 'TestEntry (:name |plain-call-many-args-fn-value)
              :code $ quote $ let
                  f +
                  g $ fn
                    a b c d e f2 g2 h i
                    &+ a $ &+ b $ &+ c
                      &+ d $ &+ e $ &+ f2
                        &+ g2 $ &+ h i
                assert= 36 $ f 1 2 3 4 5 6 7 8
                assert= 55 $ f 1 2 3 4 5 6 7 8 9 10
                assert= 45 $ g 1 2 3 4 5 6 7 8 9
              :tags $ #{} :call-boundary
            %{} 'TestEntry (:name |nested-generic-call-scope)
              :code $ quote $ let
                  identity-list $ fn (xs)
                    fn-type $ Fn (List T)
                      -> $ List T
                      :generics T
                    , xs
                  forward $ fn (xs)
                    fn-type $ Fn
                      List $ List T
                      -> $ List $ List T
                      :generics T
                    identity-list xs
                assert=
                  [] ([] 1) ([] 2)
                  forward $ [] ([] 1) ([] 2)
                assert= ([])
                  forward $ []
              :tags $ #{} :generic-call-proof :unit
            %{} 'TestEntry (:expect-trap |left) (:name |raise-only-return-contract)
              :code $ quote $ let
                  fail $ fn (flag)
                    fn-type $ Fn Bool $ -> Number
                    if flag
                      let
                          value 1
                        raise |left
                      raise |right
                fail true
              :tags $ #{} :checked-exit-proof :unit
            %{} 'TestEntry (:name |source-hint-survives-loop-parameter-recheck)
              :code $ quote $ assert= 8
                loop
                    n 0
                    value None
                  let
                      echo-number $ fn (input) input $ fn-type
                        Fn Number $ -> Number
                    if (&< n 1)
                      recur 1 $ Some 7
                      &+ (echo-number 7) 1
              :tags $ #{} :parameter-recheck :unit
            %{} 'TestEntry (:name |open-element-narrowed-before-concrete-call)
              :code $ quote $ let
                  number-only $ fn (value)
                    fn-type $ Fn Number $ -> Number
                    &+ value 1
                  from-open $ fn (items)
                    fn-type $ Fn (List Dynamic) (-> Number)
                    &let
                      v $ &list:nth items 0
                      if (number? v) (number-only v) 0
                assert= 3 $ from-open $ [] 2 |x
                assert= 0 $ from-open $ [] |wrong
              :tags $ #{} :call-boundary :open-element-proof
            %{} 'TestEntry (:name |open-element-classified-before-payload)
              :code $ quote $ let
                  classify $ fn (items)
                    fn-type $ Fn (List Dynamic) (-> EdnValue)
                    &let
                      v $ &list:nth items 0
                      if (number? v) (EdnValue :number v)
                        if (string? v) (EdnValue :string v) (EdnValue :nil)
                assert= (EdnValue :number 2)
                  classify $ [] 2
                assert= (EdnValue :string |x)
                  classify $ [] |x
              :tags $ #{} :call-boundary :open-element-proof
            %{} 'TestEntry (:name |open-element-generic-propagation)
              :code $ quote $ let
                  same $ fn (value)
                    fn-type $ Fn T (-> T) (:generics T)
                    , value
                  first-open $ fn (items)
                    fn-type $ Fn (List Dynamic) (-> Dynamic)
                    same $ &list:nth items 0
                assert= |wrong $ first-open $ [] |wrong
              :tags $ #{} :call-boundary :open-element-proof
            %{} 'TestEntry (:name |local-generic-hint-preserves-option-values)
              :code $ quote $ let
                  same $ fn (value)
                    fn-type $ Fn T (-> T) (:generics T)
                    , value
                assert= 7 $ same 7
                assert= |text $ same |text
                assert= None $ same None
                assert= (Some nil)
                  same $ Some nil
              :tags $ #{} :hint-syntax :unit
            %{} 'TestEntry (:expect-trap |right) (:name |raise-only-return-contract-false-branch)
              :code $ quote $ let
                  fail $ fn (flag)
                    fn-type $ Fn Bool $ -> Number
                    if flag
                      let
                          value 1
                        raise |left
                      raise |right
                fail false
              :tags $ #{} :checked-exit-proof :unit
        'fn? $ %{} 'CodeEntry (:doc "|Check if a value is a function")
          :code $ quote &runtime-implementation
          :examples $ []
            quote $ assert= true $ fn? inc
            quote $ assert= false $ fn? 123
            quote $ assert= false $ fn? |text
          :schema $ quote $ Fn T (-> Bool) (:generics T) (:guard Fn)
          :tags $ #{} :builtin :dynamic :internal
        'fold $ %{} 'CodeEntry
          :doc "|Seeded left fold over a List<T>. Calls reducer once per element from left to right and returns the initial accumulator for an empty list; U may differ from T."
          :code $ quote $ defn fold (xs initial reducer) (foldl xs initial reducer)
          :examples $ [] $ quote
            assert= 6 $
              [] 1 2 3
              , .fold 0 +
          :schema $ quote $ Fn (List T) U
            Fn U T (-> U) (:features :pass)
            -> U
            :generics T U
          :tests $ []
            %{} 'TestEntry (:name |left-to-right)
              :code $ quote $ assert= ([] 1 2 3)
                fold ([] 1 2 3) ([])
                  fn (acc item) (append acc item)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |heterogeneous-accumulator)
              :code $ quote $ assert= |n:1:2:3
                fold ([] 1 2 3) |n $ fn (acc item) (str acc |: item)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |empty-retains-seed)
              :code $ quote $ assert= |seed
                fold ([]) |seed $ fn (acc item) (str acc item)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |receiver-method)
              :code $ quote $ assert= 6
                ([] 1 2 3) .fold 0 +
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |receiver-heterogeneous-accumulator)
              :code $ quote $ assert= |n:1:2:3
                ([] 1 2 3) .fold |n $ fn (acc item) (str acc |: item)
              :tags $ #{} :core :unit
        'fold-while $ %{} 'CodeEntry
          :doc "|Left fold that can stop early. The reducer receives the accumulator and element and returns ControlFlow: :continue passes the next accumulator on, :break returns its value at once. Without a break the final accumulator is returned; an empty list returns the initial value."
          :code $ quote $ defn fold-while (xs initial reducer)
            loop
                items xs
                acc initial
              if (&list:empty? items) acc $ match
                reducer acc $ &list:nth items 0
                (:continue next)
                  recur (&list:rest items) next
                (:break value) value
          :examples $ [] $ quote
            assert= 3 $ fold-while ([] 1 2 3 4) 0 $ fn (acc x)
              if (&>= acc 3) (ControlFlow :break acc)
                ControlFlow :continue $ + acc x
          :schema $ quote $ Fn (List T) U
            Fn U T
              -> $ ControlFlow U
              :features :pass
            -> U
            :generics T U
          :tests $ []
            %{} 'TestEntry (:name |break-returns-its-value)
              :code $ quote $ assert= 3
                fold-while ([] 1 2 3 4) 0 $ fn (acc x)
                  let
                      next $ + acc x
                    if (&= x 2) (ControlFlow :break next) (ControlFlow :continue next)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |exhaustion-returns-accumulator)
              :code $ quote $ assert= 6
                fold-while ([] 1 2 3) 0 $ fn (acc x)
                  ControlFlow :continue $ + acc x
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |empty-list-returns-initial)
              :code $ quote $ assert= |seed
                fold-while ([]) |seed $ fn (acc x) (ControlFlow :break |never)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |stops-calling-reducer-after-break)
              :code $ quote $ let
                  *seen $ ref $ assert-type ([]) (List Number)
                  result $ fold-while ([] 1 2 3) 0 $ fn (acc x) (swap! *seen append x)
                    if (&= x 2) (ControlFlow :break acc) (ControlFlow :continue x)
                assert= 1 result
                assert= ([] 1 2) (deref *seen)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |keeps-accumulator-type)
              :code $ quote $ let
                  result $ fold-while ([] |1 |2) |n $ fn (acc x)
                    ControlFlow :continue $ &str:concat acc x
                assert-type result String
                assert= |n12 result
              :tags $ #{} :core :unit
        'foldl $ %{} 'CodeEntry
          :doc "|internal function for left fold\nSyntax: (foldl list initial reducer)\nParams: list (list), initial (any), reducer (function)\nReturns: any\nFolds list from left with reducer function and initial value"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn (List T) U
            Fn U T (-> U) (:features :pass)
            -> U
            :generics T U
          :tags $ #{} :builtin :internal
          :tests $ []
            %{} 'TestEntry (:name |reduces-list-from-left)
              :code $ quote $ assert= 6
                foldl ([] 1 2 3) 0 &+
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |types-range-index-in-callback)
              :code $ quote $ assert= 3
                foldl (range 3) 0 $ fn (sum idx) (assert-type idx Number)
                  + sum $ option:unwrap $ nth ([] 0 1 2) idx
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |keeps-map-key-and-value-types)
              :code $ quote $ let
                  items $ {} (:a 2) (:b 3)
                  total $ foldl items 0 $ fn (acc entry)
                    let[] (k v) entry (assert-type k Tag) (assert-type v Number) (&+ acc v)
                assert-type total Number
                assert= 5 total
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |accepts-explicitly-open-map-pair-callback)
              :code $ quote $ assert= 2
                foldl
                  {} (:a 2) (:b 3)
                  , 0 $ fn (acc entry)
                    fn-type $ Fn Number (List Dynamic) (-> Number)
                    &+ acc 1
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |folds-map-as-key-value-lists)
              :code $ quote $ let
                  data $ &{} |one 1 |two 2
                  total $ foldl data 0 $ fn (acc entry)
                    assert= 2 $ &list:count entry
                    let
                        k $ &list:nth entry 0
                        v $ &list:nth entry 1
                      if (number? v)
                        if (= k |one)
                          + acc $ * 10 v
                          + acc v
                        , acc
                assert= 12 total
                assert= 10 $ &list:foldl (&{}) 10 $ fn (acc entry)
                  + acc $ &list:count entry
                assert= 3 $ foldl (#{} 1 2) 0 &+
              :tags $ #{} :core :unit
        'foldl-compare $ %{} 'CodeEntry
          :doc "|Helper used by comparison operators to ensure a relation holds across an entire list, short-circuiting on the first failure."
          :code $ quote $ defn foldl-compare (xs acc f)
            if (&list:empty? xs) true $ if
              f acc $ &list:nth xs 0
              recur (&list:rest xs) (&list:nth xs 0) f
              , false
          :examples $ []
            quote $ assert= true $ foldl-compare ([] 1 2 3 4) 0 &<
            quote $ assert= false $ foldl-compare ([] 1 3 2 4) 0 &<
          :schema $ quote $ Fn (List T) T
            Fn T T (-> Bool) (:features :pass)
            -> Bool
            :generics T
          :tests $ []
            %{} 'TestEntry (:name |independent-bool-exits)
              :code $ quote $ do
                assert= true $ foldl-compare ([] 1 2 3 4) 0 &<
                assert= false $ foldl-compare ([] 1 3 2 4) 0 &<
                assert= true $ foldl-compare ([]) 0 &<
              :tags $ #{} :tail-return-proof :unit
            %{} 'TestEntry (:name |independent-number-exits)
              :code $ quote $ assert= 0
                loop
                    n 4
                  let
                      next $ &- n 1
                    if (&< n 1) 0 $ do (&+ n 0) (recur next)
              :tags $ #{} :tail-return-proof :unit
            %{} 'TestEntry (:name |typed-number-exits)
              :code $ quote $ let
                  step $ fn (n)
                    fn-type $ Fn Number $ -> Number
                    let
                        next $ &- n 1
                      if (&< n 1) 0 $ do (&+ n 0) (recur next)
                assert= 0 $ step 4
              :tags $ #{} :tail-return-proof :unit
        'foldr-shortcut $ %{} 'CodeEntry
          :doc "|Right fold with early termination. Syntax: (foldr-shortcut list initial default reducer). The reducer receives accumulator and element and returns ControlFlow: :continue passes the next accumulator on, :break returns its value immediately, and exhaustion returns default."
          :code $ quote $ defn foldr-shortcut (xs initial default-value reducer)
            loop
                idx $ &- (&list:count xs) 1
                acc initial
              if (&< idx 0) default-value $ match
                reducer acc $ &list:nth xs idx
                (:continue next)
                  recur (&- idx 1) next
                (:break value) value
          :examples $ [] $ quote
            assert= 5 $ foldr-shortcut ([] 1 2 3) 0 99 $ fn (acc x)
              let
                  next $ + acc x
                if (&= x 2) (ControlFlow :break next) (ControlFlow :continue next)
          :schema $ quote $ Fn (List T) U U
            Fn U T
              -> $ ControlFlow U
              :features :pass
            -> U
            :generics T U
          :tests $ []
            %{} 'TestEntry (:name |returns-shortcut-accumulator)
              :code $ quote $ assert= 5
                foldr-shortcut ([] 1 2 3) 0 99 $ fn (acc x)
                  let
                      next $ + acc x
                    if (&= x 2) (ControlFlow :break next) (ControlFlow :continue next)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |returns-default-without-shortcut)
              :code $ quote $ assert= 99
                foldr-shortcut ([] 1 2 3) 0 99 $ fn (acc x)
                  ControlFlow :continue $ + acc x
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |keeps-accumulator-type)
              :code $ quote $ let
                  result $ foldr-shortcut ([] |1 |2) |n |fallback $ fn (acc x)
                    if (&= x |1)
                      ControlFlow :break $ &str:concat acc x
                      ControlFlow :continue $ &str:concat acc x
                assert-type result String
                assert= |n21 result
              :tags $ #{} :core :unit
        'format-cirru $ %{} 'CodeEntry
          :doc "|将由字符串与嵌套 List 组成的 Cirru 程序树格式化为文本。语法：format-cirru data [inline?]，返回 String；可选 Bool 默认 false，true 使用 inline 布局。省略与 false 保持相同输出，和 format-cirru-edn 的默认 true 不同。无效树或非 Bool 参数被拒绝；native 与 JS 支持，WASM/WASI 明确 unsupported。"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn (List CirruNode) Bool (-> String)
          :tags $ #{} :builtin :internal :non-static-core
          :tests $ [] $ %{} 'TestEntry (:name |formats-nested-lines)
            :code $ quote $ do
              assert= "|a b" $ trim $ format-cirru
                [] $ [] |a |b
              assert-type
                format-cirru $ [] $ [] |a |b
                , String
              let
                  tree $ assert-type
                    [] $ [] |a ([] |b |c) ([] |d |e)
                    List CirruNode
                  inline "|\na (b c) (d e)\n"
                  expanded "|\na (b c)\n  d e\n"
                  formatter format-cirru
                assert= expanded $ format-cirru tree
                assert= expanded $ format-cirru tree false
                assert= inline $ format-cirru tree true
                assert= expanded $ formatter tree
                assert= expanded $ formatter tree false
                assert= inline $ formatter tree true
                assert= ([] expanded)
                  map ([] tree) formatter
                assert-type (formatter tree true) String
            :tags $ #{} :core :unit
        'format-cirru-edn $ %{} 'CodeEntry
          :doc "|Serialize supported Calcit data into Cirru EDN text. Syntax: format-cirru-edn data [inline?]. The optional Bool defaults to true; native and JS honor false for expanded container layout. Scalar roots use do regardless of layout. WASM rejects unsupported container modes explicitly."
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn T Bool (-> String) (:generics T)
          :tags $ #{} :builtin :internal
          :tests $ []
            %{} 'TestEntry (:name |formats-basic-edn-values)
              :code $ quote $ do
                assert= "|[] 'a" $ trim $ format-cirru-edn ([] 'a)
                assert= "|do nil" $ trim $ format-cirru-edn nil
                assert= "|do 's" $ trim $ format-cirru-edn 's
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |wasm-format-mode-contract)
              :code $ quote $ let
                  data $ [] ([] |a |b) ([] |c |d)
                assert= (format-cirru-edn data) (format-cirru-edn data true)
                assert= (format-cirru-edn |hello true) (format-cirru-edn |hello false)
                assert= (format-cirru-edn 42 true) (format-cirru-edn 42 false)
                assert= "|[] ([] |a |b) ([] |c |d)" $ trim $ format-cirru-edn data true
                assert= "|do |hello" $ trim $ format-cirru-edn |hello false
                assert= "|do 42" $ trim $ format-cirru-edn 42 false
              :tags $ #{} :parse-boundary :unit :wasm
        'format-cirru-edn-as $ %{} 'CodeEntry
          :doc "|把满足目标闭合类型的 Calcit 值一步序列化为无 % 转储前缀的静态标准单行 Cirru EDN String，与 try-parse-cirru-edn-as 形成可往返（round-trip）的强类型 EDN 编解码对。结构体编码为 {} tag-keyed Map（Option :none 字段自动省略，Option :some x 字段直写 x），Option :none 编码为 nil、Option :some x 编码为 x，零载荷枚举编码为 :variant、带载荷枚举编码为 (:: :variant p0 ...)，Buffer 编码为紧凑单叶子 (buf cafe01)，EdnValue 按纯 EDN 子树直接写出。编译期检查值类型匹配与可无歧义编码的闭合 shape，拒绝 Dynamic、Unit、FfiResource、Ref、Option Nil 及同形状碰撞的 Union。语法：format-cirru-edn-as value TypeExpr。"
          :code $ quote $ def format-cirru-edn-as &runtime-implementation
          :examples $ []
            quote $ format-cirru-edn-as ([] 1 2) (List Number)
            quote $ format-cirru-edn-as (Result :ok 42) (Result Number String)
          :schema $ quote $ Fn T Syntax (-> String) (:generics T)
          :tags $ #{} :builtin :data :syntax
          :tests $ [] $ %{} 'TestEntry (:name |format-and-roundtrip-contract)
            :code $ quote $ do
              assert-type
                format-cirru-edn-as ([] 1 2) (List Number)
                , String
              assert= "|[] 1 2" $ format-cirru-edn-as ([] 1 2) (List Number)
              assert= "|do :wire" $ format-cirru-edn-as :wire Tag
              assert= "|{} (:kind :wire)" $ format-cirru-edn-as (RuntimeMapMeta :kind :wire) RuntimeMapMeta
              assert= "|:: :ok |done" $ format-cirru-edn-as (Result :ok |done) (Result String Number)
              assert= "|do nil" $ format-cirru-edn-as None $ Option String
              assert= "|do |ok" $ format-cirru-edn-as (Some |ok) (Option String)
              assert= "|buf cafe01" $ format-cirru-edn-as (&buffer 0xca 0xfe 0x01) Buffer
              let
                  sparse $ RuntimeMapResponse :code 204 :message None :body
                    {} $ :kind :edn
                    , :meta None
                  full $ RuntimeMapResponse :code 200 :message (Some |ok) :body
                    {} $ :kind :edn
                    , :meta $ Some (RuntimeMapMeta :kind :wire)
                  w-sparse $ format-cirru-edn-as sparse $ RuntimeMapResponse (Map Tag Tag)
                  w-full $ format-cirru-edn-as full $ RuntimeMapResponse (Map Tag Tag)
                assert= false $ .includes? w-sparse |%{}
                assert= false $ .includes? w-sparse |%::
                assert= false $ .includes? w-sparse |:message
                assert= (Result :ok sparse)
                  try-parse-cirru-edn-as w-sparse $ RuntimeMapResponse $ Map Tag Tag
                assert= (Result :ok full)
                  try-parse-cirru-edn-as w-full $ RuntimeMapResponse $ Map Tag Tag
            :tags $ #{} :core :unit
        'format-cirru-one-liner $ %{} 'CodeEntry
          :doc "|internal function for formatting Cirru as one-liner\nSyntax: (format-cirru-one-liner data)\nParams: data (list)\nReturns: string\nFormats nested list structure into Cirru one-liner syntax text"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn (List CirruNode) (-> String)
          :tags $ #{} :builtin :internal :non-static-core
          :tests $ []
            %{} 'TestEntry (:name |formats-simple-form-on-one-line)
              :code $ quote $ do
                assert=
                  format-cirru-one-liner $ [] |defn
                    [] |add $ [] |a |b
                    [] |+ |a |b
                  , "|defn (add (a b)) $ + a b"
                assert=
                  format-cirru-one-liner $ [] |+ |1 |2
                  , "|+ 1 2"
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |rejects-spread-non-list)
              :code $ quote $ let
                  open-args $ fn ()
                    fn-type $ Fn
                      -> $ List Dynamic
                      :open :reflect
                    [] 1
                assert= true $ try
                  format-cirru-one-liner & $ open-args
                  fn (error)
                    &str:includes? (str error) |expected
              :tags $ #{} :core :unit
        'format-json-as $ %{} 'CodeEntry
          :doc "|把满足目标闭合类型的 Calcit 值一步序列化为 JSON String，与 try-parse-json-as 形成可往返（round-trip）的强类型 JSON 编解码对。结构体编码为 JSON 对象，Option :none 编码为 null、Option :some x 编码为 x，零载荷枚举编码为变体名字符串、带载荷枚举编码为 [\"variant\", p0, ...]，List/Tuple/Set 编码为数组，Tag 编码为字符串。编译期检查值类型匹配与可 JSON 编码的闭合 shape，拒绝 Dynamic、Symbol、Unit、Buffer、CirruQuote、Ref 及非 String/Tag 键 Map。语法：format-json-as value TypeExpr。"
          :code $ quote $ def format-json-as &runtime-implementation
          :examples $ []
            quote $ format-json-as ([] 1 2) (List Number)
            quote $ format-json-as (Result :ok 42) (Result Number String)
          :schema $ quote $ Fn T Syntax (-> String) (:generics T)
          :tags $ #{} :builtin :data :syntax
          :tests $ [] $ %{} 'TestEntry (:name |format-contract)
            :code $ quote $ do
              assert-type
                format-json-as ([] 1 2) (List Number)
                , String
              assert= "|{\"kind\":\"wire\"}" $ format-json-as (RuntimeMapMeta :kind :wire) RuntimeMapMeta
              assert= "|[\"ok\",\"done\"]" $ format-json-as (Result :ok |done) (Result String Number)
            :tags $ #{} :core :unit
        'format-to-cirru $ %{} 'CodeEntry
          :doc "|internal function for formatting to Cirru syntax\nSyntax: (format-to-cirru value)\nParams: value (any)\nReturns: string in Cirru format\nConverts Calcit data structures to Cirru-style string representation"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn T (-> String) (:generics T)
          :tags $ #{} :builtin :internal :non-static-core
        'format-to-lisp $ %{} 'CodeEntry
          :doc "|把代码/CirruQuote 值格式化为 Lisp 表达式文本；列表输出括号表达式，例如 ([] 1 |a) 格式化为 (1 |a)。用于源码或错误展示，不保证是可反解的数据序列化；与保留 Calcit 值构造形态的 to-lispy-string 不等价。"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn T (-> String) (:generics T)
          :tags $ #{} :builtin :internal
          :tests $ []
            %{} 'TestEntry (:name |formats-quoted-code-as-lisp)
              :code $ quote $ do
                assert= "|(defn f1 (x) (+ x y))" $ format-to-lisp $ quote
                  defn f1 (x) (+ x y)
                assert= "|(nil? nil)" $ format-to-lisp $ quote (nil? nil)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |distinguishes-simple-and-quoted-strings)
              :code $ quote $ do
                assert= ||a $ format-to-lisp |a
                assert= "|\"|a_b\"" $ format-to-lisp |a_b
                assert= "||中文" $ format-to-lisp "|中文"
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |formats-runtime-number)
              :code $ quote $ assert= |42 (format-to-lisp 42)
              :tags $ #{} :core :format-boundary :unit
            %{} 'TestEntry (:name |uses-the-same-string-display-inside-containers)
              :code $ quote $ do
                assert= ||abc $ format-to-lisp |abc
                assert= "|(|abc)" $ format-to-lisp $ [] |abc
                assert= "|({} (:value |abc))" $ format-to-lisp $ {} (:value |abc)
                assert= "|({} (:value |abc))" $ str $ {} (:value |abc)
                assert= || $ format-to-lisp |
                assert= "|(|)" $ format-to-lisp $ [] |
                assert= "|({} (:value |))" $ format-to-lisp $ {} (:value |)
                assert= "|({} (:value |))" $ str $ {} (:value |)
                assert= "|\"|owner/repo\"" $ format-to-lisp |owner/repo
                assert= "|(\"|owner/repo\")" $ format-to-lisp $ [] |owner/repo
                assert= "|({} (:value \"|owner/repo\"))" $ format-to-lisp $ {} (:value |owner/repo)
                assert= "|({} (:value \"|owner/repo\"))" $ str $ {} (:value |owner/repo)
                assert= "|\"|a_b\"" $ format-to-lisp |a_b
                assert= "|(\"|a_b\")" $ format-to-lisp $ [] |a_b
                assert= "|({} (:value \"|a_b\"))" $ format-to-lisp $ {} (:value |a_b)
                assert= "|({} (:value \"|a_b\"))" $ str $ {} (:value |a_b)
                assert= "|\"|a b\"" $ format-to-lisp "|a b"
                assert= "|(\"|a b\")" $ format-to-lisp $ [] "|a b"
                assert= "|({} (:value \"|a b\"))" $ format-to-lisp $ {} (:value "|a b")
                assert= "|({} (:value \"|a b\"))" $ str $ {} (:value "|a b")
                assert= "|\"|a\\\"b\"" $ format-to-lisp "|a\"b"
                assert= "|(\"|a\\\"b\")" $ format-to-lisp $ [] "|a\"b"
                assert= "|({} (:value \"|a\\\"b\"))" $ format-to-lisp $ {} (:value "|a\"b")
                assert= "|({} (:value \"|a\\\"b\"))" $ str $ {} (:value "|a\"b")
                assert= "|\"|a\\\\b\"" $ format-to-lisp |a\b
                assert= "|(\"|a\\\\b\")" $ format-to-lisp $ [] |a\b
                assert= "|({} (:value \"|a\\\\b\"))" $ format-to-lisp $ {} (:value |a\b)
                assert= "|({} (:value \"|a\\\\b\"))" $ str $ {} (:value |a\b)
                assert= "|\"|a\\nb\"" $ format-to-lisp $ str |a (char-from-code 10) |b
                assert= "|(\"|a\\nb\")" $ format-to-lisp $ []
                  str |a (char-from-code 10) |b
                assert= "|({} (:value \"|a\\nb\"))" $ format-to-lisp $ {}
                  :value $ str |a (char-from-code 10) |b
                assert= "|({} (:value \"|a\\nb\"))" $ str $ {}
                  :value $ str |a (char-from-code 10) |b
                assert= "|\"|\\t\\r\"" $ format-to-lisp $ str (char-from-code 9) (char-from-code 13)
                assert= "|(\"|\\t\\r\")" $ format-to-lisp $ []
                  str (char-from-code 9) (char-from-code 13)
                assert= "|({} (:value \"|\\t\\r\"))" $ format-to-lisp $ {}
                  :value $ str (char-from-code 9) (char-from-code 13)
                assert= "|({} (:value \"|\\t\\r\"))" $ str $ {}
                  :value $ str (char-from-code 9) (char-from-code 13)
                assert= "|\"|\\u{0}\"" $ format-to-lisp $ str (char-from-code 0)
                assert= "|(\"|\\u{0}\")" $ format-to-lisp $ []
                  str $ char-from-code 0
                assert= "|({} (:value \"|\\u{0}\"))" $ format-to-lisp $ {}
                  :value $ str $ char-from-code 0
                assert= "|({} (:value \"|\\u{0}\"))" $ str $ {}
                  :value $ str $ char-from-code 0
                assert= "|\"|\\u{e9}\"" $ format-to-lisp "|é"
                assert= "|(\"|\\u{e9}\")" $ format-to-lisp $ [] "|é"
                assert= "|({} (:value \"|\\u{e9}\"))" $ format-to-lisp $ {} (:value "|é")
                assert= "|({} (:value \"|\\u{e9}\"))" $ str $ {} (:value "|é")
                assert= "|\"|\\u{1f600}\"" $ format-to-lisp "|😀"
                assert= "|(\"|\\u{1f600}\")" $ format-to-lisp $ [] "|😀"
                assert= "|({} (:value \"|\\u{1f600}\"))" $ format-to-lisp $ {} (:value "|😀")
                assert= "|({} (:value \"|\\u{1f600}\"))" $ str $ {} (:value "|😀")
                assert= "||中文" $ format-to-lisp "|中文"
                assert= "|(|中文)" $ format-to-lisp $ [] "|中文"
                assert= "|({} (:value |中文))" $ format-to-lisp $ {} (:value "|中文")
                assert= "|({} (:value |中文))" $ str $ {} (:value "|中文")
                assert= "|\"|中文/\\u{1f600}\"" $ format-to-lisp "|中文/😀"
                assert= "|(\"|中文/\\u{1f600}\")" $ format-to-lisp $ [] "|中文/😀"
                assert= "|({} (:value \"|中文/\\u{1f600}\"))" $ format-to-lisp $ {} (:value "|中文/😀")
                assert= "|({} (:value \"|中文/\\u{1f600}\"))" $ str $ {} (:value "|中文/😀")
                println $ {} $ |keep |owner/repo
              :tags $ #{} :core :format-boundary :unit
        'frequencies $ %{} 'CodeEntry
          :code $ quote $ defn frequencies (xs0)
            assert "|expects a list for frequencies" $ list? xs0
            loop
                acc $ {}
                xs xs0
              &list-match-internal xs acc (x0 xss)
                recur
                  if (contains? acc x0)
                    update acc x0 $ fn (n) (&+ n 1)
                    &map:assoc acc x0 1
                  , xss
          :schema $ quote $ Fn (List T)
            -> $ Map T Number
            :generics T
            :where $ T Eq Hash
          :tests $ []
            %{} 'TestEntry (:name |counts-repeated-list-members)
              :code $ quote $ do
                assert= (&{} 1 1 2 2 3 3)
                  frequencies $ [] 1 2 2 3 3 3
                assert= (&{})
                  frequencies $ []
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |supports-list-method-syntax)
              :code $ quote $ let
                  xs $ [] :a :b :a :c :b :a
                  res $ .frequencies xs
                assert-type res $ Map Tag Number
                assert=
                  {} (:a 3) (:b 2) (:c 1)
                  , res
              :tags $ #{} :core :unit
        'fs-path:create-dir-all $ %{} 'CodeEntry
          :doc "|递归创建 FsPath 指向的目录并返回 Result<Unit,String>；WASI 只访问 host 显式授予的 preopen。"
          :code $ quote $ defn fs-path:create-dir-all (self)
            &fs-create-dir-all Result (:value self) "|fs-path:create-dir-all failed"
          :schema $ quote $ Fn FsPath
            -> $ Result Unit String
            :features :io
          :tags $ #{} :file :internal :io :wasi
        'fs-path:exists? $ %{} 'CodeEntry
          :doc "|检查 FsPath 指向的路径是否存在；WASI 只访问 host 显式授予的 preopen。"
          :code $ quote $ defn fs-path:exists? (self)
            &fs-exists? $ :value self
          :schema $ quote $ Fn FsPath (-> Bool) (:features :io)
          :tags $ #{} :file :internal :io :wasi
        'fs-path:read-bytes $ %{} 'CodeEntry
          :doc "|读取 FsPath 指向的原始字节并返回 Result<Buffer,String>；WASI 只访问 host 显式授予的 preopen。"
          :code $ quote $ defn fs-path:read-bytes (self)
            &fs-read-bytes Result (:value self) "|fs-path:read-bytes failed"
          :schema $ quote $ Fn FsPath
            -> $ Result Buffer String
            :features :io
          :tags $ #{} :file :internal :io :wasi
        'fs-path:read-dir $ %{} 'CodeEntry
          :doc "|枚举 FsPath 的即时子项，并以确定顺序返回 Result<List<FsPath>,String>。"
          :code $ quote $ defn fs-path:read-dir (self)
            &fs-read-dir Result FsPath (:value self) "|fs-path:read-dir failed"
          :schema $ quote $ Fn FsPath
            -> $ Result (List FsPath) String
          :tags $ #{} :file :internal :io :wasi
        'fs-path:read-text $ %{} 'CodeEntry
          :doc "|读取 FsPath 指向的 UTF-8 文本并返回 Result<String,String>；WASI 只访问 host 显式授予的 preopen。"
          :code $ quote $ defn fs-path:read-text (self)
            &fs-read-text Result (:value self) "|fs-path:read-text failed"
          :schema $ quote $ Fn FsPath
            -> $ Result String String
          :tags $ #{} :file :internal :io :wasi
        'fs-path:remove-file $ %{} 'CodeEntry
          :doc "|删除 FsPath 指向的文件并返回 Result<Unit,String>；WASI 只访问 host 显式授予的 preopen。"
          :code $ quote $ defn fs-path:remove-file (self)
            &fs-remove-file Result (:value self) "|fs-path:remove-file failed"
          :schema $ quote $ Fn FsPath
            -> $ Result Unit String
            :features :io
          :tags $ #{} :file :internal :io :wasi
        'fs-path:rename $ %{} 'CodeEntry
          :doc "|把 FsPath 重命名为目标 FsPath 并返回 Result<Unit,String>；WASI 只访问 host 显式授予的 preopen。"
          :code $ quote $ defn fs-path:rename (self target)
            &fs-rename Result (:value self) (:value target) "|fs-path:rename failed"
          :schema $ quote $ Fn FsPath FsPath
            -> $ Result Unit String
            :features :io
          :tags $ #{} :file :internal :io :wasi
        'fs-path:to-string $ %{} 'CodeEntry (:doc "|Return the stored UTF-8 path string.")
          :code $ quote $ defn fs-path:to-string (self) (:value self)
          :schema $ quote $ Fn FsPath (-> String)
          :tags $ #{} :internal :wasi
        'fs-path:walk-dir $ %{} 'CodeEntry
          :doc "|Recursively list descendants as Result<List<FsPath>,String>."
          :code $ quote $ defn fs-path:walk-dir (self)
            &fs-read-dir Result FsPath (:value self) "|fs-path:walk-dir failed" true
          :schema $ quote $ Fn FsPath
            -> $ Result (List FsPath) String
          :tags $ #{} :file :internal :io :wasi
        'fs-path:write-bytes $ %{} 'CodeEntry
          :doc "|把原始字节写入 FsPath 并返回 Result<Unit,String>；WASI 只访问 host 显式授予的 preopen。"
          :code $ quote $ defn fs-path:write-bytes (self content)
            &fs-write-bytes Result (:value self) content "|fs-path:write-bytes failed"
          :examples $ [] $ quote
            assert= true $ .err? $ .write-bytes! (fs:path |/calcit-agent-example-missing-parent/file/) (&buffer 255)
          :schema $ quote $ Fn FsPath Buffer
            -> $ Result Unit String
            :features :io
          :tags $ #{} :file :internal :io :wasi
        'fs-path:write-text $ %{} 'CodeEntry
          :doc "|把 UTF-8 文本写入 FsPath 并返回 Result<Unit,String>；WASI 只访问 host 显式授予的 preopen。"
          :code $ quote $ defn fs-path:write-text (self content)
            &fs-write-text Result (:value self) content "|fs-path:write-text failed"
          :examples $ [] $ quote
            assert= true $ .err? $ .write-text! (fs:path |/calcit-agent-example-missing-parent/file/) |content
          :schema $ quote $ Fn FsPath String
            -> $ Result Unit String
          :tags $ #{} :file :internal :io :wasi
        'fs:path $ %{} 'CodeEntry
          :doc "|Construct an FsPath from a UTF-8 path string without normalization or filesystem access."
          :code $ quote $ defn fs:path (value) (FsPath :value value)
          :examples $ []
            quote $ fs:path |assets/data.cirru
            quote $ .read-text $ fs:path |assets/data.cirru
            quote $ .read-dir $ fs:path |assets
          :schema $ quote $ Fn String (-> FsPath)
          :tags $ #{} :core :wasi
          :tests $ []
            %{} 'TestEntry (:name |fs-path-contract)
              :code $ quote $ do
                assert= |Cargo.toml $ .to-string $ fs:path |Cargo.toml
                assert= true $ result:ok? $ .read-text (fs:path |Cargo.toml)
                assert= true $ result:ok? $ .read-dir (fs:path |src)
                assert= true $ result:ok? $ .walk-dir (fs:path |src)
                assert= true $ result:err? $ .read-text (fs:path |/calcit-result-contract-does-not-exist/file)
                assert= true $ result:err? $ .read-dir (fs:path |/calcit-result-contract-does-not-exist)
                assert= true $ result:err? $ .write-text! (fs:path |/calcit-result-contract-does-not-exist/file) |content
                assert-type
                  .read-text $ fs:path |/calcit-result-contract-does-not-exist/file
                  Result String String
                assert-type
                  .read-dir $ fs:path |/calcit-result-contract-does-not-exist
                  Result (List FsPath) String
                assert-type
                  .walk-dir $ fs:path |/calcit-result-contract-does-not-exist
                  Result (List FsPath) String
                assert-type
                  .write-text! (fs:path |/calcit-result-contract-does-not-exist/file) |content
                  Result Unit String
            %{} 'TestEntry (:name |write-text-effect-contract)
              :code $ quote $ do
                assert= true $ result:err? $ .write-text! (fs:path |/calcit-result-contract-does-not-exist/file) |content
                assert-type
                  .write-text! (fs:path |/calcit-result-contract-does-not-exist/file) |content
                  Result Unit String
              :tags $ #{} :unit
            %{} 'TestEntry (:name |preserves-nominal-child-paths)
              :code $ quote $ assert=
                Result :ok $ [] $ fs:path |tests/fixtures/read-dir/child.txt
                .read-dir $ fs:path |tests/fixtures/read-dir
              :tags $ #{} :file :native
            %{} 'TestEntry (:name |missing-directory-keeps-string-error)
              :code $ quote $ match
                .read-dir $ fs:path |tests/fixtures/read-dir/does-not-exist
                (:ok _) (assert= true false)
                (:err message)
                  assert= true $ string? message
              :tags $ #{} :file :native
            %{} 'TestEntry (:name |constructs-and-formats-path)
              :code $ quote $ do
                assert= |Cargo.toml $ .to-string $ fs:path |Cargo.toml
                assert= |assets/data.cirru $ :value $ fs:path |assets/data.cirru
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |fs-path-parity-contract)
              :code $ quote $ do
                let
                    fixture $ fs:path |tests/fixtures/read-dir/child.txt
                    missing $ fs:path |/calcit-result-contract-does-not-exist/file
                    missing-target $ fs:path |/calcit-result-contract-does-not-exist/renamed
                    exists-yes $ .exists? fixture
                    exists-no $ .exists? missing
                    bytes-ok $ .read-bytes fixture
                    bytes-err $ .read-bytes missing
                    write-err $ .write-bytes! missing $ &buffer 1 2 3
                    mkdir-err $ .create-dir-all! $ fs:path |tests/fixtures/read-dir/child.txt/sub
                    rm-err $ .remove-file! missing
                    rename-err $ .rename! missing missing-target
                  assert-type exists-yes Bool
                  assert-type exists-no Bool
                  assert-type bytes-ok $ Result Buffer String
                  assert-type bytes-err $ Result Buffer String
                  assert-type write-err $ Result Unit String
                  assert-type mkdir-err $ Result Unit String
                  assert-type rm-err $ Result Unit String
                  assert-type rename-err $ Result Unit String
                  assert= true exists-yes
                  assert= false exists-no
                  assert= true $ .ok? bytes-ok
                  assert= true $ .err? bytes-err
                  assert= true $ .err? write-err
                  assert= true $ .err? mkdir-err
                  assert= true $ .err? rm-err
                  assert= true $ .err? rename-err
              :tags $ #{} :file :unit
        'generate-id! $ %{} 'CodeEntry
          :doc "|Generate a unique identifier string.\nSyntax: (generate-id!), (generate-id! size), or (generate-id! size charset)\nParams: size (optional non-negative integer), charset (optional non-empty string)\nReturns: unique string ID"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn Number String (-> String)
          :tags $ #{} :builtin :internal :io
        'gensym $ %{} 'CodeEntry
          :doc "|internal syntax for generating unique symbols\nSyntax: (gensym) or (gensym prefix)\nParams: prefix (string, optional)\nReturns: unique symbol\nGenerates a unique symbol for macro hygiene"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn (& String) (-> Symbol)
          :tags $ #{} :builtin :internal :macro :syntax
        'get $ %{} 'CodeEntry
          :doc "|Optional lookup by key or index via the Lookup trait (associated types Key and Value). Builtin implementations cover Map, List, String, and Enum; returns Option<T::Value>. Statically known Structs without a Lookup impl must use (:field value) so the checker proves the field and its declared return type."
          :code $ quote $ defn get (base k) (.get base k)
          :examples $ []
            quote $ assert= (Some 2)
              get ([] 0 2 4) 1
            quote $ assert= (Some |b) (get |abc 1)
            quote $ assert= (Some 1)
              get
                {} $ :a 1
                , :a
            quote $ assert= None $ get
              {} $ :a 1
              , :missing
          :schema $ quote $ Fn T T::Key
            -> $ Option T::Value
            :generics T
            :where $ T Lookup
          :tests $ []
            %{} 'TestEntry (:name |reads-list-indices-as-options)
              :code $ quote $ do
                assert= (Some 2)
                  ([] 1 2 2) .get 1
                assert= (Some 2)
                  ([] 1 2 2) .get 2
                assert= None $
                  [] 1 2
                  , .get -1
                assert= None $
                  [] 1 2
                  , .get 3
                assert= None $
                  []
                  , .get 0
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |returns-some-or-none-for-map)
              :code $ quote $ assert= None
                get (&{}) :missing
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |returns-string-character-by-index)
              :code $ quote $ do
                assert= (Some |a) (get |abc 0)
                assert= (Some |b) (get |abc 1)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |reads-open-map-payload)
              :code $ quote $ let
                  m $ assert-type
                    {} (:a 1) (:b |x)
                    Map Tag Dynamic
                do
                  assert= (Some 1) (get m :a)
                  assert= None $ get m :missing
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |uses-strict-named-calls)
              :code $ quote $ let
                  xs $ [] 1 2 3 4
                do
                  assert= (Some 1) (get xs 0)
                  assert= true $ any? xs $ fn (x) (&> x 3)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |typed-nested-get-inside-when)
              :code $ quote $ let
                  states $ assert-type
                    ref $ {} $ 1
                      {} $ :status :active
                    Ref $ Map Number $ Map Tag Dynamic
                assert= &unit $ when
                  &= :active $ option:unwrap $ get
                    option:unwrap $ get @states 1
                    , :status
                  , :active
              :tags $ #{} :core :unit
            %{} 'TestEntry
              :name |distinguishes-disjoint-scalar-map-keys-and-set-deduplication
              :code $ quote $ let
                  numeric $ assert-type (&{} 1 10) (Map Dynamic Number)
                  zeroed $ assert-type (&{} 0 10) (Map Dynamic Number)
                  nums $ assert-type (#{} 1) (Set Dynamic)
                  zeros $ assert-type (#{} 0) (Set Dynamic)
                  expanded $ &map:assoc (&{} 1 10) 2 20
                  replaced $ &map:assoc expanded 1 30
                assert= None $ &map:get numeric true
                assert= false $ &map:contains? numeric true
                assert= numeric $ &map:dissoc numeric true
                assert= None $ &map:get zeroed false
                assert= None $ &map:get zeroed nil
                assert= 2 $ &map:count expanded
                assert= (Some 10) (&map:get expanded 1)
                assert= (Some 20) (&map:get expanded 2)
                assert= 2 $ &map:count replaced
                assert= (Some 30) (&map:get replaced 1)
                assert= 1 $ &set:count $ #{} 1 1
                assert= (#{} 1 2) (#{} 1 2 1)
                assert= false $ &set:includes? nums true
                assert= false $ &set:includes? zeros false
                assert= false $ &set:includes? zeros nil
              :tags $ #{} :core :unit
        'get-args $ %{} 'CodeEntry (:doc "|读取宿主进程传入的完整参数列表，包含第 0 项。")
          :code $ quote $ defn get-args () (&get-args)
          :schema $ quote $ Fn
            -> $ List String
            :features :env :io
          :tags $ #{} :env :io :wasi
          :tests $ [] $ %{} 'TestEntry (:name |returns-strings)
            :code $ quote $ assert= true
              every? (get-args) string?
            :tags $ #{} :core :env :unit
        'get-char-code $ %{} 'CodeEntry
          :doc "|internal function for getting character code\nSyntax: (get-char-code char)\nParams: char (string, single character)\nReturns: number\nReturns Unicode code point of character"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn String (-> Number)
          :tags $ #{} :builtin :internal
          :tests $ []
            %{} 'TestEntry (:name |reads-unicode-character-code)
              :code $ quote $ do
                assert= 97 $ get-char-code |a
                assert= 27721 $ get-char-code "|汉"
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |reads-astral-scalar-code)
              :code $ quote $ do
                assert= 128512 $ get-char-code "|😀"
                assert= 128512 $ .get-char-code "|😀"
                assert= 128512 $ get-char-code $ char-from-code 128512
              :tags $ #{} :core :unit
            %{} 'TestEntry (:expect-trap true) (:name |rejects-multiple-characters)
              :code $ quote $ get-char-code |ab
              :tags $ #{} :core :unit
        'get-env $ %{} 'CodeEntry (:doc "|Read an environment variable as Option<String>.")
          :code $ quote $ defn get-env (name) (&get-env name)
          :examples $ [] $ quote
            assert= None $ get-env |__CALCIT_TEST_MISSING_ENV_83B125E9__
          :schema $ quote $ Fn String
            -> $ Option String
            :features :env :io
          :tags $ #{} :env :io :wasi
          :tests $ []
            %{} 'TestEntry (:name |missing-env-keeps-nominal-string-option)
              :code $ quote $ let
                  missing-name |__CALCIT_ENV_MISSING_7E01__
                assert= None $ get-env missing-name
                assert= |fallback $ .unwrap-or (get-env missing-name) |fallback
              :tags $ #{} :core :env-proof :unit
            %{} 'TestEntry (:name |present-env-preserves-text-and-absence)
              :code $ quote $ let
                  raw $ &get-env |__CALCIT_ENV_PROOF_1788__
                  value $ get-env |__CALCIT_ENV_PROOF_1788__
                assert= raw value
                assert=
                  match raw
                    (:some text) text
                    (:none) |fallback
                  .unwrap-or value |fallback
              :tags $ #{} :core :env-proof :unit
        'group-by $ %{} 'CodeEntry
          :doc "|Group elements by the result of applying function f to each element"
          :code $ quote $ defn group-by (xs0 f)
            loop
                acc $ {}
                xs xs0
              fn-type $ Fn
                Map K $ List T
                List T
                -> $ Map K $ List T
              &list-match-internal xs acc (x0 xss)
                let
                    key $ f x0
                  recur
                    &map:assoc acc key $ append
                      option:unwrap-or (get acc key) ([])
                      , x0
                    , xss
          :schema $ quote $ Fn (List T)
            Fn T (-> K) (:features :pass)
            -> $ Map K $ List T
            :generics T K
            :where $ K Eq Hash
          :tests $ [] $ %{} 'TestEntry (:name |groups-list-by-derived-key)
            :code $ quote $ do
              assert=
                &{} 0 ([] 0 3 6 9) 1 ([] 1 4 7) 2 $ [] 2 5 8
                group-by (range 10)
                  fn (x) (.rem x 3)
              assert= (&{})
                group-by ([])
                  fn (x) 'Number x
            :tags $ #{} :core :unit
        'hash $ %{} 'CodeEntry
          :doc "|按 Hash 合同计算值的哈希值，返回 Number；泛型参数须声明 Hash 约束。低层 &hash 仍接受 Dynamic 供运行时容器与内部实现使用。"
          :code $ quote $ defn hash (value) (.hash value)
          :examples $ []
            quote $ assert= true $ = (hash 42) (hash 42)
            quote $ assert= true $ = (hash :ready) (hash :ready)
          :schema $ quote $ Fn T (-> Number) (:generics T)
            :where $ T Hash
          :tags $ #{} :core
          :tests $ [] $ %{} 'TestEntry (:name |computes-hash-for-hashable-types)
            :code $ quote $ let
                wrap-hash $ fn (v)
                  fn-type $ Fn T (-> Number) (:generics T)
                    :where $ T Hash
                  hash v
                m $ {} (:a 1) (:b 2)
                s $ #{} 1 2 3
                p $ FsPath :value |/tmp
                o $ Some :x
              assert= (wrap-hash 10) (.hash 10)
              assert= (wrap-hash |abc) (.hash |abc)
              assert= (wrap-hash :tag) (.hash :tag)
              assert= (wrap-hash true) (.hash true)
              assert= (wrap-hash nil) (.hash nil)
              assert= (wrap-hash &unit) (.hash &unit)
              assert=
                wrap-hash $ [] 1 2
                .hash $ [] 1 2
              assert= (wrap-hash m) (.hash m)
              assert= (wrap-hash s) (.hash s)
              assert= (wrap-hash p) (.hash p)
              assert= (wrap-hash o) (.hash o)
            :tags $ #{} :core :unit
        'http-stream-response! $ %{} 'CodeEntry
          :doc "|提交 HTTP 状态码与响应头并以流式分块模式（如 SSE text/event-stream）在同步回调中通过 HttpStreamWriter 增量刷写响应体。在 calcit wasi --world http 中先调用 response-outparam.set 提交头再逐块 flush 输出流；在 Native/JS 测试环境中将写出的分块累积为等价 HttpResponse 以便直接编写 :tests。"
          :code $ quote $ defn http-stream-response! (status headers callback) (&http-stream-response! HttpStreamWriter HttpResponse HttpBody status headers callback)
          :schema $ quote $ Fn Number (List HttpHeader)
            Fn HttpStreamWriter
              -> $ Result Unit String
              :features :pass
            -> $ Result HttpResponse String
          :tags $ #{} :core
          :tests $ [] $ %{} 'TestEntry
            :name |streams-sse-text-and-binary-chunks-and-validates-headers
            :code $ quote $ let
                sse-headers $ [] (HttpHeader :name |content-type :value "|text/event-stream; charset=utf-8") (HttpHeader :name |cache-control :value |no-cache)
                sse-res $ http-stream-response! 200 sse-headers $ fn (w)
                  fn-type $ Fn HttpStreamWriter $ -> (Result Unit String)
                  match (http-stream-write! w "|event: ping\ndata: one\n\n")
                    (:ok _) (http-stream-write! w "|event: ping\ndata: two\n\n")
                    (:err e) (Result :err e)
                bin-res $ http-stream-response! 200
                  [] $ HttpHeader :name |content-type :value |application/octet-stream
                  fn (w)
                    fn-type $ Fn HttpStreamWriter $ -> (Result Unit String)
                    match
                      http-stream-write-bytes! w $ &buffer 0xde 0xad
                      (:ok _)
                        http-stream-write-bytes! w $ &buffer 0xbe 0xef
                      (:err e) (Result :err e)
                cl-err $ http-stream-response! 200
                  [] $ HttpHeader :name |Content-Length :value |12
                  fn (_w)
                    fn-type $ Fn HttpStreamWriter $ -> (Result Unit String)
                    Result :ok &unit
                nested-err $ http-stream-response! 200 ([])
                  fn (_w)
                    fn-type $ Fn HttpStreamWriter $ -> (Result Unit String)
                    match
                      http-stream-response! 200 ([])
                        fn (_w2)
                          fn-type $ Fn HttpStreamWriter $ -> (Result Unit String)
                          Result :ok &unit
                      (:ok _) (Result :err |unexpected-nested-ok)
                      (:err msg) (Result :err msg)
              assert=
                Result :ok $ HttpResponse :status 200 :headers sse-headers :body $ HttpBody :text "|event: ping\ndata: one\n\nevent: ping\ndata: two\n\n"
                , sse-res
              assert=
                Result :ok $ HttpResponse :status 200 :headers
                  [] $ HttpHeader :name |content-type :value |application/octet-stream
                  , :body $ HttpBody :bytes (&buffer 0xde 0xad 0xbe 0xef)
                , bin-res
              assert= true $ .err? cl-err
              assert= (Result :err "|response stream already committed") nested-err
            :tags $ #{} :core :unit
        'http-stream-write! $ %{} 'CodeEntry
          :doc "|向当前活跃的 HttpStreamWriter 写入并刷写一段 UTF-8 文本（如 SSE 事件帧），返回 Result<Unit, String>。"
          :code $ quote $ defn http-stream-write! (writer chunk) (&http-stream-write! writer chunk)
          :schema $ quote $ Fn HttpStreamWriter String
            -> $ Result Unit String
          :tags $ #{} :core
        'http-stream-write-bytes! $ %{} 'CodeEntry
          :doc "|向当前活跃的 HttpStreamWriter 写入并刷写一段二进制 Buffer 分块，返回 Result<Unit, String>。"
          :code $ quote $ defn http-stream-write-bytes! (writer chunk) (&http-stream-write-bytes! writer chunk)
          :schema $ quote $ Fn HttpStreamWriter Buffer
            -> $ Result Unit String
          :tags $ #{} :core
        'identical? $ %{} 'CodeEntry
          :doc "|internal function for identity comparison\nSyntax: (identical? a b)\nParams: a (any), b (any)\nReturns: boolean\nReturns true if two values are identical (same reference), not just equal. Nil, booleans, numbers, strings and tags compare by value (NaN is not identical to itself); lists, maps, sets, structs, enum values (including Option) and refs compare by reference, so separately constructed equal values are not identical"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn T U (-> Bool) (:generics T U)
          :tags $ #{} :builtin :internal
          :tests $ []
            %{} 'TestEntry (:name |compares-collections-by-reference)
              :code $ quote $ let
                  xs $ [] 1
                  table $ {} $ :a 1
                  items $ #{} 1
                assert= true $ identical? xs xs
                assert= false $ identical? xs $ [] 1
                assert= true $ = xs $ [] 1
                assert= true $ identical? table table
                assert= false $ identical? table $ {} (:a 1)
                assert= true $ identical? items items
                assert= false $ identical? items $ #{} 1
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |compares-enum-values-by-reference)
              :code $ quote $ let
                  xs $ [] 1
                  item $ Some 1
                  head $ first xs
                assert= true $ identical? item item
                assert= false $ identical? item $ Some 1
                assert= true $ = item $ Some 1
                assert= true $ identical? head head
                assert= false $ identical? (first xs) (first xs)
                assert= true $ = (first xs) (first xs)
                assert= false $ identical? None None
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |compares-scalars-by-value)
              :code $ quote $ do
                assert= true $ identical? 1 1
                assert= true $ identical? 0 -0
                assert= false $ identical? (&/ 0 0) (&/ 0 0)
                assert= true $ identical? |a |a
                assert= true $ identical? :a :a
                assert= true $ identical? nil nil
                assert= true $ identical? true true
                assert= false $ identical? 1 |1
              :tags $ #{} :core :unit
            %{} 'TestEntry
              :name |compares-concatenated-strings-and-opaque-values-across-targets
              :code $ quote $ let
                  joined $ &str:concat |a |b
                  dyn-joined $ assert-type (&str:concat |x |y) Dynamic
                  dyn-box-a $ dyn:box 1 Debug
                  dyn-box-b $ dyn:box 1 Debug
                  dyn-box-alias dyn-box-a
                  value-eq $ identity $ identical? joined |ab
                assert= true value-eq
                assert= true $ identical? joined |ab
                assert= true $ identical? dyn-joined |xy
                assert= false $ identical? joined |ac
                assert= true $ identical? inc inc
                assert= false $ identical? inc dec
                assert= true $ identical? dyn-box-a dyn-box-alias
                assert= false $ identical? dyn-box-a dyn-box-b
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |distinct-scalar-kinds)
              :code $ quote $ do
                assert= false $ identical? 0 nil
                assert= false $ identical? nil 0
                assert= false $ identical? false 0
                assert= false $ identical? 1 true
                assert= false $ identical? &unit nil
                assert= true $ identical? 0 -0
                match
                  get
                    {} (nil 0) (:x 1)
                    , nil
                  (:some value)
                    assert= false $ identical? value nil
                  (:none) (raise |missing-key)
              :tags $ #{} :core :unit
        'identity $ %{} 'CodeEntry
          :code $ quote $ defn identity (x) x
          :schema $ quote $ Fn T (-> T) (:generics T)
          :tests $ [] $ %{} 'TestEntry (:name |preserves-generic-schema-for-local-binding)
            :code $ quote $ let
                f1 identity
              assert-type f1 $ Fn T (-> T) (:generics T)
              assert= 1 $ f1 1
            :tags $ #{} :core :unit
        'if $ %{} 'CodeEntry
          :doc "|Conditional syntax requiring a Bool condition: only true selects the then branch and only false selects the else branch (or &unit in 2-arg form when evaluated). Evaluates the condition once and only the selected branch."
          :code $ quote &runtime-implementation
          :examples $ []
            quote $ let
                x 1
              assert= |positive $ if (> x 0) |positive |non-positive
            quote $ let
                xs $ [] 1 2
              assert= 2 $ if (empty? xs) 0 $ count xs
          :schema $ quote $ Fn Bool T T (-> T) (:generics T)
            :cases
              Fn Bool Unit $ -> Unit
              Fn Bool T T (-> T) (:generics T)
          :tags $ #{} :builtin :internal :syntax
          :tests $ []
            %{} 'TestEntry (:name |typed-bool-conditions-preserve-both-branches)
              :code $ quote $ let
                  choose $ fn (condition)
                    fn-type $ Fn Bool $ -> String
                    if condition |yes |no
                assert= |yes $ choose true
                assert= |no $ choose false
                assert= |yes $ if (&> 2 1) |yes |no
              :tags $ #{} :core :truthiness :unit
            %{} 'TestEntry (:name |nested-expression-and-tail-conditions)
              :code $ quote $ let
                  tail $ fn (x)
                    fn-type $ Fn Bool $ -> String
                    if false |wrong $ if x |yes |no
                  expression $ if false |wrong $ if (&= 1 1) |yes |no
                assert= |yes expression
                assert= |yes $ tail true
                assert= |no $ tail false
              :tags $ #{} :core :truthiness :unit
            %{} 'TestEntry
              :name |condition-evaluates-once-and-only-one-branch-runs
              :code $ quote $ let
                  effects $ ref $ [] |start
                assert= |yes $ if
                  let ()
                    reset! effects $ .append (deref effects) |condition
                    , true
                  let ()
                    reset! effects $ .append (deref effects) |then
                    , |yes
                  raise |unselected
                assert= ([] |start |condition |then) (deref effects)
                assert= |no $ if false (raise |unselected) |no
                assert= &unit $ if false $ raise |unselected
              :tags $ #{} :core :truthiness :unit
            %{} 'TestEntry (:name |two-arg-if-returns-unit-when-false)
              :code $ quote $ let
                  run-if $ fn (flag)
                    fn-type $ Fn Bool $ -> Unit
                    if flag $ do &unit
                assert= &unit $ run-if true
                assert= &unit $ run-if false
                assert= &unit $ if (&= 1 2) (raise |unselected)
                assert= &unit $ if false $ do &unit
                assert-type (run-if false) Unit
                assert-type
                  if (&= 1 2) (do &unit)
                  , Unit
              :tags $ #{} :core :truthiness :unit
            %{} 'TestEntry (:expect-trap |condition-failure) (:name |condition-and-selected-branch-errors-propagate)
              :code $ quote $ if (raise |condition-failure) |yes |no
              :tags $ #{} :core :truthiness :unit
            %{} 'TestEntry (:name |rejects-non-bool-conditions-at-runtime)
              :code $ quote $ let
                  as-bool $ fn (v)
                    fn-type $ Fn Dynamic (-> Bool) (:features :js-ffi)
                    unsafe-coerce v Bool
                assert= true $ try
                  &let ()
                    if (as-bool nil) |yes |no
                    , false
                  fn (_e) true
                assert= true $ try
                  &let ()
                    if (as-bool &unit) |yes |no
                    , false
                  fn (_e) true
                assert= true $ try
                  &let ()
                    if (as-bool 0) |yes |no
                    , false
                  fn (_e) true
                assert= true $ try
                  &let ()
                    if (as-bool |) |yes |no
                    , false
                  fn (_e) true
              :tags $ #{} :core :truthiness :unit
            %{} 'TestEntry (:expect-trap |then-failure) (:name |then-branch-error-propagates)
              :code $ quote $ if (&= 1 1) (raise |then-failure) |no
              :tags $ #{} :core :truthiness :unit
            %{} 'TestEntry (:expect-trap |else-failure) (:name |else-branch-error-propagates)
              :code $ quote $ if (&= 1 2) |yes (raise |else-failure)
              :tags $ #{} :core :truthiness :unit
            %{} 'TestEntry (:name |narrows-non-nil-and-bool-predicates)
              :code $ quote $ let
                  describe-bool $ fn (x)
                    fn-type $ Fn Dynamic $ -> String
                    if (bool? x) (if x |true |false) |other
                  describe-text $ fn (flag)
                    fn-type $ Fn Bool $ -> String
                    let
                        maybe $ if flag |ok nil
                      if (js-present? maybe) (&str:concat maybe |!) |none
                assert= |true $ describe-bool true
                assert= |false $ describe-bool false
                assert= |other $ describe-bool 0
                assert= |ok! $ describe-text true
                assert= |none $ describe-text false
              :tags $ #{} :core :truthiness :unit
        'if-let $ %{} 'CodeEntry
          :doc "|Consume Option<T>, bind its payload in the some branch, and evaluate the optional explicit none branch without calling unwrap. With 2 arguments, evaluates then for effects and returns &unit (Unit)."
          :code $ quote $ defmacro if-let (pair then & rest-branches)
            if
              not $ and (list? pair)
                &= 2 $ count pair
              raise $ str-spaced "|expected a pair, got:" pair
            if
              &> (&list:count rest-branches) 1
              raise $ str-spaced "|if-let expects (pair then) or (pair then else), got:" rest-branches
            &let
              x $ &list:nth pair 0
              if
                not $ symbol? x
                raise $ str-spaced "|expected a symbol for var name, got:" x
              if (&list:empty? rest-branches)
                quasiquote $ option:fold
                  ~ $ &list:nth pair 1
                  fn () &unit
                  fn (~x)
                    &let () ~then &unit
                &let
                  else-branch $ &list:nth rest-branches 0
                  quasiquote $ option:fold
                    ~ $ &list:nth pair 1
                    fn () ~else-branch
                    fn (~x) ~then
          :examples $ []
            quote $ assert= |found $ if-let
              v $ Some |found
              , v |missing
            quote $ assert= |missing $ if-let (v None) v |missing
            quote $ assert= &unit $ if-let (_ None) (raise |unselected)
          :schema $ quote $ Macro SyntaxList Syntax (& Syntax)
            -> $ Expr T
            :generics T
          :tags $ #{} :macro
          :tests $ []
            %{} 'TestEntry (:name |binds-open-option-payload)
              :code $ quote $ let
                  present $ assert-type (Some 1) (Option Dynamic)
                assert= 1 $ if-let (value present) value 0
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |two-arg-returns-unit-without-nil)
              :code $ quote $ do
                assert= &unit $ if-let (value None) (raise |unselected)
                assert= &unit $ if-let
                  value $ Some 1
                  , value
                assert-type
                  if-let
                    value $ Some 1
                    , value
                  , Unit
              :tags $ #{} :core :unit
        'if-not $ %{} 'CodeEntry
          :doc "|Negated conditional macro: requires a Bool condition. With 3 arguments, evaluates else when true and then when false; with 2 arguments, evaluates then when false and returns &unit (Unit)."
          :code $ quote $ defmacro if-not (condition true-branch & rest-branches)
            if
              &> (&list:count rest-branches) 1
              raise $ str-spaced "|if-not expects (condition then) or (condition then else), got:" rest-branches
            if (&list:empty? rest-branches)
              quasiquote $ if ~condition &unit $ &let () ~true-branch &unit
              &let
                false-branch $ &list:nth rest-branches 0
                quasiquote $ if ~condition ~false-branch ~true-branch
          :examples $ []
            quote $ assert= 1 $ if-not false 1 2
            quote $ assert= &unit $ if-not true 1
          :schema $ quote $ Macro (Expr Bool) Syntax (& Syntax)
            -> $ Expr T
            :generics T
          :tags $ #{} :macro
          :tests $ []
            %{} 'TestEntry (:name |strict-bool-and-unit-two-arg)
              :code $ quote $ do
                assert= 2 $ if-not true (raise |unselected) 2
                assert= 1 $ if-not false 1 $ raise |unselected
                assert= &unit $ if-not true $ raise |unselected
                assert= &unit $ if-not false 1
                assert-type (if-not false 1) Unit
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |short-circuits-side-effects)
              :code $ quote $ let
                  effects $ ref 0
                assert= &unit $ if-not false $ reset! effects 1
                assert= 1 $ deref effects
                assert= &unit $ if-not true $ reset! effects 9
                assert= 1 $ deref effects
              :tags $ #{} :core :unit
        'impl-origin $ %{} 'CodeEntry
          :doc "|Return the trait origin of an impl as Option<Trait>; inherent method bags produce none."
          :code $ quote $ defn impl-origin (impl) (&impl:origin impl)
          :examples $ [] $ quote
            assert= None $ impl-origin $ &impl::new :PlainImpl
          :schema $ quote $ Fn Impl
            -> $ Option Trait
        'inc $ %{} 'CodeEntry (:doc "|Increments a number by 1")
          :code $ quote $ defn inc (x) (&+ x 1)
          :examples $ []
            quote $ assert= 6 $ inc 5
            quote $ assert= 1 $ inc 0
          :schema $ quote $ Fn Number (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |increments-number)
            :code $ quote $ assert= 2.1 (inc 1.1)
            :tags $ #{} :core :unit
        'include $ %{} 'CodeEntry
          :doc "|Add elements to a set, returns a new set with the elements included"
          :code $ quote $ defn include (base & xs)
            reduce xs base $ fn (acc item) (&include acc item)
          :examples $ []
            quote $ assert= (#{} 1 2 3 4)
              include (#{} 1 2) 3 4
            quote $ assert= (#{} 1 2 3)
              include (#{} 1 2) 2 3
          :schema $ quote $ Fn (Set T) (& T)
            -> $ Set T
            :generics T
          :tests $ []
            %{} 'TestEntry (:name |adds-set-members)
              :code $ quote $ assert= (#{} 1 2 3 4)
                include (#{} 1 2) 3 4
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |adds-via-named-call)
              :code $ quote $ assert= (#{} 1 2 3)
                include (#{} 1 2) 3
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |keeps-persistent-set-add-and-include-equivalent)
              :code $ quote $ do
                assert= (#{} 1 2)
                  (#{} 1) .include 1 2
                assert= (#{} 1)
                  (#{} 1) .include 1
                assert= (#{} 2)
                  (#{} 1 2) .exclude 1
                assert= (#{} 1)
                  (#{} 1) .exclude 9
                assert= (#{} 1)
                  (#{} 1) .include 1
              :tags $ #{} :core :naming-contract :unit
        'include-bytes $ %{} 'CodeEntry
          :doc "|Embed a binary file relative to the project root as a static Buffer literal at preprocess time. Syntax: (include-bytes |relative/path.bin). Rejects dynamic paths, absolute paths, and parent traversal outside the project root."
          :code $ quote $ def include-bytes &runtime-implementation
          :examples $ [] $ quote (; include-bytes |assets/magic.bin)
          :schema $ quote $ Fn String (-> Buffer)
          :tags $ #{} :builtin :syntax
        'include-text $ %{} 'CodeEntry
          :doc "|Embed a UTF-8 text file relative to the project root as a static String literal at preprocess time. Syntax: (include-text |relative/path.txt). Rejects dynamic paths, absolute paths, and parent traversal outside the project root."
          :code $ quote $ def include-text &runtime-implementation
          :examples $ [] $ quote (; include-text |assets/greeting.txt)
          :schema $ quote $ Fn String (-> String)
          :tags $ #{} :builtin :syntax
        'includes? $ %{} 'CodeEntry
          :code $ quote $ defn includes? (x k)
            if (list? x)
              loop
                  i 0
                  n $ &list:count x
                if (&>= i n) false $ if
                  &= (&list:nth x i) k
                  , true $ recur (&+ i 1) n
              if (map? x) (&map:includes? x k)
                &let
                  result $ .includes? x k
                  if (bool? result) result $ raise "|includes? expected a Bool from the receiver .includes? method"
          :schema $ quote $ Fn T T::Member (-> Bool) (:generics T)
            :where $ T Searchable
          :tests $ []
            %{} 'TestEntry (:name |finds-map-value)
              :code $ quote $ assert= false
                includes? (&{} :a 1 :b 2) 3
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |checks-open-map-values-and-set-members)
              :code $ quote $ assert= ([] true true false false)
                []
                  includes? (&{} :a :x) :x
                  includes? (#{} :x) :x
                  includes? (&{} :x :a) :x
                  includes? (#{} :y) :x
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |matches-and-rejects-string-substrings)
              :code $ quote $ do
                assert= true $ includes? |abc |abc
                assert= false $ includes? |abd |abc
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |matches-and-rejects-set-members)
              :code $ quote $ do
                assert= true $ includes? (#{} 1 2 3) 2
                assert= false $ includes? (#{} 1 2 3) 4
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |includes-list-and-set-members)
              :code $ quote $ do
                assert= true $ includes? ([] 1 2) 2
                assert= false $ includes? ([] 1 2) 3
              :tags $ #{} :core :unit
        'index-by $ %{} 'CodeEntry
          :doc "|按键提取函数 f 将 List<T> 索引为 Map<K, T>；若多个元素映射到同一键，后面的元素会覆盖前面的元素。"
          :code $ quote $ defn index-by (xs0 f)
            loop
                acc $ {}
                xs xs0
              fn-type $ Fn (Map K T) (List T)
                -> $ Map K T
              if (&list:empty? xs) acc $ let
                  item $ &list:nth xs 0
                recur
                  &map:assoc acc (f item) item
                  &list:rest xs
          :examples $ [] $ quote
            assert=
              {} (1 |a) (2 |bb)
              index-by ([] |a |bb)
                fn (s) (.len s)
          :schema $ quote $ Fn (List T)
            Fn T (-> K) (:features :pass)
            -> $ Map K T
            :generics T K
            :where $ K Eq Hash
          :tests $ [] $ %{} 'TestEntry (:name |indexes-list-and-overwrites-duplicate-keys)
            :code $ quote $ let
                by-len $ index-by ([] |a |bb |cc |ddd)
                  fn (s) (.len s)
                empty-res $ index-by
                  assert-type ([]) (List String)
                  fn (_s) (raise |empty-index-by) 0
              assert-type by-len $ Map Number String
              assert-type empty-res $ Map Number String
              assert=
                {} (1 |a) (2 |cc) (3 |ddd)
                , by-len
              assert= ({}) empty-res
            :tags $ #{} :core :unit
        'index-of $ %{} 'CodeEntry
          :doc "|Find the first list item index as Option<Number>."
          :code $ quote $ defn index-of (xs item) (&list:index-of-from xs item 0)
          :examples $ []
            quote $ assert= (Some 1)
              index-of ([] |a |b) |b
            quote $ assert= None $ index-of ([] |a |b) |z
          :schema $ quote $ Fn (List T) T
            -> $ Option Number
            :generics T
            :where $ T Eq
          :tests $ [] $ %{} 'TestEntry (:name |returns-first-index-or-none)
            :code $ quote $ do
              assert= (Some 0)
                index-of ([] :a :b :c :a) :a
              assert= None $ index-of ([] :a :b :c) :missing
            :tags $ #{} :core :unit
        'integer? $ %{} 'CodeEntry
          :doc "|判断 Number 是否有限且恰好没有小数部分，返回 Bool 而不收窄为整数类型。NaN、正负 Infinity、非零小数返回 false，-0 返回 true。这不是安全整数范围或 Int32/UInt32 等 refinement 检查，也不执行舍入。旧函数 round? 已在 0.31.0 删除，Number 方法 .round? 已在 0.29.0 删除，均改用 integer? / .integer?。"
          :code $ quote &runtime-implementation
          :examples $ [] $ quote (integer? 12)
          :schema $ quote $ Fn Number (-> Bool)
          :tags $ #{} :builtin
          :tests $ []
            %{} 'TestEntry (:name |integer-alias-boundaries-and-evaluation)
              :code $ quote $ do
                assert= true $ integer? 0
                assert= true $ integer? -0
                assert= true $ integer? 1e100
                assert= false $ integer? 1.25
                assert= false $ integer? 0.0000000000000001
                assert= false $ integer? $ / 1 0
                assert= false $ integer? $ / 0 0
                assert= true $ .integer? -1
                assert= false $ .integer? 0.25
                assert= false $ .integer? $ / -1 0
                assert= true $ integer? $ do (println |integer-alias-free-argument) 0
                assert= false $ .integer? $ do (println |integer-alias-method-argument) 0.25
              :tags $ #{} :core :numeric-predicate :unit
            %{} 'TestEntry (:name |distinguishes-integers)
              :code $ quote $ do
                assert= true $ integer? 1
                assert= false $ integer? 1.1
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |finite-exact-integer-boundaries)
              :code $ quote $ do
                assert= true $ integer? 0
                assert= true $ integer? -0
                assert= true $ integer? 1
                assert= true $ integer? -1
                assert= true $ integer? 9007199254740992
                assert= true $ integer? 1e100
                assert= false $ integer? 1.25
                assert= false $ integer? -1.25
                assert= false $ integer? 0.0000000000000001
                assert= false $ integer? -0.0000000000000001
                assert= false $ integer? $ / 1 1e300
                assert= false $ integer? $ / -1 1e300
                assert= false $ integer? $ / 1 0
                assert= false $ integer? $ / -1 0
                assert= false $ integer? $ / 0 0
                assert= false $ integer? $ sqrt -1
              :tags $ #{} :core :numeric-predicate :unit
            %{} 'TestEntry (:name |integer-method-and-evaluation)
              :code $ quote $ do
                assert= true $ .integer? 0
                assert= true $ .integer? -0
                assert= true $ .integer? 1
                assert= true $ .integer? -1
                assert= true $ .integer? 9007199254740992
                assert= true $ .integer? 1e100
                assert= false $ .integer? 1.25
                assert= false $ .integer? -1.25
                assert= false $ .integer? 0.0000000000000001
                assert= false $ .integer? -0.0000000000000001
                assert= false $ .integer? $ / 1 1e300
                assert= false $ .integer? $ / -1 1e300
                assert= false $ .integer? $ / 0 0
                assert= false $ .integer? $ sqrt -1
                assert= false $ .integer? $ / 1 0
                assert= false $ .integer? $ / -1 0
                assert= true $ integer? $ do (println |integer-free-argument) 0
                assert= false $ .integer? $ do (println |integer-method-argument) 0.0000000000000001
              :tags $ #{} :core :numeric-predicate :unit
        'interleave $ %{} 'CodeEntry
          :doc "|Interleave two homogeneous lists, truncating to the shorter input. Both inputs and the result share one element type; explicitly use List<Dynamic> only at a reviewed heterogeneous boundary."
          :code $ quote $ defn interleave (xs0 ys0)
            loop
                acc $ []
                xs xs0
                ys ys0
              fn-type $ Fn (List T) (List T) (List T)
                -> $ List T
                :generics T
              if
                if (&list:empty? xs) true $ &list:empty? ys
                , acc $ recur
                  -> acc
                    append $ &list:nth xs 0
                    append $ &list:nth ys 0
                  rest xs
                  rest ys
          :schema $ quote $ Fn (List T) (List T)
            -> $ List T
            :generics T
          :tests $ [] $ %{} 'TestEntry (:name |truncates-to-shortest-list)
            :code $ quote $ do
              assert= ([] :a :x :b :y)
                interleave ([] :a :b :c) ([] :x :y)
              assert= ([])
                interleave ([]) ([] :x)
              assert= ([])
                interleave ([] :x) ([])
              assert= ([])
                interleave ([]) ([])
              assert= ([] nil 1 2 nil)
                interleave ([] nil 2) ([] 1 nil)
            :tags $ #{} :core :unit
        'intersection $ %{} 'CodeEntry
          :code $ quote $ defn intersection (base & xs)
            reduce xs base $ fn (acc item) (&set:intersection acc item)
          :schema $ quote $ Fn (Set T)
            & $ Set T
            -> $ Set T
            :generics T
          :tests $ []
            %{} 'TestEntry (:name |keeps-common-set-members)
              :code $ quote $ assert= (#{} 3)
                intersection (#{} 1 2 3) (#{} 2 3 4) (#{} 3 4 5)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |compares-compatible-nested-elements)
              :code $ quote $ do
                assert=
                  #{} $ [] 2
                  intersection
                    #{} ([] 1) ([] 2)
                    #{} ([] 2) ([] 3)
                assert= (#{} :a)
                  intersection (#{} :a) (#{} :a :b)
              :tags $ #{} :core :unit
        'intersperse $ %{} 'CodeEntry
          :doc "|在 List 元素之间插入同类型分隔值；保持原有元素顺序，空 List 和单元素 List 原样返回。"
          :code $ quote $ defn intersperse (xs0 separator)
            loop
                acc $ []
                xs xs0
                beginning? true
              fn-type $ Fn (List T) (List T) Bool $ -> (List T)
              &list-match-internal xs acc (x0 xss)
                recur
                  append
                    if beginning? acc $ append acc separator
                    , x0
                  , xss false
          :schema $ quote $ Fn (List T) T
            -> $ List T
            :generics T
          :tests $ []
            %{} 'TestEntry (:name |preserves-order-and-duplicates)
              :code $ quote $ assert= ([] 1 0 1 0 2)
                intersperse ([] 1 1 2) 0
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |empty-and-singleton)
              :code $ quote $ do
                assert= ([])
                  intersperse ([]) 0
                assert= ([] 7)
                  intersperse ([] 7) 0
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |receiver-method)
              :code $ quote $ assert= ([] |a |, |b)
                ([] |a |b) .intersperse |,
              :tags $ #{} :core :unit
        'is-spreading-mark? $ %{} 'CodeEntry
          :doc "|internal function for detecting syntax &\nSyntax: (is-spreading-mark? value)\nParams: value (any)\nReturns: boolean\nReturns true if value is the spreading mark symbol &"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn T (-> Bool) (:generics T)
          :tags $ #{} :builtin :internal :macro
        'join-string $ %{} 'CodeEntry
          :doc "|将 List 元素按既有显示规则逐项转为文本，并用 String 分隔符连接；空 List 返回空字符串。"
          :code $ quote $ defn join-string (xs0 sep)
            loop
                acc |
                xs xs0
                beginning? true
              fn-type $ Fn String (List T) Bool $ -> String
              &list-match-internal xs acc (x0 xss)
                recur
                  &str:concat
                    if beginning? acc $ &str:concat acc sep
                    , x0
                  , xss false
          :examples $ []
            quote $ assert= |1-2-3 $ join-string ([] 1 2 3) |-
            quote $ assert= |a,b $
              [] |a |b
              , .join-string |,
          :schema $ quote $ Fn (List T) String (-> String) (:generics T)
          :tests $ [] $ %{} 'TestEntry (:name |renders-numbers-duplicates-and-empty-list)
            :code $ quote $ do
              assert-type
                join-string ([] 1 2) |-
                , String
              assert= |1-2-3 $ join-string ([] 1 2 3) |-
              assert= |1,1,2 $ join-string ([] 1 1 2) |,
              assert= |1,1,2 $
                [] 1 1 2
                , .join-string |,
              assert= |a/b $ join-string ([] |a |b) |/
              assert= | $ join-string ([]) |,
            :tags $ #{} :core :unit
        'js-callable $ %{} 'CodeEntry
          :doc "|Checked JavaScript callable boundary from a JsObject host value to a JsCallable handle inside a `:js-ffi` adapter. Validates `typeof f === \"function\"` at runtime without weakening `js-cast`, preserving the underlying JS function reference for typed external-object trait methods."
          :code $ quote $ defn js-callable (f) (&js-callable:check f)
          :schema $ quote $ Fn JsObject (-> JsCallable) (:features :js-ffi)
          :tags $ #{} :interop :js-ffi
        'js-nullish->option $ %{} 'CodeEntry
          :doc "|Explicitly convert a JavaScript null/undefined boundary value into nominal Option<T>. This does not validate or coerce the opaque payload type."
          :code $ quote $ defn js-nullish->option (x)
            if (js-nullish? x) None $ Some x
          :examples $ []
            quote $ assert= None $ js-nullish->option nil
            quote $ assert= None $ js-nullish->option &unit
          :schema $ quote $ Fn (JsNullish T)
            -> $ Option T
            :generics T
            :features :js-ffi
          :tags $ #{} :interop :js-ffi
        'js-nullish? $ %{} 'CodeEntry
          :doc "|Return true when a JsNullish<T> boundary value is JavaScript null or undefined."
          :code $ quote $ defn js-nullish? (x)
            or (nil? x)
              = :unit $ &type-of x
          :examples $ []
            quote $ assert= true $ js-nullish? nil
            quote $ assert= true $ js-nullish? &unit
          :schema $ quote $ Fn (JsNullish T) (-> Bool) (:generics T) (:features :js-ffi)
          :tags $ #{} :interop :js-ffi
        'js-object $ %{} 'CodeEntry
          :code $ quote $ defmacro js-object (& xs)
            if
              not $ and (list? xs) (internal/&iter-list-every? xs list?)
              raise $ str-spaced "|js-object expects entries in list, got:" xs
            if
              not $ internal/&iter-list-every? xs $ fn (entry)
                &= 2 $ &list:count entry
              raise $ str-spaced "|js-object expects each entry as pair, got:" xs
            &let
              ys $ &list:concat & xs
              quasiquote $ calcit.js/&js-object ~@ys
          :schema $ quote $ Macro (& SyntaxList)
            -> $ Expr JsObject
            :features :js-ffi
          :tags $ #{} :interop :js-ffi :macro
        'js-present? $ %{} 'CodeEntry
          :doc "|Return true when a JsNullish<T> boundary contains a non-null JavaScript value."
          :code $ quote $ defn js-present? (x)
            not $ js-nullish? x
          :examples $ []
            quote $ assert= false $ js-present? nil
            quote $ assert= false $ js-present? &unit
          :schema $ quote $ Fn (JsNullish T) (-> Bool) (:generics T) (:features :js-ffi)
          :tags $ #{} :interop :js-ffi
        'js-string $ %{} 'CodeEntry
          :doc "|Checked JavaScript string boundary from a statically known String to a JsString view inside a `:js-ffi` adapter. Validates a JS string primitive at runtime without relaxing `js-cast`."
          :code $ quote $ defn js-string (s)
            JsString :value $ &js-str:check s
          :schema $ quote $ Fn String (-> JsString) (:features :js-ffi)
          :tags $ #{} :interop :js-ffi
        'js-string:char-code-at $ %{} 'CodeEntry
          :doc "|Internal JsString method implementation for JS String.prototype.charCodeAt(index), returning Option :some with a UTF-16 code unit (0..=65535) for a valid non-negative integer index within UTF-16 length, or Option :none when the string is empty or the index is out of bounds, negative, or non-integer. Public callers should use `.char-code-at` on `(js-string s)`."
          :code $ quote $ defn js-string:char-code-at (self idx)
            &js-str:char-code-at (:value self) idx
          :schema $ quote $ Fn JsString Number
            -> $ Option Number
            :features :js-ffi
          :tags $ #{} :internal :interop :js-ffi
        'js-string:replace $ %{} 'CodeEntry
          :doc "|Internal JsString method implementation for JS String.prototype.replace(pattern, replacement) preserving single-match string semantics. Public callers should use `.replace` on `(js-string s)`."
          :code $ quote $ defn js-string:replace (self pattern replacement)
            &js-str:replace (:value self) pattern replacement
          :schema $ quote $ Fn JsString String String (-> String) (:features :js-ffi)
          :tags $ #{} :internal :interop :js-ffi
        'js-string:replace-regex $ %{} 'CodeEntry
          :doc "|Internal JsString method implementation for JS String.prototype.replace(regex, callback). Public callers should use `.replace-regex` on `(js-string s)`."
          :code $ quote $ defn js-string:replace-regex (self regex callback)
            &js-str:replace-regex (:value self) regex callback
          :schema $ quote $ Fn JsString JsObject
            Fn String $ -> String
            -> String
            :features :js-ffi
          :tags $ #{} :internal :interop :js-ffi
        'js-string:to-lower-case $ %{} 'CodeEntry
          :doc "|Internal JsString method implementation for JS String.prototype.toLowerCase(). Public callers should use `.to-lower-case` on `(js-string s)`."
          :code $ quote $ defn js-string:to-lower-case (self)
            &js-str:to-lower-case $ :value self
          :schema $ quote $ Fn JsString (-> String) (:features :js-ffi)
          :tags $ #{} :internal :interop :js-ffi
        'js-string:to-upper-case $ %{} 'CodeEntry
          :doc "|Internal JsString method implementation for JS String.prototype.toUpperCase(). Public callers should use `.to-upper-case` on `(js-string s)`."
          :code $ quote $ defn js-string:to-upper-case (self)
            &js-str:to-upper-case $ :value self
          :schema $ quote $ Fn JsString (-> String) (:features :js-ffi)
          :tags $ #{} :internal :interop :js-ffi
        'js-value:as-array $ %{} 'CodeEntry
          :doc "|Non-throwing JavaScript array narrower on `JsValue`: returns `Some` (as `JsObject`) when `Array.isArray(v)`, or `None` otherwise."
          :code $ quote $ defn js-value:as-array (v)
            raise "|js-value:as-array is a JavaScript (:js-ffi) host boundary and is unavailable in the native runtime"
          :schema $ quote $ Fn JsValue
            -> $ Option JsObject
            :features :js-ffi
          :tags $ #{} :interop :js-ffi
        'js-value:as-bool $ %{} 'CodeEntry
          :doc "|Non-throwing JavaScript boolean narrower on `JsValue`: returns `Some` when `typeof v === \"boolean\"`, or `None` otherwise."
          :code $ quote $ defn js-value:as-bool (v)
            raise "|js-value:as-bool is a JavaScript (:js-ffi) host boundary and is unavailable in the native runtime"
          :schema $ quote $ Fn JsValue
            -> $ Option Bool
            :features :js-ffi
          :tags $ #{} :interop :js-ffi
        'js-value:as-buffer $ %{} 'CodeEntry
          :doc "|Non-throwing JavaScript byte view narrower on `JsValue`: returns `Some` (as `Buffer`) for `Uint8Array` and Node `Buffer` instances, or `None` otherwise."
          :code $ quote $ defn js-value:as-buffer (v)
            raise "|js-value:as-buffer is a JavaScript (:js-ffi) host boundary and is unavailable in the native runtime"
          :schema $ quote $ Fn JsValue
            -> $ Option Buffer
            :features :js-ffi
          :tags $ #{} :interop :js-ffi
        'js-value:as-callable $ %{} 'CodeEntry
          :doc "|Non-throwing JavaScript function narrower on `JsValue`: returns `Some` (as `JsCallable`) when `typeof v === \"function\"`, or `None` otherwise."
          :code $ quote $ defn js-value:as-callable (v)
            raise "|js-value:as-callable is a JavaScript (:js-ffi) host boundary and is unavailable in the native runtime"
          :schema $ quote $ Fn JsValue
            -> $ Option JsCallable
            :features :js-ffi
          :tags $ #{} :interop :js-ffi
        'js-value:as-number $ %{} 'CodeEntry
          :doc "|Non-throwing JavaScript finite number narrower on `JsValue`: returns `Some` when `typeof v === \"number\" && Number.isFinite(v)`, or `None` for `NaN`, `Infinity`, `-Infinity`, and non-numbers."
          :code $ quote $ defn js-value:as-number (v)
            raise "|js-value:as-number is a JavaScript (:js-ffi) host boundary and is unavailable in the native runtime"
          :schema $ quote $ Fn JsValue
            -> $ Option Number
            :features :js-ffi
          :tags $ #{} :interop :js-ffi
        'js-value:as-object $ %{} 'CodeEntry
          :doc "|Non-throwing JavaScript host object narrower on `JsValue`: returns `Some` for non-null JavaScript host objects while rejecting primitives, arrays, `Map`/`Set`, `Uint8Array`/`Buffer`, and Calcit runtime structures so it composes directly with `try-js-cast`."
          :code $ quote $ defn js-value:as-object (v)
            raise "|js-value:as-object is a JavaScript (:js-ffi) host boundary and is unavailable in the native runtime"
          :schema $ quote $ Fn JsValue
            -> $ Option JsObject
            :features :js-ffi
          :tags $ #{} :interop :js-ffi
        'js-value:as-string $ %{} 'CodeEntry
          :doc "|Non-throwing JavaScript string narrower on `JsValue`: returns `Some` when `typeof v === \"string\"`, or `None` otherwise."
          :code $ quote $ defn js-value:as-string (v)
            raise "|js-value:as-string is a JavaScript (:js-ffi) host boundary and is unavailable in the native runtime"
          :schema $ quote $ Fn JsValue
            -> $ Option String
            :features :js-ffi
          :tags $ #{} :interop :js-ffi
        'js-value:from $ %{} 'CodeEntry
          :doc "|Wrap a boundary value as an opaque `JsValue` inside a `:js-ffi` adapter without introducing `Dynamic` or runtime reflection predicates."
          :code $ quote $ defn js-value:from (x)
            raise "|js-value:from is a JavaScript (:js-ffi) host boundary and is unavailable in the native runtime"
          :schema $ quote $ Fn T (-> JsValue) (:generics T) (:features :js-ffi)
          :tags $ #{} :interop :js-ffi
        'js-value:nullish? $ %{} 'CodeEntry
          :doc "|Return `true` when an opaque `JsValue` is JavaScript `null` or `undefined`, and `false` otherwise."
          :code $ quote $ defn js-value:nullish? (v)
            raise "|js-value:nullish? is a JavaScript (:js-ffi) host boundary and is unavailable in the native runtime"
          :schema $ quote $ Fn JsValue (-> Bool) (:features :js-ffi)
          :tags $ #{} :interop :js-ffi
        'json-pretty $ %{} 'CodeEntry
          :doc "|internal function for pretty-printing JSON\nSyntax: (json-pretty value)\nParams: value (any JSON-compatible Calcit data)\nReturns: string\nConverts Calcit data into formatted JSON text using 2-space indentation"
          :code $ quote &runtime-implementation
          :examples $ [] $ quote
            assert= "|{\n  \"a\": 1\n}" $ json-pretty $ {} (:a 1)
          :schema $ quote $ Fn T (-> String) (:generics T)
          :tags $ #{} :builtin :internal
        'json-stringify $ %{} 'CodeEntry
          :doc "|internal function for encoding JSON\nSyntax: (json-stringify value)\nParams: value (any JSON-compatible Calcit data)\nReturns: string\nConverts Calcit data into compact JSON text. Tags and symbols are encoded as plain JSON strings"
          :code $ quote &runtime-implementation
          :examples $ []
            quote $ assert= "|\"ok\"" $ json-stringify :ok
            quote $ assert= "|{\"a\":1}" $ json-stringify
              {} $ :a 1
          :schema $ quote $ Fn T (-> String) (:generics T)
          :tags $ #{} :builtin :internal
        'json:parse $ %{} 'CodeEntry
          :doc "|Parse RFC 8259 JSON text into closed nominal `Result<JsonValue, String>` without `Dynamic`. Syntax or overflow errors return `Result :err String`. Works across Native, JS, and WASM/WASI."
          :code $ quote $ defn json:parse (source) (&try-parse-json-value Result JsonValue source)
          :examples $ []
            quote $ json:parse "|{\"a\":1,\"b\":[true,null]}"
            quote $ json:parse |{
          :schema $ quote $ Fn String
            -> $ Result JsonValue String
          :tags $ #{} :core :data
        'json:pretty $ %{} 'CodeEntry
          :doc "|Format a closed `JsonValue` into 2-space indented RFC 8259 JSON text. User code can also call `.to-json-pretty` on `JsonValue`."
          :code $ quote $ defn json:pretty (value) (&json:pretty-at value 0)
          :examples $ [] $ quote
            json:pretty $ JsonValue :object $ {}
              |a $ JsonValue :number 1
          :schema $ quote $ Fn JsonValue (-> String)
          :tags $ #{} :core :data
        'json:stringify $ %{} 'CodeEntry
          :doc "|Format a closed `JsonValue` into compact RFC 8259 JSON text. User code can also call `.to-json` on `JsonValue`."
          :code $ quote $ defn json:stringify (value)
            match value
              (:null) |null
              (:bool b) (if b |true |false)
              (:number n) (json-stringify n)
              (:string s) (json-stringify s)
              (:array xs)
                if (&list:empty? xs) |[] $ str |[
                  join-string
                    &list:map xs $ fn (item)
                      fn-type $ Fn JsonValue $ -> String
                      json:stringify item
                    , |,
                  , |]
              (:object m)
                if (&map:empty? m) |{} $ str |{
                  join-string
                    map-list-kv m $ fn (k v)
                      fn-type $ Fn String JsonValue $ -> String
                      str (json-stringify k) |: $ json:stringify v
                    , |,
                  , |}
          :examples $ [] $ quote
            json:stringify $ JsonValue :array $ [] (JsonValue :number 1) (JsonValue :null)
          :schema $ quote $ Fn JsonValue (-> String)
          :tags $ #{} :core :data
        'keys $ %{} 'CodeEntry
          :doc "|Returns Set<K> for Map<K,V>. User code should prefer `.keys`; a statically known Map receiver lowers directly to internal `&map:keys`."
          :code $ quote $ defn keys (x) (&map:keys x)
          :schema $ quote $ Fn (Map K V)
            -> $ Set K
            :generics K V
          :tests $ []
            %{} 'TestEntry (:name |returns-map-tags)
              :code $ quote $ assert= (#{} :a :b)
                keys $ &{} :a 1 :b 2
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |named-call-returns-map-keys)
              :code $ quote $ assert= (#{} :a :b)
                keys $ &{} :a 1 :b 2
              :tags $ #{} :core :types :unit
        'last $ %{} 'CodeEntry
          :doc "|Return the last item as Option<T>; empty collections produce none."
          :code $ quote $ defn last (xs) (.last xs)
          :examples $ []
            quote $ assert= (Some 3)
              last $ [] 1 2 3
            quote $ assert= (Some |o) (last |hello)
            quote $ assert= None $ last ([])
          :schema $ quote $ Fn T
            -> $ Option T::Item
            :generics T
            :where $ T Sequence
          :tests $ []
            %{} 'TestEntry (:name |returns-last-or-none)
              :code $ quote $ do
                assert= (Some 3)
                  last $ [] 1 2 3
                assert= None $ last $ []
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |returns-last-string-character)
              :code $ quote $ assert= (Some |c) (last |abc)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |named-call-lowers-statically)
              :code $ quote $ do
                assert= (Some 3)
                  last $ [] 1 2 3
                assert= (Some |c) (last |abc)
                assert= None $ last $ []
              :tags $ #{} :core :types :unit
            %{} 'TestEntry (:name |unicode-scalar-indexing)
              :code $ quote $ do
                assert= 3 $ count "|A😀中"
                assert= 8 $ &str:utf8-byte-count "|A😀中"
                assert= 2 $ count "|é"
                assert= (Some "|😀") (first "|😀中")
                assert= (Some "|😀") (last "|中😀")
                assert= (Some "|中") (last "|😀中")
                assert= (Some "|😀") (nth "|A😀中" 1)
                assert= (Some "|中") (get "|A😀中" 2)
                assert= None $ nth "|A😀中" 3
                assert= None $ get "|A😀中" 99
                assert= None $ first |
                assert= None $ last |
                assert= (Some |b) (nth |abc 1)
                assert= (Some "|文") (nth "|中文" 1)
                assert= (Some "|😀") (&str:first "|😀中")
                assert= None $ &str:first |
                assert= (Some "|中") (&str:nth "|😀中" 1)
                assert= None $ &str:nth "|😀中" 2
                assert= true $ &str:contains? "|😀中" 1
                assert= false $ &str:contains? "|😀中" 2
                assert= false $ &str:contains? | 0
                assert= "|中" $ rest "|😀中"
                assert= | $ rest |
                assert= "|😀中" $ slice "|A😀中文" 1 $ Some 3
                assert= "|😀中" $ .slice "|A😀中文" 1 $ Some 3
                assert= (Some "|中") (.nth "|A😀中" 2)
                assert= (Some "|😀") (.last "|中😀")
                assert= "|中" $ &str:slice "|😀中" 1 99
                assert= | $ &str:slice "|😀中" 99 100
                assert= | $ &str:slice "|😀中" 2 1
                assert= | $ &str:slice | 0 0
              :tags $ #{} :core :unicode :unit
            %{} 'TestEntry (:expect-trap true) (:name |rejects-invalid-string-indices)
              :code $ quote $ &str:nth "|😀" -1
              :tags $ #{} :core :unicode :unit
            %{} 'TestEntry (:name |retains-proven-sequence-payload)
              :code $ quote $ do
                assert-type
                  last $ [] 1 2
                  Option Number
                assert-type (last |abc) (Option String)
                assert= (Some 2)
                  last $ [] 1 2
                assert= (Some |c) (last |abc)
              :tags $ #{} :core :types :unit
            %{} 'TestEntry (:expect-trap true) (:name |rejects-fractional-string-index)
              :code $ quote $ &str:nth "|😀" 0.5
              :tags $ #{} :core :unicode :unit
            %{} 'TestEntry (:expect-trap true) (:name |rejects-negative-contains-index)
              :code $ quote $ &str:contains? "|😀" -1
              :tags $ #{} :core :unicode :unit
            %{} 'TestEntry (:expect-trap true) (:name |rejects-negative-slice-index)
              :code $ quote $ &str:slice "|😀" -1 1
              :tags $ #{} :core :unicode :unit
        'let $ %{} 'CodeEntry
          :doc "|macro for local bindings\nSyntax: (let ([name value] ...) body...)\nParams: pairs (list of binding pairs), body (expressions)\nReturns: result of body with bindings in scope\nCreates multiple local bindings sequentially"
          :code $ quote $ defmacro let (pairs & body)
            if
              not $ and (list? pairs) (internal/&iter-list-every? pairs list?)
              raise $ str-spaced "|expects pairs in list for let, got:" pairs
            if
              &= 1 $ &list:count pairs
              quasiquote $ &let
                ~ $ &list:nth pairs 0
                ~@ body
              if (&list:empty? pairs)
                quasiquote $ &let () ~@body
                quasiquote $ &let
                  ~ $ &list:nth pairs 0
                  let
                    ~ $ &list:rest pairs
                    ~@ body
          :examples $ []
            quote $ let
                x 1
                y 2
              + x y
            quote $ let
                a 10
              * a a
          :schema $ quote $ Macro SyntaxList (& Syntax)
            -> $ Expr T
            :generics T
          :tags $ #{} :macro
          :tests $ []
            %{} 'TestEntry (:name |new-binding-preserves-lexical-values)
              :code $ quote $ let
                  new 1
                assert= 1 new
                assert= 2 $ let
                    new 2
                  , new
                assert= 1 new
                assert= 4 $ let[] (new other) ([] 4 5) new
                assert= 6 $
                  fn (new)
                    fn-type $ Fn Number $ -> Number
                    + new 1
                  , 5
                assert= 7 $ match (Some 7)
                  (:some new) new
                  (:none) 0
              :tags $ #{} :unit
            %{} 'TestEntry
              :name |lexical-scopes-restore-values-types-and-closures
              :code $ quote $ let
                  value 3
                  text |outer
                  transform $ fn (x)
                    fn-type $ Fn Number $ -> Number
                    + x value
                assert= 4 $ let
                    value $ + value 1
                  , value
                assert= 3 value
                assert= 5 $ let
                    text 5
                  , text
                assert= |outer text
                assert= 5 $ .len text
                assert= 7 $ let
                    transform 7
                  , transform
                assert= 13 $ transform 10
                assert= 12 $ let
                    transform $ fn (x)
                      fn-type $ Fn Number $ -> Number
                      + x 2
                  transform 10
                assert= 13 $ transform 10
              :tags $ #{} :unit
        'let-some? $ %{} 'CodeEntry
          :doc "|Zero-overhead early-return binding macro over Option<T>. Evaluates each binding RHS once sequentially; (name expr) binds (:some x) into subsequent steps and body or short-circuits with None on (:none); (:let name expr) binds a plain value directly without unwrapping. Supports wildcard `_` bindings as well as empty or multiple body expressions."
          :code $ quote $ defmacro let-some? (pairs & body)
            if
              not $ list? pairs
              raise $ str-spaced "|let-some? expects binding pairs ((name expr) ...), got:" pairs
            if (&list:empty? pairs)
              if
                &= 1 $ &list:count body
                &list:nth body 0
                quasiquote $ &let () ~@body
              &let
                pair0 $ &list:nth pairs 0
                if
                  and (list? pair0)
                    &= 3 $ &list:count pair0
                    &= :let $ &list:nth pair0 0
                  &let
                    var0 $ &list:nth pair0 1
                    if
                      not $ symbol? var0
                      raise $ str-spaced "|let-some? :let expects symbol binding name, got:" var0
                      let
                          rhs0 $ &list:nth pair0 2
                          rest-pairs $ &list:rest pairs
                          bind-var $ if (&= var0 '_) (gensym |_) var0
                          body-expr $ if
                            &= 1 $ &list:count body
                            &list:nth body 0
                            quasiquote $ &let () ~@body
                          cont $ if (&list:empty? rest-pairs) body-expr $ quasiquote (let-some? ~rest-pairs ~@body)
                        quasiquote $ &let (~bind-var ~rhs0) ~cont
                  if
                    not $ and (list? pair0)
                      &= 2 $ &list:count pair0
                    raise $ str-spaced "|let-some? expects binding (name expr) or (:let name expr), got:" pair0
                    &let
                      var0 $ &list:nth pair0 0
                      if
                        not $ symbol? var0
                        raise $ str-spaced "|let-some? expects symbol binding name, got:" var0
                        let
                            rhs0 $ &list:nth pair0 1
                            rest-pairs $ &list:rest pairs
                            bind-var $ if (&= var0 '_) (gensym |_) var0
                            body-expr $ if
                              &= 1 $ &list:count body
                              &list:nth body 0
                              quasiquote $ &let () ~@body
                            cont $ if (&list:empty? rest-pairs) body-expr $ quasiquote (let-some? ~rest-pairs ~@body)
                          quasiquote $ match ~rhs0
                            (:some ~bind-var) ~cont
                            (:none) (Option :none)
          :examples $ []
            quote $ let-some?
                a $ Some 10
                b $ Some 20
              Some $ &+ a b
            quote $ let-some?
                a $ Some 10
                _ $ assert-type None $ Option Number
              Some a
          :schema $ quote $ Macro SyntaxList (& Syntax)
            -> $ Expr $ Option T
            :generics T
          :tags $ #{} :macro
          :tests $ []
            %{} 'TestEntry
              :name |chains-some-bindings-and-wildcard-with-typed-payloads
              :code $ quote $ do
                assert= (Some 13)
                  let-some?
                      x $ first $ [] 10 20
                      _ $ Some |ok
                      y $ last $ [] 1 2 3
                    assert= 10 x
                    Some $ &+ x y
                assert= (Some 4)
                  let-some?
                      label $
                        {} $ :name |wasm
                        , .get :name
                    Some $ .len label
                assert= (Some 42)
                  let-some? () $ Some 42
              :tags $ #{} :core :unit
            %{} 'TestEntry
              :name |short-circuits-on-none-without-evaluating-later-steps
              :code $ quote $ do
                assert= None $ let-some?
                    _ $ assert-type None $ Option Number
                    _ $ assert-type (raise |unreached-second-step) (Option Number)
                  assert-type (raise |unreached-body) (Option Number)
                assert= None $ let-some?
                    x $ Some 7
                    _ $
                      {} $ :a 1
                      , .get :missing
                    _ $ assert-type (raise |unreached-third-step) (Option Number)
                  Some x
                assert= (Some 12)
                  let-some?
                      x $ Some 3
                      x $ Some $ &* x 4
                    Some x
                assert= (Some 9)
                  let-some?
                      a $ Some 4
                      b $ let-some?
                          inner $ Some 5
                        Some inner
                    Some $ &+ a b
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |supports-inline-let-pure-bindings)
              :code $ quote $ do
                assert= (Some 25)
                  let-some?
                      :let base 5
                      x $ first $ [] 10 20
                      :let total $ &+ base x
                      :let _ $ &+ total 1
                      y $ last $ [] 1 2 10
                    Some $ &+ total y
                assert= None $ let-some?
                    :let prefix |ok
                    _ $ assert-type None $ Option Number
                    :let _ $ raise |unreached-pure-binding
                  Some prefix
                assert= (Some 12)
                  let-some?
                      x $ Some 4
                      :let x $ &* x 3
                    Some x
              :tags $ #{} :core :unit
        'let? $ %{} 'CodeEntry
          :doc "|Zero-overhead early-return binding macro over Result<T, E>. Evaluates each binding RHS once sequentially; (name expr) binds (:ok x) into subsequent steps and body or short-circuits with (Result :err err) on (:err err); (:let name expr) binds a plain value directly without unwrapping. Supports wildcard `_` bindings as well as empty or multiple body expressions."
          :code $ quote $ defmacro let? (pairs & body)
            if
              not $ list? pairs
              raise $ str-spaced "|let? expects binding pairs ((name expr) ...), got:" pairs
            if (&list:empty? pairs)
              if
                &= 1 $ &list:count body
                &list:nth body 0
                quasiquote $ &let () ~@body
              &let
                pair0 $ &list:nth pairs 0
                if
                  and (list? pair0)
                    &= 3 $ &list:count pair0
                    &= :let $ &list:nth pair0 0
                  &let
                    var0 $ &list:nth pair0 1
                    if
                      not $ symbol? var0
                      raise $ str-spaced "|let? :let expects symbol binding name, got:" var0
                      let
                          rhs0 $ &list:nth pair0 2
                          rest-pairs $ &list:rest pairs
                          bind-var $ if (&= var0 '_) (gensym |_) var0
                          body-expr $ if
                            &= 1 $ &list:count body
                            &list:nth body 0
                            quasiquote $ &let () ~@body
                          cont $ if (&list:empty? rest-pairs) body-expr $ quasiquote (let? ~rest-pairs ~@body)
                        quasiquote $ &let (~bind-var ~rhs0) ~cont
                  if
                    not $ and (list? pair0)
                      &= 2 $ &list:count pair0
                    raise $ str-spaced "|let? expects binding (name expr) or (:let name expr), got:" pair0
                    &let
                      var0 $ &list:nth pair0 0
                      if
                        not $ symbol? var0
                        raise $ str-spaced "|let? expects symbol binding name, got:" var0
                        let
                            rhs0 $ &list:nth pair0 1
                            rest-pairs $ &list:rest pairs
                            err# $ gensym |err
                            bind-var $ if (&= var0 '_) (gensym |_) var0
                            body-expr $ if
                              &= 1 $ &list:count body
                              &list:nth body 0
                              quasiquote $ &let () ~@body
                            cont $ if (&list:empty? rest-pairs) body-expr $ quasiquote (let? ~rest-pairs ~@body)
                          quasiquote $ match ~rhs0
                            (:ok ~bind-var) ~cont
                            (:err ~err#) (Result :err ~err#)
          :examples $ []
            quote $ let?
                a $ Result :ok 10
                b $ Result :ok 20
              Result :ok $ &+ a b
            quote $ let?
                a $ Result :ok 10
                _ $ Result :err |failed
              Result :ok a
          :schema $ quote $ Macro SyntaxList (& Syntax)
            -> $ Expr $ Result T E
            :generics T E
          :tags $ #{} :macro
          :tests $ []
            %{} 'TestEntry
              :name |chains-ok-bindings-and-wildcard-with-typed-payloads
              :code $ quote $ do
                assert= (Result :ok 20)
                  let?
                      a $ parse-float |12
                      _ $ Result :ok true
                      b $ Result :ok 8
                    assert= 12 a
                    Result :ok $ &+ a b
                assert= (Result :ok 3)
                  let?
                      label $ Result :ok |abc
                    Result :ok $ .len label
                assert= (Result :ok 42)
                  let? () $ Result :ok 42
              :tags $ #{} :core :unit
            %{} 'TestEntry
              :name |short-circuits-on-err-without-evaluating-later-steps
              :code $ quote $ do
                assert= (Result :err |bad-input)
                  let?
                      _ $ assert-type (Result :err |bad-input) (Result Number String)
                      _ $ assert-type (raise |unreached-second-step) (Result Number String)
                    assert-type (raise |unreached-body) (Result Number String)
                assert= (Result :err :denied)
                  let?
                      user $ assert-type (Result :ok |ada) (Result String Tag)
                      _ $ assert-type (Result :err :denied) (Result Number Tag)
                      _ $ assert-type (raise |unreached-third-step) (Result Number Tag)
                    Result :ok $ .len user
                assert= (Result :err |guard-failed)
                  let?
                      x $ Result :ok 1
                      _ $ Result :err |guard-failed
                      y $ Result :ok $ raise |unreached-rhs
                    Result :ok $ &+ x y
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |preserves-lexical-shadowing-and-hygiene)
              :code $ quote $ let
                  err |outer-err
                assert= (Result :ok |outer-err:5)
                  let?
                      x $ Result :ok 5
                    Result :ok $ str err |: x
                assert= (Result :ok 6)
                  let?
                      x $ Result :ok 2
                      x $ Result :ok $ &* x 3
                    Result :ok x
                assert= (Result :ok 15)
                  let?
                      a $ Result :ok 10
                      b $ let?
                          inner $ Result :ok 5
                        Result :ok inner
                    Result :ok $ &+ a b
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |supports-inline-let-pure-bindings)
              :code $ quote $ do
                assert= (Result :ok 27)
                  let?
                      :let base 10
                      a $ parse-float |12
                      :let doubled $ &* a 2
                      :let _ $ &+ base 1
                      b $ Result :ok 3
                    Result :ok $ &+ doubled b
                assert= (Result :err |stop-early)
                  let?
                      :let prefix |ok
                      _ $ assert-type (Result :err |stop-early) (Result Number String)
                      :let _ $ raise |unreached-pure-binding
                    Result :ok prefix
                assert= (Result :ok 15)
                  let?
                      x $ Result :ok 5
                      :let x $ &* x 3
                    Result :ok x
              :tags $ #{} :core :unit
        'let[] $ %{} 'CodeEntry
          :doc "|Destructures a sequential value inside `let`, assigning each position to declared names and supporting `&` rest bindings."
          :code $ quote $ defmacro let[] (vars data & body)
            if
              not $ and (list? vars)
                internal/&iter-list-every? vars $ fn (x)
                  or (symbol? x) (is-spreading-mark? x)
              raise $ str-spaced "|expects a list of definitions, got:" vars
            let
                variable? $ symbol? data
                v $ if variable? data $ gensym |v
                defs $ loop
                    acc $ []
                    xs vars
                    idx 0
                  if (&list:empty? xs) acc $ &let ()
                    if
                      not $ or
                        symbol? $ &list:nth xs 0
                        is-spreading-mark? $ &list:nth xs 0
                      raise $ &str:concat "|Expected symbol for vars: " $ &list:nth xs 0
                    if
                      is-spreading-mark? $ &list:nth xs 0
                      &let ()
                        assert "|expected list spreading" $ &= 2 $ &list:count xs
                        append acc $ [] (&list:nth xs 1)
                          quasiquote $ &list:slice ~v ~idx
                      recur
                        append acc $ [] (&list:nth xs 0)
                          quasiquote $ &list:nth ~v ~idx
                        rest xs
                        inc idx
              if variable?
                quasiquote $ let (~ defs) (~@ body)
                quasiquote $ &let (~v ~data)
                  let (~ defs) (~@ body)
          :examples $ []
            quote $ let[] (x y) ([] 1 2) (+ x y)
            quote $ let[] (head & tail) ([] 9 8 7) (count tail)
          :schema $ quote $ Macro SyntaxList (Expr A) (& Syntax)
            -> $ Expr T
            :generics A T
          :tags $ #{} :macro
          :tests $ [] $ %{} 'TestEntry (:name |destructures-positional-and-rest-bindings)
            :code $ quote $ do
              let[] (x y) ([] 1 2)
                assert= 3 $ &+ x y
              let[] (head & tail) ([] 9 8 7)
                do (assert= 9 head)
                  assert= ([] 8 7) tail
            :tags $ #{} :core :unit
        'let{} $ %{} 'CodeEntry
          :doc "|Destructures a statically typed Struct by field name: `let{} (id text) task body` binds each name to the required field read `(:name task)`, so every binding keeps the declared field type. A name that is not a field of the Struct is a check-time error (`E_STRUCT_CONTRACT`); a receiver that is not a known Struct is reported like `(:field value)`. The data expression is evaluated once."
          :code $ quote $ defmacro let{} (fields data & body)
            if
              not $ and (list? fields) (internal/&iter-list-every? fields symbol?)
              raise $ str-spaced "|let{} expects a list of field names, got:" fields
            if (&list:empty? fields) (raise "|let{} expects at least one field name")
            let
                variable? $ symbol? data
                v $ if variable? data $ gensym |v
                defs $ map fields $ fn (field)
                  [] field $ [] (&turn-tag field) v
              if variable?
                quasiquote $ let (~ defs) (~@ body)
                quasiquote $ &let (~v ~data)
                  let (~ defs) (~@ body)
          :examples $ [] $ quote
            let
                Point $ defstruct Point (:x Number) (:y Number)
                p $ Point :x 1 :y 2
              let{} (x y) p $ + x y
          :schema $ quote $ Macro SyntaxList (Expr A) (& Syntax)
            -> $ Expr T
            :generics A T
          :tags $ #{} :macro
          :tests $ [] $ %{} 'TestEntry (:name |destructures-struct-fields-by-name)
            :code $ quote $ let
                Task $ defstruct Task (:id Number) (:text String) (:done? Bool)
                task $ Task :id 1 :text |write :done? false
              let{} (id text done?) task (assert= 1 id) (assert= |write text) (assert= false done?)
              assert= 3 $ let{} (id) (Task :id 3 :text |x :done? true) id
              let{} (text) task $ assert= 5 $ .len text
            :tags $ #{} :core :unit
        'list:dedup $ %{} 'CodeEntry
          :doc "|List 的内部方法实现；公开代码使用 .dedup。折叠连续相等的相邻元素（保留每段第一个），不去除非相邻重复项。"
          :code $ quote $ defn list:dedup (xs0)
            if (&list:empty? xs0) xs0 $ let
                first-item $ &list:nth xs0 0
              loop
                  prev first-item
                  acc $ [] first-item
                  xs $ &list:rest xs0
                fn-type $ Fn T (List T) (List T)
                  -> $ List T
                if (&list:empty? xs) acc $ let
                    item $ &list:nth xs 0
                    next-xs $ &list:rest xs
                  if (= item prev) (recur prev acc next-xs)
                    recur item (append acc item) next-xs
          :examples $ [] $ quote
            assert= ([] 1 2 1 3)
              .dedup $ [] 1 1 2 2 2 1 3 3
          :schema $ quote $ Fn (List T)
            -> $ List T
            :generics T
            :where $ T Eq
          :tags $ #{} :internal
          :tests $ [] $ %{} 'TestEntry
            :name |collapses-consecutive-equal-elements-via-list-method
            :code $ quote $ let
                empty-xs $ assert-type ([]) (List Number)
                res $ .dedup $ [] 1 1 2 2 2 1 3 3
                strs $ .dedup $ [] |a |a |b |a |a
                single $ .dedup $ [] 42
              assert-type res $ List Number
              assert-type strs $ List String
              assert= ([] 1 2 1 3) res
              assert= ([] |a |b |a) strs
              assert= ([] 42) single
              assert= empty-xs $ .dedup empty-xs
            :tags $ #{} :core :unit
        'list:max-by $ %{} 'CodeEntry
          :doc "|List 的内部方法实现；公开代码使用 .max-by。按数值键函数 f 返回使 (f item) 最大的第一个元素，空列表返回 Option :none。"
          :code $ quote $ defn list:max-by (xs0 f)
            if (&list:empty? xs0) None $ let
                first-item $ &list:nth xs0 0
              loop
                  best first-item
                  best-key $ f first-item
                  xs $ &list:rest xs0
                fn-type $ Fn T Number (List T)
                  -> $ Option T
                if (&list:empty? xs) (Some best)
                  let
                      item $ &list:nth xs 0
                      k $ f item
                      next-xs $ &list:rest xs
                    if (> k best-key) (recur item k next-xs) (recur best best-key next-xs)
          :examples $ [] $ quote
            assert= (Some |ccc)
              .max-by ([] |a |ccc |bb)
                fn (s) (&str:count s)
          :schema $ quote $ Fn (List T)
            Fn T (-> Number) (:features :pass)
            -> $ Option T
            :generics T
          :tags $ #{} :internal
          :tests $ [] $ %{} 'TestEntry (:name |finds-max-by-key-via-list-method)
            :code $ quote $ let
                empty-xs $ assert-type ([]) (List String)
                words $ [] |a |ccc |bb |ddd
                res $ .max-by words $ fn (s) (&str:count s)
                empty-res $ .max-by empty-xs $ fn (s) (&str:count s)
                nums $ .max-by ([] -2 5 3 5)
                  fn (x) x
              assert-type res $ Option String
              assert-type empty-res $ Option String
              assert= (Some |ccc) res
              assert= None empty-res
              assert= (Some 5) nums
            :tags $ #{} :core :unit
        'list:min-by $ %{} 'CodeEntry
          :doc "|List 的内部方法实现；公开代码使用 .min-by。按数值键函数 f 返回使 (f item) 最小的第一个元素，空列表返回 Option :none。"
          :code $ quote $ defn list:min-by (xs0 f)
            if (&list:empty? xs0) None $ let
                first-item $ &list:nth xs0 0
              loop
                  best first-item
                  best-key $ f first-item
                  xs $ &list:rest xs0
                fn-type $ Fn T Number (List T)
                  -> $ Option T
                if (&list:empty? xs) (Some best)
                  let
                      item $ &list:nth xs 0
                      k $ f item
                      next-xs $ &list:rest xs
                    if (< k best-key) (recur item k next-xs) (recur best best-key next-xs)
          :examples $ [] $ quote
            assert= (Some |a)
              .min-by ([] |ccc |a |bb)
                fn (s) (&str:count s)
          :schema $ quote $ Fn (List T)
            Fn T (-> Number) (:features :pass)
            -> $ Option T
            :generics T
          :tags $ #{} :internal
          :tests $ [] $ %{} 'TestEntry (:name |finds-min-by-key-via-list-method)
            :code $ quote $ let
                empty-xs $ assert-type ([]) (List String)
                words $ [] |ccc |a |bb |d
                res $ .min-by words $ fn (s) (&str:count s)
                empty-res $ .min-by empty-xs $ fn (s) (&str:count s)
                nums $ .min-by ([] -2 -5 3 -5)
                  fn (x) x
              assert-type res $ Option String
              assert-type empty-res $ Option String
              assert= (Some |a) res
              assert= None empty-res
              assert= (Some -5) nums
            :tags $ #{} :core :unit
        'list:split-at $ %{} 'CodeEntry
          :doc "|List 的内部方法实现；公开代码使用 .split-at。按索引 n 将 List<T> 拆分为二元组 Tuple<List<T>, List<T>>；n <= 0 时左段为空，n >= 长度时右段为空。"
          :code $ quote $ defn list:split-at (xs n)
            let
                len $ &list:count xs
              if (<= n 0)
                []
                  assert-type ([]) (List T)
                  , xs
                if (>= n len)
                  [] xs $ assert-type ([]) (List T)
                  [] (&list:slice xs 0 n) (&list:slice xs n len)
          :examples $ [] $ quote
            assert=
              [] ([] 1 2) ([] 3 4)
              .split-at ([] 1 2 3 4) 2
          :schema $ quote $ Fn (List T) Number
            -> $ Tuple (List T) (List T)
            :generics T
          :tags $ #{} :internal
          :tests $ [] $ %{} 'TestEntry (:name |splits-list-at-index-via-list-method)
            :code $ quote $ let
                xs $ [] 1 2 3 4
                empty-xs $ assert-type ([]) (List Number)
                mid $ .split-at xs 2
                zero $ .split-at xs 0
                neg $ .split-at xs -3
                over $ .split-at xs 10
                empty-res $ .split-at empty-xs 2
              assert-type mid $ Tuple (List Number) (List Number)
              assert=
                [] ([] 1 2) ([] 3 4)
                , mid
              assert= ([] empty-xs xs) zero
              assert= ([] empty-xs xs) neg
              assert= ([] xs empty-xs) over
              assert= ([] empty-xs empty-xs) empty-res
            :tags $ #{} :core :unit
        'list:windows $ %{} 'CodeEntry
          :doc "|List 的内部方法实现；公开代码使用 .windows。返回长度为 n 的连续滑动窗口列表 List<List<T>>；当 n <= 0 或 n 大于列表长度时返回空列表。"
          :code $ quote $ defn list:windows (xs n)
            let
                len $ &list:count xs
                empty-out $ assert-type ([])
                  List $ List T
              if (<= n 0) empty-out $ if (> n len) empty-out $ let
                  last-start $ &- len n
                loop
                    idx 0
                    acc empty-out
                  fn-type $ Fn Number
                    List $ List T
                    -> $ List $ List T
                  if (> idx last-start) acc $ recur (&+ idx 1)
                    append acc $ &list:slice xs idx $ &+ idx n
          :examples $ [] $ quote
            assert=
              [] ([] 1 2) ([] 2 3) ([] 3 4)
              .windows ([] 1 2 3 4) 2
          :schema $ quote $ Fn (List T) Number
            -> $ List $ List T
            :generics T
          :tags $ #{} :internal
          :tests $ [] $ %{} 'TestEntry (:name |produces-sliding-windows-via-list-method)
            :code $ quote $ let
                xs $ [] 1 2 3 4
                empty-xs $ assert-type ([]) (List Number)
                empty-out $ assert-type ([])
                  List $ List Number
                w2 $ .windows xs 2
                w1 $ .windows ([] 10 20) 1
                w4 $ .windows xs 4
              assert-type w2 $ List $ List Number
              assert=
                [] ([] 1 2) ([] 2 3) ([] 3 4)
                , w2
              assert=
                [] ([] 10) ([] 20)
                , w1
              assert= ([] xs) w4
              assert= empty-out $ .windows xs 0
              assert= empty-out $ .windows xs -1
              assert= empty-out $ .windows xs 5
              assert= empty-out $ .windows empty-xs 2
            :tags $ #{} :core :unit
        'list? $ %{} 'CodeEntry
          :doc "|checks if value is a list\nSyntax: (list? x)\nParams: x (any)\nReturns: true if x is a list, false otherwise\nType predicate for list data structure"
          :code $ quote &runtime-implementation
          :examples $ []
            quote $ list? $ [] 1 2 3
            quote $ list? $ {}
          :schema $ quote $ Fn T (-> Bool) (:generics T) (:guard List)
          :tags $ #{} :builtin :dynamic :internal
        'loop $ %{} 'CodeEntry
          :doc "|Named-let style looping macro. Binds initial values once and uses `recur` to update bindings in a tail-recursive way without stack growth."
          :code $ quote $ defmacro loop (pairs & body)
            if
              not $ list? pairs
              raise $ str-spaced "|expects pairs in loop, got:" pairs
            if
              not $ internal/&iter-list-every? pairs $ defn detect-pairs? (x)
                if (list? x)
                  &= 2 $ &list:count x
                  , false
              raise $ str-spaced "|expects pairs in pairs in loop, got:" pairs
            let
                args $ &list:map pairs $ fn (pair)
                  if (list? pair) (&list:nth pair 0) (raise "|expects pairs in pairs in loop")
                values $ &list:map pairs $ fn (pair)
                  if (list? pair) (&list:nth pair 1) (raise "|expects pairs in pairs in loop")
              assert "|loop requires symbols in pairs" $ internal/&iter-list-every? args symbol?
              quasiquote $
                defn generated-loop ~args ~@body
                , ~@values
          :examples $ [] $ quote
            assert= 6 $ loop
                total 0
                xs $ [] 1 2 3
              match (first xs)
                (:none) total
                (:some head)
                  recur (+ total head) (rest xs)
          :schema $ quote $ Macro SyntaxList (& Syntax)
            -> $ Expr T
            :generics T
          :tags $ #{} :macro
          :tests $ [] $ %{} 'TestEntry (:name |preserves-standalone-loop-effects)
            :code $ quote $ let
                state $ ref 0
              loop
                  x 3
                if (> x 0)
                  do (swap! state + x)
                    recur $ dec x
              assert= 6 $ deref state
            :tags $ #{} :core :count-contract :unit
        'macro? $ %{} 'CodeEntry
          :code $ quote $ defn macro? (x)
            &= (&type-of x) :macro
          :schema $ quote $ Fn T (-> Bool) (:generics T)
        'macroexpand $ %{} 'CodeEntry
          :doc "|internal syntax for expanding macros until recursive calls are resolved\nSyntax: (macroexpand expr)\nParams: expr (macro call)\nReturns: fully expanded code\nExpands macros recursively until no more macro calls remain"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn Syntax (-> Syntax)
          :tags $ #{} :builtin :internal :macro :meta :syntax
        'macroexpand-1 $ %{} 'CodeEntry
          :doc "|internal syntax for expanding macro just once for debugging\nSyntax: (macroexpand-1 expr)\nParams: expr (macro call)\nReturns: one-level expanded code\nExpands macro only one level for debugging purposes"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn Syntax (-> Syntax)
          :tags $ #{} :builtin :internal :macro :meta :syntax
        'macroexpand-all $ %{} 'CodeEntry
          :doc "|internal syntax for expanding macro until macros inside are resolved\nSyntax: (macroexpand-all expr)\nParams: expr (code with macros)\nReturns: fully expanded code\nExpands all macros including nested ones"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn Syntax (-> Syntax)
          :tags $ #{} :builtin :internal :macro :meta :syntax
        'map $ %{} 'CodeEntry
          :doc "|Collection mapping function. Applies a function to each element of a list, set, or map, returning a structure of the same shape."
          :code $ quote $ defn map (xs f) (.map xs f)
          :examples $ []
            quote $ assert= ([] 2 3 4)
              map ([] 1 2 3) inc
            quote $ assert= ([] |1 |2 |3)
              map ([] 1 2 3) str
          :schema $ quote $ Fn C
            Fn C::Item (-> B) (:features :pass)
            -> $ C::Mapped B
            :generics C B
            :where $ C Mappable
            :cases $ Fn (Map K V)
              Fn (Tuple K V)
                -> $ Tuple K2 V2
                :features :pass
              -> $ Map K2 V2
              :generics K V K2 V2
          :tests $ []
            %{} 'TestEntry (:name |maps-over-sets)
              :code $ quote $ assert= (#{} 2 3 4)
                map (#{} 1 2 3) inc
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |maps-map-pairs)
              :code $ quote $ assert= (&{} :a 11 :b 12)
                map (&{} :a 1 :b 2)
                  fn (pair)
                    [] (&list:nth pair 0)
                      + 10 $ &list:nth pair 1
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |preserves-open-payload-callback)
              :code $ quote $ let
                  consume $ fn (xs)
                    fn-type $ Fn (List Dynamic)
                      -> $ List Dynamic
                    map xs $ fn (value)
                      fn-type $ Fn Dynamic $ -> Dynamic
                      , value
                assert= ([] 1 :ready)
                  consume $ [] 1 :ready
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |infers-struct-fields-in-callback)
              :code $ quote $ assert= ([] |a |b)
                map
                  [] (FsPath :value |a) (FsPath :value |b)
                  fn (path) (:value path)
              :tags $ #{} :core :unit
        'map-entries $ %{} 'CodeEntry
          :doc "|将 Map<K,V> 转为 List<MapEntry<K,V>>，保留 key/value 类型；需要类型化排序时使用它，旧 &map:to-list 保持原语义。"
          :code $ quote $ defn map-entries (xs)
            map-list-kv xs $ fn (key value) (MapEntry :key key :value value)
          :schema $ quote $ Fn (Map K V)
            -> $ List $ MapEntry K V
            :generics K V
          :tests $ []
            %{} 'TestEntry (:name |preserves-key-value-types)
              :code $ quote $ do
                let
                    entries $ map-entries $ &{} :a 1 :b 2
                  assert-type entries $ List $ MapEntry Tag Number
                  assert= 2 $ count entries
                  assert= (#{} 1 2)
                    &list:to-set $ map entries $ fn (entry) (:value entry)
                , &unit
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |survives-sort-and-indexing)
              :code $ quote $ do
                let
                    entries $ map-entries $ &{} |b 2 |a 1
                    sorted $ &list:sort-by entries :value
                    values $ map-indexed sorted $ fn (idx entry) (:value entry)
                  assert-type values $ List Number
                  assert= ([] 1 2) values
                , &unit
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |infers-sort-comparator-fields)
              :code $ quote $ do
                let
                    entries $ map-entries $ &{} |b 2 |a 1
                    sorted $ sort entries $ fn (left right)
                      - (:value left) (:value right)
                    values $ map sorted $ fn (entry) (:value entry)
                  assert-type sorted $ List $ MapEntry String Number
                  assert= ([] 1 2) values
                , &unit
              :tags $ #{} :core :unit
        'map-indexed $ %{} 'CodeEntry
          :doc "|Map over a List<T> with indices. The callback receives (index value), and the result is List<U>."
          :code $ quote $ defn map-indexed (xs f)
            foldl xs ([])
              defn %map-indexed (acc x)
                fn-type $ Fn (List U) T $ -> (List U)
                append acc $ f (&list:count acc) x
          :examples $ []
            quote $ assert= ([] 10 21 32)
              map-indexed ([] 10 20 30)
                fn (i x) (&+ i x)
            quote $ assert=
              [] ([] 0 |a) ([] 1 |b)
              map-indexed ([] |a |b)
                fn (i x) ([] i x)
          :schema $ quote $ Fn (List T)
            Fn Number T (-> U) (:features :pass)
            -> $ List U
            :generics T U
          :tests $ []
            %{} 'TestEntry (:name |passes-index-and-value)
              :code $ quote $ assert=
                [] ([] 0 |0) ([] 1 |1) ([] 2 |2)
                map-indexed (range 3)
                  fn (idx x)
                    [] idx $ &str x
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |passes-index-before-value)
              :code $ quote $ do
                assert= ([] 0 1)
                  map-indexed ([] 5 6)
                    fn (idx x) idx
                assert= ([] 50 61)
                  map-indexed ([] 5 6)
                    fn (idx x)
                      &+ idx $ &* 10 x
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |preserves-open-payload-with-index)
              :code $ quote $ let
                  xs $ assert-type ([] 1 :ready) (List Dynamic)
                assert=
                  [] ([] 0 1) ([] 1 :ready)
                  map-indexed xs $ fn (idx value) ([] idx value)
              :tags $ #{} :core :unit
        'map-keys $ %{} 'CodeEntry
          :doc "|保留 Map 的全部值不变，对每个键应用函数 f 后生成新的 Map<K2, V>，不修改原 Map；若多个原键映射到同一新键，则按遍历顺序保留后写入的条目。"
          :code $ quote $ defn map-keys (xs f)
            &map:fold-kv xs ({})
              fn (acc key value)
                fn-type $ Fn (Map K2 V) K V $ -> (Map K2 V)
                &map:assoc acc (f key) value
          :examples $ [] $ quote
            assert=
              {} (|k1 10) (|k2 20)
              map-keys
                {} (1 10) (2 20)
                fn (k) (str |k k)
          :schema $ quote $ Fn (Map K V)
            Fn K (-> K2) (:features :pass)
            -> $ Map K2 V
            :generics K V K2
            :where $ K2 Eq Hash
          :tests $ []
            %{} 'TestEntry (:name |transforms-keys-preserving-values-and-types)
              :code $ quote $ let
                  input $ {} (1 |a) (2 |b)
                  mapped $ map-keys input $ fn (k) (str |k= k)
                  empty-mapped $ map-keys
                    assert-type ({}) (Map Number String)
                    fn (_k) (raise |empty-map-keys) |never
                assert-type mapped $ Map String String
                assert-type empty-mapped $ Map String String
                assert=
                  {} (|k=1 |a) (|k=2 |b)
                  , mapped
                assert=
                  {} (1 |a) (2 |b)
                  , input
                assert= ({}) empty-mapped
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |supports-map-method-syntax)
              :code $ quote $ let
                  m $ {} (|a 1) (|b 2)
                  res $ .map-keys m $ fn (k) (str |k_ k)
                assert-type res $ Map String Number
                assert=
                  {} (|k_a 1) (|k_b 2)
                  , res
              :tags $ #{} :core :unit
        'map-list-kv $ %{} 'CodeEntry
          :doc "|Collects one output value per map entry with a typed key/value callback. Returns List<U> from Map<K,V> and Fn(K,V)->U without erasing the key/value relation."
          :code $ quote $ defn map-list-kv (xs f)
            &map:fold-kv xs ([])
              fn (acc key value)
                fn-type $ Fn (List U) K V $ -> (List U)
                append acc $ f key value
          :schema $ quote $ Fn (Map K V)
            Fn K V (-> U) (:features :pass)
            -> $ List U
            :generics K V U
          :tests $ []
            %{} 'TestEntry (:name |collects-typed-key-value-results)
              :code $ quote $ do
                assert= (#{} 10 20)
                  &list:to-set $ map-list-kv (&{} :a 1 :b 2)
                    fn (key value) (* value 10)
                assert= (#{} |a=1 |b=2)
                  &list:to-set $ map-list-kv (&{} |a 1 |b 2)
                    fn (key value) (str key |= value)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |preserves-nominal-key-value-fields)
              :code $ quote $ let
                  input $ {}
                    |a $ FsPath :value |first
                    |b $ FsPath :value |second
                  result $ map-list-kv input $ fn (key path)
                    str key |= $ :value path
                assert-type result $ List String
                assert= (#{} |a=first |b=second) (result .to-set)
              :tags $ #{} :core :map-kv-proof :unit
            %{} 'TestEntry (:expect-trap |map-callback-failed) (:name |preserves-iteration-effects-and-failure)
              :code $ quote $ let
                  input $ {} (:a 1) (:b 2) (:c 3)
                  calls $ ref 0
                  source-calls $ ref 0
                  result $ map-list-kv
                    do (swap! source-calls inc) input
                    fn (key value) (swap! calls inc) value
                  expected $ foldl input ([])
                    fn (acc pair)
                      append acc $ &list:nth pair 1
                assert= expected result
                assert= 1 $ deref source-calls
                assert= 3 $ deref calls
                assert= ([])
                  map-list-kv ({})
                    fn (key value) (raise |empty-callback-must-not-run)
                map-list-kv input $ fn (key value) (raise |map-callback-failed)
              :tags $ #{} :core :map-kv-proof :unit
        'map-values $ %{} 'CodeEntry
          :doc "|保留 Map 的全部键不变，对每个值应用函数 f 后生成新的 Map<K, U>，不修改原 Map。"
          :code $ quote $ defn map-values (xs f)
            &map:fold-kv xs ({})
              fn (acc key value)
                fn-type $ Fn (Map K U) K V $ -> (Map K U)
                &map:assoc acc key $ f value
          :examples $ [] $ quote
            assert=
              {} (:a |1) (:b |2)
              map-values
                {} (:a 1) (:b 2)
                fn (v) (str v)
          :schema $ quote $ Fn (Map K V)
            Fn V (-> U) (:features :pass)
            -> $ Map K U
            :generics K V U
          :tests $ []
            %{} 'TestEntry (:name |transforms-values-preserving-keys-and-types)
              :code $ quote $ let
                  input $ {} (:a 1) (:b 2)
                  mapped $ map-values input $ fn (v) (str |v= v)
                  empty-mapped $ map-values
                    assert-type ({}) (Map Tag Number)
                    fn (_v) (raise |empty-map-values) |never
                assert-type mapped $ Map Tag String
                assert=
                  {} (:a |v=1) (:b |v=2)
                  , mapped
                assert=
                  {} (:a 1) (:b 2)
                  , input
                assert= ({}) empty-mapped
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |supports-map-method-syntax)
              :code $ quote $ let
                  input $ {} (:a 1) (:b 2)
                  res $ .map-values input $ fn (v) (&* v 10)
                assert-type res $ Map Tag Number
                assert=
                  {} (:a 10) (:b 20)
                  , res
              :tags $ #{} :core :unit
        'map:get-or $ %{} 'CodeEntry
          :doc "|Map 的内部方法实现；公开代码使用 .get-or。按键 k 查询 Map<K, V>，存在时返回对应值，不存在时返回默认值 default。"
          :code $ quote $ defn map:get-or (m k default)
            match (&map:get m k)
              (:some v) v
              (:none) default
          :examples $ [] $ quote
            assert= 99 $ .get-or
              {} $ :a 1
              , :missing 99
          :schema $ quote $ Fn (Map K V) K V (-> V) (:generics K V)
          :tags $ #{} :internal
          :tests $ [] $ %{} 'TestEntry (:name |looks-up-with-fallback-via-map-method)
            :code $ quote $ let
                m $ {} (:a 1) (:b 2)
                empty-m $ assert-type ({}) (Map Tag Number)
                hit $ .get-or m :a 99
                miss $ .get-or m :z 99
                from-empty $ .get-or empty-m :a 42
              assert-type hit Number
              assert-type miss Number
              assert= 1 hit
              assert= 99 miss
              assert= 42 from-empty
            :tags $ #{} :core :unit
        'map:invert $ %{} 'CodeEntry
          :doc "|Map 的内部方法实现；公开代码使用 .invert。交换 Map<K, V> 的键与值，返回新的 Map<V, K>，不修改原 Map。"
          :code $ quote $ defn map:invert (xs)
            &map:fold-kv xs
              assert-type ({}) (Map V K)
              fn (acc key value)
                fn-type $ Fn (Map V K) K V $ -> (Map V K)
                &map:assoc acc value key
          :examples $ [] $ quote
            assert=
              {} (1 :a) (2 :b)
              .invert $ {} (:a 1) (:b 2)
          :schema $ quote $ Fn (Map K V)
            -> $ Map V K
            :generics K V
          :tags $ #{} :internal
          :tests $ [] $ %{} 'TestEntry (:name |swaps-keys-and-values-via-map-method)
            :code $ quote $ let
                m $ {} (:a 1) (:b 2)
                empty-m $ assert-type ({}) (Map Tag Number)
                empty-inv $ assert-type ({}) (Map Number Tag)
                inv $ .invert m
              assert-type inv $ Map Number Tag
              assert=
                {} (1 :a) (2 :b)
                , inv
              assert= empty-inv $ .invert empty-m
              assert=
                {} (:a 1) (:b 2)
                , m
            :tags $ #{} :core :unit
        'map:omit $ %{} 'CodeEntry
          :doc "|Map 的内部方法实现；公开代码使用 .omit。从 Map<K, V> 中移除指定键列表 keys 中的所有条目并返回新 Map<K, V>，忽略不存在的键，不修改原 Map。"
          :code $ quote $ defn map:omit (m keys)
            loop
                acc m
                ks keys
              fn-type $ Fn (Map K V) (List K)
                -> $ Map K V
              if (&list:empty? ks) acc $ recur
                &map:dissoc acc $ &list:nth ks 0
                &list:rest ks
          :examples $ [] $ quote
            .omit
              {} (:a 1) (:b 2) (:c 3)
              [] :b
          :schema $ quote $ Fn (Map K V) (List K)
            -> $ Map K V
            :generics K V
          :tags $ #{} :internal
          :tests $ [] $ %{} 'TestEntry (:name |omits-listed-keys-via-map-method)
            :code $ quote $ let
                m $ {} (:a 1) (:b 2) (:c 3)
                empty-m $ assert-type ({}) (Map Tag Number)
                empty-ks $ assert-type ([]) (List Tag)
                res-a $ .omit m $ [] :b :missing
                res-b $ .omit m $ [] :a :c :a
              assert-type res-a $ Map Tag Number
              assert-type res-b $ Map Tag Number
              assert=
                {} (:a 1) (:c 3)
                , res-a
              assert=
                {} $ :b 2
                , res-b
              assert= m $ .omit m empty-ks
              assert= empty-m $ .omit m $ [] :a :b :c
              assert= empty-m $ .omit empty-m $ [] :a
              assert=
                {} (:a 1) (:b 2) (:c 3)
                , m
            :tags $ #{} :core :unit
        'map:pick $ %{} 'CodeEntry
          :doc "|Map 的内部方法实现；公开代码使用 .pick。从 Map<K, V> 中仅保留指定键列表 keys 中存在的条目并返回新 Map<K, V>，忽略不存在的键，不修改原 Map。"
          :code $ quote $ defn map:pick (m keys)
            loop
                acc $ assert-type ({}) (Map K V)
                ks keys
              fn-type $ Fn (Map K V) (List K)
                -> $ Map K V
              if (&list:empty? ks) acc $ let
                  k $ &list:nth ks 0
                  next-ks $ &list:rest ks
                match (&map:get m k)
                  (:some v)
                    recur (&map:assoc acc k v) next-ks
                  (:none) (recur acc next-ks)
          :examples $ [] $ quote
            .pick
              {} (:a 1) (:b 2) (:c 3)
              [] :a :c
          :schema $ quote $ Fn (Map K V) (List K)
            -> $ Map K V
            :generics K V
          :tags $ #{} :internal
          :tests $ [] $ %{} 'TestEntry (:name |picks-present-keys-via-map-method)
            :code $ quote $ let
                m $ {} (:a 1) (:b 2) (:c 3)
                empty-m $ assert-type ({}) (Map Tag Number)
                empty-ks $ assert-type ([]) (List Tag)
                res-a $ .pick m $ [] :a :c :missing
                res-b $ .pick m $ [] :b :b :missing
              assert-type res-a $ Map Tag Number
              assert-type res-b $ Map Tag Number
              assert=
                {} (:a 1) (:c 3)
                , res-a
              assert=
                {} $ :b 2
                , res-b
              assert= empty-m $ .pick m empty-ks
              assert= empty-m $ .pick empty-m $ [] :a
              assert=
                {} (:a 1) (:b 2) (:c 3)
                , m
            :tags $ #{} :core :unit
        'map? $ %{} 'CodeEntry (:doc "|Predicate that checks whether a value is a map")
          :code $ quote &runtime-implementation
          :examples $ []
            quote $ assert= true $ map?
              {} $ :a 1
            quote $ assert= false $ map? ([] 1 2)
          :schema $ quote $ Fn T (-> Bool) (:generics T) (:guard Map)
          :tags $ #{} :builtin :dynamic :internal
        'mapcat $ %{} 'CodeEntry
          :doc "|对 List 的每个元素调用回调，并按原顺序把回调返回的 List 展平一层。公开方法优先使用 `.flat-map`；前缀 `mapcat` 暂保留兼容，旧 List 方法 `.bind` 已在 0.29.0 删除。"
          :code $ quote $ defn mapcat (xs f)
            &list:concat & $ map xs f
          :schema $ quote $ Fn (List T)
            Fn T
              -> $ List U
              :features :pass
            -> $ List U
            :generics T U
          :tests $ []
            %{} 'TestEntry (:name |concatenates-mapped-lists)
              :code $ quote $ do
                assert= ([] 0 0 1 0 1 2)
                  mapcat ([] 1 2 3)
                    fn (x) (range x)
                assert= ([])
                  mapcat ([])
                    fn (x) (range x)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |flat-map-keeps-order-type-and-callback-count)
              :code $ quote $ let
                  calls $ ref 0
                  result $
                    [] 1 2 3
                    , .flat-map $ fn (x) (swap! calls inc)
                      [] (str x) (str x)
                assert-type result $ List String
                assert= ([] |1 |1 |2 |2 |3 |3) result
                assert= 3 @calls
                assert= ([])
                  ([]) .flat-map $ fn (x) ([] x)
              :tags $ #{} :core :unit
        'max $ %{} 'CodeEntry
          :code $ quote $ defn max (xs)
            &let
              items $ if (list? xs) xs $ if (set? xs) (&set:to-list xs) (raise "|max expected a list or set")
              foldl items None $ defn %max (acc x)
                fn-type $ Fn (Option Number) T
                  -> $ Option Number
                  :generics T
                if (number? x)
                  match acc
                    (:none) (Some x)
                    (:some current)
                      Some $ if (&> x current) x current
                  raise "|expected a Number item"
          :schema $ quote $ Fn T
            -> $ Option Number
            :generics T
          :tests $ [] $ %{} 'TestEntry (:name |returns-largest-option)
            :code $ quote $ assert= (Some 4)
              max $ [] 1 2 3 4
            :tags $ #{} :core :unit
        'merge $ %{} 'CodeEntry
          :doc "|Combines homogeneous Map<K,V> values left-to-right, with later maps overwriting earlier keys. User code may use `.merge`; runtime implementation remains internal."
          :code $ quote $ defn merge (x0 & xs) (reduce xs x0 &merge)
          :examples $ []
            quote $ assert=
              {} (:a 2) (:b 1)
              merge
                {} $ :a 1
                {} (:a 2) (:b 1)
            quote $ assert=
              {} (:a 1) (:b 2) (:c 3)
              merge
                {} $ :a 1
                {} $ :b 2
                {} $ :c 3
          :schema $ quote $ Fn (Map K V)
            & $ Map K V
            -> $ Map K V
            :generics K V
          :tests $ []
            %{} 'TestEntry
              :name |map-method-combination-preserves-overwrite-order
              :code $ quote $ do
                assert=
                  {} (:a 3) (:b 2)
                  ({} (:a 1))
                    , .merge
                      {} $ :b 2
                      {} $ :a 3
                assert= ({})
                  ({}) .merge $ {}
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |combines-closed-number-and-boxed-maps)
              :code $ quote $ let
                  closed $ {} (:a 41) (:b 7)
                  boxed $ {} (:c |hi) (:d true)
                  merged $ merge closed boxed
                assert= (Some 41) (&map:get closed :a)
                assert= (Some 7) (&map:get closed :b)
                assert= (Some 41) (get merged :a)
                assert= (Some 7) (get merged :b)
                assert= (Some true) (get merged :d)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |combines-maps-left-to-right)
              :code $ quote $ do
                assert=
                  {,} :a nil :b 12 :c nil :d 14
                  merge
                    assert-type ({,} :a 1 :b 2 :c 3) (Map Tag Dynamic)
                    {,} :a nil :b 12
                    {,} :c nil :d 14
                let
                    read-input $ fn ()
                      fn-type $ Fn $ -> (Map Tag Dynamic)
                      {} (:time 12) (:missing nil)
                    input $ read-input
                    defaults $ {} $ :done? false
                  assert= (Some 12)
                    get (merge defaults input) :time
                  assert= (Some 12)
                    get (merge input defaults) :time
                  assert= (Some 12)
                    get (.merge defaults input) :time
                  assert= (Some 12)
                    get (input .merge defaults) :time
                  assert= (Some nil)
                    get (merge defaults input) :missing
                  assert= (Some false)
                    get (merge input defaults) :done?
              :tags $ #{} :core :unit
        'merge-with $ %{} 'CodeEntry
          :doc "|合并两个同型 Map<K, V>；当键在两个 Map 中都存在时，使用 (f old-v new-v) 合并值，不修改原 Map。"
          :code $ quote $ defn merge-with (m1 m2 f)
            &map:fold-kv m2 m1 $ fn (acc key value)
              fn-type $ Fn (Map K V) K V $ -> (Map K V)
              match (&map:get acc key)
                (:some existing)
                  &map:assoc acc key $ f existing value
                (:none) (&map:assoc acc key value)
          :examples $ [] $ quote
            merge-with
              {} (:a 1) (:b 2)
              {} (:b 3) (:c 4)
              , &+
          :schema $ quote $ Fn (Map K V) (Map K V)
            Fn V V (-> V) (:features :pass)
            -> $ Map K V
            :generics K V
          :tests $ [] $ %{} 'TestEntry (:name |merges-maps-combining-colliding-values)
            :code $ quote $ let
                m1 $ {} (:a 1) (:b 2)
                m2 $ {} (:b 3) (:c 4)
                merged $ merge-with m1 m2 $ fn (old-v new-v) (&+ old-v new-v)
                via-method $ .merge-with m1 m2 $ fn (old-v new-v) (&- old-v new-v)
                empty-map $ assert-type ({}) (Map Tag Number)
                left-empty $ .merge-with empty-map m2 $ fn (old-v new-v) (&+ old-v new-v)
                right-empty $ .merge-with m1 empty-map $ fn (old-v new-v) (&+ old-v new-v)
              assert-type merged $ Map Tag Number
              assert-type via-method $ Map Tag Number
              assert=
                {} (:a 1) (:b 5) (:c 4)
                , merged
              assert=
                {} (:a 1) (:b -1) (:c 4)
                , via-method
              assert= m2 left-empty
              assert= m1 right-empty
              assert=
                {} (:a 1) (:b 2)
                , m1
              assert=
                {} (:b 3) (:c 4)
                , m2
            :tags $ #{} :core :unit
        'min $ %{} 'CodeEntry
          :code $ quote $ defn min (xs)
            &let
              items $ if (list? xs) xs $ if (set? xs) (&set:to-list xs) (raise "|min expected a list or set")
              foldl items None $ defn %min (acc x)
                fn-type $ Fn (Option Number) T
                  -> $ Option Number
                  :generics T
                if (number? x)
                  match acc
                    (:none) (Some x)
                    (:some current)
                      Some $ if (&< x current) x current
                  raise "|expected a Number item"
          :schema $ quote $ Fn T
            -> $ Option Number
            :generics T
          :tests $ [] $ %{} 'TestEntry (:name |returns-smallest-option)
            :code $ quote $ assert= (Some 1)
              min $ [] 1 2 3 4
            :tags $ #{} :core :unit
        'monotonic-time-ms $ %{} 'CodeEntry
          :doc "|返回单调时钟的毫秒读数；仅同一次运行中的读数差可用于计算经过时间。JS、native 与 WASI Preview 1 可用；WASI 0.3 command 尚不支持时钟。"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn (-> Number)
          :tags $ #{} :builtin :internal :io :time :wasi
          :tests $ [] $ %{} 'TestEntry (:name |keeps-monotonic-milliseconds)
            :code $ quote $ let
                before $ monotonic-time-ms
                middle $ monotonic-time-ms
                after $ monotonic-time-ms
              assert= true $ number? before
              assert= true $ &<= before middle
              assert= true $ &<= middle after
            :tags $ #{} :core :time :unit
        'negate $ %{} 'CodeEntry (:doc "|Negate a number, returns its opposite")
          :code $ quote $ defn negate (x) (&- 0 x)
          :examples $ []
            quote $ assert= -5 $ negate 5
            quote $ assert= 3 $ negate -3
            quote $ assert= 0 $ negate 0
          :schema $ quote $ Fn Number (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |flips-number-sign)
            :code $ quote $ assert= 4 (negate -4)
            :tags $ #{} :core :unit
        'nil? $ %{} 'CodeEntry (:doc "|Predicate that checks whether a value is nil")
          :code $ quote &runtime-implementation
          :examples $ []
            quote $ assert= true $ nil? nil
            quote $ assert= false $ nil? 0
          :schema $ quote $ Fn T (-> Bool) (:generics T)
          :tags $ #{} :builtin :dynamic :internal
        'non-nil? $ %{} 'CodeEntry
          :doc "|判断一个值是否不为 nil。false、0、空集合以及 Option :none 都会返回 true；Option variant 请使用 .some?/.none?。WASM 会依据静态类型证据 lowering，泛型直接调用会在调用点单态化；无法证明具体类型的开放导出或一等函数边界会明确报错。"
          :code $ quote $ defn non-nil? (x)
            not $ nil? x
          :examples $ []
            quote $ assert= true $ non-nil? 0
            quote $ assert= false $ non-nil? nil
          :schema $ quote $ Fn T (-> Bool) (:generics T)
          :tags $ #{} :dynamic
          :tests $ []
            %{} 'TestEntry
              :name |distinguishes-nil-from-values-and-option-variants
              :code $ quote $ do
                assert= false $ non-nil? nil
                assert= true $ non-nil? false
                assert= true $ non-nil? 0
                assert= true $ non-nil? $ []
                assert= true $ non-nil? None
                assert= true $ non-nil? $ Some nil
                assert= false $ None .some?
                assert= true $ None .none?
                assert= true $
                  Some nil
                  , .some?
              :tags $ #{} :core :naming-contract :unit
            %{} 'TestEntry (:name |typed-callers-preserve-non-nil-semantics)
              :code $ quote $ do
                let
                    typed-bool $ fn (x)
                      fn-type $ Fn Bool $ -> Bool
                      non-nil? x
                    typed-number $ fn (x)
                      fn-type $ Fn Number $ -> Bool
                      non-nil? x
                  assert= true $ typed-bool false
                  assert= true $ typed-number 0
                let
                    generic $ fn (x)
                      fn-type $ Fn T (-> Bool) (:generics T)
                      non-nil? x
                    forward $ fn (x)
                      fn-type $ Fn T (-> Bool) (:generics T)
                      generic x
                  assert= true $ forward false
                  assert= true $ forward 0
                  assert= false $ forward nil
                  assert= true $ forward None
              :tags $ #{} :core :naming-contract :unit :wasm
        'not $ %{} 'CodeEntry
          :doc "|Logical negation of a Bool value.\nSyntax: (not value)\nParams: value (Bool)\nReturns: Bool\nRaises a type error for non-Bool inputs; use `nil?` to test nil."
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn Bool (-> Bool)
          :tags $ #{} :builtin :internal
          :tests $ []
            %{} 'TestEntry (:name |strict-bool-negation)
              :code $ quote $ do
                assert= false $ not true
                assert= true $ not false
                assert-type (not true) Bool
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |rejects-non-bool-at-runtime)
              :code $ quote $ let
                  as-bool $ fn (v)
                    fn-type $ Fn Dynamic (-> Bool) (:features :js-ffi)
                    unsafe-coerce v Bool
                assert= true $ try
                  &let ()
                    not $ as-bool nil
                    , false
                  fn (_e) true
                assert= true $ try
                  &let ()
                    not $ as-bool 0
                    , false
                  fn (_e) true
                assert= true $ try
                  &let ()
                    not $ as-bool &unit
                    , false
                  fn (_e) true
              :tags $ #{} :core :unit
        'not= $ %{} 'CodeEntry
          :doc "|Returns true when two values of the same static type are not equal. Mixed-type callers must normalize values or narrow them before comparing."
          :code $ quote $ defn not= (x y)
            not $ &= x y
          :examples $ []
            quote $ assert= true $ not= 1 2
            quote $ assert= false $ not= :a :a
            quote $ assert= true $ not= |a |b
          :schema $ quote $ Fn T T (-> Bool) (:generics T)
            :where $ T Eq
          :tests $ [] $ %{} 'TestEntry (:name |homogeneous-inequality)
            :code $ quote $ do
              assert= true $ not= |a |b
              assert= false $ not= :same :same
            :tags $ #{} :core :unit
        'noted $ %{} 'CodeEntry
          :code $ quote $ defmacro noted (_doc v) v
          :schema $ quote $ Macro Syntax (Expr T)
            -> $ Expr T
            :generics T
          :tags $ #{} :macro
        'nth $ %{} 'CodeEntry
          :doc "|Return an indexed item from a list, string, or enum as Option<T>. Struct fields are accessed by their declared names."
          :code $ quote $ defn nth (x i) (.nth x i)
          :examples $ []
            quote $ assert= (Some 2)
              nth ([] 1 2 3) 1
            quote $ assert= (Some |b) (nth |abc 1)
            quote $ assert= None $ nth ([] 1 2 3) 9
          :schema $ quote $ Fn T Number
            -> $ Option T::Item
            :generics T
            :where $ T Sequence
          :tests $ []
            %{} 'TestEntry (:name |reads-open-list-payload)
              :code $ quote $ let
                  xs $ assert-type
                    [] 1 $ {} $ :a 2
                    List Dynamic
                assert=
                  Some $ {} $ :a 2
                  nth xs 1
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |retains-proven-sequence-payload)
              :code $ quote $ do
                assert-type
                  nth ([] 1 2) 1
                  Option Number
                assert-type (nth |abc 1) (Option String)
                assert= (Some 2)
                  nth ([] 1 2) 1
                assert= (Some |b) (nth |abc 1)
              :tags $ #{} :core :types :unit
        'number->float32 $ %{} 'CodeEntry
          :doc "|把 Number 显式检查并转换为 Float32 refinement；成功返回原数值，失败返回带上下文的 String。refinement 只携带边界证明，运行时仍是 Number。"
          :code $ quote $ defn number->float32 (value)
            if (&number:fits? value :float32)
              Result :ok $ assert-type value Float32
              Result :err $ str "|number->float32 cannot represent " value
          :schema $ quote $ Fn Number
            -> $ calcit.core/Result Float32 String
          :tags $ #{} :conversion :numeric
          :tests $ []
            %{} 'TestEntry (:name |checks-boundaries-and-type)
              :code $ quote $ do
                assert= (Result :ok 0.5) (number->float32 0.5)
                assert-type (number->float32 0.5) (Result Float32 String)
                assert= true $ result:err? $ number->float32 0.1
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |float32-arithmetic-comparisons-and-loop)
              :code $ quote $ do
                let
                    a $ assert-type 1.5 Float32
                    b $ assert-type 0.5 Float32
                    sum $ assert-type (+ a b) Float32
                    diff $ assert-type (- a b) Float32
                    prod $ assert-type (* a b) Float32
                    quot $ assert-type (/ a b) Float32
                    acc-fn $ fn (n acc)
                      if (<= n 0) acc $ recur
                        assert-type (- n 1) Int32
                        assert-type (+ acc 0.5) Float32
                  assert= 2.0 sum
                  assert= 1.0 diff
                  assert= 0.75 prod
                  assert= 3.0 quot
                  assert= true $ < b a
                  assert= true $ > a b
                  assert= true $ <= b a
                  assert= true $ >= a b
                  assert= true $ = sum $ assert-type 2.0 Float32
                  assert= 5.0 $ acc-fn (assert-type 10 Int32) (assert-type 0.0 Float32)
              :tags $ #{} :core :unit
        'number->float64 $ %{} 'CodeEntry
          :doc "|把 Number 显式检查并转换为 Float64 refinement；成功返回原数值，失败返回带上下文的 String。refinement 只携带边界证明，运行时仍是 Number。"
          :code $ quote $ defn number->float64 (value)
            if (&number:fits? value :float64)
              Result :ok $ assert-type value Float64
              Result :err $ str "|number->float64 cannot represent " value
          :schema $ quote $ Fn Number
            -> $ calcit.core/Result Float64 String
          :tags $ #{} :conversion :numeric
          :tests $ [] $ %{} 'TestEntry (:name |checks-boundaries-and-type)
            :code $ quote $ do
              assert= (Result :ok 0.1) (number->float64 0.1)
              assert-type (number->float64 0.1) (Result Float64 String)
            :tags $ #{} :core :unit
        'number->int16 $ %{} 'CodeEntry
          :doc "|把 Number 显式检查并转换为 Int16 refinement；成功返回原数值，失败返回带上下文的 String。refinement 只携带边界证明，运行时仍是 Number。"
          :code $ quote $ defn number->int16 (value)
            if (&number:fits? value :int16)
              Result :ok $ assert-type value Int16
              Result :err $ str "|number->int16 cannot represent " value
          :schema $ quote $ Fn Number
            -> $ calcit.core/Result Int16 String
          :tags $ #{} :conversion :numeric
          :tests $ [] $ %{} 'TestEntry (:name |checks-boundaries-and-type)
            :code $ quote $ do
              assert= (Result :ok 32767) (number->int16 32767)
              assert-type (number->int16 32767) (Result Int16 String)
              assert= true $ result:err? $ number->int16 32768
            :tags $ #{} :core :unit
        'number->int32 $ %{} 'CodeEntry
          :doc "|把 Number 显式检查并转换为 Int32 refinement；成功返回原数值，失败返回带上下文的 String。refinement 只携带边界证明，运行时仍是 Number。"
          :code $ quote $ defn number->int32 (value)
            if (&number:fits? value :int32)
              Result :ok $ assert-type value Int32
              Result :err $ str "|number->int32 cannot represent " value
          :schema $ quote $ Fn Number
            -> $ calcit.core/Result Int32 String
          :tags $ #{} :conversion :numeric
          :tests $ []
            %{} 'TestEntry (:name |checks-boundaries-and-type)
              :code $ quote $ do
                assert= (Result :ok 2147483647) (number->int32 2147483647)
                assert-type (number->int32 2147483647) (Result Int32 String)
                assert= true $ result:err? $ number->int32 2147483648
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |int32-arithmetic-bitwise-comparisons-and-loop)
              :code $ quote $ do
                let
                    a $ assert-type 40 Int32
                    b $ assert-type 12 Int32
                    neg $ assert-type -7 Int32
                    max-i32 $ assert-type 2147483647 Int32
                    sum-loop $ fn (i acc)
                      if (<= i 0) acc $ recur
                        assert-type (- i 1) Int32
                        assert-type (+ acc i) Int32
                  assert= 52 $ assert-type (+ a b) Int32
                  assert= 28 $ assert-type (- a b) Int32
                  assert= 480 $ assert-type (* a b) Int32
                  assert= 4 $ &number:rem a b
                  assert= 7 $ assert-type (abs neg) Int32
                  assert= 8 $ bit-and a b
                  assert= 44 $ bit-or a b
                  assert= 36 $ bit-xor a b
                  assert= 160 $ bit-shl a $ assert-type 2 Int32
                  assert= 10 $ bit-shr a $ assert-type 2 Int32
                  assert= -41 $ bit-not a
                  assert= true $ < neg b
                  assert= true $ > a b
                  assert= true $ <= b a
                  assert= true $ >= a b
                  assert= true $ = a $ assert-type 40 Int32
                  assert= 2147483648 $ + max-i32 $ assert-type 1 Int32
                  assert= 55 $ sum-loop (assert-type 10 Int32) (assert-type 0 Int32)
              :tags $ #{} :core :unit
        'number->int64 $ %{} 'CodeEntry
          :doc "|把 Number 显式检查并转换为 Int64 refinement；成功返回原数值，失败返回带上下文的 String。refinement 只携带边界证明，运行时仍是 Number。"
          :code $ quote $ defn number->int64 (value)
            if (&number:fits? value :int64)
              Result :ok $ assert-type value Int64
              Result :err $ str "|number->int64 cannot represent " value
          :schema $ quote $ Fn Number
            -> $ calcit.core/Result Int64 String
          :tags $ #{} :conversion :numeric
          :tests $ []
            %{} 'TestEntry (:name |checks-boundaries-and-type)
              :code $ quote $ do
                assert= (Result :ok 9007199254740991) (number->int64 9007199254740991)
                assert-type (number->int64 9007199254740991) (Result Int64 String)
                assert= true $ result:err? $ number->int64 9007199254740992
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |int64-arithmetic-comparisons-and-loop)
              :code $ quote $ do
                let
                    a $ assert-type 1000000000000 Int64
                    b $ assert-type 42 Int64
                    neg $ assert-type -1000000000000 Int64
                    sum-loop $ fn (i acc)
                      if (<= i 0) acc $ recur
                        assert-type (- i 1) Int64
                        assert-type (+ acc i) Int64
                  assert= 1000000000042 $ assert-type (+ a b) Int64
                  assert= 999999999958 $ assert-type (- a b) Int64
                  assert= 42000000000000 $ assert-type (* a b) Int64
                  assert= 22 $ &number:rem a b
                  assert= 1000000000000 $ assert-type (abs neg) Int64
                  assert= true $ < neg a
                  assert= true $ > a b
                  assert= true $ <= b a
                  assert= true $ >= a b
                  assert= true $ = a $ assert-type 1000000000000 Int64
                  assert= 5050 $ sum-loop (assert-type 100 Int64) (assert-type 0 Int64)
              :tags $ #{} :core :unit
        'number->int8 $ %{} 'CodeEntry
          :doc "|把 Number 显式检查并转换为 Int8 refinement；成功返回原数值，失败返回带上下文的 String。refinement 只携带边界证明，运行时仍是 Number。"
          :code $ quote $ defn number->int8 (value)
            if (&number:fits? value :int8)
              Result :ok $ assert-type value Int8
              Result :err $ str "|number->int8 cannot represent " value
          :schema $ quote $ Fn Number
            -> $ calcit.core/Result Int8 String
          :tags $ #{} :conversion :numeric
          :tests $ [] $ %{} 'TestEntry (:name |checks-boundaries-and-type)
            :code $ quote $ do
              assert= (Result :ok 127) (number->int8 127)
              assert-type (number->int8 127) (Result Int8 String)
              assert= true $ result:err? $ number->int8 128
              assert= true $ result:err? $ number->int8 (/ 1 0)
              assert= true $ result:err? $ number->int8 1.5
              assert= ([] 127)
                parse-cirru-edn-as "|[] 127" $ List Int8
              assert= true $ result:err? $ try-parse-cirru-edn-as "|[] 128" (List Int8)
            :tags $ #{} :core :unit
        'number->uint16 $ %{} 'CodeEntry
          :doc "|把 Number 显式检查并转换为 UInt16 refinement；成功返回原数值，失败返回带上下文的 String。refinement 只携带边界证明，运行时仍是 Number。"
          :code $ quote $ defn number->uint16 (value)
            if (&number:fits? value :uint16)
              Result :ok $ assert-type value UInt16
              Result :err $ str "|number->uint16 cannot represent " value
          :schema $ quote $ Fn Number
            -> $ calcit.core/Result UInt16 String
          :tags $ #{} :conversion :numeric
          :tests $ [] $ %{} 'TestEntry (:name |checks-boundaries-and-type)
            :code $ quote $ do
              assert= (Result :ok 65535) (number->uint16 65535)
              assert-type (number->uint16 65535) (Result UInt16 String)
              assert= true $ result:err? $ number->uint16 -1
            :tags $ #{} :core :unit
        'number->uint32 $ %{} 'CodeEntry
          :doc "|把 Number 显式检查并转换为 UInt32 refinement；成功返回原数值，失败返回带上下文的 String。refinement 只携带边界证明，运行时仍是 Number。"
          :code $ quote $ defn number->uint32 (value)
            if (&number:fits? value :uint32)
              Result :ok $ assert-type value UInt32
              Result :err $ str "|number->uint32 cannot represent " value
          :schema $ quote $ Fn Number
            -> $ calcit.core/Result UInt32 String
          :tags $ #{} :conversion :numeric
          :tests $ []
            %{} 'TestEntry (:name |checks-boundaries-and-type)
              :code $ quote $ do
                assert= (Result :ok 4294967295) (number->uint32 4294967295)
                assert-type (number->uint32 4294967295) (Result UInt32 String)
                assert= true $ result:err? $ number->uint32 -1
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |uint32-unsigned-arithmetic-comparisons-and-loop)
              :code $ quote $ do
                let
                    hi $ assert-type 3000000000 UInt32
                    lo $ assert-type 1000000000 UInt32
                    sum-loop $ fn (i acc)
                      if (= i 0) acc $ recur
                        assert-type (- i 1) UInt32
                        assert-type (+ acc i) UInt32
                  assert= 4000000000 $ assert-type (+ hi lo) UInt32
                  assert= 2000000000 $ assert-type (- hi lo) UInt32
                  assert= 3000000000 $ assert-type
                    * lo $ assert-type 3 UInt32
                    , UInt32
                  assert= 0 $ &number:rem hi lo
                  assert= 1 $ &number:rem (assert-type 3000000001 UInt32) lo
                  assert= true $ < lo hi
                  assert= true $ > hi lo
                  assert= true $ <= lo hi
                  assert= true $ >= hi lo
                  assert= true $ = hi $ assert-type 3000000000 UInt32
                  assert= 55 $ sum-loop (assert-type 10 UInt32) (assert-type 0 UInt32)
              :tags $ #{} :core :unit
        'number->uint64 $ %{} 'CodeEntry
          :doc "|把 Number 显式检查并转换为 UInt64 refinement；成功返回原数值，失败返回带上下文的 String。refinement 只携带边界证明，运行时仍是 Number。"
          :code $ quote $ defn number->uint64 (value)
            if (&number:fits? value :uint64)
              Result :ok $ assert-type value UInt64
              Result :err $ str "|number->uint64 cannot represent " value
          :schema $ quote $ Fn Number
            -> $ calcit.core/Result UInt64 String
          :tags $ #{} :conversion :numeric
          :tests $ []
            %{} 'TestEntry (:name |checks-boundaries-and-type)
              :code $ quote $ do
                assert= (Result :ok 9007199254740991) (number->uint64 9007199254740991)
                assert-type (number->uint64 9007199254740991) (Result UInt64 String)
                assert= true $ result:err? $ number->uint64 -1
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |uint64-unsigned-arithmetic-comparisons-and-loop)
              :code $ quote $ do
                let
                    a $ assert-type 5000000000000 UInt64
                    b $ assert-type 1000000000000 UInt64
                    sum-loop $ fn (i acc)
                      if (= i 0) acc $ recur
                        assert-type (- i 1) UInt64
                        assert-type (+ acc i) UInt64
                  assert= 6000000000000 $ assert-type (+ a b) UInt64
                  assert= 4000000000000 $ assert-type (- a b) UInt64
                  assert= 7 $ &number:rem (assert-type 5000000000007 UInt64) b
                  assert= true $ < b a
                  assert= true $ > a b
                  assert= true $ <= b a
                  assert= true $ >= a b
                  assert= true $ = a $ assert-type 5000000000000 UInt64
                  assert= 55 $ sum-loop (assert-type 10 UInt64) (assert-type 0 UInt64)
              :tags $ #{} :core :unit
        'number->uint8 $ %{} 'CodeEntry
          :doc "|把 Number 显式检查并转换为 UInt8 refinement；成功返回原数值，失败返回带上下文的 String。refinement 只携带边界证明，运行时仍是 Number。"
          :code $ quote $ defn number->uint8 (value)
            if (&number:fits? value :uint8)
              Result :ok $ assert-type value UInt8
              Result :err $ str "|number->uint8 cannot represent " value
          :schema $ quote $ Fn Number
            -> $ calcit.core/Result UInt8 String
          :tags $ #{} :conversion :numeric
          :tests $ [] $ %{} 'TestEntry (:name |checks-boundaries-and-type)
            :code $ quote $ do
              assert= (Result :ok 255) (number->uint8 255)
              assert-type (number->uint8 255) (Result UInt8 String)
              assert= true $ result:err? $ number->uint8 -1
            :tags $ #{} :core :unit
        'number? $ %{} 'CodeEntry
          :doc "|Predicate that checks whether a value is a numeric scalar"
          :code $ quote &runtime-implementation
          :examples $ []
            quote $ assert= true $ number? 123
            quote $ assert= true $ number? 3.14
            quote $ assert= false $ number? |text
          :schema $ quote $ Fn T (-> Bool) (:generics T) (:guard Number)
          :tags $ #{} :builtin :dynamic :internal
          :tests $ []
            %{} 'TestEntry (:name |proven-bools-are-not-numbers)
              :code $ quote $ let
                  inspect $ fn (value)
                    fn-type $ Fn Bool $ -> Bool
                    and
                      not $ number? value
                      bool? value
                      = :bool $ &type-of value
                assert= true $ inspect false
                assert= true $ inspect true
                assert= ([])
                  filter ([] false true) number?
              :tags $ #{} :scalar-kind-evidence :unit
            %{} 'TestEntry (:name |proven-zero-scalars-keep-distinct-kinds)
              :code $ quote $ let
                  inspect $ fn (none unit)
                    fn-type $ Fn Nil Unit $ -> Bool
                    and
                      not $ number? none
                      not $ number? unit
                      not $ bool? none
                      not $ bool? unit
                      = :nil $ &type-of none
                      = :unit $ &type-of unit
                assert= true $ inspect nil &unit
              :tags $ #{} :scalar-kind-evidence :unit
            %{} 'TestEntry (:name |proven-numbers-keep-kind-and-refinements)
              :code $ quote $ let
                  inspect $ fn (value)
                    fn-type $ Fn Number $ -> Bool
                    and (number? value)
                      not $ bool? value
                      = :number $ &type-of value
                  inspect-int8 $ fn (value)
                    fn-type $ Fn Int8 $ -> Bool
                    and (number? value)
                      not $ bool? value
                      = :number $ &type-of value
                assert= true $ inspect 0
                assert= true $ inspect 1
                assert= true $ inspect -0
                assert= true $ inspect $ sqrt -1
                assert= true $ inspect-int8 $ assert-type 127 Int8
              :tags $ #{} :scalar-kind-evidence :unit
            %{} 'TestEntry (:name |scalar-kind-predicates-evaluate-once)
              :code $ quote $ let
                  produce-bool $ fn (value)
                    fn-type $ Fn Bool $ -> Bool
                    println |scalar-kind-bool
                    , value
                  produce-nil $ fn ()
                    fn-type $ Fn $ -> Nil
                    println |scalar-kind-nil
                    , nil
                  produce-unit $ fn ()
                    fn-type $ Fn $ -> Unit
                    println |scalar-kind-unit
                    , &unit
                  produce-number $ fn (value)
                    fn-type $ Fn Number $ -> Number
                    println |scalar-kind-number
                    , value
                assert= false $ number? $ produce-bool false
                assert= :bool $ &type-of $ produce-bool true
                assert= :nil $ &type-of $ produce-nil
                assert= false $ number? $ produce-unit
                assert= :number $ &type-of $ produce-number 0
              :tags $ #{} :scalar-kind-evidence :unit
            %{} 'TestEntry (:name |proven-tags-are-not-numbers)
              :code $ quote $ let
                  inspect $ fn (value)
                    fn-type $ Fn Tag $ -> Bool
                    and (tag? value)
                      not $ number? value
                      = :tag $ &type-of value
                  value :ready
                  alias value
                assert= true $ tag? :ready
                assert= false $ number? :ready
                assert= :tag $ &type-of :ready
                assert= true $ inspect alias
                assert= true $ inspect :number
                assert= false $ tag? 0
                assert= false $ tag? 1
                assert= :number $ &type-of 0
              :tags $ #{} :scalar-kind-evidence :tag-kind-evidence :unit
            %{} 'TestEntry (:name |tag-kind-predicates-evaluate-once)
              :code $ quote $ let
                  produce $ fn (value)
                    fn-type $ Fn Tag $ -> Tag
                    println |proven-tag-value
                    , value
                assert= false $ number? $ produce :ready
                assert= true $ tag? $ produce :ready
                assert= :tag $ &type-of $ produce :ready
              :tags $ #{} :scalar-kind-evidence :tag-kind-evidence :unit
        'option:and-then $ %{} 'CodeEntry
          :doc "|Chains an Option-producing function over :some and preserves :none."
          :code $ quote $ defn option:and-then (opt f)
            match opt
              (:some value) (f value)
              (:none) None
          :examples $ [] $ quote
            assert= (Some 4)
              (Some 2) .and-then $ fn (x)
                Some $ * x 2
          :schema $ quote $ Fn (Option T)
            Fn T
              -> $ Option U
              :features :pass
            -> $ Option U
            :generics T U
          :tags $ #{} :internal
          :tests $ [] $ %{} 'TestEntry (:name |typed-method-selects-only-matching-branch)
            :code $ quote $ let
                present $ Some 3
                absent $ assert-type None $ Option Number
                chained $ present .and-then $ fn (value)
                  Some $ str value
              assert-type chained $ Option String
              assert= (Some |3) chained
              assert= None $ absent .and-then $ fn (value) (raise |unselected-option-and-then)
                Some $ str value
            :tags $ #{} :core :unit
        'option:filter $ %{} 'CodeEntry
          :doc "|当 Option 为 :some 且满足谓词 pred 时保留原值，否则返回 :none；:none 时不调用 pred 并直接返回 :none。推荐在接收者上调用 .filter。"
          :code $ quote $ defn option:filter (opt pred)
            match opt
              (:some value)
                if (pred value) (Some value) None
              (:none) None
          :examples $ []
            quote $ assert= (Some 4)
              (Some 4) .filter $ fn (x) (> x 2)
            quote $ assert= None $
              Some 1
              , .filter
                fn (x) (> x 2)
          :schema $ quote $ Fn (Option T)
            Fn T (-> Bool) (:features :pass)
            -> $ Option T
            :generics T
          :tags $ #{} :internal
          :tests $ []
            %{} 'TestEntry (:name |keeps-matching-some-and-drops-non-matching)
              :code $ quote $ let
                  present $ Some 4
                  small $ Some 1
                  absent $ assert-type None $ Option Number
                  kept $ present .filter $ fn (x) (> x 2)
                  dropped $ small .filter $ fn (x) (> x 2)
                assert-type kept $ Option Number
                assert= (Some 4) kept
                assert= None dropped
                assert= None $ absent .filter $ fn (x) (raise |unselected-option-filter) (> x 0)
                assert= (Some |hi)
                  option:filter (Some |hi)
                    fn (s) (= s |hi)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |preserves-string-payload-type)
              :code $ quote $ let
                  s $ Some |hello
                  kept $ s .filter $ fn (v)
                    > (.len v) 3
                  dropped $ s .filter $ fn (v)
                    > (.len v) 10
                assert-type kept $ Option String
                assert= (Some |hello) kept
                assert= None dropped
              :tags $ #{} :core :unit
        'option:flatten $ %{} 'CodeEntry
          :doc "|展平一层嵌套的 Option<Option<T>> 为 Option<T>：Some (Some v) 返回 Some v，Some None 与 None 均返回 None。"
          :code $ quote $ defn option:flatten (opt)
            match opt
              (:some inner) inner
              (:none) None
          :examples $ [] $ quote
            assert= (Some 42)
              option:flatten $ Some $ Some 42
          :schema $ quote $ Fn
            Option $ Option T
            -> $ Option T
            :generics T
          :tests $ []
            %{} 'TestEntry (:name |flattens-one-layer-of-option)
              :code $ quote $ let
                  nested-some $ Some $ Some |ok
                  nested-none $ Some $ assert-type None (Option String)
                  outer-none $ assert-type None $ Option (Option String)
                  r1 $ option:flatten nested-some
                  r2 $ option:flatten nested-none
                  r3 $ option:flatten outer-none
                assert-type r1 $ Option String
                assert-type r2 $ Option String
                assert-type r3 $ Option String
                assert= (Some |ok) r1
                assert= None r2
                assert= None r3
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |flattens-via-method-syntax)
              :code $ quote $ let
                  nested-some $ Some $ Some 99
                  nested-none $ Some $ assert-type None (Option Number)
                  outer-none $ assert-type None $ Option (Option Number)
                  m1 $ .flatten nested-some
                  m2 $ .flatten nested-none
                  m3 $ .flatten outer-none
                assert-type m1 $ Option Number
                assert-type m2 $ Option Number
                assert-type m3 $ Option Number
                assert= (Some 99) m1
                assert= None m2
                assert= None m3
              :tags $ #{} :core :unit
        'option:fold $ %{} 'CodeEntry
          :doc "|Eliminate an Option by evaluating on-none for none or on-some with the payload."
          :code $ quote $ defn option:fold (opt on-none on-some)
            match opt
              (:some value) (on-some value)
              (:none) (on-none)
          :examples $ []
            quote $ assert= 4 $
              Some 3
              , .fold
                fn () 0
                fn (value) (+ value 1)
            quote $ assert= 0 $ None .fold
              fn () 0
              fn (value) (+ value 1)
          :schema $ quote $ Fn (Option T)
            Fn (-> U) (:features :pass)
            Fn T (-> U) (:features :pass)
            -> U
            :generics T U
          :tags $ #{} :internal
          :tests $ []
            %{} 'TestEntry (:name |folds-open-option-payload)
              :code $ quote $ let
                  present $ assert-type (Some 1) (Option Dynamic)
                  absent $ assert-type None $ Option Dynamic
                do
                  assert= 1 $ option:fold present
                    fn () 0
                    fn (value) value
                  assert= 0 $ option:fold absent
                    fn () 0
                    fn (value) value
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |typed-method-selects-only-matching-branch)
              :code $ quote $ let
                  present $ Some 3
                  absent $ assert-type None $ Option Number
                assert= |3 $ present .fold
                  fn () (raise |unselected-option-fold-none) |missing
                  fn (value) (str value)
                assert= |missing $ absent .fold
                  fn () |missing
                  fn (value) (raise |unselected-option-fold-some) (str value)
              :tags $ #{} :core :unit
        'option:map $ %{} 'CodeEntry (:doc "|Mappable map implementation for Option")
          :code $ quote $ defn option:map (opt f)
            match opt
              (:some value)
                Some $ f value
              (:none) None
          :schema $ quote $ Fn (Option T)
            Fn T (-> U) (:features :pass)
            -> $ Option U
            :generics T U
          :tags $ #{} :internal
          :tests $ []
            %{} 'TestEntry (:name |preserves-open-payload-callback)
              :code $ quote $ let
                  consume $ fn (value)
                    fn-type $ Fn (Option Dynamic)
                      -> $ Option Dynamic
                    value .map $ fn (item)
                      fn-type $ Fn Dynamic $ -> Dynamic
                      , item
                assert= (Some :ready)
                  consume $ Some :ready
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |typed-method-selects-only-matching-branch)
              :code $ quote $ let
                  mapped $
                    Some 3
                    , .map $ fn (value) (str value)
                  absent $ None .map $ fn (value)
                    fn-type $ Fn Number $ -> String
                    raise |unselected-map-callback
                assert-type mapped $ Option String
                assert-type absent $ Option String
                assert= (Some |3) mapped
                assert= None absent
              :tags $ #{} :core :unit
        'option:none? $ %{} 'CodeEntry
          :doc "|判断 Option 是否为 :none；公开代码优先使用 .none?，本辅助函数属于内部兼容入口。"
          :code $ quote $ defn option:none? (opt)
            match opt
              (:some _) false
              (:none) true
          :examples $ [] $ quote
            assert= true $ None .none?
          :schema $ quote $ Fn (Option T) (-> Bool) (:generics T)
          :tags $ #{} :internal
        'option:ok-or $ %{} 'CodeEntry
          :doc "|Converts Option :some to Result :ok, or :none to Result :err using the provided error value. Prefer receiver .ok-or."
          :code $ quote $ defn option:ok-or (opt err)
            match opt
              (:some value) (Result :ok value)
              (:none) (Result :err err)
          :examples $ [] $ quote
            assert= (Result :err |missing) (None .ok-or |missing)
          :schema $ quote $ Fn (Option T) E
            -> $ Result T E
            :generics T E
          :tags $ #{} :internal
          :tests $ [] $ %{} 'TestEntry (:name |typed-method-bridges-option-to-result)
            :code $ quote $ let
                present $ Some 3
                absent $ assert-type None $ Option Number
                parse-port $ fn (m)
                  fn-type $ Fn (Map Tag Number)
                    -> $ Result Number String
                  let?
                      p $
                        m .get :port
                        , .ok-or |missing-port
                      _ $ if (> p 0) (Result :ok true) (Result :err |non-positive)
                    Result :ok p
              assert= (Result :ok 3) (present .ok-or |missing)
              assert= (Result :err |missing) (absent .ok-or |missing)
              assert= (Result :ok 8080)
                parse-port $ {} $ :port 8080
              assert= (Result :err |missing-port)
                parse-port $ {} $ :host 1
            :tags $ #{} :core :unit
        'option:ok-or-else $ %{} 'CodeEntry
          :doc "|Converts Option :some to Result :ok, or lazily computes Result :err via callback when :none. Prefer receiver .ok-or-else."
          :code $ quote $ defn option:ok-or-else (opt make-err)
            match opt
              (:some value) (Result :ok value)
              (:none)
                Result :err $ make-err
          :examples $ [] $ quote
            assert= (Result :err |missing)
              None .ok-or-else $ fn () |missing
          :schema $ quote $ Fn (Option T)
            Fn (-> E) (:features :pass)
            -> $ Result T E
            :generics T E
          :tags $ #{} :internal
          :tests $ [] $ %{} 'TestEntry (:name |typed-method-evaluates-error-thunk-only-on-none)
            :code $ quote $ let
                present $ Some 3
                absent $ assert-type None $ Option Number
              assert= (Result :ok 3)
                present .ok-or-else $ fn () (raise |unselected-option-ok-or-else) |missing
              assert= (Result :err |missing)
                absent .ok-or-else $ fn () |missing
            :tags $ #{} :core :unit
        'option:or $ %{} 'CodeEntry
          :doc "|当 Option 为 :some 时返回自身，否则返回备选值 fallback（即时求值）。推荐在接收者上调用 .or；需要惰性求值时使用 .or-else。"
          :code $ quote $ defn option:or (opt fallback)
            match opt
              (:some _) opt
              (:none) fallback
          :examples $ []
            quote $ assert= (Some 1)
              .or (Some 1) (Some 2)
            quote $ assert= (Some 2)
              .or
                assert-type None $ Option Number
                Some 2
          :schema $ quote $ Fn (Option T) (Option T)
            -> $ Option T
            :generics T
          :tags $ #{} :internal
          :tests $ [] $ %{} 'TestEntry (:name |returns-self-or-fallback)
            :code $ quote $ let
                a $ Some 1
                b $ Some 2
                n $ assert-type None $ Option Number
                r1 $ .or a b
                r2 $ .or n b
                r3 $ .or n n
                r4 $ option:or a n
              assert-type r1 $ Option Number
              assert-type r2 $ Option Number
              assert-type r3 $ Option Number
              assert= (Some 1) r1
              assert= (Some 2) r2
              assert= None r3
              assert= (Some 1) r4
            :tags $ #{} :core :unit
        'option:or-else $ %{} 'CodeEntry
          :doc "|Return the current Option when it is :some, otherwise evaluate a fallback Option-producing function."
          :code $ quote $ defn option:or-else (opt fallback)
            match opt
              (:some _) opt
              (:none) (fallback)
          :examples $ [] $ quote
            assert= (Some 2)
              None .or-else $ fn () $ Some 2
          :schema $ quote $ Fn (Option T)
            Fn
              -> $ Option T
              :features :pass
            -> $ Option T
            :generics T
          :tags $ #{} :internal
          :tests $ [] $ %{} 'TestEntry (:name |typed-method-selects-only-matching-branch)
            :code $ quote $ let
                present $ Some 3
                absent $ assert-type None $ Option Number
              assert= present $ present .or-else $ fn () (raise |unselected-option-or-else) (Some 9)
              assert= (Some 9)
                absent .or-else $ fn () $ Some 9
            :tags $ #{} :core :unit
        'option:some? $ %{} 'CodeEntry
          :doc "|判断 Option 是否为 :some；公开代码优先使用 .some?，本辅助函数属于内部兼容入口。"
          :code $ quote $ defn option:some? (opt)
            match opt
              (:some _) true
              (:none) false
          :examples $ [] $ quote
            assert= true $
              Some 1
              , .some?
          :schema $ quote $ Fn (Option T) (-> Bool) (:generics T)
          :tags $ #{} :internal
        'option:unwrap $ %{} 'CodeEntry
          :doc "|Option 的内部方法实现。接收者类型已知时优先使用 value .unwrap，让编译器验证 Option<T>；仅在有意保留开放边界时显式调用此内部函数。:none 仍会抛错。"
          :code $ quote $ defn option:unwrap (opt)
            match opt
              (:some value) value
              (:none) (raise |option:unwrap-received-none)
          :examples $ [] $ quote
            assert= 3 $
              Some 3
              , .unwrap
          :schema $ quote $ Fn (Option T) (-> T) (:generics T)
          :tags $ #{} :internal
        'option:unwrap-or $ %{} 'CodeEntry
          :doc "|Returns the :some payload, or the fallback for :none."
          :code $ quote $ defn option:unwrap-or (opt fallback)
            match opt
              (:some value) value
              (:none) fallback
          :examples $ [] $ quote
            assert= 0 $ None .unwrap-or 0
          :schema $ quote $ Fn (Option T) T (-> T) (:generics T)
          :tags $ #{} :internal
          :tests $ []
            %{} 'TestEntry (:name |consumes-open-option-payload)
              :code $ quote $ let
                  present $ assert-type (Some 1) (Option Dynamic)
                  absent $ assert-type None $ Option Dynamic
                do
                  assert= 1 $ option:unwrap-or present 0
                  assert= 0 $ option:unwrap-or absent 0
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |erased-consumer-rewrites-keep-results)
              :code $ quote $ let
                  check $ fn (subject)
                    fn-type $ Fn (Option Dynamic) (-> Unit)
                    assert=
                      nil? $ option:unwrap-or subject nil
                      match subject
                        (:some v) (nil? v)
                        (:none) true
                    assert=
                      non-nil? $ option:unwrap-or subject nil
                      match subject
                        (:some v) (non-nil? v)
                        (:none) false
                    , &unit
                check $ assert-type (Some 1) (Option Dynamic)
                check $ assert-type (Some nil) (Option Dynamic)
                check $ assert-type (Some false) (Option Dynamic)
                check $ assert-type None $ Option Dynamic
              :tags $ #{} :core :unit
        'option:unwrap-or-else $ %{} 'CodeEntry
          :doc "|Returns the :some payload, or lazily evaluates the fallback callback for :none. Prefer receiver .unwrap-or-else."
          :code $ quote $ defn option:unwrap-or-else (opt fallback)
            match opt
              (:some value) value
              (:none) (fallback)
          :examples $ [] $ quote
            assert= 42 $
              assert-type None $ Option Number
              , .unwrap-or-else $ fn () 42
          :schema $ quote $ Fn (Option T)
            Fn (-> T) (:features :pass)
            -> T
            :generics T
          :tags $ #{} :internal
          :tests $ [] $ %{} 'TestEntry (:name |typed-method-evaluates-fallback-only-on-none)
            :code $ quote $ let
                present $ Some 3
                absent $ assert-type None $ Option Number
              assert= 3 $ present .unwrap-or-else $ fn () (raise |unselected-option-unwrap-or-else) 9
              assert= 9 $ absent .unwrap-or-else $ fn () 9
            :tags $ #{} :core :unit
        'option:zip $ %{} 'CodeEntry
          :doc "|将两个 Option<T> 与 Option<U> 配对：两者均为 :some 时返回 Some (Tuple<T, U>)，任一为 :none 时返回 :none。推荐在接收者上调用 .zip。"
          :code $ quote $ defn option:zip (opt1 opt2)
            let
                pair $ fn (x y)
                  fn-type $ Fn T U $ -> (Tuple T U)
                  [] x y
              match opt1
                (:some a)
                  match opt2
                    (:some b)
                      Some $ pair a b
                    (:none) None
                (:none) None
          :examples $ [] $ quote
            assert=
              Some $ [] 1 |a
              .zip (Some 1) (Some |a)
          :schema $ quote $ Fn (Option T) (Option U)
            -> $ Option $ Tuple T U
            :generics T U
          :tags $ #{} :internal
          :tests $ [] $ %{} 'TestEntry (:name |zips-two-options-into-tuple)
            :code $ quote $ let
                a $ Some 1
                b $ Some |hi
                na $ assert-type None $ Option Number
                nb $ assert-type None $ Option String
                both $ .zip a b
                miss-left $ .zip na b
                miss-right $ .zip a nb
                miss-both $ option:zip na nb
              assert-type both $ Option $ Tuple Number String
              assert-type miss-left $ Option $ Tuple Number String
              assert-type miss-right $ Option $ Tuple Number String
              assert=
                Some $ [] 1 |hi
                , both
              assert= None miss-left
              assert= None miss-right
              assert= None miss-both
            :tags $ #{} :core :unit
        'or $ %{} 'CodeEntry
          :doc "|Logical disjunction macro for Bool expressions with left-to-right short-circuit evaluation.\nReturns true on the first true expression and evaluates later forms only while earlier ones are false. For value fallback on Option or nullable values, use `either` or `Option .unwrap-or`."
          :code $ quote $ defmacro or (item & xs)
            if (&list:empty? xs)
              quasiquote $ if ~item true false
              quasiquote $ if ~item true $ or
                ~ $ &list:nth xs 0
                ~@ $ &list:rest xs
          :examples $ []
            quote $ assert= true $ or false true false
            quote $ assert= false $ or (&> 1 2) (&< 3 2)
          :schema $ quote $ Macro (Expr Bool)
            & $ Expr Bool
            -> $ Expr Bool
          :tags $ #{} :macro
          :tests $ []
            %{} 'TestEntry (:name |bool-operands-infer-bool)
              :code $ quote $ let
                  either-side $ or (&> 1 2) (&< 1 2)
                assert-type either-side Bool
                assert= true either-side
              :tags $ #{} :core :types :unit
            %{} 'TestEntry (:name |rejects-non-bool-operands-at-runtime)
              :code $ quote $ let
                  as-bool $ fn (v)
                    fn-type $ Fn Dynamic (-> Bool) (:features :js-ffi)
                    unsafe-coerce v Bool
                assert= true $ try
                  &let ()
                    or (as-bool 0) true
                    , false
                  fn (_e) true
                assert= true $ try
                  &let ()
                    or (as-bool nil) false
                    , false
                  fn (_e) true
                assert= true $ try
                  &let ()
                    or false $ as-bool |fallback
                    , false
                  fn (_e) true
                assert= true $ try
                  &let ()
                    or $ as-bool &unit
                    , false
                  fn (_e) true
              :tags $ #{} :core :truthiness :unit
            %{} 'TestEntry (:name |evaluates-bool-disjunction)
              :code $ quote $ do
                assert= true $ or true
                assert= false $ or false
                assert= true $ or (&> 10 9) (&> 10 8)
                assert= true $ or (&> 10 11) (&> 10 8)
                assert= true $ or (&> 10 9) (&> 10 11)
                assert= false $ or (&> 10 12) (&> 10 11)
                assert= true $ or true $ raise |unselected
                assert= true $ or false true $ raise |unselected
              :tags $ #{} :core :truthiness :unit
            %{} 'TestEntry (:name |short-circuits-side-effects)
              :code $ quote $ let
                  effects $ ref 0
                  hit $ fn ()
                    reset! effects $ inc $ deref effects
                    , true
                  miss $ fn ()
                    reset! effects $ inc $ deref effects
                    , false
                assert= true $ or (hit) (miss)
                assert= 1 $ deref effects
                assert= true $ or (miss) (hit)
                assert= 3 $ deref effects
              :tags $ #{} :core :truthiness :unit
        'parse-cirru $ %{} 'CodeEntry
          :doc "|internal function for parsing Cirru\nSyntax: (parse-cirru text)\nParams: text (string)\nReturns: list\nParses Cirru syntax text into nested list structure"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn String (-> CirruQuote)
          :tags $ #{} :builtin :dynamic :internal
          :tests $ [] $ %{} 'TestEntry (:name |returns-cirru-quote-tree)
            :code $ quote $ do
              assert= :cirru-quote $ &type-of $ parse-cirru "|a b"
              assert= :list $ &cirru-type $ &cirru-nth (parse-cirru "|a b") 0
            :tags $ #{} :core :unit
        'parse-cirru-list $ %{} 'CodeEntry
          :doc "|internal function for parsing Cirru list\nSyntax: (parse-cirru-list text)\nParams: text (string)\nReturns: list\nParses Cirru text as a list of expressions"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn String
            -> $ List CirruNode
          :tags $ #{} :builtin :dynamic :internal
          :tests $ [] $ %{} 'TestEntry (:name |returns-nested-text-lines)
            :code $ quote $ do
              assert=
                [] $ [] |a |b
                parse-cirru-list "|a b"
              assert-type (parse-cirru-list "|a b") (List CirruNode)
            :tags $ #{} :core :unit
        'parse-float $ %{} 'CodeEntry
          :doc "|把完整数字文本解析为 Result<Number,String>。成功值包括有限数、NaN、inf、Infinity（支持符号与大小写变体）；无效文本的 :err 保留原输入。WASM 若将 parse-float 本身列为显式导出或入口 target，会因 E_WASM_TARGET 在代码生成阶段失败；若仅作为未支持依赖保留，生成的 stub 被调用时才陷阱。"
          :code $ quote $ defn parse-float (source)
            match (&parse-float source)
              (:some parsed) (Result :ok parsed)
              (:none) (Result :err source)
          :examples $ []
            quote $ assert= (Result :ok 1.5) (parse-float |1.5)
            quote $ assert= (Result :err |oops) (parse-float |oops)
          :schema $ quote $ Fn String
            -> $ Result Number String
          :tests $ []
            %{} 'TestEntry (:name |wraps-number-or-source-error)
              :code $ quote $ do
                assert= (Result :ok 1.5) (parse-float |1.5)
                assert= (Result :err |oops) (parse-float |oops)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |reports-invalid-number-source)
              :code $ quote $ do
                assert= (Result :ok 0) (parse-float |0)
                assert= (Result :err |1oops) (parse-float |1oops)
                assert= (Result :err |1e) (parse-float |1e)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |parses-nonfinite-spellings)
              :code $ quote $ do
                assert= |NaN $ match (parse-float |NaN)
                  (:ok value) (to-string value)
                  (:err _) |error
                assert= |NaN $ match (parse-float |+nan)
                  (:ok value) (to-string value)
                  (:err _) |error
                assert= |inf $ match (parse-float |inf)
                  (:ok value) (to-string value)
                  (:err _) |error
                assert= |-inf $ match (parse-float |-INFINITY)
                  (:ok value) (to-string value)
                  (:err _) |error
                assert= (Result :err |infinite) (parse-float |infinite)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |result-method-contract)
              :code $ quote $ do
                assert= (Result :ok 1.5) (|1.5 .parse-float)
                assert= (Result :err |oops) (|oops .parse-float)
                assert-type (|1.5 .parse-float) (Result Number String)
              :tags $ #{} :core :parse-method-contract :unit
        'partition $ %{} 'CodeEntry
          :doc "|按谓词 pred 将 List<T> 拆分为二元组 Tuple (List T) (List T)：第一项为满足 pred 的元素，第二项为不满足的元素，两侧均保持原顺序。"
          :code $ quote $ defn partition (xs0 pred)
            let
                res $ loop
                    matched $ []
                    unmatched $ []
                    xs xs0
                  fn-type $ Fn (List T) (List T) (List T)
                    -> $ List $ List T
                  if (&list:empty? xs) ([] matched unmatched)
                    let
                        item $ &list:nth xs 0
                        next-xs $ &list:rest xs
                      if (pred item)
                        recur (append matched item) unmatched next-xs
                        recur matched (append unmatched item) next-xs
              [] (&list:nth res 0) (&list:nth res 1)
          :examples $ [] $ quote
            let[] (evens odds)
              partition ([] 1 2 3 4)
                fn (x)
                  = 0 $ .rem x 2
              assert= ([] 2 4) evens
              assert= ([] 1 3) odds
          :schema $ quote $ Fn (List T)
            Fn T (-> Bool) (:features :pass)
            -> $ Tuple (List T) (List T)
            :generics T
          :tests $ []
            %{} 'TestEntry (:name |splits-list-by-predicate-preserving-order)
              :code $ quote $ let
                  res $ partition ([] 1 2 3 4 5)
                    fn (x)
                      = 0 $ .rem x 2
                  empty-res $ partition
                    assert-type ([]) (List Number)
                    fn (_x) (raise |empty-partition) true
                  str-res $ partition ([] |a |bb |ccc |d)
                    fn (s)
                      > (.len s) 1
                assert-type res $ Tuple (List Number) (List Number)
                let[] (evens odds) res
                  assert= ([] 2 4) evens
                  assert= ([] 1 3 5) odds
                let[] (e1 e2) empty-res
                  assert= ([]) e1
                  assert= ([]) e2
                let[] (long short) str-res
                  assert= ([] |bb |ccc) long
                  assert= ([] |a |d) short
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |supports-list-method-syntax)
              :code $ quote $ let
                  xs $ [] 1 2 3 4 5
                  res $ .partition xs $ fn (x)
                    &= 0 $ &number:rem x 2
                assert-type res $ Tuple (List Number) (List Number)
                assert=
                  [] ([] 2 4) ([] 1 3 5)
                  , res
              :tags $ #{} :core :unit
        'pow $ %{} 'CodeEntry
          :doc "|公开的指数函数。pow base exponent 接收两个 Number，返回 base 的 exponent 次幂；保留原有非有限数语义。"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn Number Number (-> Number)
          :tags $ #{} :builtin
          :tests $ []
            %{} 'TestEntry (:name |raises-to-power)
              :code $ quote $ assert= 81 (pow 3 4)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |follows-ieee-for-unit-base)
              :code $ quote $ do
                assert= 1 $ pow 1 $ &/ 1 0
                assert= 1 $ pow 1 $ &/ -1 0
                assert= 1 $ pow -1 $ &/ 1 0
                assert= 1 $ pow -1 $ &/ -1 0
                assert= 1 $ pow 1 $ &/ 0 0
                assert= |NaN $ to-string $ pow -1 (&/ 0 0)
                assert= |inf $ to-string $ pow 2 (&/ 1 0)
                assert= 0 $ pow 0.5 $ &/ 1 0
                assert= 0.25 $ pow -0.5 2
              :tags $ #{} :core :unit
        'prepend $ %{} 'CodeEntry
          :doc "|internal function for prepending to list\nSyntax: (prepend list element)\nParams: list (list), element (any)\nReturns: list\nReturns new list with element added at beginning"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn (List T) T
            -> $ List T
            :generics T
          :tags $ #{} :builtin :internal
          :tests $ []
            %{} 'TestEntry (:name |adds-list-item-at-front)
              :code $ quote $ assert= ([] 4 1 2 3)
                prepend ([] 1 2 3) 4
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |keeps-explicit-open-list-items)
              :code $ quote $ let
                  items $ assert-type ([] 1) (List Dynamic)
                assert= ([] |x 1) (prepend items |x)
                assert= ([] |x 1) (&list:prepend items |x)
              :tags $ #{} :core :unit
        'quasiquote $ %{} 'CodeEntry
          :doc "|internal syntax for quasiquote (used inside macros)\nSyntax: (quasiquote expr)\nParams: expr (code with possible unquote)\nReturns: partially quoted structure\nLike quote but allows selective unquoting with ~ and ~@"
          :code $ quote &runtime-implementation
          :examples $ []
            quote $ let
                x $ quote a
              quasiquote $ &+ ~x 1
            quote $ let
                x $ quote a
                xs $ quote $ b c
              quasiquote $ [] ~x ~@xs
          :schema $ quote $ Fn Syntax (-> Syntax)
          :tags $ #{} :builtin :internal :macro :syntax
        'quit! $ %{} 'CodeEntry
          :doc "|以指定状态码终止宿主进程。语法：(quit! exit-code)。exit-code 必须是 0..255 的整数；函数不会返回。"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn Number (-> Unit)
          :tags $ #{} :builtin :control :internal
        'quote $ %{} 'CodeEntry
          :doc "|internal syntax for turning code into quoted data\nSyntax: (quote expr)\nParams: expr (any code)\nReturns: quoted data structure\nPrevents evaluation and returns code as data"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn Syntax (-> T) (:generics T)
          :tags $ #{} :builtin :internal :macro :syntax
          :tests $ []
            %{} 'TestEntry (:name |function-tail-values)
              :code $ quote $ let
                  number-fn $ fn () $ quote 42
                  text-fn $ fn () $ quote |hello
                  symbol-fn $ fn () $ quote never-bound
                  expression-fn $ fn () $ quote (+ 1 2)
                assert= 42 $ number-fn
                assert= |hello $ text-fn
                assert= (quote never-bound) (symbol-fn)
                assert=
                  quote $ + 1 2
                  expression-fn
              :tags $ #{} :core :quote-return-boundary :unit
            %{} 'TestEntry (:name |nested-tail-and-expression-contexts)
              :code $ quote $ let
                  with-let $ fn () $ let
                      x 3
                    quote x
                  choose $ fn (flag)
                    fn-type $ Fn Bool $ -> Dynamic
                    if flag (quote left) (quote right)
                  compose $ fn () $ [] (quote left)
                    quote $ + 1 2
                assert= (quote x) (with-let)
                assert= (quote left) (choose true)
                assert= (quote right) (choose false)
                assert=
                  [] (quote left)
                    quote $ + 1 2
                  compose
              :tags $ #{} :core :quote-return-boundary :unit
            %{} 'TestEntry (:name |preserves-non-evaluation-and-effects)
              :code $ quote $ let
                  hits $ ref 0
                  quoted $ fn (ignored)
                    quote $ raise |must-not-run
                  branches $ fn (flag)
                    fn-type $ Fn Bool $ -> Dynamic
                    if
                      do (swap! hits inc) flag
                      do (swap! hits inc)
                        quote $ raise |true-data
                      do (swap! hits inc)
                        quote $ raise |false-data
                assert=
                  quote $ raise |must-not-run
                  quoted $ do (swap! hits inc) 1
                assert= 1 $ deref hits
                assert=
                  quote $ raise |true-data
                  branches true
                assert=
                  quote $ raise |false-data
                  branches false
                assert= 5 $ deref hits
              :tags $ #{} :core :quote-return-boundary :unit
        'raise $ %{} 'CodeEntry
          :doc "|抛出异常，控制流不会从该调用返回。通常传入一个错误消息字符串。Native 会把实参拼成错误消息，JS 将第二个实参放入错误的 data 字段，WASM/WASI 在求值后触发 trap。"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn M D (-> Never) (:generics M D)
          :tags $ #{} :builtin :control :internal
          :tests $ [] $ %{} 'TestEntry (:name |keeps-live-branch-type)
            :code $ quote $ let
                read-number $ fn (ready)
                  fn-type $ Fn Bool $ -> Number
                  if ready 7 $ raise |missing
              assert= 7 $ read-number true
            :tags $ #{} :core :unit
        'range $ %{} 'CodeEntry
          :doc "|internal function for creating number ranges\nSyntax: (range start end) or (range end)\nParams: start (number, optional), end (number)\nReturns: list\nCreates list of numbers from start to end (exclusive)"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn Number Number Number
            -> $ List Number
          :tags $ #{} :builtin :internal
          :tests $ []
            %{} 'TestEntry (:name |generates-half-open-ranges)
              :code $ quote $ do
                assert= ([]) (range 0)
                assert= ([] 0 1 2 3) (range 4)
                assert= ([] 4 5 6 7 8 9) (range 4 10)
                assert= ([] 2 4 6 8) (range 2 10 2)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |generates-descending-ranges)
              :code $ quote $ assert= ([] 5 3 1) (range 5 0 -2)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:expect-trap true) (:name |handles-negative-fractional-and-overflow)
              :code $ quote $ do
                assert= ([] -2 -1 0 1) (range -2 2)
                assert= ([] 1 1.25 1.5 1.75) (range 1 2 0.25)
                range 0 4294967296
              :tags $ #{} :core :unit
            %{} 'TestEntry (:expect-trap true) (:name |rejects-oversized-length)
              :code $ quote $ range 0 16777217
              :tags $ #{} :core :unit
            %{} 'TestEntry (:expect-trap true) (:name |rejects-zero-step)
              :code $ quote $ range 0 3 0
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |handles-negative-and-fractional-steps)
              :code $ quote $ do
                assert= ([] -2 -1 0 1) (range -2 2)
                assert= ([] 1 1.25 1.5 1.75) (range 1 2 0.25)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:expect-trap true) (:name |rejects-oversized-fractional-range)
              :code $ quote $ range 1.5 4294967296
              :tags $ #{} :core :unit
            %{} 'TestEntry (:expect-trap true) (:name |rejects-oversized-descending-range)
              :code $ quote $ range 16777216 -1 -1
              :tags $ #{} :core :unit
        'read-dir $ %{} 'CodeEntry
          :doc "|List paths inside a directory.\nSyntax: (read-dir path recursive?)\nParams: path (string), recursive? (optional boolean, defaults to false)\nReturns: sorted list of path strings"
          :code $ quote &read-dir
          :schema $ quote $ Fn String Bool
            -> $ List String
          :tags $ #{} :builtin :file :internal :io :wasi
          :tests $ []
            %{} 'TestEntry (:name |preserves-one-and-two-argument-directory-reads)
              :code $ quote $ do
                assert= (read-dir |src) (&read-dir |src)
                assert= (read-dir |src false) (&read-dir |src false)
                assert= (read-dir |src true) (&read-dir |src true)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |preserves-missing-directory-failure)
              :code $ quote $ assert= |caught
                try (read-dir |/calcit-read-name-does-not-exist)
                  fn (_error) |caught
              :tags $ #{} :core :unit
        'read-file $ %{} 'CodeEntry
          :doc "|internal function for reading files\nSyntax: (read-file filepath)\nParams: filepath (string)\nReturns: string content or error\nReads file content as string, throws error if file not found"
          :code $ quote &read-file
          :schema $ quote $ Fn String (-> String)
          :tags $ #{} :builtin :file :internal :io :wasi
          :tests $ []
            %{} 'TestEntry (:name |preserves-file-read-alias)
              :code $ quote $ assert= (read-file |Cargo.toml) (&read-file |Cargo.toml)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |preserves-missing-file-failure)
              :code $ quote $ assert= |caught
                try (read-file |/calcit-read-name-does-not-exist)
                  fn (_error) |caught
              :tags $ #{} :core :unit
        'read-stdin-line $ %{} 'CodeEntry
          :doc "|从 stdin 同步读取单行文本，剥离尾部 \\n 或 \\r\\n；遇到 EOF 返回 Option :none。"
          :code $ quote $ defn read-stdin-line () (&read-stdin-line)
          :schema $ quote $ Fn
            -> $ Option String
            :features :io
          :tags $ #{} :core :io :wasi
        'read-stdin-text $ %{} 'CodeEntry
          :doc "|同步读取 stdin 至 EOF，最多 4 MiB，严格 UTF-8；返回 Result<String,String>。失败或超限可能已消费部分输入，不保证可重试。Node 需 read_stdin 字节注入；browser 返回 unsupported；WASI 需 --boundary component。"
          :code $ quote $ defn read-stdin-text ()
            &read-stdin-text Result "|read-stdin-text failed: host read error, invalid UTF-8, or input exceeds 4 MiB"
          :schema $ quote $ Fn
            -> $ Result String String
          :tags $ #{} :core :io :wasi
        'recur $ %{} 'CodeEntry
          :doc "|internal function for tail recursion\nSyntax: (recur args...)\nParams: args (any, variable number)\nReturns: recur structure for tail call optimization\nEnables tail call optimization by marking recursive calls\nNotes: recur must be called directly in tail position of the enclosing function or loop body; tail position flows through if branches, the last form of let/do, match branch bodies and the try body. Other uses fail the check, and an escaping recur value is a runtime error."
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn (& Syntax) (-> Never)
          :tags $ #{} :builtin :internal :syntax
          :tests $ []
            %{} 'TestEntry (:name |recurs-from-try-and-match-tail-positions)
              :code $ quote $ do
                assert= 4 $ loop
                    a 1
                  try
                    if (> a 3) a $ recur $ inc a
                    fn (e) 0
                assert= 4 $ loop
                    a 1
                  match (:: :some a)
                    (:some x)
                      if (> x 3) x $ recur $ inc x
                    _ 0
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |recurs-from-match-tail-position)
              :code $ quote $ assert= 4
                loop
                    a 1
                  match (:: :some a)
                    (:some x)
                      if (> x 3) x $ recur $ inc x
                    _ 0
              :tags $ #{} :core :unit
        'reduce $ %{} 'CodeEntry
          :doc "|Collection reduction operation\nFunction: Reduces a collection using a specified function, accumulating elements onto an initial value\nParams: xs (collection), x0 (initial accumulator value), f (reduction function that takes accumulator and current element)\nReturns: any type - final accumulated result\nNotes: The reduction function f should accept two parameters (accumulator, current element) and return a new accumulator value"
          :code $ quote $ defn reduce (xs x0 f) (foldl xs x0 f)
          :examples $ [] $ quote
            assert= 6 $ reduce ([] 1 2 3) 0 +
          :schema $ quote $ Fn (List T) U
            Fn U T (-> U) (:features :pass)
            -> U
            :generics T U
          :tests $ [] $ %{} 'TestEntry (:name |reduces-list-from-initial-value)
            :code $ quote $ assert= 14
              reduce ([] 3 4 5) 2 +
            :tags $ #{} :core :unit
        'ref $ %{} 'CodeEntry
          :doc "|创建局部 Ref<T>，初始值为 value；ref? 为 true。用 deref 或 @ 读取，reset! / swap! 写入。"
          :code $ quote &runtime-implementation
          :examples $ [] $ quote
            let
                counter $ ref 0
              swap! counter inc
              assert= 1 @counter
          :schema $ quote $ Fn T
            -> $ Ref T
            :generics T
          :tags $ #{} :builtin :state
          :tests $ [] $ %{} 'TestEntry (:name |creates-typed-local-ref)
            :code $ quote $ let
                counter $ ref 1
                legacy $ ref 1
              assert= :ref $ &type-of counter
              assert= true $ ref? counter
              assert= (&type-of legacy) (&type-of counter)
              assert= 1 @counter
              assert= 5 $ reset! counter 5
              swap! counter &+ 2
              assert= 7 $ deref counter
              assert= 7 $ .deref counter
              assert= false $ identical? counter legacy
              assert= true $ identical? counter counter
            :tags $ #{} :core :state :unit
        'ref? $ %{} 'CodeEntry
          :doc "|Return true when x is a Ref created by `ref` or `defref`, and false otherwise."
          :code $ quote $ defn ref? (x)
            &= (&type-of x) :ref
          :examples $ []
            quote $ assert= true $ ref? (ref 0)
            quote $ assert= false $ ref? 0
          :schema $ quote $ Fn T (-> Bool) (:generics T) (:guard Ref)
          :tags $ #{} :builtin :dynamic :internal :state
        'register-calcit-builtin-impls $ %{} 'CodeEntry (:doc "|注册 JavaScript 后端内建方法实现。Native 入口返回 Unit。")
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn JsObject (-> Unit)
          :tags $ #{} :builtin :dynamic :effect :internal
        'repeat $ %{} 'CodeEntry
          :code $ quote $ defn repeat (x n0)
            loop
                acc $ []
                n n0
              fn-type $ Fn (List T) Number $ -> (List T)
              if (&<= n 0) acc $ recur (append acc x) (&- n 1)
          :schema $ quote $ Fn T Number
            -> $ List T
            :generics T
          :tests $ [] $ %{} 'TestEntry (:name |repeats-value-fixed-times)
            :code $ quote $ assert= ([] :a :a :a :a :a) (repeat :a 5)
            :tags $ #{} :core :unit
        'reset! $ %{} 'CodeEntry
          :doc "|Set a Ref to a new value and return it.\nSyntax: (reset! r new-value)\nParams: r (Ref<T>), new-value (T)\nReturns: new-value"
          :code $ quote &runtime-implementation
          :examples $ [] $ quote
            let
                state $ ref 0
              reset! state 42
              assert= 42 @state
          :schema $ quote $ Fn (Ref T) T (-> T) (:generics T)
          :tags $ #{} :builtin :internal :state :syntax
          :tests $ []
            %{} 'TestEntry (:name |returns-assigned-scalar)
              :code $ quote $ let
                  source $ ref 1
                assert= 2 $ reset! source 2
                assert= 2 $ deref source
              :tags $ #{} :core :reset-proof :types :unit
            %{} 'TestEntry (:name |nested-assignment-returns-final-value)
              :code $ quote $ let
                  source $ ref 0
                assert= 3 $ reset! source $ reset! source 3
                assert= 3 $ deref source
              :tags $ #{} :core :reset-proof :types :unit
            %{} 'TestEntry (:name |empty-initializer-needs-explicit-payload)
              :code $ quote $ let
                  cell $ ref $ assert-type None (Option Number)
                assert= (Some 7)
                  reset! cell $ Some 7
                assert= 8 $ &+ 1 $ .unwrap-or (deref cell) 0
                assert= None $ reset! cell None
                assert= 0 $ .unwrap-or (deref cell) 0
              :tags $ #{} :core :reset-proof :types :unit
            %{} 'TestEntry (:name |function-map-keys-survive-writes)
              :code $ quote $ let
                  cache $ assert-type
                    ref $ {}
                    Ref $ Map AnyFn Number
                reset! cache $ .assoc @cache inc 1
                reset! cache $ .assoc @cache inc 2
                assert= (Some 2) (.get @cache inc)
                reset! cache $ .assoc @cache dec 3
                assert= 2 $ count @cache
                reset! cache $ .dissoc @cache inc
                assert= None $ .get @cache inc
                assert= (Some 3) (.get @cache dec)
                assert= 1 $ count @cache
              :tags $ #{} :core :reset-proof :types :unit
            %{} 'TestEntry (:name |opaque-function-storage-is-reflexive)
              :code $ quote $ let
                  cell $ ref $ assert-type inc AnyFn
                  replacement $ assert-type dec AnyFn
                reset! cell replacement
                assert= true $ fn? @cell
                assert= true $ identical? @cell dec
              :tags $ #{} :core :reset-proof :types :unit
        'rest $ %{} 'CodeEntry
          :doc "|Return the same receiver type without its first item, using the Sliceable and Countable capabilities; an empty receiver is returned unchanged. A receiver without these capabilities is rejected during checking."
          :code $ quote $ defn rest (x)
            if
              &= 0 $ count x
              , x $ .slice x 1
          :examples $ []
            quote $ assert= ([] 2 3)
              rest $ [] 1 2 3
            quote $ assert= ([])
              rest $ []
            quote $ assert= | $ rest |
          :schema $ quote $ Fn T (-> T) (:generics T)
            :where $ T Sliceable Countable
          :tests $ []
            %{} 'TestEntry (:name |drops-first-list-item)
              :code $ quote $ do
                assert= ([] 2 3)
                  rest $ [] 1 2 3
                assert= ([])
                  rest $ []
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |drops-first-string-character)
              :code $ quote $ assert= |bc (rest |abc)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |preserves-receiver-contract)
              :code $ quote $ let
                  items $ rest $ [] 1 2 3
                  text $ rest |abc
                assert-type items $ List Number
                assert-type text String
                assert= ([] 2 3) items
                assert= |bc text
              :tags $ #{} :core :unit
        'result:and-then $ %{} 'CodeEntry
          :doc "|Chains a Result-producing function over :ok and preserves :err."
          :code $ quote $ defn result:and-then (res f)
            match res
              (:ok value) (f value)
              (:err err) (Result :err err)
          :examples $ [] $ quote
            assert= (Result :ok 4)
              (Result :ok 2) .and-then $ fn (x)
                Result :ok $ * x 2
          :schema $ quote $ Fn (Result T E)
            Fn T
              -> $ Result U E
              :features :pass
            -> $ Result U E
            :generics T U E
          :tags $ #{} :internal
          :tests $ [] $ %{} 'TestEntry (:name |typed-method-selects-only-matching-branch)
            :code $ quote $ let
                ok $ assert-type (Result :ok 3) (Result Number String)
                err $ assert-type (Result :err |failed) (Result Number String)
                chained $ ok .and-then $ fn (value)
                  assert-type
                    Result :ok $ str value
                    Result String String
              assert-type chained $ Result String String
              assert= (Result :ok |3) chained
              assert= (Result :err |failed)
                err .and-then $ fn (value) (raise |unselected-result-and-then)
                  assert-type
                    Result :ok $ str value
                    Result String String
            :tags $ #{} :core :unit
        'result:err $ %{} 'CodeEntry
          :doc "|Converts Result :err payload to Some error, discarding :ok as None. Prefer receiver .err."
          :code $ quote $ defn result:err (res)
            match res
              (:ok _) None
              (:err err) (Some err)
          :examples $ [] $ quote
            assert= (Some |bad)
              (Result :err |bad) .err
          :schema $ quote $ Fn (Result T E)
            -> $ Option E
            :generics T E
          :tags $ #{} :internal
          :tests $ [] $ %{} 'TestEntry (:name |typed-method-projects-err-to-option)
            :code $ quote $ let
                ok $ assert-type (Result :ok 3) (Result Number String)
                err $ assert-type (Result :err |bad) (Result Number String)
              assert=
                assert-type None $ Option String
                ok .err
              assert= (Some |bad) (err .err)
            :tags $ #{} :core :unit
        'result:err? $ %{} 'CodeEntry
          :doc "|判断 Result 是否为 :err；公开代码优先使用 .err?，本辅助函数属于内部兼容入口。"
          :code $ quote $ defn result:err? (res)
            match res
              (:ok _) false
              (:err _) true
          :examples $ [] $ quote
            assert= true $
              Result :err |failed
              , .err?
          :schema $ quote $ Fn (Result T E) (-> Bool) (:generics T E)
          :tags $ #{} :internal
        'result:flatten $ %{} 'CodeEntry
          :doc "|展平一层嵌套的 Result<Result<T, E>, E> 为 Result<T, E>：Result :ok (Result :ok v) 返回 Result :ok v，Result :ok (Result :err e) 与 Result :err e 均返回 Result :err e。"
          :code $ quote $ defn result:flatten (res)
            match res
              (:ok inner) inner
              (:err e) (Result :err e)
          :examples $ [] $ quote
            result:flatten $ Result :ok $ Result :ok 42
          :schema $ quote $ Fn
            Result (Result T E) E
            -> $ Result T E
            :generics T E
          :tests $ [] $ %{} 'TestEntry (:name |flattens-one-layer-of-result)
            :code $ quote $ let
                inner-ok $ assert-type (Result :ok 42) (Result Number String)
                inner-err $ assert-type (Result :err |inner-fail) (Result Number String)
                nested-ok $ assert-type (Result :ok inner-ok)
                  Result (Result Number String) String
                nested-err $ assert-type (Result :ok inner-err)
                  Result (Result Number String) String
                outer-err $ assert-type (Result :err |outer-fail)
                  Result (Result Number String) String
                r1 $ result:flatten nested-ok
                r2 $ result:flatten nested-err
                r3 $ result:flatten outer-err
                m1 $ .flatten nested-ok
                m2 $ .flatten nested-err
                m3 $ .flatten outer-err
              assert-type r1 $ Result Number String
              assert-type r2 $ Result Number String
              assert-type r3 $ Result Number String
              assert-type m1 $ Result Number String
              assert-type m2 $ Result Number String
              assert-type m3 $ Result Number String
              assert= (Result :ok 42) r1
              assert= (Result :err |inner-fail) r2
              assert= (Result :err |outer-fail) r3
              assert= (Result :ok 42) m1
              assert= (Result :err |inner-fail) m2
              assert= (Result :err |outer-fail) m3
            :tags $ #{} :core :unit
        'result:fold $ %{} 'CodeEntry
          :doc "|消除 Result<T, E>：为 :err 时调用 (on-err err)，为 :ok 时调用 (on-ok value)，两分支返回统一类型 U。推荐在接收者上调用 .fold。"
          :code $ quote $ defn result:fold (res on-err on-ok)
            match res
              (:ok value) (on-ok value)
              (:err err) (on-err err)
          :examples $ [] $ quote
            assert= 4 $
              assert-type (Result :ok 3) (Result Number String)
              , .fold
                fn (e) (.len e)
                fn (v) (+ v 1)
          :schema $ quote $ Fn (Result T E)
            Fn E (-> U) (:features :pass)
            Fn T (-> U) (:features :pass)
            -> U
            :generics T E U
          :tags $ #{} :internal
          :tests $ []
            %{} 'TestEntry (:name |typed-method-selects-only-matching-branch)
              :code $ quote $ let
                  ok $ assert-type (Result :ok 3) (Result Number String)
                  err $ assert-type (Result :err |failed) (Result Number String)
                  from-ok $ ok .fold
                    fn (e) (raise |unselected-result-fold-err) (.len e)
                    fn (v) (+ v 1)
                  from-err $ err .fold
                    fn (e) (.len e)
                    fn (v) (raise |unselected-result-fold-ok) (+ v 1)
                assert-type from-ok Number
                assert-type from-err Number
                assert= 4 from-ok
                assert= 6 from-err
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |maps-payloads-to-string)
              :code $ quote $ let
                  ok $ assert-type (Result :ok |done) (Result String Number)
                  err $ assert-type (Result :err 42) (Result String Number)
                  s1 $ ok .fold
                    fn (n) (str |err: n)
                    fn (s) (str |ok: s)
                  s2 $ result:fold err
                    fn (n) (str |err: n)
                    fn (s) (str |ok: s)
                assert-type s1 String
                assert-type s2 String
                assert= |ok:done s1
                assert= |err:42 s2
              :tags $ #{} :core :unit
        'result:map $ %{} 'CodeEntry (:doc "|Mappable map implementation for Result")
          :code $ quote $ defn result:map (res f)
            match res
              (:ok value)
                Result :ok $ f value
              (:err err) (Result :err err)
          :schema $ quote $ Fn (Result T E)
            Fn T (-> U) (:features :pass)
            -> $ Result U E
            :generics T U E
          :tags $ #{} :internal
          :tests $ [] $ %{} 'TestEntry (:name |typed-method-selects-only-matching-branch)
            :code $ quote $ let
                ok $ assert-type (Result :ok 3) (Result Number String)
                err $ assert-type (Result :err |failed) (Result Number String)
                mapped $ ok .map $ fn (value) (str value)
              assert-type mapped $ Result String String
              assert= (Result :ok |3) mapped
              assert= (Result :err |failed)
                err .map $ fn (value) (raise |unselected-result-map) (str value)
            :tags $ #{} :core :unit
        'result:map-err $ %{} 'CodeEntry
          :doc "|Maps the error payload of a Result while preserving :ok."
          :code $ quote $ defn result:map-err (res f)
            match res
              (:ok value) (Result :ok value)
              (:err err)
                Result :err $ f err
          :examples $ [] $ quote
            assert= (Result :err |failed!)
              (Result :err |failed) .map-err $ fn (e) (str e |!)
          :schema $ quote $ Fn (Result T E)
            Fn E (-> F) (:features :pass)
            -> $ Result T F
            :generics T E F
          :tags $ #{} :internal
          :tests $ []
            %{} 'TestEntry (:name |typed-method-selects-only-matching-branch)
              :code $ quote $ let
                  ok $ assert-type (Result :ok 3) (Result Number String)
                  err $ assert-type (Result :err |failed) (Result Number String)
                  mapped $ err .map-err $ fn (message) (.starts-with? message |f)
                assert-type mapped $ Result Number Bool
                assert= (Result :err true) mapped
                assert= (Result :ok 3)
                  ok .map-err $ fn (message) (raise |unselected-result-map-err) (.starts-with? message |f)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |maps-error-to-inferred-number)
              :code $ quote $ let
                  ok $ assert-type (Result :ok 3) (Result Number String)
                  err $ assert-type (Result :err |failed) (Result Number String)
                  mapped $ err .map-err $ fn (message) (.len message)
                assert-type mapped $ Result Number Number
                assert= (Result :err 6) mapped
                assert= (Result :ok 3)
                  ok .map-err $ fn (message) (raise |unselected-result-map-err-length) (.len message)
              :tags $ #{} :core :unit
        'result:ok $ %{} 'CodeEntry
          :doc "|Converts Result :ok payload to Some value, discarding :err as None. Prefer receiver .ok."
          :code $ quote $ defn result:ok (res)
            match res
              (:ok value) (Some value)
              (:err _) None
          :examples $ [] $ quote
            assert= (Some 3)
              (Result :ok 3) .ok
          :schema $ quote $ Fn (Result T E)
            -> $ Option T
            :generics T E
          :tags $ #{} :internal
          :tests $ [] $ %{} 'TestEntry (:name |typed-method-projects-ok-to-option)
            :code $ quote $ let
                ok $ assert-type (Result :ok 3) (Result Number String)
                err $ assert-type (Result :err |bad) (Result Number String)
                read-positive $ fn (raw)
                  fn-type $ Fn String $ -> (Option Number)
                  let-some?
                      n $
                        parse-float raw
                        , .ok
                      _ $ if (> n 0) (Some true) None
                    Some n
              assert= (Some 3) (ok .ok)
              assert=
                assert-type None $ Option Number
                err .ok
              assert= (Some 12) (read-positive |12)
              assert=
                assert-type None $ Option Number
                read-positive |bad
            :tags $ #{} :core :unit
        'result:ok? $ %{} 'CodeEntry (:doc "|判断 Result 是否为 :ok；公开代码优先使用 .ok?，本辅助函数属于内部兼容入口。")
          :code $ quote $ defn result:ok? (res)
            match res
              (:ok _) true
              (:err _) false
          :examples $ [] $ quote
            assert= true $
              Result :ok 1
              , .ok?
          :schema $ quote $ Fn (Result T E) (-> Bool) (:generics T E)
          :tags $ #{} :internal
        'result:or $ %{} 'CodeEntry
          :doc "|当 Result 为 :ok 时保留原成功值（错误类型转为 F），否则返回备选 Result fallback（即时求值）。推荐在接收者上调用 .or；需要惰性求值时使用 .or-else。"
          :code $ quote $ defn result:or (res fallback)
            match res
              (:ok value) (Result :ok value)
              (:err _) fallback
          :examples $ [] $ quote
            assert= (Result :ok 2)
              .or
                assert-type (Result :err |e1) (Result Number String)
                assert-type (Result :ok 2) (Result Number Number)
          :schema $ quote $ Fn (Result T E) (Result T F)
            -> $ Result T F
            :generics T E F
          :tags $ #{} :internal
          :tests $ [] $ %{} 'TestEntry (:name |returns-ok-or-fallback)
            :code $ quote $ let
                ok1 $ assert-type (Result :ok 1) (Result Number String)
                err1 $ assert-type (Result :err |e1) (Result Number String)
                ok2 $ assert-type (Result :ok 2) (Result Number Number)
                err2 $ assert-type (Result :err 404) (Result Number Number)
                r1 $ .or ok1 ok2
                r2 $ .or err1 ok2
                r3 $ .or err1 err2
                r4 $ result:or ok1 err2
              assert-type r1 $ Result Number Number
              assert-type r2 $ Result Number Number
              assert-type r3 $ Result Number Number
              assert= (Result :ok 1) r1
              assert= (Result :ok 2) r2
              assert= (Result :err 404) r3
              assert= (Result :ok 1) r4
            :tags $ #{} :core :unit
        'result:or-else $ %{} 'CodeEntry
          :doc "|Return the current Result when it is :ok, otherwise evaluate a fallback Result-producing function."
          :code $ quote $ defn result:or-else (res fallback)
            match res
              (:ok _) res
              (:err _) (fallback)
          :examples $ [] $ quote
            assert= (Result :ok 2)
              (Result :err |missing) .or-else $ fn () $ Result :ok 2
          :schema $ quote $ Fn (Result T E)
            Fn
              -> $ Result T E
              :features :pass
            -> $ Result T E
            :generics T E
          :tags $ #{} :internal
          :tests $ [] $ %{} 'TestEntry (:name |typed-method-selects-only-matching-branch)
            :code $ quote $ let
                ok $ assert-type (Result :ok 3) (Result Number String)
                err $ assert-type (Result :err |failed) (Result Number String)
              assert= ok $ ok .or-else $ fn () (raise |unselected-result-or-else)
                assert-type (Result :ok 9) (Result Number String)
              assert= (Result :ok 9)
                err .or-else $ fn () $ assert-type (Result :ok 9) (Result Number String)
            :tags $ #{} :core :unit
        'result:unwrap $ %{} 'CodeEntry
          :doc "|Returns the :ok payload or raises on :err. Prefer receiver .unwrap or explicit match / .unwrap-or."
          :code $ quote $ defn result:unwrap (res)
            match res
              (:ok value) value
              (:err _) (raise |result:unwrap-received-err)
          :examples $ [] $ quote
            assert= 3 $
              Result :ok 3
              , .unwrap
          :schema $ quote $ Fn (Result T E) (-> T) (:generics T E)
          :tags $ #{} :internal
          :tests $ []
            %{} 'TestEntry (:name |typed-method-unwraps-ok-value)
              :code $ quote $ let
                  ok $ assert-type (Result :ok 3) (Result Number String)
                assert= 3 $ ok .unwrap
              :tags $ #{} :core :unit
            %{} 'TestEntry (:expect-trap |result:unwrap-received-err) (:name |typed-method-raises-on-err)
              :code $ quote $ let
                  err $ assert-type (Result :err |bad) (Result Number String)
                err .unwrap
              :tags $ #{} :core :unit
        'result:unwrap-err $ %{} 'CodeEntry
          :doc "|提取 Result<T, E> 的 :err 载荷；若为 :ok 则触发运行时异常。推荐在接收者上调用 .unwrap-err，或使用显式 match / .err。"
          :code $ quote $ defn result:unwrap-err (res)
            match res
              (:err err) err
              (:ok _) (raise "|result:unwrap-err called on Result :ok")
          :examples $ [] $ quote
            assert= |failed $ .unwrap-err $ assert-type (Result :err |failed) (Result Number String)
          :schema $ quote $ Fn (Result T E) (-> E) (:generics T E)
          :tags $ #{} :internal
          :tests $ []
            %{} 'TestEntry (:name |extracts-err-payload)
              :code $ quote $ let
                  e $ assert-type (Result :err |bad-input) (Result Number String)
                  msg1 $ .unwrap-err e
                  msg2 $ result:unwrap-err e
                assert-type msg1 String
                assert-type msg2 String
                assert= |bad-input msg1
                assert= |bad-input msg2
              :tags $ #{} :core :unit
            %{} 'TestEntry (:expect-trap "|result:unwrap-err called on Result :ok") (:name |traps-on-ok)
              :code $ quote $ .unwrap-err
                assert-type (Result :ok 1) (Result Number String)
              :tags $ #{} :core :unit
        'result:unwrap-or $ %{} 'CodeEntry
          :doc "|Returns the :ok payload, or the fallback for :err."
          :code $ quote $ defn result:unwrap-or (res fallback)
            match res
              (:ok value) value
              (:err _) fallback
          :examples $ [] $ quote
            assert= 0 $
              Result :err |failed
              , .unwrap-or 0
          :schema $ quote $ Fn (Result T E) T (-> T) (:generics T E)
          :tags $ #{} :internal
        'result:unwrap-or-else $ %{} 'CodeEntry
          :doc "|Returns the :ok payload, or lazily computes fallback from the :err value. Prefer receiver .unwrap-or-else."
          :code $ quote $ defn result:unwrap-or-else (res fallback)
            match res
              (:ok value) value
              (:err err) (fallback err)
          :examples $ [] $ quote
            assert= 3 $
              assert-type (Result :err |abc) (Result Number String)
              , .unwrap-or-else $ fn (err) (count err)
          :schema $ quote $ Fn (Result T E)
            Fn E (-> T) (:features :pass)
            -> T
            :generics T E
          :tags $ #{} :internal
          :tests $ [] $ %{} 'TestEntry (:name |typed-method-evaluates-fallback-only-on-err)
            :code $ quote $ let
                ok $ assert-type (Result :ok 3) (Result Number String)
                err $ assert-type (Result :err |abc) (Result Number String)
              assert= 3 $ ok .unwrap-or-else $ fn (e) (raise |unselected-result-unwrap-or-else) (count e)
              assert= 3 $ err .unwrap-or-else $ fn (e) (count e)
            :tags $ #{} :core :unit
        'reverse $ %{} 'CodeEntry (:doc "|Reverse the order of elements in a list")
          :code $ quote $ defn reverse (x) (&list:reverse x)
          :examples $ []
            quote $ assert= ([] 3 2 1)
              reverse $ [] 1 2 3
            quote $ assert= ([])
              reverse $ []
          :schema $ quote $ Fn (List T)
            -> $ List T
            :generics T
          :tests $ [] $ %{} 'TestEntry (:name |reverses-list-order)
            :code $ quote $ assert= ([] 4 3 2 1)
              reverse $ [] 1 2 3 4
            :tags $ #{} :core :unit
        'round $ %{} 'CodeEntry
          :doc "|公开的舍入函数。round n 接收并返回 Number，沿用既有的最近整数及中点舍入规则；不执行整数 refinement 转换。"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn Number (-> Number)
          :tags $ #{} :builtin
          :tests $ []
            %{} 'TestEntry (:name |rounds-fractional-values-both-directions)
              :code $ quote $ do
                assert= 1 $ round 1.1
                assert= 2 $ round 1.8
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |rounds-ties-away-from-zero)
              :code $ quote $ do
                assert= 3 $ round 2.5
                assert= -3 $ round -2.5
                assert= 1 $ round 0.5
                assert= -1 $ round -0.5
                assert= |-0 $ to-string $ round -0.4
              :tags $ #{} :core :unit
        'rsplit-once $ %{} 'CodeEntry
          :doc "|按最后一次出现的分隔符 sep 拆分 String，返回 Option<Tuple<String, String>>；未找到 sep 时返回 Option :none，空分隔符会在末尾拆分。"
          :code $ quote $ defn rsplit-once (s sep)
            let
                total $ &str:count s
                sep-len $ &str:count sep
              if (= sep-len 0)
                Some $ [] s |
                loop
                    offset 0
                    last-idx $ assert-type None $ Option Number
                  fn-type $ Fn Number (Option Number)
                    -> $ Option $ Tuple String String
                  let
                      rem $ &str:slice s offset total
                    match (str-find-index rem sep)
                      (:some rel-idx)
                        let
                            abs-idx $ &+ offset rel-idx
                          recur (&+ abs-idx 1) (Some abs-idx)
                      (:none)
                        match last-idx
                          (:some idx)
                            Some $ [] (&str:slice s 0 idx)
                              &str:slice s (&+ idx sep-len) total
                          (:none) None
          :examples $ [] $ quote
            assert=
              Some $ [] |a/b |c
              rsplit-once |a/b/c |/
          :schema $ quote $ Fn String String
            -> $ Option $ Tuple String String
          :tests $ []
            %{} 'TestEntry (:name |splits-on-last-occurrence)
              :code $ quote $ let
                  hit $ rsplit-once |a/b/c |/
                  overlap $ rsplit-once |aaa |aa
                  miss $ rsplit-once |abc |/
                  empty-sep $ rsplit-once |abc |
                  exact $ rsplit-once |abc |abc
                  uni $ rsplit-once "|😀=中文=x" |=
                assert-type hit $ Option $ Tuple String String
                assert-type miss $ Option $ Tuple String String
                assert=
                  Some $ [] |a/b |c
                  , hit
                assert=
                  Some $ [] |a |
                  , overlap
                assert= None miss
                assert=
                  Some $ [] |abc |
                  , empty-sep
                assert=
                  Some $ [] | |
                  , exact
                assert=
                  Some $ [] "|😀=中文" |x
                  , uni
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |splits-on-last-occurrence-via-string-method)
              :code $ quote $ let
                  hit $ .rsplit-once |a/b/c |/
                  miss $ .rsplit-once |abc |/
                  uni $ .rsplit-once "|😀=中文=x" |=
                assert-type hit $ Option $ Tuple String String
                assert-type miss $ Option $ Tuple String String
                assert=
                  Some $ [] |a/b |c
                  , hit
                assert= None miss
                assert=
                  Some $ [] "|😀=中文" |x
                  , uni
              :tags $ #{} :core :unit
        'secure-random-bytes $ %{} 'CodeEntry
          :doc "|生成指定长度的密码学安全随机字节。长度必须是 0..65536 的整数；失败以 Result<String> 返回，不提供非安全伪随机退化路径。"
          :code $ quote $ defn secure-random-bytes (size)
            if
              and (integer? size) (>= size 0) (<= size 65536)
              &secure-random-bytes Result size "|secure-random-bytes failed"
              Result :err "|secure-random-bytes expected an integer byte count in 0..65536"
          :schema $ quote $ Fn Number
            -> $ Result Buffer String
          :tags $ #{} :crypto :io :wasi
          :tests $ []
            %{} 'TestEntry (:name |returns-buffer)
              :code $ quote $ assert= true
                match (secure-random-bytes 16)
                  (:ok bytes) (buffer? bytes)
                  (:err _) false
              :tags $ #{} :core :crypto :unit :wasi :wasm
            %{} 'TestEntry (:name |rejects-invalid-length)
              :code $ quote $ assert= true
                match (secure-random-bytes 65537)
                  (:ok _) false
                  (:err message) (string? message)
              :tags $ #{} :core :crypto :unit :wasi :wasm
        'select-keys $ %{} 'CodeEntry
          :doc "|Keep the entries of m whose keys are listed in xs. Keys missing from m are skipped, not filled with nil."
          :code $ quote $ defn select-keys (m xs)
            assert "|expected map for selecting" $ map? m
            foldl xs (&{})
              defn %select-keys (acc k)
                fn-type $ Fn (Map K V) K $ -> (Map K V)
                match (&map:get m k)
                  (:some value) (&map:assoc acc k value)
                  (:none) acc
          :schema $ quote $ Fn (Map K V) (List K)
            -> $ Map K V
            :generics K V
          :tests $ []
            %{} 'TestEntry (:name |keeps-requested-keys-and-skips-missing)
              :code $ quote $ assert= (&{} :a 1)
                select-keys (&{} :a 1 :b 2 :c 3) ([] :a :missing)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |preserves-number-key-string-payload)
              :code $ quote $ assert= (&{} 17 |Ada)
                select-keys (&{} 17 |Ada 22 |Bob) ([] 17 99)
              :tags $ #{} :core :lexical-binder :unit
            %{} 'TestEntry (:name |empty-key-selection-stays-empty)
              :code $ quote $ assert= (&{})
                select-keys (&{} :a 1) ([])
              :tags $ #{} :core :lexical-binder :unit
        'set? $ %{} 'CodeEntry (:doc "|Check if a value is a set")
          :code $ quote &runtime-implementation
          :examples $ []
            quote $ assert= true $ set? (#{} 1 2 3)
            quote $ assert= false $ set? ([] 1 2 3)
            quote $ assert= false $ set?
              {} $ :a 1
          :schema $ quote $ Fn T (-> Bool) (:generics T) (:guard Set)
          :tags $ #{} :builtin :dynamic :internal
        'sin $ %{} 'CodeEntry
          :doc "|公开的正弦函数。sin n 接收以弧度表示的 Number，返回 Number；保留原有非有限数语义。"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn Number (-> Number)
          :tags $ #{} :builtin
          :tests $ [] $ %{} 'TestEntry (:name |evaluates-zero-and-quarter-turn)
            :code $ quote $ do
              assert= 0 $ sin 0
              assert= 1 $ round $ sin (/ 3.141592653589793 2)
            :tags $ #{} :core :unit
        'slice $ %{} 'CodeEntry
          :doc "|返回保持 receiver 类型的左闭右开切片。终点为 Option<Number>：Option :some end 指定终点，省略或 Option :none 表示到末尾；起点仍为 Number。String 按 Unicode 标量索引，List 保留已有范围错误。函数值、方法和自定义 Sliceable 使用同一合同。"
          :code $ quote $ defn slice (xs n end) (.slice xs n end)
          :examples $ []
            quote $ assert= ([] 2 3)
              slice ([] 1 2 3 4) 1 $ Some 3
            quote $ assert= ([] 3 4)
              slice ([] 1 2 3 4) 2
          :schema $ quote $ Fn C Number (Option Number) (-> C) (:generics C)
            :where $ C Sliceable
          :tests $ []
            %{} 'TestEntry (:name |slices-strings)
              :code $ quote $ do
                assert= |56789 $ slice |0123456789 5
                assert= |567 $ slice |0123456789 5 $ Some 8
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |slices-unicode-text-by-character)
              :code $ quote $ do
                assert= "|文字" $ slice "|中文字符串" 1 $ Some 3
                assert= "|文字符串" $ slice "|中文字符串" 1
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |preserves-slice-container-types)
              :code $ quote $ do
                assert-type
                  slice ([] 1 2 3) 1
                  List Number
                assert-type (slice |abc 1) String
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |slices-through-sliceable-contract)
              :code $ quote $ do
                assert= ([] 2 3)
                  slice ([] 1 2 3) 1
                assert= ([] 2)
                  slice ([] 1 2 3) 1 $ Some 2
                assert= |bc $ slice |abc 1
              :tags $ #{} :core :unit
            %{} 'TestEntry
              :name |option-endpoints-through-function-method-and-trait
              :code $ quote $ let
                  values $ [] 1 2 3
                  take-slice slice
                assert= ([] 2)
                  take-slice values 1 $ Some 2
                assert= ([] 2 3) (take-slice values 1 None)
                assert= ([] 2 3) (take-slice values 1)
                assert= ([] 2)
                  .slice values 1 $ Some 2
                assert= ([] 2 3) (.slice values 1 None)
                assert= "|😀" $ .slice "|A😀中" 1 $ Some 2
                assert= "|😀中" $ .slice "|A😀中" 1 None
                assert= ([] 2)
                  &trait-call Sliceable :slice values 1 $ Some 2
                assert= ([] 2 3) (&trait-call Sliceable :slice values 1)
              :tags $ #{} :core :sliceable-option :unit
            %{} 'TestEntry (:name |inline-option-omission-keeps-nominal-none)
              :code $ quote $ let
                  default-end $ fn (end)
                    fn-type $ Fn (Option Number) (-> Number)
                    end.unwrap-or 99
                  take-prefix $ fn (value end)
                    fn-type $ Fn String (Option Number) (-> String)
                    value.slice 0 end
                assert= 99 $ default-end
                assert= 2 $ default-end $ Some 2
                assert= |ab $ take-prefix |ab
                assert= |a $ take-prefix |ab $ Some 1
                , &unit
              :tags $ #{} :core :option-omission :unit
        'sort $ %{} 'CodeEntry
          :doc "|internal function for sorting lists\nSyntax: (sort list) or (sort list comparator)\nParams: list (list), comparator (function, optional)\nReturns: list\nReturns sorted list using natural order or custom comparator"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn (List T)
            Fn T T (-> Number) (:features :pass)
            -> $ List T
            :generics T
            :cases
              Fn (List T)
                -> $ List T
                :generics T
                :where $ T Compare
              Fn (List T)
                Fn T T (-> Number) (:features :pass)
                -> $ List T
                :generics T
          :tags $ #{} :builtin :internal
          :tests $ []
            %{} 'TestEntry (:name |orders-list-with-default-comparator)
              :code $ quote $ do
                assert= ([] 1 2 3 4)
                  sort $ [] 4 3 2 1
                assert= ([] 16392 16393)
                  sort $ [] 16392 16393
                assert= ([] 16392 16393)
                  sort $ [] 16393 16392
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |sorts-nan-after-numbers)
              :code $ quote $ let
                  not-a-number $ sqrt -1
                  positive-infinity $ &/ 1 0
                assert= ([] -1 0 1 3 positive-infinity not-a-number not-a-number)
                  sort $ [] 3 not-a-number 1 positive-infinity 0 not-a-number -1
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |sorts-nan-last-with-compare)
              :code $ quote $ let
                  not-a-number $ sqrt -1
                  positive-infinity $ &/ 1 0
                assert= ([] -1 0 1 3 positive-infinity not-a-number not-a-number)
                  sort ([] 3 not-a-number 1 positive-infinity 0 not-a-number -1)
                    fn (a b) (&compare a b)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |orders-tags-in-utf8-order)
              :code $ quote $ assert= ([] :a :b ":😀")
                sort $ [] ":😀" :b :a
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |sorts-custom-values-with-comparator)
              :code $ quote $ let
                  a $ FsPath :value |a
                  b $ FsPath :value |b
                  sorted $ sort ([] b a)
                    fn (x y)
                      compare (:value x) (:value y)
                assert= ([] a b) sorted
              :tags $ #{} :core :unit
        'split $ %{} 'CodeEntry
          :doc "|internal function for splitting strings\nSyntax: (split s delimiter)\nParams: s (string), delimiter (string)\nReturns: list of strings\nSplits string by delimiter into list of substrings; empty pieces are dropped, so an empty string yields an empty list. An empty delimiter splits into characters."
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn String String
            -> $ List String
          :tags $ #{} :builtin :internal
          :tests $ []
            %{} 'TestEntry (:name |splits-delimited-text)
              :code $ quote $ assert= ([] |a |b |c) (split |a,b,c |,)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |splits-unicode-characters-on-empty-delimiter)
              :code $ quote $ assert= ([] |a "|中" |b "|文" |c) (split "|a中b文c" |)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |returns-empty-list-for-empty-input)
              :code $ quote $ assert= ([]) (split | |,)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |drops-empty-pieces-between-delimiters)
              :code $ quote $ assert= ([] |a |b) (split |,a,,b, |,)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |splits-astral-characters-on-empty-delimiter)
              :code $ quote $ assert= ([] |a "|😀" |b) (split "|a😀b" |)
              :tags $ #{} :core :unit
        'split-lines $ %{} 'CodeEntry
          :doc "|internal function for splitting lines\nSyntax: (split-lines s)\nParams: s (string)\nReturns: list of strings\nSplits string by newlines into list of lines"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn String
            -> $ List String
          :tags $ #{} :builtin :internal
          :tests $ [] $ %{} 'TestEntry (:name |splits-newlines)
            :code $ quote $ assert= ([] |a |b |c) (split-lines "|a\nb\nc")
            :tags $ #{} :core :unit
        'split-once $ %{} 'CodeEntry
          :doc "|按第一次出现的分隔符 sep 拆分 String，返回 Option<Tuple<String, String>>；未找到 sep 时返回 Option :none，空分隔符会在开头拆分。"
          :code $ quote $ defn split-once (s sep)
            match (str-find-index s sep)
              (:some idx)
                let
                    after-start $ &+ idx $ &str:count sep
                    total $ &str:count s
                  Some $ [] (&str:slice s 0 idx) (&str:slice s after-start total)
              (:none) None
          :examples $ [] $ quote
            assert=
              Some $ [] |key |val=1
              split-once |key=val=1 |=
          :schema $ quote $ Fn String String
            -> $ Option $ Tuple String String
          :tests $ []
            %{} 'TestEntry (:name |splits-first-separator-and-handles-missing)
              :code $ quote $ let
                  hit $ split-once |a=b=c |=
                  miss $ split-once |abc |=
                  empty-sep $ split-once |abc |
                  exact $ split-once |abc |abc
                  uni $ split-once "|😀=中文=x" |=
                assert-type hit $ Option $ Tuple String String
                assert-type miss $ Option $ Tuple String String
                assert=
                  Some $ [] |a |b=c
                  , hit
                assert= None miss
                assert=
                  Some $ [] | |abc
                  , empty-sep
                assert=
                  Some $ [] | |
                  , exact
                assert=
                  Some $ [] "|😀" "|中文=x"
                  , uni
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |supports-string-method-syntax)
              :code $ quote $ let
                  hit $ .split-once |a=b=c |=
                  miss $ .split-once |abc |=
                assert-type hit $ Option $ Tuple String String
                assert-type miss $ Option $ Tuple String String
                assert=
                  Some $ [] |a |b=c
                  , hit
                assert= None miss
              :tags $ #{} :core :unit
        'sqrt $ %{} 'CodeEntry
          :doc "|公开的平方根函数。sqrt n 接收 Number 并返回 Number；保留负数及非有限数的原有语义，不返回 Result 或整数 refinement。"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn Number (-> Number)
          :tags $ #{} :builtin
          :tests $ [] $ %{} 'TestEntry (:name |finds-square-root)
            :code $ quote $ assert= 9 (sqrt 81)
            :tags $ #{} :core :unit
        'starts-with? $ %{} 'CodeEntry
          :doc "|internal function for checking string prefix\nSyntax: (starts-with? s prefix)\nParams: s (string), prefix (string)\nReturns: boolean\nReturns true if string starts with prefix"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn String String (-> Bool)
          :tags $ #{} :builtin :internal
          :tests $ []
            %{} 'TestEntry (:name |checks-prefix)
              :code $ quote $ do
                assert= true $ starts-with? |01234 |01
                assert= false $ starts-with? |01234 |12
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |supports-tag-and-string-prefixes)
              :code $ quote $ do
                assert= true $ starts-with? |01234 |01
                assert= true $ starts-with? (unsafe-coerce :a/b String) (unsafe-coerce :a/ String)
                assert= false $ starts-with? |01234 |12
              :tags $ #{} :core :unit
        'stdin-tty? $ %{} 'CodeEntry (:doc "|返回 stdin 是否连接到交互式终端 (TTY)。")
          :code $ quote $ defn stdin-tty? () (&stdin-tty?)
          :schema $ quote $ Fn (-> Bool) (:features :io)
          :tags $ #{} :core :io :wasi
          :tests $ [] $ %{} 'TestEntry (:name |returns-bool)
            :code $ quote $ assert= true
              bool? $ stdin-tty?
            :tags $ #{} :core :env :unit
        'stdout-tty? $ %{} 'CodeEntry (:doc "|返回 stdout 是否连接到交互式终端 (TTY)。")
          :code $ quote $ defn stdout-tty? () (&stdout-tty?)
          :schema $ quote $ Fn (-> Bool) (:features :io)
          :tags $ #{} :core :io :wasi
          :tests $ [] $ %{} 'TestEntry (:name |returns-bool)
            :code $ quote $ assert= true
              bool? $ stdout-tty?
            :tags $ #{} :core :env :unit
        'str $ %{} 'CodeEntry (:doc "|converts values to string and concatenates them")
          :code $ quote $ defn str (x0 & xs)
            if (&list:empty? xs) (&str x0)
              if
                &= 1 $ &list:count xs
                &str:concat x0 $ &list:nth xs 0
                &str:concat x0 $ str (&list:nth xs 0) & $ &list:rest xs
          :examples $ []
            quote $ assert= |hello $ str |hello
            quote $ assert= |abc $ str |a |b |c
            quote $ assert= |123 $ str 1 2 3
            quote $ assert= "|hello world" $ str |hello "| " |world
          :schema $ quote $ Fn T (& Dynamic) (-> String) (:generics T) (:open :reflect)
          :tests $ []
            %{} 'TestEntry (:name |concats-dynamic-values)
              :code $ quote $ do
                assert= |abc $ str |a |b |c
                assert= |123 $ str 1 2 3
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |single-arg-nil-and-renders-enums)
              :code $ quote $ do
                assert= | $ str nil
                assert= "|(%:: _ :a |世界 \"|海 洋\")" $ str $ :: :a "|世界" "|海 洋"
              :tags $ #{} :core :unit
            %{} 'TestEntry (:expect-trap true) (:name |rejects-nil-in-multi-arg-str)
              :code $ quote $ str |a nil
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |formats-numbers-like-to-string)
              :code $ quote $ do
                assert= |inf $ str $ &/ 1 0
                assert= |-0 $ str $ &* -1 0
                assert= |1000000000000000000000 $ str 1e21
                assert= |0.0000001 $ str 1e-7
              :tags $ #{} :core :unit
            %{} 'TestEntry
              :name |preserves-heterogeneous-variadic-and-generic-first-arg
              :code $ quote $ let
                  prefix-bang $ fn (x)
                    fn-type $ Fn T (-> String) (:generics T)
                    str x |!
                assert-type (str |n= 1 true :ok) String
                assert= |n=1true:ok $ str |n= 1 true :ok
                assert= |42! $ prefix-bang 42
                assert= |:ok! $ prefix-bang :ok
              :tags $ #{} :core :unit
        'str-find-index $ %{} 'CodeEntry
          :doc "|返回首次匹配的 Unicode 标量索引 Option<Number>，可直接用于 .get/.slice；不是 UTF-8 字节或 UTF-16 单元偏移，也不按 grapheme 分组。未找到返回 Option :none，空 pattern 返回 Option :some 0。"
          :code $ quote $ defn str-find-index (text pattern)
            let
                idx $ &str:find-index text pattern
              if (&= idx -1) None $ Some idx
          :examples $ []
            quote $ assert= (Some 1) ("|😀中" .find-index "|中")
            quote $ assert= None $ str-find-index |hello |xyz
            quote $ assert= "|中文" $ "|A😀中文" .slice
              ("|A😀中文" .find-index "|中文") .unwrap
              Some $ "|A😀中文" .len
          :schema $ quote $ Fn String String
            -> $ Option Number
          :tests $ [] $ %{} 'TestEntry (:name |scalar-search-indices)
            :code $ quote $ do
              assert= (Some 1) (|hello .find-index |ell)
              assert= (Some 1) ("|中a" .find-index |a)
              assert= (Some 1) ("|😀a" .find-index |a)
              assert= (Some 2) ("|A😀中文" .find-index "|中文")
              assert= (Some 1) ("|中😀文😀" .find-index "|😀")
              assert= (Some 2) ("|éa" .find-index |a)
              assert= (Some 1) ("|éa" .find-index "|́")
              assert= None $ "|éa" .find-index "|é"
              assert= (Some 0) ("|😀😀" .find-index "|😀")
              assert= (Some 1) (|ababa .find-index |ba)
              assert= None $ "|😀中" .find-index |a
              assert= None $ | .find-index |a
              assert= None $ "|😀" .find-index "|😀中"
              assert= (Some 0) (| .find-index |)
              assert= (Some 0) ("|😀中" .find-index |)
              assert= (Some 1) (str-find-index "|😀a" |a)
              assert= None $ str-find-index "|😀a" |b
              assert= (Some 0) (str-find-index "|😀a" |)
              assert= 1 $ &str:find-index "|😀a" |a
              assert= -1 $ &str:find-index "|😀a" |b
              assert= 0 $ &str:find-index "|😀a" |
              assert= (Some "|中")
                "|A😀中" .get $
                  "|A😀中" .find-index "|中"
                  , .unwrap
              assert= "|中文" $ "|A😀中文" .slice
                ("|A😀中文" .find-index "|中文") .unwrap
                Some $ "|A😀中文" .len
              assert= true $ "|A😀中" .includes? "|😀中"
              assert= false $ "|A😀中" .includes? "|😀文"
              assert= true $ "|A😀中" .includes? |
              assert= 8 $ &str:utf8-byte-count "|A😀中"
              assert= (Some 1)
                .find-index
                  do (println |unicode-search-receiver) "|😀中"
                  do (println |unicode-search-needle) "|中"
            :tags $ #{} :core :unicode :unit
        'str-repeat $ %{} 'CodeEntry (:doc "|将字符串 s 重复拼接 n 次并返回新 String；当 n <= 0 时返回空字符串。")
          :code $ quote $ defn str-repeat (s n0)
            loop
                acc |
                n n0
              fn-type $ Fn String Number $ -> String
              if (&<= n 0) acc $ recur (&str:concat acc s) (&- n 1)
          :examples $ [] $ quote
            assert= |ababab $ str-repeat |ab 3
          :schema $ quote $ Fn String Number (-> String)
          :tests $ []
            %{} 'TestEntry (:name |repeats-string-n-times)
              :code $ quote $ let
                  r3 $ str-repeat |ab 3
                  r0 $ str-repeat |ab 0
                  rneg $ str-repeat |ab -2
                  rempty $ str-repeat | 4
                  runi $ str-repeat "|😀中" 2
                assert-type r3 String
                assert= |ababab r3
                assert= | r0
                assert= | rneg
                assert= | rempty
                assert= "|😀中😀中" runi
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |supports-string-method-syntax)
              :code $ quote $ let
                  res $ .repeat |ab 3
                  empty-res $ .repeat |ab 0
                assert-type res String
                assert-type empty-res String
                assert= |ababab res
                assert= | empty-res
              :tags $ #{} :core :unit
        'str-spaced $ %{} 'CodeEntry
          :doc "|至少传一个值，将非 nil 值转为文本并用空格连接。单个 nil 或全 nil 返回空字符串；空文本保留拼接位置。未知长度 spread 必须先确认非空并显式传入首项。"
          :code $ quote $ defn str-spaced (x0 & xs)
            let
                texts $ &list:map
                  &list:filter (&list:prepend xs x0) non-nil?
                  , &str
              if (&list:empty? texts) | $ &str-spaced true (&list:nth texts 0) & $ &list:rest texts
          :examples $ []
            quote $ assert= "|a b c" $ str-spaced |a |b |c
            quote $ assert= "|1 2 3" $ str-spaced 1 2 3
          :schema $ quote $ Fn T (& Dynamic) (-> String) (:generics T) (:open :reflect)
          :tests $ []
            %{} 'TestEntry (:name |joins-non-nil-values)
              :code $ quote $ assert= "|a c 12" (str-spaced |a nil |c 12)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |heterogeneous-formatting-contract)
              :code $ quote $ do
                assert= |A $ str-spaced |A
                assert= "|A B" $ str-spaced nil |A nil |B
                assert= | $ str-spaced nil nil
                assert= "| B" $ str-spaced | |B
                assert= "|A 12 false" $ str-spaced |A nil 12 false
                assert= | $ str-spaced nil
              :tags $ #{} :core :tail-return-proof :unit
            %{} 'TestEntry
              :name |preserves-generic-first-arg-with-heterogeneous-tail
              :code $ quote $ let
                  with-tail $ fn (x)
                    fn-type $ Fn T (-> String) (:generics T)
                    str-spaced x 1 true :ok
                assert-type (str-spaced |n= 1 true :ok) String
                assert= "|n= 1 true :ok" $ str-spaced |n= 1 true :ok
                assert= "|head 1 true :ok" $ with-tail |head
                assert= "|7 1 true :ok" $ with-tail 7
              :tags $ #{} :core :unit
        'str:chars $ %{} 'CodeEntry
          :doc "|String 的内部方法实现；公开代码使用 .chars。按 Unicode 标量值将 String 拆分为单字符字符串列表 List<String>。"
          :code $ quote $ defn str:chars (s)
            let
                len $ &str:count s
                empty-out $ assert-type ([]) (List String)
              loop
                  idx 0
                  acc empty-out
                fn-type $ Fn Number (List String)
                  -> $ List String
                if (>= idx len) acc $ recur (&+ idx 1)
                  append acc $ &str:slice s idx $ &+ idx 1
          :examples $ [] $ quote
            assert= ([] |a |b |c) (.chars |abc)
          :schema $ quote $ Fn String
            -> $ List String
          :tags $ #{} :internal
          :tests $ [] $ %{} 'TestEntry (:name |splits-string-into-chars-via-string-method)
            :code $ quote $ let
                empty-out $ assert-type ([]) (List String)
                ascii $ .chars |abc
                uni $ .chars "|a😀中"
                empty-res $ .chars |
              assert-type ascii $ List String
              assert-type uni $ List String
              assert= ([] |a |b |c) ascii
              assert= ([] |a "|😀" "|中") uni
              assert= empty-out empty-res
            :tags $ #{} :core :unit
        'str:to-utf8-bytes $ %{} 'CodeEntry
          :doc "|String 的内部方法实现；公开代码使用 .to-utf8-bytes。将 String 按 UTF-8 编码为不可变 Buffer。"
          :code $ quote $ defn str:to-utf8-bytes (s) (&buffer:from-utf8 s)
          :examples $ [] $ quote (.to-utf8-bytes |abc)
          :schema $ quote $ Fn String (-> Buffer)
          :tags $ #{} :internal
          :tests $ [] $ %{} 'TestEntry (:name |encodes-utf8-bytes-and-round-trips)
            :code $ quote $ do
              assert= true $ buffer? $ .to-utf8-bytes |
              assert= :buffer $ &type-of $ .to-utf8-bytes |
              assert= "|(&buffer)" $ .debug $ .to-utf8-bytes |
              assert= (Result :ok |)
                .to-utf8 $ .to-utf8-bytes |
              assert= (&buffer |61 |62 |63) (.to-utf8-bytes |abc)
              assert= (&buffer |61 |62 |63) (str:to-utf8-bytes |abc)
              assert=
                &buffer |e4 |bd |a0 |e5 |a5 |bd |f0 |9f |9a |80
                .to-utf8-bytes "|你好🚀"
              assert= (Result :ok |abc)
                .to-utf8 $ .to-utf8-bytes |abc
              assert= (Result :ok "|你好🚀")
                .to-utf8 $ .to-utf8-bytes "|你好🚀"
            :tags $ #{} :core :unit
        'string? $ %{} 'CodeEntry (:doc "|checks if value is a string")
          :code $ quote &runtime-implementation
          :examples $ []
            quote $ assert= true $ string? |hello
            quote $ assert= false $ string? 123
            quote $ assert= false $ string? :keyword
          :schema $ quote $ Fn T (-> Bool) (:generics T) (:guard String)
          :tags $ #{} :builtin :dynamic :internal
        'strip-prefix $ %{} 'CodeEntry
          :doc "|removes prefix from string if it starts with that prefix, returns original string otherwise"
          :code $ quote $ defn strip-prefix (s piece)
            if (starts-with? s piece)
              &str:slice s $ &str:count piece
              , s
          :examples $ []
            quote $ assert= "| world" $ strip-prefix "|hello world" |hello
            quote $ assert= |abc $ strip-prefix |prefix-abc |prefix-
            quote $ assert= |hello $ strip-prefix |hello |xyz
          :schema $ quote $ Fn String String (-> String)
          :tests $ [] $ %{} 'TestEntry (:name |removes-only-matching-prefix)
            :code $ quote $ do
              assert= |abc $ strip-prefix |ababc |ab
              assert= |0abc $ strip-prefix |0abc |ab
            :tags $ #{} :core :unit
        'strip-suffix $ %{} 'CodeEntry
          :doc "|removes suffix from string if it ends with that suffix, returns original string otherwise"
          :code $ quote $ defn strip-suffix (s piece)
            if (ends-with? s piece)
              &str:slice s 0 $ &- (&str:count s) (&str:count piece)
              , s
          :examples $ []
            quote $ assert= |hello $ strip-suffix "|hello world" "| world"
            quote $ assert= |abc $ strip-suffix |abc-suffix |-suffix
            quote $ assert= |hello $ strip-suffix |hello |xyz
          :schema $ quote $ Fn String String (-> String)
          :tests $ [] $ %{} 'TestEntry (:name |removes-only-matching-suffix)
            :code $ quote $ do
              assert= |aba $ strip-suffix |ababc |bc
              assert= |abc0 $ strip-suffix |abc0 |bc
            :tags $ #{} :core :unit
        'struct-def? $ %{} 'CodeEntry
          :doc "|Predicate that checks whether a value is a struct definition."
          :code $ quote $ defn struct-def? (x)
            &= (&type-of x) :struct-def
          :examples $ []
            quote $ assert= true $ struct-def?
              defstruct Person $ :name String
            quote $ assert= false $ struct-def?
              %{} _ $ :x 1
          :schema $ quote $ Fn T (-> Bool) (:generics T) (:guard StructDef)
          :tags $ #{} :dynamic
        'struct-definition $ %{} 'CodeEntry (:doc "|Return Option<StructDef> for a struct value.")
          :code $ quote $ defn struct-definition (value) (&struct:definition value)
          :examples $ [] $ quote
            let
                User $ defstruct User $ :name String
                user $ User :name |Ada
              assert= (Some User) (struct-definition user)
          :schema $ quote $ Fn Struct
            -> $ Option StructDef
        'struct-match $ %{} 'CodeEntry
          :doc "|按 StructDef 模式匹配结构体。分支写作 `Type binding $ body`，兜底写作 `_ binding $ body`；多条 body 表达式可直接缩进。不要使用 Enum 的 `(Type binding)` 模式。被匹配值只求值一次，binding 保留原结构体对象。"
          :code $ quote $ defmacro struct-match (value & body)
            if (&list:empty? body) (raise "|struct-match expected patterns for matching")
              if (list? value)
                &let
                  v# $ gensym |v
                  quasiquote $ &let (~v# ~value)
                    &assert-then "|expected struct value to match" (&struct? ~v#) (&struct-match-internal ~v# ~@body)
                quasiquote $ &assert-then "|expected struct value to match" (&struct? ~value) (&struct-match-internal ~value ~@body)
          :schema $ quote $ Macro (Expr A) (& SyntaxList)
            -> $ Expr T
            :generics A T
          :tags $ #{} :dynamic :macro
          :tests $ []
            %{} 'TestEntry
              :name |checked-dynamic-input-preserves-nominal-identity
              :code $ quote $ let
                  read $ fn (value)
                    fn-type $ Fn Dynamic $ -> calcit.core/FsPath
                    struct-match value
                      FsPath current
                        assert= |fixture $ :value current
                        , current
                      _ other $ raise |Wrong-struct
                  expected $ fs:path |fixture
                assert= true $ identical? expected $ read expected
              :tags $ #{} :core :struct-match-guard :unit
            %{} 'TestEntry (:name |evaluates-subject-once-and-keeps-body-errors)
              :code $ quote $ let
                  Entry $ defstruct Entry $ :value Number
                  expected $ Entry :value 7
                  counter $ ref 0
                  result $ struct-match
                    do
                      reset! counter $ &+ (deref counter) 1
                      , expected
                    Entry current current
                    _ other $ raise |Wrong-struct
                assert= 1 $ deref counter
                assert= true $ identical? expected result
                assert= |Body-failed $ try
                  struct-match expected
                    Entry current $ raise |Body-failed
                    _ other $ raise |Wrong-struct
                  fn (message) message
              :tags $ #{} :core :struct-match-guard :unit
            %{} 'TestEntry
              :name |rejects-invalid-input-with-original-failure-text
              :code $ quote $ let
                  read $ fn (value)
                    fn-type $ Fn Dynamic $ -> calcit.core/FsPath
                    struct-match value (FsPath current current)
                      _ other $ raise |Wrong-struct
                assert= "|expected struct value to match (&struct? value)" $ try (read |not-a-struct)
                  fn (message) message
                assert= |Wrong-struct $ try
                  read $ %{} _ $ :value 7
                  fn (message) message
              :tags $ #{} :core :struct-match-guard :unit
            %{} 'TestEntry
              :name |wildcard-binds-original-value-with-multiple-expressions
              :code $ quote $ let
                  expected $ fs:path |fixture
                  result $ struct-match expected $ _ current
                    assert= |fixture $ :value current
                    , current
                assert= true $ identical? expected result
              :tags $ #{} :core :struct-match-guard :unit
        'struct-with $ %{} 'CodeEntry
          :doc "|Construct a new struct value by replacing declared fields."
          :code $ quote $ defmacro struct-with (struct_value & pairs) (; "check if args are in pairs")
            if
              not $ and (list? pairs)
                internal/&iter-list-every? pairs $ fn (xs)
                  and (list? xs)
                    &= 2 $ count xs
              raise $ str-spaced "|struct-with expects a list of pairs (each with exactly two elements), got:" pairs
            ; "|call &struct:with"
            quasiquote $ &struct:with ~struct_value $ ~@ (&list:concat & pairs)
          :schema $ quote $ Macro (Expr Struct) (& SyntaxList)
            -> $ Expr Struct
          :tags $ #{} :macro
        'subset? $ %{} 'CodeEntry
          :doc "|判断 Set<T> xs 是否为 Set<T> ys 的子集（xs 中的每个元素都包含在 ys 中）；空集是任意同类型集合的子集。"
          :code $ quote $ defn subset? (xs ys)
            if
              > (&set:count xs) (&set:count ys)
              , false $ loop
                  items $ &set:to-list xs
                fn-type $ Fn (List T) (-> Bool)
                if (&list:empty? items) true $ if
                  &set:includes? ys $ &list:nth items 0
                  recur $ &list:rest items
                  , false
          :examples $ [] $ quote
            do
              assert= true $ subset? (#{} 1 2) (#{} 1 2 3)
              assert= false $ subset? (#{} 1 4) (#{} 1 2 3)
          :schema $ quote $ Fn (Set T) (Set T) (-> Bool) (:generics T)
          :tests $ []
            %{} 'TestEntry (:name |checks-set-inclusion-and-empty-cases)
              :code $ quote $ let
                  empty-set $ assert-type (#{}) (Set Number)
                  small $ #{} 1 2
                  large $ #{} 1 2 3
                  disjoint $ #{} 4 5
                  r1 $ subset? small large
                  r2 $ subset? large small
                  r3 $ subset? small small
                  r4 $ subset? empty-set large
                  r5 $ subset? empty-set empty-set
                  r6 $ subset? small disjoint
                assert-type r1 Bool
                assert= true r1
                assert= false r2
                assert= true r3
                assert= true r4
                assert= true r5
                assert= false r6
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |supports-set-method-syntax)
              :code $ quote $ let
                  small $ #{} 1 2
                  big $ #{} 1 2 3
                  res-t $ .subset? small big
                  res-f $ .subset? big small
                assert-type res-t Bool
                assert-type res-f Bool
                assert= true res-t
                assert= false res-f
              :tags $ #{} :core :unit
        'superset? $ %{} 'CodeEntry
          :doc "|判断 Set<T> xs 是否为 Set<T> ys 的超集（ys 中的每个元素都包含在 xs 中）；任意集合都是空集的超集。"
          :code $ quote $ defn superset? (xs ys) (subset? ys xs)
          :examples $ [] $ quote
            superset? (#{} 1 2 3) (#{} 1 2)
          :schema $ quote $ Fn (Set T) (Set T) (-> Bool) (:generics T)
          :tests $ [] $ %{} 'TestEntry (:name |checks-superset-relation-and-method-syntax)
            :code $ quote $ let
                big $ #{} 1 2 3
                small $ #{} 1 2
                other $ #{} 1 4
                empty-s $ assert-type (#{}) (Set Number)
                res-fn $ superset? big small
                res-method $ .superset? big small
              assert-type res-fn Bool
              assert-type res-method Bool
              assert= true res-fn
              assert= true res-method
              assert= true $ .superset? big big
              assert= true $ .superset? big empty-s
              assert= true $ .superset? empty-s empty-s
              assert= false $ .superset? small big
              assert= false $ .superset? big other
              assert= false $ .superset? empty-s small
            :tags $ #{} :core :unit
        'swap! $ %{} 'CodeEntry
          :doc "|Atomically updates a reference by applying a function to its current value and storing the result."
          :code $ quote $ defmacro swap! (a f & args)
            quasiquote $ reset! ~a $ ~f (&atom:deref ~a) ~@args
          :examples $ []
            quote $ let
                counter $ ref 0
              swap! counter inc
              assert= 1 @counter
            quote $ let
                state $ ref 1
              swap! state + 2
              assert= 3 @state
          :schema $ quote $ Macro
            Expr $ Ref T
            Expr Fn
            & Syntax
            -> $ Expr T
            :generics T
          :tags $ #{} :macro :state
          :tests $ []
            %{} 'TestEntry (:name |expanded-result-is-the-assigned-value)
              :code $ quote $ let
                  source $ ref 1
                assert= 2 $ swap! source inc
                assert= 2 $ deref source
              :tags $ #{} :core :reset-proof :types :unit
            %{} 'TestEntry (:name |preserves-typed-ref-with-extra-args)
              :code $ quote $ let
                  counter $ ref 10
                  updated $ swap! counter + 5 7
                assert-type updated Number
                assert= 22 updated
                assert= 22 $ deref counter
              :tags $ #{} :core :reset-proof :types :unit
        'symbol? $ %{} 'CodeEntry
          :doc "|Predicate that checks whether a value is a symbol literal (as opposed to strings, keywords, or other data)."
          :code $ quote &runtime-implementation
          :examples $ []
            quote $ assert= true $ symbol? (quote item)
            quote $ assert= false $ symbol? |text
          :schema $ quote $ Fn T (-> Bool) (:generics T) (:guard Symbol)
          :tags $ #{} :builtin :dynamic :internal
        'symmetric-difference $ %{} 'CodeEntry
          :doc "|返回两个 Set<T> 的对称差（仅出现在 xs 或仅出现在 ys 中的元素集合），不修改原集合。"
          :code $ quote $ defn symmetric-difference (xs ys)
            &union (&difference xs ys) (&difference ys xs)
          :examples $ [] $ quote
            symmetric-difference (#{} 1 2 3) (#{} 2 3 4)
          :schema $ quote $ Fn (Set T) (Set T)
            -> $ Set T
            :generics T
          :tests $ [] $ %{} 'TestEntry (:name |computes-symmetric-difference-and-method-syntax)
            :code $ quote $ let
                a $ #{} 1 2 3
                b $ #{} 2 3 4
                empty-s $ assert-type (#{}) (Set Number)
                res-fn $ symmetric-difference a b
                res-method $ .symmetric-difference a b
              assert-type res-fn $ Set Number
              assert-type res-method $ Set Number
              assert= (#{} 1 4) res-fn
              assert= (#{} 1 4) res-method
              assert= empty-s $ .symmetric-difference a a
              assert= a $ .symmetric-difference a empty-s
              assert= b $ .symmetric-difference empty-s b
              assert= (#{} 1 2 3 4)
                .symmetric-difference (#{} 1 2) (#{} 3 4)
              assert= (#{} 1 2 3) a
              assert= (#{} 2 3 4) b
            :tags $ #{} :core :unit
        'syntax? $ %{} 'CodeEntry (:doc "|detecting syntax element")
          :code $ quote $ defn syntax? (x)
            &= (&type-of x) :syntax
          :schema $ quote $ Fn T (-> Bool) (:generics T)
        'tag? $ %{} 'CodeEntry (:doc "|Check if a value is a tag (keyword)")
          :code $ quote &runtime-implementation
          :examples $ []
            quote $ assert= true $ tag? :keyword
            quote $ assert= false $ tag? |string
            quote $ assert= false $ tag? 123
          :schema $ quote $ Fn T (-> Bool) (:generics T) (:guard Tag)
          :tags $ #{} :builtin :dynamic :internal
        'take $ %{} 'CodeEntry (:doc "|Take the first n elements from a list")
          :code $ quote $ defn take (xs n)
            if
              >= n $ &list:count xs
              , xs $ slice xs 0 $ Some n
          :examples $ []
            quote $ assert= ([] 1 2)
              take ([] 1 2 3 4) 2
            quote $ assert= ([] 1 2 3)
              take ([] 1 2 3) 5
          :schema $ quote $ Fn (List T) Number
            -> $ List T
            :generics T
          :tests $ [] $ %{} 'TestEntry (:name |takes-list-prefix)
            :code $ quote $ assert= ([] 0 1 2 3)
              take (range 10) 4
            :tags $ #{} :core :unit
        'take-last $ %{} 'CodeEntry
          :code $ quote $ defn take-last (xs n)
            if
              >= n $ &list:count xs
              , xs $ slice xs
                - (&list:count xs) n
                Some $ &list:count xs
          :schema $ quote $ Fn (List T) Number
            -> $ List T
            :generics T
          :tests $ [] $ %{} 'TestEntry (:name |takes-list-suffix)
            :code $ quote $ do
              assert= ([] 6 7 8 9)
                take-last (range 10) 4
              assert= ([] 0 1 2)
                take-last (range 3) 4
            :tags $ #{} :core :unit
        'take-while $ %{} 'CodeEntry
          :doc "|从 List<T> 开头依次保留满足谓词 pred 的元素，遇到第一个不满足的元素即短路停止并返回前缀新 List<T>。"
          :code $ quote $ defn take-while (xs0 pred)
            loop
                acc $ []
                xs xs0
              fn-type $ Fn (List T) (List T)
                -> $ List T
              if (&list:empty? xs) acc $ let
                  item $ &list:nth xs 0
                if (pred item)
                  recur (append acc item) (&list:rest xs)
                  , acc
          :examples $ [] $ quote
            assert= ([] 1 2)
              take-while ([] 1 2 3 1)
                fn (x) (< x 3)
          :schema $ quote $ Fn (List T)
            Fn T (-> Bool) (:features :pass)
            -> $ List T
            :generics T
          :tests $ []
            %{} 'TestEntry (:name |takes-prefix-while-predicate-holds)
              :code $ quote $ let
                  prefix $ take-while ([] 1 2 3 4 5)
                    fn (x)
                      if (= x 4) (raise |take-while-must-short-circuit) (< x 3)
                  all-taken $ take-while ([] 1 2 3)
                    fn (x) (< x 10)
                  none-taken $ take-while ([] 5 1 2)
                    fn (x) (< x 3)
                  empty-res $ take-while
                    assert-type ([]) (List Number)
                    fn (_x) (raise |empty-take-while) true
                assert-type prefix $ List Number
                assert= ([] 1 2) prefix
                assert= ([] 1 2 3) all-taken
                assert= ([]) none-taken
                assert= ([]) empty-res
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |supports-list-method-syntax)
              :code $ quote $ let
                  xs $ [] 1 2 3 4 1 2
                  res $ .take-while xs $ fn (x) (< x 4)
                assert-type res $ List Number
                assert= ([] 1 2 3) res
              :tags $ #{} :core :unit
        'thread-step? $ %{} 'CodeEntry
          :doc "|Check whether a value is a valid thread-macro step form"
          :code $ quote $ defn thread-step? (x)
            or (symbol? x) (tag? x)
              = (&type-of x) :method
              = (&type-of x) :fn
          :schema $ quote $ Fn T (-> Bool) (:generics T)
        'to-js-dict $ %{} 'CodeEntry
          :doc "|Compile-time typed JavaScript plain-object dictionary encoder inside a `:js-ffi` adapter. Accepts a closed nominal `defstruct` and emits monomorphic inline JS object construction with kebab-case -> camelCase keys, omitting `Option` fields on `:none`, converting `List<U>` to native JS `Array`, passing `defexternal`/`JsObject`/`JsCallable` through zero-copy, and invoking `.to-js-scalar` on `JsDictScalar` implementors. Rejects `Dynamic`, `Fn`, `Map`, `Set`, and non-`JsDictScalar` enums at compile time. Syntax: (to-js-dict value). Unavailable on Native, WASM/WASI, and `--static-core`."
          :code $ quote &runtime-implementation
          :examples $ [] $ quote (; to-js-dict desc)
          :schema $ quote $ Fn T (-> JsObject) (:generics T) (:features :js-ffi)
          :tags $ #{} :builtin :interop :js-ffi :syntax
        'to-lispy-string $ %{} 'CodeEntry
          :doc "|输出 Calcit 值的诊断表示，列表保留 [] 构造形态，例如 ([] 1 |a) 显示为 ([] 1 |a)。它不是源码 Lisp 格式化、Cirru EDN 序列化或 ToString 标量转换；不要与 format-to-lisp 自动互换。"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn T (-> String) (:generics T)
          :tags $ #{} :builtin :internal
          :tests $ [] $ %{} 'TestEntry (:name |distinguishes-display-from-lisp-format)
            :code $ quote $ do
              assert= "|(1 |a)" $ format-to-lisp $ [] 1 |a
              assert= "|([] 1 |a)" $ to-lispy-string $ [] 1 |a
              assert= "|(+ 1 2)" $ format-to-lisp $ quote (+ 1 2)
              assert= "|([] '+ 1 2)" $ to-lispy-string $ quote (+ 1 2)
            :tags $ #{} :core :unit
        'to-pairs $ %{} 'CodeEntry
          :doc "|把 Map 转为无序的 Set，每个条目是 `Tuple K V`：运行时是包含键和值的两个元素的 List，类型上分别保留键和值的类型。与 Map.to-list 不同，外层是 Set。可通过 .to-pairs 调用，再用集合方法操作；返回值不是 Enum。"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn (Map K V)
            -> $ Set $ Tuple K V
            :generics K V
          :tags $ #{} :builtin :internal
          :tests $ []
            %{} 'TestEntry (:name |returns-unordered-entry-set)
              :code $ quote $ assert=
                #{} ([] :a 1) ([] :b 2)
                to-pairs $ &{} :a 1 :b 2
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |exposes-list-shaped-entries)
              :code $ quote $ let
                  ps $ to-pairs $ &{} :a 1 :b 2
                assert-type ps $ Set $ Tuple Tag Number
                assert= 2 $ .len ps
                assert= 2 $ .len $ .unwrap
                  .first $ .to-list ps
              :tags $ #{} :core :unit
        'to-string $ %{} 'CodeEntry
          :doc "|将实现 ToString 的值转换为文本。标量转换不等同于 Show 的用户展示或 Debug 的诊断表示；没有实现的集合、名义值与开放 Dynamic 不能直接调用。"
          :code $ quote $ defn to-string (value) (.to-string value)
          :schema $ quote $ Fn T (-> String) (:generics T)
            :where $ T ToString
          :tests $ []
            %{} 'TestEntry (:name |converts-number-and-string)
              :code $ quote $ do
                assert-type (to-string 42) String
                assert= |42 $ to-string 42
                assert= |hello $ to-string |hello
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |formats-number-boundaries)
              :code $ quote $ do
                assert= |0.0000001 $ to-string 0.0000001
                assert= |-0.0000001 $ to-string -0.0000001
                assert= |1000000000000000000000 $ to-string 1000000000000000000000
                assert= |-0 $ to-string -0
                assert= |inf $ to-string 1e309
                assert= |-inf $ to-string -1e309
                assert= |NaN $ to-string nan
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |shortest-decimal-ties)
              :code $ quote $ do
                assert= |864310392341871.2 $ to-string 864310392341871.2
                assert= |-993946982230940.2 $ to-string -993946982230940.2
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |converts-finite-scalars)
              :code $ quote $ do
                assert= |false $ to-string false
                assert= |true $ to-string true
                assert= |ready $ to-string :ready
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |supports-generic-bound)
              :code $ quote $ let
                  convert $ fn (x)
                    fn-type $ Fn T (-> String) (:generics T)
                      :where $ T ToString
                    to-string x
                assert= |42 $ convert 42
                assert= |ready $ convert :ready
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |scalar-method-contract)
              :code $ quote $ do
                assert= |hello $ |hello .to-string
                assert= |42 $ 42 .to-string
                assert= |true $ true .to-string
                assert= |ready $ :ready .to-string
                assert-type (|hello .to-string) String
                assert-type (42 .to-string) String
                assert-type (true .to-string) String
                assert-type (:ready .to-string) String
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |wasm-scalar-method-contract)
              :code $ quote $ do
                assert= |hello $ |hello .to-string
                assert= |0.5 $ 0.5 .to-string
                assert= |false $ false .to-string
                assert= |ready $ :ready .to-string
                assert-type (|hello .to-string) String
                assert-type (0.5 .to-string) String
                assert-type (false .to-string) String
                assert-type (:ready .to-string) String
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |map-entry-tag-method-contract)
              :code $ quote $ do
                &doseq
                  entry $ map-entries $ {} (:className |circle-button)
                  let
                      typed $ assert-type entry $ MapEntry Tag String
                    assert= |className $
                      :key typed
                      , .to-string
                    assert= |circle-button $ :value typed
                &doseq
                  entry $ map-entries $ {}
                    :pointerdown $ fn ()
                      fn-type $ Fn $ -> Unit
                      , &unit
                  let
                      typed $ assert-type entry $ MapEntry Tag
                        Fn $ -> Unit
                    assert= |pointerdown $
                      :key typed
                      , .to-string
                    assert= &unit $
                      :value typed
                let
                    name $ fn (key)
                      fn-type $ Fn Tag $ -> String
                      key .to-string
                  assert= |className $ name :className
              :tags $ #{} :core :unit
        'to-symbol $ %{} 'CodeEntry
          :doc "|将 String 转为 Symbol；严格类型调用只接受 String，成功返回 Symbol。旧 turn-symbol 留作内部兼容入口。"
          :code $ quote $ defn to-symbol (source) (turn-symbol source)
          :schema $ quote $ Fn String (-> Symbol)
          :tests $ [] $ %{} 'TestEntry (:name |converts-string-to-symbol)
            :code $ quote $ do
              assert-type (to-symbol |ready) Symbol
              assert= |ready $ to-string $ to-symbol |ready
              assert= |ready $
                to-symbol |ready
                , .to-string
              assert-type
                  to-symbol |ready
                  , .to-string
                , String
            :tags $ #{} :core :unit
        'to-tag $ %{} 'CodeEntry
          :doc "|将 String 转为 Tag；不接受集合或隐式 Symbol/Tag 归一化。旧公开 `turn-tag` 已在 0.62.0 移除（core 内部宏使用 `&turn-tag`）。"
          :code $ quote $ defn to-tag (source) (&turn-tag source)
          :examples $ []
            quote $ assert= :hello $ to-tag |hello
            quote $ assert= :my-key $ to-tag |my-key
          :schema $ quote $ Fn String (-> Tag)
          :tags $ #{} :dynamic
          :tests $ [] $ %{} 'TestEntry (:name |converts-string-to-tag)
            :code $ quote $ do
              assert-type (to-tag |ready) Tag
              assert= :ready $ to-tag |ready
            :tags $ #{} :core :unit
        'todo! $ %{} 'CodeEntry (:doc "|标记尚未实现的代码。可省略说明或提供字符串，执行时总是失败，预处理会报告 E_TODO。")
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn String (-> Never)
          :tags $ #{} :builtin :control :internal
        'trim $ %{} 'CodeEntry
          :doc "|internal function for trimming strings\nSyntax: (trim s)\nParams: s (string)\nReturns: string\nRemoves whitespace from beginning and end of string"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn String String (-> String)
          :tags $ #{} :builtin :internal
          :tests $ []
            %{} 'TestEntry (:name |trims-whitespace-or-custom-chars)
              :code $ quote $ do
                assert= | $ trim "|    "
                assert= |1 $ trim "|  1  "
                assert= |1 $ trim "|\n1\n"
                assert= | $ trim |______ |_
                assert= |1 $ trim |__1__ |_
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |trims-leading-space-from-string)
              :code $ quote $ assert= "|ab cd" (trim "| ab cd")
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |optional-builtin-unary-callback)
              :code $ quote $ do
                assert= ([] |first |second)
                  map ([] "| first " "| second ") trim
                assert= |first $ trim |__first__ |_
              :tags $ #{} :core :optional-callable :unit
            %{} 'TestEntry (:name |trims-unicode-single-scalar-pattern)
              :code $ quote $ do
                assert= |a $ trim "|ééaéé" "|é"
                assert= | $ trim "|éé" "|é"
                assert= |a $ trim "|😀😀a😀" "|😀"
                assert= | $ trim "|😀😀" "|😀"
                assert= |b $ trim |aabaa |a
                assert= | $ trim |aaa |a
              :tags $ #{} :core :unicode :unit
            %{} 'TestEntry (:expect-trap true) (:name |rejects-multi-scalar-trim-pattern)
              :code $ quote $ trim |abc |ab
              :tags $ #{} :core :unicode :unit
        'try $ %{} 'CodeEntry
          :doc "|[Deprecated] Evaluate body and return its value on success. On failure, evaluate handler-fn and call it with the error message String. Prefer `Result` with `match` / `let?` in portable Calcit code, or `(try-js body)` inside `:features :js-ffi` adapters for JavaScript host exceptions. Syntax: (try body handler-fn). The handler is a one-argument function, not a (catch ...) form."
          :code $ quote &runtime-implementation
          :examples $ [] $ quote
            assert= |boom $ try (raise |boom)
              fn (message) message
          :schema $ quote $ Fn T
            Fn String $ -> T
            -> T
            :generics T
          :tags $ #{} :builtin :control :deprecated :dynamic :internal :syntax
          :tests $ []
            %{} 'TestEntry (:name |returns-body-on-success)
              :code $ quote $ assert= 3
                try (+ 1 2)
                  fn (message) 0
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |passes-error-message-to-handler)
              :code $ quote $ assert= |boom
                try (raise |boom)
                  fn (message) message
              :tags $ #{} :core :unit
        'try-decode-map-as $ %{} 'CodeEntry
          :doc "|Decode an evaluated Calcit value into a compile-time-derived type and return Result<T,String>. Runtime shape failures become :err with a structural path; invalid TypeExpr decoder derivation and already-nominal Struct inputs remain compile-time errors. Syntax: (try-decode-map-as value TypeExpr). Native and JavaScript accept open host/wire inputs; Perceus WASM/WASI enforces closed `JsonValue`, `EdnValue`, `Map`, or `List` wire inputs with full static closure."
          :code $ quote $ def try-decode-map-as &runtime-implementation
          :examples $ []
            quote $ try-decode-map-as 1 'Number
            quote $ try-decode-map-as |bad 'Number
            quote $ match (try-decode-map-as |bad 'Number)
              (:err message)
                assert= true $ string? message
              (:ok _) false
          :schema $ quote $ Fn Dynamic Syntax
            -> $ Result T String
            :generics T
            :open :decode
          :tags $ #{} :builtin :data :syntax
          :tests $ []
            %{} 'TestEntry (:name |result-contract)
              :code $ quote $ do
                assert= true $ result:ok? $ try-decode-map-as 1 'Number
                assert= true $ result:err? $ try-decode-map-as |bad 'Number
                assert-type (try-decode-map-as 1 'Number) (Result Number String)
              :tags $ #{} :unit
            %{} 'TestEntry (:name |parsed-open-value-deep-success)
              :code $ quote $ match (edn:parse "|[] ([] 1 2)")
                (:ok value)
                  assert=
                    Result :ok $ [] $ [] 1 2
                    try-decode-map-as value $ List $ List Number
                (:err message) (raise message)
              :tags $ #{} :parse-boundary :unit
            %{} 'TestEntry (:name |parsed-open-value-deep-rejection)
              :code $ quote $ match (edn:parse "|[] ([] 1 |bad)")
                (:ok value)
                  match
                    try-decode-map-as value $ List $ List Number
                    (:err message)
                      assert= true $ message .includes? |[0][1]
                    (:ok _) (raise "|parsing does not validate nested payload types")
                (:err message) (raise message)
              :tags $ #{} :parse-boundary :unit
            %{} 'TestEntry (:name |decodes-bare-compound-type)
              :code $ quote $ do
                assert= true $ result:ok? $ try-decode-map-as ([] |abc) (List String)
                assert= true $ result:err? $ try-decode-map-as ([] 1 |wrong) (List Number)
              :tags $ #{} :unit
            %{} 'TestEntry (:name |decoded-ref-keeps-original-alias-open)
              :code $ quote $ let
                  xs $ assert-type ([] 1 |x) (List Dynamic)
                  idx $ if (= 1 1) 0 1
                  original $ ref $ &list:nth xs idx
                  alias original
                match
                  try-decode-map-as original $ Ref Number
                  (:ok decoded)
                    do
                      assert-type decoded $ Ref Number
                      reset! alias |bad
                      assert= 1 $ deref decoded
                      assert= |bad $ deref original
                      reset! decoded 2
                      assert= |bad $ deref alias
                      assert= 2 $ deref decoded
                  (:err message) (raise message)
              :tags $ #{} :ref-alias-boundary :unit
            %{} 'TestEntry (:name |rejected-ref-decode-preserves-original)
              :code $ quote $ let
                  xs $ assert-type ([] |bad 1) (List Dynamic)
                  idx $ if (= 1 1) 0 1
                  original $ ref $ &list:nth xs idx
                  alias original
                match
                  try-decode-map-as original $ Ref Number
                  (:err message)
                    do
                      assert= true $ .includes? message |.value
                      assert= |bad $ deref original
                      assert= |bad $ deref alias
                  (:ok _) (raise "|invalid ref payload was accepted")
              :tags $ #{} :ref-alias-boundary :unit
            %{} 'TestEntry (:name |nested-list-and-error-path)
              :code $ quote $ do
                assert=
                  Result :ok $ [] $ [] 1 2
                  try-decode-map-as
                    [] $ [] 1 2
                    List $ List Number
                match
                  try-decode-map-as
                    [] $ [] 1 |bad
                    List $ List Number
                  (:err message)
                    assert= true $ message .includes? |[0][1]
                  (:ok _) (raise "|expected nested element failure")
              :tags $ #{} :unit
            %{} 'TestEntry
              :name |error-paths-set-collision-and-heap-address-number
              :code $ quote $ do
                assert= 16392 $ decode-map-as 16392 'Number
                match
                  try-decode-map-as ([] |ok |bad) (Tuple String Number)
                  (:err message)
                    assert= true $ message .includes? |$[1]
                  (:ok _) (raise "|expected tuple slot path error")
                match
                  try-decode-map-as
                    {} $ :k $ [] 128
                    Map Tag $ List Int8
                  (:err message)
                    assert= true $ message .includes? |$.value[0]
                  (:ok _) (raise "|expected map value path error")
                assert= true $ result:err? $ try-decode-map-as
                  #{} 7 $ Some 7
                  Set $ Option Number
              :tags $ #{} :unit
            %{} 'TestEntry (:name |list-identity-after-validation)
              :code $ quote $ let
                  original $ [] 1 2
                match
                  try-decode-map-as original $ List Number
                  (:ok decoded)
                    assert= true $ identical? original decoded
                  (:err message) (raise message)
                match
                  try-decode-map-as original $ List $ Option Number
                  (:ok converted)
                    do
                      assert= false $ identical? original converted
                      assert=
                        [] (Some 1) (Some 2)
                        , converted
                  (:err message) (raise message)
              :tags $ #{} :list-identity :unit
            %{} 'TestEntry (:name |preserves-unchanged-open-map-identity)
              :code $ quote $ let
                  original $ {} $ :key 1
                match
                  try-decode-map-as original $ Map Dynamic Dynamic
                  (:ok decoded)
                    do
                      assert= true $ = original decoded
                      assert= true $ identical? original decoded
                  (:err msg) (raise msg)
              :tags $ #{} :core :types :unit
            %{} 'TestEntry (:name |stage22-closed-roundtrip-and-error-branches)
              :code $ quote $ let
                  meta $ RuntimeMapMeta :kind :nested
                  entry-some $ MapEntry :key |k :value $ Some meta
                  entry-none $ MapEntry :key |k :value None
                  empty-tag-map $ dissoc
                    {} $ :kind :ok
                    , :kind
                  wrong-field-type $ {} $ :kind 123
                  extra-field $ {} (:kind :ok) (:extra :bad)
                assert= (Result :ok meta)
                  try-decode-map-as (encode-map-as meta RuntimeMapMeta) RuntimeMapMeta
                assert= (Result :ok entry-some)
                  try-decode-map-as
                    encode-map-as entry-some $ MapEntry String $ Option RuntimeMapMeta
                    MapEntry String $ Option RuntimeMapMeta
                assert= (Result :ok entry-none)
                  try-decode-map-as
                    encode-map-as entry-none $ MapEntry String $ Option RuntimeMapMeta
                    MapEntry String $ Option RuntimeMapMeta
                assert= true $ .err? $ try-decode-map-as |bad Number
                match
                  try-decode-map-as
                    [] $ [] |bad
                    List $ List Number
                  (:err msg)
                    assert= true $ .includes? msg |[0][0]
                  (:ok _) (raise "|expected nested list mismatch")
                assert= true $ .err? $ try-decode-map-as
                  {} $ |k |bad
                  Map String Number
                assert= true $ .err? $ try-decode-map-as empty-tag-map RuntimeMapMeta
                assert= true $ .err? $ try-decode-map-as wrong-field-type RuntimeMapMeta
                assert= true $ .err? $ try-decode-map-as extra-field RuntimeMapMeta
              :tags $ #{} :core :stage22 :unit
            %{} 'TestEntry
              :name |parameterized-runtime-map-response-edn-and-errors
              :code $ quote $ let
                  meta $ RuntimeMapMeta :kind :nested
                  payload $ {} (1 |int-key) (:tag-val :ok)
                    :sym-val $ quote foo
                    :set-val $ #{} :a 2
                    :nil-val nil
                  raw $ {} (:code 200) (:message |ok) (:body payload)
                    :meta $ {} $ :kind :nested
                  decoded $ try-decode-map-as raw $ RuntimeMapResponse EdnValue
                  bad-code $ {} (:code |bad) (:body nil)
                  bad-fn $ {} (:code 200) (:body inc)
                  bad-struct $ {} (:code 200) (:body meta)
                assert-type decoded $ Result (RuntimeMapResponse EdnValue) String
                match decoded
                  (:ok resp)
                    do
                      assert= 200 $ :code resp
                      assert= (Some |ok) (:message resp)
                      assert= (Some meta) (:meta resp)
                      match (:body resp)
                        (:map m)
                          do
                            assert=
                              Some $ EdnValue :string |int-key
                              get m $ EdnValue :number 1
                            assert=
                              Some $ EdnValue :tag |ok
                              get m $ EdnValue :tag |tag-val
                            assert=
                              Some $ EdnValue :symbol |foo
                              get m $ EdnValue :tag |sym-val
                            assert=
                              Some $ EdnValue :set $ #{} (EdnValue :tag |a) (EdnValue :number 2)
                              get m $ EdnValue :tag |set-val
                            assert=
                              Some $ EdnValue :nil
                              get m $ EdnValue :tag |nil-val
                        _ $ raise "|expected EdnValue :map"
                  (:err msg) (raise msg)
                match
                  try-decode-map-as bad-code $ RuntimeMapResponse EdnValue
                  (:err msg)
                    assert= true $ .includes? msg |$.code
                  (:ok _) (raise "|expected invalid code to fail")
                match
                  try-decode-map-as bad-fn $ RuntimeMapResponse EdnValue
                  (:err msg)
                    assert= true $ .includes? msg |$.body
                  (:ok _) (raise "|expected non-serializable fn to fail")
                match
                  try-decode-map-as bad-struct $ RuntimeMapResponse EdnValue
                  (:err msg)
                    assert= true $ .includes? msg |$.body
                  (:ok _) (raise "|expected non-serializable struct to fail")
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |decodes-closed-json-and-edn-boundaries)
              :code $ quote $ let
                  json-ok $ json:parse "|{\"key\":\"count\",\"value\":42}"
                  edn-ok $ edn:parse "|{} (1 |int-key) (:tag :ok) (:items (#{} :a nil))"
                  json-bad $ json:parse "|{\"key\":\"count\",\"value\":\"bad\"}"
                match json-ok
                  (:ok jv)
                    let
                        decoded $ try-decode-map-as jv $ MapEntry String Number
                      assert-type decoded $ Result (MapEntry String Number) String
                      match decoded
                        (:ok entry)
                          do
                            assert= |count $ :key entry
                            assert= 42 $ :value entry
                        (:err msg) (raise msg)
                  (:err msg) (raise msg)
                match edn-ok
                  (:ok ev)
                    let
                        decoded $ try-decode-map-as ev EdnValue
                      assert-type decoded $ Result EdnValue String
                      match decoded
                        (:ok v)
                          match v
                            (:map m)
                              do
                                assert=
                                  Some $ EdnValue :string |int-key
                                  get m $ EdnValue :number 1
                                assert=
                                  Some $ EdnValue :tag |ok
                                  get m $ EdnValue :tag |tag
                                assert=
                                  Some $ EdnValue :set $ #{} (EdnValue :tag |a) (EdnValue :nil)
                                  get m $ EdnValue :tag |items
                            _ $ raise "|expected EdnValue :map"
                        (:err msg) (raise msg)
                  (:err msg) (raise msg)
                match json-bad
                  (:ok jv)
                    assert= true $ .err? $ try-decode-map-as jv (MapEntry String Number)
                  (:err msg) (raise msg)
              :tags $ #{} :core :unit
            %{} 'TestEntry
              :name |static-incompatible-preserves-side-effects-and-error-messages
              :code $ quote $ do
                assert=
                  Result :err "|decode-map-as failed at $: expected &unit, got number"
                  try-decode-map-as
                    do (println |try-decode-unit-num) 1
                    , 'Unit
                assert=
                  Result :err "|decode-map-as failed at $: expected &unit, got string"
                  try-decode-map-as
                    do (println |try-decode-unit-str) |wrong
                    , 'Unit
                assert=
                  Result :err "|decode-map-as failed at $: expected number, got string"
                  try-decode-map-as
                    do (println |try-decode-num-str) |wrong
                    , 'Number
                assert=
                  Result :err "|decode-map-as failed at $[1]: expected number, got string"
                  try-decode-map-as ([] 1 |wrong) (List Number)
              :tags $ #{} :core :unit
        'try-fold $ %{} 'CodeEntry
          :doc "|按顺序从左到右折叠 List<T>，每步向 reducer 传入当前累积值与元素并期望返回 Result<U, E>；全部成功时返回 Result :ok 最终累积值（空列表返回 Result :ok initial），遇到第一个 :err 时立即短路停止并返回该 Result :err。"
          :code $ quote $ defn try-fold (xs0 initial reducer)
            loop
                acc initial
                xs xs0
              fn-type $ Fn U (List T)
                -> $ Result U E
              if (&list:empty? xs) (Result :ok acc)
                match
                  reducer acc $ &list:nth xs 0
                  (:ok next)
                    recur next $ &list:rest xs
                  (:err err) (Result :err err)
          :examples $ [] $ quote
            try-fold ([] 1 2 3) 0 $ fn (acc x)
              if (> x 0)
                Result :ok $ + acc x
                Result :err |non-positive
          :schema $ quote $ Fn (List T) U
            Fn U T
              -> $ Result U E
              :features :pass
            -> $ Result U E
            :generics T U E
          :tests $ []
            %{} 'TestEntry (:name |folds-ok-and-short-circuits-on-err)
              :code $ quote $ let
                  ok-res $ try-fold ([] 1 2 3 4) 0 $ fn (acc x)
                    if (> x 0)
                      Result :ok $ + acc x
                      Result :err |non-positive
                  err-res $ try-fold ([] 1 2 3 4) 0 $ fn (acc x)
                    cond
                        < x 3
                        Result :ok $ + acc x
                      (= x 3)
                        Result :err $ str |at: acc
                      true $ raise |try-fold-must-short-circuit
                  empty-res $ try-fold
                    assert-type ([]) (List Number)
                    , 42 $ fn (acc _x) (raise |empty-try-fold)
                      if true (Result :ok acc) (Result :err |never)
                  str-res $ try-fold ([] 1 2 3) |init $ fn (acc x)
                    if (> x 0)
                      Result :ok $ str acc |- x
                      Result :err x
                assert-type ok-res $ Result Number String
                assert-type err-res $ Result Number String
                assert-type empty-res $ Result Number String
                assert-type str-res $ Result String Number
                assert= (Result :ok 10) ok-res
                assert= (Result :err |at:3) err-res
                assert= (Result :ok 42) empty-res
                assert= (Result :ok |init-1-2-3) str-res
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |supports-list-method-syntax)
              :code $ quote $ let
                  ok-res $ .try-fold ([] 1 2 3) 10 $ fn (acc x)
                    if (> x 0)
                      Result :ok $ + acc x
                      Result :err |neg
                  err-res $ .try-fold ([] 1 -2 3) 10 $ fn (acc x)
                    cond
                        = x 3
                        raise |method-try-fold-must-short-circuit
                      (> x 0)
                        Result :ok $ + acc x
                      true $ Result :err x
                assert-type ok-res $ Result Number String
                assert-type err-res $ Result Number Number
                assert= (Result :ok 16) ok-res
                assert= (Result :err -2) err-res
              :tags $ #{} :core :unit
        'try-js $ %{} 'CodeEntry
          :doc "|Capture JavaScript host exceptions (synchronous throws, host property getter throws, and async `calcit.js/js-await` Promise rejections) inside a `:js-ffi` adapter and return `Result<T, String>`. Syntax: (try-js body). Unavailable on Native, WASM/WASI, and `--static-core`."
          :code $ quote &runtime-implementation
          :examples $ [] $ quote
            ; try-js $ calcit.js/js-get host |field
          :schema $ quote $ Fn T
            -> $ Result T String
            :generics T
            :features :js-ffi
          :tags $ #{} :builtin :control :interop :js-ffi :syntax
        'try-map $ %{} 'CodeEntry
          :doc "|按顺序对 List<T> 的每个元素调用返回 Result<U, E> 的函数 f；全部成功时返回 Result :ok (List<U>)，遇到第一个 :err 时立即短路停止并返回该 Result :err。"
          :code $ quote $ defn try-map (xs0 f)
            loop
                acc $ []
                xs xs0
              fn-type $ Fn (List U) (List T)
                -> $ Result (List U) E
              if (&list:empty? xs) (Result :ok acc)
                match
                  f $ &list:nth xs 0
                  (:ok value)
                    recur (append acc value) (&list:rest xs)
                  (:err err) (Result :err err)
          :examples $ [] $ quote
            try-map ([] 1 2 3)
              fn (x)
                if (> x 0)
                  Result :ok $ * x 10
                  Result :err |non-positive
          :schema $ quote $ Fn (List T)
            Fn T
              -> $ Result U E
              :features :pass
            -> $ Result (List U) E
            :generics T U E
          :tests $ []
            %{} 'TestEntry (:name |maps-ok-and-short-circuits-on-err)
              :code $ quote $ let
                  ok-res $ try-map ([] 1 2 3)
                    fn (x)
                      if (> x 0)
                        Result :ok $ * x 10
                        Result :err |non-positive
                  err-res $ try-map ([] 1 2 3 4)
                    fn (x)
                      cond
                          < x 3
                          Result :ok $ * x 10
                        (= x 3) (Result :err |stop-at-3)
                        true $ raise |try-map-must-short-circuit
                  empty-res $ try-map
                    assert-type ([]) (List Number)
                    fn (_x) (raise |empty-try-map)
                      if true (Result :ok 0) (Result :err |never)
                assert-type ok-res $ Result (List Number) String
                assert-type err-res $ Result (List Number) String
                assert-type empty-res $ Result (List Number) String
                assert=
                  Result :ok $ [] 10 20 30
                  , ok-res
                assert= (Result :err |stop-at-3) err-res
                assert=
                  Result :ok $ []
                  , empty-res
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |supports-list-method-syntax)
              :code $ quote $ let
                  ok-res $ .try-map ([] 1 2 3)
                    fn (x)
                      if (> x 0)
                        Result :ok $ str |# x
                        Result :err x
                  err-res $ .try-map ([] 1 -2 3)
                    fn (x)
                      cond
                          = x 3
                          raise |method-try-map-must-short-circuit
                        (> x 0)
                          Result :ok $ str |# x
                        true $ Result :err x
                assert-type ok-res $ Result (List String) Number
                assert-type err-res $ Result (List String) Number
                assert=
                  Result :ok $ [] |#1 |#2 |#3
                  , ok-res
                assert= (Result :err -2) err-res
              :tags $ #{} :core :unit
        'try-parse-cirru $ %{} 'CodeEntry
          :doc "|Parse Cirru as Result<CirruQuote,String>; errors are returned instead of raised. Prefer the .parse-cirru String method in user code."
          :code $ quote $ defn try-parse-cirru (source) (&try-parse-cirru Result source)
          :examples $ []
            quote $ |a .parse-cirru
            quote $
              char-from-code 41
              , .parse-cirru
          :schema $ quote $ Fn String
            -> $ Result CirruQuote String
          :tags $ #{} :dynamic
          :tests $ [] $ %{} 'TestEntry (:name |result-method-contract)
            :code $ quote $ do
              assert= true $ result:ok? $ |a .parse-cirru
              assert= true $ result:err? $
                char-from-code 41
                , .parse-cirru
              assert-type (|a .parse-cirru) (Result CirruQuote String)
        'try-parse-cirru-edn-as $ %{} 'CodeEntry
          :doc "|把 Cirru EDN 文本解析为编译期推导的闭合类型，返回 Result<T,String>。运行时语法或 shape 错误返回 :err；无效或开放 TypeExpr 在编译期拒绝，不靠目标类型假定 payload 已验证。Native 与 JavaScript 支持闭合 shape；WASM 复用同一 DataShapeGraph，支持 nil、Bool、Number、numeric refinement、bare/quoted String、编译产物已知 tag，以及递归闭合 List、Map、Struct、Enum（含 Option/Result）。WASM Map key 仅支持 nil、Bool、Number/refinement、String、Tag 等标量；集合或 nominal key 以 E_WASM_EDN_MAP_KEY 在代码生成阶段拒绝。Unit shape 可被代码生成接受，但 Cirru EDN 无 Unit 文本表示，非空 Map 的 Unit key 无法成功解码。WASM 输入上限 64 KiB，List 上限 4096 项，Map 上限 2048 项；decoder shape 的嵌套深度上限为 32，超出时以 E_WASM_EDN_DEPTH 在代码生成阶段拒绝。quoted String 支持 formatter 使用的换行、tab、quote 与 backslash escape，String key 按内容查询。超限文本或集合、非法文本、越界数值、未知 tag 和不匹配 nominal payload 返回 :err；开放 shape 或 unsupported target 在编译期明确拒绝，不回退为 Dynamic。语法：try-parse-cirru-edn-as text TypeExpr。"
          :code $ quote $ def try-parse-cirru-edn-as &runtime-implementation
          :examples $ []
            quote $ try-parse-cirru-edn-as "|[] 1 2" $ List Number
            quote $ try-parse-cirru-edn-as "|[] 1 |bad" $ List Number
            quote $ match
              try-parse-cirru-edn-as "|[] 1 |bad" $ List Number
              (:err message)
                assert= true $ string? message
              (:ok _) false
          :schema $ quote $ Fn String Syntax
            -> $ Result T String
            :generics T
          :tags $ #{} :builtin :data :syntax
          :tests $ []
            %{} 'TestEntry (:name |result-contract)
              :code $ quote $ do
                assert= true $ result:ok? $ try-parse-cirru-edn-as "|[] 1 2" (List Number)
                assert= true $ result:err? $ try-parse-cirru-edn-as "|[] 1 |bad" (List Number)
                assert-type
                  try-parse-cirru-edn-as "|[] 1 2" $ List Number
                  Result (List Number) String
              :tags $ #{} :unit
            %{} 'TestEntry (:name |nested-list-success)
              :code $ quote $ assert=
                Result :ok $ [] $ [] 1 2
                try-parse-cirru-edn-as "|[] ([] 1 2)" $ List $ List Number
              :tags $ #{} :parse-boundary :unit
            %{} 'TestEntry (:name |nested-list-failure-path)
              :code $ quote $ match
                try-parse-cirru-edn-as "|[] ([] 1 |bad)" $ List $ List Number
                (:err message)
                  assert= true $ message .includes? |[0][1]
                (:ok _) (raise "|nested invalid Number must not be accepted")
              :tags $ #{} :parse-boundary :unit
            %{} 'TestEntry (:name |parse-form-inside-typed-nth)
              :code $ quote $ assert= |b
                option:unwrap-or
                  nth
                    parse-cirru-edn-as "|[] |a |b" $ List String
                    , 1
                  , |
              :tags $ #{} :core :unit
            %{} 'TestEntry
              :name |parameterized-runtime-map-response-roundtrip-and-errors
              :code $ quote $ let
                  tag-resp $ try-parse-cirru-edn-as "|%{} :RuntimeMapResponse (:code 200) (:message (%:: :Option :some |ok)) (:body ({} (:kind :json))) (:meta (%:: :Option :none))" $ RuntimeMapResponse (Map Tag Tag)
                  edn-resp $ try-parse-cirru-edn-as "|%{} :RuntimeMapResponse (:code 201) (:message (%:: :Option :none)) (:body ({} (1 |num) (:tags (#{} :a nil)))) (:meta (%:: :Option :some (%{} :RuntimeMapMeta (:kind :wire))))" $ RuntimeMapResponse EdnValue
                  bad-resp $ try-parse-cirru-edn-as "|%{} :RuntimeMapResponse (:code |oops) (:message (%:: :Option :none)) (:body nil) (:meta (%:: :Option :none))" $ RuntimeMapResponse EdnValue
                  plain-map-resp $ try-parse-cirru-edn-as "|{} (:code 200) (:body nil)" $ RuntimeMapResponse EdnValue
                  extra-map-resp $ try-parse-cirru-edn-as "|{} (:code 200) (:body nil) (:extra 1)" $ RuntimeMapResponse EdnValue
                assert-type tag-resp $ Result
                  RuntimeMapResponse $ Map Tag Tag
                  , String
                assert-type edn-resp $ Result (RuntimeMapResponse EdnValue) String
                match tag-resp
                  (:ok resp)
                    do
                      assert= 200 $ :code resp
                      assert= (Some |ok) (:message resp)
                      assert=
                        {} $ :kind :json
                        :body resp
                      assert= None $ :meta resp
                  (:err msg) (raise msg)
                match edn-resp
                  (:ok resp)
                    do
                      assert= 201 $ :code resp
                      assert=
                        Some $ RuntimeMapMeta :kind :wire
                        :meta resp
                      match (:body resp)
                        (:map m)
                          do
                            assert=
                              Some $ EdnValue :string |num
                              get m $ EdnValue :number 1
                            assert=
                              Some $ EdnValue :set $ #{} (EdnValue :tag |a) (EdnValue :nil)
                              get m $ EdnValue :tag |tags
                        _ $ raise "|expected EdnValue :map"
                  (:err msg) (raise msg)
                match bad-resp
                  (:err msg)
                    assert= true $ or (.includes? msg |$.code) (.includes? msg "|struct type or fields")
                  (:ok _) (raise "|expected invalid code to fail")
                match plain-map-resp
                  (:ok resp)
                    do
                      assert= 200 $ :code resp
                      assert= None $ :message resp
                      assert= (EdnValue :nil) (:body resp)
                      assert= None $ :meta resp
                  (:err msg) (raise msg)
                assert= true $ .err? extra-map-resp
              :tags $ #{} :core :unit
        'try-parse-cirru-list $ %{} 'CodeEntry
          :doc "|Parse a Cirru expression list as Result<List,String>; errors are returned instead of raised. Prefer the .parse-cirru-list String method in user code."
          :code $ quote $ defn try-parse-cirru-list (source) (&try-parse-cirru-list Result source)
          :examples $ []
            quote $ |a .parse-cirru-list
            quote $
              char-from-code 41
              , .parse-cirru-list
          :schema $ quote $ Fn String
            -> $ Result (List CirruNode) String
          :tags $ #{} :dynamic
          :tests $ []
            %{} 'TestEntry (:name |result-method-contract)
              :code $ quote $ do
                assert= true $ result:ok? $ |a .parse-cirru-list
                assert= true $ result:err? $
                  char-from-code 41
                  , .parse-cirru-list
                assert-type (|a .parse-cirru-list)
                  Result (List Dynamic) String
            %{} 'TestEntry (:name |lexer-state-contract)
              :code $ quote $ do
                assert=
                  Result :ok $ []
                  | .parse-cirru-list
                assert=
                  Result :ok $ [] $ [] |a "||quoted ) $ ,"
                  (str "|a " (char-from-code 34) "||quoted ) $ ," (char-from-code 34))
                    , .parse-cirru-list
                assert= true $ result:ok? $
                  str "|a " (char-from-code 34) "||quoted ) $ ," $ char-from-code 34
                  , .parse-cirru
                assert=
                  Result :ok $ [] $ [] |a ([] |b |c)
                  "|a $ b c" .parse-cirru-list
                assert=
                  Result :ok $ [] $ [] |a ([] |b) |c
                  "|a\n  b\n  , c" .parse-cirru-list
                assert= true $ result:err? $ "|a (b" .parse-cirru-list
              :tags $ #{} :core :parse-boundary :unit
        'try-parse-json-as $ %{} 'CodeEntry
          :doc "|把 JSON 文本按编译期推导的闭合 DataShapeGraph 严格解析为目标类型，返回 Result<T, String>。运行时 JSON 语法错误或字段/类型/枚举变体/集合去重校验失败返回 :err；非 JSON 可表示类型（Dynamic、Symbol、Unit、Buffer、CirruQuote、Ref、非 String/Tag 键 Map、Option<Option<T>>、Option<Nil>）在编译期以 E_CODEC_DERIVE 拒绝。Native、JavaScript 与 WASM/WASI 共享一致语义（WASM 暂不支持 Union）。语法：try-parse-json-as text TypeExpr。"
          :code $ quote $ def try-parse-json-as &runtime-implementation
          :examples $ []
            quote $ try-parse-json-as |[1,2] $ List Number
            quote $ try-parse-json-as "|[1,\"bad\"]" $ List Number
          :schema $ quote $ Fn String Syntax
            -> $ Result T String
            :generics T
          :tags $ #{} :builtin :data :syntax
          :tests $ []
            %{} 'TestEntry (:name |result-contract)
              :code $ quote $ do
                assert= true $ result:ok? $ try-parse-json-as |[1,2] (List Number)
                assert= true $ result:err? $ try-parse-json-as "|[1,\"bad\"]" (List Number)
                assert= true $ result:err? $ try-parse-json-as |{invalid (List Number)
                assert-type
                  try-parse-json-as |[1,2] $ List Number
                  Result (List Number) String
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |roundtrip-primitives-and-collections)
              :code $ quote $ let
                  s-nil $ format-json-as nil Nil
                  s-bool $ format-json-as true Bool
                  s-num $ format-json-as 42 Number
                  s-str $ format-json-as |hello String
                  s-tag $ format-json-as :ready Tag
                  s-list $ format-json-as ([] 1 2 3) (List Number)
                  s-tuple $ format-json-as ([] |a 7 true) (Tuple String Number Bool)
                  s-set $ format-json-as (#{} 1 2 3) (Set Number)
                  s-smap $ format-json-as
                    {} (|a 1) (|b 2)
                    Map String Number
                  s-tmap $ format-json-as
                    {} (:k1 |v1) (:k2 |v2)
                    Map Tag String
                  s-some $ format-json-as (Some |ok) (Option String)
                  s-none $ format-json-as None $ Option String
                  s-res-ok $ format-json-as (Result :ok 99) (Result Number String)
                  s-res-err $ format-json-as (Result :err |boom) (Result Number String)
                assert= |null s-nil
                assert= |true s-bool
                assert= |42 s-num
                assert= "|\"hello\"" s-str
                assert= "|\"ready\"" s-tag
                assert= |[1,2,3] s-list
                assert= |null s-none
                assert= "|\"ok\"" s-some
                assert= "|[\"ok\",99]" s-res-ok
                assert= "|[\"err\",\"boom\"]" s-res-err
                assert= (Result :ok nil) (try-parse-json-as s-nil Nil)
                assert= (Result :ok true) (try-parse-json-as s-bool Bool)
                assert= (Result :ok 42) (try-parse-json-as s-num Number)
                assert= (Result :ok |hello) (try-parse-json-as s-str String)
                assert= (Result :ok :ready) (try-parse-json-as s-tag Tag)
                assert=
                  Result :ok $ [] 1 2 3
                  try-parse-json-as s-list $ List Number
                assert=
                  Result :ok $ [] |a 7 true
                  try-parse-json-as s-tuple $ Tuple String Number Bool
                assert=
                  Result :ok $ #{} 1 2 3
                  try-parse-json-as s-set $ Set Number
                assert=
                  Result :ok $ {} (|a 1) (|b 2)
                  try-parse-json-as s-smap $ Map String Number
                assert=
                  Result :ok $ {} (:k1 |v1) (:k2 |v2)
                  try-parse-json-as s-tmap $ Map Tag String
                assert=
                  Result :ok $ Some |ok
                  try-parse-json-as s-some $ Option String
                assert= (Result :ok None)
                  try-parse-json-as s-none $ Option String
                assert=
                  Result :ok $ Result :ok 99
                  try-parse-json-as s-res-ok $ Result Number String
                assert=
                  Result :ok $ Result :err |boom
                  try-parse-json-as s-res-err $ Result Number String
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |roundtrip-nested-struct-and-option)
              :code $ quote $ let
                  meta $ RuntimeMapMeta :kind :json
                  full $ RuntimeMapResponse :code 200 :message (Some |ok) :body
                    {} $ :env :prod
                    , :meta $ Some meta
                  sparse $ RuntimeMapResponse :code 204 :message None :body
                    {} $ :env :dev
                    , :meta None
                  wire-full $ format-json-as full $ RuntimeMapResponse (Map Tag Tag)
                  wire-sparse $ format-json-as sparse $ RuntimeMapResponse (Map Tag Tag)
                  omitted-opt $ try-parse-json-as "|{\"code\":204,\"body\":{\"env\":\"dev\"}}" $ RuntimeMapResponse (Map Tag Tag)
                  jv-val $ JsonValue :object $ {}
                    |k $ JsonValue :number 7
                  wire-jv $ format-json-as jv-val JsonValue
                assert= (Result :ok full)
                  try-parse-json-as wire-full $ RuntimeMapResponse $ Map Tag Tag
                assert= (Result :ok sparse)
                  try-parse-json-as wire-sparse $ RuntimeMapResponse $ Map Tag Tag
                assert= (Result :ok sparse) omitted-opt
                assert= (Result :ok jv-val) (try-parse-json-as wire-jv JsonValue)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |error-paths)
              :code $ quote $ do
                assert= true $ result:err? $ try-parse-json-as |not-json Number
                assert= true $ result:err? $ try-parse-json-as "|{\"body\":{\"env\":\"dev\"}}"
                  RuntimeMapResponse $ Map Tag Tag
                assert= true $ result:err? $ try-parse-json-as "|{\"code\":200,\"body\":{\"env\":\"dev\"},\"extra\":1}"
                  RuntimeMapResponse $ Map Tag Tag
                assert= true $ result:err? $ try-parse-json-as "|{\"code\":\"bad\",\"body\":{\"env\":\"dev\"}}"
                  RuntimeMapResponse $ Map Tag Tag
                assert= true $ result:err? $ try-parse-json-as "|[\"unknown\",1]" (Result Number String)
                assert= true $ result:err? $ try-parse-json-as "|[\"ok\",1,2]" (Result Number String)
                assert= true $ result:err? $ try-parse-json-as "|\"ok\"" (Result Number String)
                assert= true $ result:err? $ try-parse-json-as |[1,1] (Set Number)
                assert= true $ result:err? $ try-parse-json-as |[128] (List Int8)
                assert= true $ result:err? $ try-parse-json-as |[1] (Tuple Number String)
              :tags $ #{} :core :unit
        'try-read-dir $ %{} 'CodeEntry
          :doc "|Compatibility function that lists a directory String as Result<List<String>,String>. Omit the trailing Option<Bool> for non-recursive listing, or pass Option :some true for recursion. New code should use FsPath .read-dir or .walk-dir. Native is supported; JavaScript requires a host read_dir injection. WASI supports non-recursive reads and returns E_WASM_CAPABILITY for dynamic recursive requests; core WASM does not support file effects."
          :code $ quote $ defn try-read-dir (path recursive?)
            result:map
              &fs-read-dir Result FsPath path "|try-read-dir failed" $ match recursive?
                (:some flag) flag
                (:none) false
              fn (entries)
                map entries $ fn (entry) (:value entry)
          :examples $ []
            quote $ try-read-dir |src
            quote $ try-read-dir |src $ Some true
          :schema $ quote $ Fn String (Option Bool)
            -> $ Result (List String) String
          :tags $ #{} :file :io :wasi
          :tests $ []
            %{} 'TestEntry (:name |lists-directory-and-reports-missing-as-result)
              :code $ quote $ do
                assert=
                  Result :ok $ [] |tests/fixtures/read-dir/child.txt
                  try-read-dir |tests/fixtures/read-dir
                assert=
                  Result :ok $ [] |tests/fixtures/read-dir/child.txt
                  try-read-dir |tests/fixtures/read-dir $ Some true
                assert=
                  Result :ok $ [] $ fs:path |tests/fixtures/read-dir/child.txt
                  .walk-dir $ fs:path |tests/fixtures/read-dir
                match (try-read-dir |tests/fixtures/read-dir/does-not-exist)
                  (:ok _) (assert= true false)
                  (:err message)
                    assert= true $ string? message
                match
                  .walk-dir $ fs:path |tests/fixtures/read-dir/does-not-exist
                  (:ok _) (assert= true false)
                  (:err message)
                    assert= true $ string? message
              :tags $ #{} :file :native
            %{} 'TestEntry (:name |nonrecursive-directory-and-missing)
              :code $ quote $ do
                assert=
                  Result :ok $ [] |tests/fixtures/read-dir/child.txt
                  try-read-dir |tests/fixtures/read-dir
                assert=
                  Result :ok $ [] |tests/fixtures/read-dir/child.txt
                  try-read-dir |tests/fixtures/read-dir $ Some false
                match (try-read-dir |tests/fixtures/read-dir/does-not-exist)
                  (:ok _) (assert= true false)
                  (:err message)
                    assert= true $ string? message
              :tags $ #{} :file
        'try-struct->map $ %{} 'CodeEntry
          :doc "|Checked non-throwing wire-struct extractor for `(:open :decode)` FFI boundaries. Returns `Some (Map Tag Dynamic)` for struct values (including wire structs reconstructed across C FFI) and `None` for any non-struct value so adapters can reject non-structs and decode with `decode-map-as` without the removed `struct?` predicate."
          :code $ quote $ defn try-struct->map (v) (&struct:try-to-map v)
          :examples $ [] $ quote
            try-struct->map $ {} $ :a 1
          :schema $ quote $ Fn T
            -> $ Option $ Map Tag Dynamic
            :generics T
            :open :decode
          :tags $ #{} :data :dynamic :interop
          :tests $ [] $ %{} 'TestEntry (:name |struct-and-non-struct-contract)
            :code $ quote $ let
                inst $ HttpHeader :name |X-Test :value |ok
              assert= true $ .some? $ try-struct->map inst
              assert= None $ try-struct->map $ {} (:name |X-Test)
              assert= None $ try-struct->map |not-struct
              match (try-struct->map inst)
                (:some m)
                  assert= (decode-map-as m HttpHeader) inst
                (:none) (assert= true false)
            :tags $ #{} :core :unit
        'try-struct-assoc $ %{} 'CodeEntry
          :doc "|Checked non-throwing functional struct field update returning `Result S String`. Updates an existing field by tag or string key while enforcing declared field types, returning `Result :err message` on non-struct receiver, invalid/missing field key, or field type mismatch."
          :code $ quote $ defn try-struct-assoc (s k v) (&struct:try-with s k v)
          :examples $ [] $ quote
            try-struct-assoc (HttpHeader :name |X-Test :value |ok) :value |next
          :schema $ quote $ Fn S K V
            -> $ Result S String
            :generics S K V
          :tags $ #{} :data :interop
          :tests $ [] $ %{} 'TestEntry (:name |updates-and-rejects-without-raising)
            :code $ quote $ let
                inst $ HttpHeader :name |X-Test :value |ok
              assert=
                Result :ok $ HttpHeader :name |X-Test :value |next
                try-struct-assoc inst :value |next
              assert=
                Result :ok $ HttpHeader :name |X-Next :value |ok
                try-struct-assoc inst |name |X-Next
              assert= |ok $ :value inst
              assert= true $ .err? $ try-struct-assoc inst :missing |val
              assert= true $ .err? $ try-struct-assoc inst :value 42
              assert= true $ .err? $ try-struct-assoc inst 0 |val
              assert= true $ .err? $ try-struct-assoc
                {} $ :name |X-Test
                , :name |next
              assert=
                Result :ok $ HttpHeader :name |A :value |B
                &struct:try-with inst :name |A :value |B
              assert= true $ .err? $ &struct:try-with inst :name |A :value 123
            :tags $ #{} :core :unit
        'turn-symbol $ %{} 'CodeEntry
          :doc "|内部 String → Symbol 转换。严格类型调用只接受 String，成功返回 Symbol；不支持的输入会报错。native 运行时仍接受 Tag/Symbol 作为历史兼容，但这不是静态类型契约；新代码不应依赖该隐式转换。"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn String (-> Symbol)
          :tags $ #{} :builtin :dynamic :internal
          :tests $ [] $ %{} 'TestEntry (:name |returns-typed-symbol-from-string)
            :code $ quote $ do
              assert-type (turn-symbol |hello) Symbol
              assert= |hello $ to-string $ turn-symbol |hello
            :tags $ #{} :core :unit
        'union $ %{} 'CodeEntry (:doc "|Returns the union of all sets")
          :code $ quote $ defn union (base & xs)
            reduce xs base $ fn (acc item) (&union acc item)
          :examples $ []
            quote $ assert= (#{} 1 2 3 4)
              union (#{} 1 2) (#{} 3 4)
            quote $ assert= (#{} 1 2 3)
              union (#{} 1) (#{} 2) (#{} 3)
          :schema $ quote $ Fn (Set T)
            & $ Set T
            -> $ Set T
            :generics T
          :tests $ []
            %{} 'TestEntry (:name |combines-all-sets)
              :code $ quote $ assert= (#{} 1 2 3)
                union (#{} 1) (#{} 2) (#{} 3)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |set-method-combination-deduplicates)
              :code $ quote $ do
                assert= (#{} 1 2 3)
                  (#{} 1 2) .union (#{} 2 3) (#{} 1)
                assert= (#{})
                  (#{}) .union $ #{}
              :tags $ #{} :core :unit
        'unix-time-ms $ %{} 'CodeEntry
          :doc "|返回 Unix epoch 以来的系统时间，单位为毫秒。JS 使用 Date.now()；native 与 WASI Preview 1 也可用。系统时钟可能被宿主校准，不保证单调递增；早于 epoch 时失败。WASI 0.3 command 与 core WASM 尚不支持时钟。"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn (-> Number)
          :tags $ #{} :builtin :internal :io :time :wasi
          :tests $ [] $ %{} 'TestEntry (:name |reports-nonnegative-epoch-milliseconds)
            :code $ quote $ let
                timestamp $ unix-time-ms
              assert= true $ number? timestamp
              assert= true $ &>= timestamp 0
            :tags $ #{} :core :time :unit
        'unreachable! $ %{} 'CodeEntry
          :doc "|标记按程序逻辑不可到达的分支。可省略说明，也可传入一个 String。执行到这里会报错，消息包含调用位置。返回类型为 Never。"
          :code $ quote $ def unreachable! &runtime-implementation
          :schema $ quote $ Fn String (-> Never)
          :tags $ #{} :builtin :control
          :tests $ [] $ %{} 'TestEntry (:name |preserves-live-branch-type)
            :code $ quote $ let
                read-number $ fn (ready)
                  fn-type $ Fn Bool $ -> Number
                  if ready 7 $ unreachable! |not-ready
                check-branch $ fn (ready)
                  fn-type $ Fn Bool $ -> Number
                  if ready 9 $ unreachable!
              assert= 7 $ read-number true
              assert= 9 $ check-branch true
            :tags $ #{} :core :unit
        'unsafe-coerce $ %{} 'CodeEntry
          :doc "|Explicitly attach a type annotation without a runtime validation.\nSyntax: (unsafe-coerce value type-expr)\nParams: value (any), type-expr (type annotation)\nReturns: value unchanged\nUse only at trusted FFI boundaries so downstream code can be statically checked. The declared type is not validated at runtime."
          :code $ quote $ def unsafe-coerce &runtime-implementation
          :schema $ quote $ Fn A Syntax (-> T) (:generics A T)
          :tags $ #{} :builtin :dynamic :internal :meta :syntax
        'unselect-keys $ %{} 'CodeEntry
          :code $ quote $ defn unselect-keys (m xs)
            assert "|expected map for unselecting" $ map? m
            foldl xs m $ defn %unselect-keys (acc k)
              fn-type $ Fn (Map K V) K $ -> (Map K V)
              &map:dissoc acc k
          :schema $ quote $ Fn (Map K V) (List K)
            -> $ Map K V
            :generics K V
          :tests $ [] $ %{} 'TestEntry (:name |removes-existing-keys)
            :code $ quote $ assert= (&{} :c 3)
              unselect-keys (&{} :a 1 :b 2 :c 3) ([] :a :b)
            :tags $ #{} :core :unit
        'unzip $ %{} 'CodeEntry
          :doc "|将二元组列表 List<Tuple<A, B>> 拆分为两个列表组成的二元组 Tuple<List<A>, List<B>>，保持原顺序。"
          :code $ quote $ defn unzip (xs0)
            loop
                left $ assert-type ([]) (List A)
                right $ assert-type ([]) (List B)
                xs xs0
              fn-type $ Fn (List A) (List B)
                List $ Tuple A B
                -> $ Tuple (List A) (List B)
              if (&list:empty? xs) ([] left right)
                let[] (a b) (&list:nth xs 0)
                  recur (append left a) (append right b) (&list:rest xs)
          :examples $ [] $ quote
            unzip $ zip ([] 1 2) ([] |a |b)
          :schema $ quote $ Fn
            List $ Tuple A B
            -> $ Tuple (List A) (List B)
            :generics A B
          :tests $ [] $ %{} 'TestEntry (:name |unzips-pair-list-and-supports-method-syntax)
            :code $ quote $ let
                pairs $ zip ([] 1 2 3) ([] |a |b |c)
                empty-pairs $ assert-type ([])
                  List $ Tuple Number String
                res-fn $ unzip pairs
                res-method $ .unzip pairs
                empty-res $ .unzip empty-pairs
              assert-type res-fn $ Tuple (List Number) (List String)
              assert-type res-method $ Tuple (List Number) (List String)
              assert-type empty-res $ Tuple (List Number) (List String)
              let[] (nums strs) res-fn
                assert= ([] 1 2 3) nums
                assert= ([] |a |b |c) strs
              let[] (nums strs) res-method
                assert= ([] 1 2 3) nums
                assert= ([] |a |b |c) strs
                assert= pairs $ .zip nums strs
              let[] (e-nums e-strs) empty-res
                assert= ([]) e-nums
                assert= ([]) e-strs
            :tags $ #{} :core :unit
        'update $ %{} 'CodeEntry
          :doc "|Applies a function to an existing collection slot. Map/List and known Struct-field calls retain receiver-specific callback types; an open receiver requires a callback accepting Dynamic. List/Enum indices are checked as Number, and an existing Struct field key as Tag. Missing Map/List/Struct slots leave the collection unchanged."
          :code $ quote $ defn update (x k f) (.update x k f)
          :examples $ []
            quote $ assert=
              {} $ :count 2
              update
                {} $ :count 1
                , :count inc
            quote $ assert= ([] 0 2 2)
              update ([] 0 1 2) 1 inc
            quote $ assert=
              {} $ :count 1
              update
                {} $ :count 1
                , :missing inc
          :schema $ quote $ Fn T T::Key
            Fn T::Value (-> T::Value) (:features :pass)
            -> T
            :generics T
            :where $ T Updatable
          :tests $ []
            %{} 'TestEntry (:name |updates-existing-map-and-list-slots)
              :code $ quote $ do
                assert= (&{} :a 11)
                  update (&{} :a 1) :a $ fn (x) (+ x 10)
                assert= ([] 0 11 2)
                  update ([] 0 1 2) 1 $ fn (x) (+ x 10)
                assert= ([] 0 1 2)
                  update ([] 0 1 2) 4 $ fn (x) (+ x 10)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |preserves-struct-and-enum-slots)
              :code $ quote $ let
                  Point $ defstruct Point $ :n Number
                  Entry $ defenum Entry $ :entry Number
                  p $ Point :n 1
                  changed $ update p :n inc
                  e $ Entry :entry 1
                assert= 2 $ :n changed
                assert= 1 $ :n p
                assert= p $ update p :missing $ fn (x) (raise |unexpected-callback)
                assert= (Entry :entry 2)
                  update e 1 $ fn (value)
                    inc $ decode-map-as value 'Number
              :tags $ #{} :core :unit
            %{} 'TestEntry (:expect-trap |callback-error) (:name |skips-missing-map-key-and-propagates-errors)
              :code $ quote $ do
                assert=
                  {} $ :n 1
                  update
                    {} $ :n 1
                    , :missing $ fn (x) (raise |unexpected-callback)
                update
                  {} $ :n 1
                  , :n $ fn (x) (raise |callback-error)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |updates-list-by-index-and-skips-missing-slots)
              :code $ quote $ do
                assert= ([] 13 1 2)
                  update ([] 3 1 2) 0 $ fn (x) (&+ x 10)
                assert= ([] 3 1 12)
                  update ([] 3 1 2) 2 $ fn (x) (&+ x 10)
                assert= ([] 3 1 2)
                  update ([] 3 1 2) 3 $ fn (x) (&+ x 10)
                assert= (&{} :a 1)
                  update (&{} :a 1) :b $ fn (x) (&+ x 10)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |updates-nominal-struct-fields)
              :code $ quote $ let
                  path $ FsPath :value |a
                  changed $ update path :value $ fn (s) (&str:concat s |/b)
                  checked $ update path :value $ fn (s)
                    if (nil? s) |nil |non-nil
                assert= |a/b $ :value changed
                assert= |non-nil $ :value checked
                assert= |a $ :value path
                assert= path $ update path :missing $ fn (s) (raise |unexpected-callback)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |skips-missing-map-key-without-calling-callback)
              :code $ quote $ assert=
                {} $ :n 1
                update
                  {} $ :n 1
                  , :missing $ fn (x) (raise |unexpected-callback)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |evaluates-arguments-once-in-order)
              :code $ quote $ let
                  calls $ ref 0
                  make-map $ fn () (assert= 0 @calls) (swap! calls inc)
                    {} $ :a 1
                  make-key $ fn () (assert= 1 @calls) (swap! calls inc) :a
                  make-fn $ fn () (assert= 2 @calls) (swap! calls inc)
                    fn (v)
                      fn-type $ Fn Number $ -> Number
                      assert= 3 @calls
                      swap! calls inc
                      + v 10
                  result $ update (make-map) (make-key) (make-fn)
                assert-type result $ Map Tag Number
                assert=
                  {} $ :a 11
                  , result
                assert= 4 @calls
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |rejects-open-non-number-indices)
              :code $ quote $ let
                  open-vals $ assert-type
                    [] ([] 1) (:: :entry 1) :bad
                    List Dynamic
                  open-list $ &list:nth open-vals 0
                  open-enum $ &list:nth open-vals 1
                  open-key $ &list:nth open-vals 2
                do
                  assert= |rejected $ try
                    .update open-list open-key $ fn (x) x
                    fn (message) |rejected
                  assert= |rejected $ try
                    .update open-enum open-key $ fn (x) x
                    fn (message) |rejected
              :tags $ #{} :core :unit
        'wait-ms $ %{} 'CodeEntry
          :doc "|同步等待整数毫秒并返回 Result<Unit,String>；允许 0..4294967295，不做隐式舍入。"
          :code $ quote $ defn wait-ms (milliseconds)
            if
              and (integer? milliseconds) (>= milliseconds 0) (<= milliseconds 4294967295)
              &wait-ms Result milliseconds "|wait-ms failed"
              Result :err "|wait-ms expected an integer millisecond duration in 0..4294967295"
          :schema $ quote $ Fn Number
            -> $ Result Unit String
          :tags $ #{} :io :time :wasi
          :tests $ []
            %{} 'TestEntry (:name |zero-succeeds)
              :code $ quote $ assert= true
                match (wait-ms 0)
                  (:ok _) true
                  (:err _) false
              :tags $ #{} :core :time :unit :wasi
            %{} 'TestEntry (:name |positive-succeeds)
              :code $ quote $ assert= true
                match (wait-ms 1)
                  (:ok _) true
                  (:err _) false
              :tags $ #{} :core :time :unit :wasi
            %{} 'TestEntry (:name |rejects-fractional)
              :code $ quote $ assert= true
                match (wait-ms 1.5)
                  (:ok _) false
                  (:err message) (string? message)
              :tags $ #{} :core :time :unit :wasi
            %{} 'TestEntry (:name |rejects-out-of-range)
              :code $ quote $ assert= true
                and
                  match (wait-ms -1)
                    (:ok _) false
                    (:err message) (string? message)
                  match (wait-ms 4294967296)
                    (:ok _) false
                    (:err message) (string? message)
              :tags $ #{} :core :time :unit :wasi
        'when $ %{} 'CodeEntry
          :doc "|Conditional macro that evaluates its body expressions only when the Bool condition is true, always returning &unit (Unit)."
          :code $ quote $ defmacro when (condition & body)
            if (&list:empty? body) (raise "|when expects at least 1 body expression")
            quasiquote $ if ~condition
              &let () ~@body &unit
              , &unit
          :examples $ []
            quote $ when (&> 3 2) (println |ok)
            quote $ assert= &unit $ when false (println |skipped)
          :schema $ quote $ Macro (Expr Bool) (& Syntax)
            -> $ Expr Unit
          :tags $ #{} :macro
          :tests $ []
            %{} 'TestEntry (:name |gates-single-and-body)
              :code $ quote $ do
                assert= &unit $ when true 1
                assert= &unit $ when true 2 1
                assert= &unit $ when false $ raise |unselected
                assert-type (when true 1) Unit
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |short-circuits-side-effects)
              :code $ quote $ let
                  effects $ ref 0
                assert= &unit $ when true (reset! effects 1) 1
                assert= 1 $ deref effects
                assert= &unit $ when false (reset! effects 9) (raise |unselected)
                assert= 1 $ deref effects
              :tags $ #{} :core :unit
        'when-let $ %{} 'CodeEntry
          :doc "|Consume Option<T>, evaluate the body only for some, and return Option<R>."
          :code $ quote $ defmacro when-let (pair & body)
            if
              not $ and (list? pair)
                &= 2 $ count pair
              raise $ str-spaced "|expected a pair, got:" pair
            &let
              x $ &list:nth pair 0
              if
                not $ symbol? x
                raise $ str-spaced "|expected a symbol for var name, got:" x
              quasiquote $ option:fold
                ~ $ &list:nth pair 1
                fn () $ Option :none
                fn (~x)
                  Option :some $ do $ ~@ body
          :schema $ quote $ Macro SyntaxList (& Syntax)
            -> $ Expr $ Option T
            :generics T
          :tags $ #{} :macro
        'when-not $ %{} 'CodeEntry
          :doc "|Conditional macro that evaluates its body expressions only when the Bool condition is false, always returning &unit (Unit)."
          :code $ quote $ defmacro when-not (condition & body)
            if (&list:empty? body) (raise "|when-not expects at least 1 body expression")
            quasiquote $ if ~condition &unit $ &let () ~@body &unit
          :examples $ [] $ quote
            assert= &unit $ when-not true $ raise |unselected
          :schema $ quote $ Macro (Expr Bool) (& Syntax)
            -> $ Expr Unit
          :tags $ #{} :macro
          :tests $ []
            %{} 'TestEntry (:name |gates-single-and-body)
              :code $ quote $ do
                assert= &unit $ when-not false 1
                assert= &unit $ when-not false 2 1
                assert= &unit $ when-not true $ raise |unselected
                assert-type (when-not false 1) Unit
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |short-circuits-side-effects)
              :code $ quote $ let
                  effects $ ref 0
                assert= &unit $ when-not false (reset! effects 1) 1
                assert= 1 $ deref effects
                assert= &unit $ when-not true (reset! effects 9) (raise |unselected)
                assert= 1 $ deref effects
              :tags $ #{} :core :unit
        'with-cpu-time $ %{} 'CodeEntry
          :code $ quote $ defmacro with-cpu-time (x)
            let
                started $ gensym |started
                v $ gensym |v
              quasiquote $ let
                  ~started $ monotonic-time-ms
                  ~v ~x
                println |[cpu-time]
                  format-to-lisp $ quote ~x
                  , |=>
                    .format
                      &- (monotonic-time-ms) ~started
                      , 3
                    , |ms
                ~ v
          :schema $ quote $ Macro (Expr T)
            -> $ Expr T
            :generics T
          :tags $ #{} :io :log :macro
        'with-gensyms $ %{} 'CodeEntry
          :doc "|Macro helper for hygienic local names\nSyntax: (with-gensyms (a b ...) body...)\nBinds each symbol to a fresh gensym and evaluates body with those bindings."
          :code $ quote $ defmacro with-gensyms (names & body)
            assert "|with-gensyms expects a list of symbols" $ and (list? names) (internal/&iter-list-every? names symbol?)
            reduce (reverse names)
              quasiquote $ do $ ~@ body
              fn (acc n)
                quasiquote $ let
                    ~n $ gensym
                  , ~acc
          :examples $ [] $ quote
            with-gensyms (v)
              quasiquote $ &let (~v 1) ~v
          :schema $ quote $ Macro SyntaxList (& Syntax)
            -> $ Expr T
            :generics T
          :tags $ #{} :macro
        'write-file $ %{} 'CodeEntry
          :doc "|internal function for writing files\nSyntax: (write-file filepath content)\nParams: filepath (string), content (string)\nReturns: &unit or error\nWrites string content to file"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn String String (-> Unit)
          :tags $ #{} :builtin :file :internal :io :wasi
        'zip $ %{} 'CodeEntry
          :doc "|将两个 List 按位置配对为 Tuple<A, B> 的新 List；当两个列表长度不等时，在较短列表耗尽处停止。"
          :code $ quote $ defn zip (xs0 ys0)
            zip-with xs0 ys0 $ fn (a b)
              fn-type $ Fn A B $ -> (Tuple A B)
              [] a b
          :examples $ [] $ quote
            assert=
              [] ([] 1 |a) ([] 2 |b)
              zip ([] 1 2) ([] |a |b |c)
          :schema $ quote $ Fn (List A) (List B)
            -> $ List $ Tuple A B
            :generics A B
          :tests $ []
            %{} 'TestEntry (:name |pairs-elements-and-stops-at-shorter)
              :code $ quote $ let
                  paired $ zip ([] 1 2 3) ([] |a |b)
                  empty-left $ zip
                    assert-type ([]) (List Number)
                    [] |a
                  empty-right $ zip ([] 1)
                    assert-type ([]) (List String)
                assert-type paired $ List $ Tuple Number String
                assert= 2 $ .len paired
                let[] (n0 s0) (&list:nth paired 0) (assert= 1 n0) (assert= |a s0)
                let[] (n1 s1) (&list:nth paired 1) (assert= 2 n1) (assert= |b s1)
                assert= ([]) empty-left
                assert= ([]) empty-right
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |supports-list-method-syntax)
              :code $ quote $ let
                  xs $ [] 1 2 3
                  ys $ [] |a |b
                  res $ .zip xs ys
                assert-type res $ List $ Tuple Number String
                assert=
                  [] ([] 1 |a) ([] 2 |b)
                  , res
              :tags $ #{} :core :unit
        'zip-with $ %{} 'CodeEntry
          :doc "|Combine two lists position by position with a callback (A, B) -> U. The result has the shorter input's length. Two homogeneous tuples of the same length, such as two `Tuple Number Number Number` vectors, give a tuple of that length."
          :code $ quote $ defn zip-with (xs0 ys0 f)
            loop
                acc $ []
                xs xs0
                ys ys0
              fn-type $ Fn (List U) (List A) (List B)
                -> $ List U
              if
                if (&list:empty? xs) true $ &list:empty? ys
                , acc $ recur
                  append acc $ f (&list:nth xs 0) (&list:nth ys 0)
                  rest xs
                  rest ys
          :examples $ []
            quote $ assert= ([] 11 22 33)
              zip-with ([] 1 2 3) ([] 10 20 30)
                fn (a b) (&+ a b)
            quote $ assert= ([] |a1 |b2)
              zip-with ([] |a |b |c) ([] 1 2)
                fn (s n) (str s n)
          :schema $ quote $ Fn (List A) (List B)
            Fn A B (-> U) (:features :pass)
            -> $ List U
            :generics A B U
          :tests $ []
            %{} 'TestEntry (:name |combines-equally-sized-lists)
              :code $ quote $ assert= ([] 11 22 33)
                zip-with ([] 1 2 3) ([] 10 20 30)
                  fn (a b) (&+ a b)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |stops-at-the-shorter-list)
              :code $ quote $ do
                assert= ([] |a1 |b2)
                  zip-with ([] |a |b |c) ([] 1 2)
                    fn (s n) (str s n)
                assert= ([] |a1)
                  zip-with ([] |a) ([] 1 2)
                    fn (s n) (str s n)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |empty-either-input-stays-empty)
              :code $ quote $ do
                assert= ([])
                  zip-with ([]) ([] 1)
                    fn (a b) (&+ a b)
                assert= ([])
                  zip-with ([] 1) ([])
                    fn (a b) (&+ a b)
              :tags $ #{} :core :unit
        'zipmap $ %{} 'CodeEntry
          :code $ quote $ defn zipmap (xs0 ys0)
            loop
                acc $ {}
                xs xs0
                ys ys0
              fn-type $ Fn (Map K V) (List K) (List V)
                -> $ Map K V
              if
                if (&list:empty? xs) true $ &list:empty? ys
                , acc $ recur
                  &map:assoc acc (&list:nth xs 0) (&list:nth ys 0)
                  rest xs
                  rest ys
          :schema $ quote $ Fn (List K) (List V)
            -> $ Map K V
            :generics K V
          :tests $ []
            %{} 'TestEntry (:name |pairs-equally-sized-lists)
              :code $ quote $ assert= (&{} :a 1 :b 2 :c 3)
                zipmap ([] :a :b :c) ([] 1 2 3)
              :tags $ #{} :core :unit
            %{} 'TestEntry (:name |preserves-number-keys-and-string-values)
              :code $ quote $ assert= (&{} 17 |Ada 22 |Bob)
                zipmap ([] 17 22) ([] |Ada |Bob)
              :tags $ #{} :core :lexical-binder :unit
            %{} 'TestEntry (:name |truncates-extra-keys)
              :code $ quote $ assert= (&{} :a 1)
                zipmap ([] :a :b) ([] 1)
              :tags $ #{} :core :lexical-binder :unit
            %{} 'TestEntry (:name |truncates-extra-values)
              :code $ quote $ assert= (&{} :a 1)
                zipmap ([] :a) ([] 1 2)
              :tags $ #{} :core :lexical-binder :unit
            %{} 'TestEntry (:name |last-duplicate-key-wins)
              :code $ quote $ assert= (&{} :a 2)
                zipmap ([] :a :a) ([] 1 2)
              :tags $ #{} :core :lexical-binder :unit
            %{} 'TestEntry (:name |empty-either-input-stays-empty)
              :code $ quote $ do
                assert= (&{})
                  zipmap ([]) ([] 1)
                assert= (&{})
                  zipmap ([] :a) ([])
                assert= (&{})
                  zipmap ([]) ([])
              :tags $ #{} :core :lexical-binder :unit
        '{,} $ %{} 'CodeEntry
          :code $ quote $ defmacro {,} (& body)
            &let
              xs $ &list:filter body $ defn &{,} (x)
                fn-type $ Fn Syntax $ -> Bool
                not $ &= x ',
              quasiquote $ &{} ~@xs
          :schema $ quote $ Macro (& Syntax)
            -> $ Expr $ Map K V
            :generics K V
          :tags $ #{} :macro
        '{} $ %{} 'CodeEntry
          :doc "|macro for creating hashmaps\nSyntax: ({} (:key value) ...)\nParams: pairs (key-value pairs)\nReturns: hashmap\nCreates a hashmap from key-value pairs"
          :code $ quote $ defmacro {} (& xs)
            if
              not $ internal/&iter-list-every? xs $ fn (pair)
                and (list? pair)
                  &= 2 $ &list:count pair
              raise $ str "|{} expects pairs of lists with exactly two elements each, got: " xs
            &let
              ys $ &list:concat & xs
              quasiquote $ &{} ~@ys
          :examples $ []
            quote $ {} (:a 1) (:b 2)
            quote $ {} (:name |Alice) (:age 30)
          :schema $ quote $ Macro (& SyntaxList)
            -> $ Expr $ Map K V
            :generics K V
          :tags $ #{} :macro
        '~ $ %{} 'CodeEntry
          :doc "|internal syntax for interpolating value in macro\nSyntax: (~ expr) inside quasiquote\nParams: expr (expression to evaluate)\nReturns: evaluated expression\nUnquotes expression inside quasiquote"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn Syntax (-> Syntax)
          :tags $ #{} :builtin :internal :macro :syntax
        '~@ $ %{} 'CodeEntry
          :doc "|internal syntax for spreading interpolate value in macro\nSyntax: (~@ list-expr) inside quasiquote\nParams: list-expr (expression that evaluates to list)\nReturns: spliced list elements\nUnquotes and splices list elements inside quasiquote"
          :code $ quote &runtime-implementation
          :schema $ quote $ Fn Syntax (-> Syntax)
          :tags $ #{} :builtin :internal :macro :syntax
      :ns $ %{} 'NsEntry (:doc "|built-in function and macros in `calcit.core`")
        :code $ quote $ ns calcit.core
          :require $ calcit.internal :as internal
    'calcit.internal $ %{} 'FileEntry
      :defs $ {}
        '&core-add-list-impl $ %{} 'CodeEntry (:doc "|Core trait impl for Add on list")
          :code $ quote $ def &core-add-list-impl
            &impl::new :&core-add-list-impl $ :: :add &list:concat
          :schema $ quote Impl
        '&core-add-number-impl $ %{} 'CodeEntry (:doc "|Core trait impl for Add on number")
          :code $ quote $ def &core-add-number-impl
            &impl::new :&core-add-number-impl $ :: :add &+
          :schema $ quote Impl
        '&core-add-string-impl $ %{} 'CodeEntry (:doc "|Core trait impl for Add on string")
          :code $ quote $ def &core-add-string-impl
            &impl::new :&core-add-string-impl $ :: :add &str:concat
          :schema $ quote Impl
        '&core-compare-impl $ %{} 'CodeEntry
          :doc "|Core trait impl for Compare on comparable scalars"
          :code $ quote $ def &core-compare-impl
            &impl::new :&core-compare-impl $ :: :compare &compare
          :schema $ quote Impl
        '&core-compare-number-impl $ %{} 'CodeEntry
          :code $ quote $ def &core-compare-number-impl
            &impl::new :&core-compare-number-impl $ :: :compare &compare
          :schema $ quote Impl
        '&core-compare-string-impl $ %{} 'CodeEntry
          :code $ quote $ def &core-compare-string-impl
            &impl::new :&core-compare-string-impl $ :: :compare &str:compare
          :schema $ quote Impl
        '&core-contains-enum-impl $ %{} 'CodeEntry
          :code $ quote $ def &core-contains-enum-impl
            &impl::new :&core-contains-enum-impl $ :: :contains? $ fn (x k)
              fn-type $ Fn T K (-> Bool) (:generics T K)
              if (number? k)
                if (&>= k 0)
                  &< k $ &enum:count x
                  , false
                raise "|Enum .contains? expected a Number index"
          :schema $ quote Impl
        '&core-contains-field-struct-impl $ %{} 'CodeEntry
          :code $ quote $ def &core-contains-field-struct-impl
            &impl::new :&core-contains-field-struct-impl $ :: :contains-field? contains-field?
          :schema $ quote Impl
        '&core-contains-index-enum-impl $ %{} 'CodeEntry
          :code $ quote $ def &core-contains-index-enum-impl
            &impl::new :&core-contains-index-enum-impl $ :: :contains-index? $ fn (value index)
              fn-type $ Fn T Number (-> Bool) (:generics T)
              and (integer? index) (&>= index 0)
                &< index $ &enum:count value
          :schema $ quote Impl
        '&core-contains-struct-impl $ %{} 'CodeEntry
          :code $ quote $ def &core-contains-struct-impl
            &impl::new :&core-contains-struct-impl $ :: :contains? &struct:contains?
          :schema $ quote Impl
        '&core-countable-buffer-impl $ %{} 'CodeEntry
          :code $ quote $ def &core-countable-buffer-impl
            &impl::new :&core-countable-buffer-impl $ :: :count &buffer:count
          :schema $ quote Impl
        '&core-countable-enum-impl $ %{} 'CodeEntry
          :code $ quote $ def &core-countable-enum-impl
            &impl::new :&core-countable-enum-impl $ :: :count &enum:count
          :schema $ quote Impl
        '&core-countable-list-impl $ %{} 'CodeEntry
          :code $ quote $ def &core-countable-list-impl
            &impl::new :&core-countable-list-impl $ :: :count &list:count
          :schema $ quote Impl
        '&core-countable-map-impl $ %{} 'CodeEntry
          :code $ quote $ def &core-countable-map-impl
            &impl::new :&core-countable-map-impl $ :: :count &map:count
          :schema $ quote Impl
        '&core-countable-set-impl $ %{} 'CodeEntry
          :code $ quote $ def &core-countable-set-impl
            &impl::new :&core-countable-set-impl $ :: :count &set:count
          :schema $ quote Impl
        '&core-countable-string-impl $ %{} 'CodeEntry
          :code $ quote $ def &core-countable-string-impl
            &impl::new :&core-countable-string-impl $ :: :count &str:count
          :schema $ quote Impl
        '&core-countable-struct-impl $ %{} 'CodeEntry
          :code $ quote $ def &core-countable-struct-impl
            &impl::new :&core-countable-struct-impl $ :: :count &struct:count
          :schema $ quote Impl
        '&core-debug-impl $ %{} 'CodeEntry (:doc "|Core trait impl for Debug")
          :code $ quote $ def &core-debug-impl
            &impl::new :&core-debug-impl $ :: :debug &core-debug-value
          :schema $ quote Impl
        '&core-debug-value $ %{} 'CodeEntry
          :code $ quote $ defn &core-debug-value (value) (&str value)
          :schema $ quote $ Fn T (-> String) (:generics T)
        '&core-eq-impl $ %{} 'CodeEntry (:doc "|Core trait impl for Eq")
          :code $ quote $ def &core-eq-impl
            &impl::new :&core-eq-impl $ :: :eq? &=
          :schema $ quote Impl
        '&core-hash-impl $ %{} 'CodeEntry (:doc "|Core trait impl for Hash")
          :code $ quote $ def &core-hash-impl
            &impl::new :&core-hash-impl $ :: :hash &hash
          :schema $ quote Impl
        '&core-len-buffer-impl $ %{} 'CodeEntry (:doc "|Core trait impl for Len on buffer")
          :code $ quote $ def &core-len-buffer-impl
            &impl::new :&core-len-buffer-impl $ :: :len &buffer:count
          :schema $ quote Impl
        '&core-len-list-impl $ %{} 'CodeEntry (:doc "|Core trait impl for Len on list")
          :code $ quote $ def &core-len-list-impl
            &impl::new :&core-len-list-impl $ :: :len &list:count
          :schema $ quote Impl
        '&core-len-map-impl $ %{} 'CodeEntry (:doc "|Core trait impl for Len on map")
          :code $ quote $ def &core-len-map-impl
            &impl::new :&core-len-map-impl $ :: :len &map:count
          :schema $ quote Impl
        '&core-len-set-impl $ %{} 'CodeEntry (:doc "|Core trait impl for Len on set")
          :code $ quote $ def &core-len-set-impl
            &impl::new :&core-len-set-impl $ :: :len &set:count
          :schema $ quote Impl
        '&core-len-string-impl $ %{} 'CodeEntry (:doc "|Core trait impl for Len on string")
          :code $ quote $ def &core-len-string-impl
            &impl::new :&core-len-string-impl $ :: :len &str:count
          :schema $ quote Impl
        '&core-mappable-list-impl $ %{} 'CodeEntry (:doc "|Core trait impl for Mappable on list")
          :code $ quote $ def &core-mappable-list-impl
            &impl::new :&core-mappable-list-impl $ :: :map &list:map
          :schema $ quote Impl
        '&core-mappable-map-impl $ %{} 'CodeEntry (:doc "|Core trait impl for Mappable on map")
          :code $ quote $ def &core-mappable-map-impl
            &impl::new :&core-mappable-map-impl $ :: :map &map:map
          :schema $ quote Impl
        '&core-mappable-set-impl $ %{} 'CodeEntry
          :code $ quote $ def &core-mappable-set-impl
            &impl::new :&core-mappable-set-impl $ :: :map &set:map
          :schema $ quote Impl
        '&core-multiply-number-impl $ %{} 'CodeEntry (:doc "|Core trait impl for Multiply on number")
          :code $ quote $ def &core-multiply-number-impl
            &impl::new :&core-multiply-number-impl $ :: :multiply &*
          :schema $ quote Impl
        '&iter-list-any? $ %{} 'CodeEntry
          :doc "|Built-in Iterable .any? implementation for list."
          :code $ quote $ defn &iter-list-any? (xs f)
            &list:foldl-shortcut xs false false $ defn %any? (acc x)
              &let
                matched $ f x
                if (bool? matched)
                  if matched (&fold-step :stop true) (&fold-step :continue acc)
                  raise "|any? predicate must return Bool"
          :schema $ quote $ Fn (List T)
            Fn T (-> Bool) (:features :pass)
            -> Bool
            :generics T
          :tags $ #{} :internal
        '&iter-list-each $ %{} 'CodeEntry
          :doc "|Built-in Iterable .each implementation for list."
          :code $ quote $ defn &iter-list-each (xs f)
            do
              foldl xs &unit $ defn %each (_acc x) (f x) &unit
              , &unit
          :schema $ quote $ Fn (List T)
            Fn T (-> R) (:features :pass)
            -> Unit
            :generics T R
          :tags $ #{} :internal
        '&iter-list-every? $ %{} 'CodeEntry
          :doc "|Built-in Iterable .every? implementation for list."
          :code $ quote $ defn &iter-list-every? (xs f)
            &list:foldl-shortcut xs true true $ defn %every? (acc x)
              &let
                matched $ f x
                if (bool? matched)
                  if matched (&fold-step :continue acc) (&fold-step :stop false)
                  raise "|every? predicate must return Bool"
          :schema $ quote $ Fn (List T)
            Fn T (-> Bool) (:features :pass)
            -> Bool
            :generics T
          :tags $ #{} :internal
        '&iter-map-any? $ %{} 'CodeEntry (:doc "|Built-in Iterable .any? implementation for map.")
          :code $ quote $ defn &iter-map-any? (xs f)
            &list:foldl-shortcut xs false false $ defn %any? (acc x)
              &let
                matched $ f x
                if (bool? matched)
                  if matched (&fold-step :stop true) (&fold-step :continue acc)
                  raise "|any? predicate must return Bool"
          :schema $ quote $ Fn (Map K V)
            Fn (Tuple K V) (-> Bool) (:features :pass)
            -> Bool
            :generics K V
          :tags $ #{} :internal
        '&iter-map-each $ %{} 'CodeEntry (:doc "|Built-in Iterable .each implementation for map.")
          :code $ quote $ defn &iter-map-each (xs f)
            do
              foldl xs &unit $ defn %each (_acc x) (f x) &unit
              , &unit
          :schema $ quote $ Fn (Map K V)
            Fn (Tuple K V) (-> R) (:features :pass)
            -> Unit
            :generics K V R
          :tags $ #{} :internal
        '&iter-map-every? $ %{} 'CodeEntry
          :doc "|Built-in Iterable .every? implementation for map."
          :code $ quote $ defn &iter-map-every? (xs f)
            &list:foldl-shortcut xs true true $ defn %every? (acc x)
              &let
                matched $ f x
                if (bool? matched)
                  if matched (&fold-step :continue acc) (&fold-step :stop false)
                  raise "|every? predicate must return Bool"
          :schema $ quote $ Fn (Map K V)
            Fn (Tuple K V) (-> Bool) (:features :pass)
            -> Bool
            :generics K V
          :tags $ #{} :internal
        '&iter-set-any? $ %{} 'CodeEntry (:doc "|Built-in Iterable .any? implementation for set.")
          :code $ quote $ defn &iter-set-any? (xs f)
            &list:foldl-shortcut xs false false $ defn %any? (acc x)
              &let
                matched $ f x
                if (bool? matched)
                  if matched (&fold-step :stop true) (&fold-step :continue acc)
                  raise "|any? predicate must return Bool"
          :schema $ quote $ Fn (Set T)
            Fn T (-> Bool) (:features :pass)
            -> Bool
            :generics T
          :tags $ #{} :internal
        '&iter-set-each $ %{} 'CodeEntry (:doc "|Built-in Iterable .each implementation for set.")
          :code $ quote $ defn &iter-set-each (xs f)
            do
              foldl xs &unit $ defn %each (_acc x) (f x) &unit
              , &unit
          :schema $ quote $ Fn (Set T)
            Fn T (-> R) (:features :pass)
            -> Unit
            :generics T R
          :tags $ #{} :internal
        '&iter-set-every? $ %{} 'CodeEntry
          :doc "|Built-in Iterable .every? implementation for set."
          :code $ quote $ defn &iter-set-every? (xs f)
            &list:foldl-shortcut xs true true $ defn %every? (acc x)
              &let
                matched $ f x
                if (bool? matched)
                  if matched (&fold-step :continue acc) (&fold-step :stop false)
                  raise "|every? predicate must return Bool"
          :schema $ quote $ Fn (Set T)
            Fn T (-> Bool) (:features :pass)
            -> Bool
            :generics T
          :tags $ #{} :internal
        '&seq-list-nth $ %{} 'CodeEntry
          :doc "|Safe indexed lookup for List returning Option<T>."
          :code $ quote $ defn &seq-list-nth (xs i)
            if
              and (&>= i 0)
                &< i $ &list:count xs
              Some $ &list:nth xs i
              , None
          :schema $ quote $ Fn (List T) Number
            -> $ Option T
            :generics T
          :tags $ #{} :internal
        '&seq-str-last $ %{} 'CodeEntry
          :doc "|Safe last character lookup for String returning Option<String>."
          :code $ quote $ defn &seq-str-last (s)
            if (&str:empty? s) None $ &str:nth s $ &- (&str:count s) 1
          :schema $ quote $ Fn String
            -> $ Option String
          :tags $ #{} :internal
        '&seq-str-nth $ %{} 'CodeEntry
          :doc "|Safe indexed character lookup for String returning Option<String>."
          :code $ quote $ defn &seq-str-nth (s i)
            if
              and (&>= i 0)
                &< i $ &str:count s
              &str:nth s i
              , None
          :schema $ quote $ Fn String Number
            -> $ Option String
          :tags $ #{} :internal
        '&slice-list $ %{} 'CodeEntry
          :code $ quote $ defn &slice-list (xs start end)
            match end
              (:some end) (&list:slice xs start end)
              (:none) (&list:slice xs start)
          :schema $ quote $ Fn (List T) Number (Option Number)
            -> $ List T
            :generics T
          :tags $ #{} :internal
        '&slice-string $ %{} 'CodeEntry
          :code $ quote $ defn &slice-string (xs start end)
            match end
              (:some end) (&str:slice xs start end)
              (:none) (&str:slice xs start)
          :schema $ quote $ Fn String Number (Option Number) (-> String)
          :tags $ #{} :internal
        '&update-list $ %{} 'CodeEntry
          :doc "|Built-in Updatable .update implementation for list."
          :code $ quote $ defn &update-list (xs index f)
            if (&list:contains? xs index)
              &list:assoc xs index $ f $ &list:nth xs index
              , xs
          :schema $ quote $ Fn (List T) Number
            Fn T (-> T) (:features :pass)
            -> $ List T
            :generics T
          :tags $ #{} :internal
        '&update-map $ %{} 'CodeEntry
          :doc "|Built-in Updatable .update implementation for map."
          :code $ quote $ defn &update-map (m k f)
            match (&map:get m k)
              (:some value)
                &map:assoc m k $ f value
              (:none) m
          :schema $ quote $ Fn (Map K V) K
            Fn V (-> V) (:features :pass)
            -> $ Map K V
            :generics K V
          :tags $ #{} :internal
        'normalize-trait-type $ %{} 'CodeEntry
          :code $ quote $ defn normalize-trait-type (t0)
            if
              and (list? t0)
                not $ &list:empty? t0
              &let
                size $ &list:count t0
                &let
                  head $ &list:nth t0 0
                  &let
                    second $ if (&>= size 2) (&list:nth t0 1) ([])
                    &let
                      third $ if (&>= size 3) (&list:nth t0 2) ([])
                      &let
                        wrap-list $ fn (x)
                          fn-type $ Fn T (-> List) (:generics T) (:open :reflect)
                          if (list? x) x $ [] x
                        if
                          and (tag? head) (&= head :fn) (&= size 3)
                          [] :fn ([]) (wrap-list second) (&list:nth t0 2)
                          if
                            and (tag? head) (&= head :fn) (&= size 4)
                            [] :fn (wrap-list second) (wrap-list third) (&list:nth t0 3)
                            if
                              and (tag? second) (&= second :fn) (&= size 4)
                              [] head second ([]) (wrap-list third) (&list:nth t0 3)
                              if
                                and (tag? second) (&= second :fn) (&= size 5)
                                [] head second (wrap-list third)
                                  wrap-list $ &list:nth t0 3
                                  &list:nth t0 4
                                , t0
              , t0
          :schema $ quote $ Fn Dynamic (-> Dynamic) (:open :reflect)
      :ns $ %{} 'NsEntry (:doc "|internal function and macros for `calcit.core`")
        :code $ quote $ ns calcit.internal (:require)
    'calcit.test $ %{} 'FileEntry
      :defs $ {}
        'fail $ %{} 'CodeEntry (:doc "|Fail a test immediately with a message.")
          :code $ quote $ defn fail (message) (raise message)
          :examples $ [] $ quote (; fail |unexpected-branch)
          :schema $ quote $ Fn String (-> Never)
          :tags $ #{} :control :test
          :tests $ [] $ %{} 'TestEntry (:expect-trap |boom) (:name |raises-errors)
            :code $ quote $ fail |boom
            :tags $ #{} :unit
        'is $ %{} 'CodeEntry
          :doc "|Assert that a Bool test expression evaluates to true."
          :code $ quote $ defmacro is (expr)
            quasiquote $ assert |Expected-truthy-expression: ~expr
          :examples $ [] $ quote
            is $ > 2 1
          :schema $ quote $ Macro (Expr Bool)
            -> $ Expr Unit
          :tags $ #{} :control :macro :test
          :tests $ []
            %{} 'TestEntry (:name |accepts-truthy)
              :code $ quote $ is true
              :tags $ #{} :unit
            %{} 'TestEntry (:expect-trap true) (:name |rejects-falsey)
              :code $ quote $ is false
              :tags $ #{} :unit
        'is-not= $ %{} 'CodeEntry (:doc "|Assert that two values differ.")
          :code $ quote $ defmacro is-not= (left right)
            quasiquote $ assert |Expected-values-to-differ: $ not (&= ~left ~right)
          :examples $ [] $ quote (is-not= 1 2)
          :schema $ quote $ Macro (Expr A) (Expr B)
            -> $ Expr Unit
            :generics A B
          :tags $ #{} :control :macro :test
          :tests $ []
            %{} 'TestEntry (:name |accepts-different-values)
              :code $ quote $ is-not= 1 2
              :tags $ #{} :unit
            %{} 'TestEntry (:expect-trap true) (:name |rejects-equal-values)
              :code $ quote $ is-not= 1 1
              :tags $ #{} :unit
        'is-throws $ %{} 'CodeEntry
          :doc "|Assert that evaluating an expression raises an error."
          :code $ quote $ defmacro is-throws (body)
            quasiquote $ assert |Expected-expression-to-raise: $ try
              &let () ~body false
              fn (error) true
          :examples $ [] $ quote
            is-throws $ raise |boom
          :schema $ quote $ Macro (Expr T)
            -> $ Expr Unit
            :generics T
          :tags $ #{} :control :macro :test
          :tests $ [] $ %{} 'TestEntry (:name |accepts-raised-errors)
            :code $ quote $ is-throws (raise |boom)
            :tags $ #{} :unit
        'is= $ %{} 'CodeEntry
          :doc "|Assert that expected and actual values are equal."
          :code $ quote $ defmacro is= (expected actual)
            quasiquote $ assert= ~expected ~actual
          :examples $ [] $ quote
            is= 3 $ + 1 2
          :schema $ quote $ Macro (Expr A) (Expr B)
            -> $ Expr Unit
            :generics A B
          :tags $ #{} :control :macro :test
          :tests $ []
            %{} 'TestEntry (:name |compares-values)
              :code $ quote $ is= ([] 1 2) ([] 1 2)
              :tags $ #{} :unit
            %{} 'TestEntry (:expect-trap true) (:name |rejects-different-values)
              :code $ quote $ is= 1 2
              :tags $ #{} :unit
        'throws? $ %{} 'CodeEntry
          :doc "|Return true when evaluating an expression raises an error."
          :code $ quote $ defmacro throws? (body)
            quasiquote $ try
              &let () ~body false
              fn (error) true
          :examples $ []
            quote $ assert= true $ throws? (raise |boom)
            quote $ assert= false $ throws? 42
          :schema $ quote $ Macro (Expr T)
            -> $ Expr Bool
            :generics T
          :tags $ #{} :control :macro :test
          :tests $ []
            %{} 'TestEntry (:name |detects-raised-errors)
              :code $ quote $ assert= true
                throws? $ raise |boom
              :tags $ #{} :unit
            %{} 'TestEntry (:name |detects-success)
              :code $ quote $ is= false (throws? true)
              :tags $ #{} :unit
      :ns $ %{} 'NsEntry
        :doc "|Built-in assertions for definition-attached tests run by `calcit test`."
        :code $ quote $ ns calcit.test

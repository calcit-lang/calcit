
{}
  :about "|Machine-generated snapshot. Do not edit directly — changes will be overwritten. Use `calcit query` to inspect and `calcit edit`/`calcit tree` to modify. Run `calcit docs agents --contract` before mutations; use `--full` for first orientation or changed contract digest. Manual edits must follow format and schema conventions, then run `calcit edit format`."
  :package |pricing
  :entries $ {} $ :default
    {}
      :description "|Polyglot WASI Component pricing evaluator example"
      :init-fn 'pricing.main/main!
      :mode :native
      :reload-fn 'pricing.main/reload!
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'pricing.core $ %{} 'FileEntry
      :defs $ {}
        'CustomerTier $ %{} 'CodeEntry (:doc "|Customer pricing tier.")
          :code $ quote $ defenum CustomerTier (:enterprise) (:pro) (:standard)
          :examples $ []
          :schema $ quote EnumDef
        'LineItem $ %{} 'CodeEntry (:doc "|One priced line item in an order.")
          :code $ quote $ defstruct LineItem (:quantity Number) (:sku String) (:unit-price-cents Number)
          :examples $ []
          :schema $ quote StructDef
        'OrderInput $ %{} 'CodeEntry
          :doc "|Input order payload evaluated by the pricing component."
          :code $ quote $ defstruct OrderInput
            :coupon $ Option String
            :items $ List pricing.core/LineItem
            :order-id String
            :tier pricing.core/CustomerTier
          :examples $ []
          :schema $ quote StructDef
        'Quote $ %{} 'CodeEntry
          :doc "|Computed pricing quote returned on valid orders."
          :code $ quote $ defstruct Quote
            :applied-coupon $ Option String
            :discount-cents Number
            :line-count Number
            :order-id String
            :subtotal-cents Number
            :total-cents Number
          :examples $ []
          :schema $ quote StructDef
        'QuoteError $ %{} 'CodeEntry
          :doc "|Typed validation or coupon error returned by evaluate-quote."
          :code $ quote $ defenum QuoteError (:empty-items) (:invalid-coupon String) (:invalid-item String) (:invalid-order-id)
          :examples $ []
          :schema $ quote EnumDef
        'evaluate-quote $ %{} 'CodeEntry
          :doc "|Evaluate an OrderInput and return a Quote or typed QuoteError."
          :code $ quote $ defn evaluate-quote (order)
            let
                order-id $ :order-id order
                items $ :items order
                line-count $ &list:count items
              if (= order-id |)
                Result :err $ QuoteError :invalid-order-id
                if (= line-count 0)
                  Result :err $ QuoteError :empty-items
                  match (sum-items-loop items 0 line-count 0)
                    (:err err) (Result :err err)
                    (:ok subtotal-cents)
                      match
                        resolve-coupon-discount (:coupon order) (:tier order)
                        (:err err) (Result :err err)
                        (:ok coupon-pct)
                          let
                              raw-pct $ &+
                                tier-discount-percent $ :tier order
                                , coupon-pct
                              total-pct $ if (> raw-pct 40) 40 raw-pct
                              discount-cents $ round $ &/ (&* subtotal-cents total-pct) 100
                              total-cents $ &- subtotal-cents discount-cents
                            Result :ok $ Quote :applied-coupon (:coupon order) :discount-cents discount-cents :line-count line-count :order-id order-id :subtotal-cents subtotal-cents :total-cents total-cents
          :examples $ []
          :schema $ quote $ Fn pricing.core/OrderInput
            -> $ Result pricing.core/Quote pricing.core/QuoteError
          :tests $ []
            %{} 'TestEntry (:name |valid-order-with-coupon)
              :code $ quote $ let
                  items $ [] (LineItem :quantity 2 :sku |widget-a :unit-price-cents 1500) (LineItem :quantity 1 :sku |widget-b :unit-price-cents 2000)
                  order $ OrderInput :coupon (Option :some |SAVE10) :items items :order-id |ord-100 :tier $ CustomerTier :pro
                assert=
                  Result :ok $ Quote :applied-coupon (Option :some |SAVE10) :discount-cents 1000 :line-count 2 :order-id |ord-100 :subtotal-cents 5000 :total-cents 4000
                  evaluate-quote order
              :tags $ #{} :unit
            %{} 'TestEntry (:name |valid-order-no-coupon)
              :code $ quote $ let
                  items $ [] $ LineItem :quantity 3 :sku |bolt-m4 :unit-price-cents 100
                  order $ OrderInput :coupon (Option :none) :items items :order-id |ord-101 :tier $ CustomerTier :standard
                assert=
                  Result :ok $ Quote :applied-coupon (Option :none) :discount-cents 0 :line-count 1 :order-id |ord-101 :subtotal-cents 300 :total-cents 300
                  evaluate-quote order
              :tags $ #{} :unit
            %{} 'TestEntry (:name |caps-combined-discount)
              :code $ quote $ let
                  items $ [] $ LineItem :quantity 1 :sku |suite :unit-price-cents 10000
                  order $ OrderInput :coupon (Option :some |VIP20) :items items :order-id |ord-102 :tier $ CustomerTier :enterprise
                assert=
                  Result :ok $ Quote :applied-coupon (Option :some |VIP20) :discount-cents 4000 :line-count 1 :order-id |ord-102 :subtotal-cents 10000 :total-cents 6000
                  evaluate-quote order
              :tags $ #{} :unit
            %{} 'TestEntry (:name |rejects-empty-order-id)
              :code $ quote $ let
                  items $ [] $ LineItem :quantity 1 :sku |widget-a :unit-price-cents 500
                  order $ OrderInput :coupon (Option :none) :items items :order-id | :tier $ CustomerTier :standard
                assert=
                  Result :err $ QuoteError :invalid-order-id
                  evaluate-quote order
              :tags $ #{} :unit
            %{} 'TestEntry (:name |rejects-empty-items)
              :code $ quote $ let
                  empty-items $ []
                  order $ OrderInput :coupon (Option :none) :items empty-items :order-id |ord-103 :tier $ CustomerTier :standard
                assert=
                  Result :err $ QuoteError :empty-items
                  evaluate-quote order
              :tags $ #{} :unit
            %{} 'TestEntry (:name |rejects-invalid-item-and-coupon)
              :code $ quote $ let
                  bad-qty-items $ [] $ LineItem :quantity 0 :sku |bad-sku :unit-price-cents 500
                  bad-qty-order $ OrderInput :coupon (Option :none) :items bad-qty-items :order-id |ord-104 :tier $ CustomerTier :standard
                  ok-items $ [] $ LineItem :quantity 1 :sku |good-sku :unit-price-cents 500
                  vip-std-order $ OrderInput :coupon (Option :some |VIP20) :items ok-items :order-id |ord-105 :tier $ CustomerTier :standard
                  unknown-coupon-order $ OrderInput :coupon (Option :some |BADCODE) :items ok-items :order-id |ord-106 :tier $ CustomerTier :pro
                assert=
                  Result :err $ QuoteError :invalid-item |bad-sku
                  evaluate-quote bad-qty-order
                assert=
                  Result :err $ QuoteError :invalid-coupon "|VIP20 requires pro or enterprise tier"
                  evaluate-quote vip-std-order
                assert=
                  Result :err $ QuoteError :invalid-coupon |BADCODE
                  evaluate-quote unknown-coupon-order
              :tags $ #{} :unit
        'format-quote-summary $ %{} 'CodeEntry
          :doc "|Format a Quote record as a human-readable summary string."
          :code $ quote $ defn format-quote-summary (q)
            let
                coupon-suffix $ match (:applied-coupon q)
                  (:some code) (&str:concat "| coupon=" code)
                  (:none) |
              str (:order-id q) "| items=" (:line-count q) "| total=" (:total-cents q) "|c saved=" (:discount-cents q) |c coupon-suffix
          :examples $ []
          :schema $ quote $ Fn pricing.core/Quote (-> String)
          :tests $ [] $ %{} 'TestEntry (:name |formats-with-and-without-coupon)
            :code $ quote $ do
              let
                  q1 $ Quote :applied-coupon (Option :some |SAVE10) :discount-cents 1000 :line-count 2 :order-id |ord-100 :subtotal-cents 5000 :total-cents 4000
                  q2 $ Quote :applied-coupon (Option :none) :discount-cents 0 :line-count 1 :order-id |ord-101 :subtotal-cents 300 :total-cents 300
                assert= "|ord-100 items=2 total=4000c saved=1000c coupon=SAVE10" $ format-quote-summary q1
                assert= "|ord-101 items=1 total=300c saved=0c" $ format-quote-summary q2
            :tags $ #{} :unit
        'resolve-coupon-discount $ %{} 'CodeEntry
          :doc "|Validate optional coupon code against customer tier."
          :code $ quote $ defn resolve-coupon-discount (coupon tier)
            match coupon
              (:none) (Result :ok 0)
              (:some code)
                if (= code |SAVE10) (Result :ok 10)
                  if (= code |VIP20)
                    match tier
                      (:standard)
                        Result :err $ QuoteError :invalid-coupon "|VIP20 requires pro or enterprise tier"
                      _ $ Result :ok 20
                    Result :err $ QuoteError :invalid-coupon code
          :examples $ []
          :schema $ quote $ Fn (Option String) pricing.core/CustomerTier
            -> $ Result Number pricing.core/QuoteError
        'sum-items-loop $ %{} 'CodeEntry
          :doc "|Validate line items and accumulate subtotal in cents."
          :code $ quote $ defn sum-items-loop (items idx total acc-cents)
            if (>= idx total) (Result :ok acc-cents)
              let
                  item $ &list:nth items idx
                  sku $ :sku item
                  qty $ :quantity item
                  price $ :unit-price-cents item
                if (= sku |)
                  Result :err $ QuoteError :invalid-item "|empty sku"
                  if
                    or (<= qty 0) (< price 0)
                    Result :err $ QuoteError :invalid-item sku
                    recur items (&+ idx 1) total $ &+ acc-cents $ &* qty price
          :examples $ []
          :schema $ quote $ Fn (List pricing.core/LineItem) Number Number Number
            -> $ Result Number pricing.core/QuoteError
        'tier-discount-percent $ %{} 'CodeEntry
          :doc "|Return percentage discount (0, 10, 20) for a customer tier."
          :code $ quote $ defn tier-discount-percent (tier)
            match tier
              (:enterprise) 20
              (:pro) 10
              (:standard) 0
          :examples $ []
          :schema $ quote $ Fn pricing.core/CustomerTier (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |tier-rates)
            :code $ quote $ do
              assert= 0 $ tier-discount-percent $ CustomerTier :standard
              assert= 10 $ tier-discount-percent $ CustomerTier :pro
              assert= 20 $ tier-discount-percent $ CustomerTier :enterprise
            :tags $ #{} :unit
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns pricing.core
    'pricing.main $ %{} 'FileEntry
      :defs $ {}
        'evaluate-quote $ %{} 'CodeEntry
          :doc "|Component export: evaluate an OrderInput and return Quote or QuoteError."
          :code $ quote $ defwasm-export evaluate-quote (order) (core/evaluate-quote order)
          :examples $ []
          :schema $ quote $ Fn pricing.core/OrderInput
            -> $ Result pricing.core/Quote pricing.core/QuoteError
        'format-quote-summary $ %{} 'CodeEntry
          :doc "|Component export: format a Quote record as a summary string."
          :code $ quote $ defwasm-export format-quote-summary (q) (core/format-quote-summary q)
          :examples $ []
          :schema $ quote $ Fn pricing.core/Quote (-> String)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'tier-discount-percent $ %{} 'CodeEntry
          :doc "|Component export: return percentage discount for a CustomerTier."
          :code $ quote $ defwasm-export tier-discount-percent (tier) (core/tier-discount-percent tier)
          :examples $ []
          :schema $ quote $ Fn pricing.core/CustomerTier (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns pricing.main
          :require $ pricing.core :as core

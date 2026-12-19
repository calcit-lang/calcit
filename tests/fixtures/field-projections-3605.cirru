{}
  :package |demo
  :entries $ {}
    :default $ {} (:init-fn 'demo.main/main!) (:reload-fn 'demo.main/main!) (:mode :js) (:target :browser)
      :modules $ []
  :files $ {}
    'demo.main $ %{} 'FileEntry
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.main
      :defs $ {}
        'BoxPair $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct BoxPair ([] T U) (:first T) (:second U)
          :schema $ quote StructDef
        'Inner $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Inner ([] T) (:val T) (:label String)
          :schema $ quote StructDef
        'Outer $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Outer ([] T) (:inner (Inner T)) (:count Number)
          :schema $ quote StructDef
        'Payload $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Payload ([] T U) (:num T) (:pair T U)
          :schema $ quote EnumDef
        'Homo $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Homo ([] T) (:a T) (:b T T)
          :schema $ quote EnumDef
        'ok-read-first $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn ok-read-first (p) (:first p)
          :schema $ quote $ Fn (BoxPair A B) (-> A) (:generics A B)
        'ok-assoc-first $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn ok-assoc-first (p v) (assoc p :first v)
          :schema $ quote $ Fn (BoxPair A B) A (-> (BoxPair A B)) (:generics A B)
        'ok-update-first $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn ok-update-first (p f) (update p :first f)
          :schema $ quote $ Fn (BoxPair A B) (Fn A (-> A)) (-> (BoxPair A B)) (:generics A B)
        'ok-update-concrete $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn ok-update-concrete (p)
            update p :first $ fn (x) (&+ x 1)
          :schema $ quote $ Fn (BoxPair Number String) (-> (BoxPair Number String))
        'bad-update-callback-ret $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bad-update-callback-ret (p)
            update p :first $ fn (x) |oops
          :schema $ quote $ Fn (BoxPair Number String) (-> (BoxPair Number String))
        'bad-with-multi $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bad-with-multi (p bad-str bad-num)
            &struct:with p :first bad-str :second bad-num
          :schema $ quote $ Fn (BoxPair Number String) String Number (-> (BoxPair Number String))
        'bad-map-assoc-multi $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bad-map-assoc-multi (m bad-val)
            &map:assoc m :a 1 :b bad-val
          :schema $ quote $ Fn (Map Tag Number) String (-> (Map Tag Number))
        'ok-enum-nth $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn ok-enum-nth (x) (&enum:nth x 1)
          :schema $ quote $ Fn (Payload Number String) (-> Number)
        'bad-enum-nth-forged $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bad-enum-nth-forged (x) (&enum:nth x 1)
          :schema $ quote $ Fn (Payload Number String) (-> String)
        'bad-enum-assoc-slot $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bad-enum-assoc-slot (x) (&enum:assoc x 1 |bad)
          :schema $ quote $ Fn (Payload Number String) (-> (Payload Number String))
        'ok-enum-params $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn ok-enum-params (x) (&enum:params x)
          :schema $ quote $ Fn (Homo Number) (-> (List Number))
        'bad-enum-params-forged $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bad-enum-params-forged (x) (&enum:params x)
          :schema $ quote $ Fn (Homo Number) (-> (List String))
        'ok-get-in-nested $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn ok-get-in-nested (o) (&get-in o ([] :inner :val))
          :schema $ quote $ Fn (Outer Number) (-> (Option Number))
        'bad-get-in-forged $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bad-get-in-forged (o) (&get-in o ([] :inner :val))
          :schema $ quote $ Fn (Outer Number) (-> (Option String))
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () &unit
          :schema $ quote $ Fn (-> Unit)

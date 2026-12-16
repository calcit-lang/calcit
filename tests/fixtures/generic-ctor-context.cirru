
{}
  :about "|Machine-generated snapshot. Do not edit directly — changes will be overwritten. Use `calcit query` to inspect and `calcit edit`/`calcit tree` to modify. Run `calcit docs agents --contract` before mutations; use `--full` for first orientation or changed contract digest. Manual edits must follow format and schema conventions, then run `calcit edit format`."
  :package |demo
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.main/main!) (:mode :native) (:reload-fn 'demo.main/main!) (:target :native)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.main
    %{} 'FileEntry
      :defs $ {}
        'Box $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Box (:generics T) (:val T)
          :examples $ []
          :schema $ quote StructDef
        'BoxEnum $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum BoxEnum (:generics T) (:val T) (:empty)
          :examples $ []
          :schema $ quote EnumDef
        'Color $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Color (:red) (:green) (:rgb Number Number Number)
          :examples $ []
          :schema $ quote EnumDef
        'eq-generic-enum-lhs $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn eq-generic-enum-lhs ()
            = (BoxEnum :val :red)
              BoxEnum :val $ Color :red
          :examples $ []
          :schema $ quote $ Fn (-> Bool)
          :tests $ [] $ %{} 'TestEntry (:name |generic-enum-lhs)
            :code $ quote $ assert= true (eq-generic-enum-lhs)
            :tags $ #{} :unit
        'eq-generic-struct-lhs $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn eq-generic-struct-lhs ()
            = (Box :val :red)
              Box :val $ Color :red
          :examples $ []
          :schema $ quote $ Fn (-> Bool)
          :tests $ [] $ %{} 'TestEntry (:name |generic-struct-lhs)
            :code $ quote $ assert= true (eq-generic-struct-lhs)
            :tags $ #{} :unit
        'eq-nested-some-lhs $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn eq-nested-some-lhs ()
            =
              Some $ Some :red
              Some $ Some $ Color :red
          :examples $ []
          :schema $ quote $ Fn (-> Bool)
          :tests $ [] $ %{} 'TestEntry (:name |nested-some-lhs)
            :code $ quote $ assert= true (eq-nested-some-lhs)
            :tags $ #{} :unit
        'eq-none-lhs $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn eq-none-lhs ()
            = (Option :none)
              Some $ Color :red
          :examples $ []
          :schema $ quote $ Fn (-> Bool)
          :tests $ [] $ %{} 'TestEntry (:name |none-lhs)
            :code $ quote $ assert= false (eq-none-lhs)
            :tags $ #{} :unit
        'eq-result-err-lhs $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn eq-result-err-lhs ()
            = (Result :err :red)
              Result :err $ Color :red
          :examples $ []
          :schema $ quote $ Fn (-> Bool)
          :tests $ [] $ %{} 'TestEntry (:name |result-err-lhs)
            :code $ quote $ assert= true (eq-result-err-lhs)
            :tags $ #{} :unit
        'eq-result-ok-lhs $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn eq-result-ok-lhs ()
            = (Result :ok :red)
              Result :ok $ Color :red
          :examples $ []
          :schema $ quote $ Fn (-> Bool)
          :tests $ [] $ %{} 'TestEntry (:name |result-ok-lhs)
            :code $ quote $ assert= true (eq-result-ok-lhs)
            :tags $ #{} :unit
        'eq-some-empty-list-lhs $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn eq-some-empty-list-lhs ()
            =
              Some $ []
              Some $ [] $ Color :red
          :examples $ []
          :schema $ quote $ Fn (-> Bool)
          :tests $ [] $ %{} 'TestEntry (:name |some-empty-list-lhs)
            :code $ quote $ assert= false (eq-some-empty-list-lhs)
            :tags $ #{} :unit
        'eq-some-lhs $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn eq-some-lhs ()
            = (Some :red)
              Some $ Color :red
          :examples $ []
          :schema $ quote $ Fn (-> Bool)
          :tests $ [] $ %{} 'TestEntry (:name |some-lhs)
            :code $ quote $ assert= true (eq-some-lhs)
            :tags $ #{} :unit
        'eq-some-rhs $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn eq-some-rhs ()
            =
              Some $ Color :red
              Some :red
          :examples $ []
          :schema $ quote $ Fn (-> Bool)
          :tests $ [] $ %{} 'TestEntry (:name |some-rhs)
            :code $ quote $ assert= true (eq-some-rhs)
            :tags $ #{} :unit
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            assert= true $ eq-some-lhs
            assert= true $ eq-some-rhs
            assert= true $ eq-result-ok-lhs
            assert= true $ eq-result-err-lhs
            assert= false $ eq-none-lhs
            assert= true $ eq-generic-enum-lhs
            assert= true $ eq-generic-struct-lhs
            assert= false $ eq-some-empty-list-lhs
            assert= true $ eq-nested-some-lhs
            assert= true $ same-some-lhs
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'same-some-lhs $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn same-some-lhs ()
            same? (Some :red)
              Some $ Color :red
          :examples $ []
          :schema $ quote $ Fn (-> Bool)
          :tests $ [] $ %{} 'TestEntry (:name |user-generic-fn-some-lhs)
            :code $ quote $ assert= true (same-some-lhs)
            :tags $ #{} :unit
        'same? $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn same? (a b) (= a b)
          :examples $ []
          :schema $ quote $ Fn T T (-> Bool) (:generics T)
            :where $ T Eq
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.main

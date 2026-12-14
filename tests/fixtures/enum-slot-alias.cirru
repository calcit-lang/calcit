
{}
  :about "|Machine-generated snapshot. Do not edit directly — changes will be overwritten. Use `calcit query` to inspect and `calcit edit`/`calcit tree` to modify. Run `calcit docs agents --contract` before mutations; use `--full` for first orientation or changed contract digest. Manual edits must follow format and schema conventions, then run `calcit edit format`."
  :package |app
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!)
      :feature-policy $ {} (:dynamic :allow)
      :modules $ []
      :type-slots $ {} $ :dispatch-op 'app.main/Op
    :inferred $ {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!)
      :feature-policy $ {} (:dynamic :allow)
      :modules $ []
      :type-slots $ {} $ :dispatch-op 'app.main/InferredOp
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'InferredOp $ %{} 'CodeEntry (:doc |)
          :code $ quote $ def InferredOp app.ops/Representative
          :examples $ []
        'Op $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Op (:kind Tag)
          :examples $ []
          :schema $ quote StructDef
        'Sample $ %{} 'CodeEntry (:doc |)
          :code $ quote $ def Sample $ Op :kind :sample
          :examples $ []
          :schema $ quote AnyStruct
        'accept $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn accept (f)
            f $ Op :kind :sample
          :examples $ []
          :schema $ quote $ Fn
            Fn *dispatch-op $ -> Unit
            -> Unit
        'callback $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn callback (op)
            assert= (Op :kind :sample) op
          :examples $ []
          :schema $ quote $ Fn AnyStruct (-> Unit) (:open :reflect)
        'forward $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn forward (op) (callback op)
          :examples $ []
          :schema $ quote $ Fn *dispatch-op (-> Unit)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () (accept callback)
            forward $ Op :kind :sample
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
          :tests $ []
            %{} 'TestEntry (:name |enum-callback-through-slot)
              :code $ quote $ assert= &unit (accept callback)
              :tags $ #{} :type-slot :unit
            %{} 'TestEntry (:name |slot-callback-forwards-to-enum)
              :code $ quote $ assert= &unit
                forward $ Op :kind :sample
              :tags $ #{} :type-slot :unit
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main (:require)
    'app.ops $ %{} 'FileEntry
      :defs $ {} $ 'Representative
        %{} 'CodeEntry (:doc |)
          :code $ quote $ def Representative $ app.main/Op :kind :sample
          :examples $ []
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.ops
          :require $ app.main :as app.main
        :code $ quote $ ns app.ops

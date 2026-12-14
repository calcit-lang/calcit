
{}
  :about "|Machine-generated snapshot. Do not edit directly — changes will be overwritten. Use `calcit query` to inspect and `calcit edit`/`calcit tree` to modify. Run `calcit docs agents --contract` before mutations; use `--full` for first orientation or changed contract digest. Manual edits must follow format and schema conventions, then run `calcit edit format`."
  :package |demo
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.main/main!) (:mode :native) (:reload-fn 'demo.main/main!)
      :feature-policy $ {} (:dynamic :allow)
      :modules $ []
      :type-slots $ {} $ :dispatch-op 'demo.main/ViewDispatch
  :files $ {} $ 'demo.main
    %{} 'FileEntry
      :defs $ {}
        'RemoteOp $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct RemoteOp (:send String)
          :examples $ []
          :schema $ quote StructDef
        'ViewDispatch $ %{} 'CodeEntry (:doc |)
          :code $ quote $ def ViewDispatch
            RemoteOp :send |init
          :examples $ []
          :schema $ quote AnyStruct
        'forward $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn forward (f value)
            hint-fn $ Fn
              Fn *dispatch-op $ -> Unit
              , demo.main/RemoteOp $ -> Unit
            f value
          :examples $ []
        'invoke $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn invoke (f)
            hint-fn $ Fn
              Fn *dispatch-op $ -> Unit
              -> Unit
            f $ RemoteOp :send |hello
          :examples $ []
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.main

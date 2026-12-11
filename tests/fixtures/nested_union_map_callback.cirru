
{}
  :about "|Machine-generated snapshot. Do not edit directly — changes will be overwritten. Use `calcit query` to inspect and `calcit edit`/`calcit tree` to modify. Run `calcit docs agents --contract` before mutations; use `--full` for first orientation or changed contract digest. Manual edits must follow format and schema conventions, then run `calcit edit format`."
  :package |app
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!) (:target :native)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.lib $ %{} 'FileEntry
      :defs $ {} $ 'call-lib
        %{} 'CodeEntry (:doc |)
          :code $ quote $ defn call-lib () (println "|Calling lib") &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.lib
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'Response $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defunion Response (Map Tag app.main/ResponseField)
            Fn
              Fn (Map Tag app.main/ResponseField) (-> Unit)
              -> Unit
          :examples $ []
          :schema $ quote UnionDef
        'ResponseField $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defunion ResponseField Number String (Map String String)
          :examples $ []
          :schema $ quote UnionDef
        'choose $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn choose (method)
            match method
              |POST $ fn (send!)
                hint-fn $ Fn
                  Fn (Map Tag app.main/ResponseField) (-> Unit)
                  -> Unit
                send! $ {} (:code 200) (:body |ok)
              |GET $ {} (:code 200) (:body |ok)
              _ $ {} (:code 404) (:body |missing)
          :examples $ []
          :schema $ quote $ Fn String (-> app.main/Response)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () (choose |POST) (choose |GET) &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
          :require $ app.lib :refer $ call-lib

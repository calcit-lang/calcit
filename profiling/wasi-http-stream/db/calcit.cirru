
{}
  :about "|Machine-generated snapshot. Do not edit directly — changes will be overwritten. Use `calcit query` to inspect and `calcit edit`/`calcit tree` to modify. Run `calcit docs agents --contract` before mutations; use `--full` for first orientation or changed contract digest. Manual edits must follow format and schema conventions, then run `calcit edit format`."
  :package |stream-probe
  :entries $ {} $ :default
    {} (:description "|WASI HTTP streaming reference") (:init-fn 'stream-probe.main/main!) (:mode :native) (:reload-fn 'stream-probe.main/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'stream-probe.main
    %{} 'FileEntry
      :defs $ {}
        'DbError $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum DbError (:backend String) (:capability-denied String) (:constraint-violation String) (:decode-error String) (:invalid-query String) (:timeout String) (:tx-error String) (:unsupported String)
          :examples $ []
          :schema $ quote EnumDef
        'epoch-millis $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export epoch-millis (seconds nanos)
            + (* seconds 1000)
              floor $ / nanos 1000000
          :examples $ []
          :schema $ quote $ Fn Int64 UInt32 (-> Number)
        'invert-byte $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export invert-byte (b) (- 255 b)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'kv-get $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-import kv-get (key) |calcit:db/kv@0.1.0 |get
          :examples $ []
          :schema $ quote $ Fn String
            -> $ Result (Option Buffer) stream-probe.main/DbError
        'kv-set $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-import kv-set (key value ttl-ms) |calcit:db/kv@0.1.0 |set
          :examples $ []
          :schema $ quote $ Fn String Buffer (Option UInt64)
            -> $ Result Unit stream-probe.main/DbError
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'route-status $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export route-status (path)
            if (= path |/echo)
              match (kv-get |app:seed)
                (:err _) 403
                (:ok result)
                  match result
                    (:none) 404
                    (:some value)
                      if
                        = value $ &buffer 0 255 65
                        store-sample
                        , 422
              , 404
          :examples $ []
          :schema $ quote $ Fn String (-> Number)
        'secure-bytes $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-import secure-bytes (size) |wasi:random/random@0.3.2 |get-random-bytes
          :examples $ []
          :schema $ quote $ Fn UInt64 (-> Buffer)
        'store-sample $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn store-sample ()
            match (number->uint64 16)
              (:err reason) (raise reason)
              (:ok size)
                match
                  kv-set |app:sample (secure-bytes size) None
                  (:err _) 403
                  (:ok _) 201
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns stream-probe.main

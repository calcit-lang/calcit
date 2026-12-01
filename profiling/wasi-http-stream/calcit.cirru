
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
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'route-status $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export route-status (path)
            if (= path |/echo) 201 404
          :examples $ []
          :schema $ quote $ Fn String (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns stream-probe.main

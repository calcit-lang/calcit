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
        'ok-buffer-empty $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn ok-buffer-empty () (&buffer)
          :schema $ quote $ Fn (-> Buffer)
        'ok-buffer-mixed $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn ok-buffer-mixed (n hex) (&buffer n hex 255 |0a)
          :schema $ quote $ Fn Number String (-> Buffer)
        'ok-buffer-byte-union $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn ok-buffer-byte-union (b) (&buffer b)
          :schema $ quote $ Fn BufferByte (-> Buffer)
        'bad-buffer-bool $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bad-buffer-bool () (&buffer true)
          :schema $ quote $ Fn (-> Buffer)
        'bad-buffer-tag $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bad-buffer-tag () (&buffer :ok)
          :schema $ quote $ Fn (-> Buffer)
        'bad-buffer-unit $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bad-buffer-unit () (&buffer &unit)
          :schema $ quote $ Fn (-> Buffer)
        'bad-buffer-list $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bad-buffer-list () (&buffer ([] 1))
          :schema $ quote $ Fn (-> Buffer)
        'ok-buf-list-freeze $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn ok-buf-list-freeze ()
            let
                buf $ &buf-list:new
              &buf-list:push buf 1
              &buf-list:count buf
          :schema $ quote $ Fn (-> Number)
        'bad-buf-list-non-buf-list $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bad-buf-list-non-buf-list () (&buf-list:to-list ([] 1 2))
          :schema $ quote $ Fn (-> (List Dynamic)) (:open :reflect)
        'bad-buf-list-number $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bad-buf-list-number () (&buf-list:to-list 1)
          :schema $ quote $ Fn (-> (List Dynamic)) (:open :reflect)
        'ok-fs-read-dir-4 $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn ok-fs-read-dir-4 (path)
            &fs-read-dir Result FsPath path "|read failed"
          :schema $ quote $ Fn String (-> (Result (List FsPath) String)) (:features :io)
        'ok-fs-read-dir-5 $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn ok-fs-read-dir-5 (path recursive?)
            &fs-read-dir Result FsPath path "|walk failed" recursive?
          :schema $ quote $ Fn String Bool (-> (Result (List FsPath) String)) (:features :io)
        'bad-fs-read-dir-path $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bad-fs-read-dir-path ()
            &fs-read-dir Result FsPath 123 "|read failed"
          :schema $ quote $ Fn (-> (Result (List FsPath) String)) (:features :io)
        'bad-fs-read-dir-recursive $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bad-fs-read-dir-recursive (path)
            &fs-read-dir Result FsPath path "|walk failed" |yes
          :schema $ quote $ Fn String (-> (Result (List FsPath) String)) (:features :io)
        'ok-ffi-response-ops $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn ok-ffi-response-ops (raw)
            let
                resp $ ffi:response raw
              fn () $ .resolve! resp :ok
          :schema $ quote $ Fn NativeAsyncCapability (-> (Fn (-> Unit)))
        'ok-ffi-task-ops $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn ok-ffi-task-ops (raw)
            let
                task $ ffi:task raw
              fn () $ .cancel-with! task :shutdown
          :schema $ quote $ Fn NativeAsyncCapability (-> (Fn (-> Unit)))
        'bad-ffi-response-number $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bad-ffi-response-number () (ffi:response 123)
          :schema $ quote $ Fn (-> FfiResponse)
        'bad-ffi-task-string $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bad-ffi-task-string () (ffi:task |bad)
          :schema $ quote $ Fn (-> FfiTask)
        'bad-ffi-response-unit $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bad-ffi-response-unit () (ffi:response &unit)
          :schema $ quote $ Fn (-> FfiResponse)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () &unit
          :schema $ quote $ Fn (-> Unit)

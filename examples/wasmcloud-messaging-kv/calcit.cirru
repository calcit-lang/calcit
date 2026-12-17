
{}
  :about "|Machine-generated snapshot. Do not edit directly — changes will be overwritten. Use `calcit query` to inspect and `calcit edit`/`calcit tree` to modify. Run `calcit docs agents --contract` before mutations; use `--full` for first orientation or changed contract digest. Manual edits must follow format and schema conventions, then run `calcit edit format`."
  :package |app
  :entries $ {} $ :default
    {}
      :description "|Stateless pure-Calcit wasmCloud messaging + keyvalue component example"
      :init-fn 'app.main/main!
      :mode :native
      :reload-fn 'app.main/reload!
      :target :wasm
      :feature-policy $ {} (:ambient-io :error) (:dynamic :error) (:global-state :error) (:trap :error)
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'app.main
    %{} 'FileEntry
      :defs $ {}
        'BrokerMessage $ %{} 'CodeEntry (:doc "|wasmCloud messaging broker-message record.")
          :code $ quote $ defstruct BrokerMessage (:subject String)
            :reply-to $ Option String
            :body Buffer
          :examples $ []
          :schema $ quote StructDef
        'Bucket $ %{} 'CodeEntry
          :doc "|Opaque WIT resource handle for wasi:keyvalue/store@0.2.0-draft.bucket."
          :code $ quote $ defstruct Bucket
          :examples $ []
          :ffi $ {} $ :wasm
            {} (:interface |wasi:keyvalue/store@0.2.0-draft) (:resource |bucket)
          :schema $ quote StructDef
        'KvCommand $ %{} 'CodeEntry
          :doc "|Parsed messaging subject command routed to keyvalue operations."
          :code $ quote $ defenum KvCommand (:set String) (:get String) (:delete String) (:exists String)
          :examples $ []
          :schema $ quote EnumDef
        'KvError $ %{} 'CodeEntry (:doc "|wasi:keyvalue/store@0.2.0-draft error variant.")
          :code $ quote $ defenum KvError (:no-such-store) (:access-denied) (:other String)
          :examples $ []
          :schema $ quote EnumDef
        'bucket-delete $ %{} 'CodeEntry (:doc "|Delete a key from a borrowed keyvalue bucket.")
          :code $ quote $ defwasm-import bucket-delete (b key) |wasi:keyvalue/store@0.2.0-draft |[method]bucket.delete
          :examples $ []
          :schema $ quote $ Fn Bucket String
            -> $ Result Unit KvError
        'bucket-exists $ %{} 'CodeEntry
          :doc "|Check whether a key exists in a borrowed keyvalue bucket."
          :code $ quote $ defwasm-import bucket-exists (b key) |wasi:keyvalue/store@0.2.0-draft |[method]bucket.exists
          :examples $ []
          :schema $ quote $ Fn Bucket String
            -> $ Result Bool KvError
        'bucket-get $ %{} 'CodeEntry (:doc "|Read a key from a borrowed keyvalue bucket.")
          :code $ quote $ defwasm-import bucket-get (b key) |wasi:keyvalue/store@0.2.0-draft |[method]bucket.get
          :examples $ []
          :schema $ quote $ Fn Bucket String
            -> $ Result (Option Buffer) KvError
        'bucket-set $ %{} 'CodeEntry
          :doc "|Write a key/value entry into a borrowed keyvalue bucket."
          :code $ quote $ defwasm-import bucket-set (b key value) |wasi:keyvalue/store@0.2.0-draft |[method]bucket.set
          :examples $ []
          :schema $ quote $ Fn Bucket String Buffer
            -> $ Result Unit KvError
        'format-kv-error $ %{} 'CodeEntry
          :doc "|Format a KvError variant into a readable error string."
          :code $ quote $ defn format-kv-error (err)
            match err
              (:no-such-store) |kv:no-such-store
              (:access-denied) |kv:access-denied
              (:other msg) (str |kv:other: msg)
          :examples $ []
          :schema $ quote $ Fn KvError (-> String)
          :tests $ [] $ %{} 'TestEntry (:name |formats-all-kv-error-variants)
            :code $ quote $ do
              assert= |kv:no-such-store $ format-kv-error $ KvError :no-such-store
              assert= |kv:access-denied $ format-kv-error $ KvError :access-denied
              assert= |kv:other:timeout $ format-kv-error $ KvError :other |timeout
            :tags $ #{} :unit
        'handle-message $ %{} 'CodeEntry
          :doc "|Exported wasmcloud:messaging/handler@0.2.0#handle-message entrypoint."
          :code $ quote $ defwasm-export handle-message (msg)
            match
              parse-command $ :subject msg
              (:err reason) (Result :err reason)
              (:ok cmd)
                match (kv-open |default)
                  (:err err)
                    Result :err $ format-kv-error err
                  (:ok bucket)
                    let
                        reply-opt $ :reply-to msg
                        body $ :body msg
                      match cmd
                        (:set key)
                          match (bucket-set bucket key body)
                            (:err err)
                              Result :err $ format-kv-error err
                            (:ok _) (maybe-reply reply-opt body)
                        (:get key)
                          match (bucket-get bucket key)
                            (:err err)
                              Result :err $ format-kv-error err
                            (:ok val-opt)
                              match val-opt
                                (:none)
                                  Result :err $ str |key-not-found: key
                                (:some bytes) (maybe-reply reply-opt bytes)
                        (:delete key)
                          match (bucket-delete bucket key)
                            (:err err)
                              Result :err $ format-kv-error err
                            (:ok _)
                              maybe-reply reply-opt $ .to-utf8-bytes |deleted
                        (:exists key)
                          match (bucket-exists bucket key)
                            (:err err)
                              Result :err $ format-kv-error err
                            (:ok present)
                              maybe-reply reply-opt $ .to-utf8-bytes $ if present |true |false
          :examples $ []
          :ffi $ {} $ :wasm
            {} (:interface |wasmcloud:messaging/handler@0.2.0) (:symbol |handle-message)
          :schema $ quote $ Fn BrokerMessage
            -> $ Result Unit String
        'kv-open $ %{} 'CodeEntry
          :doc "|Open a named wasi:keyvalue bucket, returning an owned WIT resource."
          :code $ quote $ defwasm-import kv-open (identifier) |wasi:keyvalue/store@0.2.0-draft |open
          :examples $ []
          :schema $ quote $ Fn String
            -> $ Result Bucket KvError
        'main! $ %{} 'CodeEntry (:doc "|No-op native entry placeholder.")
          :code $ quote $ defn main! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'maybe-reply $ %{} 'CodeEntry
          :doc "|Publish a reply message when reply-to is present."
          :code $ quote $ defn maybe-reply (reply-opt payload)
            match reply-opt
              (:none) (Result :ok &unit)
              (:some target)
                publish-message $ BrokerMessage :subject target :reply-to None :body payload
          :examples $ []
          :schema $ quote $ Fn (Option String) Buffer
            -> $ Result Unit String
        'parse-command $ %{} 'CodeEntry
          :doc "|Parse a NATS subject like kv.set.<key>, kv.get.<key>, kv.delete.<key>, or kv.exists.<key>."
          :code $ quote $ defn parse-command (subject)
            cond
                .starts-with? subject |kv.set.
                let
                    key $ &str:slice subject 7
                  if (= key |) (Result :err |empty-key)
                    Result :ok $ KvCommand :set key
              (.starts-with? subject |kv.get.)
                let
                    key $ &str:slice subject 7
                  if (= key |) (Result :err |empty-key)
                    Result :ok $ KvCommand :get key
              (.starts-with? subject |kv.delete.)
                let
                    key $ &str:slice subject 10
                  if (= key |) (Result :err |empty-key)
                    Result :ok $ KvCommand :delete key
              (.starts-with? subject |kv.exists.)
                let
                    key $ &str:slice subject 10
                  if (= key |) (Result :err |empty-key)
                    Result :ok $ KvCommand :exists key
              true $ Result :err $ str |unsupported-subject: subject
          :examples $ []
          :schema $ quote $ Fn String
            -> $ Result KvCommand String
          :tests $ [] $ %{} 'TestEntry (:name |parses-valid-and-invalid-kv-subjects)
            :code $ quote $ do
              assert=
                Result :ok $ KvCommand :set |user:1
                parse-command |kv.set.user:1
              assert=
                Result :ok $ KvCommand :get |user:1
                parse-command |kv.get.user:1
              assert=
                Result :ok $ KvCommand :delete |user:1
                parse-command |kv.delete.user:1
              assert=
                Result :ok $ KvCommand :exists |user:1
                parse-command |kv.exists.user:1
              assert= (Result :err |empty-key) (parse-command |kv.set.)
              assert= (Result :err |unsupported-subject:orders.created) (parse-command |orders.created)
            :tags $ #{} :unit
        'peek-entry $ %{} 'CodeEntry
          :doc "|Exported inspector function borrowing a WIT bucket resource without taking ownership."
          :code $ quote $ defwasm-export peek-entry (b key) (bucket-get b key)
          :examples $ []
          :ffi $ {} $ :wasm
            {} (:interface |calcit:wasmcloud-messaging-kv/inspector@0.1.0) (:symbol |peek-entry)
          :schema $ quote $ Fn Bucket String
            -> $ Result (Option Buffer) KvError
        'publish-message $ %{} 'CodeEntry
          :doc "|Publish a broker message via wasmcloud:messaging/consumer@0.2.0."
          :code $ quote $ defwasm-import publish-message (msg) |wasmcloud:messaging/consumer@0.2.0 |publish
          :examples $ []
          :schema $ quote $ Fn BrokerMessage
            -> $ Result Unit String
        'reload! $ %{} 'CodeEntry (:doc "|No-op reload placeholder.")
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'stamp-and-drop $ %{} 'CodeEntry
          :doc "|Exported inspector function taking ownership of a WIT bucket resource and letting Perceus drop it."
          :code $ quote $ defwasm-export stamp-and-drop (b key value) (bucket-set b key value)
          :examples $ []
          :ffi $ {} $ :wasm
            {} (:interface |calcit:wasmcloud-messaging-kv/inspector@0.1.0) (:symbol |stamp-and-drop)
              :own-params $ [] 0
          :schema $ quote $ Fn Bucket String Buffer
            -> $ Result Unit KvError
      :ns $ %{} 'NsEntry
        :doc "|Stateless wasmCloud messaging + keyvalue component."
        :code $ quote $ ns app.main

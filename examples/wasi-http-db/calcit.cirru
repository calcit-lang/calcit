
{}
  :about "|Machine-generated snapshot. Do not edit directly — changes will be overwritten. Use `calcit query` to inspect and `calcit edit`/`calcit tree` to modify. Run `calcit docs agents --contract` before mutations; use `--full` for first orientation or changed contract digest. Manual edits must follow format and schema conventions, then run `calcit edit format`."
  :package |app
  :entries $ {} $ :default
    {}
      :description "|WASI 0.2.12 HTTP+DB persistent SQLite and KV web service example"
      :init-fn 'app.main/handle
      :mode :native
      :reload-fn 'app.main/reload!
      :target :wasm
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.db $ %{} 'FileEntry
      :defs $ {}
        'DbError $ %{} 'CodeEntry
          :doc "|Structured error returned by calcit:db@0.1.0 host calls and row decoding."
          :code $ quote $ defenum DbError (:backend String) (:capability-denied String) (:constraint-violation String) (:decode-error String) (:invalid-query String) (:timeout String) (:tx-error String) (:unsupported String)
          :examples $ []
          :schema $ quote EnumDef
        'DbExecResult $ %{} 'CodeEntry
          :doc "|Structured mutation metadata returned by sql-exec and tx-exec."
          :code $ quote $ defstruct DbExecResult
            :last-insert-id $ Option Int64
            :rows-affected UInt64
          :examples $ []
          :schema $ quote StructDef
        'DbParam $ %{} 'CodeEntry
          :doc "|Parameterized SQL bind parameter for calcit:db/sql@0.1.0."
          :code $ quote $ defenum DbParam (:bool-value Bool) (:bytes-value Buffer) (:float-value Float64) (:int-value Int64) (:null-value) (:text-value String)
          :examples $ []
          :schema $ quote EnumDef
        'DbQueryResult $ %{} 'CodeEntry
          :doc "|Structured query result payload containing ordered column names and JSON rows."
          :code $ quote $ defstruct DbQueryResult
            :columns $ List String
            :rows-json String
          :examples $ []
          :schema $ quote StructDef
        'kv-delete $ %{} 'CodeEntry (:doc "|Delete a key under calcit:db/kv@0.1.0.")
          :code $ quote $ defwasm-import kv-delete (key) |calcit:db/kv@0.1.0 |delete
          :examples $ []
          :schema $ quote $ Fn String
            -> $ Result Bool DbError
        'kv-get $ %{} 'CodeEntry (:doc "|Read a key under calcit:db/kv@0.1.0.")
          :code $ quote $ defwasm-import kv-get (key) |calcit:db/kv@0.1.0 |get
          :examples $ []
          :schema $ quote $ Fn String
            -> $ Result (Option Buffer) DbError
        'kv-set $ %{} 'CodeEntry
          :doc "|Write a key with optional millisecond TTL under calcit:db/kv@0.1.0."
          :code $ quote $ defwasm-import kv-set (key value ttl-ms) |calcit:db/kv@0.1.0 |set
          :examples $ []
          :schema $ quote $ Fn String Buffer (Option UInt64)
            -> $ Result Unit DbError
        'query-as $ %{} 'CodeEntry
          :doc "|Execute sql-query and decode JSON rows into Result (List RowStruct) DbError."
          :code $ quote $ defmacro query-as (sql params row-type)
            quasiquote $ match (app.db/sql-query ~sql ~params)
              (:err db-err) (Result :err db-err)
              (:ok res)
                match
                  try-parse-json $ :rows-json res
                  (:err reason)
                    Result :err $ app.db/DbError :decode-error reason
                  (:ok parsed)
                    match
                      try-decode-map-as parsed $ List ~row-type
                      (:err reason)
                        Result :err $ app.db/DbError :decode-error reason
                      (:ok rows) (Result :ok rows)
          :examples $ []
          :schema $ quote $ Macro (Expr String)
            Expr $ List DbParam
            , Syntax
              -> $ Expr $ Result Dynamic DbError
        'sql-exec $ %{} 'CodeEntry
          :doc "|Execute a parameterized write or DDL SQL statement via calcit:db/sql@0.1.0."
          :code $ quote $ defwasm-import sql-exec (sql params) |calcit:db/sql@0.1.0 |exec
          :examples $ []
          :schema $ quote $ Fn String (List DbParam)
            -> $ Result DbExecResult DbError
        'sql-query $ %{} 'CodeEntry
          :doc "|Execute a parameterized SQL query via calcit:db/sql@0.1.0."
          :code $ quote $ defwasm-import sql-query (sql params) |calcit:db/sql@0.1.0 |query
          :examples $ []
          :schema $ quote $ Fn String (List DbParam)
            -> $ Result DbQueryResult DbError
        'tx-begin $ %{} 'CodeEntry
          :doc "|Open a host-managed SQLite savepoint transaction via calcit:db/sql@0.1.0."
          :code $ quote $ defwasm-import tx-begin () |calcit:db/sql@0.1.0 |tx-begin
          :examples $ []
          :schema $ quote $ Fn
            -> $ Result UInt64 DbError
        'tx-commit $ %{} 'CodeEntry
          :doc "|Commit an active host-managed transaction via calcit:db/sql@0.1.0."
          :code $ quote $ defwasm-import tx-commit (tx-id) |calcit:db/sql@0.1.0 |tx-commit
          :examples $ []
          :schema $ quote $ Fn UInt64
            -> $ Result Unit DbError
        'tx-exec $ %{} 'CodeEntry
          :doc "|Execute a parameterized SQL write or DDL statement inside an active transaction."
          :code $ quote $ defwasm-import tx-exec (tx-id sql params) |calcit:db/sql@0.1.0 |tx-exec
          :examples $ []
          :schema $ quote $ Fn UInt64 String (List DbParam)
            -> $ Result DbExecResult DbError
        'tx-query $ %{} 'CodeEntry
          :doc "|Execute a parameterized SQL query inside an active transaction."
          :code $ quote $ defwasm-import tx-query (tx-id sql params) |calcit:db/sql@0.1.0 |tx-query
          :examples $ []
          :schema $ quote $ Fn UInt64 String (List DbParam)
            -> $ Result DbQueryResult DbError
        'tx-query-as $ %{} 'CodeEntry
          :doc "|Execute tx-query and decode JSON rows into Result (List RowStruct) DbError."
          :code $ quote $ defmacro tx-query-as (tx-id sql params row-type)
            quasiquote $ match (app.db/tx-query ~tx-id ~sql ~params)
              (:err db-err) (Result :err db-err)
              (:ok res)
                match
                  try-parse-json $ :rows-json res
                  (:err reason)
                    Result :err $ app.db/DbError :decode-error reason
                  (:ok parsed)
                    match
                      try-decode-map-as parsed $ List ~row-type
                      (:err reason)
                        Result :err $ app.db/DbError :decode-error reason
                      (:ok rows) (Result :ok rows)
          :examples $ []
          :schema $ quote $ Macro (Expr UInt64) (Expr String)
            Expr $ List DbParam
            , Syntax
              -> $ Expr $ Result Dynamic DbError
        'tx-rollback $ %{} 'CodeEntry
          :doc "|Roll back an active host-managed transaction via calcit:db/sql@0.1.0."
          :code $ quote $ defwasm-import tx-rollback (tx-id) |calcit:db/sql@0.1.0 |tx-rollback
          :examples $ []
          :schema $ quote $ Fn UInt64
            -> $ Result Unit DbError
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.db (:require)
    'app.main $ %{} 'FileEntry
      :defs $ {}
        '*hits $ %{} 'CodeEntry
          :doc "|Persistent request counter across HTTP+DB turns."
          :code $ quote $ defref *hits 0
          :examples $ []
          :schema $ quote $ Ref Number
        'bump-hits! $ %{} 'CodeEntry
          :doc "|Increment persistent request counter and return new count."
          :code $ quote $ defn bump-hits! ()
            let
                next $ &+ @*hits 1
              reset! *hits next
              , next
          :examples $ []
          :schema $ quote $ Fn (-> Number) (:features :state)
        'bump-hits-int32! $ %{} 'CodeEntry
          :doc "|Increment persistent request counter and convert to Int32."
          :code $ quote $ defn bump-hits-int32! ()
            number->int32 $ bump-hits!
          :examples $ []
          :schema $ quote $ Fn
            -> $ Result Int32 String
            :features :state
        'cache-ttl-opt $ %{} 'CodeEntry
          :doc "|Return default 60s KV cache TTL as Option UInt64."
          :code $ quote $ defn cache-ttl-opt ()
            match (number->uint64 60000)
              (:ok ttl) (Some ttl)
              (:err _e) None
          :examples $ []
          :schema $ quote $ Fn
            -> $ Option UInt64
        'db-error-response $ %{} 'CodeEntry
          :doc "|Map a DbError variant to a deterministic JSON HTTP error response."
          :code $ quote $ defn db-error-response (err)
            match err
              (:capability-denied msg) (web/error-json-response 403 |capability-denied msg)
              (:constraint-violation msg) (web/error-json-response 409 |constraint-violation msg)
              (:invalid-query msg) (web/error-json-response 400 |invalid-query msg)
              (:decode-error msg) (web/error-json-response 502 |decode-error msg)
              (:timeout msg) (web/error-json-response 504 |timeout msg)
              (:tx-error msg) (web/error-json-response 500 |tx-error msg)
              (:backend msg) (web/error-json-response 500 |backend msg)
              (:unsupported msg) (web/error-json-response 500 |unsupported msg)
          :examples $ []
          :schema $ quote $ Fn db/DbError (-> HttpResponse)
          :tests $ [] $ %{} 'TestEntry (:name |maps-all-db-error-variants-to-json-responses)
            :code $ quote $ do
              assert= (web/error-json-response 403 |capability-denied |denied)
                db-error-response $ db/DbError :capability-denied |denied
              assert= (web/error-json-response 409 |constraint-violation |unique)
                db-error-response $ db/DbError :constraint-violation |unique
              assert= (web/error-json-response 400 |invalid-query |syntax)
                db-error-response $ db/DbError :invalid-query |syntax
              assert= (web/error-json-response 502 |decode-error |json)
                db-error-response $ db/DbError :decode-error |json
              assert= (web/error-json-response 504 |timeout |slow)
                db-error-response $ db/DbError :timeout |slow
              assert= (web/error-json-response 500 |tx-error |tx)
                db-error-response $ db/DbError :tx-error |tx
              assert= (web/error-json-response 500 |backend |io)
                db-error-response $ db/DbError :backend |io
              assert= (web/error-json-response 500 |unsupported |unsup)
                db-error-response $ db/DbError :unsupported |unsup
            :tags $ #{} :unit
        'handle $ %{} 'CodeEntry (:doc "|WASI HTTP+DB incoming-handler entrypoint.")
          :code $ quote $ defn handle (req)
            let
                method $ web/method-name $ :method req
                parsed $ web/split-raw-path $ :path req
                body $ :body req
              match
                web/match-route $ :segments parsed
                (:err reason)
                  Result :ok $ web/error-json-response 400 |bad-request reason
                (:ok route)
                  match route
                    (:health)
                      if (= method |GET)
                        Result :ok $ handle-health
                        Result :ok $ web/error-json-response 405 |method-not-allowed "|use GET /health"
                    (:items-collection)
                      cond
                          = method |POST
                          Result :ok $ handle-create-item body
                        (= method |GET)
                          Result :ok $ handle-list-items $ :raw-query parsed
                        true $ Result :ok $ web/error-json-response 405 |method-not-allowed "|use GET or POST /api/items"
                    (:item-by-id id)
                      cond
                          = method |GET
                          Result :ok $ handle-get-item id
                        (= method |DELETE)
                          Result :ok $ handle-delete-item id
                        true $ Result :ok $ web/error-json-response 405 |method-not-allowed "|use GET or DELETE /api/items/:id"
                    (:tx-batch)
                      if (= method |POST)
                        Result :ok $ handle-tx-batch body
                        Result :ok $ web/error-json-response 405 |method-not-allowed "|use POST /api/tx/batch"
                    (:tx-leak)
                      if (= method |POST)
                        Result :ok $ handle-tx-leak body
                        Result :ok $ web/error-json-response 405 |method-not-allowed "|use POST /api/tx/leak"
                    (:blob-by-key key)
                      cond
                          = method |POST
                          Result :ok $ handle-post-blob key body
                        (= method |GET)
                          Result :ok $ handle-get-blob key
                        (= method |DELETE)
                          Result :ok $ handle-delete-blob key
                        true $ Result :ok $ web/error-json-response 405 |method-not-allowed "|use GET, POST, or DELETE /api/blobs/:key"
                    (:admin-ddl)
                      if (= method |POST)
                        Result :ok $ handle-admin-ddl
                        Result :ok $ web/error-json-response 405 |method-not-allowed "|use POST /api/admin/ddl"
                    (:admin-secret-kv)
                      Result :ok $ handle-admin-secret-kv method body
                    (:not-found)
                      Result :ok $ web/error-json-response 404 |not-found "|route not found"
          :examples $ []
          :schema $ quote $ Fn HttpRequest
            -> $ Result HttpResponse String
            :features :state
          :tests $ [] $ %{} 'TestEntry (:name |handles-pure-routes-and-validation-natively)
            :code $ quote $ do (reset! *hits 0)
              assert=
                Result :ok $ web/json-response 200 "|{\"hits\":1,\"ok\":true}"
                handle $ HttpRequest :method (HttpMethod :get) :path |/health :headers ([]) :body $ HttpBody :empty
              assert=
                Result :ok $ web/error-json-response 400 |bad-request "|id must be a positive integer"
                handle $ HttpRequest :method (HttpMethod :get) :path |/api/items/abc :headers ([]) :body $ HttpBody :empty
              assert=
                Result :ok $ web/error-json-response 400 |invalid-query "|limit must be a non-negative integer"
                handle $ HttpRequest :method (HttpMethod :get) :path |/api/items?limit=bad :headers ([]) :body $ HttpBody :empty
              assert=
                Result :ok $ web/error-json-response 405 |method-not-allowed "|use GET or POST /api/items"
                handle $ HttpRequest :method (HttpMethod :put) :path |/api/items :headers ([]) :body $ HttpBody :empty
              assert=
                Result :ok $ web/error-json-response 404 |not-found "|route not found"
                handle $ HttpRequest :method (HttpMethod :get) :path |/unknown :headers ([]) :body $ HttpBody :empty
            :tags $ #{} :unit
        'handle-admin-ddl $ %{} 'CodeEntry
          :doc "|Attempt DDL execution to verify capability denial returns 403 Forbidden."
          :code $ quote $ defn handle-admin-ddl ()
            match
              db/sql-exec "|CREATE TABLE forbidden_audit (id INTEGER PRIMARY KEY)" $ []
              (:err e) (db-error-response e)
              (:ok _res) (web/plain-response 200 |unexpected-ddl)
          :examples $ []
          :schema $ quote $ Fn (-> HttpResponse)
        'handle-admin-secret-kv $ %{} 'CodeEntry
          :doc "|Attempt unauthorized secret: KV prefix access to verify 403 Forbidden."
          :code $ quote $ defn handle-admin-secret-kv (method body)
            if (= method |POST)
              let
                  payload $ match body
                    (:bytes buf) buf
                    _ $ &buffer 1 2 3
                match (db/kv-set |secret:admin-token payload None)
                  (:err e) (db-error-response e)
                  (:ok _u) (web/plain-response 200 |unexpected-allow)
              match (db/kv-get |secret:admin-token)
                (:err e) (db-error-response e)
                (:ok _opt) (web/plain-response 200 |unexpected-allow)
          :examples $ []
          :schema $ quote $ Fn String HttpBody (-> HttpResponse)
        'handle-create-item $ %{} 'CodeEntry
          :doc "|Handle POST /api/items with validation, conflict mapping, and KV cache invalidation."
          :code $ quote $ defn handle-create-item (body)
            match (web/extract-body-text body)
              (:err reason) (web/error-json-response 400 |bad-request reason)
              (:ok raw)
                match (try-parse-json raw)
                  (:err reason) (web/error-json-response 400 |bad-request reason)
                  (:ok decoded)
                    match (try-decode-map-as decoded app.web/CreateItemInput)
                      (:err reason) (web/error-json-response 400 |bad-request reason)
                      (:ok raw-item)
                        match (web/validate-create-item raw-item)
                          (:err reason) (web/error-json-response 400 |bad-request reason)
                          (:ok item)
                            match
                              db/sql-exec "|INSERT INTO items (slug, name, category, stock) VALUES (?, ?, ?, ?)" $ []
                                db/DbParam :text-value $ :slug item
                                db/DbParam :text-value $ :name item
                                db/DbParam :text-value $ :category item
                                db/DbParam :int-value $ :stock item
                              (:err e) (db-error-response e)
                              (:ok exec-res)
                                let
                                    reply $ web/InsertReply :last-insert-id (:last-insert-id exec-res) :rows-affected $ :rows-affected exec-res
                                    reply-text $ json-stringify $ encode-map-as reply app.web/InsertReply
                                  match (:last-insert-id exec-res)
                                    (:none) (web/json-response 201 reply-text)
                                    (:some new-id)
                                      match
                                        db/kv-delete $ item-cache-key new-id
                                        (:err e) (db-error-response e)
                                        (:ok _deleted) (web/json-response 201 reply-text)
          :examples $ []
          :schema $ quote $ Fn HttpBody (-> HttpResponse) (:open :decode)
        'handle-delete-blob $ %{} 'CodeEntry
          :doc "|Handle DELETE /api/blobs/:key removing a binary KV entry."
          :code $ quote $ defn handle-delete-blob (key)
            match
              db/kv-delete $ str |blob: key
              (:err e) (db-error-response e)
              (:ok deleted?)
                web/plain-response 200 $ if deleted? |true |false
          :examples $ []
          :schema $ quote $ Fn String (-> HttpResponse)
        'handle-delete-item $ %{} 'CodeEntry
          :doc "|Handle DELETE /api/items/:id with explicit KV cache invalidation."
          :code $ quote $ defn handle-delete-item (id)
            match
              db/sql-exec "|DELETE FROM items WHERE id = ?" $ [] $ db/DbParam :int-value id
              (:err e) (db-error-response e)
              (:ok exec-res)
                match
                  db/kv-delete $ item-cache-key id
                  (:err e) (db-error-response e)
                  (:ok _deleted)
                    match (number->uint64 0)
                      (:err reason) (web/error-json-response 500 |internal-error reason)
                      (:ok zero)
                        if
                          = (:rows-affected exec-res) zero
                          web/error-json-response 404 |not-found |item-not-found
                          let
                              reply $ web/DeleteReply :deleted true :id id
                            web/json-response 200 $ json-stringify $ encode-map-as reply app.web/DeleteReply
          :examples $ []
          :schema $ quote $ Fn Int64 (-> HttpResponse)
        'handle-get-blob $ %{} 'CodeEntry
          :doc "|Handle GET /api/blobs/:key returning raw binary Buffer payloads from KV."
          :code $ quote $ defn handle-get-blob (key)
            match
              db/kv-get $ str |blob: key
              (:err e) (db-error-response e)
              (:ok opt-buf)
                match opt-buf
                  (:none) (web/error-json-response 404 |not-found |blob-not-found)
                  (:some buf)
                    HttpResponse :status 200 :headers
                      [] $ HttpHeader :name |content-type :value |application/octet-stream
                      , :body $ HttpBody :bytes buf
          :examples $ []
          :schema $ quote $ Fn String (-> HttpResponse)
        'handle-get-item $ %{} 'CodeEntry
          :doc "|Handle GET /api/items/:id with KV read-through presence and negative cache markers."
          :code $ quote $ defn handle-get-item (id)
            let
                cache-key $ item-cache-key id
                ttl $ cache-ttl-opt
              match (db/kv-get cache-key)
                (:err e) (db-error-response e)
                (:ok opt-buf)
                  match opt-buf
                    (:some marker)
                      if
                        = marker $ &buffer 0
                        web/error-json-response-with-cache 404 |not-found "|item not found (negative cache)" |HIT
                        match (query-item-by-id id)
                          (:err e) (db-error-response e)
                          (:ok rows)
                            if (empty? rows)
                              match
                                db/kv-set cache-key (&buffer 0) ttl
                                (:err e) (db-error-response e)
                                (:ok _u) (web/error-json-response-with-cache 404 |not-found |item-not-found |HIT)
                              web/json-response-with-cache 200
                                json-stringify $ encode-map-as (&list:nth rows 0) app.web/ItemRow
                                , |HIT
                    (:none)
                      match (query-item-by-id id)
                        (:err e) (db-error-response e)
                        (:ok rows)
                          if (empty? rows)
                            match
                              db/kv-set cache-key (&buffer 0) ttl
                              (:err e) (db-error-response e)
                              (:ok _u) (web/error-json-response-with-cache 404 |not-found |item-not-found |MISS)
                            match
                              db/kv-set cache-key (&buffer 1) ttl
                              (:err e) (db-error-response e)
                              (:ok _u)
                                web/json-response-with-cache 200
                                  json-stringify $ encode-map-as (&list:nth rows 0) app.web/ItemRow
                                  , |MISS
          :examples $ []
          :schema $ quote $ Fn Int64 (-> HttpResponse)
        'handle-health $ %{} 'CodeEntry (:doc "|Handle GET /health.")
          :code $ quote $ defn handle-health ()
            match (bump-hits-int32!)
              (:err reason) (web/error-json-response 500 |internal-error reason)
              (:ok hits)
                let
                    reply $ web/HealthReply :ok true :hits hits
                  web/json-response 200 $ json-stringify $ encode-map-as reply app.web/HealthReply
          :examples $ []
          :schema $ quote $ Fn (-> HttpResponse) (:features :state)
        'handle-list-items $ %{} 'CodeEntry
          :doc "|Handle GET /api/items?limit=&offset=&category= with pagination clamping and query-as."
          :code $ quote $ defn handle-list-items (raw-query)
            match (web/parse-items-query raw-query)
              (:err reason) (web/error-json-response 400 |invalid-query reason)
              (:ok q)
                match
                  number->int64 $ :limit q
                  (:err reason) (web/error-json-response 400 |invalid-query reason)
                  (:ok limit-i64)
                    match
                      number->int64 $ :offset q
                      (:err reason) (web/error-json-response 400 |invalid-query reason)
                      (:ok offset-i64)
                        match
                          query-items-page limit-i64 offset-i64 $ :category q
                          (:err e) (db-error-response e)
                          (:ok rows)
                            match (bump-hits-int32!)
                              (:err reason) (web/error-json-response 500 |internal-error reason)
                              (:ok hits)
                                let
                                    reply $ web/ItemsPageReply :items rows :limit limit-i64 :offset offset-i64 :hits hits
                                  web/json-response 200 $ json-stringify $ encode-map-as reply app.web/ItemsPageReply
          :examples $ []
          :schema $ quote $ Fn String (-> HttpResponse) (:features :state)
        'handle-post-blob $ %{} 'CodeEntry
          :doc "|Handle POST /api/blobs/:key storing binary Buffer payloads in KV."
          :code $ quote $ defn handle-post-blob (key body)
            match (web/extract-body-bytes body)
              (:err reason) (web/error-json-response 400 |bad-request reason)
              (:ok buf)
                match
                  db/kv-set (str |blob: key) buf None
                  (:err e) (db-error-response e)
                  (:ok _u) (web/plain-response 200 |stored)
          :examples $ []
          :schema $ quote $ Fn String HttpBody (-> HttpResponse)
        'handle-tx-batch $ %{} 'CodeEntry
          :doc "|Handle POST /api/tx/batch for atomic multi-row SQLite commits and explicit rollbacks."
          :code $ quote $ defn handle-tx-batch (body)
            match (web/extract-body-text body)
              (:err reason) (web/error-json-response 400 |bad-request reason)
              (:ok raw)
                match (try-parse-json raw)
                  (:err reason) (web/error-json-response 400 |bad-request reason)
                  (:ok decoded)
                    match (try-decode-map-as decoded app.web/BatchItemsInput)
                      (:err reason) (web/error-json-response 400 |bad-request reason)
                      (:ok batch)
                        let
                            items $ :items batch
                            total $ count items
                          if (<= total 0) (web/error-json-response 400 |bad-request "|items must not be empty")
                            match (db/tx-begin)
                              (:err e) (db-error-response e)
                              (:ok tx-id)
                                match (tx-insert-items-loop tx-id items 0 total)
                                  (:err err-resp) err-resp
                                  (:ok _u)
                                    match
                                      db/tx-query-as tx-id "|SELECT id, slug, name, category, stock FROM items ORDER BY id LIMIT 100 OFFSET 0" ([]) app.web/ItemRow
                                      (:err e)
                                        let
                                            _rb $ db/tx-rollback tx-id
                                          db-error-response e
                                      (:ok rows)
                                        match (db/tx-commit tx-id)
                                          (:err e) (db-error-response e)
                                          (:ok _committed)
                                            match (bump-hits-int32!)
                                              (:err reason) (web/error-json-response 500 |internal-error reason)
                                              (:ok hits)
                                                match (number->int64 100)
                                                  (:err reason) (web/error-json-response 500 |internal-error reason)
                                                  (:ok lim)
                                                    match (number->int64 0)
                                                      (:err reason) (web/error-json-response 500 |internal-error reason)
                                                      (:ok off)
                                                        let
                                                            reply $ web/ItemsPageReply :items rows :limit lim :offset off :hits hits
                                                          web/json-response 201 $ json-stringify $ encode-map-as reply app.web/ItemsPageReply
          :examples $ []
          :schema $ quote $ Fn HttpBody (-> HttpResponse) (:features :state) (:open :decode)
        'handle-tx-leak $ %{} 'CodeEntry
          :doc "|Handle POST /api/tx/leak to exercise host-side rollback of unclosed transaction handles."
          :code $ quote $ defn handle-tx-leak (body)
            match (web/extract-body-text body)
              (:err reason) (web/error-json-response 400 |bad-request reason)
              (:ok raw)
                match (try-parse-json raw)
                  (:err reason) (web/error-json-response 400 |bad-request reason)
                  (:ok decoded)
                    match (try-decode-map-as decoded app.web/CreateItemInput)
                      (:err reason) (web/error-json-response 400 |bad-request reason)
                      (:ok raw-item)
                        match (web/validate-create-item raw-item)
                          (:err reason) (web/error-json-response 400 |bad-request reason)
                          (:ok item)
                            match (db/tx-begin)
                              (:err e) (db-error-response e)
                              (:ok tx-id)
                                match
                                  db/tx-exec tx-id "|INSERT INTO items (slug, name, category, stock) VALUES (?, ?, ?, ?)" $ []
                                    db/DbParam :text-value $ :slug item
                                    db/DbParam :text-value $ :name item
                                    db/DbParam :text-value $ :category item
                                    db/DbParam :int-value $ :stock item
                                  (:err e) (db-error-response e)
                                  (:ok exec-res)
                                    let
                                        reply $ web/InsertReply :last-insert-id (:last-insert-id exec-res) :rows-affected $ :rows-affected exec-res
                                      web/json-response 200 $ json-stringify $ encode-map-as reply app.web/InsertReply
          :examples $ []
          :schema $ quote $ Fn HttpBody (-> HttpResponse) (:open :decode)
        'item-cache-key $ %{} 'CodeEntry (:doc "|Build KV cache key for an item ID.")
          :code $ quote $ defn item-cache-key (id) (str |cache:item: id)
          :examples $ []
          :schema $ quote $ Fn Int64 (-> String)
        'query-item-by-id $ %{} 'CodeEntry
          :doc "|Query a single item row by ID using parameterized SQL and query-as."
          :code $ quote $ defn query-item-by-id (id)
            db/query-as "|SELECT id, slug, name, category, stock FROM items WHERE id = ?"
              [] $ db/DbParam :int-value id
              , app.web/ItemRow
          :examples $ []
          :schema $ quote $ Fn Int64
            -> $ Result (List web/ItemRow) db/DbError
            :open :decode
        'query-items-page $ %{} 'CodeEntry
          :doc "|Query paginated and optionally category-filtered item rows via query-as."
          :code $ quote $ defn query-items-page (limit-i64 offset-i64 category-opt)
            match category-opt
              (:some cat)
                db/query-as "|SELECT id, slug, name, category, stock FROM items WHERE category = ? ORDER BY id LIMIT ? OFFSET ?"
                  [] (db/DbParam :text-value cat) (db/DbParam :int-value limit-i64) (db/DbParam :int-value offset-i64)
                  , app.web/ItemRow
              (:none)
                db/query-as "|SELECT id, slug, name, category, stock FROM items ORDER BY id LIMIT ? OFFSET ?"
                  [] (db/DbParam :int-value limit-i64) (db/DbParam :int-value offset-i64)
                  , app.web/ItemRow
          :examples $ []
          :schema $ quote $ Fn Int64 Int64 (Option String)
            -> $ Result (List web/ItemRow) db/DbError
            :open :decode
        'reload! $ %{} 'CodeEntry (:doc "|No-op reload placeholder.")
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'tx-insert-items-loop $ %{} 'CodeEntry
          :doc "|Validate and insert each item inside an active transaction, rolling back on failure."
          :code $ quote $ defn tx-insert-items-loop (tx-id items idx total)
            if (>= idx total) (Result :ok &unit)
              match
                web/validate-create-item $ &list:nth items idx
                (:err reason)
                  let
                      _rb $ db/tx-rollback tx-id
                    Result :err $ web/error-json-response 400 |validation-failed reason
                (:ok item)
                  match
                    db/tx-exec tx-id "|INSERT INTO items (slug, name, category, stock) VALUES (?, ?, ?, ?)" $ []
                      db/DbParam :text-value $ :slug item
                      db/DbParam :text-value $ :name item
                      db/DbParam :text-value $ :category item
                      db/DbParam :int-value $ :stock item
                    (:err e)
                      let
                          _rb $ db/tx-rollback tx-id
                        Result :err $ db-error-response e
                    (:ok _exec-res)
                      recur tx-id items (&+ idx 1) total
          :examples $ []
          :schema $ quote $ Fn UInt64 (List web/CreateItemInput) Number Number
            -> $ Result Unit HttpResponse
      :ns $ %{} 'NsEntry (:doc "|WASI HTTP+DB persistent web service entrypoint.")
        :code $ quote $ ns app.main
          :require (app.db :as db) (app.web :as web)
    'app.web $ %{} 'FileEntry
      :defs $ {}
        'BatchItemsInput $ %{} 'CodeEntry
          :doc "|Typed JSON payload for atomic batch insert transactions."
          :code $ quote $ defstruct BatchItemsInput
            :items $ List app.web/CreateItemInput
          :examples $ []
          :schema $ quote StructDef
        'CreateItemInput $ %{} 'CodeEntry (:doc "|Validated JSON payload for creating an item.")
          :code $ quote $ defstruct CreateItemInput (:slug String) (:name String) (:category String) (:stock Int64)
          :examples $ []
          :schema $ quote StructDef
        'DeleteReply $ %{} 'CodeEntry (:doc "|Typed JSON response for DELETE /api/items/:id.")
          :code $ quote $ defstruct DeleteReply (:deleted Bool) (:id Int64)
          :examples $ []
          :schema $ quote StructDef
        'ErrorReply $ %{} 'CodeEntry (:doc "|Uniform structured JSON error envelope.")
          :code $ quote $ defstruct ErrorReply (:error String) (:message String)
          :examples $ []
          :schema $ quote StructDef
        'HealthReply $ %{} 'CodeEntry (:doc "|Typed JSON response for GET /health.")
          :code $ quote $ defstruct HealthReply (:ok Bool) (:hits Int32)
          :examples $ []
          :schema $ quote StructDef
        'InsertReply $ %{} 'CodeEntry (:doc "|Typed JSON response for POST /api/items.")
          :code $ quote $ defstruct InsertReply
            :last-insert-id $ Option Int64
            :rows-affected UInt64
          :examples $ []
          :schema $ quote StructDef
        'ItemRow $ %{} 'CodeEntry (:doc "|Typed SQLite item row decoded via query-as.")
          :code $ quote $ defstruct ItemRow (:id Int64) (:slug String) (:name String) (:category String) (:stock Int64)
          :examples $ []
          :schema $ quote StructDef
        'ItemsPageReply $ %{} 'CodeEntry
          :doc "|Typed JSON response for paginated item listings and batch commits."
          :code $ quote $ defstruct ItemsPageReply
            :items $ List app.web/ItemRow
            :limit Int64
            :offset Int64
            :hits Int32
          :examples $ []
          :schema $ quote StructDef
        'ItemsQuery $ %{} 'CodeEntry
          :doc "|Validated and clamped pagination and category filter query parameters."
          :code $ quote $ defstruct ItemsQuery (:limit Number) (:offset Number)
            :category $ Option String
          :examples $ []
          :schema $ quote StructDef
        'ParsedPath $ %{} 'CodeEntry
          :doc "|Parsed request URL path, raw query string, and slash-delimited segments."
          :code $ quote $ defstruct ParsedPath (:path String) (:raw-query String)
            :segments $ List String
          :examples $ []
          :schema $ quote StructDef
        'PercentBytesRun $ %{} 'CodeEntry
          :doc "|Decoded consecutive %XX byte run paired with next string index."
          :code $ quote $ defstruct PercentBytesRun
            :bytes $ List Number
            :next-idx Number
          :examples $ []
          :schema $ quote StructDef
        'Route $ %{} 'CodeEntry (:doc "|Matched REST API route.")
          :code $ quote $ defenum Route (:health) (:items-collection) (:item-by-id Int64) (:tx-batch) (:tx-leak) (:blob-by-key String) (:admin-ddl) (:admin-secret-kv) (:not-found)
          :examples $ []
          :schema $ quote EnumDef
        'apply-items-query-pair $ %{} 'CodeEntry
          :doc "|Apply one key=value query pair to ItemsQuery with validation and clamping."
          :code $ quote $ defn apply-items-query-pair (q pair)
            if (.blank? pair) (Result :ok q)
              let
                  eq-idx $ &str:find-index pair |=
                  raw-key $ if (< eq-idx 0) pair $ &str:slice pair 0 eq-idx
                  raw-val $ if (< eq-idx 0) | $ &str:slice pair (&+ eq-idx 1)
                match (percent-decode-utf8 raw-key)
                  (:err msg) (Result :err msg)
                  (:ok key)
                    match (percent-decode-utf8 raw-val)
                      (:err msg) (Result :err msg)
                      (:ok val)
                        cond
                            = key |limit
                            match (parse-uint-digits val)
                              (:none) (Result :err "|limit must be a non-negative integer")
                              (:some n)
                                Result :ok $ ItemsQuery :limit (clamp-limit n) :offset (:offset q) :category $ :category q
                          (= key |offset)
                            match (parse-uint-digits val)
                              (:none) (Result :err "|offset must be a non-negative integer")
                              (:some n)
                                Result :ok $ ItemsQuery :limit (:limit q) :offset (clamp-offset n) :category $ :category q
                          (= key |category)
                            let
                                trimmed $ trim val
                              if (.blank? trimmed)
                                Result :ok $ ItemsQuery :limit (:limit q) :offset (:offset q) :category None
                                Result :ok $ ItemsQuery :limit (:limit q) :offset (:offset q) :category $ Some trimmed
                          true $ Result :ok q
          :examples $ []
          :schema $ quote $ Fn ItemsQuery String
            -> $ Result ItemsQuery String
        'clamp-limit $ %{} 'CodeEntry (:doc "|Clamp query LIMIT into [1, 100].")
          :code $ quote $ defn clamp-limit (n)
            cond
                < n 1
                , 1
              (> n 100) 100
              true n
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |clamps-limit-to-valid-range)
            :code $ quote $ do
              assert= 1 $ clamp-limit 0
              assert= 1 $ clamp-limit -5
              assert= 1 $ clamp-limit 1
              assert= 25 $ clamp-limit 25
              assert= 100 $ clamp-limit 100
              assert= 100 $ clamp-limit 250
            :tags $ #{} :unit
        'clamp-offset $ %{} 'CodeEntry (:doc "|Clamp query OFFSET into [0, 10000].")
          :code $ quote $ defn clamp-offset (n)
            cond
                < n 0
                , 0
              (> n 10000) 10000
              true n
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |clamps-offset-to-valid-range)
            :code $ quote $ do
              assert= 0 $ clamp-offset -3
              assert= 0 $ clamp-offset 0
              assert= 40 $ clamp-offset 40
              assert= 10000 $ clamp-offset 10000
              assert= 10000 $ clamp-offset 99999
            :tags $ #{} :unit
        'collect-percent-bytes $ %{} 'CodeEntry (:doc "|Collect consecutive %XX bytes starting at idx.")
          :code $ quote $ defn collect-percent-bytes (s idx total bytes)
            if (>= idx total)
              Result :ok $ PercentBytesRun :bytes bytes :next-idx idx
              match (&str:nth s idx)
                (:none)
                  Result :ok $ PercentBytesRun :bytes bytes :next-idx idx
                (:some ch)
                  if (= ch |%)
                    match (parse-hex-byte-at s idx total)
                      (:err msg) (Result :err msg)
                      (:ok b)
                        recur s (&+ idx 3) total $ append bytes b
                    Result :ok $ PercentBytesRun :bytes bytes :next-idx idx
          :examples $ []
          :schema $ quote $ Fn String Number Number (List Number)
            -> $ Result PercentBytesRun String
        'error-json-response $ %{} 'CodeEntry (:doc "|Construct a uniform JSON error HttpResponse.")
          :code $ quote $ defn error-json-response (status code message)
            let
                payload $ ErrorReply :error code :message message
              json-response status $ json-stringify $ encode-map-as payload app.web/ErrorReply
          :examples $ []
          :schema $ quote $ Fn Number String String (-> HttpResponse)
        'error-json-response-with-cache $ %{} 'CodeEntry
          :doc "|Construct a uniform JSON error HttpResponse with an X-Cache header."
          :code $ quote $ defn error-json-response-with-cache (status code message cache-state)
            let
                payload $ ErrorReply :error code :message message
              json-response-with-cache status
                json-stringify $ encode-map-as payload app.web/ErrorReply
                , cache-state
          :examples $ []
          :schema $ quote $ Fn Number String String String (-> HttpResponse)
        'extract-body-bytes $ %{} 'CodeEntry (:doc "|Extract raw binary Buffer from HttpBody.")
          :code $ quote $ defn extract-body-bytes (body)
            match body
              (:bytes buf) (Result :ok buf)
              (:text _raw) (Result :err |text-body)
              (:empty) (Result :err |empty-body)
          :examples $ []
          :schema $ quote $ Fn HttpBody
            -> $ Result Buffer String
          :tests $ [] $ %{} 'TestEntry (:name |extracts-bytes-and-rejects-text-or-empty)
            :code $ quote $ do
              assert=
                Result :ok $ &buffer 0 255 128
                extract-body-bytes $ HttpBody :bytes $ &buffer 0 255 128
              assert= (Result :err |text-body)
                extract-body-bytes $ HttpBody :text |plain
              assert= (Result :err |empty-body)
                extract-body-bytes $ HttpBody :empty
            :tags $ #{} :unit
        'extract-body-text $ %{} 'CodeEntry (:doc "|Extract UTF-8 text from HttpBody.")
          :code $ quote $ defn extract-body-text (body)
            match body
              (:text raw) (Result :ok raw)
              (:empty) (Result :err |empty-body)
              (:bytes _buf) (Result :err |binary-body)
          :examples $ []
          :schema $ quote $ Fn HttpBody
            -> $ Result String String
        'hex-digit-value $ %{} 'CodeEntry
          :doc "|Parse a single ASCII hexadecimal digit into 0..15."
          :code $ quote $ defn hex-digit-value (ch)
            let
                code $ get-char-code ch
              cond
                  and (>= code 48) (<= code 57)
                  Some $ &- code 48
                (and (>= code 65) (<= code 70))
                  Some $ &- code 55
                (and (>= code 97) (<= code 102))
                  Some $ &- code 87
                true None
          :examples $ []
          :schema $ quote $ Fn String
            -> $ Option Number
        'json-response $ %{} 'CodeEntry (:doc "|Construct a JSON HttpResponse.")
          :code $ quote $ defn json-response (status text)
            HttpResponse :status status :headers
              [] $ HttpHeader :name |content-type :value |application/json
              , :body $ HttpBody :text text
          :examples $ []
          :schema $ quote $ Fn Number String (-> HttpResponse)
        'json-response-with-cache $ %{} 'CodeEntry
          :doc "|Construct a JSON HttpResponse with an X-Cache status header."
          :code $ quote $ defn json-response-with-cache (status text cache-state)
            HttpResponse :status status :headers
              [] (HttpHeader :name |content-type :value |application/json) (HttpHeader :name |x-cache :value cache-state)
              , :body $ HttpBody :text text
          :examples $ []
          :schema $ quote $ Fn Number String String (-> HttpResponse)
        'match-route $ %{} 'CodeEntry
          :doc "|Match URL path segments against REST API endpoints."
          :code $ quote $ defn match-route (segments)
            let
                n $ count segments
              cond
                  and (= n 1)
                    = (&list:nth segments 0) |health
                  Result :ok $ Route :health
                (and (= n 2) (= (&list:nth segments 0) |api) (= (&list:nth segments 1) |items))
                  Result :ok $ Route :items-collection
                (and (= n 3) (= (&list:nth segments 0) |api) (= (&list:nth segments 1) |items))
                  match
                    parse-positive-id $ &list:nth segments 2
                    (:err msg) (Result :err msg)
                    (:ok id)
                      Result :ok $ Route :item-by-id id
                (and (= n 3) (= (&list:nth segments 0) |api) (= (&list:nth segments 1) |tx) (= (&list:nth segments 2) |batch))
                  Result :ok $ Route :tx-batch
                (and (= n 3) (= (&list:nth segments 0) |api) (= (&list:nth segments 1) |tx) (= (&list:nth segments 2) |leak))
                  Result :ok $ Route :tx-leak
                (and (= n 3) (= (&list:nth segments 0) |api) (= (&list:nth segments 1) |blobs))
                  let
                      raw-key $ &list:nth segments 2
                    match (percent-decode-utf8 raw-key)
                      (:err msg) (Result :err msg)
                      (:ok decoded-key)
                        if (.blank? decoded-key) (Result :err "|blob key must not be empty")
                          Result :ok $ Route :blob-by-key decoded-key
                (and (= n 3) (= (&list:nth segments 0) |api) (= (&list:nth segments 1) |admin) (= (&list:nth segments 2) |ddl))
                  Result :ok $ Route :admin-ddl
                (and (= n 3) (= (&list:nth segments 0) |api) (= (&list:nth segments 1) |admin) (= (&list:nth segments 2) |secret-kv))
                  Result :ok $ Route :admin-secret-kv
                true $ Result :ok $ Route :not-found
          :examples $ []
          :schema $ quote $ Fn (List String)
            -> $ Result Route String
          :tests $ [] $ %{} 'TestEntry (:name |matches-routes-and-rejects-invalid-ids)
            :code $ quote $ do
              let
                  parsed-items $ split-raw-path |/api/items?limit=5&category=tools
                assert= |/api/items $ :path parsed-items
                assert= |limit=5&category=tools $ :raw-query parsed-items
                assert=
                  Result :ok $ Route :items-collection
                  match-route $ :segments parsed-items
              match
                match-route $ :segments $ split-raw-path |/api/items/42
                (:ok route)
                  match route
                    (:item-by-id id) (assert= 42 id)
                    _ $ raise |expected-item-by-id
                (:err msg) (raise msg)
              assert= (Result :err "|id must be greater than zero")
                match-route $ :segments $ split-raw-path |/api/items/0
              assert= (Result :err "|id must be a positive integer")
                match-route $ :segments $ split-raw-path |/api/items/abc
              assert=
                Result :ok $ Route :blob-by-key |icon.png
                match-route $ :segments $ split-raw-path |/api/blobs/icon.png
              assert= (Result :err "|blob key must not be empty")
                match-route $ :segments $ split-raw-path |/api/blobs/%20
              assert=
                Result :ok $ Route :not-found
                match-route $ :segments $ split-raw-path |/missing
            :tags $ #{} :unit
        'method-name $ %{} 'CodeEntry
          :doc "|Format HttpMethod enum as uppercase ASCII string."
          :code $ quote $ defn method-name (method)
            match method
              (:get) |GET
              (:head) |HEAD
              (:post) |POST
              (:put) |PUT
              (:delete) |DELETE
              (:connect) |CONNECT
              (:options) |OPTIONS
              (:trace) |TRACE
              (:patch) |PATCH
              (:other name) name
          :examples $ []
          :schema $ quote $ Fn HttpMethod (-> String)
        'parse-hex-byte-at $ %{} 'CodeEntry
          :doc "|Read a %XX sequence at index idx in s, returning decoded byte 0..255."
          :code $ quote $ defn parse-hex-byte-at (s idx total)
            if
              > (&+ idx 3) total
              Result :err |truncated-percent-sequence
              match (&str:nth s idx)
                (:none) (Result :err |truncated-percent-sequence)
                (:some pct)
                  if (not= pct |%) (Result :err |expected-percent-prefix)
                    match
                      &str:nth s $ &+ idx 1
                      (:none) (Result :err |truncated-percent-sequence)
                      (:some hi-ch)
                        match
                          &str:nth s $ &+ idx 2
                          (:none) (Result :err |truncated-percent-sequence)
                          (:some lo-ch)
                            match (hex-digit-value hi-ch)
                              (:none) (Result :err |invalid-hex-digit)
                              (:some hi)
                                match (hex-digit-value lo-ch)
                                  (:none) (Result :err |invalid-hex-digit)
                                  (:some lo)
                                    Result :ok $ &+ (&* hi 16) lo
          :examples $ []
          :schema $ quote $ Fn String Number Number
            -> $ Result Number String
        'parse-items-query $ %{} 'CodeEntry
          :doc "|Parse and clamp ?limit=&offset=&category= query string."
          :code $ quote $ defn parse-items-query (raw-query)
            let
                defaults $ ItemsQuery :limit 20 :offset 0 :category None
              if (.blank? raw-query) (Result :ok defaults)
                let
                    pairs $ split raw-query |&
                  parse-items-query-loop pairs 0 (count pairs) defaults
          :examples $ []
          :schema $ quote $ Fn String
            -> $ Result ItemsQuery String
          :tests $ [] $ %{} 'TestEntry (:name |parses-clamps-and-rejects-invalid-query-params)
            :code $ quote $ do
              assert=
                Result :ok $ ItemsQuery :limit 20 :offset 0 :category None
                parse-items-query |
              assert=
                Result :ok $ ItemsQuery :limit 100 :offset 10000 :category $ Some "|中文 books"
                parse-items-query |limit=500&offset=99999&category=%E4%B8%AD%E6%96%87+books
              assert=
                Result :ok $ ItemsQuery :limit 1 :offset 0 :category None
                parse-items-query |limit=0&category=%20%20
              assert= (Result :err "|limit must be a non-negative integer") (parse-items-query |limit=-1)
              assert= (Result :err "|limit must be a non-negative integer") (parse-items-query |limit=abc)
              assert= (Result :err "|offset must be a non-negative integer") (parse-items-query |offset=xyz)
              assert= (Result :err |invalid-hex-digit) (parse-items-query |category=%ZZ)
            :tags $ #{} :unit
        'parse-items-query-loop $ %{} 'CodeEntry
          :doc "|Fold &-delimited query parameters into ItemsQuery."
          :code $ quote $ defn parse-items-query-loop (pairs idx total q)
            if (>= idx total) (Result :ok q)
              match
                apply-items-query-pair q $ &list:nth pairs idx
                (:err msg) (Result :err msg)
                (:ok next-q)
                  recur pairs (&+ idx 1) total next-q
          :examples $ []
          :schema $ quote $ Fn (List String) Number Number ItemsQuery
            -> $ Result ItemsQuery String
        'parse-positive-id $ %{} 'CodeEntry (:doc "|Parse a positive decimal ID string into Int64.")
          :code $ quote $ defn parse-positive-id (raw)
            match (parse-uint-digits raw)
              (:none) (Result :err "|id must be a positive integer")
              (:some n)
                if (<= n 0) (Result :err "|id must be greater than zero") (number->int64 n)
          :examples $ []
          :schema $ quote $ Fn String
            -> $ Result Int64 String
        'parse-uint-digits $ %{} 'CodeEntry
          :doc "|Parse a non-empty ASCII decimal digit string into Option<Number>."
          :code $ quote $ defn parse-uint-digits (s)
            let
                total $ &str:count s
              if (<= total 0) None $ parse-uint-digits-loop s 0 total 0
          :examples $ []
          :schema $ quote $ Fn String
            -> $ Option Number
        'parse-uint-digits-loop $ %{} 'CodeEntry
          :doc "|Recursive helper validating ASCII digits 0..9 and accumulating an unsigned integer."
          :code $ quote $ defn parse-uint-digits-loop (s idx total acc)
            if (>= idx total) (Some acc)
              match (&str:nth s idx)
                (:none) (Some acc)
                (:some ch)
                  let
                      code $ get-char-code ch
                    if
                      and (>= code 48) (<= code 57)
                      recur s (&+ idx 1) total $ &+ (&* acc 10) (&- code 48)
                      , None
          :examples $ []
          :schema $ quote $ Fn String Number Number Number
            -> $ Option Number
        'percent-decode-loop $ %{} 'CodeEntry
          :doc "|Decode URL query component characters, converting + to space and %XX UTF-8 runs."
          :code $ quote $ defn percent-decode-loop (s idx total acc)
            if (>= idx total)
              Result :ok $ join-string acc |
              match (&str:nth s idx)
                (:none)
                  Result :ok $ join-string acc |
                (:some ch)
                  cond
                      = ch |+
                      recur s (&+ idx 1) total $ append acc "| "
                    (= ch |%)
                      let
                          empty-bytes $ []
                        match (collect-percent-bytes s idx total empty-bytes)
                          (:err msg) (Result :err msg)
                          (:ok run)
                            let
                                bytes $ :bytes run
                                next-idx $ :next-idx run
                              match (utf8-bytes->string bytes)
                                (:err msg) (Result :err msg)
                                (:ok decoded)
                                  recur s next-idx total $ append acc decoded
                    true $ recur s (&+ idx 1) total $ append acc ch
          :examples $ []
          :schema $ quote $ Fn String Number Number (List String)
            -> $ Result String String
        'percent-decode-utf8 $ %{} 'CodeEntry
          :doc "|Decode an application/x-www-form-urlencoded component with strict RFC 3629 UTF-8 decoding."
          :code $ quote $ defn percent-decode-utf8 (raw)
            let
                empty-acc $ []
              percent-decode-loop raw 0 (&str:count raw) empty-acc
          :examples $ []
          :schema $ quote $ Fn String
            -> $ Result String String
        'plain-response $ %{} 'CodeEntry (:doc "|Construct a plain-text HttpResponse.")
          :code $ quote $ defn plain-response (status text)
            HttpResponse :status status :headers
              [] $ HttpHeader :name |content-type :value "|text/plain; charset=utf-8"
              , :body $ HttpBody :text text
          :examples $ []
          :schema $ quote $ Fn Number String (-> HttpResponse)
        'split-raw-path $ %{} 'CodeEntry
          :doc "|Split HTTP path-with-query into normalized path, raw query string, and path segments."
          :code $ quote $ defn split-raw-path (raw-path)
            let
                q-idx $ &str:find-index raw-path |?
                path-part $ if (< q-idx 0) raw-path $ &str:slice raw-path 0 q-idx
                query-part $ if (< q-idx 0) | $ &str:slice raw-path (&+ q-idx 1)
                segments $ split path-part |/
              ParsedPath :path path-part :raw-query query-part :segments segments
          :examples $ []
          :schema $ quote $ Fn String (-> ParsedPath)
        'utf8-bytes->string $ %{} 'CodeEntry
          :doc "|Decode a list of byte values (0..255) into a strict RFC 3629 UTF-8 String."
          :code $ quote $ defn utf8-bytes->string (bytes)
            let
                empty-acc $ []
              utf8-bytes-loop bytes 0 (count bytes) empty-acc
          :examples $ []
          :schema $ quote $ Fn (List Number)
            -> $ Result String String
        'utf8-bytes-loop $ %{} 'CodeEntry
          :doc "|Decode a validated byte list into UTF-8 Unicode scalar strings."
          :code $ quote $ defn utf8-bytes-loop (bytes idx total acc)
            if (>= idx total)
              Result :ok $ join-string acc |
              let
                  b0 $ &list:nth bytes idx
                cond
                    < b0 128
                    recur bytes (&+ idx 1) total $ append acc $ char-from-code b0
                  (and (>= b0 194) (<= b0 223))
                    match
                      utf8-cont-byte bytes $ &+ idx 1
                      (:err msg) (Result :err msg)
                      (:ok b1)
                        let
                            cp $ bit-or
                              bit-shl (bit-and b0 31) 6
                              bit-and b1 63
                          recur bytes (&+ idx 2) total $ append acc $ char-from-code cp
                  (and (>= b0 224) (<= b0 239))
                    match
                      utf8-cont-byte bytes $ &+ idx 1
                      (:err msg) (Result :err msg)
                      (:ok b1)
                        match
                          utf8-cont-byte bytes $ &+ idx 2
                          (:err msg) (Result :err msg)
                          (:ok b2)
                            cond
                                and (= b0 224) (< b1 160)
                                Result :err |overlong-utf8-3byte
                              (and (= b0 237) (> b1 159))
                                Result :err |surrogate-utf8-codepoint
                              true $ let
                                  cp $ bit-or
                                    bit-or
                                      bit-shl (bit-and b0 15) 12
                                      bit-shl (bit-and b1 63) 6
                                    bit-and b2 63
                                recur bytes (&+ idx 3) total $ append acc $ char-from-code cp
                  (and (>= b0 240) (<= b0 244))
                    match
                      utf8-cont-byte bytes $ &+ idx 1
                      (:err msg) (Result :err msg)
                      (:ok b1)
                        match
                          utf8-cont-byte bytes $ &+ idx 2
                          (:err msg) (Result :err msg)
                          (:ok b2)
                            match
                              utf8-cont-byte bytes $ &+ idx 3
                              (:err msg) (Result :err msg)
                              (:ok b3)
                                cond
                                    and (= b0 240) (< b1 144)
                                    Result :err |overlong-utf8-4byte
                                  (and (= b0 244) (> b1 143))
                                    Result :err |out-of-range-utf8-codepoint
                                  true $ let
                                      cp $ bit-or
                                        bit-or
                                          bit-shl (bit-and b0 7) 18
                                          bit-shl (bit-and b1 63) 12
                                        bit-or
                                          bit-shl (bit-and b2 63) 6
                                          bit-and b3 63
                                    recur bytes (&+ idx 4) total $ append acc $ char-from-code cp
                  true $ Result :err |invalid-utf8-lead-byte
          :examples $ []
          :schema $ quote $ Fn (List Number) Number Number (List String)
            -> $ Result String String
        'utf8-cont-byte $ %{} 'CodeEntry
          :doc "|Validate a UTF-8 continuation byte (0x80..0xBF) at idx."
          :code $ quote $ defn utf8-cont-byte (bytes idx)
            if
              >= idx $ count bytes
              Result :err |truncated-utf8-sequence
              let
                  b $ &list:nth bytes idx
                if
                  and (>= b 128) (<= b 191)
                  Result :ok b
                  Result :err |invalid-utf8-continuation-byte
          :examples $ []
          :schema $ quote $ Fn (List Number) Number
            -> $ Result Number String
        'validate-create-item $ %{} 'CodeEntry
          :doc "|Trim and validate CreateItemInput fields for SQLite insertion."
          :code $ quote $ defn validate-create-item (input)
            let
                slug $ trim $ :slug input
                name $ trim $ :name input
                category $ trim $ :category input
                stock $ :stock input
              cond
                  .blank? slug
                  Result :err "|slug must not be blank"
                (.blank? name) (Result :err "|name must not be blank")
                (.blank? category) (Result :err "|category must not be blank")
                (< stock 0) (Result :err "|stock must be non-negative")
                true $ Result :ok $ CreateItemInput :slug slug :name name :category category :stock stock
          :examples $ []
          :schema $ quote $ Fn CreateItemInput
            -> $ Result CreateItemInput String
          :tests $ [] $ %{} 'TestEntry (:name |trims-and-validates-item-payload)
            :code $ quote $ do
              match (number->int64 5)
                (:err msg) (raise msg)
                (:ok five)
                  assert=
                    Result :ok $ CreateItemInput :slug |kb-1 :name |Keyboard :category |hardware :stock five
                    validate-create-item $ CreateItemInput :slug "| kb-1 " :name "| Keyboard " :category "| hardware " :stock five
              match (number->int64 -1)
                (:err msg) (raise msg)
                (:ok neg)
                  do
                    assert= (Result :err "|slug must not be blank")
                      validate-create-item $ CreateItemInput :slug "|  " :name |Keyboard :category |hardware :stock neg
                    assert= (Result :err "|stock must be non-negative")
                      validate-create-item $ CreateItemInput :slug |kb-1 :name |Keyboard :category |hardware :stock neg
            :tags $ #{} :unit
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.web (:require)


{}
  :about "|Machine-generated snapshot. Do not edit directly — changes will be overwritten. Use `calcit query` to inspect and `calcit edit`/`calcit tree` to modify. Run `calcit docs agents --contract` before mutations; use `--full` for first orientation or changed contract digest. Manual edits must follow format and schema conventions, then run `calcit edit format`."
  :package |app
  :entries $ {} $ :default
    {}
      :description "||WASI 0.2.12 HTTP REST Web API example with routing, UTF-8 query decoding, auth, cookies, ETag, and structured logging"
      :init-fn 'app.main/handle
      :mode :native
      :reload-fn 'app.main/reload!
      :target :wasm
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.main $ %{} 'FileEntry
      :defs $ {}
        '*store $ %{} 'CodeEntry
          :doc "|Persistent in-memory WebStore across WASI HTTP requests."
          :code $ quote $ defref *store
            web/WebStore :next-id 1 :revision 0 :tasks ({}) :sessions $ {}
          :examples $ []
          :schema $ quote $ Ref web/WebStore
        'handle $ %{} 'CodeEntry
          :doc "|WASI HTTP incoming-handler entrypoint with CORS, auth, cookies, ETag, random request ID, and structured access logging."
          :code $ quote $ defn handle (req)
            let
                started-ms $ monotonic-time-ms
                request-id $ random-hex-id
                parsed $ web/split-raw-path $ :path req
                method-str $ web/method-name $ :method req
                is-session-post? $ and (= method-str |POST)
                  = (:path parsed) |/api/session
                session-token $ if is-session-post? (random-hex-id) |
                csrf-token $ if is-session-post? (random-hex-id) |
                plan $ web/dispatch-request @*store req request-id session-token csrf-token
                resp $ :response plan
              match (:next-store plan)
                (:some next) (reset! *store next)
                (:none) &unit
              let
                  latency-ms $ &- (monotonic-time-ms) started-ms
                  log-line $ .to-json $ JsonValue :object
                    {}
                      |event $ JsonValue :string |access_log
                      |method $ JsonValue :string method-str
                      |path $ JsonValue :string $ :path req
                      |status $ JsonValue :number $ :status resp
                      |latency_ms $ JsonValue :number latency-ms
                      |request_id $ JsonValue :string request-id
                eprintln log-line
              Result :ok resp
          :examples $ []
          :schema $ quote $ Fn HttpRequest
            -> $ Result HttpResponse String
            :features :io :state
          :tests $ [] $ %{} 'TestEntry (:name |handles-requests-and-persists-store-natively)
            :code $ quote $ do
              reset! *store $ web/WebStore :next-id 1 :revision 0 :tasks ({}) :sessions $ {}
              let
                  health-req $ HttpRequest :method (HttpMethod :get) :path |/health :headers ([]) :body $ HttpBody :empty
                  session-req $ HttpRequest :method (HttpMethod :post) :path |/api/session :headers
                    [] $ HttpHeader :name |Content-Type :value |application/json
                    , :body $ HttpBody :text "|{\"username\":\"alice\",\"password\":\"calcit-secret\",\"role\":\"admin\"}"
                match (handle health-req)
                  (:err msg) (raise msg)
                  (:ok resp)
                    assert= 200 $ :status resp
                match (handle session-req)
                  (:err msg) (raise msg)
                  (:ok resp)
                    do
                      assert= 201 $ :status resp
                      assert= true $ .some? $ web/find-header (:headers resp) |x-request-id
            :tags $ #{} :unit
        'random-hex-chunk $ %{} 'CodeEntry
          :doc "|Generate 16 lowercase hex characters from 8 CSPRNG bytes via wasi:random."
          :code $ quote $ defn random-hex-chunk ()
            match (secure-random-bytes 8)
              (:ok buf)
                let
                    raw $ str buf
                    inner $ strip-suffix (strip-prefix raw "|(&buffer ") "|)"
                  &str:replace inner "| " |
              (:err _msg) |0000000000000000
          :examples $ []
          :schema $ quote $ Fn (-> String) (:features :io)
        'random-hex-id $ %{} 'CodeEntry
          :doc "|Generate a 32-character hexadecimal request or session identifier."
          :code $ quote $ defn random-hex-id ()
            str (random-hex-chunk) (random-hex-chunk)
          :examples $ []
          :schema $ quote $ Fn (-> String) (:features :io)
          :tests $ [] $ %{} 'TestEntry (:name |generates-32-char-unique-hex-ids)
            :code $ quote $ let
                id1 $ random-hex-id
                id2 $ random-hex-id
              assert= 32 $ &str:count id1
              assert= 32 $ &str:count id2
              assert= false $ = id1 id2
            :tags $ #{} :unit
        'reload! $ %{} 'CodeEntry (:doc "|No-op reload placeholder.")
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry
        :doc "|Stateful WASI HTTP incoming-handler and observability wrapper."
        :code $ quote $ ns app.main
          :require $ app.web :as web
    'app.web $ %{} 'FileEntry
      :defs $ {}
        'ApiError $ %{} 'CodeEntry
          :doc "|Structured HTTP API error payload rendered as JSON."
          :code $ quote $ defstruct ApiError (:status Number) (:code String) (:message String)
            :detail $ Option String
          :examples $ []
          :schema $ quote StructDef
        'ApiRoute $ %{} 'CodeEntry
          :doc "|Matched REST API route before method validation."
          :code $ quote $ defenum ApiRoute (:health) (:tasks-collection) (:task-item String) (:session) (:me) (:not-found)
          :examples $ []
          :schema $ quote EnumDef
        'AuthIdentity $ %{} 'CodeEntry
          :doc "|Authenticated caller identity resolved from Bearer token, Basic auth, or session cookie."
          :code $ quote $ defstruct AuthIdentity (:scheme String) (:username String) (:role String)
          :examples $ []
          :schema $ quote StructDef
        'CreateTaskInput $ %{} 'CodeEntry (:doc "|Validated JSON payload for POST /api/tasks.")
          :code $ quote $ defstruct CreateTaskInput (:title String) (:done Bool)
            :tags $ List String
          :examples $ []
          :schema $ quote StructDef
        'ParsedPath $ %{} 'CodeEntry
          :doc "|Split HTTP request target into path, raw query string, and path segments."
          :code $ quote $ defstruct ParsedPath (:path String) (:raw-query String)
            :segments $ List String
          :examples $ []
          :schema $ quote StructDef
        'PatchTaskInput $ %{} 'CodeEntry
          :doc "|Validated partial update payload for PATCH /api/tasks/:id."
          :code $ quote $ defstruct PatchTaskInput
            :title $ Option String
            :done $ Option Bool
            :tags $ Option $ List String
          :examples $ []
          :schema $ quote StructDef
        'PercentBytesRun $ %{} 'CodeEntry
          :doc "|Decoded consecutive %XX byte run paired with next scalar index."
          :code $ quote $ defstruct PercentBytesRun
            :bytes $ List Number
            :next-idx Number
          :examples $ []
          :schema $ quote StructDef
        'QueryParams $ %{} 'CodeEntry (:doc "|Decoded query parameters for GET /api/tasks.")
          :code $ quote $ defstruct QueryParams
            :q $ Option String
            :done $ Option Bool
            :tags $ List String
            :page Number
            :limit Number
          :examples $ []
          :schema $ quote StructDef
        'ResponsePlan $ %{} 'CodeEntry
          :doc "|Pure handler output pairing an HttpResponse with an optional updated WebStore."
          :code $ quote $ defstruct ResponsePlan (:response HttpResponse)
            :next-store $ Option app.web/WebStore
          :examples $ []
          :schema $ quote StructDef
        'SessionInfo $ %{} 'CodeEntry
          :doc "|Active cookie/token session record stored in WebStore."
          :code $ quote $ defstruct SessionInfo (:username String) (:role String) (:token String)
          :examples $ []
          :schema $ quote StructDef
        'SessionInput $ %{} 'CodeEntry (:doc "|Validated login payload for POST /api/session.")
          :code $ quote $ defstruct SessionInput (:username String) (:password String) (:role String)
          :examples $ []
          :schema $ quote StructDef
        'StoreTaskResult $ %{} 'CodeEntry
          :doc "|Updated WebStore paired with the created or modified TaskItem."
          :code $ quote $ defstruct StoreTaskResult (:store app.web/WebStore) (:task app.web/TaskItem)
          :examples $ []
          :schema $ quote StructDef
        'TaskItem $ %{} 'CodeEntry
          :doc "|Persistent REST task entity with per-item revision for ETag calculation."
          :code $ quote $ defstruct TaskItem (:id Number) (:title String) (:done Bool)
            :tags $ List String
            :revision Number
          :examples $ []
          :schema $ quote StructDef
        'WebStore $ %{} 'CodeEntry
          :doc "|In-memory state container persisted across WASI HTTP turns via defref."
          :code $ quote $ defstruct WebStore (:next-id Number) (:revision Number)
            :tasks $ Map Number app.web/TaskItem
            :sessions $ Map String app.web/SessionInfo
          :examples $ []
          :schema $ quote StructDef
        'api-error $ %{} 'CodeEntry (:doc "|Construct a uniform ApiError record.")
          :code $ quote $ defn api-error (status code message detail)
            ApiError :status status :code code :message message :detail detail
          :examples $ []
          :schema $ quote $ Fn Number String String (Option String) (-> ApiError)
        'apply-query-pair $ %{} 'CodeEntry
          :doc "|Decode one raw query pair and fold it into QueryParams."
          :code $ quote $ defn apply-query-pair (qp pair)
            let
                eq-idx $ &str:find-index pair |=
                raw-k $ if (< eq-idx 0) pair $ &str:slice pair 0 eq-idx
                raw-v $ if (< eq-idx 0) | $ &str:slice pair (&+ eq-idx 1)
              let?
                  k $ percent-decode-utf8 raw-k
                  v $ percent-decode-utf8 raw-v
                cond
                    = k |q
                    Result :ok $ QueryParams :q
                      if (.blank? v) None $ Some v
                      , :done (:done qp) :tags (:tags qp) :page (:page qp) :limit $ :limit qp
                  (= k |tag)
                    if (.blank? v) (Result :ok qp)
                      Result :ok $ QueryParams :q (:q qp) :done (:done qp) :tags
                        append (:tags qp) v
                        , :page (:page qp) :limit $ :limit qp
                  (= k |done)
                    let
                        low $ ascii-to-lower v
                      cond
                          = low |true
                          Result :ok $ QueryParams :q (:q qp) :done (Some true) :tags (:tags qp) :page (:page qp) :limit $ :limit qp
                        (= low |false)
                          Result :ok $ QueryParams :q (:q qp) :done (Some false) :tags (:tags qp) :page (:page qp) :limit $ :limit qp
                        true $ Result :err "|invalid 'done' query parameter; expected true or false"
                  (= k |page)
                    match (parse-uint-digits v)
                      (:some n)
                        if (>= n 1)
                          Result :ok $ QueryParams :q (:q qp) :done (:done qp) :tags (:tags qp) :page n :limit $ :limit qp
                          Result :err "|invalid 'page' query parameter; must be >= 1"
                      (:none)
                        Result :err "|invalid 'page' query parameter; expected positive integer"
                  (= k |limit)
                    match (parse-uint-digits v)
                      (:some n)
                        if
                          and (>= n 1) (<= n 100)
                          Result :ok $ QueryParams :q (:q qp) :done (:done qp) :tags (:tags qp) :page (:page qp) :limit n
                          Result :err "|invalid 'limit' query parameter; must be between 1 and 100"
                      (:none)
                        Result :err "|invalid 'limit' query parameter; expected integer in 1..100"
                  true $ Result :ok qp
          :examples $ []
          :schema $ quote $ Fn QueryParams String
            -> $ Result QueryParams String
        'ascii-to-lower $ %{} 'CodeEntry
          :doc "|Convert ASCII uppercase letters to lowercase while keeping all other Unicode scalars unchanged."
          :code $ quote $ defn ascii-to-lower (s)
            let
                empty-chunks $ []
              ascii-to-lower-loop s 0 (&str:count s) empty-chunks
          :examples $ []
          :schema $ quote $ Fn String (-> String)
          :tests $ [] $ %{} 'TestEntry (:name |lowercases-ascii-preserving-utf8)
            :code $ quote $ do
              assert= |content-type $ ascii-to-lower |Content-Type
              assert= "|bearer 中文" $ ascii-to-lower "|BEARER 中文"
              assert= |x-request-id $ ascii-to-lower |X-Request-Id
            :tags $ #{} :unit
        'ascii-to-lower-loop $ %{} 'CodeEntry
          :doc "|Recursive helper converting ASCII A-Z characters to lowercase while preserving UTF-8 scalars."
          :code $ quote $ defn ascii-to-lower-loop (s idx total acc)
            if (>= idx total) (join-string acc |)
              match (&str:nth s idx)
                (:none) (join-string acc |)
                (:some ch)
                  let
                      code $ get-char-code ch
                      next-ch $ if
                        and (>= code 65) (<= code 90)
                        char-from-code $ &+ code 32
                        , ch
                    recur s (&+ idx 1) total $ append acc next-ch
          :examples $ []
          :schema $ quote $ Fn String Number Number (List String) (-> String)
        'authenticate-request $ %{} 'CodeEntry
          :doc "|Authenticate caller via Authorization (Bearer or Basic) or sid session Cookie."
          :code $ quote $ defn authenticate-request (headers sessions)
            match (find-header headers |authorization)
              (:some raw-auth)
                let
                    auth $ trim raw-auth
                    lower $ ascii-to-lower auth
                  cond
                      starts-with? lower "|bearer "
                      let
                          token $ trim $ &str:slice auth 7
                        cond
                            = token |calcit-demo-token
                            Result :ok $ AuthIdentity :scheme |bearer :username |api-client :role |admin
                          true $ match (.get sessions token)
                            (:some sess)
                              Result :ok $ AuthIdentity :scheme |bearer :username (:username sess) :role $ :role sess
                            (:none)
                              Result :err $ api-error 401 |invalid_token "|Invalid or expired Bearer token" None
                    (starts-with? lower "|basic ")
                      let
                          b64 $ trim $ &str:slice auth 6
                        match (base64-decode-utf8 b64)
                          (:err msg)
                            Result :err $ api-error 401 |invalid_basic_auth "|Malformed Basic authorization header" $ Some msg
                          (:ok creds)
                            let
                                colon-idx $ &str:find-index creds |:
                              if (< colon-idx 0)
                                Result :err $ api-error 401 |invalid_basic_auth "|Basic credentials must use username:password format" None
                                let
                                    user $ &str:slice creds 0 colon-idx
                                    pass $ &str:slice creds $ &+ colon-idx 1
                                  cond
                                      and (= user |alice) (= pass |calcit-secret)
                                      Result :ok $ AuthIdentity :scheme |basic :username |alice :role |admin
                                    (and (= user |demo) (= pass |calcit-secret))
                                      Result :ok $ AuthIdentity :scheme |basic :username |demo :role |editor
                                    true $ Result :err $ api-error 401 |invalid_credentials "|Invalid Basic username or password" None
                    true $ Result :err $ api-error 401 |unsupported_auth_scheme "|Supported schemes are Bearer and Basic" None
              (:none)
                match (find-header headers |cookie)
                  (:some cookie-hdr)
                    let
                        cookies $ parse-cookies cookie-hdr
                      match (.get cookies |sid)
                        (:some sid)
                          match (.get sessions sid)
                            (:some sess)
                              Result :ok $ AuthIdentity :scheme |cookie :username (:username sess) :role $ :role sess
                            (:none)
                              Result :err $ api-error 401 |invalid_session "|Session cookie is missing or expired" None
                        (:none)
                          Result :err $ api-error 401 |unauthorized "|Missing Authentication credentials" None
                  (:none)
                    Result :err $ api-error 401 |unauthorized "|Missing Authentication credentials" None
          :examples $ []
          :schema $ quote $ Fn (List HttpHeader) (Map String SessionInfo)
            -> $ Result AuthIdentity ApiError
          :tests $ [] $ %{} 'TestEntry (:name |authenticates-bearer-basic-and-session-cookie)
            :code $ quote $ let
                sessions $ {} $ |sess-xyz (SessionInfo :username |bob :role |editor :token |sess-xyz)
              assert=
                Result :ok $ AuthIdentity :scheme |bearer :username |api-client :role |admin
                authenticate-request
                  [] $ HttpHeader :name |authorization :value "|bearer calcit-demo-token"
                  , sessions
              assert=
                Result :ok $ AuthIdentity :scheme |basic :username |alice :role |admin
                authenticate-request
                  [] $ HttpHeader :name |Authorization :value "|Basic YWxpY2U6Y2FsY2l0LXNlY3JldA=="
                  , sessions
              assert=
                Result :ok $ AuthIdentity :scheme |cookie :username |bob :role |editor
                authenticate-request
                  [] $ HttpHeader :name |cookie :value "|prefs=1; sid=sess-xyz"
                  , sessions
              assert= true $ result:err? $ authenticate-request ([]) sessions
            :tags $ #{} :unit
        'base64-decode-loop $ %{} 'CodeEntry
          :doc "|Decode 4-character Base64 blocks into raw byte values."
          :code $ quote $ defn base64-decode-loop (s idx total acc)
            if (>= idx total) (Result :ok acc)
              let
                  c0 $ &str:nth s idx
                  c1 $ &str:nth s $ &+ idx 1
                  c2 $ &str:nth s $ &+ idx 2
                  c3 $ &str:nth s $ &+ idx 3
                  is-last $ = (&+ idx 4) total
                match c0
                  (:none) (Result :err |invalid-base64-length)
                  (:some ch0)
                    match c1
                      (:none) (Result :err |invalid-base64-length)
                      (:some ch1)
                        match c2
                          (:none) (Result :err |invalid-base64-length)
                          (:some ch2)
                            match c3
                              (:none) (Result :err |invalid-base64-length)
                              (:some ch3)
                                match (base64-sextet ch0)
                                  (:none) (Result :err |invalid-base64-character)
                                  (:some v0)
                                    match (base64-sextet ch1)
                                      (:none) (Result :err |invalid-base64-character)
                                      (:some v1)
                                        let
                                            b0 $ bit-or (bit-shl v0 2) (bit-shr v1 4)
                                          if (= ch2 |=)
                                            if
                                              and is-last $ = ch3 |=
                                              Result :ok $ append acc b0
                                              Result :err |invalid-base64-padding
                                            match (base64-sextet ch2)
                                              (:none) (Result :err |invalid-base64-character)
                                              (:some v2)
                                                let
                                                    b1 $ bit-or
                                                      bit-shl (bit-and v1 15) 4
                                                      bit-shr v2 2
                                                  if (= ch3 |=)
                                                    if is-last
                                                      Result :ok $ append (append acc b0) b1
                                                      Result :err |invalid-base64-padding
                                                    match (base64-sextet ch3)
                                                      (:none) (Result :err |invalid-base64-character)
                                                      (:some v3)
                                                        let
                                                            b2 $ bit-or
                                                              bit-shl (bit-and v2 3) 6
                                                              , v3
                                                            next-acc $ append
                                                              append (append acc b0) b1
                                                              , b2
                                                          recur s (&+ idx 4) total next-acc
          :examples $ []
          :schema $ quote $ Fn String Number Number (List Number)
            -> $ Result (List Number) String
        'base64-decode-utf8 $ %{} 'CodeEntry (:doc "|Decode Base64 text into a strict UTF-8 String.")
          :code $ quote $ defn base64-decode-utf8 (encoded)
            let
                cleaned $ trim encoded
                n $ &str:count cleaned
                empty-bytes $ []
              if
                or (= n 0)
                  not=
                    &*
                      floor $ / n 4
                      , 4
                    , n
                Result :err |invalid-base64-length
                let?
                    bytes $ base64-decode-loop cleaned 0 n empty-bytes
                  utf8-bytes->string bytes
          :examples $ []
          :schema $ quote $ Fn String
            -> $ Result String String
          :tests $ [] $ %{} 'TestEntry
            :name |decodes-base64-credentials-and-rejects-bad-padding
            :code $ quote $ do
              assert= (Result :ok |alice:calcit-secret) (base64-decode-utf8 |YWxpY2U6Y2FsY2l0LXNlY3JldA==)
              assert= (Result :ok |a) (base64-decode-utf8 |YQ==)
              assert= (Result :ok |ab) (base64-decode-utf8 |YWI=)
              assert= true $ result:err? $ base64-decode-utf8 |YWx
              assert= true $ result:err? $ base64-decode-utf8 |YW==YW==
            :tags $ #{} :unit
        'base64-sextet $ %{} 'CodeEntry
          :doc "|Decode a single Base64 alphabet character into 0..63."
          :code $ quote $ defn base64-sextet (ch)
            let
                code $ get-char-code ch
              cond
                  and (>= code 65) (<= code 90)
                  Some $ &- code 65
                (and (>= code 97) (<= code 122))
                  Some $ &- code 71
                (and (>= code 48) (<= code 57))
                  Some $ &+ code 4
                (= code 43) (Some 62)
                (= code 47) (Some 63)
                true None
          :examples $ []
          :schema $ quote $ Fn String
            -> $ Option Number
        'check-content-type-json $ %{} 'CodeEntry
          :doc "|Validate Content-Type header when present, accepting application/json case-insensitively."
          :code $ quote $ defn check-content-type-json (headers)
            match (find-header headers |content-type)
              (:none) (Result :ok true)
              (:some raw-ct)
                let
                    lower $ trim $ ascii-to-lower raw-ct
                  if (starts-with? lower |application/json) (Result :ok true)
                    Result :err $ api-error 400 |unsupported_content_type "|Content-Type must be application/json" $ Some raw-ct
          :examples $ []
          :schema $ quote $ Fn (List HttpHeader)
            -> $ Result Bool ApiError
        'collect-matching-tasks-loop $ %{} 'CodeEntry
          :doc "|Iterate task IDs 1..max-id in ascending order and collect matching tasks."
          :code $ quote $ defn collect-matching-tasks-loop (tasks id max-id qp acc)
            if (>= id max-id) acc $ match (.get tasks id)
              (:none)
                recur tasks (&+ id 1) max-id qp acc
              (:some task)
                if (task-matches-query? task qp)
                  recur tasks (&+ id 1) max-id qp $ append acc task
                  recur tasks (&+ id 1) max-id qp acc
          :examples $ []
          :schema $ quote $ Fn (Map Number TaskItem) Number Number QueryParams (List TaskItem)
            -> $ List TaskItem
        'collect-percent-bytes $ %{} 'CodeEntry
          :doc "|Collect consecutive %XX bytes starting at idx, returning the byte list and next scalar index."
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
        'cookies->json-object $ %{} 'CodeEntry
          :doc "|Encode a parsed Cookie map as a JsonValue object."
          :code $ quote $ defn cookies->json-object (cookies)
            let
                init $ assert-type ({}) (Map String JsonValue)
                out $ foldl (to-pairs cookies) init $ fn (acc pair)
                  assoc acc (nth pair 0)
                    JsonValue :string $ nth pair 1
              JsonValue :object out
          :examples $ []
          :schema $ quote $ Fn (Map String String) (-> JsonValue)
        'cors-origin-value $ %{} 'CodeEntry
          :doc "|Determine Access-Control-Allow-Origin from request Origin header or wildcard."
          :code $ quote $ defn cors-origin-value (req-headers)
            match (find-header req-headers |origin)
              (:some origin)
                if (.blank? origin) |* origin
              (:none) |*
          :examples $ []
          :schema $ quote $ Fn (List HttpHeader) (-> String)
        'dispatch-request $ %{} 'CodeEntry
          :doc "|Pure HTTP router, auth, validation, ETag, cookie, and CRUD dispatcher."
          :code $ quote $ defn dispatch-request (raw-store req request-id session-token csrf-token)
            let
                store $ ensure-store-seeded raw-store
                method $ method-name $ :method req
                parsed-path $ split-raw-path $ :path req
                route $ match-route $ :segments parsed-path
                req-headers $ :headers req
                req-body $ :body req
                empty-hdrs $ assert-type ([]) (List HttpHeader)
              match route
                (:health)
                  cond
                      = method |OPTIONS
                      ResponsePlan :response (preflight-response req-headers "|GET, OPTIONS" request-id) :next-store None
                    (= method |GET)
                      let
                          payload $ .to-json $ JsonValue :object
                            {}
                              |ok $ JsonValue :bool true
                              |service $ JsonValue :string |wasi-http-web-api
                              |tasks_count $ JsonValue :number $ count (:tasks store)
                              |revision $ JsonValue :number $ :revision store
                        ResponsePlan :response (json-response 200 req-headers empty-hdrs payload request-id) :next-store $ Some store
                    true $ ResponsePlan :response (method-not-allowed method req-headers "|GET, OPTIONS" request-id) :next-store None
                (:tasks-collection)
                  cond
                      = method |OPTIONS
                      ResponsePlan :response (preflight-response req-headers "|GET, POST, OPTIONS" request-id) :next-store None
                    (= method |GET)
                      match
                        parse-query-string $ :raw-query parsed-path
                        (:err msg)
                          ResponsePlan :response
                            error-response (api-error 400 |invalid_query msg None) req-headers empty-hdrs request-id
                            , :next-store None
                        (:ok qp)
                          let
                              body-json $ .to-json $ store-list-tasks store qp
                            ResponsePlan :response (json-response 200 req-headers empty-hdrs body-json request-id) :next-store $ Some store
                    (= method |POST)
                      let
                          res $ let?
                              _auth $ authenticate-request req-headers $ :sessions store
                              obj $ extract-json-object req-headers req-body
                              input $ validate-create-task obj
                            Result :ok $ store-create-task store input
                        match res
                          (:err api-err)
                            ResponsePlan :response (error-response api-err req-headers empty-hdrs request-id) :next-store None
                          (:ok res-pair)
                            let
                                next-store $ :store res-pair
                                task $ :task res-pair
                                etag $ task-etag task
                                body-json $ .to-json $ JsonValue :object
                                  {}
                                    |ok $ JsonValue :bool true
                                    |task $ task->json-value task
                                extra $ [] (HttpHeader :name |etag :value etag)
                                  HttpHeader :name |location :value $ str |/api/tasks/ $ :id task
                              ResponsePlan :response (json-response 201 req-headers extra body-json request-id) :next-store $ Some next-store
                    true $ ResponsePlan :response (method-not-allowed method req-headers "|GET, POST, OPTIONS" request-id) :next-store None
                (:task-item raw-id)
                  cond
                      = method |OPTIONS
                      ResponsePlan :response (preflight-response req-headers "|GET, PATCH, DELETE, OPTIONS" request-id) :next-store None
                    (or (= method |GET) (or (= method |PATCH) (= method |DELETE)))
                      match (parse-uint-digits raw-id)
                        (:none)
                          ResponsePlan :response
                            error-response
                              api-error 400 |invalid_task_id "|Task id must be a positive integer" $ Some raw-id
                              , req-headers empty-hdrs request-id
                            , :next-store None
                        (:some id)
                          cond
                              = method |GET
                              match
                                .get (:tasks store) id
                                (:none)
                                  ResponsePlan :response
                                    error-response
                                      api-error 404 |task_not_found (str "|Task " id "| not found") None
                                      , req-headers empty-hdrs request-id
                                    , :next-store None
                                (:some task)
                                  let
                                      etag $ task-etag task
                                      etag-hdrs $ [] (HttpHeader :name |etag :value etag) (HttpHeader :name |cache-control :value "|private, max-age=0, must-revalidate")
                                      matched? $ match (find-header req-headers |if-none-match)
                                        (:some inm) (etag-matches? inm etag)
                                        (:none) false
                                    if matched?
                                      let
                                          hdrs304 $ with-standard-headers req-headers etag-hdrs request-id
                                        ResponsePlan :response
                                          HttpResponse :status 304 :headers hdrs304 :body $ HttpBody :empty
                                          , :next-store $ Some store
                                      let
                                          body-json $ .to-json $ JsonValue :object
                                            {}
                                              |ok $ JsonValue :bool true
                                              |task $ task->json-value task
                                        ResponsePlan :response (json-response 200 req-headers etag-hdrs body-json request-id) :next-store $ Some store
                            (= method |PATCH)
                              let
                                  res $ let?
                                      _auth $ authenticate-request req-headers $ :sessions store
                                      obj $ extract-json-object req-headers req-body
                                      patch $ validate-patch-task obj
                                      updated $ .ok-or (store-patch-task store id patch)
                                        api-error 404 |task_not_found (str "|Task " id "| not found") None
                                    Result :ok updated
                                match res
                                  (:err api-err)
                                    ResponsePlan :response (error-response api-err req-headers empty-hdrs request-id) :next-store None
                                  (:ok res-pair)
                                    let
                                        next-store $ :store res-pair
                                        task $ :task res-pair
                                        etag $ task-etag task
                                        body-json $ .to-json $ JsonValue :object
                                          {}
                                            |ok $ JsonValue :bool true
                                            |task $ task->json-value task
                                      ResponsePlan :response
                                        json-response 200 req-headers
                                          [] $ HttpHeader :name |etag :value etag
                                          , body-json request-id
                                        , :next-store $ Some next-store
                            true $ let
                                res $ let?
                                    _auth $ authenticate-request req-headers $ :sessions store
                                    next-store $ .ok-or (store-delete-task store id)
                                      api-error 404 |task_not_found (str "|Task " id "| not found") None
                                  Result :ok next-store
                              match res
                                (:err api-err)
                                  ResponsePlan :response (error-response api-err req-headers empty-hdrs request-id) :next-store None
                                (:ok next-store)
                                  let
                                      body-json $ .to-json $ JsonValue :object
                                        {}
                                          |ok $ JsonValue :bool true
                                          |deleted $ JsonValue :bool true
                                          |id $ JsonValue :number id
                                    ResponsePlan :response (json-response 200 req-headers empty-hdrs body-json request-id) :next-store $ Some next-store
                    true $ ResponsePlan :response (method-not-allowed method req-headers "|GET, PATCH, DELETE, OPTIONS" request-id) :next-store None
                (:session)
                  cond
                      = method |OPTIONS
                      ResponsePlan :response (preflight-response req-headers "|POST, OPTIONS" request-id) :next-store None
                    (= method |POST)
                      let
                          res $ let?
                              obj $ extract-json-object req-headers req-body
                            validate-session-input obj
                        match res
                          (:err api-err)
                            ResponsePlan :response (error-response api-err req-headers empty-hdrs request-id) :next-store None
                          (:ok sinput)
                            let
                                next-store $ store-create-session store (:username sinput) (:role sinput) session-token
                                extra $ []
                                  HttpHeader :name |set-cookie :value $ str |sid= session-token "|; Path=/; HttpOnly; SameSite=Lax"
                                  HttpHeader :name |set-cookie :value $ str |csrf_token= csrf-token "|; Path=/; SameSite=Lax"
                                  HttpHeader :name |set-cookie :value $ str |api_role= (:role sinput) "|; Path=/; SameSite=Lax"
                                body-json $ .to-json $ JsonValue :object
                                  {}
                                    |ok $ JsonValue :bool true
                                    |username $ JsonValue :string $ :username sinput
                                    |role $ JsonValue :string $ :role sinput
                                    |session_id $ JsonValue :string session-token
                              ResponsePlan :response (json-response 201 req-headers extra body-json request-id) :next-store $ Some next-store
                    true $ ResponsePlan :response (method-not-allowed method req-headers "|POST, OPTIONS" request-id) :next-store None
                (:me)
                  cond
                      = method |OPTIONS
                      ResponsePlan :response (preflight-response req-headers "|GET, OPTIONS" request-id) :next-store None
                    (= method |GET)
                      match
                        authenticate-request req-headers $ :sessions store
                        (:err api-err)
                          ResponsePlan :response (error-response api-err req-headers empty-hdrs request-id) :next-store None
                        (:ok identity)
                          let
                              cookies $ match (find-header req-headers |cookie)
                                (:some raw) (parse-cookies raw)
                                (:none)
                                  assert-type ({}) (Map String String)
                              body-json $ .to-json $ JsonValue :object
                                {}
                                  |ok $ JsonValue :bool true
                                  |authenticated $ JsonValue :bool true
                                  |scheme $ JsonValue :string $ :scheme identity
                                  |username $ JsonValue :string $ :username identity
                                  |role $ JsonValue :string $ :role identity
                                  |cookies $ cookies->json-object cookies
                            ResponsePlan :response (json-response 200 req-headers empty-hdrs body-json request-id) :next-store $ Some store
                    true $ ResponsePlan :response (method-not-allowed method req-headers "|GET, OPTIONS" request-id) :next-store None
                (:not-found)
                  if (= method |OPTIONS)
                    ResponsePlan :response (preflight-response req-headers "|GET, POST, PATCH, DELETE, OPTIONS" request-id) :next-store None
                    ResponsePlan :response
                      error-response
                        api-error 404 |not_found
                          str "|Route not found: " $ :path parsed-path
                          , None
                        , req-headers empty-hdrs request-id
                      , :next-store None
          :examples $ []
          :schema $ quote $ Fn WebStore HttpRequest String String String (-> ResponsePlan)
          :tests $ [] $ %{} 'TestEntry (:name |dispatches-full-rest-lifecycle-natively)
            :code $ quote $ let
                s0 $ seed-store
                dq $ char-from-code 34
                auth-hdr $ HttpHeader :name |Authorization :value "|Bearer calcit-demo-token"
                create-req $ HttpRequest :method (HttpMethod :post) :path |/api/tasks :headers
                  [] auth-hdr $ HttpHeader :name |Content-Type :value |application/json
                  , :body $ HttpBody :text "|{\"title\":\"New Task\",\"tags\":[\"ci\"]}"
                p1 $ dispatch-request s0 create-req |req-1 |tok-1 |csrf-1
                s1 $ .unwrap-or (:next-store p1) s0
              assert= 201 $ :status $ :response p1
              let
                  get-req $ HttpRequest :method (HttpMethod :get) :path |/api/tasks/3 :headers ([]) :body $ HttpBody :empty
                  p2 $ dispatch-request s1 get-req |req-2 |tok-2 |csrf-2
                  etag3 $ str dq |task-3-v1 dq
                  cond-req $ HttpRequest :method (HttpMethod :get) :path |/api/tasks/3 :headers
                    [] $ HttpHeader :name |if-none-match :value etag3
                    , :body $ HttpBody :empty
                  p3 $ dispatch-request s1 cond-req |req-3 |tok-3 |csrf-3
                  bad-method-req $ HttpRequest :method (HttpMethod :put) :path |/api/tasks :headers ([]) :body $ HttpBody :empty
                  p4 $ dispatch-request s1 bad-method-req |req-4 |tok-4 |csrf-4
                assert= 200 $ :status $ :response p2
                assert= 304 $ :status $ :response p3
                assert= 405 $ :status $ :response p4
                assert= (Some "|GET, POST, OPTIONS")
                  find-header
                    :headers $ :response p4
                    , |allow
            :tags $ #{} :unit
        'ensure-store-seeded $ %{} 'CodeEntry
          :doc "|Lazily initialize the static store on first request when revision is 0."
          :code $ quote $ defn ensure-store-seeded (store)
            if
              = (:revision store) 0
              seed-store
              , store
          :examples $ []
          :schema $ quote $ Fn WebStore (-> WebStore)
        'error->json-text $ %{} 'CodeEntry
          :doc "|Encode ApiError into uniform JSON error envelope."
          :code $ quote $ defn error->json-text (err request-id)
            let
                detail-jv $ match (:detail err)
                  (:some d) (JsonValue :string d)
                  (:none) (JsonValue :null)
                err-obj $ JsonValue :object $ {}
                  |code $ JsonValue :string $ :code err
                  |message $ JsonValue :string $ :message err
                  |detail detail-jv
                envelope $ JsonValue :object $ {}
                  |ok $ JsonValue :bool false
                  |error err-obj
                  |request_id $ JsonValue :string request-id
              .to-json envelope
          :examples $ []
          :schema $ quote $ Fn ApiError String (-> String)
        'error-response $ %{} 'CodeEntry
          :doc "|Build a uniform JSON error HttpResponse, including WWW-Authenticate on 401."
          :code $ quote $ defn error-response (err req-headers extra-headers request-id)
            let
                with-auth $ if
                  = (:status err) 401
                  &list:concat extra-headers $ [] $ HttpHeader :name |www-authenticate :value "|Bearer realm=\"wasi-http-web-api\", Basic realm=\"wasi-http-web-api\""
                  , extra-headers
              json-response (:status err) req-headers with-auth (error->json-text err request-id) request-id
          :examples $ []
          :schema $ quote $ Fn ApiError (List HttpHeader) (List HttpHeader) String (-> HttpResponse)
        'etag-matches-loop $ %{} 'CodeEntry
          :doc "|Check whether any comma-separated If-None-Match candidate matches current ETag."
          :code $ quote $ defn etag-matches-loop (candidates idx total target-strong)
            if (>= idx total) false $ let
                cand $ trim $ &list:nth candidates idx
              if
                or (= cand |*)
                  = (strip-weak-etag cand) target-strong
                , true $ recur candidates (&+ idx 1) total target-strong
          :examples $ []
          :schema $ quote $ Fn (List String) Number Number String (-> Bool)
        'etag-matches? $ %{} 'CodeEntry
          :doc "|Evaluate HTTP If-None-Match header against an entity ETag."
          :code $ quote $ defn etag-matches? (if-none-match current-etag)
            if (.blank? if-none-match) false $ let
                candidates $ split if-none-match |,
                target-strong $ strip-weak-etag current-etag
              etag-matches-loop candidates 0 (count candidates) target-strong
          :examples $ []
          :schema $ quote $ Fn String String (-> Bool)
          :tests $ [] $ %{} 'TestEntry (:name |matches-strong-weak-wildcard-and-list-etags)
            :code $ quote $ let
                dq $ char-from-code 34
                etag $ str dq |task-1-v2 dq
                other $ str dq |other dq
              assert= true $ etag-matches? etag etag
              assert= true $ etag-matches? (str |W/ etag) etag
              assert= true $ etag-matches? (str other "|, " etag) etag
              assert= true $ etag-matches? |* etag
              assert= false $ etag-matches? other etag
            :tags $ #{} :unit
        'extract-json-object $ %{} 'CodeEntry
          :doc "|Enforce 16 KiB body size limit and parse HTTP body as a JSON object using let?."
          :code $ quote $ defn extract-json-object (headers body)
            let?
                _ $ check-content-type-json headers
                raw $ match body
                  (:empty)
                    Result :err $ api-error 400 |empty_body "|Request body is required" None
                  (:bytes _buf)
                    Result :err $ api-error 400 |invalid_utf8_body "|Request body must be valid UTF-8 JSON" None
                  (:text text)
                    let
                        nbytes $ &str:utf8-byte-count text
                      if (> nbytes 16384)
                        Result :err $ api-error 413 |payload_too_large "|Request body exceeds 16384 byte limit" $ Some (str nbytes "| bytes")
                        Result :ok text
                parsed $ .map-err (json:parse raw)
                  fn (msg)
                    api-error 400 |invalid_json "|Malformed JSON request body" $ Some msg
              match parsed
                (:object m) (Result :ok m)
                _ $ Result :err $ api-error 400 |expected_json_object "|JSON payload must be an object" None
          :examples $ []
          :schema $ quote $ Fn (List HttpHeader) HttpBody
            -> $ Result (Map String JsonValue) ApiError
        'find-header $ %{} 'CodeEntry
          :doc "|Find the first header value matching target-name case-insensitively."
          :code $ quote $ defn find-header (headers target-name)
            find-header-at headers (ascii-to-lower target-name) 0
          :examples $ []
          :schema $ quote $ Fn (List HttpHeader) String
            -> $ Option String
          :tests $ [] $ %{} 'TestEntry (:name |matches-header-names-case-insensitively)
            :code $ quote $ let
                hdrs $ [] (HttpHeader :name |Authorization :value "|Bearer tok-1") (HttpHeader :name |If-None-Match :value "|\"task-1-v1\"")
              assert= (Some "|Bearer tok-1") (find-header hdrs |authorization)
              assert= (Some "|\"task-1-v1\"") (find-header hdrs |IF-NONE-MATCH)
              assert= None $ find-header hdrs |Cookie
            :tags $ #{} :unit
        'find-header-at $ %{} 'CodeEntry
          :doc "|Recursive case-insensitive HTTP header lookup helper."
          :code $ quote $ defn find-header-at (headers lower-target idx)
            if
              >= idx $ count headers
              , None $ let
                  hdr $ &list:nth headers idx
                if
                  =
                    ascii-to-lower $ :name hdr
                    , lower-target
                  Some $ :value hdr
                  recur headers lower-target $ &+ idx 1
          :examples $ []
          :schema $ quote $ Fn (List HttpHeader) String Number
            -> $ Option String
        'has-all-tags-loop $ %{} 'CodeEntry
          :doc "|Check whether item-tags contains every tag in required-tags starting at idx."
          :code $ quote $ defn has-all-tags-loop (item-tags required-tags idx total)
            if (>= idx total) true $ if
              includes? item-tags $ &list:nth required-tags idx
              recur item-tags required-tags (&+ idx 1) total
              , false
          :examples $ []
          :schema $ quote $ Fn (List String) (List String) Number Number (-> Bool)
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
          :tests $ [] $ %{} 'TestEntry (:name |parses-hex-digits)
            :code $ quote $ do
              assert= (Some 0) (hex-digit-value |0)
              assert= (Some 10) (hex-digit-value |a)
              assert= (Some 15) (hex-digit-value |F)
              assert= None $ hex-digit-value |g
            :tags $ #{} :unit
        'json-opt-bool $ %{} 'CodeEntry
          :doc "|Extract an optional Bool field from a JSON object."
          :code $ quote $ defn json-opt-bool (obj key)
            match (.get obj key)
              (:none) (Result :ok None)
              (:some v)
                match v
                  (:null) (Result :ok None)
                  (:bool b)
                    Result :ok $ Some b
                  _ $ Result :err $ api-error 422 |validation_error (str "|Field must be a boolean: " key) (Some key)
          :examples $ []
          :schema $ quote $ Fn (Map String JsonValue) String
            -> $ Result (Option Bool) ApiError
        'json-opt-string $ %{} 'CodeEntry
          :doc "|Extract an optional non-blank String field from a JSON object."
          :code $ quote $ defn json-opt-string (obj key max-len)
            match (.get obj key)
              (:none) (Result :ok None)
              (:some v)
                match v
                  (:null) (Result :ok None)
                  (:string s)
                    let
                        cleaned $ trim s
                      cond
                          .blank? cleaned
                          Result :err $ api-error 422 |validation_error (str "|Field must not be blank: " key) (Some key)
                        (> (&str:count cleaned) max-len)
                          Result :err $ api-error 422 |validation_error (str "|Field exceeds max length: " key) (Some key)
                        true $ Result :ok $ Some cleaned
                  _ $ Result :err $ api-error 422 |validation_error (str "|Field must be a string: " key) (Some key)
          :examples $ []
          :schema $ quote $ Fn (Map String JsonValue) String Number
            -> $ Result (Option String) ApiError
        'json-opt-tags $ %{} 'CodeEntry
          :doc "|Extract an optional List<String> field from a JSON object."
          :code $ quote $ defn json-opt-tags (obj key)
            match (.get obj key)
              (:none) (Result :ok None)
              (:some v)
                match v
                  (:null) (Result :ok None)
                  (:array xs)
                    let
                        empty-acc $ []
                      match
                        json-string-list-loop xs 0 (count xs) key empty-acc
                        (:err e) (Result :err e)
                        (:ok tags)
                          Result :ok $ Some tags
                  _ $ Result :err $ api-error 422 |validation_error (str "|Field must be an array of strings: " key) (Some key)
          :examples $ []
          :schema $ quote $ Fn (Map String JsonValue) String
            -> $ Result
              Option $ List String
              , ApiError
        'json-req-string $ %{} 'CodeEntry
          :doc "|Extract a required non-blank String field from a JSON object."
          :code $ quote $ defn json-req-string (obj key max-len)
            match (.get obj key)
              (:none)
                Result :err $ api-error 422 |validation_error (str "|Missing required field: " key) (Some key)
              (:some v)
                match v
                  (:string s)
                    let
                        cleaned $ trim s
                      cond
                          .blank? cleaned
                          Result :err $ api-error 422 |validation_error (str "|Field must not be blank: " key) (Some key)
                        (> (&str:count cleaned) max-len)
                          Result :err $ api-error 422 |validation_error (str "|Field exceeds max length: " key) (Some key)
                        true $ Result :ok cleaned
                  _ $ Result :err $ api-error 422 |validation_error (str "|Field must be a string: " key) (Some key)
          :examples $ []
          :schema $ quote $ Fn (Map String JsonValue) String Number
            -> $ Result String ApiError
        'json-response $ %{} 'CodeEntry
          :doc "|Build an HttpResponse with JSON content-type, CORS, and X-Request-Id."
          :code $ quote $ defn json-response (status req-headers extra-headers json-text request-id)
            let
                all-headers $ with-standard-headers req-headers
                  &list:concat
                    [] $ HttpHeader :name |content-type :value "|application/json; charset=utf-8"
                    , extra-headers
                  , request-id
              HttpResponse :status status :headers all-headers :body $ HttpBody :text json-text
          :examples $ []
          :schema $ quote $ Fn Number (List HttpHeader) (List HttpHeader) String String (-> HttpResponse)
        'json-string-list-loop $ %{} 'CodeEntry
          :doc "|Validate each JsonValue element in an array is a non-blank string."
          :code $ quote $ defn json-string-list-loop (items idx total key acc)
            if (>= idx total) (Result :ok acc)
              match (&list:nth items idx)
                (:string s)
                  let
                      cleaned $ trim s
                    if (.blank? cleaned)
                      Result :err $ api-error 422 |validation_error (str "|Tag element must not be blank in: " key) (Some key)
                      recur items (&+ idx 1) total key $ append acc cleaned
                _ $ Result :err $ api-error 422 |validation_error (str "|Array elements must be strings in: " key) (Some key)
          :examples $ []
          :schema $ quote $ Fn (List JsonValue) Number Number String (List String)
            -> $ Result (List String) ApiError
        'match-route $ %{} 'CodeEntry
          :doc "|Match segmented URL path against REST API endpoints."
          :code $ quote $ defn match-route (segments)
            let
                n $ count segments
              cond
                  and (= n 1)
                    = (&list:nth segments 0) |health
                  ApiRoute :health
                (and (= n 2) (= (&list:nth segments 0) |api) (= (&list:nth segments 1) |tasks))
                  ApiRoute :tasks-collection
                (and (= n 3) (= (&list:nth segments 0) |api) (= (&list:nth segments 1) |tasks))
                  ApiRoute :task-item $ &list:nth segments 2
                (and (= n 2) (= (&list:nth segments 0) |api) (= (&list:nth segments 1) |session))
                  ApiRoute :session
                (and (= n 2) (= (&list:nth segments 0) |api) (= (&list:nth segments 1) |me))
                  ApiRoute :me
                true $ ApiRoute :not-found
          :examples $ []
          :schema $ quote $ Fn (List String) (-> ApiRoute)
          :tests $ [] $ %{} 'TestEntry (:name |matches-routes-and-path-params)
            :code $ quote $ do
              assert= (ApiRoute :health)
                match-route $ [] |health
              assert= (ApiRoute :tasks-collection)
                match-route $ [] |api |tasks
              assert= (ApiRoute :task-item |7)
                match-route $ [] |api |tasks |7
              assert= (ApiRoute :session)
                match-route $ [] |api |session
              assert= (ApiRoute :me)
                match-route $ [] |api |me
              assert= (ApiRoute :not-found)
                match-route $ [] |api |tasks |7 |extra
              assert= (ApiRoute :not-found)
                match-route $ []
            :tags $ #{} :unit
        'method-name $ %{} 'CodeEntry
          :doc "|Format HttpMethod enum as uppercase ASCII method string."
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
              (:other name) (ascii-to-lower name)
          :examples $ []
          :schema $ quote $ Fn HttpMethod (-> String)
        'method-not-allowed $ %{} 'CodeEntry
          :doc "|Construct 405 Method Not Allowed response with Allow header."
          :code $ quote $ defn method-not-allowed (method req-headers allow-header request-id)
            error-response
              api-error 405 |method_not_allowed (str "|Method " method "| is not allowed on this route") (Some allow-header)
              , req-headers
                [] $ HttpHeader :name |allow :value allow-header
                , request-id
          :examples $ []
          :schema $ quote $ Fn String (List HttpHeader) String String (-> HttpResponse)
        'parse-cookies $ %{} 'CodeEntry
          :doc "|Parse HTTP Cookie request header into a Map<String, String>."
          :code $ quote $ defn parse-cookies (cookie-header)
            let
                empty-map $ {}
              if (.blank? cookie-header) empty-map $ let
                  parts $ split cookie-header |;
                parse-cookies-loop parts 0 (count parts) empty-map
          :examples $ []
          :schema $ quote $ Fn String
            -> $ Map String String
          :tests $ [] $ %{} 'TestEntry (:name |parses-multiple-cookies-trimming-whitespace)
            :code $ quote $ do
              assert=
                {} (|sid |abc-123) (|theme |dark) (|prefs |a=b)
                parse-cookies "|sid=abc-123; theme=dark ; prefs=a=b"
              assert= ({}) (parse-cookies |)
            :tags $ #{} :unit
        'parse-cookies-loop $ %{} 'CodeEntry
          :doc "|Fold semicolon-delimited Cookie header segments into a key-value map."
          :code $ quote $ defn parse-cookies-loop (parts idx total acc)
            if (>= idx total) acc $ let
                seg $ trim $ &list:nth parts idx
                eq-idx $ &str:find-index seg |=
              if (<= eq-idx 0)
                recur parts (&+ idx 1) total acc
                let
                    k $ trim $ &str:slice seg 0 eq-idx
                    v $ trim $ &str:slice seg (&+ eq-idx 1)
                  if (.blank? k)
                    recur parts (&+ idx 1) total acc
                    recur parts (&+ idx 1) total $ assoc acc k v
          :examples $ []
          :schema $ quote $ Fn (List String) Number Number (Map String String)
            -> $ Map String String
        'parse-hex-byte-at $ %{} 'CodeEntry
          :doc "|Read a %XX sequence at scalar index idx in s, returning the decoded byte 0..255."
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
        'parse-query-loop $ %{} 'CodeEntry
          :doc "|Recursive helper parsing all query pairs into QueryParams."
          :code $ quote $ defn parse-query-loop (pairs idx total qp)
            if (>= idx total) (Result :ok qp)
              match
                apply-query-pair qp $ &list:nth pairs idx
                (:err msg) (Result :err msg)
                (:ok next-qp)
                  recur pairs (&+ idx 1) total next-qp
          :examples $ []
          :schema $ quote $ Fn (List String) Number Number QueryParams
            -> $ Result QueryParams String
        'parse-query-string $ %{} 'CodeEntry
          :doc "|Parse URL query string with UTF-8 decoding, repeated tag keys, and pagination bounds."
          :code $ quote $ defn parse-query-string (raw-query)
            let
                empty-tags $ []
                defaults $ QueryParams :q None :done None :tags empty-tags :page 1 :limit 20
              if (.blank? raw-query) (Result :ok defaults)
                let
                    pairs $ split raw-query |&
                  parse-query-loop pairs 0 (count pairs) defaults
          :examples $ []
          :schema $ quote $ Fn String
            -> $ Result QueryParams String
          :tests $ [] $ %{} 'TestEntry
            :name |parses-repeated-tags-utf8-query-and-pagination-bounds
            :code $ quote $ do
              assert=
                Result :ok $ QueryParams :q (Some "|中文 任务") :done (Some false) :tags ([] |wasi |utf8) :page 2 :limit 5
                parse-query-string |q=%E4%B8%AD%E6%96%87+%E4%BB%BB%E5%8A%A1&tag=wasi&tag=utf8&done=false&page=2&limit=5
              assert=
                Result :ok $ QueryParams :q (Some |a&b=c) :done None :tags ([]) :page 1 :limit 20
                parse-query-string |q=a%26b%3Dc
              assert=
                Result :ok $ QueryParams :q None :done None :tags ([]) :page 1 :limit 20
                parse-query-string |
              assert= true $ result:err? $ parse-query-string |page=0
              assert= true $ result:err? $ parse-query-string |limit=101
              assert= true $ result:err? $ parse-query-string |done=maybe
              assert= true $ result:err? $ parse-query-string |q=%ZZ
            :tags $ #{} :unit
        'parse-uint-digits $ %{} 'CodeEntry
          :doc "|Parse a non-empty ASCII decimal digit string into Option<Number>."
          :code $ quote $ defn parse-uint-digits (s)
            let
                total $ &str:count s
              if (<= total 0) None $ parse-uint-digits-loop s 0 total 0
          :examples $ []
          :schema $ quote $ Fn String
            -> $ Option Number
          :tests $ [] $ %{} 'TestEntry (:name |parses-strict-unsigned-integers)
            :code $ quote $ do
              assert= (Some 0) (parse-uint-digits |0)
              assert= (Some 42) (parse-uint-digits |42)
              assert= None $ parse-uint-digits |
              assert= None $ parse-uint-digits |-1
              assert= None $ parse-uint-digits |1.5
              assert= None $ parse-uint-digits |1e2
              assert= None $ parse-uint-digits |abc
            :tags $ #{} :unit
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
          :doc "|Decode an application/x-www-form-urlencoded component with full RFC 3629 UTF-8 percent-decoding."
          :code $ quote $ defn percent-decode-utf8 (raw)
            let
                empty-acc $ []
              percent-decode-loop raw 0 (&str:count raw) empty-acc
          :examples $ []
          :schema $ quote $ Fn String
            -> $ Result String String
          :tests $ [] $ %{} 'TestEntry
            :name |decodes-plus-multibyte-utf8-and-rejects-malformed-sequences
            :code $ quote $ do
              assert= (Result :ok "|hello world") (percent-decode-utf8 |hello+world)
              assert= (Result :ok "|中文 查询 🚀!")
                percent-decode-utf8 |%E4%B8%AD%E6%96%87+%e6%9f%a5%e8%af%a2+%F0%9F%9A%80%21
              assert= (Result :ok "|café") (percent-decode-utf8 |caf%C3%A9)
              assert= true $ result:err? $ percent-decode-utf8 |bad%ZZ
              assert= true $ result:err? $ percent-decode-utf8 |trailing%
              assert= true $ result:err? $ percent-decode-utf8 |trunc%E4%B8
              assert= true $ result:err? $ percent-decode-utf8 |overlong%C0%AF
              assert= true $ result:err? $ percent-decode-utf8 |bad%FF
            :tags $ #{} :unit
        'preflight-response $ %{} 'CodeEntry
          :doc "|Build 204 No Content CORS preflight HttpResponse."
          :code $ quote $ defn preflight-response (req-headers allow-methods request-id)
            let
                hdrs $ with-standard-headers req-headers
                  [] (HttpHeader :name |access-control-allow-methods :value allow-methods)
                    HttpHeader :name |access-control-allow-headers :value "|Authorization, Content-Type, If-None-Match, X-Requested-With"
                    HttpHeader :name |access-control-max-age :value |3600
                  , request-id
              HttpResponse :status 204 :headers hdrs :body $ HttpBody :empty
          :examples $ []
          :schema $ quote $ Fn (List HttpHeader) String String (-> HttpResponse)
        'seed-store $ %{} 'CodeEntry
          :doc "|Create initial WebStore populated with sample tasks including UTF-8 content."
          :code $ quote $ defn seed-store ()
            let
                t1 $ TaskItem :id 1 :title "|Write WASI router" :done true :tags ([] |wasi |http) :revision 1
                t2 $ TaskItem :id 2 :title "|支持中文查询" :done false :tags ([] |utf8 |http) :revision 1
                tasks $ {} (1 t1) (2 t2)
                sessions $ assert-type ({}) (Map String SessionInfo)
              WebStore :next-id 3 :revision 1 :tasks tasks :sessions sessions
          :examples $ []
          :schema $ quote $ Fn (-> WebStore)
        'slice-list-loop $ %{} 'CodeEntry (:doc "|Extract a bounded sub-slice [idx, end) from xs.")
          :code $ quote $ defn slice-list-loop (xs idx end acc)
            if (>= idx end) acc $ recur xs (&+ idx 1) end $ append acc (&list:nth xs idx)
          :examples $ []
          :schema $ quote $ Fn (List TaskItem) Number Number (List TaskItem)
            -> $ List TaskItem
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
          :tests $ [] $ %{} 'TestEntry (:name |splits-path-segments-and-query)
            :code $ quote $ do
              assert=
                ParsedPath :path |/api/tasks/42 :raw-query |tag=a&tag=b :segments $ [] |api |tasks |42
                split-raw-path |/api/tasks/42?tag=a&tag=b
              assert=
                ParsedPath :path |/health :raw-query | :segments $ [] |health
                split-raw-path |/health
            :tags $ #{} :unit
        'store-create-session $ %{} 'CodeEntry
          :doc "|Store a new SessionInfo keyed by token and bump store revision."
          :code $ quote $ defn store-create-session (store username role token)
            let
                sess $ SessionInfo :username username :role role :token token
              WebStore :next-id (:next-id store) :revision
                &+ (:revision store) 1
                , :tasks (:tasks store) :sessions $ assoc (:sessions store) token sess
          :examples $ []
          :schema $ quote $ Fn WebStore String String String (-> WebStore)
        'store-create-task $ %{} 'CodeEntry
          :doc "|Insert a new task into WebStore and return StoreTaskResult."
          :code $ quote $ defn store-create-task (store input)
            let
                id $ :next-id store
                rev $ &+ (:revision store) 1
                task $ TaskItem :id id :title (:title input) :done (:done input) :tags (:tags input) :revision 1
                next-store $ WebStore :next-id (&+ id 1) :revision rev :tasks
                  assoc (:tasks store) id task
                  , :sessions $ :sessions store
              StoreTaskResult :store next-store :task task
          :examples $ []
          :schema $ quote $ Fn WebStore CreateTaskInput (-> StoreTaskResult)
        'store-delete-task $ %{} 'CodeEntry
          :doc "|Delete a task by id from WebStore, returning None when absent."
          :code $ quote $ defn store-delete-task (store id)
            match
              .get (:tasks store) id
              (:none) None
              (:some _existing)
                Some $ WebStore :next-id (:next-id store) :revision
                  &+ (:revision store) 1
                  , :tasks
                    dissoc (:tasks store) id
                    , :sessions $ :sessions store
          :examples $ []
          :schema $ quote $ Fn WebStore Number
            -> $ Option WebStore
        'store-list-tasks $ %{} 'CodeEntry
          :doc "|Filter and paginate tasks from WebStore according to QueryParams."
          :code $ quote $ defn store-list-tasks (store qp)
            let
                empty-tasks $ assert-type ([]) (List TaskItem)
                matched $ collect-matching-tasks-loop (:tasks store) 1 (:next-id store) qp empty-tasks
                total $ count matched
                page $ :page qp
                limit $ :limit qp
                start $ &* (&- page 1) limit
                end-raw $ &+ start limit
                end $ if (< end-raw total) end-raw total
                page-items $ if (>= start total) empty-tasks $ slice-list-loop matched start end empty-tasks
                item-jvs $ map page-items task->json-value
              JsonValue :object $ {}
                |ok $ JsonValue :bool true
                |items $ JsonValue :array item-jvs
                |total $ JsonValue :number total
                |page $ JsonValue :number page
                |limit $ JsonValue :number limit
          :examples $ []
          :schema $ quote $ Fn WebStore QueryParams (-> JsonValue)
          :tests $ [] $ %{} 'TestEntry (:name |filters-and-paginates-seeded-and-created-tasks)
            :code $ quote $ let
                s0 $ seed-store
                s1 $ :store $ store-create-task s0
                  CreateTaskInput :title "|Deploy WASI proxy" :done false :tags $ [] |wasi |ops
                qp-wasi $ QueryParams :q None :done None :tags ([] |wasi) :page 1 :limit 10
                qp-utf8 $ QueryParams :q (Some "|中文") :done (Some false) :tags ([]) :page 1 :limit 10
                qp-page2 $ QueryParams :q None :done None :tags ([]) :page 2 :limit 2
              assert= (JsonValue :number 2)
                match (store-list-tasks s1 qp-wasi)
                  (:object m)
                    .unwrap-or (.get m |total) (JsonValue :null)
                  _ $ JsonValue :null
              assert= (JsonValue :number 1)
                match (store-list-tasks s1 qp-utf8)
                  (:object m)
                    .unwrap-or (.get m |total) (JsonValue :null)
                  _ $ JsonValue :null
              assert= (JsonValue :number 1)
                match (store-list-tasks s1 qp-page2)
                  (:object m)
                    match (.get m |items)
                      (:some arr)
                        match arr
                          (:array xs)
                            JsonValue :number $ count xs
                          _ $ JsonValue :null
                      (:none) (JsonValue :null)
                  _ $ JsonValue :null
            :tags $ #{} :unit
        'store-patch-task $ %{} 'CodeEntry
          :doc "|Update an existing task in WebStore, bumping both task revision and store revision."
          :code $ quote $ defn store-patch-task (store id patch)
            match
              .get (:tasks store) id
              (:none) None
              (:some existing)
                let
                    updated $ TaskItem :id id :title
                      .unwrap-or (:title patch) (:title existing)
                      , :done
                        .unwrap-or (:done patch) (:done existing)
                        , :tags
                          .unwrap-or (:tags patch) (:tags existing)
                          , :revision $ &+ (:revision existing) 1
                    next-store $ WebStore :next-id (:next-id store) :revision
                      &+ (:revision store) 1
                      , :tasks
                        assoc (:tasks store) id updated
                        , :sessions $ :sessions store
                  Some $ StoreTaskResult :store next-store :task updated
          :examples $ []
          :schema $ quote $ Fn WebStore Number PatchTaskInput
            -> $ Option StoreTaskResult
          :tests $ [] $ %{} 'TestEntry (:name |bumps-task-revision-and-etag-on-patch)
            :code $ quote $ let
                s0 $ seed-store
                t1 $ .unwrap-or
                  .get (:tasks s0) 1
                  TaskItem :id 0 :title | :done false :tags ([]) :revision 0
                etag1 $ task-etag t1
              match
                store-patch-task s0 1 $ PatchTaskInput :title (Some "|Updated router") :done None :tags None
                (:none) (raise |expected-task-1)
                (:some res)
                  let
                      t1-next $ :task res
                      etag2 $ task-etag t1-next
                    assert= 2 $ :revision t1-next
                    assert= "|Updated router" $ :title t1-next
                    assert= false $ = etag1 etag2
            :tags $ #{} :unit
        'strip-weak-etag $ %{} 'CodeEntry (:doc "|Normalize optional W/ prefix on an ETag token.")
          :code $ quote $ defn strip-weak-etag (tag)
            let
                t $ trim tag
              cond
                  starts-with? t |W/
                  &str:slice t 2
                (starts-with? t |w/) (&str:slice t 2)
                true t
          :examples $ []
          :schema $ quote $ Fn String (-> String)
        'task->json-value $ %{} 'CodeEntry (:doc "|Encode TaskItem as closed JsonValue.")
          :code $ quote $ defn task->json-value (task)
            let
                tag-vals $ map (:tags task)
                  fn (t) (JsonValue :string t)
              JsonValue :object $ {}
                |id $ JsonValue :number $ :id task
                |title $ JsonValue :string $ :title task
                |done $ JsonValue :bool $ :done task
                |tags $ JsonValue :array tag-vals
                |revision $ JsonValue :number $ :revision task
          :examples $ []
          :schema $ quote $ Fn TaskItem (-> JsonValue)
        'task-etag $ %{} 'CodeEntry
          :doc "|Format quoted strong ETag from task id and revision."
          :code $ quote $ defn task-etag (task)
            let
                dq $ char-from-code 34
              str dq |task- (:id task) |-v (:revision task) dq
          :examples $ []
          :schema $ quote $ Fn TaskItem (-> String)
        'task-matches-query? $ %{} 'CodeEntry
          :doc "|Return true if task matches query search substring, done flag, and all repeated tag filters."
          :code $ quote $ defn task-matches-query? (task qp)
            let
                q-ok $ match (:q qp)
                  (:none) true
                  (:some needle)
                    &str:includes?
                      ascii-to-lower $ :title task
                      ascii-to-lower needle
                done-ok $ match (:done qp)
                  (:none) true
                  (:some flag)
                    = (:done task) flag
                req-tags $ :tags qp
                tags-ok $ has-all-tags-loop (:tags task) req-tags 0 $ count req-tags
              and q-ok $ and done-ok tags-ok
          :examples $ []
          :schema $ quote $ Fn TaskItem QueryParams (-> Bool)
        'utf8-bytes->string $ %{} 'CodeEntry
          :doc "|Decode a list of byte values (0..255) into a strict RFC 3629 UTF-8 String."
          :code $ quote $ defn utf8-bytes->string (bytes)
            let
                empty-acc $ []
              utf8-bytes-loop bytes 0 (count bytes) empty-acc
          :examples $ []
          :schema $ quote $ Fn (List Number)
            -> $ Result String String
          :tests $ [] $ %{} 'TestEntry (:name |decodes-valid-and-rejects-invalid-utf8-bytes)
            :code $ quote $ do
              assert= (Result :ok "|Aé中🚀")
                utf8-bytes->string $ [] 65 195 169 228 184 173 240 159 154 128
              assert= true $ result:err? $ utf8-bytes->string ([] 228 184)
              assert= true $ result:err? $ utf8-bytes->string ([] 237 160 128)
              assert= true $ result:err? $ utf8-bytes->string ([] 192 175)
              assert= true $ result:err? $ utf8-bytes->string ([] 244 144 128 128)
              assert= true $ result:err? $ utf8-bytes->string ([] 255)
            :tags $ #{} :unit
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
        'validate-create-task $ %{} 'CodeEntry
          :doc "|Validate CreateTaskInput from a decoded JSON object using let?."
          :code $ quote $ defn validate-create-task (obj)
            let
                empty-tags $ []
              let?
                  title $ json-req-string obj |title 120
                  done-opt $ json-opt-bool obj |done
                  tags-opt $ json-opt-tags obj |tags
                Result :ok $ CreateTaskInput :title title :done (.unwrap-or done-opt false) :tags $ .unwrap-or tags-opt empty-tags
          :examples $ []
          :schema $ quote $ Fn (Map String JsonValue)
            -> $ Result CreateTaskInput ApiError
          :tests $ [] $ %{} 'TestEntry
            :name |validates-create-task-json-and-reports-400-413-422
            :code $ quote $ do
              assert=
                Result :ok $ CreateTaskInput :title "|Ship WASI API" :done false :tags $ [] |wasi |http
                let?
                    obj $ extract-json-object
                      [] $ HttpHeader :name |Content-Type :value "|Application/JSON; charset=utf-8"
                      HttpBody :text "|{\"title\":\"  Ship WASI API  \",\"tags\":[\"wasi\",\"http\"]}"
                  validate-create-task obj
              assert= (Some 400)
                match
                  extract-json-object ([]) (HttpBody :text |{bad)
                  (:err e)
                    Some $ :status e
                  (:ok _) None
              assert= (Some 422)
                match
                  let?
                      obj $ extract-json-object ([]) (HttpBody :text "|{\"title\":\"   \"}")
                    validate-create-task obj
                  (:err e)
                    Some $ :status e
                  (:ok _) None
            :tags $ #{} :unit
        'validate-patch-task $ %{} 'CodeEntry
          :doc "|Validate PatchTaskInput from a decoded JSON object using let?."
          :code $ quote $ defn validate-patch-task (obj)
            let?
                title-opt $ json-opt-string obj |title 120
                done-opt $ json-opt-bool obj |done
                tags-opt $ json-opt-tags obj |tags
                _ $ if
                  and (.none? title-opt) (.none? done-opt) (.none? tags-opt)
                  Result :err $ api-error 422 |empty_patch "|At least one of title, done, or tags must be provided" None
                  Result :ok true
              Result :ok $ PatchTaskInput :title title-opt :done done-opt :tags tags-opt
          :examples $ []
          :schema $ quote $ Fn (Map String JsonValue)
            -> $ Result PatchTaskInput ApiError
        'validate-session-input $ %{} 'CodeEntry (:doc "|Validate POST /api/session login JSON payload.")
          :code $ quote $ defn validate-session-input (obj)
            let?
                username $ json-req-string obj |username 64
                password $ json-req-string obj |password 128
                role-opt $ json-opt-string obj |role 32
              let
                  role $ .unwrap-or role-opt |editor
                if
                  and (= username |alice) (= password |calcit-secret)
                  Result :ok $ SessionInput :username username :password password :role role
                  if
                    and (= username |demo) (= password |calcit-secret)
                    Result :ok $ SessionInput :username username :password password :role role
                    Result :err $ api-error 401 |invalid_credentials "|Invalid username or password" None
          :examples $ []
          :schema $ quote $ Fn (Map String JsonValue)
            -> $ Result SessionInput ApiError
        'with-standard-headers $ %{} 'CodeEntry
          :doc "|Attach CORS, Vary, and X-Request-Id headers to an outgoing response header list."
          :code $ quote $ defn with-standard-headers (req-headers extra-headers request-id)
            let
                origin $ cors-origin-value req-headers
              &list:concat extra-headers $ [] (HttpHeader :name |access-control-allow-origin :value origin) (HttpHeader :name |access-control-expose-headers :value "|ETag, X-Request-Id") (HttpHeader :name |vary :value |Origin) (HttpHeader :name |x-request-id :value request-id)
          :examples $ []
          :schema $ quote $ Fn (List HttpHeader) (List HttpHeader) String
            -> $ List HttpHeader
      :ns $ %{} 'NsEntry
        :doc "|Pure HTTP protocol parsers, typed JSON validation, auth, ETag, and REST CRUD handlers."
        :code $ quote $ ns app.web (:require)

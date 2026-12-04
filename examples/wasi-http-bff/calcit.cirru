
{}
  :about "|Machine-generated snapshot. Do not edit directly — changes will be overwritten. Use `calcit query` to inspect and `calcit edit`/`calcit tree` to modify. Run `calcit docs agents --contract` before mutations; use `--full` for first orientation or changed contract digest. Manual edits must follow format and schema conventions, then run `calcit edit format`."
  :package |app
  :entries $ {} $ :default
    {}
      :description "|WASI 0.2.12 HTTP BFF proxy aggregation and binary file handling example"
      :init-fn 'app.main/handle
      :mode :native
      :reload-fn 'app.main/reload!
      :target :wasm
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.bff $ %{} 'FileEntry
      :defs $ {}
        'MappedFailure $ %{} 'CodeEntry
          :doc "|HTTP status and JSON error metadata mapped from an upstream failure."
          :code $ quote $ defstruct MappedFailure (:status Number) (:code String) (:message String)
          :examples $ []
          :schema $ quote StructDef
        'ParsedPath $ %{} 'CodeEntry
          :doc "|Split HTTP request target into path and raw query string."
          :code $ quote $ defstruct ParsedPath (:path String) (:raw-query String)
          :examples $ []
          :schema $ quote StructDef
        'RawUpstreamHeader $ %{} 'CodeEntry
          :doc "|Raw upstream response header carrying UTF-8 name and raw Buffer value."
          :code $ quote $ defstruct RawUpstreamHeader (:name String) (:value Buffer)
          :examples $ []
          :schema $ quote StructDef
        'SanitizedHeaders $ %{} 'CodeEntry
          :doc "|Result of inbound header filtering: forwarded safe headers and stripped sensitive/hop-by-hop header names."
          :code $ quote $ defstruct SanitizedHeaders
            :forwarded $ List HttpHeader
            :stripped $ List String
          :examples $ []
          :schema $ quote StructDef
        'UploadInspection $ %{} 'CodeEntry
          :doc "|HTTP status and JSON body produced by binary upload validation."
          :code $ quote $ defstruct UploadInspection (:status Number) (:json-body String)
          :examples $ []
          :schema $ quote StructDef
        'UpstreamOutcome $ %{} 'CodeEntry
          :doc "|Normalized upstream HTTP call outcome for pure BFF aggregation."
          :code $ quote $ defenum UpstreamOutcome
            :ok Number (List app.bff/RawUpstreamHeader) Buffer
            :err app.bff/MappedFailure
          :examples $ []
          :schema $ quote EnumDef
        'ascii-to-lower $ %{} 'CodeEntry
          :doc "|Convert ASCII uppercase letters to lowercase while preserving other characters."
          :code $ quote $ defn ascii-to-lower (s)
            let
                empty-chunks $ []
              ascii-to-lower-loop s 0 (&str:count s) empty-chunks
          :examples $ []
          :schema $ quote $ Fn String (-> String)
        'ascii-to-lower-loop $ %{} 'CodeEntry
          :doc "|Recursive helper lowercasing ASCII A-Z characters."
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
        'buffer-byte-length $ %{} 'CodeEntry
          :doc "|Compute exact byte length of a Buffer from its deterministic canonical representation."
          :code $ quote $ defn buffer-byte-length (buf)
            let
                s $ str buf
              if (= s "|(&buffer)") 0 $ if (&str:includes? s "| ..+")
                let
                    parts $ split s "| ..+"
                    extra-str $ strip-suffix (&list:nth parts 1) "|)"
                  match (parse-uint-digits extra-str)
                    (:some extra) (&+ 8 extra)
                    (:none) 8
                let
                    inner $ strip-suffix (strip-prefix s "|(&buffer ") "|)"
                    n $ &str:count inner
                  if (= n 0) 0 $ &/ (&+ n 1) 3
          :examples $ []
          :schema $ quote $ Fn Buffer (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |computes-exact-byte-lengths-for-buffers)
            :code $ quote $ do
              assert= 1 $ buffer-byte-length $ &buffer 0x89
              assert= 2 $ buffer-byte-length $ &buffer 0x89 0x50
              assert= 8 $ buffer-byte-length $ &buffer 0x89 0x50 0x4e 0x47 0x0d 0x0a 0x1a 0x0a
              assert= 10 $ buffer-byte-length $ &buffer 0x89 0x50 0x4e 0x47 0x0d 0x0a 0x1a 0x0a 0x00 0x01
            :tags $ #{} :unit
        'buffer-has-png-magic? $ %{} 'CodeEntry
          :doc "|Check whether a Buffer starts with the 8-byte PNG signature 89 50 4e 47 0d 0a 1a 0a."
          :code $ quote $ defn buffer-has-png-magic? (buf)
            let
                s $ str buf
              or (= s "|(&buffer 89 50 4e 47 0d 0a 1a 0a)") (starts-with? s "|(&buffer 89 50 4e 47 0d 0a 1a 0a ..+")
          :examples $ []
          :schema $ quote $ Fn Buffer (-> Bool)
        'build-dashboard-response $ %{} 'CodeEntry
          :doc "|Aggregate primary and optional secondary upstream results with graceful degradation and header filtering."
          :code $ quote $ defn build-dashboard-response (id primary-res secondary-res inbound-hdrs request-id)
            let
                sanitized-in $ sanitize-inbound-headers inbound-hdrs
                in-forwarded-json $ headers->json-object $ :forwarded sanitized-in
                in-stripped-json $ string-list->json-array $ :stripped sanitized-in
              match (decode-upstream-outcome primary-res)
                (:err fail)
                  json-response (:status fail)
                    response-trace-headers inbound-hdrs request-id $ []
                    .to-json $ JsonValue :object $ {}
                      |ok $ JsonValue :bool false
                      |id $ JsonValue :string id
                      |error $ JsonValue :string $ :code fail
                      |message $ JsonValue :string $ :message fail
                      |forwarded_headers in-forwarded-json
                      |stripped_headers in-stripped-json
                (:ok primary-ok)
                  let
                      primary-hdrs $ match primary-res
                        (:ok _st hdrs _body) (sanitize-upstream-headers hdrs)
                        (:err _f) ([])
                      sec-outcome $ decode-upstream-outcome secondary-res
                      degraded $ match sec-outcome
                        (:ok _v) false
                        (:err _e) true
                      rec-json $ match sec-outcome
                        (:ok val) val
                        (:err _e) (JsonValue :null)
                      sec-err-json $ match sec-outcome
                        (:ok _v) (JsonValue :null)
                        (:err fail)
                          JsonValue :object $ {}
                            |status $ JsonValue :number $ :status fail
                            |code $ JsonValue :string $ :code fail
                            |message $ JsonValue :string $ :message fail
                      sec-hdrs $ match secondary-res
                        (:ok _st hdrs _body) (sanitize-upstream-headers hdrs)
                        (:err _f) ([])
                      upstream-hdrs $ &list:concat primary-hdrs sec-hdrs
                      with-cc $ append upstream-hdrs $ HttpHeader :name |cache-control :value "|private, no-store"
                      out-hdrs $ response-trace-headers inbound-hdrs request-id with-cc
                    json-response 200 out-hdrs $ .to-json $ JsonValue :object
                      {}
                        |ok $ JsonValue :bool true
                        |id $ JsonValue :string id
                        |degraded $ JsonValue :bool degraded
                        |profile primary-ok
                        |recommendations rec-json
                        |secondary_error sec-err-json
                        |forwarded_headers in-forwarded-json
                        |stripped_headers in-stripped-json
          :examples $ []
          :schema $ quote $ Fn String UpstreamOutcome UpstreamOutcome (List HttpHeader) String (-> HttpResponse)
          :tests $ [] $ %{} 'TestEntry
            :name |aggregates-primary-and-degrades-gracefully-on-secondary-failure
            :code $ quote $ let
                p-ok $ UpstreamOutcome :ok 200
                  []
                    RawUpstreamHeader :name |X-Upstream-Version :value $ &buffer 0x76 0x32
                    RawUpstreamHeader :name |ETag :value $ &buffer 0x22 0x70 0x2d 0x34 0x32 0x22
                    RawUpstreamHeader :name |Cache-Control :value $ &buffer 0x70 0x75 0x62 0x6c 0x69 0x63
                    RawUpstreamHeader :name |Set-Cookie :value $ &buffer 0x73 0x65 0x63 0x72 0x65 0x74
                    RawUpstreamHeader :name |Server :value $ &buffer 0x69 0x6e 0x74 0x65 0x72 0x6e 0x61 0x6c
                  &buffer 0x7b 0x22 0x6e 0x61 0x6d 0x65 0x22 0x3a 0x22 0x61 0x64 0x61 0x22 0x7d
                s-ok $ UpstreamOutcome :ok 200 ([])
                  &buffer 0x7b 0x22 0x69 0x74 0x65 0x6d 0x73 0x22 0x3a 0x5b 0x22 0x61 0x22 0x5d 0x7d
                s-503 $ UpstreamOutcome :ok 503 ([]) (&buffer 0x7b 0x7d)
                in-hdrs $ [] (HttpHeader :name |X-Request-Id :value |req-123) (HttpHeader :name |X-Trace-Id :value |trace-456) (HttpHeader :name |Authorization :value "|Bearer secret") (HttpHeader :name |Cookie :value |sid=secret) (HttpHeader :name |Connection :value |keep-alive)
                full-resp $ build-dashboard-response |42 p-ok s-ok in-hdrs |req-123
                degraded-resp $ build-dashboard-response |42 p-ok
                  UpstreamOutcome :err $ map-upstream-err-kind |deadline |
                  , in-hdrs |req-123
                sec-503-resp $ build-dashboard-response |42 p-ok s-503 in-hdrs |req-123
                timeout-resp $ build-dashboard-response |42
                  UpstreamOutcome :err $ map-upstream-err-kind |deadline |
                  , s-ok in-hdrs |req-123
                transport-resp $ build-dashboard-response |42
                  UpstreamOutcome :err $ map-upstream-err-kind |transport |conn-refused
                  , s-ok in-hdrs |req-123
              assert= 200 $ :status full-resp
              assert= (Some |v2)
                find-header (:headers full-resp) |x-upstream-version
              assert= (Some "|private, no-store")
                find-header (:headers full-resp) |cache-control
              assert= None $ find-header (:headers full-resp) |etag
              assert= None $ find-header (:headers full-resp) |set-cookie
              assert= None $ find-header (:headers full-resp) |server
              assert= (Some |trace-456)
                find-header (:headers full-resp) |x-trace-id
              assert= 200 $ :status degraded-resp
              assert= 200 $ :status sec-503-resp
              assert= 504 $ :status timeout-resp
              assert= 502 $ :status transport-resp
            :tags $ #{} :unit
        'build-sample-download-response $ %{} 'CodeEntry
          :doc "|Build binary PNG download HttpResponse with exact MIME type and Content-Disposition."
          :code $ quote $ defn build-sample-download-response (req-headers request-id)
            let
                extra $ [] (HttpHeader :name |content-type :value |image/png) (HttpHeader :name |content-disposition :value "|attachment; filename=\"sample.png\"")
                hdrs $ response-trace-headers req-headers request-id extra
              HttpResponse :status 200 :headers hdrs :body $ HttpBody :bytes $ sample-png-bytes
          :examples $ []
          :schema $ quote $ Fn (List HttpHeader) String (-> HttpResponse)
        'collect-inbound-connection-tokens $ %{} 'CodeEntry
          :doc "|Collect lowercase header names nominated by inbound Connection headers per RFC 9110."
          :code $ quote $ defn collect-inbound-connection-tokens (headers)
            let
                init-set $ #{}
              foldl headers init-set $ fn (acc h)
                if
                  =
                    ascii-to-lower $ :name h
                    , |connection
                  parse-connection-tokens (:value h) acc
                  , acc
          :examples $ []
          :schema $ quote $ Fn (List HttpHeader)
            -> $ Set String
        'collect-upstream-connection-tokens $ %{} 'CodeEntry
          :doc "|Collect lowercase header names nominated by upstream Connection headers per RFC 9110."
          :code $ quote $ defn collect-upstream-connection-tokens (headers)
            let
                init-set $ #{}
              foldl headers init-set $ fn (acc h)
                if
                  =
                    ascii-to-lower $ :name h
                    , |connection
                  match
                    .to-utf8 $ :value h
                    (:ok text) (parse-connection-tokens text acc)
                    (:err _msg) acc
                  , acc
          :examples $ []
          :schema $ quote $ Fn (List RawUpstreamHeader)
            -> $ Set String
        'decode-upstream-outcome $ %{} 'CodeEntry
          :doc "|Validate upstream UpstreamOutcome, mapping 4xx/5xx or non-JSON bodies to MappedFailure."
          :code $ quote $ defn decode-upstream-outcome (outcome)
            match outcome
              (:err fail) (Result :err fail)
              (:ok st _hdrs body)
                if (>= st 500)
                  Result :err $ MappedFailure :status 502 :code |upstream_5xx :message $ str "|upstream returned HTTP " st
                  if (>= st 400)
                    Result :err $ MappedFailure :status 502 :code |upstream_4xx :message $ str "|upstream returned HTTP " st
                    match (.to-utf8 body)
                      (:err msg)
                        Result :err $ MappedFailure :status 502 :code |invalid_upstream_utf8 :message msg
                      (:ok text)
                        match (json:parse text)
                          (:err msg)
                            Result :err $ MappedFailure :status 502 :code |invalid_upstream_json :message msg
                          (:ok val) (Result :ok val)
          :examples $ []
          :schema $ quote $ Fn UpstreamOutcome
            -> $ Result JsonValue MappedFailure
        'error-json-response $ %{} 'CodeEntry (:doc "|Build uniform JSON error HttpResponse.")
          :code $ quote $ defn error-json-response (status code message req-headers request-id)
            json-response status
              response-trace-headers req-headers request-id $ []
              .to-json $ JsonValue :object $ {}
                |ok $ JsonValue :bool false
                |error $ JsonValue :string code
                |message $ JsonValue :string message
          :examples $ []
          :schema $ quote $ Fn Number String String (List HttpHeader) String (-> HttpResponse)
        'find-header $ %{} 'CodeEntry
          :doc "|Find first HTTP header matching target-name case-insensitively."
          :code $ quote $ defn find-header (headers target-name)
            find-header-at headers (ascii-to-lower target-name) 0
          :examples $ []
          :schema $ quote $ Fn (List HttpHeader) String
            -> $ Option String
        'find-header-at $ %{} 'CodeEntry (:doc "|Recursive case-insensitive header lookup.")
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
        'headers->json-object $ %{} 'CodeEntry
          :doc "|Convert HttpHeader list into a JSON object mapping header name to value."
          :code $ quote $ defn headers->json-object (headers)
            let
                init $ {}
              JsonValue :object $ foldl headers init $ fn (acc h)
                assoc acc (:name h)
                  JsonValue :string $ :value h
          :examples $ []
          :schema $ quote $ Fn (List HttpHeader) (-> JsonValue)
        'json-response $ %{} 'CodeEntry
          :doc "|Build JSON HttpResponse with Content-Type: application/json."
          :code $ quote $ defn json-response (status headers body-text)
            let
                full-headers $ append headers $ HttpHeader :name |content-type :value |application/json
              HttpResponse :status status :headers full-headers :body $ HttpBody :text body-text
          :examples $ []
          :schema $ quote $ Fn Number (List HttpHeader) String (-> HttpResponse)
        'map-upstream-err-kind $ %{} 'CodeEntry
          :doc "|Map upstream failure kind tag to HTTP 504 (deadline) or 502 (transport/limit/capability)."
          :code $ quote $ defn map-upstream-err-kind (kind detail)
            cond
                = kind |deadline
                MappedFailure :status 504 :code |gateway_timeout :message "|upstream request timed out"
              (= kind |response-too-large) (MappedFailure :status 502 :code |bad_gateway_response_too_large :message "|upstream response exceeded max byte limit")
              (= kind |request-too-large) (MappedFailure :status 502 :code |bad_gateway_request_too_large :message "|upstream request exceeded max byte limit")
              (= kind |capability-denied) (MappedFailure :status 502 :code |upstream_capability_denied :message "|CALCIT_HTTP_UPSTREAM is not granted")
              (= kind |invalid-target) (MappedFailure :status 502 :code |invalid_upstream_target :message "|upstream path rejected")
              (= kind |invalid-limit) (MappedFailure :status 502 :code |invalid_upstream_limit :message "|upstream timeout or byte limit invalid")
              true $ MappedFailure :status 502 :code |bad_gateway_transport :message $ str "|upstream transport error: " detail
          :examples $ []
          :schema $ quote $ Fn String String (-> MappedFailure)
          :tests $ [] $ %{} 'TestEntry (:name |maps-deadline-to-504-and-other-errors-to-502)
            :code $ quote $ do
              assert= 504 $ :status $ map-upstream-err-kind |deadline |
              assert= 502 $ :status $ map-upstream-err-kind |transport |reset
              assert= 502 $ :status $ map-upstream-err-kind |response-too-large |
              assert= 502 $ :status $ map-upstream-err-kind |capability-denied |
            :tags $ #{} :unit
        'method-name $ %{} 'CodeEntry (:doc "|Format HttpMethod as uppercase ASCII string.")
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
        'method-not-allowed $ %{} 'CodeEntry
          :doc "|Build 405 Method Not Allowed JSON response with Allow header."
          :code $ quote $ defn method-not-allowed (req-headers request-id allow-str)
            let
                extra $ [] $ HttpHeader :name |allow :value allow-str
                hdrs $ response-trace-headers req-headers request-id extra
              json-response 405 hdrs $ .to-json $ JsonValue :object
                {}
                  |ok $ JsonValue :bool false
                  |error $ JsonValue :string |method_not_allowed
                  |allow $ JsonValue :string allow-str
          :examples $ []
          :schema $ quote $ Fn (List HttpHeader) String String (-> HttpResponse)
        'parse-connection-tokens $ %{} 'CodeEntry
          :doc "|Parse comma-separated RFC 9110 Connection header option tokens into a lowercase Set."
          :code $ quote $ defn parse-connection-tokens (raw-val acc)
            foldl (split raw-val |,) acc $ fn (seen part)
              let
                  token $ ascii-to-lower $ trim part
                if (.blank? token) seen $ .include seen token
          :examples $ []
          :schema $ quote $ Fn String (Set String)
            -> $ Set String
        'parse-timeout-loop $ %{} 'CodeEntry
          :doc "|Iterate query key=value pairs looking for timeout_ms."
          :code $ quote $ defn parse-timeout-loop (pairs idx current)
            if
              >= idx $ count pairs
              Result :ok current
              let
                  pair $ &list:nth pairs idx
                  eq-idx $ &str:find-index pair |=
                  k $ if (< eq-idx 0) pair $ &str:slice pair 0 eq-idx
                  v $ if (< eq-idx 0) | $ &str:slice pair (&+ eq-idx 1)
                if (= k |timeout_ms)
                  match (parse-uint-digits v)
                    (:none) (Result :err "|timeout_ms must be a positive integer")
                    (:some ms)
                      if
                        and (>= ms 50) (<= ms 5000)
                        recur pairs (&+ idx 1) ms
                        Result :err "|timeout_ms must be between 50 and 5000"
                  recur pairs (&+ idx 1) current
          :examples $ []
          :schema $ quote $ Fn (List String) Number Number
            -> $ Result Number String
        'parse-timeout-ms $ %{} 'CodeEntry
          :doc "|Parse optional timeout_ms query param, defaulting to 500 and enforcing 50..=5000 ms."
          :code $ quote $ defn parse-timeout-ms (raw-query)
            if (.blank? raw-query) (Result :ok 500)
              let
                  pairs $ split raw-query |&
                parse-timeout-loop pairs 0 500
          :examples $ []
          :schema $ quote $ Fn String
            -> $ Result Number String
        'parse-uint-digits $ %{} 'CodeEntry
          :doc "|Parse non-empty ASCII unsigned decimal digits into Option Number."
          :code $ quote $ defn parse-uint-digits (s)
            if (.blank? s) None $ parse-uint-loop s 0 (&str:count s) 0
          :examples $ []
          :schema $ quote $ Fn String
            -> $ Option Number
        'parse-uint-loop $ %{} 'CodeEntry
          :doc "|Accumulate ASCII digits into an unsigned integer."
          :code $ quote $ defn parse-uint-loop (s idx total acc)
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
        'response-trace-headers $ %{} 'CodeEntry
          :doc "|Attach X-Request-Id and safe X-Trace-Id (when provided) to response headers."
          :code $ quote $ defn response-trace-headers (req-headers request-id extra)
            let
                with-rid $ append extra $ HttpHeader :name |x-request-id :value request-id
              match (find-header req-headers |x-trace-id)
                (:some trace)
                  if (.blank? trace) with-rid $ append with-rid $ HttpHeader :name |x-trace-id :value trace
                (:none) with-rid
          :examples $ []
          :schema $ quote $ Fn (List HttpHeader) String (List HttpHeader)
            -> $ List HttpHeader
        'safe-inbound-forward? $ %{} 'CodeEntry
          :doc "|Allowlist of safe inbound headers propagated by BFF metadata."
          :code $ quote $ defn safe-inbound-forward? (lower-name)
            or (= lower-name |x-request-id)
              or (= lower-name |x-trace-id)
                or (= lower-name |accept) (= lower-name |x-forwarded-for)
          :examples $ []
          :schema $ quote $ Fn String (-> Bool)
        'safe-upstream-response-header? $ %{} 'CodeEntry
          :doc "|Allowlist of safe non-validator, non-caching upstream metadata headers forwarded to downstream clients."
          :code $ quote $ defn safe-upstream-response-header? (lower-name)
            or (= lower-name |x-upstream-version) (= lower-name |x-upstream-source)
          :examples $ []
          :schema $ quote $ Fn String (-> Bool)
        'sample-png-bytes $ %{} 'CodeEntry
          :doc "|Return a valid 67-byte non-UTF-8 1x1 PNG binary Buffer."
          :code $ quote $ defn sample-png-bytes ()
            &buffer 0x89 0x50 0x4e 0x47 0x0d 0x0a 0x1a 0x0a 0x00 0x00 0x00 0x0d 0x49 0x48 0x44 0x52 0x00 0x00 0x00 0x01 0x00 0x00 0x00 0x01 0x08 0x06 0x00 0x00 0x00 0x1f 0x15 0xc4 0x89 0x00 0x00 0x00 0x0a 0x49 0x44 0x41 0x54 0x78 0x9c 0x63 0x00 0x01 0x00 0x00 0x05 0x00 0x01 0x0d 0x0a 0x2d 0xb4 0x00 0x00 0x00 0x00 0x49 0x45 0x4e 0x44 0xae 0x42 0x60 0x82
          :examples $ []
          :schema $ quote $ Fn (-> Buffer)
        'sanitize-inbound-headers $ %{} 'CodeEntry
          :doc "|Separate safe inbound forwarding headers from stripped sensitive and hop-by-hop headers."
          :code $ quote $ defn sanitize-inbound-headers (headers)
            let
                nominated $ collect-inbound-connection-tokens headers
                init $ SanitizedHeaders :forwarded ([]) :stripped $ []
              foldl headers init $ fn (acc h)
                let
                    lower $ ascii-to-lower $ :name h
                  if
                    or (sensitive-or-hop-header? lower) (.includes? nominated lower)
                    SanitizedHeaders :forwarded (:forwarded acc) :stripped $ append (:stripped acc) lower
                    if (safe-inbound-forward? lower)
                      SanitizedHeaders :forwarded
                        append (:forwarded acc)
                          HttpHeader :name lower :value $ :value h
                        , :stripped $ :stripped acc
                      , acc
          :examples $ []
          :schema $ quote $ Fn (List HttpHeader) (-> SanitizedHeaders)
          :tests $ [] $ %{} 'TestEntry
            :name |strips-sensitive-and-hop-headers-while-keeping-safe-ones
            :code $ quote $ let
                hdrs $ [] (HttpHeader :name |Authorization :value "|Bearer top-secret") (HttpHeader :name |Cookie :value |session=abc) (HttpHeader :name |Connection :value "|keep-alive, X-Forwarded-For") (HttpHeader :name |X-Forwarded-For :value |10.0.0.1) (HttpHeader :name |Transfer-Encoding :value |chunked) (HttpHeader :name |X-Request-Id :value |req-1) (HttpHeader :name |X-Trace-Id :value |trace-9)
                res $ sanitize-inbound-headers hdrs
              assert=
                [] (HttpHeader :name |x-request-id :value |req-1) (HttpHeader :name |x-trace-id :value |trace-9)
                :forwarded res
              assert= ([] |authorization |cookie |connection |x-forwarded-for |transfer-encoding) (:stripped res)
            :tags $ #{} :unit
        'sanitize-upstream-headers $ %{} 'CodeEntry
          :doc "|Filter upstream response headers, excluding sensitive, hop-by-hop, and Connection-nominated headers."
          :code $ quote $ defn sanitize-upstream-headers (headers)
            let
                nominated $ collect-upstream-connection-tokens headers
                init $ []
              foldl headers init $ fn (acc h)
                let
                    lower $ ascii-to-lower $ :name h
                  if
                    and
                      not $ sensitive-or-hop-header? lower
                      and
                        not $ .includes? nominated lower
                        safe-upstream-response-header? lower
                    match
                      .to-utf8 $ :value h
                      (:ok val)
                        append acc $ HttpHeader :name lower :value val
                      (:err _msg) acc
                    , acc
          :examples $ []
          :schema $ quote $ Fn (List RawUpstreamHeader)
            -> $ List HttpHeader
          :tests $ [] $ %{} 'TestEntry
            :name |strips-etag-and-connection-nominated-upstream-headers
            :code $ quote $ let
                hdrs $ []
                  RawUpstreamHeader :name |Connection :value $ &buffer 0x6b 0x65 0x65 0x70 0x2d 0x61 0x6c 0x69 0x76 0x65 0x2c 0x20 0x58 0x2d 0x55 0x70 0x73 0x74 0x72 0x65 0x61 0x6d 0x2d 0x56 0x65 0x72 0x73 0x69 0x6f 0x6e
                  RawUpstreamHeader :name |X-Upstream-Version :value $ &buffer 0x76 0x32
                  RawUpstreamHeader :name |X-Upstream-Source :value $ &buffer 0x72 0x65 0x63
                  RawUpstreamHeader :name |ETag :value $ &buffer 0x22 0x65 0x31 0x22
                  RawUpstreamHeader :name |Set-Cookie :value $ &buffer 0x73 0x3d 0x31
                filtered $ sanitize-upstream-headers hdrs
              assert=
                [] $ HttpHeader :name |x-upstream-source :value |rec
                , filtered
            :tags $ #{} :unit
        'sensitive-or-hop-header? $ %{} 'CodeEntry
          :doc "|Return true if lowercase header name is sensitive or hop-by-hop and must be stripped."
          :code $ quote $ defn sensitive-or-hop-header? (lower-name)
            or (= lower-name |authorization)
              or (= lower-name |cookie)
                or (= lower-name |set-cookie)
                  or (= lower-name |proxy-authorization)
                    or (= lower-name |proxy-authenticate)
                      or (= lower-name |proxy-connection)
                        or (= lower-name |x-api-key)
                          or (= lower-name |connection)
                            or (= lower-name |keep-alive)
                              or (= lower-name |te)
                                or (= lower-name |trailer)
                                  or (= lower-name |transfer-encoding)
                                    or (= lower-name |upgrade)
                                      or (= lower-name |server)
                                        or (= lower-name |host) (= lower-name |content-length)
          :examples $ []
          :schema $ quote $ Fn String (-> Bool)
        'split-raw-path $ %{} 'CodeEntry
          :doc "|Split raw HTTP request target into path and raw query string."
          :code $ quote $ defn split-raw-path (raw-path)
            let
                q-idx $ &str:find-index raw-path |?
              if (< q-idx 0) (ParsedPath :path raw-path :raw-query |)
                ParsedPath :path (&str:slice raw-path 0 q-idx) :raw-query $ &str:slice raw-path $ &+ q-idx 1
          :examples $ []
          :schema $ quote $ Fn String (-> ParsedPath)
        'string-list->json-array $ %{} 'CodeEntry
          :doc "|Convert a List of Strings to a JsonValue :array."
          :code $ quote $ defn string-list->json-array (items)
            let
                init $ []
              JsonValue :array $ foldl items init $ fn (acc item)
                append acc $ JsonValue :string item
          :examples $ []
          :schema $ quote $ Fn (List String) (-> JsonValue)
        'valid-dashboard-id? $ %{} 'CodeEntry
          :doc "|Validate dashboard target ID contains only safe ASCII identifier characters."
          :code $ quote $ defn valid-dashboard-id? (s)
            if (.blank? s) false $ valid-id-loop s 0 $ &str:count s
          :examples $ []
          :schema $ quote $ Fn String (-> Bool)
        'valid-id-loop $ %{} 'CodeEntry
          :doc "|Check each scalar in dashboard ID is ASCII alphanumeric, '-' or '_'."
          :code $ quote $ defn valid-id-loop (s idx total)
            if (>= idx total) true $ match (&str:nth s idx)
              (:none) true
              (:some ch)
                let
                    c $ get-char-code ch
                    ok $ or
                      and (>= c 48) (<= c 57)
                      or
                        and (>= c 65) (<= c 90)
                        or
                          and (>= c 97) (<= c 122)
                          or (= c 45) (= c 95)
                  if ok
                    recur s (&+ idx 1) total
                    , false
          :examples $ []
          :schema $ quote $ Fn String Number Number (-> Bool)
        'validate-upload-body $ %{} 'CodeEntry
          :doc "|Validate binary upload payload size (413) and PNG magic bytes (415/400/200)."
          :code $ quote $ defn validate-upload-body (body max-bytes)
            match body
              (:empty)
                UploadInspection :status 400 :json-body $ .to-json $ JsonValue :object
                  {}
                    |ok $ JsonValue :bool false
                    |error $ JsonValue :string |empty_body
                    |message $ JsonValue :string "|Upload body is empty"
              (:text text)
                let
                    n $ &str:utf8-byte-count text
                  if (> n max-bytes)
                    UploadInspection :status 413 :json-body $ .to-json $ JsonValue :object
                      {}
                        |ok $ JsonValue :bool false
                        |error $ JsonValue :string |payload_too_large
                        |max_bytes $ JsonValue :number max-bytes
                        |actual_bytes $ JsonValue :number n
                    UploadInspection :status 415 :json-body $ .to-json $ JsonValue :object
                      {}
                        |ok $ JsonValue :bool false
                        |error $ JsonValue :string |invalid_magic_bytes
                        |expected $ JsonValue :string |png
                        |message $ JsonValue :string "|Payload does not begin with PNG magic bytes"
              (:bytes buf)
                let
                    n $ buffer-byte-length buf
                  if (> n max-bytes)
                    UploadInspection :status 413 :json-body $ .to-json $ JsonValue :object
                      {}
                        |ok $ JsonValue :bool false
                        |error $ JsonValue :string |payload_too_large
                        |max_bytes $ JsonValue :number max-bytes
                        |actual_bytes $ JsonValue :number n
                    if
                      not $ buffer-has-png-magic? buf
                      UploadInspection :status 415 :json-body $ .to-json $ JsonValue :object
                        {}
                          |ok $ JsonValue :bool false
                          |error $ JsonValue :string |invalid_magic_bytes
                          |expected $ JsonValue :string |png
                          |actual_bytes $ JsonValue :number n
                      UploadInspection :status 200 :json-body $ .to-json $ JsonValue :object
                        {}
                          |ok $ JsonValue :bool true
                          |format $ JsonValue :string |png
                          |content_type $ JsonValue :string |image/png
                          |size_bytes $ JsonValue :number n
                          |magic_hex $ JsonValue :string |89504e470d0a1a0a
          :examples $ []
          :schema $ quote $ Fn HttpBody Number (-> UploadInspection)
          :tests $ [] $ %{} 'TestEntry (:name |validates-png-magic-bytes-and-max-size)
            :code $ quote $ do
              let
                  ok-res $ validate-upload-body
                    HttpBody :bytes $ sample-png-bytes
                    , 8192
                  bad-magic $ validate-upload-body
                    HttpBody :bytes $ &buffer 0xff 0xd8 0xff 0xe0 0x00 0x10 0x4a 0x46 0x49 0x46
                    , 8192
                  too-big $ validate-upload-body
                    HttpBody :bytes $ sample-png-bytes
                    , 16
                  empty-res $ validate-upload-body (HttpBody :empty) 8192
                assert= 200 $ :status ok-res
                assert= true $ &str:includes? (:json-body ok-res) |89504e470d0a1a0a
                assert= 415 $ :status bad-magic
                assert= 413 $ :status too-big
                assert= 400 $ :status empty-res
            :tags $ #{} :unit
      :ns $ %{} 'NsEntry
        :doc "|Pure BFF header filtering, upstream failure mapping, aggregation, and binary upload helpers."
        :code $ quote $ ns app.bff (:require)
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'UpstreamErr $ %{} 'CodeEntry
          :doc "|Failure variants returned by calcit:http/upstream@0.1.0.send."
          :code $ quote $ defenum UpstreamErr (:capability-denied) (:deadline) (:invalid-limit) (:invalid-target) (:request-too-large) (:response-too-large) (:transport String)
          :examples $ []
          :schema $ quote EnumDef
        'UpstreamHeader $ %{} 'CodeEntry
          :doc "|Header entry returned by calcit:http/upstream@0.1.0.send."
          :code $ quote $ defstruct UpstreamHeader (:name String) (:value Buffer)
          :examples $ []
          :schema $ quote StructDef
        'UpstreamMethod $ %{} 'CodeEntry
          :doc "|Method enum accepted by calcit:http/upstream@0.1.0.send."
          :code $ quote $ defenum UpstreamMethod (:get) (:post)
          :examples $ []
          :schema $ quote EnumDef
        'UpstreamResp $ %{} 'CodeEntry
          :doc "|Response record returned by calcit:http/upstream@0.1.0.send."
          :code $ quote $ defstruct UpstreamResp (:body Buffer)
            :headers $ List app.main/UpstreamHeader
            :status UInt16
          :examples $ []
          :schema $ quote StructDef
        'convert-upstream-headers $ %{} 'CodeEntry
          :doc "|Convert upstream transport headers into pure bff/RawUpstreamHeader records."
          :code $ quote $ defn convert-upstream-headers (headers)
            let
                init $ []
              foldl headers init $ fn (acc h)
                append acc $ bff/RawUpstreamHeader :name (:name h) :value $ :value h
          :examples $ []
          :schema $ quote $ Fn (List UpstreamHeader)
            -> $ List bff/RawUpstreamHeader
        'fallback-request-id $ %{} 'CodeEntry
          :doc "|Generate a 32-character hex request ID via wasi:random when X-Request-Id is absent."
          :code $ quote $ defn fallback-request-id ()
            let
                a $ random-hex-8
                b $ random-hex-8
              str a b
          :examples $ []
          :schema $ quote $ Fn (-> String) (:features :io)
        'fetch-upstream $ %{} 'CodeEntry
          :doc "|Perform a bounded GET call against the configured upstream and normalize the result."
          :code $ quote $ defn fetch-upstream (path timeout-u32 max-u32)
            let
                empty-body $ &buffer
              match
                send-upstream (UpstreamMethod :get) path empty-body timeout-u32 max-u32
                (:ok resp)
                  bff/UpstreamOutcome :ok (:status resp)
                    convert-upstream-headers $ :headers resp
                    :body resp
                (:err err)
                  bff/UpstreamOutcome :err $ match err
                    (:deadline) (bff/map-upstream-err-kind |deadline |)
                    (:response-too-large) (bff/map-upstream-err-kind |response-too-large |)
                    (:request-too-large) (bff/map-upstream-err-kind |request-too-large |)
                    (:capability-denied) (bff/map-upstream-err-kind |capability-denied |)
                    (:invalid-target) (bff/map-upstream-err-kind |invalid-target |)
                    (:invalid-limit) (bff/map-upstream-err-kind |invalid-limit |)
                    (:transport detail) (bff/map-upstream-err-kind |transport detail)
          :examples $ []
          :schema $ quote $ Fn String UInt32 UInt32 (-> bff/UpstreamOutcome)
        'handle $ %{} 'CodeEntry
          :doc "|WASI HTTP incoming-handler entrypoint for BFF aggregation, header filtering, and binary upload/download."
          :code $ quote $ defn handle (req)
            let
                method $ bff/method-name $ :method req
                parsed $ bff/split-raw-path $ :path req
                path $ :path parsed
                headers $ :headers req
                req-id $ match (bff/find-header headers |x-request-id)
                  (:some existing)
                    if (.blank? existing) (fallback-request-id) existing
                  (:none) (fallback-request-id)
              cond
                  = path |/health
                  if (= method |GET)
                    Result :ok $ bff/json-response 200
                      bff/response-trace-headers headers req-id $ []
                      .to-json $ JsonValue :object $ {}
                        |ok $ JsonValue :bool true
                        |service $ JsonValue :string |wasi-http-bff
                    Result :ok $ bff/method-not-allowed headers req-id |GET
                (starts-with? path |/api/dashboard/)
                  if (= method |GET)
                    let
                        target-id $ strip-prefix path |/api/dashboard/
                      if
                        not $ bff/valid-dashboard-id? target-id
                        Result :ok $ bff/error-json-response 400 |invalid_id "|Dashboard id must be non-empty alphanumeric, '-' or '_'" headers req-id
                        match
                          bff/parse-timeout-ms $ :raw-query parsed
                          (:err reason)
                            Result :ok $ bff/error-json-response 400 |invalid_timeout reason headers req-id
                          (:ok timeout-ms)
                            match (number->uint32 timeout-ms)
                              (:err reason)
                                Result :ok $ bff/error-json-response 400 |invalid_timeout reason headers req-id
                              (:ok timeout-u32)
                                match (number->uint32 16384)
                                  (:err reason)
                                    Result :ok $ bff/error-json-response 500 |internal_limit_error reason headers req-id
                                  (:ok max-u32)
                                    let
                                        primary-res $ fetch-upstream (str |/profile/ target-id) timeout-u32 max-u32
                                        secondary-res $ fetch-upstream (str |/recommendations/ target-id) timeout-u32 max-u32
                                      Result :ok $ bff/build-dashboard-response target-id primary-res secondary-res headers req-id
                    Result :ok $ bff/method-not-allowed headers req-id |GET
                (= path |/api/files/validate)
                  if (= method |POST)
                    let
                        inspected $ bff/validate-upload-body (:body req) 8192
                      Result :ok $ bff/json-response (:status inspected)
                        bff/response-trace-headers headers req-id $ []
                        :json-body inspected
                    Result :ok $ bff/method-not-allowed headers req-id |POST
                (= path |/api/files/sample.png)
                  if (= method |GET)
                    Result :ok $ bff/build-sample-download-response headers req-id
                    Result :ok $ bff/method-not-allowed headers req-id |GET
                true $ Result :ok $ bff/error-json-response 404 |not_found "|Route not found" headers req-id
          :examples $ []
          :schema $ quote $ Fn HttpRequest
            -> $ Result HttpResponse String
            :features :io
        'random-hex-8 $ %{} 'CodeEntry
          :doc "|Generate 16 lowercase hex characters from 8 CSPRNG bytes."
          :code $ quote $ defn random-hex-8 ()
            match (secure-random-bytes 8)
              (:ok buf)
                let
                    raw $ str buf
                    inner $ strip-suffix (strip-prefix raw "|(&buffer ") "|)"
                  &str:replace inner "| " |
              (:err _msg) |0000000000000000
          :examples $ []
          :schema $ quote $ Fn (-> String) (:features :io)
        'reload! $ %{} 'CodeEntry (:doc "|No-op reload placeholder.")
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'send-upstream $ %{} 'CodeEntry
          :doc "|Bounded synchronous outbound request adapter via calcit:http/upstream@0.1.0."
          :code $ quote $ defwasm-import send-upstream (method path body timeout-ms max-bytes) |calcit:http/upstream@0.1.0 |send
          :examples $ []
          :schema $ quote $ Fn UpstreamMethod String Buffer UInt32 UInt32
            -> $ Result UpstreamResp UpstreamErr
      :ns $ %{} 'NsEntry
        :doc "|WASI HTTP BFF proxy incoming-handler entrypoint."
        :code $ quote $ ns app.main
          :require $ app.bff :as bff

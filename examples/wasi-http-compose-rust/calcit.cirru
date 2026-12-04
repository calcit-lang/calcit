
{}
  :about "|Machine-generated snapshot. Do not edit directly — changes will be overwritten. Use `calcit query` to inspect and `calcit edit`/`calcit tree` to modify. Run `calcit docs agents --contract` before mutations; use `--full` for first orientation or changed contract digest. Manual edits must follow format and schema conventions, then run `calcit edit format`."
  :package |app
  :entries $ {} $ :default
    {}
      :description "|WASI 0.2.12 HTTP proxy service composed with a pure-Rust demo:crypto/signer@0.1.0 Component"
      :init-fn 'app.main/handle
      :mode :native
      :reload-fn 'app.main/reload!
      :target :wasm
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.crypto-router $ %{} 'FileEntry
      :defs $ {}
        'ErrorReply $ %{} 'CodeEntry (:doc "|Uniform typed JSON error envelope.")
          :code $ quote $ defstruct ErrorReply (:code String) (:message String)
          :examples $ []
          :schema $ quote StructDef
        'HealthReply $ %{} 'CodeEntry (:doc "|Typed JSON response for GET /health.")
          :code $ quote $ defstruct HealthReply (:ok Bool)
          :examples $ []
          :schema $ quote StructDef
        'SignReply $ %{} 'CodeEntry (:doc "|Typed JSON response for POST /api/webhook/sign.")
          :code $ quote $ defstruct SignReply (:algorithm String) (:signature String)
          :examples $ []
          :schema $ quote StructDef
        'VerifyReply $ %{} 'CodeEntry
          :doc "|Typed JSON response for POST /api/webhook/verify."
          :code $ quote $ defstruct VerifyReply (:verified Bool)
          :examples $ []
          :schema $ quote StructDef
        'ascii-to-lower $ %{} 'CodeEntry
          :doc "|Convert ASCII uppercase letters to lowercase while keeping all other Unicode scalars unchanged."
          :code $ quote $ defn ascii-to-lower (s)
            let
                empty-chunks $ []
              ascii-to-lower-loop s 0 (&str:count s) empty-chunks
          :examples $ []
          :schema $ quote $ Fn String (-> String)
          :tests $ [] $ %{} 'TestEntry (:name |lowercases-ascii-header-names)
            :code $ quote $ do
              assert= |x-webhook-secret $ ascii-to-lower |X-Webhook-Secret
              assert= |x-signature-256 $ ascii-to-lower |X-Signature-256
              assert= "|hdr-中文" $ ascii-to-lower "|HDR-中文"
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
        'binary-response $ %{} 'CodeEntry
          :doc "|Construct a binary HttpResponse with status code, content-type header, and Buffer body."
          :code $ quote $ defn binary-response (status content-type payload)
            let
                hdrs $ [] $ HttpHeader :name |content-type :value content-type
                resp-body $ HttpBody :bytes payload
              HttpResponse :status status :headers hdrs :body resp-body
          :examples $ []
          :schema $ quote $ Fn Number String Buffer (-> HttpResponse)
          :tests $ [] $ %{} 'TestEntry (:name |builds-binary-response)
            :code $ quote $ let
                payload $ &buffer 1 2 255
                resp $ binary-response 200 |application/octet-stream payload
              assert= 200 $ :status resp
              assert= (Some |application/octet-stream)
                find-header (:headers resp) |content-type
              assert= (HttpBody :bytes payload) (:body resp)
            :tags $ #{} :unit
        'extract-utf8-body $ %{} 'CodeEntry
          :doc "|Extract UTF-8 body text for webhook signing/verification; reject non-UTF-8 binary bodies."
          :code $ quote $ defn extract-utf8-body (body)
            match body
              (:empty) (Result :ok |)
              (:text s) (Result :ok s)
              (:bytes _buf) (Result :err "|body must be valid UTF-8 text")
          :examples $ []
          :schema $ quote $ Fn HttpBody
            -> $ Result String String
          :tests $ [] $ %{} 'TestEntry (:name |extracts-empty-and-text-rejects-bytes)
            :code $ quote $ do
              assert= (Result :ok |)
                extract-utf8-body $ HttpBody :empty
              assert= (Result :ok |hello)
                extract-utf8-body $ HttpBody :text |hello
              assert= true $ .err? $ extract-utf8-body
                HttpBody :bytes $ &buffer 255
            :tags $ #{} :unit
        'find-header $ %{} 'CodeEntry
          :doc "|Find the first HTTP header value matching target name case-insensitively."
          :code $ quote $ defn find-header (headers target)
            find-header-at headers (ascii-to-lower target) 0
          :examples $ []
          :schema $ quote $ Fn (List HttpHeader) String
            -> $ Option String
          :tests $ [] $ %{} 'TestEntry (:name |finds-headers-case-insensitively)
            :code $ quote $ let
                headers $ [] (HttpHeader :name |X-Webhook-Secret :value |s3cr3t) (HttpHeader :name |X-Signature-256 :value |deadbeef)
              assert= (Some |s3cr3t) (find-header headers |x-webhook-secret)
              assert= (Some |deadbeef) (find-header headers |X-SIGNATURE-256)
              assert= None $ find-header headers |x-missing
            :tags $ #{} :unit
        'find-header-at $ %{} 'CodeEntry
          :doc "|Scan headers from idx for a case-insensitive header name match."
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
        'json-error-response $ %{} 'CodeEntry (:doc "|Construct a JSON error HttpResponse.")
          :code $ quote $ defn json-error-response (status code message)
            let
                payload $ ErrorReply :code code :message message
              json-response status $ json-stringify $ encode-map-as payload app.crypto-router/ErrorReply
          :examples $ []
          :schema $ quote $ Fn Number String String (-> HttpResponse)
        'json-response $ %{} 'CodeEntry
          :doc "|Construct a JSON HttpResponse with status code and UTF-8 body."
          :code $ quote $ defn json-response (status body)
            let
                hdrs $ [] $ HttpHeader :name |content-type :value "|application/json; charset=utf-8"
                resp-body $ HttpBody :text body
              HttpResponse :status status :headers hdrs :body resp-body
          :examples $ []
          :schema $ quote $ Fn Number String (-> HttpResponse)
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
          :doc "|Construct a 405 JSON response with Allow header."
          :code $ quote $ defn method-not-allowed (allow-value)
            let
                payload $ ErrorReply :code |method_not_allowed :message $ str "|expected " allow-value
                hdrs $ [] (HttpHeader :name |content-type :value "|application/json; charset=utf-8") (HttpHeader :name |allow :value allow-value)
                resp-body $ HttpBody :text $ json-stringify (encode-map-as payload app.crypto-router/ErrorReply)
              HttpResponse :status 405 :headers hdrs :body resp-body
          :examples $ []
          :schema $ quote $ Fn String (-> HttpResponse)
          :tests $ [] $ %{} 'TestEntry (:name |builds-405-with-allow-header)
            :code $ quote $ let
                resp $ method-not-allowed |POST
              assert= 405 $ :status resp
              assert= (Some |POST)
                find-header (:headers resp) |allow
            :tags $ #{} :unit
        'require-nonblank-header $ %{} 'CodeEntry
          :doc "|Read a required non-blank HTTP header case-insensitively."
          :code $ quote $ defn require-nonblank-header (headers target)
            match (find-header headers target)
              (:none) None
              (:some raw)
                let
                    trimmed $ trim raw
                  if (= trimmed |) None $ Some trimmed
          :examples $ []
          :schema $ quote $ Fn (List HttpHeader) String
            -> $ Option String
          :tests $ [] $ %{} 'TestEntry (:name |rejects-missing-or-blank-headers)
            :code $ quote $ let
                headers $ [] (HttpHeader :name |X-Webhook-Secret :value "|  top-secret  ") (HttpHeader :name |X-Blank :value "|   ")
              assert= (Some |top-secret) (require-nonblank-header headers |x-webhook-secret)
              assert= None $ require-nonblank-header headers |x-blank
              assert= None $ require-nonblank-header headers |x-none
            :tags $ #{} :unit
        'strip-query-string $ %{} 'CodeEntry
          :doc "|Strip query string starting at the first '?' from an HTTP request path."
          :code $ quote $ defn strip-query-string (raw-path)
            let
                q-idx $ &str:find-index raw-path |?
              if (< q-idx 0) raw-path $ &str:slice raw-path 0 q-idx
          :examples $ []
          :schema $ quote $ Fn String (-> String)
          :tests $ [] $ %{} 'TestEntry (:name |strips-query-string-from-routes)
            :code $ quote $ do
              assert= |/health $ strip-query-string |/health?probe=1
              assert= |/api/hash $ strip-query-string |/api/hash?fmt=json&v=2
              assert= |/health $ strip-query-string |/health?a=1?b=2
              assert= |/health $ strip-query-string |/health
              assert= | $ strip-query-string |?probe=1
            :tags $ #{} :unit
        'with-instance-turn $ %{} 'CodeEntry
          :doc "|Append X-Instance-Turn header to an HttpResponse to observe component instance reuse."
          :code $ quote $ defn with-instance-turn (resp turn)
            let
                turn-hdr $ HttpHeader :name |x-instance-turn :value $ str turn
                hdrs $ &list:concat (:headers resp) ([] turn-hdr)
              HttpResponse :status (:status resp) :headers hdrs :body $ :body resp
          :examples $ []
          :schema $ quote $ Fn HttpResponse Number (-> HttpResponse)
          :tests $ [] $ %{} 'TestEntry (:name |attaches-instance-turn-header)
            :code $ quote $ let
                base $ json-response 200 |{}
                with-turn $ with-instance-turn base 7
              assert= 200 $ :status with-turn
              assert= (Some |7)
                find-header (:headers with-turn) |x-instance-turn
              assert= (Some "|application/json; charset=utf-8")
                find-header (:headers with-turn) |content-type
            :tags $ #{} :unit
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.crypto-router
    'app.main $ %{} 'FileEntry
      :defs $ {}
        '*turn-counter $ %{} 'CodeEntry
          :doc "|Per-instance monotonic HTTP request turn counter demonstrating Wasmtime instance reuse."
          :code $ quote $ defref *turn-counter 0
          :examples $ []
          :schema $ quote $ Ref Number
        'DigestInfo $ %{} 'CodeEntry
          :doc "|Canonical ABI digest-info record returned by demo:crypto/signer@0.1.0."
          :code $ quote $ defstruct DigestInfo (:algorithm String) (:hex String)
          :examples $ []
          :schema $ quote StructDef
        'bump-turn! $ %{} 'CodeEntry
          :doc "|Increment persistent per-instance turn counter and return the new count."
          :code $ quote $ defn bump-turn! ()
            let
                next $ &+ @*turn-counter 1
              reset! *turn-counter next
              , next
          :examples $ []
          :schema $ quote $ Fn (-> Number) (:features :state)
        'handle $ %{} 'CodeEntry
          :doc "|WASI HTTP incoming-handler delegating SHA-256 and HMAC-SHA256 operations to an external Rust WASI component."
          :code $ quote $ defn handle (req)
            let
                method $ router/method-name $ :method req
                path $ router/strip-query-string $ :path req
                headers $ :headers req
                body $ :body req
                turn $ bump-turn!
                resp $ cond
                    = path |/health
                    if (= method |GET)
                      router/json-response 200 $ json-stringify $ encode-map-as (router/HealthReply :ok true) app.crypto-router/HealthReply
                      router/method-not-allowed |GET
                  (= path |/api/hash)
                    if (= method |POST)
                      let
                          digest $ match body
                            (:empty) (sha256-text |)
                            (:text s) (sha256-text s)
                            (:bytes buf) (sha256-bytes buf)
                        router/json-response 200 $ json-stringify $ encode-map-as digest app.main/DigestInfo
                      router/method-not-allowed |POST
                  (= path |/api/hash/raw)
                    if (= method |POST)
                      match body
                        (:empty)
                          router/binary-response 200 |application/octet-stream $ sha256-raw $ &buffer
                        (:bytes buf)
                          router/binary-response 200 |application/octet-stream $ sha256-raw buf
                        (:text _s)
                          router/json-error-response 400 |expected_binary_body "|POST /api/hash/raw expects raw non-UTF-8 binary bytes; use POST /api/hash for UTF-8 text"
                      router/method-not-allowed |POST
                  (= path |/api/webhook/sign)
                    if (= method |POST)
                      match (router/require-nonblank-header headers |x-webhook-secret)
                        (:none) (router/json-error-response 400 |missing_secret "|missing x-webhook-secret header")
                        (:some secret)
                          match (router/extract-utf8-body body)
                            (:err msg) (router/json-error-response 400 |invalid_utf8_body msg)
                            (:ok text)
                              let
                                  sig $ hmac-sha256-hex secret text
                                  reply $ router/SignReply :algorithm |hmac-sha256 :signature sig
                                router/json-response 200 $ json-stringify $ encode-map-as reply app.crypto-router/SignReply
                      router/method-not-allowed |POST
                  (= path |/api/webhook/verify)
                    if (= method |POST)
                      match (router/require-nonblank-header headers |x-webhook-secret)
                        (:none) (router/json-error-response 400 |missing_secret "|missing x-webhook-secret header")
                        (:some secret)
                          match (router/require-nonblank-header headers |x-signature-256)
                            (:none) (router/json-error-response 400 |missing_signature "|missing x-signature-256 header")
                            (:some sig)
                              match (router/extract-utf8-body body)
                                (:err msg) (router/json-error-response 400 |invalid_utf8_body msg)
                                (:ok text)
                                  let
                                      verified $ verify-hmac-sha256 secret text sig
                                      reply $ router/VerifyReply :verified verified
                                    router/json-response 200 $ json-stringify $ encode-map-as reply app.crypto-router/VerifyReply
                      router/method-not-allowed |POST
                  true $ router/json-error-response 404 |not_found "|route not found"
              Result :ok $ router/with-instance-turn resp turn
          :examples $ []
          :schema $ quote $ Fn HttpRequest
            -> $ Result HttpResponse String
            :features :state
        'hmac-sha256-hex $ %{} 'CodeEntry
          :doc "|Imported HMAC-SHA256 hex signer from external demo:crypto/signer@0.1.0 component."
          :code $ quote $ defwasm-import hmac-sha256-hex (secret message) |demo:crypto/signer@0.1.0 |hmac-sha256-hex
          :examples $ []
          :schema $ quote $ Fn String String (-> String)
        'reload! $ %{} 'CodeEntry (:doc "|No-op reload placeholder.")
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'sha256-bytes $ %{} 'CodeEntry
          :doc "|Imported SHA-256 byte-buffer digester from external demo:crypto/signer@0.1.0 component."
          :code $ quote $ defwasm-import sha256-bytes (data) |demo:crypto/signer@0.1.0 |sha256-bytes
          :examples $ []
          :schema $ quote $ Fn Buffer (-> DigestInfo)
        'sha256-raw $ %{} 'CodeEntry
          :doc "|Imported SHA-256 raw 32-byte digest function from external demo:crypto/signer@0.1.0 component."
          :code $ quote $ defwasm-import sha256-raw (payload) |demo:crypto/signer@0.1.0 |sha256-raw
          :examples $ []
          :schema $ quote $ Fn Buffer (-> Buffer)
        'sha256-text $ %{} 'CodeEntry
          :doc "|Imported SHA-256 UTF-8 text digester from external demo:crypto/signer@0.1.0 component."
          :code $ quote $ defwasm-import sha256-text (text) |demo:crypto/signer@0.1.0 |sha256-text
          :examples $ []
          :schema $ quote $ Fn String (-> DigestInfo)
        'verify-hmac-sha256 $ %{} 'CodeEntry
          :doc "|Imported constant-time HMAC-SHA256 verifier from external demo:crypto/signer@0.1.0 component."
          :code $ quote $ defwasm-import verify-hmac-sha256 (secret message signature-hex) |demo:crypto/signer@0.1.0 |verify-hmac-sha256
          :examples $ []
          :schema $ quote $ Fn String String String (-> Bool)
      :ns $ %{} 'NsEntry
        :doc "|WASI HTTP incoming-handler composing external demo:crypto/signer@0.1.0 imports."
        :code $ quote $ ns app.main
          :require $ app.crypto-router :as router

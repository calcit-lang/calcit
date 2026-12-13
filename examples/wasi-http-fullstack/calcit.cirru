
{}
  :about "|Machine-generated snapshot. Do not edit directly — changes will be overwritten. Use `calcit query` to inspect and `calcit edit`/`calcit tree` to modify. Run `calcit docs agents --contract` before mutations; use `--full` for first orientation or changed contract digest. Manual edits must follow format and schema conventions, then run `calcit edit format`."
  :package |app
  :entries $ {}
    :default $ {}
      :description "|WASI 0.2.12 HTTP server for shared-contract fullstack auth, signed cookies/JWT, and webhook verification"
      :init-fn 'app.server/handle
      :mode :native
      :reload-fn 'app.server/reload!
      :target :wasm
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
    :js $ {}
      :description "|Browser/Node ES module client sharing app.contract with WASI HTTP server"
      :init-fn 'app.client/main!
      :mode :js
      :reload-fn 'app.client/reload!
      :target :browser
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.client $ %{} 'FileEntry
      :defs $ {}
        'ClientHttpReply $ %{} 'CodeEntry
          :doc "|Normalized HTTP response fields extracted from FetchResponseHost."
          :code $ quote $ defstruct ClientHttpReply (:status Number)
            :set-cookie $ Option String
            :www-authenticate $ Option String
            :allow $ Option String
            :body String
          :examples $ []
          :schema $ quote StructDef
        'FetchHeadersHost $ %{} 'CodeEntry (:doc "|Typed JS Fetch Headers adapter host trait.")
          :code $ quote $ deftrait FetchHeadersHost
            .get $ Fn FetchHeadersHost String $ -> (JsNullish String)
          :examples $ []
          :ffi $ {} (:backend :js) (:kind :external-object) (:target :browser)
            :names $ {} $ :get |get
          :schema $ quote Trait
        'FetchResponseHost $ %{} 'CodeEntry (:doc "|Typed JS Fetch Response adapter host trait.")
          :code $ quote $ deftrait FetchResponseHost (:status Number) (:headers JsObject)
            .text $ Fn FetchResponseHost $ -> JsObject
          :examples $ []
          :ffi $ {} (:backend :js) (:kind :external-object) (:target :browser)
          :schema $ quote Trait
        'GlobalEnvHost $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait GlobalEnvHost
            :server-url $ JsNullish String
          :examples $ []
          :ffi $ {} (:backend :js) (:kind :external-object) (:target :browser)
            :names $ {} $ :server-url |__CALCIT_SERVER_URL__
          :schema $ quote Trait
        'assert-true! $ %{} 'CodeEntry
          :doc "|Assert boolean condition holds, raising a descriptive error otherwise."
          :code $ quote $ defn assert-true! (cond? msg)
            if cond? &unit $ raise msg
          :examples $ []
          :schema $ quote $ Fn Bool String (-> Unit)
        'decode-api-error-resp $ %{} 'CodeEntry
          :doc "|Decode JSON response body into contract/ApiErrorResp."
          :code $ quote $ defn decode-api-error-resp (raw)
            let?
                parsed $ json:parse raw
              try-decode-map-as parsed contract/ApiErrorResp
          :examples $ []
          :schema $ quote $ Fn String
            -> $ Result contract/ApiErrorResp String
            :open :decode
        'decode-health-resp $ %{} 'CodeEntry
          :doc "|Decode JSON response body into contract/HealthResp."
          :code $ quote $ defn decode-health-resp (raw)
            let?
                parsed $ json:parse raw
              try-decode-map-as parsed contract/HealthResp
          :examples $ []
          :schema $ quote $ Fn String
            -> $ Result contract/HealthResp String
            :open :decode
        'decode-login-resp $ %{} 'CodeEntry
          :doc "|Decode JSON response body into contract/LoginResp."
          :code $ quote $ defn decode-login-resp (raw)
            let?
                parsed $ json:parse raw
              try-decode-map-as parsed contract/LoginResp
          :examples $ []
          :schema $ quote $ Fn String
            -> $ Result contract/LoginResp String
            :open :decode
        'decode-me-resp $ %{} 'CodeEntry (:doc "|Decode JSON response body into contract/MeResp.")
          :code $ quote $ defn decode-me-resp (raw)
            let?
                parsed $ json:parse raw
              try-decode-map-as parsed contract/MeResp
          :examples $ []
          :schema $ quote $ Fn String
            -> $ Result contract/MeResp String
            :open :decode
        'decode-webhook-resp $ %{} 'CodeEntry
          :doc "|Decode JSON response body into contract/WebhookVerifyResp."
          :code $ quote $ defn decode-webhook-resp (raw)
            let?
                parsed $ json:parse raw
              try-decode-map-as parsed contract/WebhookVerifyResp
          :examples $ []
          :schema $ quote $ Fn String
            -> $ Result contract/WebhookVerifyResp String
            :open :decode
        'encode-login-req $ %{} 'CodeEntry (:doc "|Encode contract/LoginReq into JSON wire text.")
          :code $ quote $ defn encode-login-req (req)
            json-stringify $ encode-map-as req contract/LoginReq
          :examples $ []
          :schema $ quote $ Fn contract/LoginReq (-> String) (:open :decode)
        'encode-webhook-req $ %{} 'CodeEntry
          :doc "|Encode contract/WebhookVerifyReq into JSON wire text."
          :code $ quote $ defn encode-webhook-req (req)
            json-stringify $ encode-map-as req contract/WebhookVerifyReq
          :examples $ []
          :schema $ quote $ Fn contract/WebhookVerifyReq (-> String) (:open :decode)
        'extract-sid-from-set-cookie $ %{} 'CodeEntry
          :doc "|Extract sid cookie token from a Set-Cookie header string."
          :code $ quote $ defn extract-sid-from-set-cookie (set-cookie-hdr)
            let
                parts $ split set-cookie-hdr |;
                first-kv $ if
                  > (count parts) 0
                  &list:nth parts 0
                  , |
              contract/parse-cookie-value first-kv |sid
          :examples $ []
          :schema $ quote $ Fn String
            -> $ Option String
        'fetch-http $ %{} 'CodeEntry
          :doc "|Perform an async HTTP request via js/fetch and return closed ClientHttpReply."
          :code $ quote $ defn fetch-http (url method headers-obj body-opt)
            match
              try-js $ let
                  init-obj $ match body-opt
                    (:some body-str)
                      js-object (:method method) (:headers headers-obj) (:body body-str)
                    (:none)
                      js-object (:method method) (:headers headers-obj)
                  raw-resp $ calcit.js/js-await $ js/fetch url init-obj
                  resp $ js-cast raw-resp FetchResponseHost
                  hdrs $ js-cast (.-headers resp) FetchHeadersHost
                  set-cookie $ js-nullish->option $ hdrs .get |set-cookie
                  www-auth $ js-nullish->option $ hdrs .get |www-authenticate
                  allow-hdr $ js-nullish->option $ hdrs .get |allow
                  raw-text $ calcit.js/js-await $ resp .text
                match (try-decode-map-as raw-text String)
                  (:err msg) (Result :err msg)
                  (:ok text)
                    Result :ok $ ClientHttpReply :status (.-status resp) :set-cookie set-cookie :www-authenticate www-auth :allow allow-hdr :body text
              (:err err-msg) (Result :err err-msg)
              (:ok res) res
          :examples $ []
          :schema $ quote $ Fn String String JsObject (Option String)
            -> $ Result ClientHttpReply String
            :features :js-ffi
            :async
            :open :decode
        'main! $ %{} 'CodeEntry
          :doc "|Default browser/Node JS entrypoint running smoke check against CALCIT_SERVER_URL or localhost:8080."
          :code $ quote $ defn main! ()
            let
                env-host $ js-cast js/globalThis GlobalEnvHost
                base-url $ .unwrap-or
                  js-nullish->option $ .-server-url env-host
                  , |http://127.0.0.1:8080
                summary $ calcit.js/js-await $ run-smoke! base-url
              println summary
              , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io :js-ffi) (:async) (:open :decode)
        'reload! $ %{} 'CodeEntry (:doc "|No-op JS reload placeholder.")
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'run-repeated-turns $ %{} 'CodeEntry
          :doc "|Exercise repeated /api/me and /api/webhook/verify requests sequentially against live WASI server."
          :code $ quote $ defn run-repeated-turns (base-url token remaining)
            if (<= remaining 0) &unit $ let
                me-res $ calcit.js/js-await $ fetch-http (str base-url |/api/me?turn= remaining) |GET
                  js-object $ :Authorization $ str "|Bearer " token
                  , None
                me-reply $ match me-res
                  (:ok r) r
                  (:err e) (raise e)
                _ $ assert-true!
                  = (:status me-reply) 200
                  str "|expected 200 on repeated /api/me, got " $ :status me-reply
                payload $ str "|{\"turn\":" remaining |}
                sig $ contract/hmac-sha256-hex |calcit-webhook-secret-2026 payload
                wh-body $ encode-webhook-req $ contract/WebhookVerifyReq :payload payload :signature (str |sha256= sig)
                wh-res $ calcit.js/js-await $ fetch-http (str base-url |/api/webhook/verify) |POST
                  js-object $ :Content-Type |application/json
                  Some wh-body
                wh-reply $ match wh-res
                  (:ok r) r
                  (:err e) (raise e)
                _ $ assert-true!
                  = (:status wh-reply) 200
                  str "|expected 200 on repeated webhook, got " $ :status wh-reply
                wh-decoded $ match
                  decode-webhook-resp $ :body wh-reply
                  (:ok w) w
                  (:err e) (raise e)
                _ $ assert-true! (:verified wh-decoded) |expected-repeated-webhook-verified-true
              run-repeated-turns base-url token $ &- remaining 1
          :examples $ []
          :schema $ quote $ Fn String String Number (-> Unit) (:features :js-ffi) (:async) (:open :decode)
        'run-smoke! $ %{} 'CodeEntry
          :doc "|Execute end-to-end JS client verification against a running WASI HTTP server URL."
          :code $ quote $ defn run-smoke! (base-url)
            let
                b64-rt $ contract/base64-decode-utf8 $ contract/base64-encode-utf8 "|hello 中文🚀"
                _ $ assert-true!
                  = b64-rt $ Result :ok "|hello 中文🚀"
                  , |js-base64-roundtrip-failed
                b64u-rt $ contract/base64url-decode-utf8 $ contract/base64url-encode-utf8 "|jwt-payload-中文"
                _ $ assert-true!
                  = b64u-rt $ Result :ok "|jwt-payload-中文"
                  , |js-base64url-roundtrip-failed
                health-res $ calcit.js/js-await $ fetch-http (str base-url |/health?client=js) |GET (js-object) None
                health-reply $ match health-res
                  (:ok r) r
                  (:err e) (raise e)
                _ $ assert-true!
                  = (:status health-reply) 200
                  str "|health expected 200, got " $ :status health-reply
                health-dto $ match
                  decode-health-resp $ :body health-reply
                  (:ok h) h
                  (:err e) (raise e)
                _ $ assert-true!
                  and (:ok? health-dto)
                    = (:service health-dto) |wasi-http-fullstack
                  , |health-dto-mismatch
                login-req $ contract/LoginReq :username |alice :password |calcit-secret :role $ Some |admin
                login-res $ calcit.js/js-await $ fetch-http (str base-url |/api/login?next=/) |POST
                  js-object $ :Content-Type |application/json
                  Some $ encode-login-req login-req
                login-reply $ match login-res
                  (:ok r) r
                  (:err e) (raise e)
                _ $ assert-true!
                  = (:status login-reply) 200
                  str "|login expected 200, got " $ :status login-reply
                login-dto $ match
                  decode-login-resp $ :body login-reply
                  (:ok d) d
                  (:err e) (raise e)
                token $ :token login-dto
                _ $ assert-true!
                  and (:ok? login-dto)
                    = (:username login-dto) |alice
                    = (:role login-dto) |admin
                  , |login-dto-mismatch
                set-cookie-str $ match (:set-cookie login-reply)
                  (:some sc) sc
                  (:none) (raise |missing-set-cookie-header)
                cookie-token $ match (extract-sid-from-set-cookie set-cookie-str)
                  (:some ct) ct
                  (:none) (raise |missing-sid-in-set-cookie)
                _ $ assert-true! (= cookie-token token) |cookie-token-must-match-login-token
                me-bearer-res $ calcit.js/js-await $ fetch-http (str base-url |/api/me?mode=bearer) |GET
                  js-object $ :Authorization $ str "|Bearer " token
                  , None
                me-bearer-reply $ match me-bearer-res
                  (:ok r) r
                  (:err e) (raise e)
                _ $ assert-true!
                  = (:status me-bearer-reply) 200
                  , |me-bearer-expected-200
                me-bearer-dto $ match
                  decode-me-resp $ :body me-bearer-reply
                  (:ok m) m
                  (:err e) (raise e)
                _ $ assert-true!
                  and (:ok? me-bearer-dto)
                    = (:username me-bearer-dto) |alice
                    = (:scheme me-bearer-dto) |bearer
                  , |me-bearer-dto-mismatch
                me-cookie-res $ calcit.js/js-await $ fetch-http (str base-url |/api/me?mode=cookie) |GET
                  js-object $ :Cookie $ str |sid= cookie-token
                  , None
                me-cookie-reply $ match me-cookie-res
                  (:ok r) r
                  (:err e) (raise e)
                _ $ assert-true!
                  = (:status me-cookie-reply) 200
                  , |me-cookie-expected-200
                me-cookie-dto $ match
                  decode-me-resp $ :body me-cookie-reply
                  (:ok m) m
                  (:err e) (raise e)
                _ $ assert-true!
                  and (:ok? me-cookie-dto)
                    = (:username me-cookie-dto) |alice
                    = (:scheme me-cookie-dto) |cookie
                  , |me-cookie-dto-mismatch
                tampered-res $ calcit.js/js-await $ fetch-http (str base-url |/api/me) |GET
                  js-object $ :Authorization $ str "|Bearer " token |x
                  , None
                tampered-reply $ match tampered-res
                  (:ok r) r
                  (:err e) (raise e)
                _ $ assert-true!
                  = (:status tampered-reply) 401
                  , |tampered-token-expected-401
                _ $ assert-true!
                  .some? $ :www-authenticate tampered-reply
                  , |expected-www-authenticate-on-401
                tampered-err $ match
                  decode-api-error-resp $ :body tampered-reply
                  (:ok e) e
                  (:err msg) (raise msg)
                _ $ assert-true!
                  and
                    not $ :ok? tampered-err
                    = (:status tampered-err) 401
                  , |tampered-error-dto-mismatch
                missing-res $ calcit.js/js-await $ fetch-http (str base-url |/api/me) |GET (js-object) None
                missing-reply $ match missing-res
                  (:ok r) r
                  (:err e) (raise e)
                _ $ assert-true!
                  and
                    = (:status missing-reply) 401
                    .some? $ :www-authenticate missing-reply
                  , |missing-auth-expected-401
                wh-payload "|{\"event\":\"invoice.paid\",\"id\":\"inv_99\"}"
                wh-sig $ contract/hmac-sha256-hex |calcit-webhook-secret-2026 wh-payload
                wh-ok-res $ calcit.js/js-await $ fetch-http (str base-url |/api/webhook/verify?src=js) |POST
                  js-object $ :Content-Type |application/json
                  Some $ encode-webhook-req $ contract/WebhookVerifyReq :payload wh-payload :signature (str |sha256= wh-sig)
                wh-ok-reply $ match wh-ok-res
                  (:ok r) r
                  (:err e) (raise e)
                _ $ assert-true!
                  = (:status wh-ok-reply) 200
                  , |webhook-ok-expected-200
                wh-ok-dto $ match
                  decode-webhook-resp $ :body wh-ok-reply
                  (:ok w) w
                  (:err e) (raise e)
                _ $ assert-true!
                  and (:verified wh-ok-dto)
                    = (:digest wh-ok-dto) wh-sig
                  , |webhook-ok-dto-mismatch
                wh-bad-res $ calcit.js/js-await $ fetch-http (str base-url |/api/webhook/verify) |POST
                  js-object $ :Content-Type |application/json
                  Some $ encode-webhook-req $ contract/WebhookVerifyReq :payload wh-payload :signature |sha256=0000000000000000000000000000000000000000000000000000000000000000
                wh-bad-reply $ match wh-bad-res
                  (:ok r) r
                  (:err e) (raise e)
                _ $ assert-true!
                  = (:status wh-bad-reply) 200
                  , |webhook-bad-expected-200
                wh-bad-dto $ match
                  decode-webhook-resp $ :body wh-bad-reply
                  (:ok w) w
                  (:err e) (raise e)
                _ $ assert-true!
                  not $ :verified wh-bad-dto
                  , |webhook-bad-expected-verified-false
                wh-400-res $ calcit.js/js-await $ fetch-http (str base-url |/api/webhook/verify) |POST
                  js-object $ :Content-Type |application/json
                  Some |{malformed
                wh-400-reply $ match wh-400-res
                  (:ok r) r
                  (:err e) (raise e)
                _ $ assert-true!
                  = (:status wh-400-reply) 400
                  , |webhook-malformed-expected-400
                m405-res $ calcit.js/js-await $ fetch-http (str base-url |/api/login) |GET (js-object) None
                m405-reply $ match m405-res
                  (:ok r) r
                  (:err e) (raise e)
                _ $ assert-true!
                  and
                    = (:status m405-reply) 405
                    = (:allow m405-reply) (Some "|POST, OPTIONS")
                  , |expected-405-with-allow
                m404-res $ calcit.js/js-await $ fetch-http (str base-url |/not-found) |GET (js-object) None
                m404-reply $ match m404-res
                  (:ok r) r
                  (:err e) (raise e)
                _ $ assert-true!
                  = (:status m404-reply) 404
                  , |expected-404
                _ $ calcit.js/js-await $ run-repeated-turns base-url token 12
              , |fullstack-smoke-ok:turns=12
          :examples $ []
          :schema $ quote $ Fn String (-> String) (:features :js-ffi) (:async) (:open :decode)
      :ns $ %{} 'NsEntry
        :doc "|Browser/Node ES module client sharing app.contract with WASI HTTP server via typed Fetch FFI."
        :code $ quote $ ns app.client
          :require $ app.contract :as contract
    'app.contract $ %{} 'FileEntry
      :defs $ {}
        'ApiErrorResp $ %{} 'CodeEntry
          :doc "|Structured HTTP JSON error envelope shared between WASI server and JS client."
          :code $ quote $ defstruct ApiErrorResp (:ok? Bool) (:status UInt16) (:code String) (:message String)
            :detail $ Option String
          :examples $ []
          :schema $ quote StructDef
        'AuthScheme $ %{} 'CodeEntry
          :doc "|Authentication transport scheme accepted by GET /api/me."
          :code $ quote $ defenum AuthScheme (:bearer) (:cookie)
          :examples $ []
          :schema $ quote EnumDef
        'ContractError $ %{} 'CodeEntry
          :doc "|Closed domain error enum for Base64, UTF-8, HMAC signature, and JWT validation."
          :code $ quote $ defenum ContractError (:invalid-base64 String) (:invalid-utf8 String) (:invalid-token String) (:invalid-signature) (:expired-token) (:invalid-claims String)
          :examples $ []
          :schema $ quote EnumDef
        'HealthResp $ %{} 'CodeEntry (:doc "|Shared health check JSON response contract.")
          :code $ quote $ defstruct HealthResp (:ok? Bool) (:service String) (:version String)
          :examples $ []
          :schema $ quote StructDef
        'LoginReq $ %{} 'CodeEntry
          :doc "|Shared POST /api/login request payload contract."
          :code $ quote $ defstruct LoginReq (:username String) (:password String)
            :role $ Option String
          :examples $ []
          :schema $ quote StructDef
        'LoginResp $ %{} 'CodeEntry
          :doc "|Shared POST /api/login response payload carrying signed JWT."
          :code $ quote $ defstruct LoginResp (:ok? Bool) (:token String) (:username String) (:role String) (:expires-at UInt32)
          :examples $ []
          :schema $ quote StructDef
        'MeResp $ %{} 'CodeEntry
          :doc "|Shared GET /api/me authenticated caller summary."
          :code $ quote $ defstruct MeResp (:ok? Bool) (:username String) (:role String) (:scheme String) (:exp UInt32)
          :examples $ []
          :schema $ quote StructDef
        'SessionClaims $ %{} 'CodeEntry (:doc "|Signed JWT / session cookie claims payload.")
          :code $ quote $ defstruct SessionClaims (:sub String) (:role String) (:iat UInt32) (:exp UInt32)
          :examples $ []
          :schema $ quote StructDef
        'WebhookVerifyReq $ %{} 'CodeEntry
          :doc "|Shared POST /api/webhook/verify request payload."
          :code $ quote $ defstruct WebhookVerifyReq (:payload String) (:signature String)
          :examples $ []
          :schema $ quote StructDef
        'WebhookVerifyResp $ %{} 'CodeEntry
          :doc "|Shared POST /api/webhook/verify response payload."
          :code $ quote $ defstruct WebhookVerifyResp (:verified Bool) (:digest String)
          :examples $ []
          :schema $ quote StructDef
        'add32 $ %{} 'CodeEntry
          :doc "|32-bit modular addition keeping the result in signed i32 range [-2^31, 2^31 - 1]."
          :code $ quote $ defn add32 (a b)
            let
                s $ &+ a b
              if (>= s 2147483648) (&- s 4294967296)
                if (< s -2147483648) (&+ s 4294967296) s
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'ascii-to-lower $ %{} 'CodeEntry
          :doc "|Convert ASCII uppercase letters to lowercase while preserving all other Unicode scalars."
          :code $ quote $ defn ascii-to-lower (s)
            let
                empty-acc $ []
              ascii-to-lower-loop s 0 (&str:count s) empty-acc
          :examples $ []
          :schema $ quote $ Fn String (-> String)
        'ascii-to-lower-loop $ %{} 'CodeEntry
          :doc "|Recursive helper converting ASCII A-Z characters to lowercase."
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
        'b64-char-at $ %{} 'CodeEntry
          :doc "|Return the single Base64 alphabet character at 0..63."
          :code $ quote $ defn b64-char-at (alphabet idx)
            match (&str:nth alphabet idx)
              (:some ch) ch
              (:none) |A
          :examples $ []
          :schema $ quote $ Fn String Number (-> String)
        'base64-alphabet $ %{} 'CodeEntry (:doc "|Standard RFC 4648 Base64 alphabet.")
          :code $ quote $ defn base64-alphabet () |ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/
          :examples $ []
          :schema $ quote $ Fn (-> String)
        'base64-decode-bytes $ %{} 'CodeEntry
          :doc "|Decode standard padded Base64 string into raw bytes, rejecting invalid length, characters, padding, or non-zero trailing bits."
          :code $ quote $ defn base64-decode-bytes (encoded)
            let
                n $ &str:count encoded
                empty-bytes $ []
              if (= n 0) (Result :ok empty-bytes)
                if
                  not=
                    &*
                      floor $ / n 4
                      , 4
                    , n
                  Result :err |invalid-base64-length
                  base64-decode-loop encoded 0 n empty-bytes
          :examples $ []
          :schema $ quote $ Fn String
            -> $ Result (List Number) String
        'base64-decode-loop $ %{} 'CodeEntry
          :doc "|Decode 4-character standard Base64 quanta into bytes with strict padding and unused-bit checks."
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
                                              and is-last (= ch3 |=)
                                                = (bit-and v1 15) 0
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
                                                    if
                                                      and is-last $ = (bit-and v2 3) 0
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
        'base64-decode-utf8 $ %{} 'CodeEntry
          :doc "|Decode standard padded Base64 text into a strict UTF-8 String."
          :code $ quote $ defn base64-decode-utf8 (encoded)
            let?
                bytes $ base64-decode-bytes encoded
              utf8-bytes->string bytes
          :examples $ []
          :schema $ quote $ Fn String
            -> $ Result String String
          :tests $ [] $ %{} 'TestEntry
            :name |base64-roundtrips-rfc4648-and-rejects-invalid-inputs
            :code $ quote $ do
              assert= | $ base64-encode-utf8 |
              assert= |Zg== $ base64-encode-utf8 |f
              assert= |Zm8= $ base64-encode-utf8 |fo
              assert= |Zm9v $ base64-encode-utf8 |foo
              assert= |Zm9vYg== $ base64-encode-utf8 |foob
              assert= |Zm9vYmE= $ base64-encode-utf8 |fooba
              assert= |Zm9vYmFy $ base64-encode-utf8 |foobar
              assert= |YWxpY2U6Y2FsY2l0LXNlY3JldA== $ base64-encode-utf8 |alice:calcit-secret
              assert= (Result :ok |) (base64-decode-utf8 |)
              assert= (Result :ok |foobar) (base64-decode-utf8 |Zm9vYmFy)
              assert= (Result :ok "|中文🚀")
                base64-decode-utf8 $ base64-encode-utf8 "|中文🚀"
              assert= true $ result:err? $ base64-decode-utf8 |YWx
              assert= true $ result:err? $ base64-decode-utf8 |YW==YW==
              assert= true $ result:err? $ base64-decode-utf8 |YR==
              assert= true $ result:err? $ base64-decode-utf8 |-_==
              assert= true $ result:err? $ base64-decode-utf8 "|Zm9v\n"
            :tags $ #{} :static-core :unit
        'base64-encode-bytes $ %{} 'CodeEntry
          :doc "|Encode a byte list (0..255) into standard padded Base64."
          :code $ quote $ defn base64-encode-bytes (bytes)
            base64-encode-bytes-with bytes (base64-alphabet) true
          :examples $ []
          :schema $ quote $ Fn (List Number) (-> String)
        'base64-encode-bytes-with $ %{} 'CodeEntry
          :doc "|Encode a byte list using the selected Base64 alphabet and optional '=' padding."
          :code $ quote $ defn base64-encode-bytes-with (bytes alphabet pad?)
            let
                empty-acc $ []
              base64-encode-loop bytes 0 (count bytes) alphabet pad? empty-acc
          :examples $ []
          :schema $ quote $ Fn (List Number) String Bool (-> String)
        'base64-encode-loop $ %{} 'CodeEntry
          :doc "|Encode 3-byte chunks into 4-character Base64/Base64URL output."
          :code $ quote $ defn base64-encode-loop (bytes idx total alphabet pad? acc)
            if (>= idx total) (join-string acc |)
              let
                  rem $ &- total idx
                  b0 $ bit-and (&list:nth bytes idx) 255
                  i0 $ bit-shr b0 2
                  c0 $ b64-char-at alphabet i0
                if (= rem 1)
                  let
                      i1 $ bit-shl (bit-and b0 3) 4
                      c1 $ b64-char-at alphabet i1
                      next-acc $ append (append acc c0) c1
                    if pad?
                      join-string
                        append (append next-acc |=) |=
                        , |
                      join-string next-acc |
                  let
                      b1 $ bit-and
                        &list:nth bytes $ &+ idx 1
                        , 255
                      i1 $ bit-or
                        bit-shl (bit-and b0 3) 4
                        bit-shr b1 4
                      c1 $ b64-char-at alphabet i1
                    if (= rem 2)
                      let
                          i2 $ bit-shl (bit-and b1 15) 2
                          c2 $ b64-char-at alphabet i2
                          next-acc $ append
                            append (append acc c0) c1
                            , c2
                        if pad?
                          join-string (append next-acc |=) |
                          join-string next-acc |
                      let
                          b2 $ bit-and
                            &list:nth bytes $ &+ idx 2
                            , 255
                          i2 $ bit-or
                            bit-shl (bit-and b1 15) 2
                            bit-shr b2 6
                          i3 $ bit-and b2 63
                          c2 $ b64-char-at alphabet i2
                          c3 $ b64-char-at alphabet i3
                          next-acc $ append
                            append
                              append (append acc c0) c1
                              , c2
                            , c3
                        recur bytes (&+ idx 3) total alphabet pad? next-acc
          :examples $ []
          :schema $ quote $ Fn (List Number) Number Number String Bool (List String) (-> String)
        'base64-encode-utf8 $ %{} 'CodeEntry
          :doc "|UTF-8 encode a String and format as standard padded Base64."
          :code $ quote $ defn base64-encode-utf8 (s)
            base64-encode-bytes $ string->utf8-bytes s
          :examples $ []
          :schema $ quote $ Fn String (-> String)
        'base64-sextet $ %{} 'CodeEntry
          :doc "|Decode a single standard Base64 alphabet character into 0..63."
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
        'base64url-alphabet $ %{} 'CodeEntry (:doc "|URL-safe RFC 4648 Section 5 Base64URL alphabet.")
          :code $ quote $ defn base64url-alphabet () |ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_
          :examples $ []
          :schema $ quote $ Fn (-> String)
        'base64url-decode-bytes $ %{} 'CodeEntry
          :doc "|Decode unpadded Base64URL string into raw bytes, rejecting '+', '/', '=', invalid length, and non-zero trailing bits."
          :code $ quote $ defn base64url-decode-bytes (encoded)
            let
                n $ &str:count encoded
                rem4 $ &- n $ &*
                  floor $ / n 4
                  , 4
                empty-bytes $ []
              if (= n 0) (Result :ok empty-bytes)
                if (= rem4 1) (Result :err |invalid-base64url-length) (base64url-decode-loop encoded 0 n empty-bytes)
          :examples $ []
          :schema $ quote $ Fn String
            -> $ Result (List Number) String
        'base64url-decode-loop $ %{} 'CodeEntry
          :doc "|Decode 2-, 3-, or 4-character unpadded Base64URL quanta into raw bytes."
          :code $ quote $ defn base64url-decode-loop (s idx total acc)
            if (>= idx total) (Result :ok acc)
              let
                  rem $ &- total idx
                match (&str:nth s idx)
                  (:none) (Result :err |invalid-base64url-length)
                  (:some ch0)
                    match
                      &str:nth s $ &+ idx 1
                      (:none) (Result :err |invalid-base64url-length)
                      (:some ch1)
                        match (base64url-sextet ch0)
                          (:none) (Result :err |invalid-base64url-character)
                          (:some v0)
                            match (base64url-sextet ch1)
                              (:none) (Result :err |invalid-base64url-character)
                              (:some v1)
                                let
                                    b0 $ bit-or (bit-shl v0 2) (bit-shr v1 4)
                                  if (= rem 2)
                                    if
                                      = (bit-and v1 15) 0
                                      Result :ok $ append acc b0
                                      Result :err |invalid-base64url-padding-bits
                                    match
                                      &str:nth s $ &+ idx 2
                                      (:none) (Result :err |invalid-base64url-length)
                                      (:some ch2)
                                        match (base64url-sextet ch2)
                                          (:none) (Result :err |invalid-base64url-character)
                                          (:some v2)
                                            let
                                                b1 $ bit-or
                                                  bit-shl (bit-and v1 15) 4
                                                  bit-shr v2 2
                                              if (= rem 3)
                                                if
                                                  = (bit-and v2 3) 0
                                                  Result :ok $ append (append acc b0) b1
                                                  Result :err |invalid-base64url-padding-bits
                                                match
                                                  &str:nth s $ &+ idx 3
                                                  (:none) (Result :err |invalid-base64url-length)
                                                  (:some ch3)
                                                    match (base64url-sextet ch3)
                                                      (:none) (Result :err |invalid-base64url-character)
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
        'base64url-decode-utf8 $ %{} 'CodeEntry
          :doc "|Decode unpadded Base64URL text into a strict UTF-8 String."
          :code $ quote $ defn base64url-decode-utf8 (encoded)
            let?
                bytes $ base64url-decode-bytes encoded
              utf8-bytes->string bytes
          :examples $ []
          :schema $ quote $ Fn String
            -> $ Result String String
          :tests $ [] $ %{} 'TestEntry
            :name |base64url-handles-urlsafe-alphabet-and-rejects-padding-or-std
            :code $ quote $ do
              let
                  raw-bytes $ [] 251 239 190 255
                  encoded $ base64url-encode-bytes raw-bytes
                assert= |----_w encoded
                assert= (Result :ok raw-bytes) (base64url-decode-bytes encoded)
              assert= |eyJhbGciOiJIUzI1NiJ9 $ base64url-encode-utf8 "|{\"alg\":\"HS256\"}"
              assert= (Result :ok "|{\"alg\":\"HS256\"}") (base64url-decode-utf8 |eyJhbGciOiJIUzI1NiJ9)
              assert= (Result :ok "|中文🚀")
                base64url-decode-utf8 $ base64url-encode-utf8 "|中文🚀"
              assert= true $ result:err? $ base64url-decode-bytes |a
              assert= true $ result:err? $ base64url-decode-bytes |Zg==
              assert= true $ result:err? $ base64url-decode-bytes |++--
              assert= true $ result:err? $ base64url-decode-bytes |//__
              assert= true $ result:err? $ base64url-decode-bytes |YR
            :tags $ #{} :static-core :unit
        'base64url-encode-bytes $ %{} 'CodeEntry
          :doc "|Encode a byte list (0..255) into unpadded URL-safe Base64URL."
          :code $ quote $ defn base64url-encode-bytes (bytes)
            base64-encode-bytes-with bytes (base64url-alphabet) false
          :examples $ []
          :schema $ quote $ Fn (List Number) (-> String)
        'base64url-encode-utf8 $ %{} 'CodeEntry
          :doc "|UTF-8 encode a String and format as unpadded URL-safe Base64URL."
          :code $ quote $ defn base64url-encode-utf8 (s)
            base64url-encode-bytes $ string->utf8-bytes s
          :examples $ []
          :schema $ quote $ Fn String (-> String)
        'base64url-sextet $ %{} 'CodeEntry
          :doc "|Decode a single Base64URL alphabet character into 0..63."
          :code $ quote $ defn base64url-sextet (ch)
            let
                code $ get-char-code ch
              cond
                  and (>= code 65) (<= code 90)
                  Some $ &- code 65
                (and (>= code 97) (<= code 122))
                  Some $ &- code 71
                (and (>= code 48) (<= code 57))
                  Some $ &+ code 4
                (= code 45) (Some 62)
                (= code 95) (Some 63)
                true None
          :examples $ []
          :schema $ quote $ Fn String
            -> $ Option Number
        'bytes->hex $ %{} 'CodeEntry
          :doc "|Format a byte list (0..255) as lowercase hexadecimal."
          :code $ quote $ defn bytes->hex (bytes)
            let
                empty-acc $ []
              bytes->hex-loop bytes 0 (count bytes) empty-acc
          :examples $ []
          :schema $ quote $ Fn (List Number) (-> String)
        'bytes->hex-loop $ %{} 'CodeEntry
          :doc "|Recursive helper formatting bytes as two-digit lowercase hex."
          :code $ quote $ defn bytes->hex-loop (bytes idx total acc)
            if (>= idx total) (join-string acc |)
              let
                  b $ bit-and (&list:nth bytes idx) 255
                  hi $ bit-shr b 4
                  lo $ bit-and b 15
                  next-acc $ append
                    append acc $ hex-nibble hi
                    hex-nibble lo
                recur bytes (&+ idx 1) total next-acc
          :examples $ []
          :schema $ quote $ Fn (List Number) Number Number (List String) (-> String)
        'claims->json-string $ %{} 'CodeEntry
          :doc "|Serialize SessionClaims to compact JSON using closed JsonValue."
          :code $ quote $ defn claims->json-string (claims)
            .to-json $ JsonValue :object $ {}
              |sub $ JsonValue :string $ :sub claims
              |role $ JsonValue :string $ :role claims
              |iat $ JsonValue :number $ :iat claims
              |exp $ JsonValue :number $ :exp claims
          :examples $ []
          :schema $ quote $ Fn SessionClaims (-> String)
        'constant-time-bytes-eq? $ %{} 'CodeEntry
          :doc "|Constant-time comparison over equal-length byte lists without early exit."
          :code $ quote $ defn constant-time-bytes-eq? (a b)
            let
                na $ count a
                nb $ count b
              if (not= na nb) false $ constant-time-bytes-loop a b 0 na 0
          :examples $ []
          :schema $ quote $ Fn (List Number) (List Number) (-> Bool)
        'constant-time-bytes-loop $ %{} 'CodeEntry
          :doc "|Accumulate XOR differences across all byte positions."
          :code $ quote $ defn constant-time-bytes-loop (a b idx total diff)
            if (>= idx total) (= diff 0)
              let
                  ba $ bit-and (&list:nth a idx) 255
                  bb $ bit-and (&list:nth b idx) 255
                  next-diff $ bit-or diff $ bit-xor ba bb
                recur a b (&+ idx 1) total next-diff
          :examples $ []
          :schema $ quote $ Fn (List Number) (List Number) Number Number Number (-> Bool)
        'constant-time-str-eq? $ %{} 'CodeEntry
          :doc "|Constant-time equality check over UTF-8 byte representations of two strings."
          :code $ quote $ defn constant-time-str-eq? (a b)
            constant-time-bytes-eq? (string->utf8-bytes a) (string->utf8-bytes b)
          :examples $ []
          :schema $ quote $ Fn String String (-> Bool)
          :tests $ [] $ %{} 'TestEntry
            :name |constant-time-compare-handles-equal-diff-and-length-mismatch
            :code $ quote $ do
              assert= true $ constant-time-str-eq? |abc123 |abc123
              assert= false $ constant-time-str-eq? |abc123 |abc124
              assert= false $ constant-time-str-eq? |abc123 |abc12
              assert= true $ constant-time-bytes-eq? ([] 1 2 3) ([] 1 2 3)
              assert= false $ constant-time-bytes-eq? ([] 1 2 3) ([] 1 2 4)
              assert= false $ constant-time-bytes-eq? ([] 1 2 3) ([] 1 2)
            :tags $ #{} :static-core :unit
        'format-signed-cookie $ %{} 'CodeEntry
          :doc "|Format an HttpOnly SameSite=Lax Set-Cookie header value carrying a signed token."
          :code $ quote $ defn format-signed-cookie (name token) (str name |= token "|; Path=/; HttpOnly; SameSite=Lax")
          :examples $ []
          :schema $ quote $ Fn String String (-> String)
        'hex-nibble $ %{} 'CodeEntry
          :doc "|Return lowercase hex character for nibble 0..15."
          :code $ quote $ defn hex-nibble (n)
            let
                digits |0123456789abcdef
              match
                &str:nth digits $ bit-and n 15
                (:some ch) ch
                (:none) |0
          :examples $ []
          :schema $ quote $ Fn Number (-> String)
        'hmac-pad-key $ %{} 'CodeEntry
          :doc "|Normalize HMAC key to 64-byte block (hash if >64 bytes, zero-pad otherwise)."
          :code $ quote $ defn hmac-pad-key (key)
            let
                n $ count key
                k0 $ if (> n 64) (sha256-bytes key) key
                k0-len $ count k0
              hmac-pad-zeros-loop k0 $ &- 64 k0-len
          :examples $ []
          :schema $ quote $ Fn (List Number)
            -> $ List Number
        'hmac-pad-zeros-loop $ %{} 'CodeEntry
          :doc "|Append zero bytes to reach 64-byte HMAC block size."
          :code $ quote $ defn hmac-pad-zeros-loop (acc rem)
            if (<= rem 0) acc $ recur (append acc 0) (&- rem 1)
          :examples $ []
          :schema $ quote $ Fn (List Number) Number
            -> $ List Number
        'hmac-sha256-bytes $ %{} 'CodeEntry
          :doc "|Compute RFC 2104 HMAC-SHA256 digest bytes for key and message byte lists."
          :code $ quote $ defn hmac-sha256-bytes (key msg)
            let
                k64 $ hmac-pad-key key
                ipad $ hmac-xor-bytes k64 54
                opad $ hmac-xor-bytes k64 92
                inner $ sha256-bytes $ &list:concat ipad msg
              sha256-bytes $ &list:concat opad inner
          :examples $ []
          :schema $ quote $ Fn (List Number) (List Number)
            -> $ List Number
        'hmac-sha256-hex $ %{} 'CodeEntry
          :doc "|Compute lowercase hex HMAC-SHA256 for UTF-8 secret and message strings."
          :code $ quote $ defn hmac-sha256-hex (secret msg)
            bytes->hex $ hmac-sha256-bytes (string->utf8-bytes secret) (string->utf8-bytes msg)
          :examples $ []
          :schema $ quote $ Fn String String (-> String)
          :tests $ [] $ %{} 'TestEntry (:name |matches-rfc4231-hmac-sha256-test-vectors)
            :code $ quote $ do
              let
                  k1 $ [] 11 11 11 11 11 11 11 11 11 11 11 11 11 11 11 11 11 11 11 11
                  d1 $ string->utf8-bytes "|Hi There"
                  k3 $ [] 170 170 170 170 170 170 170 170 170 170 170 170 170 170 170 170 170 170 170 170
                  d3 $ hmac-xor-bytes
                    hmac-pad-zeros-loop ([]) 50
                    , 221
                  k6 $ hmac-xor-bytes
                    hmac-pad-zeros-loop ([]) 131
                    , 170
                  d6 $ string->utf8-bytes "|Test Using Larger Than Block-Size Key - Hash Key First"
                assert= |b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7 $ bytes->hex $ hmac-sha256-bytes k1 d1
                assert= |5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843 $ hmac-sha256-hex |Jefe "|what do ya want for nothing?"
                assert= |773ea91e36800e46854db8ebd09181a72959098b3ef8c122d9635514ced565fe $ bytes->hex $ hmac-sha256-bytes k3 d3
                assert= |60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54 $ bytes->hex $ hmac-sha256-bytes k6 d6
            :tags $ #{} :static-core :unit
        'hmac-xor-bytes $ %{} 'CodeEntry
          :doc "|XOR each byte in a list with a constant byte mask."
          :code $ quote $ defn hmac-xor-bytes (bytes pad-byte)
            map bytes $ fn (b)
              bit-xor (bit-and b 255) pad-byte
          :examples $ []
          :schema $ quote $ Fn (List Number) Number
            -> $ List Number
        'json-field-string $ %{} 'CodeEntry
          :doc "|Extract a required string field from a JsonValue object map."
          :code $ quote $ defn json-field-string (m key)
            match (.get m key)
              (:none)
                Result :err $ str |missing-field: key
              (:some jv)
                match jv
                  (:string s) (Result :ok s)
                  _ $ Result :err $ str |expected-string-field: key
          :examples $ []
          :schema $ quote $ Fn (Map String JsonValue) String
            -> $ Result String String
        'json-field-uint32 $ %{} 'CodeEntry
          :doc "|Extract a required UInt32 number field from a JsonValue object map."
          :code $ quote $ defn json-field-uint32 (m key)
            match (.get m key)
              (:none)
                Result :err $ str |missing-field: key
              (:some jv)
                match jv
                  (:number n) (number->uint32 n)
                  _ $ Result :err $ str |expected-number-field: key
          :examples $ []
          :schema $ quote $ Fn (Map String JsonValue) String
            -> $ Result UInt32 String
        'jwt-header-b64 $ %{} 'CodeEntry
          :doc "|Pre-encoded Base64URL header for HS256 JWT: {\"alg\":\"HS256\",\"typ\":\"JWT\"}."
          :code $ quote $ defn jwt-header-b64 () (base64url-encode-utf8 "|{\"alg\":\"HS256\",\"typ\":\"JWT\"}")
          :examples $ []
          :schema $ quote $ Fn (-> String)
        'jwt-sign $ %{} 'CodeEntry
          :doc "|Sign SessionClaims into a compact HS256 JWT (header.payload.sig) using Base64URL and HMAC-SHA256."
          :code $ quote $ defn jwt-sign (claims secret)
            let
                h-b64 $ jwt-header-b64
                p-b64 $ base64url-encode-utf8 $ claims->json-string claims
                signing-input $ str h-b64 |. p-b64
                sig-bytes $ hmac-sha256-bytes (string->utf8-bytes secret) (string->utf8-bytes signing-input)
                s-b64 $ base64url-encode-bytes sig-bytes
              str signing-input |. s-b64
          :examples $ []
          :schema $ quote $ Fn SessionClaims String (-> String)
        'jwt-verify $ %{} 'CodeEntry
          :doc "|Verify compact HS256 JWT signature (constant-time), header, claims, and expiration against now-sec."
          :code $ quote $ defn jwt-verify (token secret now-sec)
            let
                parts $ split token |.
              if
                not= (count parts) 3
                Result :err $ ContractError :invalid-token |expected-three-jwt-segments
                let
                    h-b64 $ &list:nth parts 0
                    p-b64 $ &list:nth parts 1
                    s-b64 $ &list:nth parts 2
                  if
                    or (.blank? h-b64) (.blank? p-b64) (.blank? s-b64)
                    Result :err $ ContractError :invalid-token |empty-jwt-segment
                    let
                        signing-input $ str h-b64 |. p-b64
                        expected-sig-bytes $ hmac-sha256-bytes (string->utf8-bytes secret) (string->utf8-bytes signing-input)
                        expected-s-b64 $ base64url-encode-bytes expected-sig-bytes
                      match (base64url-decode-bytes s-b64)
                        (:err _msg)
                          Result :err $ ContractError :invalid-signature
                        (:ok _sig-bytes)
                          if
                            not $ constant-time-str-eq? s-b64 expected-s-b64
                            Result :err $ ContractError :invalid-signature
                            match (base64url-decode-utf8 h-b64)
                              (:err msg)
                                Result :err $ ContractError :invalid-base64 msg
                              (:ok h-json)
                                match (json:parse h-json)
                                  (:err msg)
                                    Result :err $ ContractError :invalid-token msg
                                  (:ok h-jv)
                                    match h-jv
                                      (:object h-map)
                                        match
                                          let?
                                              alg $ json-field-string h-map |alg
                                              typ $ json-field-string h-map |typ
                                            if
                                              and (= alg |HS256) (= typ |JWT)
                                              Result :ok true
                                              Result :err |unsupported-jwt-header
                                          (:err msg)
                                            Result :err $ ContractError :invalid-token msg
                                          (:ok _ok)
                                            match (base64url-decode-utf8 p-b64)
                                              (:err msg)
                                                Result :err $ ContractError :invalid-base64 msg
                                              (:ok p-json)
                                                match (json:parse p-json)
                                                  (:err msg)
                                                    Result :err $ ContractError :invalid-claims msg
                                                  (:ok p-jv)
                                                    match p-jv
                                                      (:object p-map)
                                                        match
                                                          let?
                                                              sub $ json-field-string p-map |sub
                                                              role $ json-field-string p-map |role
                                                              iat $ json-field-uint32 p-map |iat
                                                              exp $ json-field-uint32 p-map |exp
                                                            Result :ok $ SessionClaims :sub sub :role role :iat iat :exp exp
                                                          (:err msg)
                                                            Result :err $ ContractError :invalid-claims msg
                                                          (:ok claims)
                                                            if
                                                              < now-sec $ :exp claims
                                                              Result :ok claims
                                                              Result :err $ ContractError :expired-token
                                                      _ $ Result :err $ ContractError :invalid-claims |expected-json-object
                                      _ $ Result :err $ ContractError :invalid-token |expected-header-object
          :examples $ []
          :schema $ quote $ Fn String String UInt32
            -> $ Result SessionClaims ContractError
          :tests $ [] $ %{} 'TestEntry
            :name |signs-verifies-and-rejects-tampered-or-expired-jwt
            :code $ quote $ let
                iat $ match (number->uint32 1700000000)
                  (:ok n) n
                  (:err m) (raise m)
                exp $ match (number->uint32 1700003600)
                  (:ok n) n
                  (:err m) (raise m)
                now-ok $ match (number->uint32 1700001000)
                  (:ok n) n
                  (:err m) (raise m)
                now-exp $ match (number->uint32 1700003600)
                  (:ok n) n
                  (:err m) (raise m)
                claims $ SessionClaims :sub |alice :role |admin :iat iat :exp exp
                secret |super-secret-signing-key
                token $ jwt-sign claims secret
                parts $ split token |.
                tampered-sig $ str (&list:nth parts 0) |. (&list:nth parts 1) |. |AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA
                tampered-payload $ str (&list:nth parts 0) |.
                  base64url-encode-utf8 "|{\"sub\":\"mallory\",\"role\":\"admin\",\"iat\":1700000000,\"exp\":1700003600}"
                  , |. $ &list:nth parts 2
              assert= (Result :ok claims) (jwt-verify token secret now-ok)
              assert=
                Result :err $ ContractError :invalid-signature
                jwt-verify token |wrong-secret now-ok
              assert=
                Result :err $ ContractError :invalid-signature
                jwt-verify tampered-sig secret now-ok
              assert=
                Result :err $ ContractError :invalid-signature
                jwt-verify tampered-payload secret now-ok
              assert=
                Result :err $ ContractError :expired-token
                jwt-verify token secret now-exp
              assert= true $ .err? $ jwt-verify |only.two secret now-ok
            :tags $ #{} :static-core :unit
        'parse-cookie-loop $ %{} 'CodeEntry
          :doc "|Scan semicolon-separated Cookie pairs for the target cookie name."
          :code $ quote $ defn parse-cookie-loop (parts idx total target-name)
            if (>= idx total) None $ let
                seg $ trim $ &list:nth parts idx
                eq-idx $ &str:find-index seg |=
              if (<= eq-idx 0)
                recur parts (&+ idx 1) total target-name
                let
                    k $ trim $ &str:slice seg 0 eq-idx
                    v $ trim $ &str:slice seg (&+ eq-idx 1)
                  if (= k target-name)
                    if (.blank? v) None $ Some v
                    recur parts (&+ idx 1) total target-name
          :examples $ []
          :schema $ quote $ Fn (List String) Number Number String
            -> $ Option String
        'parse-cookie-value $ %{} 'CodeEntry
          :doc "|Extract a named cookie value from an HTTP Cookie header."
          :code $ quote $ defn parse-cookie-value (cookie-header name)
            if (.blank? cookie-header) None $ let
                parts $ split cookie-header |;
              parse-cookie-loop parts 0 (count parts) name
          :examples $ []
          :schema $ quote $ Fn String String
            -> $ Option String
          :tests $ [] $ %{} 'TestEntry (:name |formats-and-parses-signed-session-cookie)
            :code $ quote $ let
                cookie-hdr $ format-signed-cookie |sid |hdr.pay.sig
              assert= (Some |hdr.pay.sig) (parse-cookie-value cookie-hdr |sid)
              assert= (Some |hdr.pay.sig) (parse-cookie-value "|theme=dark; sid=hdr.pay.sig; foo=1" |sid)
              assert= None $ parse-cookie-value |theme=dark |sid
              assert= None $ parse-cookie-value | |sid
            :tags $ #{} :static-core :unit
        'rotr32 $ %{} 'CodeEntry
          :doc "|32-bit unsigned right rotation on signed i32 representation (1 <= n <= 31)."
          :code $ quote $ defn rotr32 (x n)
            bit-or (ushr32 x n)
              bit-shl x $ &- 32 n
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'sha256-append-u64-be $ %{} 'CodeEntry
          :doc "|Append 64-bit big-endian bit-length footer to padded SHA-256 buffer."
          :code $ quote $ defn sha256-append-u64-be (acc bit-len)
            let
                hi $ floor $ / bit-len 4294967296
                lo $ &- bit-len $ &* hi 4294967296
                b7 $ &- lo $ &*
                  floor $ / lo 256
                  , 256
                q1 $ floor $ / lo 256
                b6 $ &- q1 $ &*
                  floor $ / q1 256
                  , 256
                q2 $ floor $ / q1 256
                b5 $ &- q2 $ &*
                  floor $ / q2 256
                  , 256
                b4 $ floor $ / q2 256
                b3 $ &- hi $ &*
                  floor $ / hi 256
                  , 256
                hq1 $ floor $ / hi 256
                b2 $ &- hq1 $ &*
                  floor $ / hq1 256
                  , 256
                hq2 $ floor $ / hq1 256
                b1 $ &- hq2 $ &*
                  floor $ / hq2 256
                  , 256
                b0 $ floor $ / hq2 256
              append
                append
                  append
                    append
                      append
                        append
                          append (append acc b0) b1
                          , b2
                        , b3
                      , b4
                    , b5
                  , b6
                , b7
          :examples $ []
          :schema $ quote $ Fn (List Number) Number
            -> $ List Number
        'sha256-build-schedule $ %{} 'CodeEntry
          :doc "|Build 64-word SHA-256 message schedule W[0..63] from block at offset."
          :code $ quote $ defn sha256-build-schedule (padded offset)
            let
                empty-w $ []
                w16 $ sha256-schedule-init-loop padded offset 0 empty-w
              sha256-schedule-extend-loop w16 16
          :examples $ []
          :schema $ quote $ Fn (List Number) Number
            -> $ List Number
        'sha256-bytes $ %{} 'CodeEntry
          :doc "|Compute FIPS 180-4 SHA-256 digest (32 bytes) for a byte list."
          :code $ quote $ defn sha256-bytes (bytes)
            let
                padded $ sha256-pad-bytes bytes
                total $ count padded
                init-state $ [] 1779033703 -1150833019 1013904242 -1521486534 1359893119 -1694144372 528734635 1541459225
                k-list $ sha256-k-list
                final-words $ sha256-process-blocks padded 0 total init-state k-list
              sha256-words->bytes final-words
          :examples $ []
          :schema $ quote $ Fn (List Number)
            -> $ List Number
        'sha256-compress-rounds $ %{} 'CodeEntry
          :doc "|Execute 64 SHA-256 compression rounds returning [a b c d e f g h] deltas."
          :code $ quote $ defn sha256-compress-rounds
            i a b c d e f g h w k-list
            if (>= i 64)
              [] a b c d e f g h
              let
                  s1 $ bit-xor (rotr32 e 6)
                    bit-xor (rotr32 e 11) (rotr32 e 25)
                  ch $ bit-xor (bit-and e f)
                    bit-and (bit-not e) g
                  t1 $ add32
                    add32 (add32 h s1)
                      add32 ch $ &list:nth k-list i
                    &list:nth w i
                  s0 $ bit-xor (rotr32 a 2)
                    bit-xor (rotr32 a 13) (rotr32 a 22)
                  maj $ bit-xor (bit-and a b)
                    bit-xor (bit-and a c) (bit-and b c)
                  t2 $ add32 s0 maj
                  next-a $ add32 t1 t2
                  next-e $ add32 d t1
                recur (&+ i 1) next-a a b c next-e e f g w k-list
          :examples $ []
          :schema $ quote $ Fn Number Number Number Number Number Number Number Number Number (List Number) (List Number)
            -> $ List Number
        'sha256-hex $ %{} 'CodeEntry
          :doc "|Compute lowercase hex SHA-256 digest of a UTF-8 string."
          :code $ quote $ defn sha256-hex (s)
            bytes->hex $ sha256-bytes $ string->utf8-bytes s
          :examples $ []
          :schema $ quote $ Fn String (-> String)
          :tests $ [] $ %{} 'TestEntry (:name |matches-fips-180-4-sha256-vectors)
            :code $ quote $ do
              assert= |e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855 $ sha256-hex |
              assert= |ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad $ sha256-hex |abc
              assert= |248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1 $ sha256-hex |abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq
            :tags $ #{} :static-core :unit
        'sha256-k-list $ %{} 'CodeEntry
          :doc "|Return the 64 FIPS 180-4 SHA-256 round constants in signed i32 representation."
          :code $ quote $ defn sha256-k-list ()
            [] 1116352408 1899447441 -1245643825 -373957723 961987163 1508970993 -1841331548 -1424204075 -670586216 310598401 607225278 1426881987 1925078388 -2132889090 -1680079193 -1046744716 -459576895 -272742522 264347078 604807628 770255983 1249150122 1555081692 1996064986 -1740746414 -1473132947 -1341970488 -1084653625 -958395405 -710438585 113926993 338241895 666307205 773529912 1294757372 1396182291 1695183700 1986661051 -2117940946 -1838011259 -1564481375 -1474664885 -1035236496 -949202525 -778901479 -694614492 -200395387 275423344 430227734 506948616 659060556 883997877 958139571 1322822218 1537002063 1747873779 1955562222 2024104815 -2067236844 -1933114872 -1866530822 -1538233109 -1090935817 -965641998
          :examples $ []
          :schema $ quote $ Fn
            -> $ List Number
        'sha256-pad-bytes $ %{} 'CodeEntry
          :doc "|Apply FIPS 180-4 SHA-256 bit padding to an input byte list."
          :code $ quote $ defn sha256-pad-bytes (bytes)
            let
                orig-len $ count bytes
                bit-len $ &* orig-len 8
                with-80 $ append bytes 128
                cur-len $ count with-80
                mod64 $ &- cur-len $ &*
                  floor $ / cur-len 64
                  , 64
                zeros-needed $ if (<= mod64 56) (&- 56 mod64) (&- 120 mod64)
                with-zeros $ sha256-pad-zeros-loop with-80 zeros-needed
              sha256-append-u64-be with-zeros bit-len
          :examples $ []
          :schema $ quote $ Fn (List Number)
            -> $ List Number
        'sha256-pad-zeros-loop $ %{} 'CodeEntry (:doc "|Append rem zero bytes to padding buffer.")
          :code $ quote $ defn sha256-pad-zeros-loop (acc rem)
            if (<= rem 0) acc $ recur (append acc 0) (&- rem 1)
          :examples $ []
          :schema $ quote $ Fn (List Number) Number
            -> $ List Number
        'sha256-process-blocks $ %{} 'CodeEntry
          :doc "|Fold 64-byte blocks through SHA-256 compression."
          :code $ quote $ defn sha256-process-blocks (padded offset total state k-list)
            if (>= offset total) state $ let
                w $ sha256-build-schedule padded offset
                h0 $ &list:nth state 0
                h1 $ &list:nth state 1
                h2 $ &list:nth state 2
                h3 $ &list:nth state 3
                h4 $ &list:nth state 4
                h5 $ &list:nth state 5
                h6 $ &list:nth state 6
                h7 $ &list:nth state 7
                d $ sha256-compress-rounds 0 h0 h1 h2 h3 h4 h5 h6 h7 w k-list
                next-state $ []
                  add32 h0 $ &list:nth d 0
                  add32 h1 $ &list:nth d 1
                  add32 h2 $ &list:nth d 2
                  add32 h3 $ &list:nth d 3
                  add32 h4 $ &list:nth d 4
                  add32 h5 $ &list:nth d 5
                  add32 h6 $ &list:nth d 6
                  add32 h7 $ &list:nth d 7
              recur padded (&+ offset 64) total next-state k-list
          :examples $ []
          :schema $ quote $ Fn (List Number) Number Number (List Number) (List Number)
            -> $ List Number
        'sha256-schedule-extend-loop $ %{} 'CodeEntry
          :doc "|Extend message schedule W[16..63] using sigma0 and sigma1."
          :code $ quote $ defn sha256-schedule-extend-loop (w idx)
            if (>= idx 64) w $ let
                w15 $ &list:nth w $ &- idx 15
                w2 $ &list:nth w $ &- idx 2
                w16 $ &list:nth w $ &- idx 16
                w7 $ &list:nth w $ &- idx 7
                s0 $ bit-xor (rotr32 w15 7)
                  bit-xor (rotr32 w15 18) (ushr32 w15 3)
                s1 $ bit-xor (rotr32 w2 17)
                  bit-xor (rotr32 w2 19) (ushr32 w2 10)
                wt $ add32 (add32 w16 s0) (add32 w7 s1)
              recur (append w wt) (&+ idx 1)
          :examples $ []
          :schema $ quote $ Fn (List Number) Number
            -> $ List Number
        'sha256-schedule-init-loop $ %{} 'CodeEntry
          :doc "|Load 16 big-endian 32-bit words W[0..15] from padded block."
          :code $ quote $ defn sha256-schedule-init-loop (padded offset idx acc)
            if (>= idx 16) acc $ let
                base $ &+ offset $ &* idx 4
                b0 $ bit-and (&list:nth padded base) 255
                b1 $ bit-and
                  &list:nth padded $ &+ base 1
                  , 255
                b2 $ bit-and
                  &list:nth padded $ &+ base 2
                  , 255
                b3 $ bit-and
                  &list:nth padded $ &+ base 3
                  , 255
                word $ bit-or
                  bit-or (bit-shl b0 24) (bit-shl b1 16)
                  bit-or (bit-shl b2 8) b3
              recur padded offset (&+ idx 1) (append acc word)
          :examples $ []
          :schema $ quote $ Fn (List Number) Number Number (List Number)
            -> $ List Number
        'sha256-words->bytes $ %{} 'CodeEntry
          :doc "|Convert 8 signed-i32 SHA-256 state words into 32 big-endian bytes."
          :code $ quote $ defn sha256-words->bytes (words)
            let
                empty-bytes $ []
              sha256-words->bytes-loop words 0 empty-bytes
          :examples $ []
          :schema $ quote $ Fn (List Number)
            -> $ List Number
        'sha256-words->bytes-loop $ %{} 'CodeEntry
          :doc "|Recursive helper extracting 4 big-endian bytes per 32-bit word."
          :code $ quote $ defn sha256-words->bytes-loop (words idx acc)
            if (>= idx 8) acc $ let
                w $ &list:nth words idx
                b0 $ bit-and (bit-shr w 24) 255
                b1 $ bit-and (bit-shr w 16) 255
                b2 $ bit-and (bit-shr w 8) 255
                b3 $ bit-and w 255
              recur words (&+ idx 1)
                append
                  append
                    append (append acc b0) b1
                    , b2
                  , b3
          :examples $ []
          :schema $ quote $ Fn (List Number) Number (List Number)
            -> $ List Number
        'string->utf8-bytes $ %{} 'CodeEntry
          :doc "|Encode a Calcit String into a list of UTF-8 byte values (0..255)."
          :code $ quote $ defn string->utf8-bytes (s)
            let
                empty-bytes $ []
              string->utf8-loop s 0 (&str:count s) empty-bytes
          :examples $ []
          :schema $ quote $ Fn String
            -> $ List Number
        'string->utf8-loop $ %{} 'CodeEntry
          :doc "|Recursive helper encoding Unicode scalar characters into UTF-8 bytes."
          :code $ quote $ defn string->utf8-loop (s idx total acc)
            if (>= idx total) acc $ match (&str:nth s idx)
              (:none) acc
              (:some ch)
                let
                    cp $ get-char-code ch
                    next-acc $ cond
                        < cp 128
                        append acc cp
                      (< cp 2048)
                        append
                          append acc $ bit-or 192 $ bit-shr cp 6
                          bit-or 128 $ bit-and cp 63
                      (< cp 65536)
                        append
                          append
                            append acc $ bit-or 224 $ bit-shr cp 12
                            bit-or 128 $ bit-and (bit-shr cp 6) 63
                          bit-or 128 $ bit-and cp 63
                      true $ append
                        append
                          append
                            append acc $ bit-or 240 $ bit-shr cp 18
                            bit-or 128 $ bit-and (bit-shr cp 12) 63
                          bit-or 128 $ bit-and (bit-shr cp 6) 63
                        bit-or 128 $ bit-and cp 63
                  recur s (&+ idx 1) total next-acc
          :examples $ []
          :schema $ quote $ Fn String Number Number (List Number)
            -> $ List Number
        'ushr32 $ %{} 'CodeEntry
          :doc "|32-bit unsigned logical right shift on signed i32 representation (0 <= n <= 31)."
          :code $ quote $ defn ushr32 (x n)
            if (= n 0) x $ bit-and (bit-shr x n)
              bit-shr 2147483647 $ &- n 1
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'utf8-bytes->string $ %{} 'CodeEntry
          :doc "|Decode a byte list (0..255) into a strict RFC 3629 UTF-8 String."
          :code $ quote $ defn utf8-bytes->string (bytes)
            let
                empty-acc $ []
              utf8-bytes-loop bytes 0 (count bytes) empty-acc
          :examples $ []
          :schema $ quote $ Fn (List Number)
            -> $ Result String String
        'utf8-bytes-loop $ %{} 'CodeEntry
          :doc "|Decode validated UTF-8 byte sequences into Unicode scalar strings."
          :code $ quote $ defn utf8-bytes-loop (bytes idx total acc)
            if (>= idx total)
              Result :ok $ join-string acc |
              let
                  b0 $ &list:nth bytes idx
                cond
                    or (< b0 0) (> b0 255)
                    Result :err |byte-out-of-range
                  (< b0 128)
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
          :doc "|Validate a UTF-8 continuation byte (0x80..0xBF)."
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
        'verify-webhook-sig $ %{} 'CodeEntry
          :doc "|Verify HMAC-SHA256 webhook signature (supports optional 'sha256=' prefix) in constant time."
          :code $ quote $ defn verify-webhook-sig (payload signature secret)
            let
                digest $ hmac-sha256-hex secret payload
                trimmed $ ascii-to-lower $ trim signature
                provided $ if (starts-with? trimmed |sha256=) (&str:slice trimmed 7) trimmed
                ok? $ constant-time-str-eq? provided digest
              WebhookVerifyResp :verified ok? :digest digest
          :examples $ []
          :schema $ quote $ Fn String String String (-> WebhookVerifyResp)
          :tests $ [] $ %{} 'TestEntry
            :name |verifies-webhook-signature-and-rejects-tampering
            :code $ quote $ let
                secret |whsec-calcit-demo
                payload "|{\"event\":\"invoice.paid\",\"amount\":4200}"
                digest $ hmac-sha256-hex secret payload
                res1 $ verify-webhook-sig payload (str |sha256= digest) secret
                res2 $ verify-webhook-sig payload digest secret
                res-bad $ verify-webhook-sig payload |sha256=0000000000000000000000000000000000000000000000000000000000000000 secret
              assert= true $ :verified res1
              assert= true $ :verified res2
              assert= digest $ :digest res1
              assert= false $ :verified res-bad
            :tags $ #{} :static-core :unit
      :ns $ %{} 'NsEntry
        :doc "|Zero-host-effect Static Core contract: nominal types, Base64/Base64URL, SHA-256, HMAC-SHA256, constant-time verify, and JWT helpers."
        :code $ quote $ ns app.contract
    'app.server $ %{} 'FileEntry
      :defs $ {}
        'AuthContext $ %{} 'CodeEntry
          :doc "|Authenticated scheme paired with verified SessionClaims."
          :code $ quote $ defstruct AuthContext (:scheme contract/AuthScheme) (:claims contract/SessionClaims)
          :examples $ []
          :schema $ quote StructDef
        'ValidatedUser $ %{} 'CodeEntry
          :doc "|Validated username and resolved role from login credentials."
          :code $ quote $ defstruct ValidatedUser (:username String) (:role String)
          :examples $ []
          :schema $ quote StructDef
        'api-err $ %{} 'CodeEntry
          :doc "|Construct a closed contract/ApiErrorResp struct."
          :code $ quote $ defn api-err (status code message detail)
            let
                st $ match (number->uint16 status)
                  (:ok n) n
                  (:err _m) (raise |invalid-status-uint16)
              contract/ApiErrorResp :ok? false :status st :code code :message message :detail detail
          :examples $ []
          :schema $ quote $ Fn Number String String (Option String) (-> contract/ApiErrorResp)
        'authenticate-bearer-or-cookie $ %{} 'CodeEntry
          :doc "|Extract Bearer token or sid Cookie, verify HMAC-SHA256 JWT, and return AuthContext."
          :code $ quote $ defn authenticate-bearer-or-cookie (headers now-sec)
            match (find-header headers |authorization)
              (:some raw-auth)
                let
                    auth $ trim raw-auth
                    lower $ contract/ascii-to-lower auth
                  if (starts-with? lower "|bearer ")
                    let
                        token $ trim $ &str:slice auth 7
                      match
                        contract/jwt-verify token (signing-secret) now-sec
                        (:ok claims)
                          Result :ok $ AuthContext :scheme (contract/AuthScheme :bearer) :claims claims
                        (:err err)
                          Result :err $ api-err 401 |invalid_token "|Invalid or expired Bearer token" $ Some (contract-error-label err)
                    Result :err $ api-err 401 |unsupported_auth_scheme "|Authorization header must use Bearer scheme" None
              (:none)
                match (find-header headers |cookie)
                  (:some cookie-hdr)
                    match (contract/parse-cookie-value cookie-hdr |sid)
                      (:some token)
                        match
                          contract/jwt-verify token (signing-secret) now-sec
                          (:ok claims)
                            Result :ok $ AuthContext :scheme (contract/AuthScheme :cookie) :claims claims
                          (:err err)
                            Result :err $ api-err 401 |invalid_session "|Invalid or expired session cookie" $ Some (contract-error-label err)
                      (:none)
                        Result :err $ api-err 401 |unauthorized "|Missing Bearer token or session cookie" None
                  (:none)
                    Result :err $ api-err 401 |unauthorized "|Missing Authentication credentials" None
          :examples $ []
          :schema $ quote $ Fn (List HttpHeader) UInt32
            -> $ Result AuthContext contract/ApiErrorResp
        'contract-error-label $ %{} 'CodeEntry
          :doc "|Render ContractError enum as a concise diagnostic label."
          :code $ quote $ defn contract-error-label (err)
            match err
              (:invalid-base64 msg) (str |invalid-base64: msg)
              (:invalid-utf8 msg) (str |invalid-utf8: msg)
              (:invalid-token msg) (str |invalid-token: msg)
              (:invalid-signature) |invalid-signature
              (:expired-token) |expired-token
              (:invalid-claims msg) (str |invalid-claims: msg)
          :examples $ []
          :schema $ quote $ Fn contract/ContractError (-> String)
        'current-unix-sec $ %{} 'CodeEntry (:doc "|Read wall-clock UNIX epoch seconds as UInt32.")
          :code $ quote $ defn current-unix-sec ()
            let
                sec $ floor $ / (unix-time-ms) 1000
              match (number->uint32 sec)
                (:ok n) n
                (:err _msg)
                  match (number->uint32 1700000000)
                    (:ok fallback) fallback
                    (:err _m) (raise |unreachable-uint32)
          :examples $ []
          :schema $ quote $ Fn (-> UInt32) (:features :io)
        'decode-login-req $ %{} 'CodeEntry
          :doc "|Decode HTTP JSON body into contract/LoginReq at the open decode boundary."
          :code $ quote $ defn decode-login-req (body)
            let?
                raw $ extract-body-text body
              match (try-parse-json raw)
                (:err msg)
                  Result :err $ api-err 400 |invalid_json "|Malformed JSON body" $ Some msg
                (:ok decoded)
                  match (try-decode-map-as decoded contract/LoginReq)
                    (:err msg)
                      Result :err $ api-err 400 |invalid_payload "|Payload does not match LoginReq schema" $ Some msg
                    (:ok req) (Result :ok req)
          :examples $ []
          :schema $ quote $ Fn HttpBody
            -> $ Result contract/LoginReq contract/ApiErrorResp
            :open :decode
        'decode-webhook-req $ %{} 'CodeEntry
          :doc "|Decode HTTP JSON body into contract/WebhookVerifyReq at the open decode boundary."
          :code $ quote $ defn decode-webhook-req (body)
            let?
                raw $ extract-body-text body
              match (try-parse-json raw)
                (:err msg)
                  Result :err $ api-err 400 |invalid_json "|Malformed JSON body" $ Some msg
                (:ok decoded)
                  match (try-decode-map-as decoded contract/WebhookVerifyReq)
                    (:err msg)
                      Result :err $ api-err 400 |invalid_payload "|Payload does not match WebhookVerifyReq schema" $ Some msg
                    (:ok req) (Result :ok req)
          :examples $ []
          :schema $ quote $ Fn HttpBody
            -> $ Result contract/WebhookVerifyReq contract/ApiErrorResp
            :open :decode
          :tests $ [] $ %{} 'TestEntry (:name |roundtrips-symmetric-contract-json-codecs)
            :code $ quote $ do
              let
                  login-req $ contract/LoginReq :username |alice :password |calcit-secret :role $ Some |admin
                  login-req-json $ encode-login-req login-req
                  decoded-login $ decode-login-req $ HttpBody :text login-req-json
                  login-req-none $ contract/LoginReq :username |demo :password |calcit-secret :role None
                  login-none-json $ encode-login-req login-req-none
                  decoded-none $ decode-login-req $ HttpBody :text login-none-json
                  wh-req $ contract/WebhookVerifyReq :payload |hello :signature |sha256=abc
                  wh-json $ encode-webhook-req wh-req
                  decoded-wh $ decode-webhook-req $ HttpBody :text wh-json
                assert= (Result :ok login-req) decoded-login
                assert= (Result :ok login-req-none) decoded-none
                assert= (Result :ok wh-req) decoded-wh
                assert= true $ .err? $ decode-webhook-req (HttpBody :text |{bad)
            :tags $ #{} :unit
        'dispatch-request $ %{} 'CodeEntry
          :doc "|Pure HTTP router and contract handler for health, login, me, and webhook verify."
          :code $ quote $ defn dispatch-request (req now-sec)
            let
                method $ method-name $ :method req
                path $ strip-query-string $ :path req
                req-headers $ :headers req
                req-body $ :body req
                empty-hdrs $ assert-type ([]) (List HttpHeader)
              cond
                  = path |/health
                  cond
                      = method |OPTIONS
                      preflight-response req-headers "|GET, OPTIONS"
                    (= method |GET)
                      let
                          resp-val $ contract/HealthResp :ok? true :service |wasi-http-fullstack :version |1.0.0
                        json-response 200 req-headers empty-hdrs $ encode-health-resp resp-val
                    true $ method-not-allowed method req-headers "|GET, OPTIONS"
                (= path |/api/login)
                  cond
                      = method |OPTIONS
                      preflight-response req-headers "|POST, OPTIONS"
                    (= method |POST)
                      match (decode-login-req req-body)
                        (:err err) (error-response err req-headers empty-hdrs)
                        (:ok login-req)
                          match (validate-credentials login-req)
                            (:err err) (error-response err req-headers empty-hdrs)
                            (:ok user)
                              let
                                  username $ :username user
                                  role $ :role user
                                  exp-num $ &+ now-sec 3600
                                  exp $ match (number->uint32 exp-num)
                                    (:ok n) n
                                    (:err _m) now-sec
                                  claims $ contract/SessionClaims :sub username :role role :iat now-sec :exp exp
                                  token $ contract/jwt-sign claims $ signing-secret
                                  cookie-val $ contract/format-signed-cookie |sid token
                                  extra $ [] $ HttpHeader :name |set-cookie :value cookie-val
                                  resp-val $ contract/LoginResp :ok? true :token token :username username :role role :expires-at exp
                                json-response 200 req-headers extra $ encode-login-resp resp-val
                    true $ method-not-allowed method req-headers "|POST, OPTIONS"
                (= path |/api/me)
                  cond
                      = method |OPTIONS
                      preflight-response req-headers "|GET, OPTIONS"
                    (= method |GET)
                      match (authenticate-bearer-or-cookie req-headers now-sec)
                        (:err err) (error-response err req-headers empty-hdrs)
                        (:ok auth-ctx)
                          let
                              scheme $ :scheme auth-ctx
                              claims $ :claims auth-ctx
                              scheme-str $ match scheme
                                (:bearer) |bearer
                                (:cookie) |cookie
                              resp-val $ contract/MeResp :ok? true :username (:sub claims) :role (:role claims) :scheme scheme-str :exp $ :exp claims
                            json-response 200 req-headers empty-hdrs $ encode-me-resp resp-val
                    true $ method-not-allowed method req-headers "|GET, OPTIONS"
                (= path |/api/webhook/verify)
                  cond
                      = method |OPTIONS
                      preflight-response req-headers "|POST, OPTIONS"
                    (= method |POST)
                      match (decode-webhook-req req-body)
                        (:err err) (error-response err req-headers empty-hdrs)
                        (:ok wh-req)
                          let
                              resp-val $ contract/verify-webhook-sig (:payload wh-req) (:signature wh-req) (webhook-secret)
                            json-response 200 req-headers empty-hdrs $ encode-webhook-resp resp-val
                    true $ method-not-allowed method req-headers "|POST, OPTIONS"
                true $ error-response
                  api-err 404 |not_found (str "|No route matches " path) None
                  , req-headers empty-hdrs
          :examples $ []
          :schema $ quote $ Fn HttpRequest UInt32 (-> HttpResponse) (:open :decode)
          :tests $ [] $ %{} 'TestEntry (:name |dispatches-full-auth-and-webhook-lifecycle)
            :code $ quote $ let
                now-sec $ match (number->uint32 1700000000)
                  (:ok n) n
                  (:err m) (raise m)
                health-req $ HttpRequest :method (HttpMethod :get) :path |/health?check=1 :headers ([]) :body $ HttpBody :empty
                health-resp $ dispatch-request health-req now-sec
                login-req $ HttpRequest :method (HttpMethod :post) :path |/api/login?next=/ :headers ([]) :body $ HttpBody :text "|{\"username\":\"alice\",\"password\":\"calcit-secret\"}"
                login-resp $ dispatch-request login-req now-sec
              assert= 200 $ :status health-resp
              assert= 200 $ :status login-resp
              assert= true $ .some? $ find-header (:headers login-resp) |set-cookie
              let
                  login-parsed $ match
                    json:parse $ match (:body login-resp)
                      (:text t) t
                      _ |
                    (:ok d) (try-decode-map-as d contract/LoginResp)
                    (:err m) (Result :err m)
                match login-parsed
                  (:err m) (raise m)
                  (:ok lr)
                    let
                        token $ :token lr
                        me-bearer $ HttpRequest :method (HttpMethod :get) :path |/api/me?view=compact :headers
                          [] $ HttpHeader :name |Authorization :value $ str "|Bearer " token
                          , :body $ HttpBody :empty
                        me-cookie $ HttpRequest :method (HttpMethod :get) :path |/api/me :headers
                          [] $ HttpHeader :name |Cookie :value $ str |sid= token
                          , :body $ HttpBody :empty
                        me-tampered $ HttpRequest :method (HttpMethod :get) :path |/api/me :headers
                          [] $ HttpHeader :name |Authorization :value $ str "|Bearer " token |x
                          , :body $ HttpBody :empty
                        me-missing $ HttpRequest :method (HttpMethod :get) :path |/api/me :headers ([]) :body $ HttpBody :empty
                        r-bearer $ dispatch-request me-bearer now-sec
                        r-cookie $ dispatch-request me-cookie now-sec
                        r-tampered $ dispatch-request me-tampered now-sec
                        r-missing $ dispatch-request me-missing now-sec
                      assert= 200 $ :status r-bearer
                      assert= 200 $ :status r-cookie
                      assert= 401 $ :status r-tampered
                      assert= true $ .some? $ find-header (:headers r-tampered) |www-authenticate
                      assert= 401 $ :status r-missing
              let
                  payload-text "|{\"event\":\"deploy\",\"ok\":true}"
                  sig $ contract/hmac-sha256-hex (webhook-secret) payload-text
                  wh-ok-body $ encode-webhook-req $ contract/WebhookVerifyReq :payload payload-text :signature (str |sha256= sig)
                  wh-bad-body $ encode-webhook-req $ contract/WebhookVerifyReq :payload payload-text :signature |sha256=deadbeef
                  wh-ok $ dispatch-request
                    HttpRequest :method (HttpMethod :post) :path |/api/webhook/verify :headers ([]) :body $ HttpBody :text wh-ok-body
                    , now-sec
                  wh-bad $ dispatch-request
                    HttpRequest :method (HttpMethod :post) :path |/api/webhook/verify :headers ([]) :body $ HttpBody :text wh-bad-body
                    , now-sec
                  wh-400 $ dispatch-request
                    HttpRequest :method (HttpMethod :post) :path |/api/webhook/verify :headers ([]) :body $ HttpBody :text |{invalid
                    , now-sec
                  r-405 $ dispatch-request
                    HttpRequest :method (HttpMethod :get) :path |/api/login :headers ([]) :body $ HttpBody :empty
                    , now-sec
                  r-404 $ dispatch-request
                    HttpRequest :method (HttpMethod :get) :path |/missing :headers ([]) :body $ HttpBody :empty
                    , now-sec
                assert= 200 $ :status wh-ok
                assert= 200 $ :status wh-bad
                assert= 400 $ :status wh-400
                assert= 405 $ :status r-405
                assert= (Some "|POST, OPTIONS")
                  find-header (:headers r-405) |allow
                assert= 404 $ :status r-404
            :tags $ #{} :unit
        'encode-error-resp $ %{} 'CodeEntry (:doc "|Encode contract/ApiErrorResp to JSON string.")
          :code $ quote $ defn encode-error-resp (err)
            json-stringify $ encode-map-as err contract/ApiErrorResp
          :examples $ []
          :schema $ quote $ Fn contract/ApiErrorResp (-> String) (:open :decode)
        'encode-health-resp $ %{} 'CodeEntry (:doc "|Encode contract/HealthResp to JSON string.")
          :code $ quote $ defn encode-health-resp (resp)
            json-stringify $ encode-map-as resp contract/HealthResp
          :examples $ []
          :schema $ quote $ Fn contract/HealthResp (-> String) (:open :decode)
        'encode-login-req $ %{} 'CodeEntry (:doc "|Encode contract/LoginReq to JSON string.")
          :code $ quote $ defn encode-login-req (req)
            json-stringify $ encode-map-as req contract/LoginReq
          :examples $ []
          :schema $ quote $ Fn contract/LoginReq (-> String) (:open :decode)
        'encode-login-resp $ %{} 'CodeEntry (:doc "|Encode contract/LoginResp to JSON string.")
          :code $ quote $ defn encode-login-resp (resp)
            json-stringify $ encode-map-as resp contract/LoginResp
          :examples $ []
          :schema $ quote $ Fn contract/LoginResp (-> String) (:open :decode)
        'encode-me-resp $ %{} 'CodeEntry (:doc "|Encode contract/MeResp to JSON string.")
          :code $ quote $ defn encode-me-resp (resp)
            json-stringify $ encode-map-as resp contract/MeResp
          :examples $ []
          :schema $ quote $ Fn contract/MeResp (-> String) (:open :decode)
        'encode-webhook-req $ %{} 'CodeEntry
          :doc "|Encode contract/WebhookVerifyReq to JSON string."
          :code $ quote $ defn encode-webhook-req (req)
            json-stringify $ encode-map-as req contract/WebhookVerifyReq
          :examples $ []
          :schema $ quote $ Fn contract/WebhookVerifyReq (-> String) (:open :decode)
        'encode-webhook-resp $ %{} 'CodeEntry
          :doc "|Encode contract/WebhookVerifyResp to JSON string."
          :code $ quote $ defn encode-webhook-resp (resp)
            json-stringify $ encode-map-as resp contract/WebhookVerifyResp
          :examples $ []
          :schema $ quote $ Fn contract/WebhookVerifyResp (-> String) (:open :decode)
        'error-response $ %{} 'CodeEntry
          :doc "|Build JSON error HttpResponse, adding WWW-Authenticate on 401."
          :code $ quote $ defn error-response (err req-headers extra-headers)
            let
                with-auth $ if
                  = (:status err) 401
                  &list:concat extra-headers $ [] $ HttpHeader :name |www-authenticate :value "|Bearer realm=\"wasi-http-fullstack\""
                  , extra-headers
              json-response (:status err) req-headers with-auth $ encode-error-resp err
          :examples $ []
          :schema $ quote $ Fn contract/ApiErrorResp (List HttpHeader) (List HttpHeader) (-> HttpResponse) (:open :decode)
        'extract-body-text $ %{} 'CodeEntry
          :doc "|Extract UTF-8 request body string from HttpBody."
          :code $ quote $ defn extract-body-text (body)
            match body
              (:empty)
                Result :err $ api-err 400 |empty_body "|Request body must not be empty" None
              (:text s) (Result :ok s)
              (:bytes buf)
                match (.to-utf8 buf)
                  (:ok s) (Result :ok s)
                  (:err msg)
                    Result :err $ api-err 400 |invalid_utf8_body "|Request body must be valid UTF-8" $ Some msg
          :examples $ []
          :schema $ quote $ Fn HttpBody
            -> $ Result String contract/ApiErrorResp
        'find-header $ %{} 'CodeEntry
          :doc "|Case-insensitive lookup of the first matching HTTP header value."
          :code $ quote $ defn find-header (headers target-name)
            find-header-at headers (contract/ascii-to-lower target-name) 0
          :examples $ []
          :schema $ quote $ Fn (List HttpHeader) String
            -> $ Option String
        'find-header-at $ %{} 'CodeEntry (:doc "|Recursive case-insensitive header scanner.")
          :code $ quote $ defn find-header-at (headers lower-target idx)
            if
              >= idx $ count headers
              , None $ let
                  hdr $ &list:nth headers idx
                if
                  =
                    contract/ascii-to-lower $ :name hdr
                    , lower-target
                  Some $ :value hdr
                  recur headers lower-target $ &+ idx 1
          :examples $ []
          :schema $ quote $ Fn (List HttpHeader) String Number
            -> $ Option String
        'handle $ %{} 'CodeEntry (:doc "|WASI HTTP incoming-handler entrypoint.")
          :code $ quote $ defn handle (req)
            let
                now-sec $ current-unix-sec
                resp $ dispatch-request req now-sec
              Result :ok resp
          :examples $ []
          :schema $ quote $ Fn HttpRequest
            -> $ Result HttpResponse String
            :features :io
            :open :decode
        'json-response $ %{} 'CodeEntry (:doc "|Build JSON HttpResponse with CORS headers.")
          :code $ quote $ defn json-response (status req-headers extra-headers json-text)
            let
                origin $ match (find-header req-headers |origin)
                  (:some o)
                    if (.blank? o) |* o
                  (:none) |*
                std-headers $ [] (HttpHeader :name |content-type :value "|application/json; charset=utf-8") (HttpHeader :name |access-control-allow-origin :value origin) (HttpHeader :name |access-control-expose-headers :value "|WWW-Authenticate, Set-Cookie") (HttpHeader :name |vary :value |Origin)
                all-headers $ &list:concat std-headers extra-headers
              HttpResponse :status status :headers all-headers :body $ HttpBody :text json-text
          :examples $ []
          :schema $ quote $ Fn Number (List HttpHeader) (List HttpHeader) String (-> HttpResponse)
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
        'method-not-allowed $ %{} 'CodeEntry
          :doc "|Return 405 Method Not Allowed with Allow header."
          :code $ quote $ defn method-not-allowed (method req-headers allow-header)
            error-response
              api-err 405 |method_not_allowed (str "|Method " method "| is not allowed") (Some allow-header)
              , req-headers $ [] $ HttpHeader :name |allow :value allow-header
          :examples $ []
          :schema $ quote $ Fn String (List HttpHeader) String (-> HttpResponse) (:open :decode)
        'preflight-response $ %{} 'CodeEntry (:doc "|Build 204 No Content CORS preflight response.")
          :code $ quote $ defn preflight-response (req-headers allow-methods)
            let
                origin $ match (find-header req-headers |origin)
                  (:some o)
                    if (.blank? o) |* o
                  (:none) |*
                hdrs $ [] (HttpHeader :name |access-control-allow-origin :value origin) (HttpHeader :name |access-control-allow-methods :value allow-methods) (HttpHeader :name |access-control-allow-headers :value "|Authorization, Content-Type, Cookie") (HttpHeader :name |allow :value allow-methods) (HttpHeader :name |vary :value |Origin)
              HttpResponse :status 204 :headers hdrs :body $ HttpBody :empty
          :examples $ []
          :schema $ quote $ Fn (List HttpHeader) String (-> HttpResponse)
        'reload! $ %{} 'CodeEntry (:doc "|No-op reload placeholder.")
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'signing-secret $ %{} 'CodeEntry (:doc "|Shared demo HMAC-SHA256 JWT signing secret.")
          :code $ quote $ defn signing-secret () |calcit-fullstack-hmac-secret-2026
          :examples $ []
          :schema $ quote $ Fn (-> String)
        'strip-query-string $ %{} 'CodeEntry (:doc "|Strip ?query from raw HTTP request path.")
          :code $ quote $ defn strip-query-string (raw-path)
            let
                q-idx $ &str:find-index raw-path |?
              if (< q-idx 0) raw-path $ &str:slice raw-path 0 q-idx
          :examples $ []
          :schema $ quote $ Fn String (-> String)
        'validate-credentials $ %{} 'CodeEntry
          :doc "|Validate demo user credentials and resolve role."
          :code $ quote $ defn validate-credentials (req)
            let
                u $ trim $ :username req
                p $ :password req
              cond
                  and (= u |alice) (= p |calcit-secret)
                  Result :ok $ ValidatedUser :username u :role $ .unwrap-or (:role req) |admin
                (and (= u |demo) (= p |calcit-secret))
                  Result :ok $ ValidatedUser :username u :role $ .unwrap-or (:role req) |editor
                true $ Result :err $ api-err 401 |invalid_credentials "|Invalid username or password" None
          :examples $ []
          :schema $ quote $ Fn contract/LoginReq
            -> $ Result ValidatedUser contract/ApiErrorResp
        'webhook-secret $ %{} 'CodeEntry
          :doc "|Shared demo HMAC-SHA256 webhook verification secret."
          :code $ quote $ defn webhook-secret () |calcit-webhook-secret-2026
          :examples $ []
          :schema $ quote $ Fn (-> String)
      :ns $ %{} 'NsEntry
        :doc "|WASI HTTP 0.2.12 server sharing app.contract for JWT login, Bearer/Cookie auth, and HMAC-SHA256 webhook verification."
        :code $ quote $ ns app.server
          :require $ app.contract :as contract

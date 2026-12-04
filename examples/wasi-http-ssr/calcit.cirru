
{}
  :about "|Machine-generated snapshot. Do not edit directly — changes will be overwritten. Use `calcit query` to inspect and `calcit edit`/`calcit tree` to modify. Run `calcit docs agents --contract` before mutations; use `--full` for first orientation or changed contract digest. Manual edits must follow format and schema conventions, then run `calcit edit format`."
  :package |app
  :entries $ {} $ :default
    {}
      :description "|WASI 0.2.12 HTTP SSR example with HTML templating, XSS escaping, x-www-form-urlencoded form decoding, PRG redirects, and mixed content"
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
          :doc "|Persistent in-memory SsrStore across WASI HTTP requests."
          :code $ quote $ defref *store
            ssr/SsrStore :seeded false :next-id 1 :notes $ assert-type ([]) (List ssr/NoteItem)
          :examples $ []
          :schema $ quote $ Ref ssr/SsrStore
        'handle $ %{} 'CodeEntry
          :doc "|WASI HTTP incoming-handler entrypoint for the SSR notes service."
          :code $ quote $ defn handle (req)
            let
                plan $ ssr/dispatch-request @*store req
              match (:next-store plan)
                (:some next) (reset! *store next)
                (:none) &unit
              Result :ok $ :response plan
          :examples $ []
          :schema $ quote $ Fn HttpRequest
            -> $ Result HttpResponse String
            :features :state
          :tests $ [] $ %{} 'TestEntry
            :name |persists-prg-submissions-across-requests-natively
            :code $ quote $ do
              reset! *store $ ssr/SsrStore :seeded false :next-id 1 :notes $ assert-type ([]) (List ssr/NoteItem)
              let
                  empty-hdrs $ assert-type ([]) (List HttpHeader)
                  get-req $ HttpRequest :method (HttpMethod :get) :path |/ :headers empty-hdrs :body $ HttpBody :empty
                  post-req $ HttpRequest :method (HttpMethod :post) :path |/submit :headers
                    [] $ HttpHeader :name |Content-Type :value |application/x-www-form-urlencoded
                    , :body $ HttpBody :text |title=Native+PRG&author=Tester&body=Saved+in+defref&tag=native
                  api-req $ HttpRequest :method (HttpMethod :get) :path |/api/notes :headers empty-hdrs :body $ HttpBody :empty
                match (handle get-req)
                  (:err msg) (raise msg)
                  (:ok r1)
                    assert= 200 $ :status r1
                match (handle post-req)
                  (:err msg) (raise msg)
                  (:ok r2)
                    assert= 303 $ :status r2
                match (handle api-req)
                  (:err msg) (raise msg)
                  (:ok r3)
                    do
                      assert= 200 $ :status r3
                      match (:body r3)
                        (:text json-str)
                          assert= true $ .includes? json-str "|Native PRG"
                        _ $ raise "|expected JSON text body"
            :tags $ #{} :unit
        'reload! $ %{} 'CodeEntry (:doc "|No-op reload placeholder.")
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry
        :doc "|Stateful WASI HTTP incoming-handler wrapper for the SSR example."
        :code $ quote $ ns app.main
          :require $ app.ssr :as ssr
    'app.ssr $ %{} 'FileEntry
      :defs $ {}
        'FormDecodeOutcome $ %{} 'CodeEntry
          :doc "|Result of tolerant form-urlencoded decoding preserving valid fields alongside per-pair errors."
          :code $ quote $ defstruct FormDecodeOutcome
            :fields $ Map String $ List String
            :errors $ List String
          :examples $ []
          :schema $ quote StructDef
        'FormValidation $ %{} 'CodeEntry
          :doc "|Validated form submission outcome: either a clean NoteDraft or validation errors with preserved FormValues."
          :code $ quote $ defenum FormValidation (:valid app.ssr/NoteDraft)
            :invalid (List String) app.ssr/FormValues
          :examples $ []
          :schema $ quote EnumDef
        'FormValues $ %{} 'CodeEntry
          :doc "|Preserved raw form values re-rendered into HTML inputs and textareas on validation failure."
          :code $ quote $ defstruct FormValues (:title String) (:author String) (:body String) (:tags-csv String)
            :repeated-tags $ List String
            :tags $ List String
          :examples $ []
          :schema $ quote StructDef
        'HtmlAttr $ %{} 'CodeEntry
          :doc "|HTML element attribute key-value pair whose value is always attribute-escaped at render time."
          :code $ quote $ defstruct HtmlAttr (:name String) (:value String)
          :examples $ []
          :schema $ quote StructDef
        'NoteDraft $ %{} 'CodeEntry
          :doc "|Validated and normalized note payload ready to persist in SsrStore."
          :code $ quote $ defstruct NoteDraft (:title String) (:author String) (:body String)
            :tags $ List String
          :examples $ []
          :schema $ quote StructDef
        'NoteItem $ %{} 'CodeEntry
          :doc "|Persistent guestbook/note entry rendered in SSR HTML and JSON API responses."
          :code $ quote $ defstruct NoteItem (:id Number) (:title String) (:author String) (:body String)
            :tags $ List String
          :examples $ []
          :schema $ quote StructDef
        'ParsedPath $ %{} 'CodeEntry
          :doc "|Split HTTP request target into path without query string and raw query string."
          :code $ quote $ defstruct ParsedPath (:path String) (:raw-query String)
          :examples $ []
          :schema $ quote StructDef
        'PercentBytesRun $ %{} 'CodeEntry
          :doc "|Decoded consecutive %XX byte run paired with next scalar index."
          :code $ quote $ defstruct PercentBytesRun
            :bytes $ List Number
            :next-idx Number
          :examples $ []
          :schema $ quote StructDef
        'ResponsePlan $ %{} 'CodeEntry
          :doc "|Pure handler output pairing an HttpResponse with an optional updated SsrStore."
          :code $ quote $ defstruct ResponsePlan (:response HttpResponse)
            :next-store $ Option app.ssr/SsrStore
          :examples $ []
          :schema $ quote StructDef
        'SsrRoute $ %{} 'CodeEntry
          :doc "|Matched SSR web application route before HTTP method validation."
          :code $ quote $ defenum SsrRoute (:index) (:submit) (:style-css) (:api-notes) (:not-found)
          :examples $ []
          :schema $ quote EnumDef
        'SsrStore $ %{} 'CodeEntry
          :doc "|In-memory note store persisted across WASI HTTP requests."
          :code $ quote $ defstruct SsrStore (:seeded Bool) (:next-id Number)
            :notes $ List app.ssr/NoteItem
          :examples $ []
          :schema $ quote StructDef
        'TagDedupAcc $ %{} 'CodeEntry
          :doc "|Accumulator tracking seen tags in a Set<String> and preserving first-seen order in List<String>."
          :code $ quote $ defstruct TagDedupAcc
            :seen $ Set String
            :tags $ List String
          :examples $ []
          :schema $ quote StructDef
        'append-unique-tag $ %{} 'CodeEntry
          :doc "|Append tag to TagDedupAcc only if non-blank and not yet in :seen Set."
          :code $ quote $ defn append-unique-tag (acc raw-tag)
            let
                cleaned $ trim raw-tag
                seen $ :seen acc
              if
                or (.blank? cleaned) (.includes? seen cleaned)
                , acc $ TagDedupAcc :seen (.include seen cleaned) :tags $ append (:tags acc) cleaned
          :examples $ []
          :schema $ quote $ Fn TagDedupAcc String (-> TagDedupAcc)
        'ascii-to-lower $ %{} 'CodeEntry
          :doc "|Convert ASCII uppercase letters to lowercase while keeping all other Unicode scalars unchanged."
          :code $ quote $ defn ascii-to-lower (s)
            let
                empty-chunks $ assert-type ([]) (List String)
              ascii-to-lower-loop s 0 (&str:count s) empty-chunks
          :examples $ []
          :schema $ quote $ Fn String (-> String)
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
        'decode-form-loop $ %{} 'CodeEntry
          :doc "|Decode &-separated form pairs strictly into Map<String, List<String>>."
          :code $ quote $ defn decode-form-loop (pairs idx total acc)
            if (>= idx total) (Result :ok acc)
              let
                  pair $ &list:nth pairs idx
                  eq-idx $ &str:find-index pair |=
                  raw-k $ if (< eq-idx 0) pair $ &str:slice pair 0 eq-idx
                  raw-v $ if (< eq-idx 0) | $ &str:slice pair (&+ eq-idx 1)
                match (percent-decode-utf8 raw-k)
                  (:err msg) (Result :err msg)
                  (:ok k)
                    match (percent-decode-utf8 raw-v)
                      (:err msg) (Result :err msg)
                      (:ok v)
                        recur pairs (&+ idx 1) total $ map-append-field acc k v
          :examples $ []
          :schema $ quote $ Fn (List String) Number Number
            Map String $ List String
            -> $ Result
              Map String $ List String
              , String
        'decode-form-tolerant $ %{} 'CodeEntry
          :doc "|Decode application/x-www-form-urlencoded payload preserving valid fields and collecting per-pair errors."
          :code $ quote $ defn decode-form-tolerant (raw)
            let
                empty-fields $ assert-type ({})
                  Map String $ List String
                empty-errs $ assert-type ([]) (List String)
              if (.blank? raw) (FormDecodeOutcome :fields empty-fields :errors empty-errs)
                let
                    pairs $ split raw |&
                  decode-form-tolerant-loop pairs 0 (count pairs) empty-fields empty-errs
          :examples $ []
          :schema $ quote $ Fn String (-> FormDecodeOutcome)
        'decode-form-tolerant-loop $ %{} 'CodeEntry
          :doc "|Fold &-separated form pairs tolerantly so valid fields stay available for 422 re-rendering."
          :code $ quote $ defn decode-form-tolerant-loop (pairs idx total fields errors)
            if (>= idx total) (FormDecodeOutcome :fields fields :errors errors)
              let
                  pair $ &list:nth pairs idx
                  eq-idx $ &str:find-index pair |=
                  raw-k $ if (< eq-idx 0) pair $ &str:slice pair 0 eq-idx
                  raw-v $ if (< eq-idx 0) | $ &str:slice pair (&+ eq-idx 1)
                match (percent-decode-utf8 raw-k)
                  (:err msg)
                    recur pairs (&+ idx 1) total fields $ append errors $ str "|Malformed percent-encoded field name: " msg
                  (:ok k)
                    match (percent-decode-utf8 raw-v)
                      (:err msg)
                        recur pairs (&+ idx 1) total fields $ append errors $ str "|Malformed percent-encoding in field '" k "|': " msg
                      (:ok v)
                        recur pairs (&+ idx 1) total (map-append-field fields k v) errors
          :examples $ []
          :schema $ quote $ Fn (List String) Number Number
            Map String $ List String
            List String
            -> FormDecodeOutcome
        'decode-form-urlencoded $ %{} 'CodeEntry
          :doc "|Strictly decode an application/x-www-form-urlencoded query or form body supporting UTF-8, +, and multi-value keys."
          :code $ quote $ defn decode-form-urlencoded (raw)
            let
                empty-acc $ assert-type ({})
                  Map String $ List String
              if (= raw |) (Result :ok empty-acc)
                let
                    pairs $ split raw |&
                  decode-form-loop pairs 0 (count pairs) empty-acc
          :examples $ []
          :schema $ quote $ Fn String
            -> $ Result
              Map String $ List String
              , String
          :tests $ [] $ %{} 'TestEntry
            :name |decodes-utf8-plus-percent2b-multivalue-and-rejects-bad-percent
            :code $ quote $ do
              match (decode-form-urlencoded |)
                (:err msg) (raise msg)
                (:ok m)
                  assert= 0 $ count m
              match
                decode-form-urlencoded |title=Hello+World%2B1&tag=wasi&tag=ssr&note=%E4%B8%AD%E6%96%87+%F0%9F%9A%80&expr=1%2B1=2&flag
                (:err msg) (raise msg)
                (:ok m)
                  do
                    assert= "|Hello World+1" $ form-first m |title
                    assert= ([] |wasi |ssr) (form-all m |tag)
                    assert= "|中文 🚀" $ form-first m |note
                    assert= |1+1=2 $ form-first m |expr
                    assert= ([] |) (form-all m |flag)
              assert= true $ .err? $ decode-form-urlencoded |title=ok&body=bad%ZZ
              assert= true $ .err? $ decode-form-urlencoded |bad%ZZ=1
              assert= true $ .err? $ decode-form-urlencoded |title=trunc%E4%B8
            :tags $ #{} :unit
        'dispatch-request $ %{} 'CodeEntry
          :doc "|Pure HTTP router, form-urlencoded decoder, PRG redirect, 422 XSS-safe re-renderer, and mixed content dispatcher."
          :code $ quote $ defn dispatch-request (raw-store req)
            let
                store $ ensure-store-seeded raw-store
                parsed $ split-raw-path $ :path req
                route $ match-route $ :path parsed
                method $ method-name $ :method req
              match route
                (:index)
                  if (= method |GET)
                    handle-index store $ :raw-query parsed
                    ResponsePlan :response (method-not-allowed-response method |GET) :next-store None
                (:submit)
                  if (= method |POST) (handle-submit store req)
                    ResponsePlan :response (method-not-allowed-response method |POST) :next-store None
                (:style-css)
                  if (= method |GET)
                    ResponsePlan :response
                      text-response 200 "|text/css; charset=utf-8" $ style-css-text
                      , :next-store $ Some store
                    ResponsePlan :response (method-not-allowed-response method |GET) :next-store None
                (:api-notes)
                  if (= method |GET)
                    ResponsePlan :response
                      text-response 200 "|application/json; charset=utf-8" $ notes-json-text store
                      , :next-store $ Some store
                    ResponsePlan :response (method-not-allowed-response method |GET) :next-store None
                (:not-found)
                  let
                      display-path $ match
                        percent-decode-utf8 $ :path parsed
                        (:ok p) p
                        (:err _m) (:path parsed)
                      body $ render-simple-error-page 404 "|Not Found" $ str "|Route not found: " display-path
                    ResponsePlan :response (text-response 404 "|text/html; charset=utf-8" body) :next-store None
          :examples $ []
          :schema $ quote $ Fn SsrStore HttpRequest (-> ResponsePlan)
          :tests $ [] $ %{} 'TestEntry (:name |handles-prg-422-xss-mixed-content-and-405-404)
            :code $ quote $ let
                empty-hdrs $ assert-type ([]) (List HttpHeader)
                init-store $ SsrStore :seeded false :next-id 1 :notes $ assert-type ([]) (List NoteItem)
                get-home $ HttpRequest :method (HttpMethod :get) :path |/ :headers empty-hdrs :body $ HttpBody :empty
                p1 $ dispatch-request init-store get-home
                s1 $ .unwrap-or (:next-store p1) init-store
                bad-ct $ HttpRequest :method (HttpMethod :post) :path |/submit :headers
                  [] $ HttpHeader :name |Content-Type :value |application/x-www-form-urlencoded-extra
                  , :body $ HttpBody :text |title=hi&author=Alice&body=ok
                p-bad-ct $ dispatch-request s1 bad-ct
                bad-pct $ HttpRequest :method (HttpMethod :post) :path |/submit :headers
                  [] $ HttpHeader :name |Content-Type :value |application/x-www-form-urlencoded
                  , :body $ HttpBody :text "|title=%3Cscript%3Ealert(1)%3C%2Fscript%3E&author=%22bob%22&body=bad%ZZ"
                p-bad-pct $ dispatch-request s1 bad-pct
                xss-missing $ HttpRequest :method (HttpMethod :post) :path |/submit :headers
                  [] $ HttpHeader :name |Content-Type :value "|Application/x-www-form-urlencoded; charset=utf-8"
                  , :body $ HttpBody :text "|title=%3Cscript%3Ealert(1)%3C%2Fscript%3E&author=&body=%3C%2Ftextarea%3E%3Cscript%3Ealert(2)%3C%2Fscript%3E&tag=%3Cimg+src%3Dx%3E&tag=safe"
                p-xss $ dispatch-request s1 xss-missing
                oversized-title $ join-string (repeat |x 121) |
                oversized-post $ HttpRequest :method (HttpMethod :post) :path |/submit :headers
                  [] $ HttpHeader :name |Content-Type :value |application/x-www-form-urlencoded
                  , :body $ HttpBody :text (str |title= oversized-title |&author=%22alice%22&body=ok)
                p-over $ dispatch-request s1 oversized-post
                valid-post $ HttpRequest :method (HttpMethod :post) :path |/submit :headers
                  [] $ HttpHeader :name |Content-Type :value |application/x-www-form-urlencoded
                  , :body $ HttpBody :text |title=PRG+%E7%AC%94%E8%AE%B0+%26+%3Csafe%3E&author=Alice&body=Hello+World%2B1&tag=wasi&tag=ssr
                p-ok $ dispatch-request s1 valid-post
                s2 $ .unwrap-or (:next-store p-ok) s1
              assert= 200 $ :status $ :response p1
              assert= 422 $ :status $ :response p-bad-ct
              assert= 422 $ :status $ :response p-bad-pct
              match
                :body $ :response p-bad-pct
                (:text html)
                  do
                    assert= false $ .includes? html |<script>
                    assert= true $ .includes? html "|&lt;script&gt;alert(1)&lt;/script&gt;"
                _ $ raise "|expected HTML text body"
              assert= 422 $ :status $ :response p-xss
              match
                :body $ :response p-xss
                (:text html)
                  do
                    assert= false $ .includes? html |<script>
                    assert= false $ .includes? html "|<img src=x>"
                    assert= false $ .includes? html |</textarea><script>
                    assert= true $ .includes? html "|value=\"&lt;script&gt;alert(1)&lt;/script&gt;\""
                    assert= true $ .includes? html "|&lt;/textarea&gt;&lt;script&gt;alert(2)&lt;/script&gt;"
                    assert= true $ .includes? html "|&lt;img src=x&gt;"
                _ $ raise "|expected HTML text body"
              assert= 422 $ :status $ :response p-over
              match
                :body $ :response p-over
                (:text html)
                  do
                    assert= true $ .includes? html |&quot;alice&quot;
                    assert= true $ .includes? html "|at most 120 characters"
                _ $ raise "|expected HTML text body"
              assert= 303 $ :status $ :response p-ok
              let
                  loc $ .unwrap-or
                    find-header
                      :headers $ :response p-ok
                      , |location
                    , |
                assert= true $ starts-with? loc |/?status=created&id=3&flash=
                let
                    follow-req $ HttpRequest :method (HttpMethod :get) :path loc :headers empty-hdrs :body $ HttpBody :empty
                    p-follow $ dispatch-request s2 follow-req
                  assert= 200 $ :status $ :response p-follow
                  match
                    :body $ :response p-follow
                    (:text html)
                      do
                        assert= false $ .includes? html |<safe>
                        assert= true $ .includes? html "|PRG 笔记 &amp; &lt;safe&gt;"
                        assert= true $ .includes? html "|Hello World+1"
                    _ $ raise "|expected HTML text body"
              let
                  css-req $ HttpRequest :method (HttpMethod :get) :path |/assets/style.css :headers empty-hdrs :body $ HttpBody :empty
                  p-css $ dispatch-request s2 css-req
                  api-req $ HttpRequest :method (HttpMethod :get) :path |/api/notes :headers empty-hdrs :body $ HttpBody :empty
                  p-api $ dispatch-request s2 api-req
                  mna-req $ HttpRequest :method (HttpMethod :get) :path |/submit :headers empty-hdrs :body $ HttpBody :empty
                  p-mna $ dispatch-request s2 mna-req
                  nf-req $ HttpRequest :method (HttpMethod :get) :path |/%3Cscript%3E :headers empty-hdrs :body $ HttpBody :empty
                  p-nf $ dispatch-request s2 nf-req
                assert= 200 $ :status $ :response p-css
                assert= "|text/css; charset=utf-8" $ .unwrap-or
                  find-header
                    :headers $ :response p-css
                    , |content-type
                  , |
                assert= 200 $ :status $ :response p-api
                assert= "|application/json; charset=utf-8" $ .unwrap-or
                  find-header
                    :headers $ :response p-api
                    , |content-type
                  , |
                assert= 405 $ :status $ :response p-mna
                assert= |POST $ .unwrap-or
                  find-header
                    :headers $ :response p-mna
                    , |allow
                  , |
                assert= 404 $ :status $ :response p-nf
                match
                  :body $ :response p-nf
                  (:text html)
                    assert= false $ .includes? html |<script>
                  _ $ raise "|expected HTML text body"
            :tags $ #{} :unit
        'empty-form-values $ %{} 'CodeEntry
          :doc "|Construct an empty FormValues record for initial GET / rendering."
          :code $ quote $ defn empty-form-values ()
            let
                empty-strs $ assert-type ([]) (List String)
              FormValues :title | :author | :body | :tags-csv | :repeated-tags empty-strs :tags empty-strs
          :examples $ []
          :schema $ quote $ Fn (-> FormValues)
        'ensure-store-seeded $ %{} 'CodeEntry
          :doc "|Lazily populate SsrStore with initial English and UTF-8 notes on first request."
          :code $ quote $ defn ensure-store-seeded (store)
            if (:seeded store) store $ let
                n1 $ NoteItem :id 1 :title "|Welcome to WASI SSR" :author |System :body "|Rendered on WASI 0.2.12 with strict text & attribute XSS escaping." :tags $ [] |wasi |ssr
                n2 $ NoteItem :id 2 :title "|中文表单与 UTF-8 支持" :author "|测试用户" :body "|支持多字节 UTF-8、application/x-www-form-urlencoded 解码与 PRG 303 重定向。" :tags $ [] |utf8 |prg
              SsrStore :seeded true :next-id 3 :notes $ [] n1 n2
          :examples $ []
          :schema $ quote $ Fn SsrStore (-> SsrStore)
        'escape-html $ %{} 'CodeEntry
          :doc "|Strictly escape &, <, >, \", and ' for safe HTML text content in a single pass."
          :code $ quote $ defn escape-html (s)
            let
                empty-acc $ assert-type ([]) (List String)
              escape-html-loop s 0 (&str:count s) empty-acc
          :examples $ []
          :schema $ quote $ Fn String (-> String)
          :tests $ [] $ %{} 'TestEntry
            :name |escapes-all-five-xss-characters-without-double-escaping
            :code $ quote $ do
              assert= | $ escape-html |
              assert= "|&lt;script&gt;alert(&quot;xss&quot; &amp; &#39;sq&#39;)&lt;/script&gt;" $ escape-html "|<script>alert(\"xss\" & 'sq')</script>"
              assert= "|&amp;lt;already&amp;gt; 中文 🚀" $ escape-html "|&lt;already&gt; 中文 🚀"
            :tags $ #{} :unit
        'escape-html-attr $ %{} 'CodeEntry
          :doc "|Strictly escape &, <, >, \", and ' for safe single- or double-quoted HTML attribute values."
          :code $ quote $ defn escape-html-attr (s) (escape-html s)
          :examples $ []
          :schema $ quote $ Fn String (-> String)
          :tests $ [] $ %{} 'TestEntry (:name |neutralizes-attribute-breakout-quotes-and-tags)
            :code $ quote $ do
              assert= "|&quot; onfocus=&quot;alert(1)&quot; x=&#39;y&#39; &lt;b&gt;&amp;" $ escape-html-attr "|\" onfocus=\"alert(1)\" x='y' <b>&"
            :tags $ #{} :unit
        'escape-html-loop $ %{} 'CodeEntry
          :doc "|Single-pass scalar loop escaping HTML special characters."
          :code $ quote $ defn escape-html-loop (s idx total acc)
            if (>= idx total) (join-string acc |)
              match (&str:nth s idx)
                (:none) (join-string acc |)
                (:some ch)
                  let
                      dq $ char-from-code 34
                      sq $ char-from-code 39
                      esc $ cond
                          = ch |&
                          , |&amp;
                        (= ch |<) |&lt;
                        (= ch |>) |&gt;
                        (= ch dq) |&quot;
                        (= ch sq) |&#39;
                        true ch
                    recur s (&+ idx 1) total $ append acc esc
          :examples $ []
          :schema $ quote $ Fn String Number Number (List String) (-> String)
        'extract-form-values $ %{} 'CodeEntry
          :doc "|Extract preserved FormValues from decoded form fields, preserving CSV and repeated tag controls separately."
          :code $ quote $ defn extract-form-values (fields)
            let
                repeated $ form-all fields |tag
                tags-csv $ form-first fields |tags
                tags $ parse-tags-from-fields fields
              FormValues :title (form-first fields |title) :author (form-first fields |author) :body (form-first fields |body) :tags-csv tags-csv :repeated-tags repeated :tags tags
          :examples $ []
          :schema $ quote $ Fn
            Map String $ List String
            -> FormValues
        'find-header $ %{} 'CodeEntry
          :doc "|Find the first header value matching target-name case-insensitively."
          :code $ quote $ defn find-header (headers target-name)
            find-header-at headers (ascii-to-lower target-name) 0
          :examples $ []
          :schema $ quote $ Fn (List HttpHeader) String
            -> $ Option String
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
        'form-all $ %{} 'CodeEntry
          :doc "|Return all decoded values for a form key (supporting repeated multi-value keys)."
          :code $ quote $ defn form-all (fields key)
            match (.get fields key)
              (:none)
                assert-type ([]) (List String)
              (:some xs) xs
          :examples $ []
          :schema $ quote $ Fn
            Map String $ List String
            , String
              -> $ List String
        'form-first $ %{} 'CodeEntry
          :doc "|Return the first decoded value for a form key or empty string when absent."
          :code $ quote $ defn form-first (fields key)
            let
                xs $ form-all fields key
              if (empty? xs) | $ &list:nth xs 0
          :examples $ []
          :schema $ quote $ Fn
            Map String $ List String
            , String (-> String)
        'format-pct-byte $ %{} 'CodeEntry (:doc "|Encode a byte 0..255 as uppercase %XX.")
          :code $ quote $ defn format-pct-byte (b)
            str |%
              hex-nibble $ bit-shr (bit-and b 240) 4
              hex-nibble $ bit-and b 15
          :examples $ []
          :schema $ quote $ Fn Number (-> String)
        'handle-index $ %{} 'CodeEntry
          :doc "|Handle GET / with query-string parsing, optional flash/status/tag filter, and escaped HTML rendering."
          :code $ quote $ defn handle-index (store raw-query)
            match (decode-form-urlencoded raw-query)
              (:err msg)
                let
                    body $ render-simple-error-page 400 "|Bad Request" $ str "|Invalid query string: " msg
                  ResponsePlan :response (text-response 400 "|text/html; charset=utf-8" body) :next-store None
              (:ok qfields)
                let
                    flash-raw $ form-first qfields |flash
                    status-raw $ form-first qfields |status
                    tag-raw $ trim $ form-first qfields |tag
                    flash-opt $ if (.blank? flash-raw) None $ Some flash-raw
                    status-opt $ if (.blank? status-raw) None $ Some status-raw
                    tag-opt $ if (.blank? tag-raw) None $ Some tag-raw
                    empty-errs $ assert-type ([]) (List String)
                    html $ render-page store flash-opt status-opt tag-opt empty-errs $ empty-form-values
                  ResponsePlan :response (text-response 200 "|text/html; charset=utf-8" html) :next-store $ Some store
          :examples $ []
          :schema $ quote $ Fn SsrStore String (-> ResponsePlan)
        'handle-submit $ %{} 'CodeEntry
          :doc "|Handle POST /submit form validation, 422 XSS-escaped re-rendering, or 303 PRG redirect."
          :code $ quote $ defn handle-submit (store req)
            let
                ct-opt $ find-header (:headers req) |content-type
                ct-ok? $ match ct-opt
                  (:none) false
                  (:some ct) (is-form-urlencoded-content-type? ct)
              if (not ct-ok?)
                let
                    err-msg $ match ct-opt
                      (:none) "|Missing Content-Type header; expected application/x-www-form-urlencoded"
                      (:some ct) (str "|Unsupported Content-Type '" ct "|'; expected application/x-www-form-urlencoded")
                    html $ render-page store None None None ([] err-msg) (empty-form-values)
                  ResponsePlan :response (text-response 422 "|text/html; charset=utf-8" html) :next-store None
                match (:body req)
                  (:empty)
                    let
                        html $ render-page store None None None
                          [] "|Request body is empty; title, author, and body are required"
                          empty-form-values
                      ResponsePlan :response (text-response 422 "|text/html; charset=utf-8" html) :next-store None
                  (:bytes _buf)
                    let
                        html $ render-page store None None None ([] "|Request body must be valid UTF-8 form data") (empty-form-values)
                      ResponsePlan :response (text-response 422 "|text/html; charset=utf-8" html) :next-store None
                  (:text text)
                    let
                        nbytes $ &str:utf8-byte-count text
                      if (> nbytes 16384)
                        let
                            err-msg $ str "|Request body exceeds 16384 byte limit (" nbytes "| bytes)"
                            html $ render-page store None None None ([] err-msg) (empty-form-values)
                          ResponsePlan :response (text-response 422 "|text/html; charset=utf-8" html) :next-store None
                        let
                            outcome $ decode-form-tolerant text
                            fields $ :fields outcome
                            decode-errs $ :errors outcome
                            preserved $ extract-form-values fields
                          match (validate-form-fields preserved)
                            (:invalid val-errs _v)
                              let
                                  all-errs $ &list:concat decode-errs val-errs
                                  html $ render-page store None None None all-errs preserved
                                ResponsePlan :response (text-response 422 "|text/html; charset=utf-8" html) :next-store None
                            (:valid draft)
                              if
                                not $ empty? decode-errs
                                let
                                    html $ render-page store None None None decode-errs preserved
                                  ResponsePlan :response (text-response 422 "|text/html; charset=utf-8" html) :next-store None
                                let
                                    new-id $ :next-id store
                                    item $ NoteItem :id new-id :title (:title draft) :author (:author draft) :body (:body draft) :tags $ :tags draft
                                    next-store $ SsrStore :seeded true :next-id (&+ new-id 1) :notes $ append (:notes store) item
                                    flash-msg $ str "|Created note: " $ :title item
                                    loc $ str |/?status=created&id= new-id |&flash= $ percent-encode-utf8 flash-msg
                                    resp $ HttpResponse :status 303 :headers
                                      [] $ HttpHeader :name |location :value loc
                                      , :body $ HttpBody :empty
                                  ResponsePlan :response resp :next-store $ Some next-store
          :examples $ []
          :schema $ quote $ Fn SsrStore HttpRequest (-> ResponsePlan)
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
        'hex-nibble $ %{} 'CodeEntry
          :doc "|Format a nibble 0..15 as an uppercase hexadecimal character."
          :code $ quote $ defn hex-nibble (n)
            if (< n 10)
              char-from-code $ &+ 48 n
              char-from-code $ &+ 55 n
          :examples $ []
          :schema $ quote $ Fn Number (-> String)
        'html-el $ %{} 'CodeEntry
          :doc "|Render an HTML element with strictly escaped attributes and pre-rendered child HTML strings."
          :code $ quote $ defn html-el (tag attrs children)
            str |< tag (render-html-attrs attrs) |> (join-string children |) |</ tag |>
          :examples $ []
          :schema $ quote $ Fn String (List HtmlAttr) (List String) (-> String)
        'html-text-el $ %{} 'CodeEntry
          :doc "|Render an HTML element whose attributes and text content are both strictly XSS-escaped."
          :code $ quote $ defn html-text-el (tag attrs raw-text)
            str |< tag (render-html-attrs attrs) |> (escape-html raw-text) |</ tag |>
          :examples $ []
          :schema $ quote $ Fn String (List HtmlAttr) String (-> String)
        'html-void $ %{} 'CodeEntry
          :doc "|Render a void HTML element (e.g. input, link, meta) with strictly escaped attributes."
          :code $ quote $ defn html-void (tag attrs)
            str |< tag (render-html-attrs attrs) |>
          :examples $ []
          :schema $ quote $ Fn String (List HtmlAttr) (-> String)
        'is-form-urlencoded-content-type? $ %{} 'CodeEntry
          :doc "|Match complete media type application/x-www-form-urlencoded before any parameter delimiter."
          :code $ quote $ defn is-form-urlencoded-content-type? (ct)
            let
                semi-idx $ &str:find-index ct |;
                media-raw $ if (< semi-idx 0) ct $ &str:slice ct 0 semi-idx
                media $ trim $ ascii-to-lower media-raw
              = media |application/x-www-form-urlencoded
          :examples $ []
          :schema $ quote $ Fn String (-> Bool)
          :tests $ [] $ %{} 'TestEntry (:name |matches-complete-media-type-case-insensitively)
            :code $ quote $ do
              assert= true $ is-form-urlencoded-content-type? |application/x-www-form-urlencoded
              assert= true $ is-form-urlencoded-content-type? "| Application/x-www-form-urlencoded ; charset=utf-8"
              assert= false $ is-form-urlencoded-content-type? |application/x-www-form-urlencoded-extra
              assert= false $ is-form-urlencoded-content-type? |application/json
            :tags $ #{} :unit
        'is-unreserved-ascii? $ %{} 'CodeEntry
          :doc "|Return true if Unicode scalar code is RFC 3986 unreserved ASCII."
          :code $ quote $ defn is-unreserved-ascii? (cp)
            or
              and (>= cp 65) (<= cp 90)
              and (>= cp 97) (<= cp 122)
              and (>= cp 48) (<= cp 57)
              = cp 45
              = cp 46
              = cp 95
              = cp 126
          :examples $ []
          :schema $ quote $ Fn Number (-> Bool)
        'list-contains-str? $ %{} 'CodeEntry
          :doc "|Return true if List<String> contains target starting from idx."
          :code $ quote $ defn list-contains-str? (xs target idx)
            if
              >= idx $ count xs
              , false $ if
                = (&list:nth xs idx) target
                , true $ recur xs target (&+ idx 1)
          :examples $ []
          :schema $ quote $ Fn (List String) String Number (-> Bool)
        'map-append-field $ %{} 'CodeEntry
          :doc "|Append a decoded field value to key's List<String> in a form field map."
          :code $ quote $ defn map-append-field (fields key val)
            let
                existing $ form-all fields key
              assoc fields key $ append existing val
          :examples $ []
          :schema $ quote $ Fn
            Map String $ List String
            , String String
              -> $ Map String $ List String
        'match-route $ %{} 'CodeEntry
          :doc "|Match normalized HTTP path (after query stripping) against SSR routes."
          :code $ quote $ defn match-route (path)
            cond
                or (= path |/) (= path |)
                SsrRoute :index
              (= path |/submit) (SsrRoute :submit)
              (= path |/assets/style.css) (SsrRoute :style-css)
              (= path |/api/notes) (SsrRoute :api-notes)
              true $ SsrRoute :not-found
          :examples $ []
          :schema $ quote $ Fn String (-> SsrRoute)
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
        'method-not-allowed-response $ %{} 'CodeEntry
          :doc "|Construct 405 Method Not Allowed HTML response with Allow header."
          :code $ quote $ defn method-not-allowed-response (method allow-hdr)
            let
                body $ render-simple-error-page 405 "|Method Not Allowed" $ str "|Method " method "| is not allowed. Allowed: " allow-hdr
                hdrs $ [] (HttpHeader :name |content-type :value "|text/html; charset=utf-8") (HttpHeader :name |allow :value allow-hdr)
              HttpResponse :status 405 :headers hdrs :body $ HttpBody :text body
          :examples $ []
          :schema $ quote $ Fn String String (-> HttpResponse)
        'note->json-value $ %{} 'CodeEntry (:doc "|Encode a NoteItem as closed JsonValue.")
          :code $ quote $ defn note->json-value (note)
            let
                tag-vals $ map (:tags note)
                  fn (t) (JsonValue :string t)
              JsonValue :object $ {}
                |id $ JsonValue :number $ :id note
                |title $ JsonValue :string $ :title note
                |author $ JsonValue :string $ :author note
                |body $ JsonValue :string $ :body note
                |tags $ JsonValue :array tag-vals
          :examples $ []
          :schema $ quote $ Fn NoteItem (-> JsonValue)
        'notes-json-text $ %{} 'CodeEntry (:doc "|Serialize SsrStore notes as JSON payload.")
          :code $ quote $ defn notes-json-text (store)
            let
                items $ map (:notes store) note->json-value
              .to-json $ JsonValue :object $ {}
                |ok $ JsonValue :bool true
                |service $ JsonValue :string |wasi-http-ssr
                |count $ JsonValue :number $ count items
                |notes $ JsonValue :array items
          :examples $ []
          :schema $ quote $ Fn SsrStore (-> String)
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
        'parse-tags-csv-loop $ %{} 'CodeEntry
          :doc "|Split comma-separated 'tags' inputs and append unique non-blank tags."
          :code $ quote $ defn parse-tags-csv-loop (entries idx total acc)
            if (>= idx total) acc $ let
                parts $ split (&list:nth entries idx) |,
                next-acc $ parse-tags-list-loop parts 0 (count parts) acc
              recur entries (&+ idx 1) total next-acc
          :examples $ []
          :schema $ quote $ Fn (List String) Number Number TagDedupAcc (-> TagDedupAcc)
        'parse-tags-from-fields $ %{} 'CodeEntry
          :doc "|Merge repeated 'tag' fields and comma-separated 'tags' field into deduplicated List<String>."
          :code $ quote $ defn parse-tags-from-fields (fields)
            let
                repeated $ form-all fields |tag
                csv-entries $ form-all fields |tags
                empty-seen $ assert-type (#{}) (Set String)
                empty-tags $ assert-type ([]) (List String)
                init-acc $ TagDedupAcc :seen empty-seen :tags empty-tags
                with-rep $ parse-tags-list-loop repeated 0 (count repeated) init-acc
                final-acc $ parse-tags-csv-loop csv-entries 0 (count csv-entries) with-rep
              :tags final-acc
          :examples $ []
          :schema $ quote $ Fn
            Map String $ List String
            -> $ List String
        'parse-tags-list-loop $ %{} 'CodeEntry
          :doc "|Append unique trimmed tags from a list of raw tag strings."
          :code $ quote $ defn parse-tags-list-loop (items idx total acc)
            if (>= idx total) acc $ recur items (&+ idx 1) total $ append-unique-tag acc (&list:nth items idx)
          :examples $ []
          :schema $ quote $ Fn (List String) Number Number TagDedupAcc (-> TagDedupAcc)
        'percent-decode-loop $ %{} 'CodeEntry
          :doc "|Decode URL query/form component characters, converting + to space and %XX UTF-8 runs."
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
                          empty-bytes $ assert-type ([]) (List Number)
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
                empty-acc $ assert-type ([]) (List String)
              percent-decode-loop raw 0 (&str:count raw) empty-acc
          :examples $ []
          :schema $ quote $ Fn String
            -> $ Result String String
        'percent-encode-loop $ %{} 'CodeEntry
          :doc "|Encode Unicode scalars into RFC 3986 percent-encoded UTF-8 segments."
          :code $ quote $ defn percent-encode-loop (s idx total acc)
            if (>= idx total) (join-string acc |)
              match (&str:nth s idx)
                (:none) (join-string acc |)
                (:some ch)
                  let
                      cp $ get-char-code ch
                      encoded $ cond
                          is-unreserved-ascii? cp
                          , ch
                        (< cp 128) (format-pct-byte cp)
                        (< cp 2048)
                          str
                            format-pct-byte $ bit-or 192 $ bit-shr cp 6
                            format-pct-byte $ bit-or 128 $ bit-and cp 63
                        (< cp 65536)
                          str
                            format-pct-byte $ bit-or 224 $ bit-shr cp 12
                            format-pct-byte $ bit-or 128 $ bit-and (bit-shr cp 6) 63
                            format-pct-byte $ bit-or 128 $ bit-and cp 63
                        true $ str
                          format-pct-byte $ bit-or 240 $ bit-shr cp 18
                          format-pct-byte $ bit-or 128 $ bit-and (bit-shr cp 12) 63
                          format-pct-byte $ bit-or 128 $ bit-and (bit-shr cp 6) 63
                          format-pct-byte $ bit-or 128 $ bit-and cp 63
                    recur s (&+ idx 1) total $ append acc encoded
          :examples $ []
          :schema $ quote $ Fn String Number Number (List String) (-> String)
        'percent-encode-utf8 $ %{} 'CodeEntry
          :doc "|Percent-encode a UTF-8 String for URL query strings and HTTP Location headers."
          :code $ quote $ defn percent-encode-utf8 (s)
            let
                empty-acc $ assert-type ([]) (List String)
              percent-encode-loop s 0 (&str:count s) empty-acc
          :examples $ []
          :schema $ quote $ Fn String (-> String)
          :tests $ [] $ %{} 'TestEntry (:name |roundtrips-ascii-symbols-chinese-and-emoji)
            :code $ quote $ let
                sample "|Created note: <script> & \"中文\" 🚀+100%"
                enc $ percent-encode-utf8 sample
              assert= |Created%20note%3A%20%3Cscript%3E%20%26%20%22%E4%B8%AD%E6%96%87%22%20%F0%9F%9A%80%2B100%25 enc
              assert= (Result :ok sample) (percent-decode-utf8 enc)
            :tags $ #{} :unit
        'render-error-banner $ %{} 'CodeEntry
          :doc "|Render validation error alert list with strictly escaped error messages."
          :code $ quote $ defn render-error-banner (errors)
            if (empty? errors) | $ let
                items $ map errors $ fn (msg)
                  html-text-el |li
                    assert-type ([]) (List HtmlAttr)
                    , msg
                heading $ html-text-el |strong
                  assert-type ([]) (List HtmlAttr)
                  , "|Please fix the following errors:"
                list-html $ html-el |ul
                  assert-type ([]) (List HtmlAttr)
                  , items
              html-el |div
                [] (HtmlAttr :name |class :value |errors) (HtmlAttr :name |role :value |alert)
                [] heading list-html
          :examples $ []
          :schema $ quote $ Fn (List String) (-> String)
        'render-flash-banner $ %{} 'CodeEntry
          :doc "|Render optional flash status banner from query params with strictly escaped text and attributes."
          :code $ quote $ defn render-flash-banner (flash-opt status-opt)
            match flash-opt
              (:none) |
              (:some msg)
                let
                    status-val $ .unwrap-or status-opt |info
                  html-text-el |div
                    [] (HtmlAttr :name |class :value |flash) (HtmlAttr :name |role :value |status) (HtmlAttr :name |data-status :value status-val)
                    , msg
          :examples $ []
          :schema $ quote $ Fn (Option String) (Option String) (-> String)
        'render-form-section $ %{} 'CodeEntry
          :doc "|Render HTML note submission form preserving and strictly XSS-escaping previous input values."
          :code $ quote $ defn render-form-section (vals)
            let
                empty-attrs $ assert-type ([]) (List HtmlAttr)
                title-label $ html-text-el |label
                  [] $ HtmlAttr :name |for :value |title
                  , |Title
                title-input $ html-void |input $ [] (HtmlAttr :name |id :value |title) (HtmlAttr :name |name :value |title) (HtmlAttr :name |type :value |text)
                  HtmlAttr :name |value :value $ :title vals
                  HtmlAttr :name |placeholder :value "|Enter note title"
                author-label $ html-text-el |label
                  [] $ HtmlAttr :name |for :value |author
                  , |Author
                author-input $ html-void |input $ [] (HtmlAttr :name |id :value |author) (HtmlAttr :name |name :value |author) (HtmlAttr :name |type :value |text)
                  HtmlAttr :name |value :value $ :author vals
                  HtmlAttr :name |placeholder :value "|Your name"
                tags-label $ html-text-el |label
                  [] $ HtmlAttr :name |for :value |tags
                  , "|Tags (comma-separated)"
                tags-input $ html-void |input $ [] (HtmlAttr :name |id :value |tags) (HtmlAttr :name |name :value |tags) (HtmlAttr :name |type :value |text)
                  HtmlAttr :name |value :value $ :tags-csv vals
                  HtmlAttr :name |placeholder :value "|wasi, ssr"
                hidden-tag-inputs $ map (:repeated-tags vals)
                  fn (t)
                    html-void |input $ [] (HtmlAttr :name |type :value |hidden) (HtmlAttr :name |name :value |tag) (HtmlAttr :name |value :value t)
                body-label $ html-text-el |label
                  [] $ HtmlAttr :name |for :value |body
                  , |Body
                textarea-attrs $ [] (HtmlAttr :name |id :value |body) (HtmlAttr :name |name :value |body) (HtmlAttr :name |rows :value |4)
                body-textarea $ str |<textarea (render-html-attrs textarea-attrs) |> (char-from-code 10)
                  escape-html $ :body vals
                  , |</textarea>
                preview-tags $ if
                  empty? $ :tags vals
                  , | $ let
                      chips $ map (:tags vals)
                        fn (t)
                          html-text-el |span
                            [] $ HtmlAttr :name |class :value |tag
                            , t
                    html-el |div
                      [] $ HtmlAttr :name |class :value |preserved-tags
                      , chips
                tags-field-children $ &list:concat ([] tags-label tags-input) (append hidden-tag-inputs preview-tags)
                submit-btn $ html-text-el |button
                  [] $ HtmlAttr :name |type :value |submit
                  , "|Post Note"
              html-el |section
                [] $ HtmlAttr :name |class :value |composer
                [] (html-text-el |h2 empty-attrs "|New Note")
                  html-el |form
                    [] (HtmlAttr :name |method :value |POST) (HtmlAttr :name |action :value |/submit)
                    []
                      html-el |div
                        [] $ HtmlAttr :name |class :value |field
                        [] title-label title-input
                      html-el |div
                        [] $ HtmlAttr :name |class :value |field
                        [] author-label author-input
                      html-el |div
                        [] $ HtmlAttr :name |class :value |field
                        , tags-field-children
                      html-el |div
                        [] $ HtmlAttr :name |class :value |field
                        [] body-label body-textarea
                      , submit-btn
          :examples $ []
          :schema $ quote $ Fn FormValues (-> String)
        'render-html-attrs $ %{} 'CodeEntry
          :doc "|Render a list of HtmlAttr into attribute string with strictly escaped values."
          :code $ quote $ defn render-html-attrs (attrs)
            let
                empty-acc $ assert-type ([]) (List String)
              render-html-attrs-loop attrs 0 (count attrs) empty-acc
          :examples $ []
          :schema $ quote $ Fn (List HtmlAttr) (-> String)
        'render-html-attrs-loop $ %{} 'CodeEntry
          :doc "|Recursive loop formatting HtmlAttr entries with double-quoted escaped values."
          :code $ quote $ defn render-html-attrs-loop (attrs idx total acc)
            if (>= idx total) (join-string acc |)
              let
                  attr $ &list:nth attrs idx
                  dq $ char-from-code 34
                  piece $ str "| " (:name attr) |= dq
                    escape-html-attr $ :value attr
                    , dq
                recur attrs (&+ idx 1) total $ append acc piece
          :examples $ []
          :schema $ quote $ Fn (List HtmlAttr) Number Number (List String) (-> String)
        'render-note-card $ %{} 'CodeEntry
          :doc "|Render one NoteItem as an HTML article with strictly escaped title, author, body, and tags."
          :code $ quote $ defn render-note-card (note)
            let
                empty-attrs $ assert-type ([]) (List HtmlAttr)
                tag-els $ map (:tags note)
                  fn (t)
                    html-el |a
                      [] (HtmlAttr :name |class :value |tag)
                        HtmlAttr :name |href :value $ str |/?tag= $ percent-encode-utf8 t
                      [] $ escape-html t
                meta-el $ html-el |p
                  [] $ HtmlAttr :name |class :value |meta
                  []
                    html-text-el |span empty-attrs $ str "|By " $ :author note
                    html-text-el |span
                      [] $ HtmlAttr :name |class :value |note-id
                      str "| #" $ :id note
              html-el |article
                [] (HtmlAttr :name |class :value |note-card)
                  HtmlAttr :name |data-note-id :value $ str $ :id note
                []
                  html-text-el |h3 empty-attrs $ :title note
                  , meta-el
                    html-text-el |p
                      [] $ HtmlAttr :name |class :value |note-body
                      :body note
                    html-el |div
                      [] $ HtmlAttr :name |class :value |tags
                      , tag-els
          :examples $ []
          :schema $ quote $ Fn NoteItem (-> String)
        'render-page $ %{} 'CodeEntry
          :doc "|Render complete SSR HTML document with flash banner, validation errors, form, and notes list."
          :code $ quote $ defn render-page (store flash-opt status-opt filter-tag-opt errors form-vals)
            let
                empty-attrs $ assert-type ([]) (List HtmlAttr)
                all-notes $ :notes store
                visible-notes $ match filter-tag-opt
                  (:none) all-notes
                  (:some t)
                    filter all-notes $ fn (n)
                      list-contains-str? (:tags n) t 0
                cards $ map visible-notes render-note-card
                notes-content $ if (empty? cards)
                  [] $ html-text-el |p
                    [] $ HtmlAttr :name |class :value |empty
                    , "|No matching notes."
                  , cards
                filter-banner $ match filter-tag-opt
                  (:none) |
                  (:some t)
                    html-el |p
                      [] $ HtmlAttr :name |class :value |filter-info
                      []
                        html-text-el |span empty-attrs $ str "|Filtered by tag: " t "| "
                        html-text-el |a
                          [] $ HtmlAttr :name |href :value |/
                          , "|Clear filter"
                head-el $ html-el |head empty-attrs $ []
                  html-void |meta $ [] $ HtmlAttr :name |charset :value |utf-8
                  html-text-el |title empty-attrs "|WASI HTTP SSR Notes"
                  html-void |link $ [] (HtmlAttr :name |rel :value |stylesheet) (HtmlAttr :name |href :value |/assets/style.css)
                header-el $ html-el |header empty-attrs $ [] (html-text-el |h1 empty-attrs "|WASI HTTP SSR Notes")
                  html-el |nav empty-attrs $ []
                    html-text-el |a
                      [] $ HtmlAttr :name |href :value |/
                      , |Home
                    , "| · " $ html-text-el |a
                      [] $ HtmlAttr :name |href :value |/api/notes
                      , "|JSON API"
                notes-section $ html-el |section
                  [] $ HtmlAttr :name |class :value |notes
                  &list:concat
                    []
                      html-text-el |h2 empty-attrs $ str "|Notes (" (count visible-notes) "|)"
                      , filter-banner
                    , notes-content
                main-el $ html-el |main
                  [] $ HtmlAttr :name |class :value |container
                  [] header-el (render-flash-banner flash-opt status-opt) (render-error-banner errors) (render-form-section form-vals) notes-section
                body-el $ html-el |body empty-attrs $ [] main-el
              str "|<!DOCTYPE html>" $ html-el |html
                [] $ HtmlAttr :name |lang :value |en
                [] head-el body-el
          :examples $ []
          :schema $ quote $ Fn SsrStore (Option String) (Option String) (Option String) (List String) FormValues (-> String)
        'render-simple-error-page $ %{} 'CodeEntry
          :doc "|Render a minimal XSS-safe HTML error page for 400, 404, and 405 responses."
          :code $ quote $ defn render-simple-error-page (status title message)
            let
                empty-attrs $ assert-type ([]) (List HtmlAttr)
                head-el $ html-el |head empty-attrs $ []
                  html-void |meta $ [] $ HtmlAttr :name |charset :value |utf-8
                  html-text-el |title empty-attrs $ str status "| " title
                  html-void |link $ [] (HtmlAttr :name |rel :value |stylesheet) (HtmlAttr :name |href :value |/assets/style.css)
                body-el $ html-el |body empty-attrs $ []
                  html-el |main
                    [] $ HtmlAttr :name |class :value |container
                    []
                      html-text-el |h1 empty-attrs $ str status "| " title
                      html-text-el |p empty-attrs message
                      html-text-el |a
                        [] $ HtmlAttr :name |href :value |/
                        , "|Back to Home"
              str "|<!DOCTYPE html>" $ html-el |html
                [] $ HtmlAttr :name |lang :value |en
                [] head-el body-el
          :examples $ []
          :schema $ quote $ Fn Number String String (-> String)
        'split-raw-path $ %{} 'CodeEntry
          :doc "|Split HTTP path-with-query into path without query string and raw query string."
          :code $ quote $ defn split-raw-path (raw-path)
            let
                q-idx $ &str:find-index raw-path |?
                path-part $ if (< q-idx 0) raw-path $ &str:slice raw-path 0 q-idx
                query-part $ if (< q-idx 0) | $ &str:slice raw-path (&+ q-idx 1)
              ParsedPath :path path-part :raw-query query-part
          :examples $ []
          :schema $ quote $ Fn String (-> ParsedPath)
          :tests $ [] $ %{} 'TestEntry (:name |strips-query-string-from-routes)
            :code $ quote $ do
              assert= (ParsedPath :path |/ :raw-query |flash=ok&tag=wasi) (split-raw-path |/?flash=ok&tag=wasi)
              assert= (ParsedPath :path |/assets/style.css :raw-query |v=1) (split-raw-path |/assets/style.css?v=1)
              assert= (ParsedPath :path |/submit :raw-query |) (split-raw-path |/submit)
            :tags $ #{} :unit
        'style-css-text $ %{} 'CodeEntry
          :doc "|Return static CSS stylesheet served at GET /assets/style.css."
          :code $ quote $ defn style-css-text ()
            let
                nl $ char-from-code 10
              join-string
                [] "|:root { color-scheme: light; font-family: system-ui, -apple-system, sans-serif; }" "|body { margin: 0; background: #f6f7f9; color: #1f2937; }" "|.container { max-width: 760px; margin: 2rem auto; padding: 1.5rem; background: #ffffff; border-radius: 10px; box-shadow: 0 2px 10px rgba(0,0,0,0.06); }" "|.flash { padding: 0.75rem 1rem; margin: 1rem 0; background: #ecfdf5; border: 1px solid #6ee7b7; border-radius: 6px; }" "|.errors { padding: 0.75rem 1rem; margin: 1rem 0; background: #fef2f2; border: 1px solid #fca5a5; color: #991b1b; border-radius: 6px; }" "|.field { margin-bottom: 0.75rem; display: flex; flex-direction: column; gap: 0.25rem; }" "|.field input, .field textarea { padding: 0.5rem; border: 1px solid #d1d5db; border-radius: 6px; font: inherit; }" "|.note-card { padding: 1rem; margin-top: 0.75rem; border: 1px solid #e5e7eb; border-radius: 8px; }" "|.tag { display: inline-block; margin-right: 0.4rem; padding: 0.15rem 0.5rem; background: #eef2ff; color: #3730a3; border-radius: 999px; font-size: 0.85rem; text-decoration: none; }"
                , nl
          :examples $ []
          :schema $ quote $ Fn (-> String)
        'text-response $ %{} 'CodeEntry
          :doc "|Construct an HTTP response with Content-Type header and UTF-8 text body."
          :code $ quote $ defn text-response (status content-type body-text)
            let
                hdrs $ [] $ HttpHeader :name |content-type :value content-type
              HttpResponse :status status :headers hdrs :body $ HttpBody :text body-text
          :examples $ []
          :schema $ quote $ Fn Number String String (-> HttpResponse)
        'utf8-bytes->string $ %{} 'CodeEntry
          :doc "|Decode a list of byte values (0..255) into a strict RFC 3629 UTF-8 String."
          :code $ quote $ defn utf8-bytes->string (bytes)
            let
                empty-acc $ assert-type ([]) (List String)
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
        'validate-form-fields $ %{} 'CodeEntry
          :doc "|Validate required and bounded fields from extracted FormValues, preserving values on error."
          :code $ quote $ defn validate-form-fields (preserved)
            let
                title $ trim $ :title preserved
                author $ trim $ :author preserved
                body $ trim $ :body preserved
                tags $ :tags preserved
                e0 $ assert-type ([]) (List String)
                e1 $ cond
                    .blank? title
                    append e0 "|Title is required"
                  (> (&str:count title) 120)
                    append e0 "|Title must be at most 120 characters"
                  true e0
                e2 $ cond
                    .blank? author
                    append e1 "|Author is required"
                  (> (&str:count author) 60)
                    append e1 "|Author must be at most 60 characters"
                  true e1
                e3 $ cond
                    .blank? body
                    append e2 "|Body is required"
                  (> (&str:count body) 1000)
                    append e2 "|Body must be at most 1000 characters"
                  true e2
                e4 $ if
                  > (count tags) 8
                  append e3 "|At most 8 tags are allowed"
                  , e3
                e5 $ validate-tags-len-loop tags 0 (count tags) e4
              if (empty? e5)
                FormValidation :valid $ NoteDraft :title title :author author :body body :tags tags
                FormValidation :invalid e5 preserved
          :examples $ []
          :schema $ quote $ Fn FormValues (-> FormValidation)
          :tests $ [] $ %{} 'TestEntry (:name |validates-required-and-oversized-fields)
            :code $ quote $ do
              match
                validate-form-fields $ empty-form-values
                (:valid _d) (raise "|expected invalid on empty fields")
                (:invalid errs _v)
                  assert= 3 $ count errs
              let
                  long-title $ join-string (repeat |a 121) |
                  vals $ extract-form-values $ {}
                    |title $ [] long-title
                    |author $ [] |Alice
                    |body $ [] |ok
                match (validate-form-fields vals)
                  (:valid _d) (raise "|expected invalid on oversized title")
                  (:invalid errs out-vals)
                    do
                      assert= 1 $ count errs
                      assert= long-title $ :title out-vals
              let
                  long-t1 $ join-string (repeat |x 33) |
                  long-t2 $ join-string (repeat |y 34) |
                  vals2 $ extract-form-values $ {}
                    |title $ [] |ok
                    |author $ [] |Alice
                    |body $ [] |ok
                    |tag $ [] long-t1 long-t2
                match (validate-form-fields vals2)
                  (:valid _d) (raise "|expected invalid on oversized tags")
                  (:invalid errs _v)
                    assert= 2 $ count errs
            :tags $ #{} :unit
        'validate-tags-len-loop $ %{} 'CodeEntry
          :doc "|Ensure every tag is at most 32 characters, reporting all oversized tags."
          :code $ quote $ defn validate-tags-len-loop (tags idx total errs)
            if (>= idx total) errs $ let
                t $ &list:nth tags idx
                next-errs $ if
                  > (&str:count t) 32
                  append errs $ str "|Tag exceeds 32 characters: " t
                  , errs
              recur tags (&+ idx 1) total next-errs
          :examples $ []
          :schema $ quote $ Fn (List String) Number Number (List String)
            -> $ List String
      :ns $ %{} 'NsEntry
        :doc "|Pure HTML SSR templating, strict XSS escaping, form-urlencoded decoding, PRG redirect, and mixed-content routing."
        :code $ quote $ ns app.ssr (:require)

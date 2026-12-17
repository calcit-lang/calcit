
{}
  :about "|Machine-generated snapshot. Do not edit directly — changes will be overwritten. Use `calcit query` to inspect and `calcit edit`/`calcit tree` to modify. Run `calcit docs agents --contract` before mutations; use `--full` for first orientation or changed contract digest. Manual edits must follow format and schema conventions, then run `calcit edit format`."
  :package |app
  :entries $ {} $ :default
    {}
      :description "|Stateless Calcit Static Core WASI HTTP Component example for wasmCloud v2 / Kubernetes"
      :init-fn 'app.main/handle
      :mode :native
      :reload-fn 'app.main/reload!
      :target :wasm
      :feature-policy $ {} (:ambient-io :error) (:dynamic :error) (:global-state :error) (:trap :error)
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'app.main
    %{} 'FileEntry
      :defs $ {}
        'HealthStatus $ %{} 'CodeEntry (:doc "|Nominal health-check response payload.")
          :code $ quote $ defstruct HealthStatus (:ok Bool) (:service String) (:stateless Bool)
          :examples $ []
          :schema $ quote StructDef
        'Route $ %{} 'CodeEntry
          :doc "|Supported HTTP routes for the stateless wasmCloud handler."
          :code $ quote $ defenum Route (:root) (:health) (:not-found String)
          :examples $ []
          :schema $ quote EnumDef
        'handle $ %{} 'CodeEntry
          :doc "|Stateless WASI HTTP incoming-handler entrypoint for wasmCloud."
          :code $ quote $ defn handle (req)
            let
                method $ method-name $ :method req
                route $ match-route $ :path req
              match route
                (:root)
                  if (= method |GET)
                    Result :ok $ text-response 200 "|Hello from Calcit on wasmCloud!"
                    Result :ok $ method-not-allowed |GET
                (:health)
                  if (= method |GET)
                    let
                        status $ HealthStatus :ok true :service |wasmcloud-http :stateless true
                      Result :ok $ json-response 200 $ health->json status
                    Result :ok $ method-not-allowed |GET
                (:not-found path)
                  Result :ok $ text-response 404 $ str "|Not Found: " path
          :examples $ []
          :schema $ quote $ Fn HttpRequest
            -> $ Result HttpResponse String
          :tests $ [] $ %{} 'TestEntry
            :name |handles-root-health-method-and-not-found-natively
            :code $ quote $ let
                root-req $ HttpRequest :method (HttpMethod :get) :path |/ :headers ([]) :body $ HttpBody :empty
                health-req $ HttpRequest :method (HttpMethod :get) :path |/health :headers ([]) :body $ HttpBody :empty
                post-health $ HttpRequest :method (HttpMethod :post) :path |/health :headers ([]) :body $ HttpBody :empty
                missing-req $ HttpRequest :method (HttpMethod :get) :path |/missing :headers ([]) :body $ HttpBody :empty
              assert=
                Result :ok $ HttpResponse :status 200 :headers
                  [] $ HttpHeader :name |content-type :value "|text/plain; charset=utf-8"
                  , :body $ HttpBody :text "|Hello from Calcit on wasmCloud!"
                handle root-req
              match (handle health-req)
                (:err msg) (raise msg)
                (:ok resp)
                  do
                    assert= 200 $ :status resp
                    match (:body resp)
                      (:text body)
                        do
                          assert= true $ .includes? body "|\"ok\":true"
                          assert= true $ .includes? body "|\"service\":\"wasmcloud-http\""
                          assert= true $ .includes? body "|\"stateless\":true"
                      (:empty) (raise |expected-json-body)
                      (:bytes _buf) (raise |expected-json-body)
              match (handle post-health)
                (:err msg) (raise msg)
                (:ok resp)
                  assert= 405 $ :status resp
              match (handle missing-req)
                (:err msg) (raise msg)
                (:ok resp)
                  assert= 404 $ :status resp
            :tags $ #{} :unit
        'health->json $ %{} 'CodeEntry
          :doc "|Serialize HealthStatus into a compact JSON string."
          :code $ quote $ defn health->json (status)
            .to-json $ JsonValue :object $ {}
              |ok $ JsonValue :bool $ :ok status
              |service $ JsonValue :string $ :service status
              |stateless $ JsonValue :bool $ :stateless status
          :examples $ []
          :schema $ quote $ Fn HealthStatus (-> String)
        'json-response $ %{} 'CodeEntry
          :doc "|Build an HTTP JSON response with UTF-8 content type."
          :code $ quote $ defn json-response (status body)
            HttpResponse :status status :headers
              [] $ HttpHeader :name |content-type :value "|application/json; charset=utf-8"
              , :body $ HttpBody :text body
          :examples $ []
          :schema $ quote $ Fn Number String (-> HttpResponse)
        'match-route $ %{} 'CodeEntry
          :doc "|Classify a request path into a nominal Route variant."
          :code $ quote $ defn match-route (path)
            let
                q-idx $ &str:find-index path |?
                clean-path $ if (< q-idx 0) path $ &str:slice path 0 q-idx
              cond
                  or (= clean-path |/) (= clean-path |)
                  Route :root
                (= clean-path |/health) (Route :health)
                true $ Route :not-found path
          :examples $ []
          :schema $ quote $ Fn String (-> Route)
          :tests $ [] $ %{} 'TestEntry (:name |ignores-query-string-when-routing)
            :code $ quote $ do
              assert= (Route :root) (match-route |/)
              assert= (Route :root) (match-route |/?foo=bar)
              assert= (Route :health) (match-route |/health)
              assert= (Route :health) (match-route |/health?probe=1)
              assert= (Route :not-found |/missing?x=1) (match-route |/missing?x=1)
            :tags $ #{} :unit
        'method-name $ %{} 'CodeEntry (:doc "|Format HttpMethod as an uppercase ASCII string.")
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
          :doc "|Build a 405 Method Not Allowed response with Allow header."
          :code $ quote $ defn method-not-allowed (allow)
            HttpResponse :status 405 :headers
              [] (HttpHeader :name |content-type :value "|text/plain; charset=utf-8") (HttpHeader :name |allow :value allow)
              , :body $ HttpBody :text "|Method Not Allowed"
          :examples $ []
          :schema $ quote $ Fn String (-> HttpResponse)
        'reload! $ %{} 'CodeEntry (:doc "|No-op reload placeholder.")
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'text-response $ %{} 'CodeEntry
          :doc "|Build an HTTP plain-text response with UTF-8 content type."
          :code $ quote $ defn text-response (status body)
            HttpResponse :status status :headers
              [] $ HttpHeader :name |content-type :value "|text/plain; charset=utf-8"
              , :body $ HttpBody :text body
          :examples $ []
          :schema $ quote $ Fn Number String (-> HttpResponse)
      :ns $ %{} 'NsEntry
        :doc "|Stateless WASI HTTP Component handler for wasmCloud."
        :code $ quote $ ns app.main

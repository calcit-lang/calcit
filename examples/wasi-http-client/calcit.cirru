
{}
  :about "|Machine-generated snapshot. Do not edit directly — changes will be overwritten. Use `calcit query` to inspect and `calcit edit`/`calcit tree` to modify. Run `calcit docs agents --contract` before mutations; use `--full` for first orientation or changed contract digest. Manual edits must follow format and schema conventions, then run `calcit edit format`."
  :package |component-wasm-async-import
  :entries $ {} $ :default
    {}
      :description "|Practical buffered typed WASI HTTP client starter."
      :init-fn 'component-wasm-async-import.starter/main!
      :mode :native
      :reload-fn 'component-wasm-async-import.starter/reload!
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'component-wasm-async-import.starter
    %{} 'FileEntry
      :defs $ {}
        'HttpBody $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum HttpBody (:bytes Buffer) (:empty) (:text String)
          :examples $ []
          :schema $ quote EnumDef
        'HttpError $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum HttpError (:capability-denied String) (:invalid-request String) (:response-too-large UInt64) (:transport String) (:unsupported String)
          :examples $ []
          :schema $ quote EnumDef
        'HttpHeader $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct HttpHeader (:name String) (:value Buffer)
          :examples $ []
          :schema $ quote StructDef
        'HttpMethod $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum HttpMethod (:delete) (:get) (:head) (:options) (:patch) (:post) (:put)
          :examples $ []
          :schema $ quote EnumDef
        'HttpRequest $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct HttpRequest (:body component-wasm-async-import.starter/HttpBody)
            :headers $ List component-wasm-async-import.starter/HttpHeader
            :max-response-bytes UInt64
            :method component-wasm-async-import.starter/HttpMethod
            :url String
          :examples $ []
          :schema $ quote StructDef
        'HttpResponse $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct HttpResponse (:body component-wasm-async-import.starter/HttpBody)
            :headers $ List component-wasm-async-import.starter/HttpHeader
            :status UInt16
          :examples $ []
          :schema $ quote StructDef
        'call-host-http-request $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-export call-host-http-request (request) (host-http-request request)
          :examples $ []
          :schema $ quote $ Fn HttpRequest
            -> $ Result HttpResponse HttpError
            :async
          :tests $ []
            %{} 'TestEntry (:name |keeps-bounded-http-contract)
              :code $ quote $ match (number->uint64 1024)
                (:ok limit)
                  let
                      request $ component-wasm-async-import.starter/HttpRequest :method (component-wasm-async-import.starter/HttpMethod :get) :url |https://example.test/items :headers ([]) :body (component-wasm-async-import.starter/HttpBody :empty) :max-response-bytes limit
                    assert= (component-wasm-async-import.starter/HttpMethod :get) (:method request)
                    assert= |https://example.test/items $ :url request
                    assert= ([]) (:headers request)
                    assert= (component-wasm-async-import.starter/HttpBody :empty) (:body request)
                    assert= limit $ :max-response-bytes request
                (:err message) (raise message)
              :tags $ #{} :wasm
            %{} 'TestEntry (:name |keeps-http-success-shape)
              :code $ quote $ match (number->uint16 200)
                (:ok status)
                  let
                      response $ component-wasm-async-import.starter/HttpResponse :status status :headers ([]) :body $ component-wasm-async-import.starter/HttpBody :text |hello
                    assert= status $ :status response
                    assert= ([]) (:headers response)
                    assert= (component-wasm-async-import.starter/HttpBody :text |hello) (:body response)
                (:err message) (raise message)
              :tags $ #{} :wasm
            %{} 'TestEntry (:name |keeps-http-limit-error-shape)
              :code $ quote $ match (number->uint64 9)
                (:ok observed)
                  match
                    Result :err $ HttpError :response-too-large observed
                    (:err error)
                      match error
                        (:response-too-large actual) (assert= observed actual)
                        _ $ raise "|unexpected HTTP error"
                    (:ok _) (raise "|expected response-too-large")
                (:err message) (raise message)
              :tags $ #{} :wasm
            %{} 'TestEntry (:name |keeps-http-capability-error-shape)
              :code $ quote $ match
                Result :err $ HttpError :capability-denied "|origin is not granted"
                (:err error)
                  match error
                    (:capability-denied message) (assert= "|origin is not granted" message)
                    _ $ raise "|unexpected HTTP error"
                (:ok _) (raise "|expected capability-denied")
              :tags $ #{} :wasm
            %{} 'TestEntry (:name |keeps-http-invalid-request-shape)
              :code $ quote $ match
                Result :err $ HttpError :invalid-request "|invalid request URL"
                (:err error)
                  match error
                    (:invalid-request message) (assert= "|invalid request URL" message)
                    _ $ raise "|unexpected HTTP error"
                (:ok _) (raise "|expected invalid-request")
              :tags $ #{} :wasm
        'host-http-request $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-import host-http-request (request) |calcit:wasi-http/client |request
          :examples $ []
          :schema $ quote $ Fn HttpRequest
            -> $ Result HttpResponse HttpError
            :async
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns component-wasm-async-import.starter

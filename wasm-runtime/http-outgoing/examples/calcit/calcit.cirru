
{}
  :about "|Machine-generated snapshot. Do not edit directly — changes will be overwritten. Use `calcit query` to inspect and `calcit edit`/`calcit tree` to modify. Run `calcit docs agents --contract` before mutations; use `--full` for first orientation or changed contract digest. Manual edits must follow format and schema conventions, then run `calcit edit format`."
  :package |stream-probe
  :entries $ {}
    :default $ {} (:description "|固定上游的 WASI HTTP 调用回归") (:init-fn 'stream-probe.main/main!) (:mode :native) (:reload-fn 'stream-probe.main/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
    :health $ {} (:description "|固定上游的 WASI HTTP 调用回归") (:init-fn 'stream-probe.main/health) (:mode :native) (:reload-fn 'stream-probe.main/health)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
    :http $ {} (:description "|固定上游的 WASI HTTP 调用回归") (:init-fn 'stream-probe.main/handle) (:mode :native) (:reload-fn 'stream-probe.main/handle)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'stream-probe.main
    %{} 'FileEntry
      :defs $ {}
        'Failure $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Failure (:capability-denied) (:deadline) (:invalid-limit) (:invalid-target) (:request-too-large) (:response-too-large) (:transport String)
          :examples $ []
          :schema $ quote EnumDef
        'Header $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Header (:name String) (:value Buffer)
          :examples $ []
          :schema $ quote StructDef
        'Method $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Method (:get) (:post)
          :examples $ []
          :schema $ quote EnumDef
        'Response $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Response (:body Buffer)
            :headers $ List stream-probe.main/Header
            :status UInt16
          :examples $ []
          :schema $ quote StructDef
        'forward $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn forward (post? path body timeout-ms limit)
            match
              send
                if post? (Method :post) (Method :get)
                , path body timeout-ms limit
              (:ok response)
                Result :ok $ :body response
              (:err failure)
                Result :err $ match failure
                  (:deadline) |deadline
                  _ |upstream-error
          :examples $ []
          :schema $ quote $ Fn Bool String Buffer UInt32 UInt32
            -> $ Result Buffer String
        'handle $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn handle (req)
            let
                post? $ = (:method req) (HttpMethod :post)
                bytes $ match (:body req)
                  (:bytes b) b
                  _ $ &buffer
                limit $ match (number->uint32 100)
                  (:ok n) n
                  (:err e) (raise e)
              match
                forward post? (:path req) bytes limit limit
                (:ok b)
                  Result :ok $ HttpResponse :status 200 :headers ([]) :body $ HttpBody :bytes b
                (:err msg)
                  Result :ok $ HttpResponse :status 502 :headers ([]) :body $ HttpBody :text msg
          :examples $ []
          :schema $ quote $ Fn HttpRequest
            -> $ Result HttpResponse String
        'health $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn health (req)
            let
                local $ Method :get
              match local
                (:get)
                  Result :ok $ HttpResponse :status 200 :headers ([]) :body $ HttpBody :text |healthy
                (:post) (handle req)
          :examples $ []
          :schema $ quote $ Fn HttpRequest
            -> $ Result HttpResponse String
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'send $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defwasm-import send (method path body timeout-ms limit) |calcit:http/upstream@0.1.0 |send
          :examples $ []
          :schema $ quote $ Fn stream-probe.main/Method String Buffer UInt32 UInt32
            -> $ Result stream-probe.main/Response stream-probe.main/Failure
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns stream-probe.main

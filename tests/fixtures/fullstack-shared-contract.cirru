
{}
  :about "|Machine-generated snapshot. Do not edit directly — changes will be overwritten. Use `calcit query` to inspect and `calcit edit`/`calcit tree` to modify. Run `calcit docs agents --contract` before mutations; use `--full` for first orientation or changed contract digest. Manual edits must follow format and schema conventions, then run `calcit edit format`."
  :package |app
  :entries $ {}
    :browser $ {} (:description "|Browser-side Static Core contract consumer (JS)") (:init-fn 'app.browser/main!) (:mode :js) (:reload-fn 'app.browser/reload!) (:target :browser)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
    :default $ {} (:description "|Browser-side Static Core contract consumer (JS)") (:init-fn 'app.browser/main!) (:mode :js) (:reload-fn 'app.browser/reload!) (:target :browser)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
    :service $ {} (:description "|WASI microservice Static Core contract consumer") (:init-fn 'app.service/main!) (:mode :native) (:reload-fn 'app.service/reload!) (:target :wasm)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.browser $ %{} 'FileEntry
      :defs $ {}
        'TransportClientHost $ %{} 'CodeEntry (:doc "|Typed browser HTTP client adapter host trait.")
          :code $ quote $ deftrait TransportClientHost
            .post-json $ Fn TransportClientHost String String $ -> JsObject
          :examples $ []
          :ffi $ {} (:backend :js) (:kind :external-object) (:target :browser)
            :names $ {} $ :post-json |postJson
          :schema $ quote Trait
        'TransportResponseHost $ %{} 'CodeEntry (:doc "|Typed browser HTTP response adapter host trait.")
          :code $ quote $ deftrait TransportResponseHost (:status Number)
            .text $ Fn TransportResponseHost $ -> JsObject
          :examples $ []
          :ffi $ {} (:backend :js) (:kind :external-object) (:target :browser)
          :schema $ quote Trait
        'decode-order-result $ %{} 'CodeEntry
          :doc "|Decode wire JSON string into Result<OrderResp, AppError> without leaking Dynamic."
          :code $ quote $ defn decode-order-result (raw)
            match (json:parse raw)
              (:err reason)
                Result :err $ contract/AppError :codec-error reason
              (:ok decoded)
                match (try-decode-map-as decoded contract/OrderResultWire)
                  (:err reason)
                    Result :err $ contract/AppError :codec-error reason
                  (:ok wire) (contract/wire->result wire)
          :examples $ []
          :schema $ quote $ Fn String
            -> $ Result contract/OrderResp contract/AppError
            :open :decode
        'encode-order-req $ %{} 'CodeEntry
          :doc "|Encode a typed CreateOrderReq struct into JSON wire text."
          :code $ quote $ defn encode-order-req (req)
            json-stringify $ encode-map-as req contract/CreateOrderReq
          :examples $ []
          :schema $ quote $ Fn contract/CreateOrderReq (-> String) (:open :decode)
        'format-client-outcome $ %{} 'CodeEntry
          :doc "|Render closed Result<OrderResp, AppError> into pure UI summary string."
          :code $ quote $ defn format-client-outcome (outcome)
            match outcome
              (:ok resp)
                str |ok: $ contract/render-order-summary resp
              (:err err)
                match err
                  (:empty-title) |err:empty-title
                  (:invalid-quantity msg) (str |err:invalid-quantity: msg)
                  (:codec-error msg) (str |err:codec-error: msg)
                  (:transport-error msg) (str |err:transport-error: msg)
          :examples $ []
          :schema $ quote $ Fn (Result contract/OrderResp contract/AppError) (-> String)
        'main! $ %{} 'CodeEntry
          :doc "|Browser entry smoke executing typed transport + shared contract roundtrip."
          :code $ quote $ defn main! ()
            let
                transport $ make-local-transport
                ok-some $ calcit.js/js-await $ run-order-roundtrip transport "|  Notebook  " 3 true |rush
                ok-none $ calcit.js/js-await $ run-order-roundtrip transport |Book 2 false |
                err-empty $ calcit.js/js-await $ run-order-roundtrip transport "|   " 1 false |
                err-qty $ calcit.js/js-await $ run-order-roundtrip transport |Pen 0 false |
              println ok-some
              println ok-none
              println err-empty
              println err-qty
              , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io :js-ffi) (:async)
        'make-local-transport $ %{} 'CodeEntry
          :doc "|Build a local Promise-based JS transport object simulating the WASI backend."
          :code $ quote $ defn make-local-transport ()
            js-object $ :postJson $ fn (_endpoint body-json)
              hint-fn $ Fn String String (-> JsObject) (:open :decode)
              let
                  reply-json $ match (json:parse body-json)
                    (:err reason)
                      json-stringify $ encode-map-as
                        contract/result->wire $ Result :err $ contract/AppError :codec-error reason
                        , contract/OrderResultWire
                    (:ok decoded)
                      match (try-decode-map-as decoded contract/CreateOrderReq)
                        (:err reason)
                          json-stringify $ encode-map-as
                            contract/result->wire $ Result :err $ contract/AppError :codec-error reason
                            , contract/OrderResultWire
                        (:ok req)
                          json-stringify $ encode-map-as
                            contract/result->wire $ contract/fulfill-order req
                            , contract/OrderResultWire
                calcit.js/new js/Promise $ fn (resolve _reject)
                  resolve $ js-object (:status 200)
                    :text $ fn () $ calcit.js/new js/Promise
                      fn (resolve-text _reject-text) (resolve-text reply-json)
          :examples $ []
          :schema $ quote $ Fn (-> JsObject) (:features :js-ffi) (:open :decode)
        'post-order-json $ %{} 'CodeEntry
          :doc "|Send JSON request over typed TransportClientHost and narrow response text."
          :code $ quote $ defn post-order-json (raw-client endpoint body-json)
            match
              try-js $ let
                  client $ js-cast raw-client TransportClientHost
                  raw-resp $ calcit.js/js-await $ client .post-json endpoint body-json
                  resp $ js-cast raw-resp TransportResponseHost
                  status $ .-status resp
                  raw-text $ calcit.js/js-await $ resp .text
                match (try-decode-map-as raw-text String)
                  (:err reason)
                    Result :err $ contract/AppError :transport-error reason
                  (:ok text)
                    if
                      or (< status 200) (>= status 500)
                      Result :err $ contract/AppError :transport-error text
                      Result :ok text
              (:ok res) res
              (:err err-msg)
                Result :err $ contract/AppError :transport-error err-msg
          :examples $ []
          :schema $ quote $ Fn JsObject String String
            -> $ Result String contract/AppError
            :features :js-ffi
            :async
            :open :decode
        'reload! $ %{} 'CodeEntry (:doc "|Browser reload placeholder.")
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'run-order-roundtrip $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn run-order-roundtrip (raw-client title qty-num has-note? note-text)
            let
                qty $ match (number->uint16 qty-num)
                  (:ok n) n
                  (:err msg) (raise msg)
                note $ if has-note? (Some note-text)
                  assert-type None $ Option String
                req $ contract/CreateOrderReq :title title :quantity qty :note note
                outcome $ calcit.js/js-await $ submit-order raw-client req
              format-client-outcome outcome
          :examples $ []
          :schema $ quote $ Fn JsObject String Number Bool String (-> String) (:features :js-ffi) (:async)
        'submit-order $ %{} 'CodeEntry
          :doc "|Submit typed CreateOrderReq to backend transport and decode Result<OrderResp, AppError>."
          :code $ quote $ defn submit-order (raw-client req)
            let
                payload-json $ encode-order-req req
                wire-res $ calcit.js/js-await $ post-order-json raw-client |/orders payload-json
              match wire-res
                (:err err) (Result :err err)
                (:ok body-text) (decode-order-result body-text)
          :examples $ []
          :schema $ quote $ Fn JsObject contract/CreateOrderReq
            -> $ Result contract/OrderResp contract/AppError
            :features :js-ffi
            :async
      :ns $ %{} 'NsEntry
        :doc "|Browser-side Static Core contract consumer using explicit :js-ffi boundary."
        :code $ quote $ ns app.browser
          :require $ app.contract :as contract
    'app.contract $ %{} 'FileEntry
      :defs $ {}
        'AppError $ %{} 'CodeEntry
          :doc "|Shared domain & wire error enum across browser and WASI service."
          :code $ quote $ defenum AppError (:empty-title) (:invalid-quantity String) (:codec-error String) (:transport-error String)
          :examples $ []
          :schema $ quote EnumDef
        'CreateOrderReq $ %{} 'CodeEntry
          :doc "|Shared order creation request struct with optional note."
          :code $ quote $ defstruct CreateOrderReq (:title String) (:quantity UInt16)
            :note $ Option String
          :examples $ []
          :schema $ quote StructDef
        'ErrorWire $ %{} 'CodeEntry
          :doc "|Flat JSON-safe error struct mapped deterministically to AppError."
          :code $ quote $ defstruct ErrorWire (:kind String)
            :detail $ Option String
          :examples $ []
          :schema $ quote StructDef
        'OrderResp $ %{} 'CodeEntry (:doc "|Shared order confirmation response struct.")
          :code $ quote $ defstruct OrderResp (:order-id String) (:title String) (:quantity UInt16) (:total-cents UInt32)
            :note $ Option String
          :examples $ []
          :schema $ quote StructDef
        'OrderResultWire $ %{} 'CodeEntry
          :doc "|JSON-safe wire envelope carrying Result<OrderResp, AppError>."
          :code $ quote $ defstruct OrderResultWire (:ok? Bool)
            :order $ Option app.contract/OrderResp
            :error $ Option app.contract/ErrorWire
          :examples $ []
          :schema $ quote StructDef
        'contract-ws? $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn contract-ws? (ch)
            let
                code $ get-char-code ch
              or (= code 9) (= code 10) (= code 13) (= code 32) (= code 160)
          :examples $ []
          :schema $ quote $ Fn String (-> Bool)
        'error->wire $ %{} 'CodeEntry
          :doc "|Convert nominal AppError enum to ErrorWire struct."
          :code $ quote $ defn error->wire (err)
            match err
              (:empty-title) (ErrorWire :kind |empty-title :detail None)
              (:invalid-quantity msg)
                ErrorWire :kind |invalid-quantity :detail $ Some msg
              (:codec-error msg)
                ErrorWire :kind |codec-error :detail $ Some msg
              (:transport-error msg)
                ErrorWire :kind |transport-error :detail $ Some msg
          :examples $ []
          :schema $ quote $ Fn AppError (-> ErrorWire)
        'fulfill-order $ %{} 'CodeEntry
          :doc "|Pure domain order calculation shared by browser and WASI service."
          :code $ quote $ defn fulfill-order (req)
            match (validate-order-req req)
              (:err err) (Result :err err)
              (:ok valid)
                match
                  number->uint32 $ * (:quantity valid) 250
                  (:err msg)
                    Result :err $ AppError :invalid-quantity msg
                  (:ok total)
                    Result :ok $ OrderResp :order-id
                      str |ord- $ :quantity valid
                      , :title (:title valid) :quantity (:quantity valid) :total-cents total :note $ :note valid
          :examples $ []
          :schema $ quote $ Fn CreateOrderReq
            -> $ Result OrderResp AppError
          :tests $ []
            %{} 'TestEntry (:name |accepts-valid-order-with-note)
              :code $ quote $ let
                  qty $ match (number->uint16 2)
                    (:ok n) n
                    (:err msg) (raise msg)
                  req $ CreateOrderReq :title "|  Desk  " :quantity qty :note $ Some |fragile
                match (fulfill-order req)
                  (:err e) (raise |unexpected-error)
                  (:ok resp)
                    do
                      assert= |ord-2 $ :order-id resp
                      assert= |Desk $ :title resp
                      assert= 500 $ :total-cents resp
                      assert= (Some |fragile) (:note resp)
              :tags $ #{} :static-core :unit
            %{} 'TestEntry (:name |rejects-blank-title-and-bad-quantity)
              :code $ quote $ let
                  qty-ok $ match (number->uint16 1)
                    (:ok n) n
                    (:err msg) (raise msg)
                  qty-zero $ match (number->uint16 0)
                    (:ok n) n
                    (:err msg) (raise msg)
                  nbsp $ char-from-code 160
                assert=
                  Result :err $ AppError :empty-title
                  fulfill-order $ CreateOrderReq :title "|   " :quantity qty-ok :note None
                assert=
                  Result :err $ AppError :empty-title
                  fulfill-order $ CreateOrderReq :title nbsp :quantity qty-ok :note None
                assert= true $ .err? $ fulfill-order (CreateOrderReq :title |Pen :quantity qty-zero :note None)
                match
                  fulfill-order $ CreateOrderReq :title "| Pen " :quantity qty-ok :note None
                  (:err _e) (raise |unexpected-error)
                  (:ok resp)
                    assert= |Pen $ :title resp
                match
                  fulfill-order $ CreateOrderReq :title (str nbsp "| Pen " nbsp) :quantity qty-ok :note None
                  (:err _e) (raise |unexpected-error)
                  (:ok resp)
                    assert= |Pen $ :title resp
              :tags $ #{} :static-core :unit
        'render-order-summary $ %{} 'CodeEntry
          :doc "|Format OrderResp cleanly using Option note field."
          :code $ quote $ defn render-order-summary (resp)
            let
                base $ str (:order-id resp) |: (:title resp) |x (:quantity resp) |= $ :total-cents resp
              match (:note resp)
                (:some text) (str base |# text)
                (:none) base
          :examples $ []
          :schema $ quote $ Fn OrderResp (-> String)
        'result->wire $ %{} 'CodeEntry
          :doc "|Convert Result<OrderResp, AppError> into OrderResultWire."
          :code $ quote $ defn result->wire (res)
            match res
              (:ok resp)
                OrderResultWire :ok? true :order (Some resp) :error None
              (:err err)
                OrderResultWire :ok? false :order None :error $ Some $ error->wire err
          :examples $ []
          :schema $ quote $ Fn (Result OrderResp AppError) (-> OrderResultWire)
        'trim-contract-ws $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn trim-contract-ws (text)
            let
                total $ count text
                start $ loop
                    idx 0
                  if (>= idx total) total $ match (&str:nth text idx)
                    (:none) total
                    (:some ch)
                      if (contract-ws? ch)
                        recur $ &+ idx 1
                        , idx
                end $ loop
                    idx total
                  if (<= idx start) start $ match
                    &str:nth text $ &- idx 1
                    (:none) start
                    (:some ch)
                      if (contract-ws? ch)
                        recur $ &- idx 1
                        , idx
              &str:slice text start end
          :examples $ []
          :schema $ quote $ Fn String (-> String)
        'validate-order-req $ %{} 'CodeEntry
          :doc "|Pure validation and normalization for CreateOrderReq."
          :code $ quote $ defn validate-order-req (req)
            let
                trimmed $ trim-contract-ws $ :title req
                qty $ :quantity req
                clean-note $ match (:note req)
                  (:some text)
                    let
                        trimmed-note $ trim-contract-ws text
                      if (= trimmed-note |) None $ Some trimmed-note
                  (:none) None
              if (= trimmed |)
                Result :err $ AppError :empty-title
                if
                  and (>= qty 1) (<= qty 100)
                  Result :ok $ CreateOrderReq :title trimmed :quantity qty :note clean-note
                  Result :err $ AppError :invalid-quantity |quantity-must-be-between-1-and-100
          :examples $ []
          :schema $ quote $ Fn CreateOrderReq
            -> $ Result CreateOrderReq AppError
        'wire->error $ %{} 'CodeEntry
          :doc "|Convert ErrorWire struct back to nominal AppError enum."
          :code $ quote $ defn wire->error (wire)
            let
                detail $ .unwrap-or (:detail wire) |unknown-error
              match (:kind wire)
                |empty-title $ AppError :empty-title
                |invalid-quantity $ AppError :invalid-quantity detail
                |codec-error $ AppError :codec-error detail
                _ $ AppError :transport-error detail
          :examples $ []
          :schema $ quote $ Fn ErrorWire (-> AppError)
        'wire->result $ %{} 'CodeEntry
          :doc "|Convert OrderResultWire back to Result<OrderResp, AppError>."
          :code $ quote $ defn wire->result (wire)
            if (:ok? wire)
              match (:order wire)
                (:some resp) (Result :ok resp)
                (:none)
                  Result :err $ AppError :codec-error |missing-order-payload
              match (:error wire)
                (:some err-wire)
                  Result :err $ wire->error err-wire
                (:none)
                  Result :err $ AppError :codec-error |missing-error-payload
          :examples $ []
          :schema $ quote $ Fn OrderResultWire
            -> $ Result OrderResp AppError
          :tests $ [] $ %{} 'TestEntry (:name |roundtrips-wire-envelope)
            :code $ quote $ let
                qty $ match (number->uint16 4)
                  (:ok n) n
                  (:err msg) (raise msg)
                req $ CreateOrderReq :title |Book :quantity qty :note None
                res $ fulfill-order req
              assert= res $ wire->result $ result->wire res
              assert=
                Result :err $ AppError :empty-title
                wire->result $ result->wire $ Result :err (AppError :empty-title)
            :tags $ #{} :static-core :unit
      :ns $ %{} 'NsEntry
        :doc "|Zero-host-effect Static Core shared contract between browser JS and WASI microservice."
        :code $ quote $ ns app.contract
    'app.service $ %{} 'FileEntry
      :defs $ {}
        'decode-order-req $ %{} 'CodeEntry
          :doc "|Decode JSON wire payload into CreateOrderReq without leaking Dynamic."
          :code $ quote $ defn decode-order-req (raw)
            match (json:parse raw)
              (:err reason)
                Result :err $ contract/AppError :codec-error reason
              (:ok decoded)
                match (try-decode-map-as decoded contract/CreateOrderReq)
                  (:err reason)
                    Result :err $ contract/AppError :codec-error reason
                  (:ok req) (Result :ok req)
          :examples $ []
          :schema $ quote $ Fn String
            -> $ Result contract/CreateOrderReq contract/AppError
            :open :decode
        'handle-order-json $ %{} 'CodeEntry
          :doc "|Process JSON request string using shared app.contract logic and return JSON wire response."
          :code $ quote $ defn handle-order-json (raw)
            let
                outcome $ match (decode-order-req raw)
                  (:err err) (Result :err err)
                  (:ok req) (contract/fulfill-order req)
                wire $ contract/result->wire outcome
              json-stringify $ encode-map-as wire contract/OrderResultWire
          :examples $ []
          :schema $ quote $ Fn String (-> String) (:open :decode)
        'main! $ %{} 'CodeEntry
          :doc "|WASI 0.3 command entry reading JSON request from stdin and echoing JSON OrderResultWire."
          :code $ quote $ defn main! ()
            match (read-stdin-text)
              (:err msg)
                do (eprintln msg) (quit! 66)
              (:ok raw)
                do
                  echo $ handle-order-json raw
                  , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
        'reload! $ %{} 'CodeEntry (:doc "|WASI reload placeholder.")
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry
        :doc "|WASI microservice consumer sharing app.contract with the browser."
        :code $ quote $ ns app.service
          :require $ app.contract :as contract


{}
  :about "|Machine-generated snapshot. Do not edit directly — changes will be overwritten. Use `calcit query` to inspect and `calcit edit`/`calcit tree` to modify. Run `calcit docs agents --contract` before mutations; use `--full` for first orientation or changed contract digest. Manual edits must follow format and schema conventions, then run `calcit edit format`."
  :package |js-global-shadow
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'js-global-shadow.main/main!) (:mode :js) (:reload-fn 'js-global-shadow.main/reload!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'js-global-shadow.main $ %{} 'FileEntry
      :defs $ {}
        'imported-element $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn imported-element ()
            hint-fn $ Fn $ -> Element
            Element :name |probe
          :examples $ []
          :schema $ quote $ Fn (-> Element)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            hint-fn $ Fn (-> Unit) (:features :js-ffi)
            let
                _ $ imported-element
                _ $ resolve-ctor
              , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :js-ffi)
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! ()
            hint-fn $ Fn $ -> Unit
            , &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'resolve-ctor $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn resolve-ctor ()
            hint-fn $ Fn
              -> $ Option JsObject
              :features :js-ffi
            js-nullish->option $ if (calcit.js/exists? js/Element) js/Element js/Error
          :examples $ []
          :schema $ quote $ Fn
            -> $ Option JsObject
            :features :js-ffi
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns js-global-shadow.main
          :require $ js-global-shadow.schema :refer $ Element
    'js-global-shadow.schema $ %{} 'FileEntry
      :defs $ {} $ 'Element
        %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Element (:name String)
          :examples $ []
          :schema $ quote StructDef
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns js-global-shadow.schema

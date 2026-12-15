
{}
  :about "|Machine-generated snapshot. Do not edit directly — changes will be overwritten. Use `calcit query` to inspect and `calcit edit`/`calcit tree` to modify. Run `calcit docs agents --contract` before mutations; use `--full` for first orientation or changed contract digest. Manual edits must follow format and schema conventions, then run `calcit edit format`."
  :package |test-def-meta
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'test-def-meta.main/main!) (:mode :native) (:reload-fn 'test-def-meta.main/reload!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'test-def-meta.main
    %{} 'FileEntry
      :defs $ {}
        'MetaSample $ %{} 'CodeEntry (:doc "|Sample definition for def metadata lookup tests")
          :code $ quote $ defn MetaSample (x) (+ x 1)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'main! $ %{} 'CodeEntry (:doc "|Run def metadata lookup tests")
          :code $ quote $ defn main! () (log-title "|Testing def metadata") (test-local-def) (test-core-def) (test-missing-doc)
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'reload! $ %{} 'CodeEntry (:doc "|Reload handler")
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'test-core-def $ %{} 'CodeEntry (:doc "|lookup calcit.core definitions")
          :code $ quote $ defn test-core-def ()
            inside-eval: $ let
                doc $ &get-def-doc |calcit.core/map
                schema $ &get-def-schema |calcit.core/map
              assert= true $ includes? doc |map
              assert= :Fn $ &enum:nth schema 0
              assert= true $ .some? $ get
                decode-map-as (&enum:nth schema 1) (Map Tag Dynamic)
                , :args
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'test-local-def $ %{} 'CodeEntry (:doc "|lookup local definition metadata")
          :code $ quote $ defn test-local-def ()
            inside-eval: $ let
                doc $ &get-def-doc |test-def-meta.main/MetaSample
                schema $ &get-def-schema |test-def-meta.main/MetaSample
              assert= "|Sample definition for def metadata lookup tests" doc
              assert= :Fn $ &enum:nth schema 0
              assert= (Some 'Number)
                get
                  decode-map-as (&enum:nth schema 1) (Map Tag Dynamic)
                  , :return
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'test-missing-doc $ %{} 'CodeEntry (:doc "|missing definition returns empty doc string")
          :code $ quote $ defn test-missing-doc ()
            inside-eval: $ assert= | $ &get-def-doc |test-def-meta.main/not-a-real-def
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns test-def-meta.main
          :require $ util.core :refer $ log-title inside-eval:

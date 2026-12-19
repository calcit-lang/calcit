
{}
  :about "|Machine-generated snapshot. Do not edit directly — changes will be overwritten. Use `calcit query` to inspect and `calcit edit`/`calcit tree` to modify. Run `calcit docs agents --contract` before mutations; use `--full` for first orientation or changed contract digest. Manual edits must follow format and schema conventions, then run `calcit edit format`."
  :package |app
  :entries $ {} $ :default
    {}
      :description "|AnyFn and AnyStruct are the bare family types, written on purpose (#2594)."
      :init-fn 'app.main/main!
      :mode :native
      :reload-fn 'app.main/main!
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'app.main
    %{} 'FileEntry
      :defs $ {}
        'Holder $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Holder (:callback AnyFn) (:item AnyStruct)
          :examples $ []
          :schema $ quote StructDef
        'Point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Point (:x Number)
          :examples $ []
          :schema $ quote StructDef
        'apply-any $ %{} 'CodeEntry
          :doc "|Calls a function of any arity, like a memo helper."
          :code $ quote $ defn apply-any (f args) (f & args)
          :examples $ []
          :schema $ quote $ Fn AnyFn (List Dynamic) (-> Dynamic) (:open :reflect)
        'call-any $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn call-any (f x) (f x)
          :examples $ []
          :schema $ quote $ Fn AnyFn Dynamic (-> Dynamic) (:open :reflect)
        'checked-assoc $ %{} 'CodeEntry
          :doc "|A dynamic field write: the struct and key are not known statically."
          :code $ quote $ defn checked-assoc (base key value)
            if (&struct? base)
              match (try-struct-assoc base key value)
                (:ok v) v
                (:err _) nil
              , nil
          :examples $ []
          :schema $ quote $ Fn Dynamic Dynamic Dynamic (-> Dynamic) (:open :reflect)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
          :tests $ []
            %{} 'TestEntry (:name |any-fn-calls-and-applies)
              :code $ quote $ do
                assert= 2 $ call-any inc 1
                assert= 3 $ apply-any &+ $ [] 1 2
                assert= 6 $ apply-any
                  fn (a b c)
                    &+ a $ &+ b c
                  [] 1 2 3
              :tags $ #{} :open-family :unit
            %{} 'TestEntry (:name |any-struct-reflects)
              :code $ quote $ let
                  a $ Point :x 1
                  b $ Point :x 2
                assert= true $ same-struct? a b
                assert= 1 $ struct-size a
              :tags $ #{} :open-family :unit
            %{} 'TestEntry (:name |fields-keep-any-member)
              :code $ quote $ let
                  holder $ Holder :callback inc :item $ Point :x 1
                  changed $ .assoc holder :callback dec
                assert= 0 $ call-any (:callback changed) 1
                assert= true $ same-struct? (:item holder) (Point :x 3)
              :tags $ #{} :open-family :unit
            %{} 'TestEntry (:name |dynamic-writes-check-the-family)
              :code $ quote $ let
                  check! $ fn ()
                    fn-type $ Fn (-> Unit) (:open :reflect)
                    let
                        holder $ Holder :callback inc :item $ Point :x 1
                      assert= true $ &struct? $ checked-assoc holder :callback dec
                      assert= nil $ checked-assoc holder :callback 1
                      assert= nil $ checked-assoc holder :item 1
                      assert= true $ &struct? $ checked-assoc holder :item (Point :x 2)
                    , &unit
                check!
              :tags $ #{} :open-family :unit
        'same-struct? $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn same-struct? (a b) (&struct:matches? a b)
          :examples $ []
          :schema $ quote $ Fn AnyStruct AnyStruct (-> Bool) (:open :reflect)
        'struct-size $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn struct-size (value) (&struct:count value)
          :examples $ []
          :schema $ quote $ Fn AnyStruct (-> Number) (:open :reflect)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main (:require)

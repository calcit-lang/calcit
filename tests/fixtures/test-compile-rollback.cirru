
{}
  :about "|Machine-generated snapshot. Do not edit directly — changes will be overwritten. Use `calcit query` to inspect and `calcit edit`/`calcit tree` to modify. Run `calcit docs agents --contract` before mutations; use `--full` for first orientation or changed contract digest. Manual edits must follow format and schema conventions, then run `calcit edit format`."
  :package |app
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!) (:target :native)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.lib $ %{} 'FileEntry
      :defs $ {}
        '*state $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defref *state 0
          :examples $ []
          :schema $ quote $ Ref Number
        'a-caller $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn a-caller (x) (z-bad x)
          :examples $ []
          :schema $ quote $ Fn Dynamic (-> Bool)
          :tests $ [] $ %{} 'TestEntry (:name |indirect)
            :code $ quote $ assert= true (a-caller 1)
        'b-mutate $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn b-mutate () (reset! *state 7) (raise |intentional-test-failure)
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :state)
          :tests $ [] $ %{} 'TestEntry (:name |runtime-failure)
            :code $ quote $ b-mutate
        'call-lib $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn call-lib () (println "|Calling lib") &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
        'm-good $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn m-good (x) (+ x 1)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |independent)
            :code $ quote $ assert= 2 (m-good 1)
        'z-bad $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn z-bad (x) (= x x)
          :examples $ []
          :schema $ quote $ Fn Dynamic (-> Bool)
          :tests $ [] $ %{} 'TestEntry (:name |direct)
            :code $ quote $ assert= true (z-bad 1)
        'zz-read $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn zz-read () (deref *state)
          :examples $ []
          :schema $ quote $ Fn (-> Number) (:features :state)
          :tests $ [] $ %{} 'TestEntry (:name |state-preserved)
            :code $ quote $ assert= 7 (zz-read)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.lib
    'app.main $ %{} 'FileEntry
      :defs $ {} $ 'main!
        %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            println "|Calling main function:" $ + 1 2 3 4 10
            println $ range 100
            call-lib
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
          :require $ app.lib :refer $ call-lib

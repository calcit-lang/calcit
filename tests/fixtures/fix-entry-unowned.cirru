
{}
  :about "|Machine-generated snapshot. Do not edit directly — changes will be overwritten. Use `calcit query` to inspect and `calcit edit`/`calcit tree` to modify. Run `calcit docs agents --contract` before mutations; use `--full` for first orientation or changed contract digest. Manual edits must follow format and schema conventions, then run `calcit edit format`."
  :package |app
  :entries $ {}
    :default $ {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/reload!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {} $ :dispatch-op 'app.main/Op
    :downloader $ {} (:description |) (:init-fn 'app.dl/main!) (:mode :native) (:reload-fn 'app.dl/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {} $ :job-op 'app.dl.jobs/Job
  :files $ {}
    'app.dl $ %{} 'FileEntry
      :defs $ {} $ 'main!
        %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            jobs/run-job! $ jobs/Job :fetch
            , jobs/Handler &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.dl
          :require $ app.dl.jobs :as jobs
    'app.dl.jobs $ %{} 'FileEntry
      :defs $ {}
        'Handler $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Handler (:impls HandlerTrait)
            :callback $ Fn
              Fn *job-op $ -> Unit
              -> Unit
          :examples $ []
          :schema $ quote EnumDef
        'HandlerAlias $ %{} 'CodeEntry (:doc |)
          :code $ quote $ def HandlerAlias Handler
          :examples $ []
          :schema $ quote EnumDef
        'HandlerImpl $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Handler HandlerTrait
            .open $ fn (self callback)
              hint-fn $ Fn app.dl.jobs/Handler
                Fn *job-op $ -> Unit
                -> Unit
              match self $
                :callback open
                open callback
          :examples $ []
          :schema $ quote Impl
        'HandlerTrait $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait HandlerTrait
            .open $ Fn app.dl.jobs/Handler
              Fn *job-op $ -> Unit
              -> Unit
          :examples $ []
          :schema $ quote Trait
        'Job $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Job (:fetch)
          :examples $ []
          :schema $ quote EnumDef
        'job-slot $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftype-slot :job-op
          :examples $ []
        'run-job! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn run-job! (job) &unit
          :examples $ []
          :schema $ quote $ Fn *job-op (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.dl.jobs
    'app.main $ %{} 'FileEntry
      :defs $ {}
        'Op $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Op (:inc) (:dec)
          :examples $ []
          :schema $ quote EnumDef
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            send! $ Op :inc
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'send! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn send! (op) &unit
          :examples $ []
          :schema $ quote $ Fn *dispatch-op (-> Unit)
        'slot $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftype-slot :dispatch-op
          :examples $ []
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main

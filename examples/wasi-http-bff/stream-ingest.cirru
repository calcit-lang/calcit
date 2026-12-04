
{}
  :about "|Machine-generated snapshot. Do not edit directly — changes will be overwritten. Use `calcit query` to inspect and `calcit edit`/`calcit tree` to modify. Run `calcit docs agents --contract` before mutations; use `--full` for first orientation or changed contract digest. Manual edits must follow format and schema conventions, then run `calcit edit format`."
  :package |stream-ingest
  :entries $ {} $ :default
    {}
      :description "|Bounded ReadableByteStream upload ingestion Component example"
      :init-fn 'stream-ingest.main/main!
      :mode :native
      :reload-fn 'stream-ingest.main/reload!
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'stream-ingest.main
    %{} 'FileEntry
      :defs $ {}
        '*bytes $ %{} 'CodeEntry
          :doc "|Accumulated byte count across accepted stream chunks."
          :code $ quote $ defref *bytes 0
          :examples $ []
          :schema $ quote $ Ref Number
        '*chunks $ %{} 'CodeEntry
          :doc "|Accumulated chunk count across accepted stream chunks."
          :code $ quote $ defref *chunks 0
          :examples $ []
          :schema $ quote $ Ref Number
        'buffer-byte-length $ %{} 'CodeEntry
          :doc "|Compute exact byte length of a Buffer chunk from its canonical formatting."
          :code $ quote $ defn buffer-byte-length (buf)
            let
                s $ str buf
              if (= s "|(&buffer)") 0 $ if (&str:includes? s "| ..+")
                let
                    parts $ split s "| ..+"
                    extra-str $ strip-suffix (&list:nth parts 1) "|)"
                  match (parse-uint-digits extra-str)
                    (:some extra) (&+ 8 extra)
                    (:none) 8
                let
                    inner $ strip-suffix (strip-prefix s "|(&buffer ") "|)"
                    n $ &str:count inner
                  if (= n 0) 0 $ &/ (&+ n 1) 3
          :examples $ []
          :schema $ quote $ Fn Buffer (-> Number)
          :tests $ [] $ %{} 'TestEntry (:name |measures-chunk-lengths)
            :code $ quote $ do
              assert= 1 $ buffer-byte-length $ &buffer 1
              assert= 4 $ buffer-byte-length $ &buffer 1 2 3 4
              assert= 9 $ buffer-byte-length $ &buffer 1 2 3 4 5 6 7 8 9
            :tags $ #{} :wasm
        'get-bytes $ %{} 'CodeEntry (:doc "|Return total accepted stream bytes.")
          :code $ quote $ defwasm-export get-bytes () @*bytes
          :examples $ []
          :schema $ quote $ Fn (-> Number) (:features :state)
        'get-chunks $ %{} 'CodeEntry (:doc "|Return total accepted stream chunk count.")
          :code $ quote $ defwasm-export get-chunks () @*chunks
          :examples $ []
          :schema $ quote $ Fn (-> Number) (:features :state)
        'ingest-bounded $ %{} 'CodeEntry
          :doc "|Consume at most 16 bytes in <=4-byte chunks; stops early on sentinel chunk [0xde 0xad]."
          :code $ quote $ defwasm-export ingest-bounded (stream) (consume-readable-byte-stream stream 16 4 on-chunk)
          :examples $ []
          :schema $ quote $ Fn ReadableByteStream
            -> $ Result Unit StreamConsumeError
            :async
        'ingest-early-stop $ %{} 'CodeEntry
          :doc "|Stop stream consumption after the first chunk via callback return false."
          :code $ quote $ defwasm-export ingest-early-stop (stream) (consume-readable-byte-stream stream 16 4 stop-after-first)
          :examples $ []
          :schema $ quote $ Fn ReadableByteStream
            -> $ Result Unit StreamConsumeError
            :async
        'main! $ %{} 'CodeEntry (:doc "|No-op native entry.")
          :code $ quote $ defn main! () 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'on-chunk $ %{} 'CodeEntry
          :doc "|Record chunk metrics and return false to stop early when sentinel [0xde 0xad] arrives."
          :code $ quote $ defn on-chunk (chunk)
            if
              &= chunk $ &buffer 0xde 0xad
              , false $ do
                reset! *chunks $ &+ @*chunks 1
                reset! *bytes $ &+ @*bytes $ buffer-byte-length chunk
                , true
          :examples $ []
          :schema $ quote $ Fn Buffer (-> Bool) (:features :state)
          :tests $ [] $ %{} 'TestEntry (:name |tracks-accepted-chunks-and-stops-on-sentinel)
            :code $ quote $ do (reset! *chunks 0) (reset! *bytes 0)
              assert= true $ on-chunk $ &buffer 1 2 3 4
              assert= true $ on-chunk $ &buffer 5 6
              assert= false $ on-chunk $ &buffer 0xde 0xad
              assert= 2 @*chunks
              assert= 6 @*bytes
            :tags $ #{} :wasm
        'parse-uint-digits $ %{} 'CodeEntry
          :doc "|Parse non-empty ASCII unsigned decimal digits into Option Number."
          :code $ quote $ defn parse-uint-digits (s)
            if (.blank? s) None $ parse-uint-loop s 0 (&str:count s) 0
          :examples $ []
          :schema $ quote $ Fn String
            -> $ Option Number
        'parse-uint-loop $ %{} 'CodeEntry
          :doc "|Accumulate ASCII digits into an unsigned integer."
          :code $ quote $ defn parse-uint-loop (s idx total acc)
            if (>= idx total) (Some acc)
              match (&str:nth s idx)
                (:none) (Some acc)
                (:some ch)
                  let
                      code $ get-char-code ch
                    if
                      and (>= code 48) (<= code 57)
                      recur s (&+ idx 1) total $ &+ (&* acc 10) (&- code 48)
                      , None
          :examples $ []
          :schema $ quote $ Fn String Number Number Number
            -> $ Option Number
        'reload! $ %{} 'CodeEntry (:doc "|No-op reload placeholder.")
          :code $ quote $ defn reload! () 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'reset-stats $ %{} 'CodeEntry (:doc "|Reset accumulated stream counters to zero.")
          :code $ quote $ defwasm-export reset-stats ()
            do (reset! *chunks 0) (reset! *bytes 0) &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :state)
        'stop-after-first $ %{} 'CodeEntry
          :doc "|Record first chunk and request immediate cancellation by returning false."
          :code $ quote $ defn stop-after-first (chunk)
            do
              reset! *chunks $ &+ @*chunks 1
              reset! *bytes $ &+ @*bytes $ buffer-byte-length chunk
              , false
          :examples $ []
          :schema $ quote $ Fn Buffer (-> Bool) (:features :state)
          :tests $ [] $ %{} 'TestEntry (:name |requests-early-stop-after-recording-first-chunk)
            :code $ quote $ do (reset! *chunks 0) (reset! *bytes 0)
              assert= false $ stop-after-first $ &buffer 1 2
              assert= 1 @*chunks
              assert= 2 @*bytes
            :tags $ #{} :wasm
      :ns $ %{} 'NsEntry
        :doc "|Bounded ReadableByteStream ingestion Component example."
        :code $ quote $ ns stream-ingest.main (:require)

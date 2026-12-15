
{}
  :about "|Machine-generated snapshot. Do not edit directly — changes will be overwritten. Use `calcit query` to inspect and `calcit edit`/`calcit tree` to modify. Run `calcit docs agents --contract` before mutations; use `--full` for first orientation or changed contract digest. Manual edits must follow format and schema conventions, then run `calcit edit format`."
  :package |app
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/reload!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'app.main
    %{} 'FileEntry
      :defs $ {}
        'Counter $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Counter (:n Number) (:impls Score)
          :examples $ []
          :schema $ quote StructDef
        'Score $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait Score
            .score $ Fn app.main/Counter $ -> Number
            .step $ Fn app.main/Counter Number $ -> Number
          :examples $ []
          :schema $ quote Trait
        'ScoreImpl $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Counter Score (.score counter-score) (.step counter-step)
          :examples $ []
          :schema $ quote Impl
        'counter-score $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn counter-score (x) (:n x)
          :examples $ []
          :schema $ quote $ Fn Counter (-> Number)
        'counter-step $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn counter-step (x n)
            if (&<= n 0) 41 $ score-next x $ &- n 1
          :examples $ []
          :schema $ quote $ Fn T Number (-> Number) (:generics T)
            :where $ T Score
        'direct $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn direct (x n)
            if (&= :unit (&type-of x)) 10 $ if (&<= n 0) 20 $ direct x (&- n 1)
          :examples $ []
          :schema $ quote $ Fn T Number (-> Number) (:generics T) (:open :reflect)
          :tests $ [] $ %{} 'TestEntry (:name |preserves-scalar)
            :code $ quote $ assert= ([] 20 20 10)
              [] (direct 0 3) (direct false 3) (direct &unit 3)
        'first-depth $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn first-depth (x)
            if (list? x)
              match (destruct-list x)
                (:some head _)
                  &+ 1 $ first-depth head
                (:none) 0
              , 0
          :examples $ []
          :schema $ quote $ Fn T (-> Number) (:generics T) (:open :reflect)
          :tests $ [] $ %{} 'TestEntry (:name |finite-type-descent)
            :code $ quote $ assert= 2
              first-depth $ [] $ [] 7
        'first-option-child $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn first-option-child (xs)
            if (empty? xs) 0 $ &+ 1 $ first-option-depth
              .unwrap $ first xs
          :examples $ []
          :schema $ quote $ Fn (List T) (-> Number) (:generics T)
        'first-option-depth $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn first-option-depth (x)
            if (&= :unit (&type-of x)) 9 $ if (list? x) (first-option-child x) 0
          :examples $ []
          :schema $ quote $ Fn T (-> Number) (:generics T) (:open :reflect)
          :tests $ [] $ %{} 'TestEntry (:name |closed-first-payload)
            :code $ quote $ assert= ([] 2 1 10)
              []
                first-option-depth $ [] $ [] 7
                first-option-depth $ [] false
                first-option-depth $ [] &unit
        'hop $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn hop (x n) (walk x n)
          :examples $ []
          :schema $ quote $ Fn T Number (-> Number) (:generics T)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            println
              walk (Counter :n 8) 4
              direct false 3
              walk &unit 2
              direct 0 2
              walk false 1
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io) (:open :reflect)
        'recursive-score $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn recursive-score (x n)
            if (&<= n 0) (.score x)
              recursive-score x $ &- n 1
          :examples $ []
          :schema $ quote $ Fn T Number (-> Number) (:generics T)
            :where $ T Score
          :tests $ [] $ %{} 'TestEntry (:name |recursive-trait)
            :code $ quote $ assert= 7
              recursive-score (Counter :n 7) 3
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'score-next $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn score-next (x n) (.step x n)
          :examples $ []
          :schema $ quote $ Fn T Number (-> Number) (:generics T)
            :where $ T Score
          :tests $ [] $ %{} 'TestEntry (:name |recursive-method)
            :code $ quote $ assert= 41
              score-next (Counter :n 7) 3
        'walk $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn walk (x n)
            if (&= :unit (&type-of x)) 10 $ if (&<= n 0) 20 $ hop x (&- n 1)
          :examples $ []
          :schema $ quote $ Fn T Number (-> Number) (:generics T) (:open :reflect)
          :tests $ [] $ %{} 'TestEntry (:name |nominal-and-list)
            :code $ quote $ assert= ([] 20 20)
              []
                walk (Counter :n 4) 3
                walk ([] 1 2) 3
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main (:require)

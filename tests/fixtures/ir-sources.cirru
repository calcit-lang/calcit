
{}
  :about "|Machine-generated snapshot. Do not edit directly — changes will be overwritten. Use `calcit query` to inspect and `calcit edit`/`calcit tree` to modify. Run `calcit docs agents --contract` before mutations; use `--full` for first orientation or changed contract digest. Manual edits must follow format and schema conventions, then run `calcit edit format`."
  :package |app
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/reload!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'app.empty $ %{} 'FileEntry
      :defs $ {}
      :ns $ %{} 'NsEntry (:doc "|Namespace without definitions")
        :code $ quote $ ns app.empty
    'app.macros $ %{} 'FileEntry
      :defs $ {} $ 'twice
        %{} 'CodeEntry (:doc |)
          :code $ quote $ defmacro twice (x)
            quasiquote $ &+ ~x ~x
          :examples $ []
          :schema $ quote $ Macro (Expr Number)
            -> $ Expr Number
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.macros
    'app.main $ %{} 'FileEntry
      :defs $ {}
        '*counter $ %{} 'CodeEntry (:doc "|Mutable counter for state feature test")
          :code $ quote $ defref *counter 0
          :examples $ []
          :schema $ quote $ Ref Number
        'Boxed $ %{} 'CodeEntry (:doc "|Generic struct implementing Labelled")
          :code $ quote $ defstruct Boxed (:generics T) (:value T) (:impls Labelled)
          :examples $ []
          :schema $ quote StructDef
        'BoxedLabelledImpl $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Boxed Labelled
            .label $ fn (self) |boxed
          :examples $ []
          :schema $ quote Impl
        'Choice $ %{} 'CodeEntry (:doc "|Generic enum implementing Labelled")
          :code $ quote $ defenum Choice (:generics T) (:some T) (:none) (:impls Labelled)
          :examples $ []
          :schema $ quote EnumDef
        'ChoiceLabelledImpl $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Choice Labelled
            .label $ fn (self) |choice
          :examples $ []
          :schema $ quote Impl
        'Labelled $ %{} 'CodeEntry (:doc "|Custom trait with one method")
          :code $ quote $ deftrait Labelled
            .label $ Fn Self (-> String)
          :examples $ []
          :schema $ quote Trait
        'NumBox $ %{} 'CodeEntry (:doc "|Instantiated nominal alias")
          :code $ quote $ deftype NumBox (Boxed Number)
          :examples $ []
          :schema $ quote TypeDef
        'Point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Point (:x Number)
          :examples $ []
          :schema $ quote StructDef
        'Scalar $ %{} 'CodeEntry (:doc "|Closed union of primitives")
          :code $ quote $ defunion Scalar String Number
          :examples $ []
          :schema $ quote UnionDef
        'countdown $ %{} 'CodeEntry (:doc "|Self-recursive countdown to test self-edge exclusion")
          :code $ quote $ defn countdown (n)
            if (<= n 0) 0 $ countdown (- n 1)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'double $ %{} 'CodeEntry (:doc "|Twice the input")
          :code $ quote $ defn double (n)
            let
                twice $ * n 2
              , twice
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'js-now $ %{} 'CodeEntry (:doc "|JS FFI boundary stub")
          :code $ quote $ defn js-now () 0
          :examples $ []
          :schema $ quote $ Fn (-> Number) (:features :js-ffi)
          :tags $ #{} :js-ffi
        'log-and-bump! $ %{} 'CodeEntry (:doc "|Effectful function with io and state features")
          :code $ quote $ defn log-and-bump! ()
            println |tick
            reset! *counter $ + @*counter 1
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io :state)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! () (double 21)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'map-double $ %{} 'CodeEntry (:doc "|Higher-order reference to double without direct call")
          :code $ quote $ defn map-double (xs) (map xs double)
          :examples $ []
          :schema $ quote $ Fn (List Number) (-> (List Number))
        'point-x $ %{} 'CodeEntry (:doc "|Schema-only nominal type reference")
          :code $ quote $ defn point-x (p) (:x p)
          :examples $ []
          :schema $ quote $ Fn Point (-> Number)
        'qualified-macro $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn qualified-macro () (app.macros/twice 1)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'read-point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn read-point (raw) (decode-map-as raw 'app.main/Point)
          :examples $ []
          :schema $ quote $ Fn Dynamic (-> app.main/Point)
        'reload! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn reload! () &unit
          :examples $ []
          :schema $ quote $ Fn (-> Unit)
        'unused $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn unused (s) (str s |!)
          :examples $ []
          :schema $ quote $ Fn String (-> String)
      :ns $ %{} 'NsEntry (:doc "|IR sources fixture")
        :code $ quote $ ns app.main (:require)

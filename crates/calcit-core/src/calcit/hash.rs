use std::hash::{Hash, Hasher};

use super::*;

/// Hash a value on its own so unordered containers can combine entry hashes without sorting.
fn standalone_hash<T: Hash>(value: &T) -> u64 {
  use std::hash::BuildHasher;
  // A fixed-seed foldhash: much cheaper to set up per entry than SipHash, still well mixed
  // so `wrapping_add` over entries keeps distinct maps apart.
  foldhash::quality::FixedState::with_seed(0).hash_one(value)
}

impl Hash for Calcit {
  fn hash<H>(&self, _state: &mut H)
  where
    H: Hasher,
  {
    use Calcit::*;
    match self {
      Nil => "nil:".hash(_state),
      Unit => "unit:".hash(_state),
      Bool(v) => {
        "bool:".hash(_state);
        v.hash(_state);
      }
      Number(n) => {
        "number:".hash(_state);
        // hash the full bit pattern: `as usize` collapsed every negative number and every
        // fraction below 1 into bucket 0, turning maps keyed by them into linear scans.
        // `0.0 == -0.0` under Eq, so both must hash alike; NaN is normalized to one pattern.
        let bits = if *n == 0.0 {
          0u64
        } else if n.is_nan() {
          f64::NAN.to_bits()
        } else {
          n.to_bits()
        };
        bits.hash(_state)
      }
      Symbol { sym, .. } => {
        "symbol:".hash(_state);
        sym.hash(_state);
        // probaly no need, also won't be used in hashing
        // ns.hash(_state);
      }
      Local(CalcitLocal { sym, .. }) => {
        "local:".hash(_state);
        sym.hash(_state);
      }
      Import(CalcitImport { ns, def, .. }) => {
        "import:".hash(_state);
        ns.hash(_state);
        def.hash(_state);
      }
      Registered(alias) => {
        "registered:".hash(_state);
        alias.hash(_state);
      }
      Tag(s) => {
        "tag:".hash(_state);
        s.hash(_state);
      }
      Str(s) => {
        "string:".hash(_state);
        s.hash(_state);
      }
      Thunk(..) => {
        unreachable!("thunk should not be used in hashing")
      }
      Ref(name, _locked_pair) => {
        "ref:".hash(_state);
        name.hash(_state);
      }
      Enum(CalcitEnumValue { tag, extra, sum_type: _ }) => {
        "tuple:".hash(_state);
        tag.hash(_state);
        extra.hash(_state);
        // enum prototype is internal metadata, not used in hashing
      }
      Buffer(buf) => {
        "buffer:".hash(_state);
        buf.hash(_state);
      }
      BufList(items) => {
        "buf-list:".hash(_state);
        // BufList is mutable, so it has identity semantics like `Ref`: content-based hashing
        // would change after a push and lose the value inside any hashed container.
        (Arc::as_ptr(items) as usize).hash(_state);
      }
      CirruQuote(code) => {
        "cirru-quote:".hash(_state);
        code.hash(_state);
      }
      Recur(v) => {
        // distinct from `List`: a `recur` request is control flow, not list data
        "recur:".hash(_state);
        v.hash(_state);
      }
      List(v) => {
        "list:".hash(_state);
        v.hash(_state);
      }
      Set(v) => {
        "set:".hash(_state);
        v.size().hash(_state);
        // order-independent combination: no sorting, no allocation, equal sets hash alike
        v.iter().fold(0u64, |acc, x| acc.wrapping_add(standalone_hash(x))).hash(_state);
      }
      Map(v) => {
        "map:".hash(_state);
        v.size().hash(_state);
        v.iter()
          .fold(0u64, |acc, entry| acc.wrapping_add(standalone_hash(&entry)))
          .hash(_state);
      }
      Struct(CalcitStructValue { struct_ref, values, .. }) => {
        "record:".hash(_state);
        struct_ref.name.hash(_state);
        struct_ref.definition_ref.hash(_state);
        struct_ref.fields.hash(_state);
        values.hash(_state);
      }
      StructDef(struct_def) => {
        let CalcitStructDef {
          definition_ref,
          name,
          fields,
          field_types,
          generics,
          where_bounds,
          field_defaults,
          impls,
          ..
        } = struct_def.as_ref();
        "struct:".hash(_state);
        definition_ref.hash(_state);
        name.hash(_state);
        fields.hash(_state);
        field_types.hash(_state);
        generics.hash(_state);
        where_bounds.hash(_state);
        field_defaults.hash(_state);
        for imp in impls {
          imp.name().hash(_state);
          imp.origin().hash(_state);
          imp.fields().hash(_state);
          imp.values.hash(_state);
        }
      }
      UnionDef(union_def) => {
        "union:".hash(_state);
        union_def.definition_ref().hash(_state);
        union_def.name.hash(_state);
        union_def.member_forms.hash(_state);
      }
      EnumDef(enum_def) => {
        "enum:".hash(_state);
        enum_def.definition_ref().hash(_state);
        enum_def.name().hash(_state);
        enum_def.generics().hash(_state);
        enum_def.where_bounds().hash(_state);
        for v in enum_def.variants() {
          v.tag.hash(_state);
          for t in v.payload_types() {
            t.hash(_state);
          }
        }
      }
      Proc(name) => {
        "proc:".hash(_state);
        name.hash(_state);
      }
      Macro { id: gen_id, .. } => {
        "macro:".hash(_state);
        // name.hash(_state);
        gen_id.hash(_state);
      }
      Fn { id: gen_id, .. } => {
        "fn:".hash(_state);
        // name.hash(_state);
        gen_id.hash(_state);
      }
      Syntax(name, _ns) => {
        "syntax:".hash(_state);
        // syntax name can be used as identity
        name.as_ref().hash(_state);
      }
      Method(name, call_native) => {
        "method:".hash(_state);
        name.hash(_state);
        call_native.hash(_state);
      }
      RawCode(_name, code) => {
        "raw-code:".hash(_state);
        code.hash(_state);
      }
      Trait(t) => {
        "trait:".hash(_state);
        t.hash(_state);
      }
      DynTrait(dt) => {
        "dyn-trait:".hash(_state);
        dt.trait_def.hash(_state);
        dt.value.hash(_state);
      }
      Impl(impl_def) => {
        "impl:".hash(_state);
        impl_def.name.hash(_state);
        impl_def.origin.hash(_state);
        impl_def.fields.hash(_state);
        impl_def.values.hash(_state);
      }
      AnyBox(boxed) => {
        "any-box:".hash(_state);
        boxed.type_hash.hash(_state);
        boxed.type_key.hash(_state);
        boxed.value.hash(_state);
      }
      AnyRef(_) => {
        "any-ref:".hash(_state);
      }
    }
  }
}

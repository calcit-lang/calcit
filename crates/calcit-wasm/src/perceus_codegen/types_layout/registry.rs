//! `TypeRegistry` state, interning, nominal/closure registration, monomorphized type keys, and trait/dyn vtable tables.

use super::super::*;

pub(in crate::perceus_codegen) fn slot_sig_token(vt: ValType, own: RcOwnershipClass) -> &'static str {
  match (vt, own.is_heap_managed()) {
    (ValType::F64, false) => "f64s",
    (ValType::F64, true) => "f64h",
    (_, false) => "i32s",
    (_, true) => "i32h",
  }
}

pub(in crate::perceus_codegen) type StructFieldOverrides<'a> = &'a [(EdnTag, ValType, RcOwnershipClass)];
pub(in crate::perceus_codegen) type EnumVariantOverride<'a> = (&'a EdnTag, Option<usize>, &'a [(ValType, RcOwnershipClass)]);

#[derive(Clone, Debug)]
pub(in crate::perceus_codegen) struct ImplMethodFnEntry {
  pub(in crate::perceus_codegen) owner: String,
  pub(in crate::perceus_codegen) func: PerceusFn,
  pub(in crate::perceus_codegen) param_types: Vec<ValType>,
  pub(in crate::perceus_codegen) ret_type: ValType,
}

#[derive(Clone, Debug)]
pub(in crate::perceus_codegen) enum ImplMethodTarget {
  ImplFn(usize),
  UserFn(String, String),
}

#[derive(Clone, Debug)]
pub(in crate::perceus_codegen) struct DynVtableEntry {
  pub(in crate::perceus_codegen) concrete_key: String,
  pub(in crate::perceus_codegen) concrete_ty: Arc<CalcitTypeAnnotation>,
}

pub(in crate::perceus_codegen) fn find_trait_method_sig_raw(
  trait_def: &CalcitTrait,
  clean_method: &str,
) -> Option<Arc<CalcitFnTypeAnnotation>> {
  for (m_tag, m_ty) in trait_def.methods.iter().zip(trait_def.method_types.iter()) {
    if m_tag.ref_str().trim_start_matches('.').trim_start_matches(':') == clean_method {
      return m_ty.resolve_to_fn();
    }
  }
  for req in trait_def.requires.iter() {
    if let Some(sig) = find_trait_method_sig_raw(req, clean_method) {
      return Some(sig);
    }
  }
  None
}

#[derive(Clone, Debug)]
pub(in crate::perceus_codegen) struct TraitMethodSlot {
  pub(in crate::perceus_codegen) declaring_trait: Arc<CalcitTrait>,
  pub(in crate::perceus_codegen) declaring_trait_key: String,
  pub(in crate::perceus_codegen) method_name: String,
  pub(in crate::perceus_codegen) method_sig: Arc<CalcitFnTypeAnnotation>,
}

#[derive(Clone, Debug)]
pub(in crate::perceus_codegen) struct DynTraitInfo {
  pub(in crate::perceus_codegen) trait_key: String,
  pub(in crate::perceus_codegen) methods: Vec<TraitMethodSlot>,
  pub(in crate::perceus_codegen) vtables: Vec<DynVtableEntry>,
  pub(in crate::perceus_codegen) vtable_by_type: HashMap<String, u32>,
  pub(in crate::perceus_codegen) vtable_base: u32,
  pub(in crate::perceus_codegen) table_base: u32,
}

#[derive(Clone, Debug)]
pub(in crate::perceus_codegen) struct DynVtableTrampoline {
  pub(in crate::perceus_codegen) table_idx: u32,
  pub(in crate::perceus_codegen) trait_key: String,
  pub(in crate::perceus_codegen) declaring_trait_key: String,
  pub(in crate::perceus_codegen) method_name: String,
  pub(in crate::perceus_codegen) method_sig: Arc<CalcitFnTypeAnnotation>,
  pub(in crate::perceus_codegen) concrete_key: String,
  pub(in crate::perceus_codegen) concrete_ty: Arc<CalcitTypeAnnotation>,
}

#[derive(Clone, Debug)]
pub(in crate::perceus_codegen) struct GlobalRefEntry {
  pub(in crate::perceus_codegen) ns: String,
  pub(in crate::perceus_codegen) def_name: String,
  pub(in crate::perceus_codegen) init: PerceusExpr,
  pub(in crate::perceus_codegen) value_ty: Arc<CalcitTypeAnnotation>,
  pub(in crate::perceus_codegen) val_wasm_ty: ValType,
  pub(in crate::perceus_codegen) is_heap: bool,
  pub(in crate::perceus_codegen) cell_offset: i32,
}

#[derive(Default)]
pub(crate) struct TypeRegistry {
  pub(in crate::perceus_codegen) next_desc_id: i32,
  pub(in crate::perceus_codegen) next_table_idx: u32,
  pub(crate) named_structs: HashMap<String, Arc<CalcitStructDef>>,
  pub(in crate::perceus_codegen) struct_namespaces: HashMap<String, String>,
  pub(crate) named_enums: HashMap<String, Arc<CalcitEnumDef>>,
  pub(in crate::perceus_codegen) enum_namespaces: HashMap<String, String>,
  pub(in crate::perceus_codegen) named_traits: HashMap<String, Arc<CalcitTrait>>,
  pub(in crate::perceus_codegen) trait_namespaces: HashMap<String, String>,
  pub(in crate::perceus_codegen) collected_nominal_keys: HashSet<String>,
  pub(in crate::perceus_codegen) known_user_fns: HashSet<(String, String)>,
  pub(in crate::perceus_codegen) consts: HashMap<(String, String), PerceusExpr>,
  pub(in crate::perceus_codegen) global_refs: Vec<GlobalRefEntry>,
  pub(in crate::perceus_codegen) global_ref_by_key: HashMap<(String, String), usize>,
  pub(in crate::perceus_codegen) global_ref_base: i32,
  pub(in crate::perceus_codegen) struct_keys: BTreeMap<String, usize>,
  pub(in crate::perceus_codegen) structs: Vec<StructLayout>,
  pub(in crate::perceus_codegen) enum_keys: BTreeMap<String, usize>,
  pub(in crate::perceus_codegen) enums: Vec<EnumLayout>,
  pub(in crate::perceus_codegen) closure_keys: BTreeMap<String, usize>,
  pub(in crate::perceus_codegen) closures: Vec<ClosureLayout>,
  pub(in crate::perceus_codegen) lambda_by_ptr: HashMap<usize, usize>,
  pub(in crate::perceus_codegen) lambdas: Vec<LambdaEntry>,
  pub(in crate::perceus_codegen) global_wrapper_by_target: BTreeMap<(String, String), usize>,
  pub(in crate::perceus_codegen) global_fn_wrappers: Vec<GlobalFnWrapper>,
  pub(in crate::perceus_codegen) impl_method_fns: Vec<ImplMethodFnEntry>,
  pub(in crate::perceus_codegen) impl_methods_by_type_trait: HashMap<(String, String, String), ImplMethodTarget>,
  pub(in crate::perceus_codegen) impl_methods_by_type_name: HashMap<(String, String), ImplMethodTarget>,
  pub(in crate::perceus_codegen) dyn_traits: BTreeMap<String, DynTraitInfo>,
  pub(in crate::perceus_codegen) dyn_trampolines: Vec<DynVtableTrampoline>,
  pub(crate) any_type_ids: BTreeMap<String, i32>,
  pub(in crate::perceus_codegen) boxed_any_types: BTreeMap<i32, Arc<CalcitTypeAnnotation>>,
  pub(in crate::perceus_codegen) struct_def_ids: BTreeMap<String, i32>,
  pub(in crate::perceus_codegen) enum_def_ids: BTreeMap<String, i32>,
  pub(crate) tag_ids: BTreeMap<String, i32>,
  pub(crate) rodata: Vec<u8>,
  pub(in crate::perceus_codegen) string_pool: HashMap<Vec<u8>, (i32, i32)>,
  pub(in crate::perceus_codegen) static_closures: HashMap<u32, i32>,
  pub(crate) uses_heap_list: bool,
  pub(crate) uses_heap_set: bool,
  pub(crate) uses_heap_map: bool,
  pub(in crate::perceus_codegen) uses_heap_ref: bool,
  pub(in crate::perceus_codegen) uses_any_box: bool,
  pub(in crate::perceus_codegen) uses_dyn_box: bool,
  pub(in crate::perceus_codegen) uses_anon_enum: bool,
  pub(in crate::perceus_codegen) uses_buf_list: bool,
  pub(crate) uses_cirru_quote: bool,
  pub(in crate::perceus_codegen) uses_type_of: bool,
  pub(in crate::perceus_codegen) uses_stdio_line: bool,
  pub(crate) uses_buffer_to_utf8: bool,
  pub(crate) uses_str_format: bool,
}

pub(in crate::perceus_codegen) fn is_anonymous_enum_type_or_def(
  enum_def: Option<&Arc<CalcitEnumDef>>,
  ty: &CalcitTypeAnnotation,
) -> bool {
  if let Some(d) = enum_def
    && d.definition_ref().map(|r| r.as_ref()) == Some("calcit.core/AnonymousEnum")
  {
    return true;
  }
  if let Some(d) = ty.resolve_to_enum()
    && d.definition_ref().map(|r| r.as_ref()) == Some("calcit.core/AnonymousEnum")
  {
    return true;
  }
  false
}

pub(in crate::perceus_codegen) fn fnv1a_hash_str(s: &str) -> i32 {
  let mut h: u32 = 0x811C_9DC5;
  for &b in s.as_bytes() {
    h ^= u32::from(b);
    h = h.wrapping_mul(0x0100_0193);
  }
  h as i32
}

impl TypeRegistry {
  pub(in crate::perceus_codegen) fn alloc_desc_id(&mut self) -> i32 {
    if self.next_desc_id < FIRST_NOMINAL_DESC_ID {
      self.next_desc_id = FIRST_NOMINAL_DESC_ID;
    } else {
      self.next_desc_id += 1;
    }
    self.next_desc_id
  }

  pub(crate) fn intern_tag(&mut self, tag: &EdnTag) -> i32 {
    let key = tag.ref_str().to_owned();
    if let Some(&id) = self.tag_ids.get(&key) {
      return id;
    }
    let id = (self.tag_ids.len() + 1) as i32;
    self.tag_ids.insert(key, id);
    id
  }

  pub(crate) fn intern_string(&mut self, bytes: &[u8]) -> (i32, i32) {
    if let Some(&loc) = self.string_pool.get(bytes) {
      return loc;
    }
    // Align rodata to 8 bytes so each entry starts with a valid 8-byte-aligned
    // static immortal `DESC_STRING` object:
    //   [rc = 0x4000_0000: u32, word1 = (size_tag << 16) | DESC_STRING: u32, byte_len: u32, ...bytes, ...pad]
    // Returning `(obj_addr + 12, byte_len)` preserves raw-bytes lookup for callers
    // such as buffers/rodata copies while allowing `TypedLiteral::Str` to reference
    // `obj_addr = src_addr - 12` directly without heap allocation.
    let pad_before = (8 - (self.rodata.len() % 8)) % 8;
    self.rodata.resize(self.rodata.len() + pad_before, 0);

    let obj_addr = HEAP_BASE + (self.rodata.len() as i32);
    let byte_len = bytes.len() as i32;
    let aligned_bytes = (byte_len + 19) & !7;
    let size_tag = compute_header_size_tag(aligned_bytes);
    let word1 = ((size_tag << 16) | (DESC_STRING & 0xFFFF)) as u32;

    self.rodata.extend_from_slice(&0x4000_0000_u32.to_le_bytes());
    self.rodata.extend_from_slice(&word1.to_le_bytes());
    self.rodata.extend_from_slice(&(byte_len as u32).to_le_bytes());
    self.rodata.extend_from_slice(bytes);

    let tail_pad = (aligned_bytes as usize) - (12 + bytes.len());
    self.rodata.resize(self.rodata.len() + tail_pad, 0);

    let src_addr = obj_addr + 12;
    let loc = (src_addr, byte_len);
    self.string_pool.insert(bytes.to_vec(), loc);
    loc
  }

  pub(crate) fn lookup_string(&self, bytes: &[u8]) -> (i32, i32) {
    if let Some(&loc) = self.string_pool.get(bytes) {
      return loc;
    }
    (HEAP_BASE, 0)
  }

  /// Looks up the 8-byte-aligned static immortal `DESC_STRING` object address in rodata
  /// for a string previously interned via [`Self::intern_string`].
  pub(crate) fn lookup_static_string_obj(&self, bytes: &[u8]) -> Option<i32> {
    self.string_pool.get(bytes).map(|&(src_addr, _)| src_addr - 12)
  }

  /// Interns a 16-byte-aligned static immortal 0-capture `DESC_CLOSURE_SCALAR` object in
  /// linear-memory rodata for `table_idx`:
  ///   `[rc = 0x4000_0000: u32, word1 = (16 << 16) | DESC_CLOSURE_SCALAR: u32, table_idx: u32, 0: u32]`
  /// Returns its byte offset relative to `rodata_base`.
  pub(in crate::perceus_codegen) fn intern_static_closure(&mut self, table_idx: u32) -> i32 {
    if let Some(&offset) = self.static_closures.get(&table_idx) {
      return offset;
    }
    let pad_before = (16 - (self.rodata.len() % 16)) % 16;
    self.rodata.resize(self.rodata.len() + pad_before, 0);

    let offset = self.rodata.len() as i32;
    let word1 = ((MIN_ALLOC_BYTES << 16) | (DESC_CLOSURE_SCALAR & 0xFFFF)) as u32;
    self.rodata.extend_from_slice(&0x4000_0000_u32.to_le_bytes());
    self.rodata.extend_from_slice(&word1.to_le_bytes());
    self.rodata.extend_from_slice(&table_idx.to_le_bytes());
    self.rodata.extend_from_slice(&0_u32.to_le_bytes());

    self.static_closures.insert(table_idx, offset);
    offset
  }

  /// Computes the final linear-memory base address of `self.rodata`.
  /// Matches `mod.rs`: `global_ref_base = rodata_base + ((rodata.len() + 7) & !7)`.
  pub(in crate::perceus_codegen) fn rodata_base(&self) -> i32 {
    self.global_ref_base - (((self.rodata.len() as i32) + 7) & !7)
  }

  /// Looks up the linear-memory address of a static immortal 0-capture `DESC_CLOSURE_SCALAR`
  /// object previously interned via [`Self::intern_static_closure`].
  pub(in crate::perceus_codegen) fn lookup_static_closure_addr(&self, table_idx: u32) -> Option<i32> {
    self.static_closures.get(&table_idx).map(|&offset| self.rodata_base() + offset)
  }

  pub(in crate::perceus_codegen) fn intern_struct_def_id(&mut self, base_key: &str) -> i32 {
    if let Some(&id) = self.struct_def_ids.get(base_key) {
      return id;
    }
    let id = (self.struct_def_ids.len() + 1) as i32;
    self.struct_def_ids.insert(base_key.to_owned(), id);
    id
  }

  pub(in crate::perceus_codegen) fn intern_enum_def_id(&mut self, base_key: &str) -> i32 {
    if let Some(&id) = self.enum_def_ids.get(base_key) {
      return id;
    }
    let id = (self.enum_def_ids.len() + 1) as i32;
    self.enum_def_ids.insert(base_key.to_owned(), id);
    id
  }

  pub(crate) fn resolve_struct_template(
    &self,
    struct_def: Option<&Arc<CalcitStructDef>>,
    ty: &CalcitTypeAnnotation,
  ) -> Option<StructTemplate> {
    if let Some(expanded) = unwrap_schema_alias(ty) {
      return self.resolve_struct_template(struct_def, expanded.as_ref());
    }
    if let CalcitTypeAnnotation::Tuple(items) = ty
      && CalcitTypeAnnotation::homogeneous_tuple_item(items).is_none()
    {
      let fields = items
        .iter()
        .enumerate()
        .map(|(i, it)| StructFieldTemplate {
          tag: EdnTag::new(format!("t{i}")),
          ty: it.clone(),
        })
        .collect();
      return Some(StructTemplate {
        base_key: "calcit.core/Tuple".to_owned(),
        generics: Vec::new(),
        fields,
      });
    }
    if let Some(def) = struct_def {
      let ns = self.struct_namespaces.get(def.name.ref_str()).map(String::as_str);
      return Some(StructTemplate::from_def(def, ns));
    }
    match ty {
      CalcitTypeAnnotation::Struct(def, _) | CalcitTypeAnnotation::StructDef(def) => {
        let ns = self.struct_namespaces.get(def.name.ref_str()).map(String::as_str);
        return Some(StructTemplate::from_def(def, ns));
      }
      CalcitTypeAnnotation::TypeRef(name, _) => {
        let stripped = name.trim_start_matches('\'').trim_start_matches(':');
        if let Some(def) = self.named_structs.get(stripped) {
          let ns = stripped
            .split_once('/')
            .map(|(n, _)| n)
            .or_else(|| self.struct_namespaces.get(def.name.ref_str()).map(String::as_str));
          return Some(StructTemplate::from_def(def, ns));
        }
        if let Some((_, short)) = stripped.rsplit_once('/')
          && let Some(def) = self.named_structs.get(short)
        {
          let ns = self.struct_namespaces.get(short).map(String::as_str);
          return Some(StructTemplate::from_def(def, ns));
        }
        if let Some(builtin) = StructTemplate::builtin_core_struct(stripped) {
          return Some(builtin);
        }
      }
      _ => {}
    }
    ty.resolve_to_struct().map(|def| {
      let ns = self.struct_namespaces.get(def.name.ref_str()).map(String::as_str);
      StructTemplate::from_def(&def, ns)
    })
  }

  pub(crate) fn resolve_enum_template(&self, enum_def: Option<&Arc<CalcitEnumDef>>, ty: &CalcitTypeAnnotation) -> Option<EnumTemplate> {
    if is_anonymous_enum_type_or_def(enum_def, ty) {
      return None;
    }
    if let Some(expanded) = unwrap_schema_alias(ty) {
      return self.resolve_enum_template(enum_def, expanded.as_ref());
    }
    if let Some(def) = enum_def {
      let ns = self.enum_namespaces.get(def.name().ref_str()).map(String::as_str);
      return Some(EnumTemplate::from_def(def, ns));
    }
    match ty {
      CalcitTypeAnnotation::Enum(def, _) | CalcitTypeAnnotation::EnumDef(def) => {
        let ns = self.enum_namespaces.get(def.name().ref_str()).map(String::as_str);
        return Some(EnumTemplate::from_def(def, ns));
      }
      CalcitTypeAnnotation::TypeRef(name, _) => {
        let stripped = name.trim_start_matches('\'').trim_start_matches(':');
        if let Some(def) = self.named_enums.get(stripped) {
          let ns = stripped
            .split_once('/')
            .map(|(n, _)| n)
            .or_else(|| self.enum_namespaces.get(def.name().ref_str()).map(String::as_str));
          return Some(EnumTemplate::from_def(def, ns));
        }
        if let Some((_, short)) = stripped.rsplit_once('/')
          && let Some(def) = self.named_enums.get(short)
        {
          let ns = self.enum_namespaces.get(short).map(String::as_str);
          return Some(EnumTemplate::from_def(def, ns));
        }
        if let Some(builtin) = EnumTemplate::builtin_core_enum(stripped) {
          return Some(builtin);
        }
      }
      _ => {}
    }
    ty.resolve_to_enum().map(|def| {
      let ns = self.enum_namespaces.get(def.name().ref_str()).map(String::as_str);
      EnumTemplate::from_def(&def, ns)
    })
  }

  pub(in crate::perceus_codegen) fn compute_struct_spec(
    &self,
    struct_def: Option<&Arc<CalcitStructDef>>,
    ty: &CalcitTypeAnnotation,
    overrides: Option<StructFieldOverrides<'_>>,
  ) -> Option<(String, String, Vec<StructFieldLayout>)> {
    let tmpl = self.resolve_struct_template(struct_def, ty)?;
    let applied_args = extract_applied_type_args(ty);
    let mut bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
    for (g, arg) in tmpl.generics.iter().zip(applied_args.iter()) {
      bindings.insert(g.clone(), arg.clone());
    }
    let mut fields: Vec<StructFieldLayout> = tmpl
      .fields
      .iter()
      .map(|f| {
        let inst = if bindings.is_empty() {
          f.ty.clone()
        } else {
          f.ty.substitute_type_vars(&bindings)
        };
        let vt = wasm_val_type(inst.as_ref());
        let own = classify_ownership(inst.as_ref());
        StructFieldLayout {
          tag: f.tag.clone(),
          ty: inst,
          val_type: vt,
          ownership: own,
        }
      })
      .collect();
    if let Some(ov_list) = overrides {
      for (tag, vt, own) in ov_list {
        if let Some(slot) = fields.iter_mut().find(|f| &f.tag == tag) {
          slot.val_type = *vt;
          slot.ownership = *own;
        }
      }
    }
    let field_sigs: Vec<String> = fields
      .iter()
      .map(|f| format!("{}({})", f.tag.ref_str(), slot_sig_token(f.val_type, f.ownership)))
      .collect();
    let key = format!("struct:{}:{}", tmpl.base_key, field_sigs.join(","));
    Some((key, tmpl.base_key, fields))
  }

  pub(in crate::perceus_codegen) fn compute_enum_spec(
    &self,
    enum_def: Option<&Arc<CalcitEnumDef>>,
    ty: &CalcitTypeAnnotation,
    variant_override: Option<EnumVariantOverride<'_>>,
  ) -> Option<(String, String, Vec<EnumVariantLayout>)> {
    let tmpl = self.resolve_enum_template(enum_def, ty)?;
    let applied_args = extract_applied_type_args(ty);
    let mut bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
    for (g, arg) in tmpl.generics.iter().zip(applied_args.iter()) {
      bindings.insert(g.clone(), arg.clone());
    }
    let mut variants: Vec<EnumVariantLayout> = tmpl
      .variants
      .iter()
      .map(|v| {
        let mut payload_types = Vec::with_capacity(v.payload_types.len());
        let mut payloads = Vec::with_capacity(v.payload_types.len());
        for pt in &v.payload_types {
          let inst = if bindings.is_empty() {
            pt.clone()
          } else {
            pt.substitute_type_vars(&bindings)
          };
          payloads.push((wasm_val_type(inst.as_ref()), classify_ownership(inst.as_ref())));
          payload_types.push(inst);
        }
        EnumVariantLayout {
          tag: v.tag.clone(),
          payload_types,
          payloads,
        }
      })
      .collect();
    if let Some((ov_tag, ov_hint, ov_payloads)) = variant_override {
      let target_idx = ov_hint
        .filter(|&idx| variants.get(idx).is_some_and(|v| &v.tag == ov_tag))
        .or_else(|| variants.iter().position(|v| &v.tag == ov_tag));
      if let Some(idx) = target_idx
        && variants[idx].payloads.len() == ov_payloads.len()
      {
        for (j, ov_slot) in ov_payloads.iter().enumerate() {
          if !matches!(variants[idx].payload_types[j].as_ref(), CalcitTypeAnnotation::Nullable(_)) {
            variants[idx].payloads[j] = *ov_slot;
          }
        }
      }
    }
    let var_sigs: Vec<String> = variants
      .iter()
      .map(|v| {
        let p_sigs: Vec<&str> = v
          .payloads
          .iter()
          .enumerate()
          .map(|(i, &(vt, own))| {
            if v
              .payload_types
              .get(i)
              .is_some_and(|t| matches!(t.as_ref(), CalcitTypeAnnotation::Nullable(_)))
            {
              "nullable"
            } else if vt == ValType::I32 && !own.is_heap_managed() {
              fn scalar_i32_sig(ty: &CalcitTypeAnnotation) -> &'static str {
                if let Some(expanded) = unwrap_schema_alias(ty) {
                  return scalar_i32_sig(expanded.as_ref());
                }
                match ty {
                  CalcitTypeAnnotation::Bool => "bool",
                  CalcitTypeAnnotation::Tag => "tag",
                  CalcitTypeAnnotation::Nil => "nil",
                  CalcitTypeAnnotation::Unit => "unit",
                  CalcitTypeAnnotation::Never => "never",
                  CalcitTypeAnnotation::StructDef(_) | CalcitTypeAnnotation::OpenFamily(calcit_core::OpenTypeFamily::StructDef) => {
                    "sdef"
                  }
                  CalcitTypeAnnotation::EnumDef(_) | CalcitTypeAnnotation::OpenFamily(calcit_core::OpenTypeFamily::EnumDef) => "edef",
                  _ => "i32s",
                }
              }
              v.payload_types.get(i).map(|t| scalar_i32_sig(t.as_ref())).unwrap_or("i32s")
            } else {
              slot_sig_token(vt, own)
            }
          })
          .collect();
        format!("{}({})", v.tag.ref_str(), p_sigs.join("+"))
      })
      .collect();
    let key = format!("enum:{}:{}", tmpl.base_key, var_sigs.join(","));
    Some((key, tmpl.base_key, variants))
  }

  pub(crate) fn has_func_table(&self) -> bool {
    self.next_table_idx > 0
  }

  pub(crate) fn register_struct_spec(
    &mut self,
    struct_def: Option<&Arc<CalcitStructDef>>,
    ty: &CalcitTypeAnnotation,
    overrides: Option<StructFieldOverrides<'_>>,
  ) -> Option<usize> {
    let (key, base_key, fields) = self.compute_struct_spec(struct_def, ty, overrides)?;
    if let Some(&idx) = self.struct_keys.get(&key) {
      return Some(idx);
    }
    let short_name = base_key.rsplit_once('/').map(|(_, s)| s).unwrap_or(base_key.as_str());
    let short_name_tag_id = self.intern_tag(&EdnTag::new(short_name));
    let struct_def_id = self.intern_struct_def_id(&base_key);
    let field_tag_ids: Vec<i32> = fields.iter().map(|f| self.intern_tag(&f.tag)).collect();
    let desc_id = self.alloc_desc_id();
    let header_bytes = if base_key == "calcit.core/Tuple" { 16 } else { 8 };
    let total_bytes = (header_bytes + (fields.len() as i32) * 8).max(MIN_ALLOC_BYTES);
    let size_tag = compute_header_size_tag(total_bytes);
    let kind_and_size = (size_tag << 16) | (desc_id & 0xFFFF);
    let idx = self.structs.len();
    let field_types: Vec<Arc<CalcitTypeAnnotation>> = fields.iter().map(|f| f.ty.clone()).collect();
    self.structs.push(StructLayout {
      desc_id,
      base_key,
      short_name_tag_id,
      struct_def_id,
      field_tag_ids,
      fields,
      total_bytes,
      kind_and_size,
    });
    self.struct_keys.insert(key, idx);
    for ft in field_types {
      if !matches!(ft.as_ref(), CalcitTypeAnnotation::TypeVar(_)) {
        self.collect_type(ft.as_ref());
      }
    }
    Some(idx)
  }

  pub(crate) fn register_enum_spec(
    &mut self,
    enum_def: Option<&Arc<CalcitEnumDef>>,
    ty: &CalcitTypeAnnotation,
    variant_override: Option<EnumVariantOverride<'_>>,
  ) -> Option<usize> {
    let (key, base_key, variants) = self.compute_enum_spec(enum_def, ty, variant_override)?;
    if let Some(&idx) = self.enum_keys.get(&key) {
      return Some(idx);
    }
    let desc_id = self.alloc_desc_id();
    let enum_def_id = self.intern_enum_def_id(&base_key);
    let max_arity = variants.iter().map(|v| v.payloads.len()).max().unwrap_or(0);
    let total_bytes = (16 + (max_arity as i32) * 8).max(MIN_ALLOC_BYTES);
    let size_tag = compute_header_size_tag(total_bytes);
    let kind_and_size = (size_tag << 16) | (desc_id & 0xFFFF);
    let idx = self.enums.len();
    let payload_types: Vec<Arc<CalcitTypeAnnotation>> = variants.iter().flat_map(|v| v.payload_types.iter().cloned()).collect();
    self.enums.push(EnumLayout {
      desc_id,
      enum_def_id,
      base_key,
      variants,
      total_bytes,
      kind_and_size,
    });
    self.enum_keys.insert(key, idx);
    for pt in payload_types {
      if !matches!(pt.as_ref(), CalcitTypeAnnotation::TypeVar(_)) {
        self.collect_type(pt.as_ref());
      }
    }
    Some(idx)
  }

  pub(crate) fn lookup_struct_spec(
    &self,
    struct_def: Option<&Arc<CalcitStructDef>>,
    ty: &CalcitTypeAnnotation,
    overrides: Option<StructFieldOverrides<'_>>,
  ) -> Option<&StructLayout> {
    let (key, _, _) = self.compute_struct_spec(struct_def, ty, overrides)?;
    self.struct_keys.get(&key).map(|&idx| &self.structs[idx])
  }

  pub(crate) fn lookup_enum_spec(
    &self,
    enum_def: Option<&Arc<CalcitEnumDef>>,
    ty: &CalcitTypeAnnotation,
    variant_override: Option<EnumVariantOverride<'_>>,
  ) -> Option<&EnumLayout> {
    let (key, _, _) = self.compute_enum_spec(enum_def, ty, variant_override)?;
    self.enum_keys.get(&key).map(|&idx| &self.enums[idx])
  }

  pub(in crate::perceus_codegen) fn register_closure_spec(&mut self, captures: &[(ValType, RcOwnershipClass)]) -> usize {
    let cap_sigs: Vec<&str> = captures.iter().map(|&(vt, own)| slot_sig_token(vt, own)).collect();
    let key = format!("closure:{}", cap_sigs.join(","));
    if let Some(&idx) = self.closure_keys.get(&key) {
      return idx;
    }
    let has_heap = captures.iter().any(|(_, own)| own.is_heap_managed());
    let desc_id = if has_heap { self.alloc_desc_id() } else { DESC_CLOSURE_SCALAR };
    let total_bytes = (16 + (captures.len() as i32) * 8).max(MIN_ALLOC_BYTES);
    let size_tag = compute_header_size_tag(total_bytes);
    let kind_and_size = (size_tag << 16) | (desc_id & 0xFFFF);
    let idx = self.closures.len();
    self.closures.push(ClosureLayout {
      desc_id,
      captures: captures.to_vec(),
      total_bytes,
      kind_and_size,
    });
    self.closure_keys.insert(key, idx);
    idx
  }

  pub(in crate::perceus_codegen) fn register_global_fn_wrapper(&mut self, ns: &str, def_name: &str) -> Option<u32> {
    let key = (ns.to_owned(), def_name.to_owned());
    if !self.known_user_fns.contains(&key) {
      return None;
    }
    if let Some(&idx) = self.global_wrapper_by_target.get(&key) {
      return Some(self.global_fn_wrappers[idx].table_idx);
    }
    let table_idx = self.next_table_idx;
    self.next_table_idx += 1;
    let idx = self.global_fn_wrappers.len();
    self.global_fn_wrappers.push(GlobalFnWrapper {
      target_ns: ns.to_owned(),
      target_def: def_name.to_owned(),
      table_idx,
    });
    self.global_wrapper_by_target.insert(key, idx);
    self.intern_static_closure(table_idx);
    Some(table_idx)
  }

  pub(in crate::perceus_codegen) fn trait_canonical_key(&self, trait_def: &CalcitTrait) -> String {
    if let Some(def_ref) = trait_def.definition_ref.as_deref() {
      return def_ref.trim_start_matches('\'').to_owned();
    }
    let raw = trait_def.name.ref_str().trim_start_matches(':').trim_start_matches('\'');
    if raw.contains('/') {
      return raw.to_owned();
    }
    if let Some(ns) = self.trait_namespaces.get(raw) {
      return format!("{ns}/{raw}");
    }
    raw.to_owned()
  }

  pub(crate) fn monomorphized_type_key(&self, ty: &CalcitTypeAnnotation, depth: usize) -> Option<String> {
    if depth > 32 {
      return None;
    }
    if let Some(expanded) = unwrap_schema_alias(ty) {
      return self.monomorphized_type_key(expanded.as_ref(), depth + 1);
    }
    match ty {
      CalcitTypeAnnotation::Never => Some("never".to_owned()),
      CalcitTypeAnnotation::Nil => Some("nil".to_owned()),
      CalcitTypeAnnotation::Unit => Some("unit".to_owned()),
      CalcitTypeAnnotation::Bool => Some("bool".to_owned()),
      CalcitTypeAnnotation::Number => Some("number".to_owned()),
      CalcitTypeAnnotation::Numeric(kind) => Some(format!("numeric:{}", kind.tag_name())),
      CalcitTypeAnnotation::String => Some("string".to_owned()),
      CalcitTypeAnnotation::Symbol => Some("symbol".to_owned()),
      CalcitTypeAnnotation::Tag => Some("tag".to_owned()),
      CalcitTypeAnnotation::Buffer => Some("buffer".to_owned()),
      CalcitTypeAnnotation::BufList(elem) => {
        let inner = self.monomorphized_type_key(elem.as_ref(), depth + 1)?;
        Some(format!("buf-list<{inner}>"))
      }
      CalcitTypeAnnotation::CirruQuote => Some("cirru-quote".to_owned()),
      CalcitTypeAnnotation::EnumDef(_) => Some("enum-def".to_owned()),
      CalcitTypeAnnotation::StructDef(_) => Some("struct-def".to_owned()),
      CalcitTypeAnnotation::OpenFamily(f) => Some(format!("custom-tag:{}", f.tag_name())),
      CalcitTypeAnnotation::Any => Some("any".to_owned()),
      CalcitTypeAnnotation::List(elem) => {
        let inner = self.monomorphized_type_key(elem.as_ref(), depth + 1)?;
        Some(format!("list<{inner}>"))
      }
      CalcitTypeAnnotation::Set(elem) => {
        let inner = self.monomorphized_type_key(elem.as_ref(), depth + 1)?;
        Some(format!("set<{inner}>"))
      }
      CalcitTypeAnnotation::Map(k, v) => {
        let k_key = self.monomorphized_type_key(k.as_ref(), depth + 1)?;
        let v_key = self.monomorphized_type_key(v.as_ref(), depth + 1)?;
        Some(format!("map<{k_key},{v_key}>"))
      }
      CalcitTypeAnnotation::Tuple(items) => {
        let mut parts = Vec::with_capacity(items.len());
        for item in items.iter() {
          parts.push(self.monomorphized_type_key(item.as_ref(), depth + 1)?);
        }
        Some(format!("tuple<{}>", parts.join(",")))
      }
      CalcitTypeAnnotation::Ref(elem, _) => {
        let inner = self.monomorphized_type_key(elem.as_ref(), depth + 1)?;
        Some(format!("ref<{inner}>"))
      }
      CalcitTypeAnnotation::Nullable(elem) => {
        let inner = self.monomorphized_type_key(elem.as_ref(), depth + 1)?;
        Some(format!("nullable<{inner}>"))
      }
      CalcitTypeAnnotation::DynTrait(trait_def) => Some(format!("dyn:{}", self.trait_canonical_key(trait_def))),
      CalcitTypeAnnotation::Fn(sig) if sig.generics.is_empty() && sig.cases.is_empty() => {
        let kind_tag = match sig.fn_kind {
          calcit_core::calcit::SchemaKind::Fn => "fn",
          calcit_core::calcit::SchemaKind::Macro => "macro",
        };
        let mut params = Vec::with_capacity(sig.arg_types.len());
        for arg in &sig.arg_types {
          params.push(self.monomorphized_type_key(arg.as_ref(), depth + 1)?);
        }
        let rest_part = match &sig.rest_type {
          Some(rest_ty) => format!("&{}", self.monomorphized_type_key(rest_ty.as_ref(), depth + 1)?),
          None => String::new(),
        };
        let arity_part = match &sig.runtime_arity {
          Some(arity) => match arity.max {
            Some(max) => format!("@{}..={max}", arity.min),
            None => format!("@{}..", arity.min),
          },
          None => String::new(),
        };
        let mut feats: Vec<&str> = sig.features.iter().map(EdnTag::ref_str).collect();
        feats.sort_unstable();
        let feat_part = if feats.is_empty() {
          String::new()
        } else {
          format!("{{{}}}", feats.join(","))
        };
        let ret = self.monomorphized_type_key(sig.return_type.as_ref(), depth + 1)?;
        Some(format!(
          "{kind_tag}<({};{rest_part}){arity_part}{feat_part}->{ret}>",
          params.join(",")
        ))
      }
      _ => {
        if let Some(tmpl) = self.resolve_struct_template(None, ty) {
          let applied = extract_applied_type_args(ty);
          if applied.len() != tmpl.generics.len() {
            return None;
          }
          let mut encoded = Vec::with_capacity(applied.len());
          for arg in &applied {
            encoded.push(self.monomorphized_type_key(arg.as_ref(), depth + 1)?);
          }
          return Some(format!("struct:{}[{}]", tmpl.base_key, encoded.join(",")));
        }
        if let Some(tmpl) = self.resolve_enum_template(None, ty) {
          let applied = extract_applied_type_args(ty);
          if applied.len() != tmpl.generics.len() {
            return None;
          }
          let mut encoded = Vec::with_capacity(applied.len());
          for arg in &applied {
            encoded.push(self.monomorphized_type_key(arg.as_ref(), depth + 1)?);
          }
          return Some(format!("enum:{}[{}]", tmpl.base_key, encoded.join(",")));
        }
        if let Some(union_def) = resolve_union_def(ty) {
          if let Some(def_ref) = union_def.definition_ref() {
            return Some(format!("union:{def_ref}"));
          }
          if let Ok(members) = union_def.checked_members() {
            let mut keys = Vec::with_capacity(members.len());
            for member in members {
              keys.push(self.monomorphized_type_key(member.annotation.as_ref(), depth + 1)?);
            }
            keys.sort();
            keys.dedup();
            return Some(format!("union:{}[{}]", union_def.name.ref_str(), keys.join(",")));
          }
        }
        calcit_core::calcit::canonical_type_key(ty, None).ok()
      }
    }
  }

  pub(in crate::perceus_codegen) fn resolve_canonical_any_key(
    &self,
    ty: &CalcitTypeAnnotation,
    precomputed_key: &str,
  ) -> Option<String> {
    if ty_contains_fn(ty) {
      if !precomputed_key.is_empty() {
        return Some(precomputed_key.to_owned());
      }
      if let Ok(key) = calcit_core::calcit::canonical_type_key(ty, None) {
        return Some(key);
      }
    }
    if let Some(key) = self.monomorphized_type_key(ty, 0) {
      return Some(key);
    }
    (!precomputed_key.is_empty()).then(|| precomputed_key.to_owned())
  }

  pub(in crate::perceus_codegen) fn intern_any_type_id(&mut self, key: String) -> i32 {
    if let Some(&id) = self.any_type_ids.get(&key) {
      return id;
    }
    let id = (self.any_type_ids.len() + 1) as i32;
    self.any_type_ids.insert(key, id);
    id
  }

  pub(crate) fn lookup_any_type_id(&self, ty: &CalcitTypeAnnotation, precomputed_key: &str) -> Option<i32> {
    let key = self.resolve_canonical_any_key(ty, precomputed_key)?;
    self.any_type_ids.get(&key).copied()
  }

  pub(crate) fn register_union_scalar_any_box(&mut self, ty: &CalcitTypeAnnotation) {
    let canonical_ty = match ty {
      CalcitTypeAnnotation::Numeric(_) => CalcitTypeAnnotation::Number,
      other => other.clone(),
    };
    self.uses_any_box = true;
    if let Some(key) = self.resolve_canonical_any_key(&canonical_ty, "") {
      let tag_id = self.intern_any_type_id(key);
      self.boxed_any_types.entry(tag_id).or_insert_with(|| Arc::new(canonical_ty));
    }
  }

  pub(crate) fn lookup_any_id_by_canonical_key(&self, key: &str) -> Option<i32> {
    self.any_type_ids.get(key).copied()
  }

  pub(in crate::perceus_codegen) fn resolve_nominal_base_key(&self, ty: &CalcitTypeAnnotation) -> Option<String> {
    if let Some(tmpl) = self.resolve_struct_template(None, ty) {
      return Some(format!("struct:{}", tmpl.base_key));
    }
    if let Some(tmpl) = self.resolve_enum_template(None, ty) {
      return Some(format!("enum:{}", tmpl.base_key));
    }
    None
  }

  pub(in crate::perceus_codegen) fn resolve_short_receiver_type_in_ns(
    &self,
    ns: &str,
    type_short: &str,
  ) -> Option<Arc<CalcitTypeAnnotation>> {
    match type_short {
      "Number" => return Some(Arc::new(CalcitTypeAnnotation::Number)),
      "String" => return Some(Arc::new(CalcitTypeAnnotation::String)),
      "Bool" => return Some(Arc::new(CalcitTypeAnnotation::Bool)),
      "Tag" => return Some(Arc::new(CalcitTypeAnnotation::Tag)),
      "Nil" => return Some(Arc::new(CalcitTypeAnnotation::Nil)),
      "Unit" => return Some(Arc::new(CalcitTypeAnnotation::Unit)),
      _ => {
        if let Some(num_ty) = calcit_core::calcit::CalcitNumericRefinement::from_name(type_short) {
          return Some(Arc::new(CalcitTypeAnnotation::Numeric(num_ty)));
        }
      }
    }
    let qualified = format!("{ns}/{type_short}");
    if let Some(s) = self.named_structs.get(&qualified) {
      return Some(Arc::new(CalcitTypeAnnotation::struct_type(s.clone())));
    }
    if let Some(e) = self.named_enums.get(&qualified) {
      return Some(Arc::new(CalcitTypeAnnotation::enum_type(e.clone())));
    }
    if let Some((target_ns, target_def)) = calcit_core::program::resolve_type_name_in_ns(ns, type_short) {
      let imported_q = format!("{target_ns}/{target_def}");
      if let Some(s) = self.named_structs.get(&imported_q) {
        return Some(Arc::new(CalcitTypeAnnotation::struct_type(s.clone())));
      }
      if let Some(e) = self.named_enums.get(&imported_q) {
        return Some(Arc::new(CalcitTypeAnnotation::enum_type(e.clone())));
      }
      let cand = CalcitTypeAnnotation::TypeRef(Arc::from(imported_q.as_str()), Arc::new(Vec::new()));
      if let Some(exp) = unwrap_schema_alias(&cand) {
        return Some(exp);
      }
    }
    if let Some(s) = self.named_structs.get(type_short) {
      return Some(Arc::new(CalcitTypeAnnotation::struct_type(s.clone())));
    }
    if let Some(e) = self.named_enums.get(type_short) {
      return Some(Arc::new(CalcitTypeAnnotation::enum_type(e.clone())));
    }
    let cand = CalcitTypeAnnotation::TypeRef(Arc::from(qualified.as_str()), Arc::new(Vec::new()));
    unwrap_schema_alias(&cand)
  }

  pub(in crate::perceus_codegen) fn collect_trait_method_slots(
    &self,
    trait_def: &Arc<CalcitTrait>,
    visited_traits: &mut HashSet<String>,
    seen_methods: &mut HashSet<String>,
    out: &mut Vec<TraitMethodSlot>,
  ) {
    let full = self.resolve_full_trait(trait_def);
    let declaring_trait_key = self.trait_canonical_key(full);
    if !visited_traits.insert(declaring_trait_key.clone()) {
      return;
    }
    for (m_tag, m_ty) in full.methods.iter().zip(full.method_types.iter()) {
      let clean = m_tag.ref_str().trim_start_matches('.').trim_start_matches(':').to_owned();
      if seen_methods.insert(clean.clone())
        && let Some(sig) = m_ty.resolve_to_fn()
      {
        out.push(TraitMethodSlot {
          declaring_trait: full.clone(),
          declaring_trait_key: declaring_trait_key.clone(),
          method_name: clean,
          method_sig: sig,
        });
      }
    }
    for req in full.requires.iter() {
      self.collect_trait_method_slots(req, visited_traits, seen_methods, out);
    }
  }

  pub(in crate::perceus_codegen) fn trait_method_slots(&self, trait_def: &Arc<CalcitTrait>) -> Vec<TraitMethodSlot> {
    let mut visited_traits = HashSet::new();
    let mut seen_methods = HashSet::new();
    let mut out = Vec::new();
    self.collect_trait_method_slots(trait_def, &mut visited_traits, &mut seen_methods, &mut out);
    out
  }

  pub(in crate::perceus_codegen) fn lookup_impl_method_for_exact_trait(
    &self,
    type_key: Option<&str>,
    base_key: Option<&str>,
    trait_key: &str,
    clean_method: &str,
  ) -> Option<&ImplMethodTarget> {
    if let Some(tk) = type_key
      && let Some(target) = self
        .impl_methods_by_type_trait
        .get(&(tk.to_owned(), trait_key.to_owned(), clean_method.to_owned()))
    {
      return Some(target);
    }
    if let Some(bk) = base_key
      && let Some(target) = self
        .impl_methods_by_type_trait
        .get(&(bk.to_owned(), trait_key.to_owned(), clean_method.to_owned()))
    {
      return Some(target);
    }
    None
  }

  pub(in crate::perceus_codegen) fn lookup_impl_method_target(
    &self,
    recv_ty: &CalcitTypeAnnotation,
    trait_hint: Option<&str>,
    clean_method: &str,
  ) -> Option<&ImplMethodTarget> {
    let type_key = self.monomorphized_type_key(recv_ty, 0);
    let base_key = self.resolve_nominal_base_key(recv_ty);
    if let Some(t_key) = trait_hint {
      if let Some(target) = self.lookup_impl_method_for_exact_trait(type_key.as_deref(), base_key.as_deref(), t_key, clean_method) {
        return Some(target);
      }
      if let Some(trait_arc) = self
        .named_traits
        .get(t_key)
        .or_else(|| t_key.rsplit_once('/').and_then(|(_, short)| self.named_traits.get(short)))
      {
        for slot in self.trait_method_slots(trait_arc) {
          if slot.method_name == clean_method
            && slot.declaring_trait_key != t_key
            && let Some(target) =
              self.lookup_impl_method_for_exact_trait(type_key.as_deref(), base_key.as_deref(), &slot.declaring_trait_key, clean_method)
          {
            return Some(target);
          }
        }
      }
      return None;
    }
    if let Some(tk) = type_key
      && let Some(target) = self.impl_methods_by_type_name.get(&(tk, clean_method.to_owned()))
    {
      return Some(target);
    }
    if let Some(bk) = base_key
      && let Some(target) = self.impl_methods_by_type_name.get(&(bk, clean_method.to_owned()))
    {
      return Some(target);
    }
    None
  }

  pub(in crate::perceus_codegen) fn resolve_full_trait<'b>(&'b self, trait_def: &'b Arc<CalcitTrait>) -> &'b Arc<CalcitTrait> {
    if !trait_def.methods.is_empty() || !trait_def.requires.is_empty() {
      return trait_def;
    }
    let key = self.trait_canonical_key(trait_def);
    if let Some(full) = self.named_traits.get(&key) {
      return full;
    }
    if let Some((_, short)) = key.rsplit_once('/')
      && let Some(full) = self.named_traits.get(short)
    {
      return full;
    }
    trait_def
  }

  fn normalize_dyn_concrete_ty(ty: &Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
    if let Some(expanded) = unwrap_schema_alias(ty.as_ref()) {
      return Self::normalize_dyn_concrete_ty(&expanded);
    }
    match ty.as_ref() {
      CalcitTypeAnnotation::Numeric(_) => Arc::new(CalcitTypeAnnotation::Number),
      CalcitTypeAnnotation::List(elem) => Arc::new(CalcitTypeAnnotation::List(Self::normalize_dyn_concrete_ty(elem))),
      CalcitTypeAnnotation::Set(elem) => Arc::new(CalcitTypeAnnotation::Set(Self::normalize_dyn_concrete_ty(elem))),
      CalcitTypeAnnotation::BufList(elem) => Arc::new(CalcitTypeAnnotation::BufList(Self::normalize_dyn_concrete_ty(elem))),
      CalcitTypeAnnotation::Nullable(elem) => Arc::new(CalcitTypeAnnotation::Nullable(Self::normalize_dyn_concrete_ty(elem))),
      CalcitTypeAnnotation::Variadic(elem) => Arc::new(CalcitTypeAnnotation::Variadic(Self::normalize_dyn_concrete_ty(elem))),
      CalcitTypeAnnotation::Ref(elem, note) => Arc::new(CalcitTypeAnnotation::Ref(Self::normalize_dyn_concrete_ty(elem), *note)),
      CalcitTypeAnnotation::Map(k, v) => Arc::new(CalcitTypeAnnotation::Map(
        Self::normalize_dyn_concrete_ty(k),
        Self::normalize_dyn_concrete_ty(v),
      )),
      CalcitTypeAnnotation::Tuple(items) => Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(
        items.iter().map(Self::normalize_dyn_concrete_ty).collect(),
      ))),
      CalcitTypeAnnotation::Struct(def, args) if !args.is_empty() => Arc::new(CalcitTypeAnnotation::Struct(
        def.clone(),
        Arc::new(args.iter().map(Self::normalize_dyn_concrete_ty).collect()),
      )),
      CalcitTypeAnnotation::Enum(def, args) if !args.is_empty() => Arc::new(CalcitTypeAnnotation::Enum(
        def.clone(),
        Arc::new(args.iter().map(Self::normalize_dyn_concrete_ty).collect()),
      )),
      CalcitTypeAnnotation::TypeRef(name, args) if !args.is_empty() => Arc::new(CalcitTypeAnnotation::TypeRef(
        name.clone(),
        Arc::new(args.iter().map(Self::normalize_dyn_concrete_ty).collect()),
      )),
      _ => ty.clone(),
    }
  }

  pub(in crate::perceus_codegen) fn register_dyn_box(
    &mut self,
    trait_def: &Arc<CalcitTrait>,
    concrete_ty: &Arc<CalcitTypeAnnotation>,
  ) -> Option<u32> {
    let norm_ty = Self::normalize_dyn_concrete_ty(concrete_ty);
    let dyn_display = format!("(&dyn {})", trait_def.name);
    self.intern_string(dyn_display.as_bytes());
    let trait_key = self.trait_canonical_key(trait_def);
    if let CalcitTypeAnnotation::DynTrait(inner_trait) = norm_ty.as_ref()
      && self.trait_canonical_key(inner_trait) == trait_key
    {
      return None;
    }
    let concrete_key = self.monomorphized_type_key(norm_ty.as_ref(), 0)?;
    let methods = self.trait_method_slots(trait_def);
    let info = self.dyn_traits.entry(trait_key.clone()).or_insert_with(|| DynTraitInfo {
      trait_key,
      methods,
      vtables: Vec::new(),
      vtable_by_type: HashMap::new(),
      vtable_base: 0,
      table_base: 0,
    });
    if let Some(&vtable_id) = info.vtable_by_type.get(&concrete_key) {
      return Some(vtable_id);
    }
    let vtable_id = info.vtables.len() as u32;
    info.vtables.push(DynVtableEntry {
      concrete_key: concrete_key.clone(),
      concrete_ty: norm_ty,
    });
    info.vtable_by_type.insert(concrete_key, vtable_id);
    Some(vtable_id)
  }

  pub(in crate::perceus_codegen) fn lookup_dyn_vtable_id(
    &self,
    trait_def: &CalcitTrait,
    concrete_ty: &CalcitTypeAnnotation,
  ) -> Option<u32> {
    let trait_key = self.trait_canonical_key(trait_def);
    let norm_ty = Self::normalize_dyn_concrete_ty(&Arc::new(concrete_ty.clone()));
    let concrete_key = self.monomorphized_type_key(norm_ty.as_ref(), 0)?;
    self
      .dyn_traits
      .get(&trait_key)
      .and_then(|info| info.vtable_by_type.get(&concrete_key).map(|&local_id| info.vtable_base + local_id))
  }

  pub(in crate::perceus_codegen) fn finalize_dyn_vtables(&mut self) {
    let mut trampolines = Vec::new();
    let mut next_vtable_base = 0u32;
    for info in self.dyn_traits.values_mut() {
      let method_count = info.methods.len() as u32;
      let vtable_count = info.vtables.len() as u32;
      info.vtable_base = next_vtable_base;
      next_vtable_base += vtable_count;
      info.table_base = self.next_table_idx;
      self.next_table_idx += vtable_count * method_count;
      for (vtable_id, vt_entry) in info.vtables.iter().enumerate() {
        for (slot_idx, slot) in info.methods.iter().enumerate() {
          let _ = &slot.declaring_trait;
          let table_idx = info.table_base + (vtable_id as u32) * method_count + (slot_idx as u32);
          trampolines.push(DynVtableTrampoline {
            table_idx,
            trait_key: info.trait_key.clone(),
            declaring_trait_key: slot.declaring_trait_key.clone(),
            method_name: slot.method_name.clone(),
            method_sig: slot.method_sig.clone(),
            concrete_key: vt_entry.concrete_key.clone(),
            concrete_ty: vt_entry.concrete_ty.clone(),
          });
        }
      }
    }
    self.dyn_trampolines = trampolines;
  }
}

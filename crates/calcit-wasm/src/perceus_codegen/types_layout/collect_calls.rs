//! Call-expression (`CallDirect`, `CallProc`, `CallMethod`) pre-scan collection for `TypeRegistry`.

use super::super::*;

fn is_heap_type(ty: &CalcitTypeAnnotation) -> bool {
  classify_ownership(ty).is_heap_managed()
}

fn expr_is_heap_managed(expr: &PerceusExpr, local_types: &mut LocalEffTypeMap) -> bool {
  let eff = resolve_effective_expr_type(expr, local_types);
  effective_ownership(expr.ownership, eff.as_ref()).is_heap_managed()
}

fn ty_has_heap_list_elem(ty: &CalcitTypeAnnotation) -> bool {
  extract_list_elem_type(ty).is_some_and(|et| is_heap_type(et.as_ref()))
}

fn ty_has_heap_set_elem(ty: &CalcitTypeAnnotation) -> bool {
  extract_set_elem_type(ty).is_some_and(|et| is_heap_type(et.as_ref()))
}

fn ty_has_heap_map_kv(ty: &CalcitTypeAnnotation) -> bool {
  extract_map_kv_types(ty).is_some_and(|(kt, vt)| is_heap_type(kt.as_ref()) || is_heap_type(vt.as_ref()))
}

fn expr_has_heap_list_elem(expr: &PerceusExpr, local_types: &mut LocalEffTypeMap) -> bool {
  let eff = resolve_effective_expr_type(expr, local_types);
  ty_has_heap_list_elem(eff.as_ref())
}

fn expr_has_heap_set_elem(expr: &PerceusExpr, local_types: &mut LocalEffTypeMap) -> bool {
  let eff = resolve_effective_expr_type(expr, local_types);
  ty_has_heap_set_elem(eff.as_ref())
}

fn expr_has_heap_map_kv(expr: &PerceusExpr, local_types: &mut LocalEffTypeMap) -> bool {
  let eff = resolve_effective_expr_type(expr, local_types);
  ty_has_heap_map_kv(eff.as_ref())
}

impl TypeRegistry {
  pub(super) fn collect_call_direct_expr(
    &mut self,
    owner: &str,
    callee_ns: &Arc<str>,
    callee_def: &Arc<str>,
    args: &[PerceusExpr],
    eff_expr_ty: &Arc<CalcitTypeAnnotation>,
    local_types: &mut LocalEffTypeMap,
  ) {
    if callee_ns.as_ref() == "calcit.core" {
      if matches!(callee_def.as_ref(), "nth" | "first" | "last" | "get")
        && let Some(first_arg) = args.first()
      {
        let recv_eff = resolve_effective_expr_type(first_arg, local_types);
        if let Some(elem_ty) = extract_list_elem_type(recv_eff.as_ref()) {
          self.collect_option_for_elem(elem_ty);
        } else if matches!(recv_eff.as_ref(), CalcitTypeAnnotation::String) && matches!(callee_def.as_ref(), "first" | "nth") {
          self.collect_option_for_elem(Arc::new(CalcitTypeAnnotation::String));
        } else if callee_def.as_ref() == "get"
          && let Some((_, val_ty)) = extract_map_kv_types(recv_eff.as_ref())
        {
          self.collect_option_for_elem(val_ty);
        }
      }
      if matches!(callee_def.as_ref(), "reverse" | "rest" | "slice" | "concat" | "dissoc" | "assoc")
        && args.iter().any(|a| expr_has_heap_list_elem(a, local_types))
      {
        self.uses_heap_list = true;
      }
      if matches!(callee_def.as_ref(), "union" | "difference" | "intersection")
        && args.iter().any(|a| expr_has_heap_set_elem(a, local_types))
      {
        self.uses_heap_set = true;
      }
      if callee_def.as_ref() == "merge" && args.iter().any(|a| expr_has_heap_map_kv(a, local_types)) {
        self.uses_heap_map = true;
      }
      if matches!(callee_def.as_ref(), "println" | "echo" | "eprintln") {
        self.uses_stdio_line = true;
      }
      if matches!(
        callee_def.as_ref(),
        "str" | "to-string" | "println" | "echo" | "eprintln" | "replace" | "join-string" | "&apply-proc"
      ) {
        self.uses_str_format = true;
      }
      if matches!(callee_def.as_ref(), "try-parse-cirru-edn-as" | "parse-cirru-edn-as") {
        self.intern_string(b"EDN decode error");
        if !matches!(args.get(1).map(|a| &a.kind), Some(PerceusExprKind::Literal(TypedLiteral::Str(_))))
          && let Some(PerceusExpr {
            kind: PerceusExprKind::Literal(TypedLiteral::Str(s)),
            ..
          }) = args.first()
        {
          match cirru_edn::parse(s) {
            Ok(edn) => self.collect_edn_value(&edn),
            Err(e) => {
              self.intern_string(e.to_string().as_bytes());
            }
          }
        }
      }
      if matches!(callee_def.as_ref(), "find")
        && let Some(first_arg) = args.first()
        && let Some(elem_ty) = extract_list_elem_type(resolve_effective_expr_type(first_arg, local_types).as_ref())
      {
        self.collect_option_for_elem(elem_ty);
      }
      if matches!(callee_def.as_ref(), "str-spaced" | "&str-spaced") {
        self.intern_string(b" ");
      }
      if matches!(
        callee_def.as_ref(),
        "find-index" | "str-find-index" | "&list:max" | "&set:max" | "&list:min" | "&set:min"
      ) || (matches!(callee_def.as_ref(), "min" | "max") && args.len() == 1)
      {
        self.collect_option_for_elem(Arc::new(CalcitTypeAnnotation::Number));
      }
      if callee_def.as_ref() == "mapcat"
        && extract_list_elem_type(eff_expr_ty.as_ref()).is_some_and(|et| classify_ownership(et.as_ref()).is_heap_managed())
      {
        self.uses_heap_list = true;
      }
      if matches!(
        callee_def.as_ref(),
        "butlast"
          | "sort"
          | "sort-by"
          | "&list:sort-by"
          | "map-indexed"
          | "destruct-list"
          | "range"
          | "repeat"
          | "split"
          | "split-lines"
      ) {
        if matches!(callee_def.as_ref(), "split" | "split-lines") {
          self.uses_heap_list = true;
        } else if callee_def.as_ref() == "repeat" {
          if let Some(first_arg) = args.first()
            && classify_ownership(resolve_effective_expr_type(first_arg, local_types).as_ref()).is_heap_managed()
          {
            self.uses_heap_list = true;
          }
        } else if let Some(first_arg) = args.first() {
          let a_eff = resolve_effective_expr_type(first_arg, local_types);
          if extract_list_elem_type(a_eff.as_ref()).is_some_and(|et| classify_ownership(et.as_ref()).is_heap_managed()) {
            self.uses_heap_list = true;
          }
        }
        if extract_list_elem_type(eff_expr_ty.as_ref()).is_some_and(|et| classify_ownership(et.as_ref()).is_heap_managed()) {
          self.uses_heap_list = true;
        }
      }
      if callee_def.as_ref() == "filter-map-kv"
        && let Some((kt, vt)) = extract_map_kv_types(eff_expr_ty.as_ref())
        && (classify_ownership(kt.as_ref()).is_heap_managed() || classify_ownership(vt.as_ref()).is_heap_managed())
      {
        self.uses_heap_map = true;
      }
      if callee_def.as_ref() == "to-pairs" {
        self.uses_heap_set = true;
        if let Some(elem_ty) = extract_set_elem_type(eff_expr_ty.as_ref()) {
          self.collect_type(elem_ty.as_ref());
        }
      }
      if callee_def.as_ref() == "update" {
        self.uses_any_box = true;
        self.uses_anon_enum = true;
        self.uses_heap_list = true;
        self.uses_heap_map = true;
        if let Some(key) = self.resolve_canonical_any_key(&CalcitTypeAnnotation::Number, "") {
          self.intern_any_type_id(key);
        }
      }
      if callee_def.as_ref() == "option:ok-or" {
        self.collect_type(eff_expr_ty.as_ref());
      }
      if callee_def.as_ref() == "decode-map-as" {
        self.uses_any_box = true;
        if let Some(key) = self.resolve_canonical_any_key(eff_expr_ty.as_ref(), "") {
          self.intern_any_type_id(key);
        }
      }
      if let Some(refinement) = numeric_refinement_for_core_converter(callee_def.as_ref()) {
        self.collect_type(eff_expr_ty.as_ref());
        let fallback_res = CalcitTypeAnnotation::TypeRef(
          Arc::from("calcit.core/Result"),
          Arc::new(vec![
            Arc::new(CalcitTypeAnnotation::Numeric(refinement)),
            Arc::new(CalcitTypeAnnotation::String),
          ]),
        );
        self.collect_type(&fallback_res);
        let err_msg = format!("{callee_def}: value out of range");
        self.intern_string(err_msg.as_bytes());
      }
      if callee_def.as_ref() == "try-parse-cirru-edn-as" {
        self.collect_type(eff_expr_ty.as_ref());
        if let Some(ok_ty) = extract_applied_type_args(eff_expr_ty.as_ref()).into_iter().next() {
          self.collect_type(ok_ty.as_ref());
        }
        if !matches!(args.get(1).map(|a| &a.kind), Some(PerceusExprKind::Literal(TypedLiteral::Str(_))))
          && let Some(PerceusExpr {
            kind: PerceusExprKind::Literal(TypedLiteral::Str(edn_text)),
            ..
          }) = args.first()
        {
          match cirru_edn::parse(edn_text) {
            Ok(edn_val) => self.collect_edn_value(&edn_val),
            Err(err) => {
              self.intern_string(err.to_string().as_bytes());
            }
          }
        }
      }
      if callee_def.as_ref() == "&tuple" {
        self.register_struct_spec(None, eff_expr_ty.as_ref(), None);
        if extract_list_elem_type(eff_expr_ty.as_ref()).is_some_and(|et| classify_ownership(et.as_ref()).is_heap_managed()) {
          self.uses_heap_list = true;
        }
      }
      if matches!(callee_def.as_ref(), "contains-field?" | "internal/&core-contains-field-struct-impl")
        && let Some(first_arg) = args.first()
      {
        let s_eff = resolve_effective_expr_type(first_arg, local_types);
        self.register_struct_spec(None, s_eff.as_ref(), None);
      }
      if callee_def.as_ref() == "try-struct-assoc" {
        self.collect_type(eff_expr_ty.as_ref());
        if let Some(arg0) = args.first() {
          let s_eff = resolve_effective_expr_type(arg0, local_types);
          if let Some(idx) = self.register_struct_spec(None, s_eff.as_ref(), None) {
            let field_names: Vec<EdnTag> = self.structs[idx].fields.iter().map(|f| f.tag.clone()).collect();
            for f in &field_names {
              self.intern_string(f.ref_str().as_bytes());
            }
          }
        }
        self.intern_string(b"&struct:try-with requires a struct value as prototype");
        self.intern_string(b"&struct:try-with requires field in string/tag");
        self.intern_string(b"&struct:try-with unexpected field");
        self.intern_string(b"&struct:try-with field type mismatch");
      }
      if matches!(callee_def.as_ref(), "count" | "len")
        && let Some(first_arg) = args.first()
      {
        let s_eff = resolve_effective_expr_type(first_arg, local_types);
        if self.resolve_struct_template(None, s_eff.as_ref()).is_some() {
          self.register_struct_spec(None, s_eff.as_ref(), None);
        }
      }
      if matches!(callee_def.as_ref(), "append" | "prepend") && args.get(1).is_some_and(|a| expr_is_heap_managed(a, local_types)) {
        self.uses_heap_list = true;
      }
      if callee_def.as_ref() == "include" && args[1..].iter().any(|a| expr_is_heap_managed(a, local_types)) {
        self.uses_heap_set = true;
      }
      if callee_def.as_ref() == "assoc"
        && args.len() >= 3
        && args
          .first()
          .is_some_and(|r| extract_map_kv_types(resolve_effective_expr_type(r, local_types).as_ref()).is_some())
        && args[1..].iter().any(|a| expr_is_heap_managed(a, local_types))
      {
        self.uses_heap_map = true;
      }
      if callee_def.as_ref() == "ref" && args.first().is_some_and(|a| expr_is_heap_managed(a, local_types)) {
        self.uses_heap_ref = true;
      }
      if callee_def.as_ref() == "reset!" && args.get(1).is_some_and(|a| expr_is_heap_managed(a, local_types)) {
        self.uses_heap_ref = true;
      }
    }
    for a in args {
      self.collect_expr(owner, a, local_types);
    }
  }

  pub(super) fn collect_call_proc_expr(
    &mut self,
    owner: &str,
    proc: CalcitProc,
    args: &[PerceusExpr],
    eff_expr_ty: &Arc<CalcitTypeAnnotation>,
    local_types: &mut LocalEffTypeMap,
  ) {
    match proc {
      CalcitProc::TurnSymbol => {
        if let Some(PerceusExpr {
          kind: PerceusExprKind::Literal(TypedLiteral::Str(s)),
          ..
        }) = args.first()
        {
          self.intern_tag(&EdnTag::new(s.as_ref()));
        }
      }
      CalcitProc::Ref => {
        if args.first().is_some_and(|a| expr_is_heap_managed(a, local_types)) {
          self.uses_heap_ref = true;
        }
      }
      CalcitProc::Append | CalcitProc::Prepend | CalcitProc::NativeListAppend | CalcitProc::NativeListPrepend => {
        if args.get(1).is_some_and(|a| expr_is_heap_managed(a, local_types)) {
          self.uses_heap_list = true;
        }
      }
      CalcitProc::List => {
        if args.iter().any(|a| expr_is_heap_managed(a, local_types)) {
          self.uses_heap_list = true;
        }
      }
      CalcitProc::Set => {
        if args.iter().any(|a| expr_is_heap_managed(a, local_types)) {
          self.uses_heap_set = true;
        }
      }
      CalcitProc::NativeInclude => {
        if args.iter().skip(1).any(|a| expr_is_heap_managed(a, local_types)) {
          self.uses_heap_set = true;
        }
      }
      CalcitProc::NativeMap => {
        if args.iter().any(|a| expr_is_heap_managed(a, local_types)) {
          self.uses_heap_map = true;
        }
      }
      CalcitProc::NativeMapAssoc => {
        if args.iter().skip(1).any(|a| expr_is_heap_managed(a, local_types)) {
          self.uses_heap_map = true;
        }
      }
      CalcitProc::NativeMapGet => {
        if let Some((_, val_ty)) = args
          .first()
          .and_then(|m| extract_map_kv_types(resolve_effective_expr_type(m, local_types).as_ref()))
        {
          self.collect_option_for_elem(val_ty);
        }
      }
      CalcitProc::NativeListFirst | CalcitProc::NativeListLast | CalcitProc::NativeListNth => {
        if let Some(elem_ty) = args
          .first()
          .and_then(|a| extract_list_elem_type(resolve_effective_expr_type(a, local_types).as_ref()))
        {
          self.collect_option_for_elem(elem_ty);
        }
      }
      CalcitProc::NativeStrFirst | CalcitProc::NativeStrNth => {
        self.collect_option_for_elem(Arc::new(CalcitTypeAnnotation::String));
      }
      CalcitProc::NativeStr | CalcitProc::TurnString | CalcitProc::NativeStrReplace | CalcitProc::Raise => {
        self.uses_str_format = true;
      }
      CalcitProc::TypeOf => {
        self.uses_type_of = true;
      }
      CalcitProc::NativeNumberFits => {
        for refinement in [
          CalcitNumericRefinement::Int8,
          CalcitNumericRefinement::UInt8,
          CalcitNumericRefinement::Int16,
          CalcitNumericRefinement::UInt16,
          CalcitNumericRefinement::Int32,
          CalcitNumericRefinement::UInt32,
          CalcitNumericRefinement::Int64,
          CalcitNumericRefinement::UInt64,
          CalcitNumericRefinement::Float32,
          CalcitNumericRefinement::Float64,
          CalcitNumericRefinement::Char,
        ] {
          self.intern_tag(&EdnTag::new(refinement.tag_name()));
        }
      }
      CalcitProc::NativeEnum | CalcitProc::NativeEnumAssoc => {
        self.uses_anon_enum = true;
        if let Some(PerceusExpr {
          kind: PerceusExprKind::Literal(TypedLiteral::Tag(t)),
          ..
        }) = args.first()
        {
          self.intern_tag(t);
        }
        for a in args {
          let a_eff = resolve_effective_expr_type(a, local_types);
          if let Some(key) = self.resolve_canonical_any_key(a_eff.as_ref(), "") {
            self.intern_any_type_id(key);
          }
        }
      }
      CalcitProc::NativeBufListNew
      | CalcitProc::NativeBufListPush
      | CalcitProc::NativeBufListConcat
      | CalcitProc::NativeBufListToList
      | CalcitProc::NativeBufListCount => {
        self.uses_buf_list = true;
        if args.iter().skip(1).any(|a| {
          let a_eff = resolve_effective_expr_type(a, local_types);
          effective_ownership(a.ownership, a_eff.as_ref()).is_heap_managed()
            || extract_list_elem_type(a_eff.as_ref()).is_some_and(|et| classify_ownership(et.as_ref()).is_heap_managed())
        }) || extract_list_elem_type(eff_expr_ty.as_ref()).is_some_and(|et| classify_ownership(et.as_ref()).is_heap_managed())
        {
          self.uses_heap_list = true;
        }
      }
      CalcitProc::NativeStructDefinition => {
        self.collect_type(eff_expr_ty.as_ref());
        if let Some(arg0) = args.first() {
          let s_eff = resolve_effective_expr_type(arg0, local_types);
          self.register_struct_spec(None, s_eff.as_ref(), None);
        }
      }
      CalcitProc::NativeEnumDefinition => {
        self.collect_type(eff_expr_ty.as_ref());
        if let Some(arg0) = args.first() {
          let e_eff = resolve_effective_expr_type(arg0, local_types);
          if !is_anonymous_enum_type_or_def(None, e_eff.as_ref()) {
            self.register_enum_spec(None, e_eff.as_ref(), None);
          }
        }
      }
      CalcitProc::ParseFloat => {
        self.collect_type(eff_expr_ty.as_ref());
      }
      CalcitProc::NativeSetDestruct => {
        self.collect_type(eff_expr_ty.as_ref());
        if let Some(arg0) = args.first() {
          let s_eff = resolve_effective_expr_type(arg0, local_types);
          if extract_set_elem_type(s_eff.as_ref()).is_some_and(|et| classify_ownership(et.as_ref()).is_heap_managed()) {
            self.uses_heap_set = true;
          }
        }
      }
      CalcitProc::NativeMapDestruct => {
        self.collect_type(eff_expr_ty.as_ref());
        if let Some(arg0) = args.first() {
          let m_eff = resolve_effective_expr_type(arg0, local_types);
          if let Some((kt, vt)) = extract_map_kv_types(m_eff.as_ref())
            && (classify_ownership(kt.as_ref()).is_heap_managed() || classify_ownership(vt.as_ref()).is_heap_managed())
          {
            self.uses_heap_map = true;
          }
        }
      }
      CalcitProc::NativeListToSet => {
        if let Some(elem_ty) = extract_set_elem_type(eff_expr_ty.as_ref()).or_else(|| {
          args
            .first()
            .and_then(|a| extract_list_elem_type(resolve_effective_expr_type(a, local_types).as_ref()))
        }) && classify_ownership(elem_ty.as_ref()).is_heap_managed()
        {
          self.uses_heap_set = true;
        }
      }
      CalcitProc::NativeListDistinct => {
        if let Some(elem_ty) = extract_list_elem_type(eff_expr_ty.as_ref()).or_else(|| {
          args
            .first()
            .and_then(|a| extract_list_elem_type(resolve_effective_expr_type(a, local_types).as_ref()))
        }) && classify_ownership(elem_ty.as_ref()).is_heap_managed()
        {
          self.uses_heap_list = true;
        }
      }
      CalcitProc::NativeMapVals => {
        if let Some(elem_ty) = extract_list_elem_type(eff_expr_ty.as_ref())
          && classify_ownership(elem_ty.as_ref()).is_heap_managed()
        {
          self.uses_heap_list = true;
        }
      }
      CalcitProc::NativeMapCommonKeys | CalcitProc::NativeMapDiffKeys => {
        if let Some(elem_ty) = extract_set_elem_type(eff_expr_ty.as_ref())
          && classify_ownership(elem_ty.as_ref()).is_heap_managed()
        {
          self.uses_heap_set = true;
        }
      }
      CalcitProc::NativeMapDiffNew => {
        if let Some((kt, vt)) = extract_map_kv_types(eff_expr_ty.as_ref())
          && (classify_ownership(kt.as_ref()).is_heap_managed() || classify_ownership(vt.as_ref()).is_heap_managed())
        {
          self.uses_heap_map = true;
        }
      }
      CalcitProc::NativeMapDiffTriple => {
        self.collect_type(eff_expr_ty.as_ref());
        self.uses_heap_list = true;
        if let Some(arg0) = args.first() {
          let m_eff = resolve_effective_expr_type(arg0, local_types);
          if let Some((kt, _)) = extract_map_kv_types(m_eff.as_ref())
            && classify_ownership(kt.as_ref()).is_heap_managed()
          {
            self.uses_heap_set = true;
          }
        }
        if let Some(arg1) = args.get(1) {
          let m_eff = resolve_effective_expr_type(arg1, local_types);
          if let Some((kt, vt)) = extract_map_kv_types(m_eff.as_ref())
            && (classify_ownership(kt.as_ref()).is_heap_managed() || classify_ownership(vt.as_ref()).is_heap_managed())
          {
            self.uses_heap_map = true;
          }
        }
      }
      CalcitProc::NativeListFoldlShortcut => {
        self.uses_anon_enum = true;
        if let Some(arg0) = args.first() {
          let xs_eff = resolve_effective_expr_type(arg0, local_types);
          if let Some((kt, vt)) = extract_map_kv_types(xs_eff.as_ref()) {
            let pair_ty = CalcitTypeAnnotation::Tuple(Arc::new(vec![kt.clone(), vt.clone()]));
            self.collect_type(&pair_ty);
            if classify_ownership(kt.as_ref()).is_heap_managed() || classify_ownership(vt.as_ref()).is_heap_managed() {
              self.uses_heap_list = true;
            }
          }
        }
      }
      CalcitProc::NativeStructToMap | CalcitProc::NativeStructTryToMap => {
        if let Some(arg0) = args.first() {
          let s_eff = resolve_effective_expr_type(arg0, local_types);
          self.register_struct_spec(None, s_eff.as_ref(), None);
          if let Some((_, vt)) = extract_map_kv_types(eff_expr_ty.as_ref())
            && classify_ownership(vt.as_ref()).is_heap_managed()
          {
            self.uses_heap_map = true;
          }
        }
      }
      CalcitProc::NativeStructTryWith => {
        self.collect_type(eff_expr_ty.as_ref());
        if let Some(arg0) = args.first() {
          let s_eff = resolve_effective_expr_type(arg0, local_types);
          if let Some(idx) = self.register_struct_spec(None, s_eff.as_ref(), None) {
            let field_names: Vec<EdnTag> = self.structs[idx].fields.iter().map(|f| f.tag.clone()).collect();
            for f in &field_names {
              self.intern_string(f.ref_str().as_bytes());
            }
          }
        }
        self.intern_string(b"&struct:try-with requires a struct value as prototype");
        self.intern_string(b"&struct:try-with requires field in string/tag");
        self.intern_string(b"&struct:try-with unexpected field");
        self.intern_string(b"&struct:try-with field type mismatch");
      }
      CalcitProc::NativeStructGetName | CalcitProc::NativeStructFieldTag | CalcitProc::NativeStructMatches => {
        for a in args {
          let s_eff = resolve_effective_expr_type(a, local_types);
          self.register_struct_spec(None, s_eff.as_ref(), None);
        }
      }
      CalcitProc::ToPairs => {
        self.uses_heap_set = true;
        if let Some(elem_ty) = extract_set_elem_type(eff_expr_ty.as_ref()) {
          self.collect_type(elem_ty.as_ref());
        }
      }
      CalcitProc::NativeMapToList => {
        self.uses_heap_list = true;
        if let Some(elem_ty) = extract_list_elem_type(eff_expr_ty.as_ref()) {
          self.collect_type(elem_ty.as_ref());
        }
      }
      CalcitProc::NativeMapKeys => {
        if let Some(elem_ty) = extract_set_elem_type(eff_expr_ty.as_ref())
          && classify_ownership(elem_ty.as_ref()).is_heap_managed()
        {
          self.uses_heap_set = true;
        }
      }
      CalcitProc::Split | CalcitProc::SplitLines => {
        self.uses_heap_list = true;
      }
      CalcitProc::NativeSetToList => {
        if let Some(elem_ty) = extract_list_elem_type(eff_expr_ty.as_ref())
          && classify_ownership(elem_ty.as_ref()).is_heap_managed()
        {
          self.uses_heap_list = true;
        }
      }
      CalcitProc::NativeListReverse
      | CalcitProc::NativeListSlice
      | CalcitProc::NativeListConcat
      | CalcitProc::NativeListAssoc
      | CalcitProc::NativeListAssocBefore
      | CalcitProc::NativeListAssocAfter
      | CalcitProc::NativeListButlast
      | CalcitProc::Butlast
      | CalcitProc::NativeListSort
      | CalcitProc::Sort
      | CalcitProc::NativeListDissoc => {
        if args.iter().any(|a| {
          let a_eff = resolve_effective_expr_type(a, local_types);
          extract_list_elem_type(a_eff.as_ref()).is_some_and(|et| classify_ownership(et.as_ref()).is_heap_managed())
            || effective_ownership(a.ownership, a_eff.as_ref()).is_heap_managed()
        }) {
          self.uses_heap_list = true;
        }
      }
      CalcitProc::NativeUnion | CalcitProc::NativeDifference | CalcitProc::NativeSetIntersection => {
        if args.iter().any(|a| expr_has_heap_set_elem(a, local_types)) {
          self.uses_heap_set = true;
        }
      }
      CalcitProc::NativeMerge if args.iter().any(|a| expr_has_heap_map_kv(a, local_types)) => {
        self.uses_heap_map = true;
      }
      _ => {}
    }
    for a in args {
      self.collect_expr(owner, a, local_types);
    }
  }

  pub(super) fn collect_call_method_expr(
    &mut self,
    owner: &str,
    receiver: &PerceusExpr,
    method: &Arc<str>,
    args: &[PerceusExpr],
    eff_expr_ty: &Arc<CalcitTypeAnnotation>,
    local_types: &mut LocalEffTypeMap,
  ) {
    let recv_eff = resolve_effective_expr_type(receiver, local_types);
    let clean_m = method.trim_start_matches('.').trim_start_matches(':');
    if matches!(clean_m, "to-string" | "join-string" | "join" | "debug") {
      self.uses_str_format = true;
    }
    if matches!(clean_m, "max" | "min") {
      self.collect_option_for_elem(Arc::new(CalcitTypeAnnotation::Number));
    }
    if matches!(clean_m, "to-pairs" | "to-list") && extract_map_kv_types(recv_eff.as_ref()).is_some() {
      self.uses_heap_set = true;
      self.uses_heap_list = true;
      self.collect_type(eff_expr_ty.as_ref());
    }
    if clean_m == "flat-map" && ty_has_heap_list_elem(eff_expr_ty.as_ref()) {
      self.uses_heap_list = true;
    }
    if matches!(clean_m, "append" | "prepend") && args.first().is_some_and(|a| expr_is_heap_managed(a, local_types)) {
      self.uses_heap_list = true;
    }
    if clean_m == "include" && args.iter().any(|a| expr_is_heap_managed(a, local_types)) {
      self.uses_heap_set = true;
    }
    if clean_m == "assoc"
      && extract_map_kv_types(recv_eff.as_ref()).is_some()
      && args.iter().any(|a| expr_is_heap_managed(a, local_types))
    {
      self.uses_heap_map = true;
    }
    if clean_m == "find-index" {
      self.collect_option_for_elem(Arc::new(CalcitTypeAnnotation::Number));
    }
    if matches!(clean_m, "nth" | "first") && matches!(recv_eff.as_ref(), CalcitTypeAnnotation::String) {
      self.collect_option_for_elem(Arc::new(CalcitTypeAnnotation::String));
    }
    if clean_m == "keys"
      && let Some((kt, _)) = extract_map_kv_types(recv_eff.as_ref())
      && is_heap_type(kt.as_ref())
    {
      self.uses_heap_set = true;
    }
    if clean_m == "to-list" && ty_has_heap_set_elem(recv_eff.as_ref()) {
      self.uses_heap_list = true;
    }
    if clean_m == "merge" && ty_has_heap_map_kv(recv_eff.as_ref()) {
      self.uses_heap_map = true;
    }
    if clean_m == "union" && ty_has_heap_set_elem(recv_eff.as_ref()) {
      self.uses_heap_set = true;
    }
    if clean_m == "ok-or" {
      self.collect_type(eff_expr_ty.as_ref());
    }
    if clean_m == "contains-field?" {
      self.register_struct_spec(None, recv_eff.as_ref(), None);
    }
    if matches!(clean_m, "get" | "nth" | "first" | "last")
      && let Some(elem_ty) = extract_list_elem_type(recv_eff.as_ref())
    {
      self.collect_option_for_elem(elem_ty);
    }
    if (clean_m == "get" || args.is_empty())
      && let Some((_, val_ty)) = extract_map_kv_types(recv_eff.as_ref())
    {
      if args.is_empty() && !matches!(clean_m, "len" | "count" | "empty?" | "blank?" | "empty" | "keys") {
        self.intern_tag(&EdnTag::new(clean_m));
      }
      self.collect_option_for_elem(val_ty);
    }
    self.collect_expr(owner, receiver, local_types);
    for a in args {
      self.collect_expr(owner, a, local_types);
    }
  }
}

use crate::builtins::meta::type_of;
use crate::builtins::option_value;
use crate::calcit::{Calcit, CalcitErr, CalcitErrKind, CalcitProc, CalcitStructDef, CalcitStructValue, format_proc_examples_hint};

pub fn get_impls(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  let args_size = xs.len();
  if args_size != 1 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "&struct:impls expected 1 argument, but received:", xs);
  }
  match &xs[0] {
    Calcit::Struct(struct_value) => Ok(Calcit::from(
      struct_value
        .struct_ref
        .impls
        .iter()
        .cloned()
        .map(Calcit::Impl)
        .collect::<Vec<Calcit>>(),
    )),
    Calcit::Enum(enum_value) => Ok(Calcit::from(
      enum_value.impls().iter().cloned().map(Calcit::Impl).collect::<Vec<_>>(),
    )),
    a => {
      let msg = format!(
        "&struct:impls requires a struct value as prototype, but received: {}",
        type_of(std::slice::from_ref(a))?.lisp_str()
      );
      let hint = format_proc_examples_hint(&CalcitProc::NativeStructImpls).unwrap_or_default();
      CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint)
    }
  }
}

pub fn get_struct_name(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 1 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "&struct:get-name expected a struct value, but received:", xs);
  }
  match &xs[0] {
    Calcit::Struct(CalcitStructValue { struct_ref, .. }) => Ok(Calcit::Tag(struct_ref.name.to_owned())),
    a => {
      let msg = format!(
        "&struct:get-name requires a struct value, but received: {}",
        type_of(std::slice::from_ref(a))?.lisp_str()
      );
      let hint = format_proc_examples_hint(&CalcitProc::NativeStructGetName).unwrap_or_default();
      CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint)
    }
  }
}

pub fn get_struct_def(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 1 {
    return CalcitErr::err_nodes(
      CalcitErrKind::Arity,
      "&struct:definition expected a struct value, but received:",
      xs,
    );
  }
  match &xs[0] {
    Calcit::Struct(value) if value.is_anonymous() => option_value::none(),
    Calcit::Struct(CalcitStructValue { struct_ref, .. }) => option_value::some(Calcit::StructDef(struct_ref.to_owned())),
    a => {
      let msg = format!(
        "&struct:definition requires a struct value, but received: {}",
        type_of(std::slice::from_ref(a))?.lisp_str()
      );
      let hint = format_proc_examples_hint(&CalcitProc::NativeStructDefinition).unwrap_or_default();
      CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint)
    }
  }
}

pub fn turn_map(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 1 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "&struct:to-map expected 1 argument, but received:", xs);
  }
  match &xs[0] {
    Calcit::Struct(CalcitStructValue { struct_ref, values, .. }) => {
      let mut ys: rpds::HashTrieMapSync<Calcit, Calcit> = rpds::HashTrieMap::new_sync();
      for idx in 0..struct_ref.fields.len() {
        ys.insert_mut(Calcit::Tag(struct_ref.fields[idx].to_owned()), values[idx].to_owned());
      }
      Ok(Calcit::Map(ys))
    }
    a => {
      let msg = format!(
        "&struct:to-map requires a struct value, but received: {}",
        type_of(std::slice::from_ref(a))?.lisp_str()
      );
      let hint = format_proc_examples_hint(&CalcitProc::NativeStructToMap).unwrap_or_default();
      CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint)
    }
  }
}

/// Checked non-throwing struct-to-map conversion returning `Option<Map<Tag, Dynamic>>` (`Some` for structs, `None` otherwise).
pub fn try_turn_map(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 1 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "&struct:try-to-map expected 1 argument, but received:", xs);
  }
  match &xs[0] {
    Calcit::Struct(CalcitStructValue { struct_ref, values, .. }) => {
      let mut ys: rpds::HashTrieMapSync<Calcit, Calcit> = rpds::HashTrieMap::new_sync();
      for idx in 0..struct_ref.fields.len() {
        ys.insert_mut(Calcit::Tag(struct_ref.fields[idx].to_owned()), values[idx].to_owned());
      }
      option_value::some(Calcit::Map(ys))
    }
    _ => option_value::none(),
  }
}

pub fn matches(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 2 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "&struct:matches? expected 2 arguments, but received:", xs);
  }
  // second argument is the target shape to compare against
  let right_struct: &CalcitStructDef = match &xs[1] {
    Calcit::Struct(CalcitStructValue { struct_ref, .. }) => struct_ref,
    Calcit::StructDef(struct_ref) => struct_ref,
    b => {
      let msg = format!(
        "&struct:matches? second argument requires a struct value or struct, but received: {}",
        type_of(std::slice::from_ref(b))?.lisp_str()
      );
      let hint = format_proc_examples_hint(&CalcitProc::NativeStructMatches).unwrap_or_default();
      return CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint);
    }
  };
  match &xs[0] {
    Calcit::Struct(CalcitStructValue {
      struct_ref: left_struct, ..
    }) => Ok(Calcit::Bool(if right_struct.definition_ref.is_some() {
      // A known declaration is also used as nominal evidence by preprocessing.
      left_struct.same_nominal_definition(right_struct)
    } else {
      // Ownerless local patterns retain their structural matching semantics.
      left_struct.name == right_struct.name && left_struct.fields == right_struct.fields
    })),
    a => {
      let msg = format!(
        "&struct:matches? first argument requires a struct value, but received: {}",
        type_of(std::slice::from_ref(a))?.lisp_str()
      );
      let hint = format_proc_examples_hint(&CalcitProc::NativeStructMatches).unwrap_or_default();
      CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint)
    }
  }
}

pub fn count(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 1 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "&struct:count expected 1 argument, but received:", xs);
  }
  match &xs[0] {
    Calcit::Struct(CalcitStructValue { struct_ref, .. }) => Ok(Calcit::Number(struct_ref.fields.len() as f64)),
    a => {
      let msg = format!(
        "&struct:count requires a struct value, but received: {}",
        type_of(std::slice::from_ref(a))?.lisp_str()
      );
      let hint = format_proc_examples_hint(&CalcitProc::NativeStructCount).unwrap_or_default();
      CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint)
    }
  }
}

pub fn contains_ques(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  match (xs.first(), xs.get(1)) {
    (Some(Calcit::Struct(struct_value)), Some(a)) => match a {
      Calcit::Str(k) | Calcit::Symbol { sym: k, .. } => Ok(Calcit::Bool(struct_value.index_of(k).is_some())),
      Calcit::Tag(k) => Ok(Calcit::Bool(struct_value.index_of(k.ref_str()).is_some())),
      a => {
        let msg = format!(
          "&struct:contains? requires a field in string/tag, but received: {}",
          type_of(std::slice::from_ref(a))?.lisp_str()
        );
        let hint = format_proc_examples_hint(&CalcitProc::NativeStructContains).unwrap_or_default();
        CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint)
      }
    },
    (Some(_), None) => {
      let hint = format_proc_examples_hint(&CalcitProc::NativeStructContains).unwrap_or_default();
      CalcitErr::err_nodes_with_hint(
        CalcitErrKind::Arity,
        "&struct:contains? expected 2 arguments, but received:",
        xs,
        hint,
      )
    }
    (Some(a), Some(_)) => {
      let msg = format!(
        "&struct:contains? requires a struct value, but received: {}",
        type_of(std::slice::from_ref(a))?.lisp_str()
      );
      let hint = format_proc_examples_hint(&CalcitProc::NativeStructContains).unwrap_or_default();
      CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint)
    }
    (None, ..) => {
      let hint = format_proc_examples_hint(&CalcitProc::NativeStructContains).unwrap_or_default();
      CalcitErr::err_nodes_with_hint(
        CalcitErrKind::Arity,
        "&struct:contains? expected 2 arguments, but received:",
        xs,
        hint,
      )
    }
  }
}

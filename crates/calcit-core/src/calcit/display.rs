use std::fmt;
use std::fmt::Write;

use super::{Calcit, CalcitFnArgs, CalcitImport, CalcitLocal, CalcitStructValue, CalcitThunk, MethodKind, struct_value};

impl fmt::Display for Calcit {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    use Calcit::*;
    match self {
      Nil => f.write_str("nil"),
      Unit => f.write_str("&unit"),
      Bool(v) => write!(f, "{v}"),
      Number(n) => write!(f, "{n}"),
      Symbol { sym, .. } => write!(f, "'{sym}"),
      Local(CalcitLocal { sym, .. }) => write!(f, "'{sym}"),
      Import(CalcitImport { ns, def, .. }) => write!(f, "{ns}/{def}"),
      Registered(alias) => write!(f, "{alias}"),
      Tag(s) => write!(f, ":{s}"),
      Str(s) => {
        if is_simple_str(s) {
          write!(f, "|{s}")
        } else {
          f.write_str("\"|")?;
          for c in s.chars() {
            if cirru_edn::is_simple_char(c) {
              f.write_char(c)?;
            } else {
              write!(f, "{}", c.escape_default())?;
            }
          }
          f.write_char('"')
        }
      }
      Thunk(thunk) => match thunk {
        CalcitThunk::Code { code, .. } => write!(f, "(&thunk _ {code})"),
      },
      CirruQuote(code) => write!(f, "(&cirru-quote {code})"),
      Ref(name, _locked_pair) => write!(f, "(&ref {name} ...)"),
      Enum(value) => {
        f.write_str("(%:: ")?;
        match &value.sum_type {
          Some(enum_def) => write!(f, "'{}", enum_def.name())?,
          None => f.write_char('_')?,
        }
        write!(f, " {}", value.tag)?;
        for item in value.extra.iter() {
          write!(f, " {item}")?;
        }
        f.write_char(')')
      }
      Buffer(buf) => {
        f.write_str("(&buffer")?;
        if buf.len() > 8 {
          write!(
            f,
            " {:02x} {:02x} {:02x} {:02x} {:02x} {:02x} {:02x} {:02x} ..+{}",
            buf[0],
            buf[1],
            buf[2],
            buf[3],
            buf[4],
            buf[5],
            buf[6],
            buf[7],
            buf.len() - 8
          )?;
        } else {
          for b in buf.iter() {
            write!(f, " {b:02x}")?;
          }
        }
        f.write_char(')')
      }
      BufList(items) => {
        let items = items.lock().expect("BufList lock");
        write!(f, "(&buf-list count={})", items.len())
      }
      Recur(xs) => {
        f.write_str("(&recur")?;
        for x in &**xs {
          write!(f, " {x}")?;
        }
        f.write_char(')')
      }
      List(xs) => {
        f.write_str("([]")?;
        xs.traverse_result(&mut |x| write!(f, " {x}"))?;
        f.write_char(')')
      }
      Set(xs) => {
        f.write_str("(#{}")?;
        for x in xs {
          write!(f, " {x}")?;
        }
        f.write_char(')')
      }
      Map(xs) => {
        f.write_str("({}")?;
        for (k, v) in xs {
          write!(f, " ({k} {v})")?;
        }
        f.write_char(')')
      }
      Struct(CalcitStructValue { struct_ref, values, .. }) => {
        if struct_value::ANONYMOUS_STRUCT_NAME == struct_ref.name.ref_str() {
          f.write_str("(%{} _")?;
        } else {
          write!(f, "(%{{}} '{}", struct_ref.name)?;
        }
        for idx in 0..struct_ref.fields.len() {
          write!(f, " (:{} {})", struct_ref.fields[idx], values[idx])?;
        }
        f.write_char(')')
      }
      StructDef(struct_def) => {
        write!(f, "(%struct-def '{}", struct_def.name)?;
        for (k, t) in struct_def.fields.iter().zip(struct_def.field_types.iter()) {
          write!(f, " (:{k} {})", t.to_brief_string())?;
        }
        f.write_char(')')
      }
      UnionDef(union_def) => {
        write!(f, "(%union-def '{}", union_def.name)?;
        for member in union_def.member_forms.iter() {
          write!(f, " {member}")?;
        }
        f.write_char(')')
      }
      EnumDef(enum_def) => {
        write!(f, "(%enum-def '{}", enum_def.name())?;
        for variant in enum_def.variants() {
          write!(f, " (:{}", variant.tag)?;
          for t in variant.payload_types() {
            write!(f, " {}", t.to_brief_string())?;
          }
          f.write_char(')')?;
        }
        f.write_char(')')
      }
      Trait(t) => write!(f, "{t}"),
      DynTrait(dt) => write!(f, "(&dyn {})", dt.trait_def.name),
      Impl(impl_def) => {
        write!(f, "(%impl :{}", impl_def.name())?;
        for idx in 0..impl_def.fields().len() {
          write!(f, " (:{} {})", impl_def.fields()[idx], impl_def.values[idx])?;
        }
        f.write_char(')')
      }
      Proc(name) => write!(f, "(&proc {name})"),
      Macro { info, .. } => {
        write!(f, "(&macro {} (", info.name)?;
        for (idx, a) in info.args.iter().enumerate() {
          if idx > 0 {
            f.write_char(' ')?;
          }
          write!(f, "{a}")?;
        }
        f.write_str(") (")?;
        for (idx, b) in info.body.iter().enumerate() {
          if idx > 0 {
            f.write_char(' ')?;
          }
          f.write_str(&format_to_lisp(b))?;
        }
        f.write_str("))")
      }
      Fn { info, .. } => {
        write!(f, "(&fn {} (", info.name)?;
        match &*info.args {
          CalcitFnArgs::MarkedArgs(xs) => {
            for (idx, a) in xs.iter().enumerate() {
              if idx > 0 {
                f.write_char(' ')?;
              }
              write!(f, "{a}")?;
            }
          }
          CalcitFnArgs::Args(xs) => {
            for (idx, a) in xs.iter().enumerate() {
              if idx > 0 {
                f.write_char(' ')?;
              }
              f.write_str(&CalcitLocal::read_name(*a))?;
            }
          }
        }
        f.write_str(") ")?;
        for (idx, b) in info.runtime_body().iter().enumerate() {
          if idx > 0 {
            f.write_char(' ')?;
          }
          f.write_str(&format_to_lisp(b))?;
        }
        f.write_char(')')
      }
      Syntax(name, _ns) => write!(f, "(&syntax {name})"),
      Method(name, method_kind) => match method_kind {
        MethodKind::Invoke(_) => write!(f, ".{name}"),
        MethodKind::Access => write!(f, ".-{name}"),
        MethodKind::InvokeNative => write!(f, ".!{name}"),
        MethodKind::TagAccess | MethodKind::ExternalAccess(_) => write!(f, ".:{name}"),
        MethodKind::ExternalGet(_) => write!(f, "(js-get :{name})"),
        MethodKind::ExternalSet(_) => write!(f, "(js-set :{name})"),
        MethodKind::ExternalInvoke(_) => write!(f, ".{name}"),
        MethodKind::AccessOptional => write!(f, ".?-{name}"),
        MethodKind::InvokeNativeOptional => write!(f, ".?!{name}"),
      },
      RawCode(_, code) => write!(f, "(&raw-code {code})"),
      AnyBox(_) => f.write_str("(&any-box)"),
      AnyRef(_r) => f.write_str("(&any-ref ...)"),
    }
  }
}

fn is_simple_str(tok: &str) -> bool {
  tok.chars().all(cirru_edn::is_simple_char)
}

/// display data into Lisp style for readability
pub fn format_to_lisp(x: &Calcit) -> String {
  use Calcit::*;
  match x {
    List(ys) => {
      let mut s = String::from("(");
      for (idx, y) in ys.iter().enumerate() {
        if idx > 0 {
          s.push(' ');
        }
        s.push_str(&format_to_lisp(y));
      }
      s.push(')');
      s
    }
    Symbol { sym, .. } => sym.to_string(),
    Local(CalcitLocal { sym, .. }) => sym.to_string(),
    Import(CalcitImport { ns, def, .. }) => format!("{ns}/{def}"),
    Registered(alias) => format!("{alias}"),
    Tag(s) => format!(":{s}"),
    Syntax(s, _ns) => s.to_string(),
    Proc(s) => s.to_string(),
    a => format!("{a}"),
  }
}

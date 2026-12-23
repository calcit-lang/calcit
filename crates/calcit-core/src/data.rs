use std::sync::Arc;

use crate::{
  Calcit,
  calcit::{CalcitEnumValue, CalcitList, CalcitProc, CalcitStructDef, CalcitStructValue, CalcitSyntax},
};

pub mod cirru;
pub mod cirru_snippet;
pub mod edn;
pub(crate) mod edn_codec;
pub(crate) mod edn_decode;
pub(crate) mod json_codec;
pub(crate) mod map_encode;

fn where_bounds_to_calcit_form(bounds: &[crate::calcit::CalcitGenericBound], ns: &str, at_def: &str) -> Option<Calcit> {
  if bounds.is_empty() {
    return None;
  }

  let info = Arc::new(crate::calcit::CalcitSymbolInfo {
    at_ns: Arc::from(ns),
    at_def: Arc::from(at_def),
  });

  let mut items = vec![Calcit::Symbol {
    sym: "{}".into(),
    info: info.clone(),
    location: None,
  }];

  for bound in bounds {
    let key = Calcit::from(CalcitList::from(&[
      Calcit::Syntax(CalcitSyntax::Quote, Arc::from("quote")),
      Calcit::Symbol {
        sym: bound.name.to_owned(),
        info: info.clone(),
        location: None,
      },
    ]));

    let value = if bound.traits.len() == 1 {
      Calcit::Symbol {
        sym: Arc::from(bound.traits[0].name.ref_str()),
        info: info.clone(),
        location: None,
      }
    } else {
      let mut trait_items = vec![Calcit::Symbol {
        sym: "[]".into(),
        info: info.clone(),
        location: None,
      }];
      for trait_def in bound.traits.iter() {
        trait_items.push(Calcit::Symbol {
          sym: Arc::from(trait_def.name.ref_str()),
          info: info.clone(),
          location: None,
        });
      }
      Calcit::from(CalcitList::from(trait_items.as_slice()))
    };

    items.push(Calcit::from(CalcitList::from(&[key, value])));
  }

  Some(Calcit::from(CalcitList::from(items.as_slice())))
}

pub fn data_to_calcit(x: &Calcit, ns: &str, at_def: &str) -> Result<Calcit, String> {
  use Calcit::*;

  match x {
    Syntax(s, ns) => Ok(Calcit::Syntax(s.to_owned(), ns.to_owned())),
    Proc(p) => Ok(Calcit::Proc(p.to_owned())),
    Bool(b) => Ok(Calcit::Bool(*b)),
    Number(n) => Ok(Calcit::Number(*n)),
    Str(s) => Ok(Calcit::Str(s.to_owned())),
    Tag(k) => Ok(Calcit::Tag(k.to_owned())),
    CirruQuote(_) => Ok(Calcit::from(CalcitList::from(&[
      Syntax(CalcitSyntax::Quote, "quote".into()),
      x.to_owned(),
    ]))),
    Symbol { .. } => Ok(Calcit::from(CalcitList::from(&[
      Syntax(CalcitSyntax::Quote, "quote".into()),
      x.to_owned(),
    ]))),
    Local { .. } => Ok(Calcit::from(CalcitList::from(&[
      Syntax(CalcitSyntax::Quote, "quote".into()),
      x.to_owned(),
    ]))),
    Import { .. } => Ok(Calcit::from(CalcitList::from(&[
      Syntax(CalcitSyntax::Quote, "quote".into()),
      x.to_owned(),
    ]))),
    Registered(s) => Ok(Calcit::Registered(s.to_owned())),
    Nil => Ok(Calcit::Nil),
    Unit => Ok(Calcit::Unit),
    Enum(CalcitEnumValue { tag: t, extra, .. }) => {
      let mut ys = vec![Calcit::Proc(CalcitProc::NativeEnum), data_to_calcit(t, ns, at_def)?];
      for x in extra.iter() {
        ys.push(data_to_calcit(x, ns, at_def)?);
      }
      Ok(Calcit::from(ys))
    }
    List(xs) => {
      let mut ys = Vec::with_capacity(xs.len() + 1);
      ys.push(Calcit::Proc(CalcitProc::List));
      xs.traverse_result::<String>(&mut |x| {
        ys.push(data_to_calcit(x, ns, at_def)?);
        Ok(())
      })?;
      Ok(Calcit::from(ys))
    }
    Set(xs) => {
      let mut ys = vec![Calcit::Proc(CalcitProc::Set)];
      for x in xs {
        ys.push(data_to_calcit(x, ns, at_def)?);
      }
      Ok(Calcit::from(ys))
    }
    Map(xs) => {
      let mut ys = vec![Calcit::Proc(CalcitProc::NativeMap)];
      let mut entries = xs.iter().collect::<Vec<_>>();
      entries.sort_by_key(|(key, _)| *key);
      for (k, v) in entries {
        ys.push(data_to_calcit(k, ns, at_def)?);
        ys.push(data_to_calcit(v, ns, at_def)?);
      }
      Ok(Calcit::from(ys))
    }
    Struct(CalcitStructValue { struct_ref, values, .. }) => {
      let mut ys = vec![Calcit::Symbol {
        sym: "%{}".into(),
        info: Arc::new(crate::calcit::CalcitSymbolInfo {
          at_ns: Arc::from(ns),
          at_def: Arc::from(at_def),
        }),
        location: None,
      }];
      ys.push(Calcit::Symbol {
        sym: struct_ref.name.ref_str().into(),
        info: Arc::new(crate::calcit::CalcitSymbolInfo {
          at_ns: Arc::from(ns),
          at_def: Arc::from(at_def),
        }),
        location: None,
      });
      let size = struct_ref.fields.len();
      for i in 0..size {
        ys.push(Calcit::from(CalcitList::from(&[
          Calcit::tag(struct_ref.fields[i].ref_str()),
          data_to_calcit(&values[i], ns, at_def)?,
        ])))
      }
      Ok(Calcit::from(ys))
    }
    StructDef(struct_def) => {
      let CalcitStructDef {
        name,
        field_types,
        generics,
        where_bounds,
        impls,
        ..
      } = struct_def.as_ref();
      let mut ys = vec![Calcit::Symbol {
        sym: "defstruct".into(),
        info: Arc::new(crate::calcit::CalcitSymbolInfo {
          at_ns: Arc::from(ns),
          at_def: Arc::from(at_def),
        }),
        location: None,
      }];
      ys.push(Calcit::Tag(name.to_owned()));
      if !generics.is_empty() {
        let items = generics
          .iter()
          .map(|name| {
            Calcit::from(CalcitList::from(&[
              Calcit::Syntax(CalcitSyntax::Quote, Arc::from("quote")),
              Calcit::Symbol {
                sym: name.to_owned(),
                info: Arc::new(crate::calcit::CalcitSymbolInfo {
                  at_ns: Arc::from(ns),
                  at_def: Arc::from(at_def),
                }),
                location: None,
              },
            ]))
          })
          .collect::<Vec<_>>();
        ys.push(Calcit::from(CalcitList::from(items.as_slice())));
      }
      if let Some(where_form) = where_bounds_to_calcit_form(where_bounds.as_ref(), ns, at_def) {
        ys.push(where_form);
      }
      for field in struct_def.declaration_fields() {
        let Some(idx) = struct_def.index_of(field.ref_str()) else {
          continue;
        };
        let Some(field_type) = field_types.get(idx) else {
          continue;
        };
        ys.push(Calcit::from(CalcitList::from(&[
          Calcit::tag(field.ref_str()),
          field_type.to_calcit(),
        ])));
      }
      let struct_value = Calcit::from(ys);
      if !impls.is_empty() {
        let mut ys = vec![Calcit::Proc(CalcitProc::NativeStructImplTraits), struct_value];
        for imp in impls {
          ys.push(Calcit::Impl(imp.clone()));
        }
        Ok(Calcit::from(CalcitList::from(&ys[..])))
      } else {
        Ok(struct_value)
      }
    }
    EnumDef(enum_def) => {
      let mut ys = vec![Calcit::Symbol {
        sym: "defenum".into(),
        info: Arc::new(crate::calcit::CalcitSymbolInfo {
          at_ns: Arc::from(ns),
          at_def: Arc::from(at_def),
        }),
        location: None,
      }];
      ys.push(Calcit::Tag(enum_def.name().to_owned()));
      if !enum_def.generics().is_empty() {
        let items = enum_def
          .generics()
          .iter()
          .map(|name| {
            Calcit::from(CalcitList::from(&[
              Calcit::Syntax(CalcitSyntax::Quote, Arc::from("quote")),
              Calcit::Symbol {
                sym: name.to_owned(),
                info: Arc::new(crate::calcit::CalcitSymbolInfo {
                  at_ns: Arc::from(ns),
                  at_def: Arc::from(at_def),
                }),
                location: None,
              },
            ]))
          })
          .collect::<Vec<_>>();
        ys.push(Calcit::from(CalcitList::from(items.as_slice())));
      }
      if let Some(where_form) = where_bounds_to_calcit_form(enum_def.where_bounds(), ns, at_def) {
        ys.push(where_form);
      }
      for variant in enum_def.variants_in_declaration_order() {
        let mut variant_form = vec![Calcit::tag(variant.tag.ref_str())];
        for payload_type in variant.payload_types() {
          variant_form.push(payload_type.to_calcit());
        }
        ys.push(Calcit::from(CalcitList::from(&variant_form[..])));
      }
      let enum_value = Calcit::from(ys);
      let impls = enum_def.impls();
      if !impls.is_empty() {
        let mut ys = vec![Calcit::Proc(CalcitProc::NativeEnumImplTraits), enum_value];
        for imp in impls {
          ys.push(Calcit::Impl(imp.clone()));
        }
        Ok(Calcit::from(CalcitList::from(&ys[..])))
      } else {
        Ok(enum_value)
      }
    }
    Ref(_, _) => Err(format!("data_to_calcit not implemented for ref: {x}")),
    Thunk(thunk) => Ok(thunk.get_code().to_owned()),
    Buffer(_) => Err(format!("data_to_calcit not implemented for buffer: {x}")),
    BufList(_) => Err(format!("data_to_calcit not implemented for buf-list: {x}")),
    Recur(_xs) => Err(format!("data_to_calcit not implemented for recur: {x}")),
    Macro { .. } => Err(format!("data_to_calcit not implemented for macro: {x}")),
    Fn { .. } => Err(format!("data_to_calcit not implemented for fn: {x}")),
    Method(..) => Ok(x.to_owned()),
    RawCode(..) => Ok(x.to_owned()),
    Trait(_) => Err(format!("data_to_calcit not implemented for trait: {x}")),
    DynTrait(_) => Err(format!("data_to_calcit not implemented for dyn trait: {x}")),
    UnionDef(_) => Err(format!("data_to_calcit not implemented for union definition: {x}")),
    Impl(_) => Err(format!("data_to_calcit not implemented for impl: {x}")),
    AnyBox(..) => Err(format!("data_to_calcit not implemented for any-box: {x}")),
    AnyRef(..) => Err(format!("data_to_calcit not implemented for any-ref: {x}")),
  }
}

#[cfg(test)]
mod tests {
  use super::data_to_calcit;
  use crate::calcit::{Calcit, CalcitProc};

  fn map(entries: Vec<(Calcit, Calcit)>) -> Calcit {
    let values = entries
      .into_iter()
      .fold(rpds::HashTrieMap::new_sync(), |map, (key, value)| map.insert(key, value));
    Calcit::Map(values)
  }

  #[test]
  fn data_to_calcit_sorts_map_keys_recursively() {
    let data = map(vec![
      (
        Calcit::tag("gamma"),
        map(vec![
          (Calcit::tag("zeta"), Calcit::Number(3.0)),
          (Calcit::tag("alpha"), Calcit::Number(2.0)),
        ]),
      ),
      (Calcit::tag("beta"), Calcit::Number(1.0)),
      (Calcit::tag("alpha"), Calcit::Number(0.0)),
    ]);

    let code = data_to_calcit(&data, "tests.data", "deterministic-map").expect("map data should convert to code");
    let expected = Calcit::from(vec![
      Calcit::Proc(CalcitProc::NativeMap),
      Calcit::tag("alpha"),
      Calcit::Number(0.0),
      Calcit::tag("beta"),
      Calcit::Number(1.0),
      Calcit::tag("gamma"),
      Calcit::from(vec![
        Calcit::Proc(CalcitProc::NativeMap),
        Calcit::tag("alpha"),
        Calcit::Number(2.0),
        Calcit::tag("zeta"),
        Calcit::Number(3.0),
      ]),
    ]);

    assert_eq!(code, expected);
  }

  #[test]
  fn data_to_calcit_orders_nan_map_key_after_numbers() {
    // NaN payloads are one value, so the second insert replaces the first entry.
    let low_nan = f64::from_bits(0x7ff8_0000_0000_0001);
    let high_nan = f64::from_bits(0x7ff8_0000_0000_0002);
    let data = map(vec![
      (Calcit::Number(high_nan), Calcit::tag("high-nan")),
      (Calcit::Number(0.0), Calcit::tag("zero")),
      (Calcit::Number(low_nan), Calcit::tag("low-nan")),
    ]);

    let code = data_to_calcit(&data, "tests.data", "nan-map").expect("NaN-keyed map data should convert to code");
    let Calcit::List(items) = code else {
      panic!("map data should emit a call form");
    };
    assert_eq!(items.len(), 5);
    assert_eq!(items[2], Calcit::tag("zero"));
    assert_eq!(items[4], Calcit::tag("low-nan"));
  }
}

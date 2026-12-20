use std::sync::Arc;

use md5::{Digest, Md5};

use super::{DATA_SHAPE_ABI_VERSION, DataShapeNode};
use crate::calcit::CalcitTypeAnnotation;

pub(super) fn shape_fingerprint(root: usize, nodes: &[DataShapeNode]) -> String {
  let mut hasher = Md5::new();
  hasher.update(format!("calcit-data-shape-v{DATA_SHAPE_ABI_VERSION};root={root};").as_bytes());
  for (node_id, node) in nodes.iter().enumerate() {
    hasher.update(format!("#{node_id}:").as_bytes());
    match node {
      DataShapeNode::Dynamic => hasher.update(b"dynamic;"),
      DataShapeNode::Nil => hasher.update(b"nil;"),
      DataShapeNode::Unit => hasher.update(b"unit;"),
      DataShapeNode::Bool => hasher.update(b"bool;"),
      DataShapeNode::Number => hasher.update(b"number;"),
      DataShapeNode::Numeric(kind) => hasher.update(format!("numeric:{};", kind.tag_name()).as_bytes()),
      DataShapeNode::String => hasher.update(b"string;"),
      DataShapeNode::Symbol => hasher.update(b"symbol;"),
      DataShapeNode::Tag => hasher.update(b"tag;"),
      DataShapeNode::Buffer => hasher.update(b"buffer;"),
      DataShapeNode::CirruQuote => hasher.update(b"cirru-quote;"),
      DataShapeNode::FfiResource => hasher.update(b"ffi-resource;"),
      DataShapeNode::MapOption {
        nominal,
        nominal_path,
        inner,
      } => {
        update_nominal_fingerprint(&mut hasher, "map-option", nominal.name().ref_str(), nominal_path.as_ref(), &[]);
        hasher.update(format!("inner:{inner};").as_bytes());
      }
      DataShapeNode::List(inner) => hasher.update(format!("list:{inner};").as_bytes()),
      DataShapeNode::Tuple(items) => {
        let items = items.iter().map(usize::to_string).collect::<Vec<_>>().join(",");
        hasher.update(format!("tuple:{items};").as_bytes())
      }
      DataShapeNode::Set(inner) => hasher.update(format!("set:{inner};").as_bytes()),
      DataShapeNode::Map { key, value } => hasher.update(format!("map:{key}:{value};").as_bytes()),
      DataShapeNode::Ref(inner) => hasher.update(format!("ref:{inner};").as_bytes()),
      DataShapeNode::Struct {
        nominal,
        nominal_path,
        type_args,
        fields,
      } => {
        update_nominal_fingerprint(&mut hasher, "struct", nominal.name.ref_str(), nominal_path.as_ref(), type_args);
        for (idx, (field, child)) in fields.iter().enumerate() {
          hasher.update(format!("field:{}:{child}", field.ref_str()).as_bytes());
          if let Some(default_val) = nominal.field_default(idx) {
            hasher.update(format!("={default_val}").as_bytes());
          }
          hasher.update(b";");
        }
      }
      DataShapeNode::Enum {
        nominal,
        nominal_path,
        type_args,
        variants,
      } => {
        update_nominal_fingerprint(&mut hasher, "enum", nominal.name().ref_str(), nominal_path.as_ref(), type_args);
        for (variant, payloads) in variants {
          hasher.update(format!("variant:{}:", variant.ref_str()).as_bytes());
          for child in payloads {
            hasher.update(format!("{child},").as_bytes());
          }
          hasher.update(b";");
        }
      }
      DataShapeNode::Union {
        name,
        nominal_path,
        members,
      } => {
        update_nominal_fingerprint(&mut hasher, "union", name, nominal_path.as_ref(), &[]);
        for child in members {
          hasher.update(format!("member:{child};").as_bytes());
        }
      }
    }
  }
  hex::encode(hasher.finalize())
}

fn update_nominal_fingerprint(
  hasher: &mut Md5,
  kind: &str,
  fallback_name: &str,
  nominal_path: Option<&(Arc<str>, Arc<str>)>,
  type_args: &[Arc<CalcitTypeAnnotation>],
) {
  let identity = nominal_path
    .map(|(ns, def)| format!("{ns}/{def}"))
    .unwrap_or_else(|| format!("?/{fallback_name}"));
  hasher.update(format!("{kind}:{identity}<").as_bytes());
  for arg in type_args {
    hasher.update(arg.to_brief_string().as_bytes());
    hasher.update(b",");
  }
  hasher.update(b">;");
}

use std::collections::HashSet;

use cirru_edn::{Edn, EdnListView, EdnMapView, EdnTag};
use colored::Colorize;

use super::schema::{lookup_atom_schema, pick_richer_option};
use super::{EffectItem, EffectsGraphNode, EffectsGraphResult, StateItem, format_control_summary, is_analyzed_node};

struct MergedStateItem {
  key: String,
  kind_label: String,
  kind: String,
  name: String,
  type_hint: Option<String>,
  count: usize,
}

fn state_item_key(item: &StateItem) -> String {
  format!("{}::{}", item.kind, item.name)
}

fn state_kind_label(kind: &str) -> &'static str {
  match kind {
    "param" => "in",
    "return" => "out",
    "atom-def" => "define",
    "atom" | "atom-read" | "atom-write" => "atom",
    "watch" => "watch",
    _ => "state",
  }
}

fn merge_state_items(items: Vec<(&str, &StateItem)>) -> Vec<MergedStateItem> {
  let mut merged: Vec<MergedStateItem> = vec![];
  for (label, item) in items {
    let key = state_item_key(item);
    if let Some(entry) = merged.iter_mut().find(|entry| entry.key == key) {
      entry.count += 1;
      entry.type_hint = pick_richer_option(entry.type_hint.as_deref(), item.type_hint.as_deref());
      continue;
    }
    merged.push(MergedStateItem {
      key,
      kind_label: label.to_string(),
      kind: item.kind.clone(),
      name: item.name.clone(),
      type_hint: item.type_hint.clone(),
      count: 1,
    });
  }
  merged
}

fn schema_kind_shows_subtree(kind: &str) -> bool {
  matches!(kind, "atom-def" | "watch")
}

// ═══════════════════════════════════════════════════════════════════════════════
// STE tree format — per-function State / Transform / Effect decomposition
// ═══════════════════════════════════════════════════════════════════════════════

pub(super) fn infer_package_root(entry_ns: &str, ns_prefix: &Option<String>) -> Option<String> {
  if let Some(prefix) = ns_prefix {
    let root = prefix.strip_suffix('.').unwrap_or(prefix.as_str());
    if root.is_empty() {
      return None;
    }
    return Some(root.to_string());
  }
  calcit_core::util::string::extract_pkg_from_ns(entry_ns.into()).map(|s| s.to_string())
}

fn shorten_fqn(fqn: &str, package_root: &str) -> String {
  let ns_prefix = format!("{package_root}.");
  let Some((ns, def)) = fqn.split_once('/') else {
    return fqn.to_string();
  };
  if ns.starts_with(&ns_prefix) {
    format!("{}/{}", &ns[ns_prefix.len()..], def)
  } else {
    fqn.to_string()
  }
}

struct SteDisplay<'a> {
  package_root: Option<&'a str>,
  color: SteColor,
}

struct SteColor {
  enabled: bool,
}

impl SteColor {
  fn new(enabled: bool) -> Self {
    if !enabled {
      colored::control::set_override(false);
    }
    Self { enabled }
  }

  fn plain(&self, text: &str) -> String {
    text.to_string()
  }

  fn paint<'a>(&self, text: &'a str, style: impl Fn(&'a str) -> colored::ColoredString) -> String {
    if self.enabled { style(text).to_string() } else { text.to_string() }
  }

  fn title(&self, text: &str) -> String {
    self.paint(text, |s| s.cyan().bold())
  }

  fn meta(&self, text: &str) -> String {
    self.paint(text, |s| s.dimmed())
  }

  fn connector(&self, text: &str) -> String {
    self.paint(text, |s| s.dimmed())
  }

  fn node_fqn(&self, text: &str, depth: usize) -> String {
    self.paint(text, |s| match depth {
      0 => s.green().bold(),
      1 => s.cyan(),
      2 => s.yellow(),
      _ => s.normal(),
    })
  }

  fn kind_label(&self, label: &str, node: &EffectsGraphNode) -> String {
    self.paint(label, |s| {
      let styled = if node.depth_exceeded {
        s.yellow()
      } else if node.circular {
        s.red()
      } else if node.source == "core" {
        s.cyan()
      } else if node.def.starts_with('*') {
        s.magenta()
      } else if node.effects.is_empty() {
        s.blue()
      } else {
        s.green()
      };
      styled.dimmed()
    })
  }

  fn schema(&self, text: &str) -> String {
    self.paint(text, |s| s.green().dimmed())
  }

  fn section_state(&self, text: &str) -> String {
    self.paint(text, |s| s.magenta().bold())
  }

  fn section_inputs(&self, text: &str) -> String {
    self.paint(text, |s| s.cyan().bold())
  }

  fn section_output(&self, text: &str) -> String {
    self.paint(text, |s| s.green().bold())
  }

  fn section_transform(&self, text: &str) -> String {
    self.paint(text, |s| s.blue().bold())
  }

  fn section_effects(&self, text: &str) -> String {
    self.paint(text, |s| s.yellow().bold())
  }

  fn state_kind(&self, text: &str) -> String {
    self.paint(text, |s| s.dimmed())
  }

  fn state_name(&self, text: &str) -> String {
    self.paint(text, |s| s.white().bold())
  }

  fn transform_arrow(&self, text: &str) -> String {
    self.paint(text, |s| s.blue())
  }

  fn effect_kind(&self, text: &str) -> String {
    self.paint(text, |s| s.yellow())
  }

  fn effect_target(&self, text: &str) -> String {
    self.plain(text)
  }

  fn collapsed(&self, text: &str) -> String {
    self.paint(text, |s| s.dimmed())
  }
}

impl<'a> SteDisplay<'a> {
  fn from_result(result: &'a EffectsGraphResult, color: bool) -> Self {
    SteDisplay {
      package_root: result.display.package_root.as_deref(),
      color: SteColor::new(color),
    }
  }

  fn fqn(&self, fqn: &str) -> String {
    match self.package_root {
      Some(root) => shorten_fqn(fqn, root),
      None => fqn.to_string(),
    }
  }
}

const SCHEMA_INLINE_MAX: usize = 72;

struct SchemaHintParts {
  label: Option<String>,
  segments: Vec<String>,
}

pub(super) fn schema_should_embed(hint: &str) -> bool {
  hint.len() > SCHEMA_INLINE_MAX || (hint.contains('{') && hint.len() > 48)
}

fn split_schema_hint(hint: &str) -> SchemaHintParts {
  let hint = hint.trim();
  if let Some((label, rest)) = hint.split_once(" = ") {
    let segments = extract_brace_blocks(rest);
    if segments.is_empty() && !rest.trim().is_empty() {
      return SchemaHintParts {
        label: Some(label.trim().to_string()),
        segments: vec![rest.trim().to_string()],
      };
    }
    return SchemaHintParts {
      label: Some(label.trim().to_string()),
      segments,
    };
  }
  let segments = extract_brace_blocks(hint);
  if segments.is_empty() {
    SchemaHintParts {
      label: None,
      segments: vec![hint.to_string()],
    }
  } else {
    SchemaHintParts { label: None, segments }
  }
}

fn extract_brace_blocks(s: &str) -> Vec<String> {
  let mut blocks = Vec::new();
  let mut depth = 0usize;
  let mut start: Option<usize> = None;
  for (idx, ch) in s.char_indices() {
    match ch {
      '{' => {
        if depth == 0 {
          start = Some(idx);
        }
        depth += 1;
      }
      '}' => {
        if depth == 0 {
          continue;
        }
        depth -= 1;
        if depth == 0
          && let Some(from) = start
        {
          blocks.push(s[from..=idx].to_string());
          start = None;
        }
      }
      _ => {}
    }
  }
  blocks
}

pub(super) fn parse_schema_segment(segment: &str) -> Option<Edn> {
  parse_schema_value(segment.trim())
}

fn parse_schema_value(raw: &str) -> Option<Edn> {
  let s = raw.trim();
  if s.is_empty() {
    return Some(Edn::Nil);
  }
  if s.starts_with('{') {
    return parse_schema_map(s);
  }
  if s.starts_with('[') {
    return parse_schema_list(s);
  }
  if s == "nil" {
    return Some(Edn::Nil);
  }
  if let Some(body) = s.strip_prefix(':') {
    let body = body.trim();
    if let Some(split_at) = body.find(char::is_whitespace) {
      let tag = &body[..split_at];
      let rest = body[split_at..].trim();
      let value = parse_schema_value(rest)?;
      let mut combo = EdnListView::default();
      combo.push(Edn::Tag(EdnTag::from(tag)));
      combo.push(value);
      return Some(combo.into());
    }
    return Some(Edn::Tag(EdnTag::from(body)));
  }
  Some(Edn::Symbol(s.into()))
}

fn parse_schema_map(s: &str) -> Option<Edn> {
  let inner = s.trim();
  if !inner.starts_with('{') || !inner.ends_with('}') {
    return None;
  }
  let body = inner[1..inner.len() - 1].trim();
  let mut map = EdnMapView::default();
  for field in split_top_level_commas(body) {
    let (key, value_raw) = split_field_key_value(field)?;
    let key_name = key.trim_start_matches(':');
    let value = parse_schema_value(value_raw)?;
    map.insert(Edn::Tag(EdnTag::from(key_name)), value);
  }
  Some(map.into())
}

fn parse_schema_list(s: &str) -> Option<Edn> {
  let inner = s.trim();
  if inner == "[]" {
    return Some(EdnListView::default().into());
  }
  if !inner.starts_with('[') || !inner.ends_with(']') {
    return None;
  }
  let body = inner[1..inner.len() - 1].trim();
  if body.is_empty() {
    return Some(EdnListView::default().into());
  }
  let mut list = EdnListView::default();
  for item in split_top_level_commas(body) {
    list.push(parse_schema_value(item)?);
  }
  Some(list.into())
}

fn split_field_key_value(field: &str) -> Option<(&str, &str)> {
  let field = field.trim();
  if !field.starts_with(':') {
    return None;
  }
  let rest = field[1..].trim_start();
  let key_end = rest.find(char::is_whitespace).unwrap_or(rest.len());
  let key = &field[..1 + key_end];
  let value = rest[key_end..].trim();
  Some((key, value))
}

fn split_top_level_commas(s: &str) -> Vec<&str> {
  let mut parts = Vec::new();
  let mut start = 0usize;
  let mut brace = 0usize;
  let mut bracket = 0usize;
  for (idx, ch) in s.char_indices() {
    match ch {
      '{' => brace += 1,
      '}' => brace = brace.saturating_sub(1),
      '[' => bracket += 1,
      ']' => bracket = bracket.saturating_sub(1),
      ',' if brace == 0 && bracket == 0 => {
        let part = s[start..idx].trim();
        if !part.is_empty() {
          parts.push(part);
        }
        start = idx + 1;
      }
      _ => {}
    }
  }
  let part = s[start..].trim();
  if !part.is_empty() {
    parts.push(part);
  }
  parts
}

pub(super) fn format_schema_edn_lines(edn: &Edn) -> Vec<String> {
  cirru_edn::format(edn, true)
    .map(|text| {
      text
        .lines()
        .map(|line| line.trim_end().to_string())
        .filter(|line| !line.trim().is_empty())
        .collect()
    })
    .unwrap_or_else(|_| vec![edn.to_string()])
}

fn render_schema_subtree(hint: &str, prefix: &str, display: &SteDisplay<'_>, out: &mut String) {
  let parts = split_schema_hint(hint);
  out.push_str(&format!(
    "{}{}\n",
    display.color.connector(prefix),
    display.color.schema("└── schema")
  ));
  let inner = format!("{prefix}    ");

  if let Some(label) = parts.label {
    out.push_str(&format!(
      "{}{}\n",
      display.color.connector(&inner),
      display.color.schema(&format!("{label} ="))
    ));
  }

  let segments = if parts.segments.is_empty() {
    vec![hint.to_string()]
  } else {
    parts.segments
  };

  for segment in segments {
    if let Some(edn) = parse_schema_segment(&segment) {
      for line in format_schema_edn_lines(&edn) {
        out.push_str(&format!("{}{}\n", display.color.connector(&inner), display.color.schema(&line)));
      }
    } else {
      out.push_str(&format!("{}{}\n", display.color.connector(&inner), display.color.schema(&segment)));
    }
  }
}

fn inline_schema_suffix(hint: &str, display: &SteDisplay<'_>) -> String {
  if schema_should_embed(hint) {
    return String::new();
  }
  format!("  {}", display.color.schema(&format!("schema: {hint}")))
}

fn node_atom_schema_hint(node: &EffectsGraphNode) -> Option<String> {
  if !node.def.starts_with('*') {
    return None;
  }
  node
    .state
    .iter()
    .find(|item| item.kind == "atom-def")
    .and_then(|item| item.type_hint.clone())
    .or_else(|| lookup_atom_schema(&node.ns, &node.def))
}

/// Format entry point for CLI banners and headers.
pub fn format_entry_label(entry_ns: &str, entry_def: &str, ns_prefix: Option<&str>) -> String {
  let fqn = format!("{entry_ns}/{entry_def}");
  match infer_package_root(entry_ns, &ns_prefix.map(|s| s.to_string())) {
    Some(root) => shorten_fqn(&fqn, &root),
    None => fqn,
  }
}

/// Render per-function STE decomposition tree.
pub fn format_as_ste_tree(result: &EffectsGraphResult, color: bool) -> String {
  let display = SteDisplay::from_result(result, color);
  let mut out = String::new();
  out.push_str(&format!(
    "{}\n\n",
    display.color.title(&format!("# Effects Graph: `{}`", display.fqn(&result.entry)))
  ));

  if let Some(root) = display.package_root {
    out.push_str(&format!("{}\n", display.color.meta(&format!("Package: `{root}.*`"))));
  }

  let depth_limited = count_depth_limited(&result.tree);
  if depth_limited > 0 {
    out.push_str(&format!(
      "{}\n\n",
      display.color.meta(&format!(
        "Max depth: {}  ({} nodes truncated; rerun with larger --max-depth to expand)",
        result.display.max_depth_limit, depth_limited
      ))
    ));
  } else if result.display.max_depth_limit > 0 {
    out.push_str(&format!(
      "{}\n\n",
      display.color.meta(&format!("Max depth: {}", result.display.max_depth_limit))
    ));
  } else if display.package_root.is_some() {
    out.push('\n');
  }

  render_ste_node(&result.tree, &mut out, "", true, 0, &display);
  out
}

fn count_depth_limited(node: &EffectsGraphNode) -> usize {
  let mut count = if node.depth_exceeded { 1 } else { 0 };
  for child in &node.children {
    count += count_depth_limited(child);
  }
  count
}

fn render_ste_node(node: &EffectsGraphNode, out: &mut String, prefix: &str, is_last: bool, depth: usize, display: &SteDisplay<'_>) {
  if node.seen {
    return;
  }

  let connector = if is_last { "└── " } else { "├── " };
  let (kind_label, is_collapsed) = ste_kind_label(node);
  let summary = node_transform_summary(node);
  let fqn = display.fqn(&node.fqn);

  out.push_str(&format!(
    "{}{}{}  {}{}\n",
    display.color.connector(prefix),
    display.color.connector(connector),
    display.color.node_fqn(&fqn, depth),
    display.color.kind_label(kind_label, node),
    node_schema_suffix(node, display)
  ));

  let child_prefix = format!("{prefix}{}   ", if is_last { " " } else { "│" });

  if is_collapsed {
    if !summary.is_empty() {
      out.push_str(&format!(
        "{}{}\n",
        display.color.connector(&child_prefix),
        display.color.collapsed(&format!("({summary})"))
      ));
    }
    return;
  }

  render_ste_inputs(node, out, &child_prefix, display);
  render_ste_output(node, out, &child_prefix, display);
  render_ste_state(node, out, &child_prefix, display);
  render_ste_transform(node, out, &child_prefix, display);
  render_ste_effects(node, out, &child_prefix, display);

  if !node.children.is_empty() {
    out.push_str(&format!(
      "{}{}\n",
      display.color.connector(&child_prefix),
      display.color.connector("│")
    ));
  }
  for (idx, child) in node.children.iter().enumerate() {
    let is_last_child = idx + 1 == node.children.len();
    render_ste_node(child, out, &child_prefix, is_last_child, depth + 1, display);
  }
}

fn node_schema_suffix(node: &EffectsGraphNode, display: &SteDisplay<'_>) -> String {
  node_atom_schema_hint(node)
    .as_deref()
    .map(|hint| inline_schema_suffix(hint, display))
    .unwrap_or_default()
}

fn ste_kind_label(node: &EffectsGraphNode) -> (&'static str, bool) {
  if node.depth_exceeded {
    ("[depth limit ↑]", true)
  } else if node.circular {
    ("[circular]", true)
  } else if node.source == "core" {
    ("[core]", true)
  } else if !is_analyzed_node(node) {
    ("[no analysis]", true)
  } else if node.def.starts_with('*') {
    ("[state]", false)
  } else if node.effects.is_empty() {
    ("[transform]", false)
  } else {
    ("[program]", false)
  }
}

fn node_transform_summary(node: &EffectsGraphNode) -> String {
  let mut parts: Vec<String> = vec![];

  let doc_line = node.doc.as_ref().and_then(|doc| {
    let line = doc.lines().next().unwrap_or(doc).trim();
    if line.is_empty() { None } else { Some(line.to_string()) }
  });

  if let Some(ref line) = doc_line {
    parts.push(line.clone());
  }

  let summary = &node.transform.summary;
  if !summary.is_empty() && summary != "transform" && doc_line.as_ref() != Some(summary) {
    parts.push(summary.clone());
  }

  if !node.effects.is_empty() {
    let kinds: Vec<String> = node.effects.iter().map(|e| e.kind.clone()).collect();
    let mut unique: Vec<String> = kinds;
    unique.sort();
    unique.dedup();
    let effect_part = format!("effects: {}", unique.join(", "));
    if !parts.iter().any(|p| p.contains("effects:")) {
      parts.push(effect_part);
    }
  }

  truncate_summary(parts.join("; "), 120)
}

/// Truncate to at most `max_chars` characters (not bytes), appending `…` when cut,
/// so multi-byte text such as Chinese docs never splits a UTF-8 char boundary.
pub(super) fn truncate_summary(text: String, max_chars: usize) -> String {
  if text.chars().count() <= max_chars {
    return text;
  }
  let keep = max_chars.saturating_sub(3);
  let cut = text.char_indices().nth(keep).map(|(idx, _)| idx).unwrap_or(text.len());
  format!("{}…", &text[..cut])
}

fn render_ste_inputs(node: &EffectsGraphNode, out: &mut String, prefix: &str, display: &SteDisplay<'_>) {
  let params: Vec<&StateItem> = node.state.iter().filter(|item| item.kind == "param").collect();
  if params.is_empty() {
    return;
  }
  let entries = merge_state_items(params.into_iter().map(|item| (state_kind_label(&item.kind), item)).collect());
  render_ste_entry_section(
    "├── Inputs",
    |color, text| color.section_inputs(text),
    &entries,
    prefix,
    display,
    out,
  );
}

fn render_ste_output(node: &EffectsGraphNode, out: &mut String, prefix: &str, display: &SteDisplay<'_>) {
  let returns: Vec<&StateItem> = node.state.iter().filter(|item| item.kind == "return").collect();
  if returns.is_empty() {
    return;
  }
  let entries = merge_state_items(returns.into_iter().map(|item| (state_kind_label(&item.kind), item)).collect());
  render_ste_entry_section(
    "├── Output",
    |color, text| color.section_output(text),
    &entries,
    prefix,
    display,
    out,
  );
}

fn render_ste_state(node: &EffectsGraphNode, out: &mut String, prefix: &str, display: &SteDisplay<'_>) {
  let mut raw: Vec<(&str, &StateItem)> = vec![];
  for item in &node.state {
    match item.kind.as_str() {
      "param" | "return" => {}
      "atom-def" | "atom" | "atom-read" | "atom-write" => {
        raw.push((state_kind_label(&item.kind), item));
      }
      "watch" => raw.push(("watch", item)),
      _ => raw.push((state_kind_label(&item.kind), item)),
    }
  }
  if raw.is_empty() {
    return;
  }
  let entries = merge_state_items(raw);
  render_ste_entry_section("├── State", |color, text| color.section_state(text), &entries, prefix, display, out);
}

fn render_ste_entry_section(
  header: &str,
  header_style: impl Fn(&SteColor, &str) -> String,
  entries: &[MergedStateItem],
  prefix: &str,
  display: &SteDisplay<'_>,
  out: &mut String,
) {
  out.push_str(&format!(
    "{}{}\n",
    display.color.connector(prefix),
    header_style(&display.color, header)
  ));
  let item_prefix = format!("{prefix}│   ");
  for (idx, entry) in entries.iter().enumerate() {
    let is_last = idx + 1 == entries.len();
    let conn = if is_last { "└── " } else { "├── " };
    let line = ste_merged_state_line(entry, display);
    out.push_str(&format!(
      "{}{}{}\n",
      display.color.connector(&item_prefix),
      display.color.connector(conn),
      line
    ));
    if schema_kind_shows_subtree(&entry.kind)
      && let Some(hint) = entry.type_hint.as_deref().filter(|hint| schema_should_embed(hint))
    {
      let sub_prefix = format!("{item_prefix}{}", if is_last { "    " } else { "│   " });
      render_schema_subtree(hint, &sub_prefix, display, out);
    }
  }
}

fn ste_merged_state_line(entry: &MergedStateItem, display: &SteDisplay<'_>) -> String {
  let kind = if entry.kind_label.is_empty() {
    state_kind_label(&entry.kind)
  } else {
    entry.kind_label.as_str()
  };

  if entry.kind == "return" {
    let value = entry.type_hint.as_deref().unwrap_or(&entry.name);
    return format!(
      "{} {}",
      display.color.state_kind(&format!("{kind:<8}")),
      display.color.state_name(value)
    );
  }

  if entry.kind == "param" {
    let type_part = entry
      .type_hint
      .as_deref()
      .map(|hint| format!("  {}", display.color.schema(hint)))
      .unwrap_or_default();
    return format!(
      "{} {}{type_part}",
      display.color.state_kind(&format!("{kind:<8}")),
      display.color.state_name(&entry.name)
    );
  }

  let mut name = display.color.state_name(&entry.name);
  if entry.kind == "atom-write" {
    name.push_str(&display.color.meta(" (write)"));
  } else if entry.kind == "atom-read" {
    name.push_str(&display.color.meta(" (read)"));
  } else if entry.kind == "local-write" {
    name.push_str(&display.color.meta(" (set!)"));
  }
  if entry.count > 1 {
    name.push_str(&display.color.meta(&format!(" (×{})", entry.count)));
  }

  let schema = entry
    .type_hint
    .as_deref()
    .filter(|_| schema_kind_shows_subtree(&entry.kind))
    .map(|hint| inline_schema_suffix(hint, display))
    .unwrap_or_default();

  format!("{} {}{schema}", display.color.state_kind(&format!("{kind:<8}")), name)
}

fn render_ste_transform(node: &EffectsGraphNode, out: &mut String, prefix: &str, display: &SteDisplay<'_>) {
  let has_control = !node.transform.control.is_empty();
  let has_calls = !node.transform.calls.is_empty();
  let summary = if node.transform.summary.is_empty() || node.transform.summary == "transform" {
    String::new()
  } else {
    format!("  ({})", node.transform.summary)
  };

  if !has_control && !has_calls {
    out.push_str(&format!(
      "{}{}{}\n",
      display.color.connector(prefix),
      display.color.section_transform("├── Transform"),
      display.color.meta(&summary)
    ));
    out.push_str(&format!(
      "{}{}{}\n",
      display.color.connector(prefix),
      display.color.connector("│   └── "),
      display.color.collapsed("(no calls)")
    ));
    return;
  }

  out.push_str(&format!(
    "{}{}{}\n",
    display.color.connector(prefix),
    display.color.section_transform("├── Transform"),
    display.color.meta(&summary)
  ));
  let item_prefix = format!("{prefix}│   ");
  let mut lines: Vec<String> = vec![];

  if has_control {
    lines.push(display.color.meta(&format_control_summary(&node.transform.control)));
  }

  for call in &node.transform.calls {
    lines.push(format!(
      "{} {}",
      display.color.transform_arrow("→"),
      display.color.node_fqn(&display.fqn(call), 1)
    ));
  }

  for (idx, line) in lines.iter().enumerate() {
    let conn = if idx + 1 == lines.len() { "└── " } else { "├── " };
    out.push_str(&format!(
      "{}{}{}\n",
      display.color.connector(&item_prefix),
      display.color.connector(conn),
      line
    ));
  }
}

fn render_ste_effects(node: &EffectsGraphNode, out: &mut String, prefix: &str, display: &SteDisplay<'_>) {
  if node.effects.is_empty() {
    out.push_str(&format!(
      "{}{}\n",
      display.color.connector(prefix),
      display.color.section_effects("└── Effects")
    ));
    out.push_str(&format!(
      "{}{}{}\n",
      display.color.connector(prefix),
      display.color.connector("    └── "),
      display.color.collapsed("(none — pure transform)")
    ));
    return;
  }

  out.push_str(&format!(
    "{}{}\n",
    display.color.connector(prefix),
    display.color.section_effects("└── Effects")
  ));
  let item_prefix = format!("{prefix}    ");

  let mut seen: HashSet<String> = HashSet::new();
  let mut unique_effects: Vec<&EffectItem> = vec![];
  for effect in &node.effects {
    if seen.insert(format!("{}::{}", effect.kind, effect.target)) {
      unique_effects.push(effect);
    }
  }
  unique_effects.sort_by(|a, b| a.kind.cmp(&b.kind).then(a.target.cmp(&b.target)));

  for (idx, effect) in unique_effects.iter().enumerate() {
    let conn = if idx + 1 == unique_effects.len() {
      "└── "
    } else {
      "├── "
    };
    let count_suffix = if effect.count > 1 {
      display.color.meta(&format!(" (×{})", effect.count))
    } else {
      String::new()
    };
    out.push_str(&format!(
      "{}{}{} {}{}\n",
      display.color.connector(&item_prefix),
      display.color.connector(conn),
      display.color.effect_kind(&format!("{:<14}", effect.kind)),
      display.color.effect_target(&effect.target),
      count_suffix
    ));
  }
}

pub fn format_as_json(result: &EffectsGraphResult) -> Result<String, String> {
  serde_json::to_string_pretty(result).map_err(|e| format!("Failed to serialize to JSON: {e}"))
}

use std::collections::HashMap;

use base64::Engine;
use cirru_parser::Cirru;
use serde_json::json;

#[derive(Clone, Debug)]
pub(crate) struct FfiLineMapping {
  pub generated_line: usize,
  pub original_line: usize,
  pub original_first_column: usize,
  pub code: String,
  pub source_name: String,
  pub source_content: String,
  pub symbol_name: Option<String>,
  pub line_only: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct ExplicitLinePoint {
  pub generated_line: usize,
  pub generated_indent_utf16: usize,
  pub original_line: usize,
  pub original_column: usize,
  pub symbol_name: Option<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct ExplicitLineMapping {
  pub source_name: String,
  pub source_content: String,
  pub points: Vec<ExplicitLinePoint>,
}

#[derive(Clone, Debug)]
enum SourceMapEntry {
  Ffi(FfiLineMapping),
  Explicit(ExplicitLineMapping),
}

#[derive(Clone, Debug, Default)]
pub(crate) struct SourceMapBuilder {
  entries: Vec<SourceMapEntry>,
}

impl SourceMapBuilder {
  pub(crate) fn is_empty(&self) -> bool {
    self.entries.is_empty()
  }

  pub(crate) fn len(&self) -> usize {
    self.entries.len()
  }

  pub(crate) fn truncate(&mut self, len: usize) {
    self.entries.truncate(len);
  }

  pub(crate) fn push_ffi(&mut self, mapping: FfiLineMapping) {
    self.entries.push(SourceMapEntry::Ffi(mapping));
  }

  pub(crate) fn push_explicit(&mut self, mapping: ExplicitLineMapping) {
    if !mapping.points.is_empty() {
      self.entries.push(SourceMapEntry::Explicit(mapping));
    }
  }

  pub(crate) fn build_json(&self, file_name: &str, generated_prefix_lines: usize) -> String {
    source_map_entries_json(file_name, generated_prefix_lines, &self.entries)
  }

  pub(crate) fn build_inline_comment(&self, file_name: &str, generated_prefix_lines: usize) -> String {
    let raw_json = self.build_json(file_name, generated_prefix_lines);
    let data = base64::engine::general_purpose::STANDARD.encode(raw_json);
    format!("\n//# sourceMappingURL=data:application/json;base64,{data}\n")
  }
}

/// Maps Cirru AST coordinates (`NodeLocation.coord`) within a single formatted
/// definition to 0-based `(line, utf16_column)` positions in its formatted Cirru source.
#[derive(Clone, Debug, Default)]
pub(crate) struct CirruCoordLineMap {
  coords: HashMap<Vec<u16>, (usize, usize)>,
}

#[derive(Debug)]
enum CirruScanToken {
  Leaf(String, usize, usize),
  EmptyList(usize, usize),
}

impl CirruCoordLineMap {
  pub(crate) fn from_cirru_and_source(root: &Cirru, formatted_source: &str) -> Self {
    let tokens = scan_formatted_cirru_tokens(formatted_source);
    let mut coords = HashMap::new();
    let mut cursor = 0;
    let mut path = Vec::new();
    align_cirru_node(root, &tokens, &mut cursor, &mut path, &mut coords);
    Self { coords }
  }

  pub(crate) fn lookup(&self, coord: &[u16]) -> Option<(usize, usize)> {
    let mut len = coord.len();
    loop {
      if let Some(&pos) = self.coords.get(&coord[..len]) {
        return Some(pos);
      }
      if len == 0 {
        return None;
      }
      len -= 1;
    }
  }
}

fn scan_formatted_cirru_tokens(source: &str) -> Vec<CirruScanToken> {
  let mut tokens = Vec::new();
  let mut chars = source.char_indices().peekable();
  let mut line = 0_usize;
  let mut col = 0_usize;

  while let Some((idx, ch)) = chars.next() {
    match ch {
      '\n' => {
        line += 1;
        col = 0;
      }
      '\r' => {
        if chars.peek().is_some_and(|(_, next)| *next == '\n') {
          chars.next();
        }
        line += 1;
        col = 0;
      }
      ' ' | '\t' => {
        col += ch.len_utf16();
      }
      '(' => {
        let start_col = col;
        col += 1;
        if chars.peek().is_some_and(|(_, next)| *next == ')') {
          chars.next();
          col += 1;
          tokens.push(CirruScanToken::EmptyList(line, start_col));
        }
      }
      ')' => {
        col += 1;
      }
      '"' => {
        let start_line = line;
        let start_col = col;
        col += 1;
        let mut unescaped = String::new();
        while let Some((_, c)) = chars.next() {
          if c == '\\' {
            col += 1;
            if let Some((_, esc)) = chars.next() {
              col += esc.len_utf16();
              match esc {
                'n' => unescaped.push('\n'),
                't' => unescaped.push('\t'),
                'r' => unescaped.push('\r'),
                '"' => unescaped.push('"'),
                '\\' => unescaped.push('\\'),
                other => unescaped.push(other),
              }
            }
          } else if c == '"' {
            col += 1;
            break;
          } else if c == '\n' {
            unescaped.push('\n');
            line += 1;
            col = 0;
          } else {
            unescaped.push(c);
            col += c.len_utf16();
          }
        }
        tokens.push(CirruScanToken::Leaf(unescaped, start_line, start_col));
      }
      _ => {
        let start_line = line;
        let start_col = col;
        let mut end = idx + ch.len_utf8();
        col += ch.len_utf16();
        while let Some(&(next_idx, next_ch)) = chars.peek() {
          if matches!(next_ch, ' ' | '\t' | '\n' | '\r' | '(' | ')' | '"') {
            break;
          }
          chars.next();
          end = next_idx + next_ch.len_utf8();
          col += next_ch.len_utf16();
        }
        let raw = &source[idx..end];
        if raw != "$" && raw != "," {
          tokens.push(CirruScanToken::Leaf(raw.to_owned(), start_line, start_col));
        }
      }
    }
  }
  tokens
}

fn align_cirru_node(
  node: &Cirru,
  tokens: &[CirruScanToken],
  cursor: &mut usize,
  path: &mut Vec<u16>,
  out: &mut HashMap<Vec<u16>, (usize, usize)>,
) -> Option<(usize, usize)> {
  match node {
    Cirru::Leaf(text) => {
      let limit = (*cursor + 8).min(tokens.len());
      let mut found = None;
      for (i, tok) in tokens.iter().enumerate().take(limit).skip(*cursor) {
        if let CirruScanToken::Leaf(raw, line, col) = tok
          && raw == text.as_ref()
        {
          found = Some((i, *line, *col));
          break;
        }
      }
      if found.is_none() {
        for (i, tok) in tokens.iter().enumerate().take(limit).skip(*cursor) {
          if let CirruScanToken::Leaf(_, line, col) = tok {
            found = Some((i, *line, *col));
            break;
          }
        }
      }
      if let Some((i, line, col)) = found {
        *cursor = i + 1;
        out.insert(path.clone(), (line, col));
        Some((line, col))
      } else {
        None
      }
    }
    Cirru::List(items) => {
      if items.is_empty() {
        let limit = (*cursor + 8).min(tokens.len());
        for (i, tok) in tokens.iter().enumerate().take(limit).skip(*cursor) {
          if let CirruScanToken::EmptyList(line, col) = tok {
            *cursor = i + 1;
            out.insert(path.clone(), (*line, *col));
            return Some((*line, *col));
          }
        }
        return None;
      }
      let mut first_pos = None;
      for (i, child) in items.iter().enumerate() {
        let Ok(idx) = u16::try_from(i) else {
          break;
        };
        path.push(idx);
        let child_pos = align_cirru_node(child, tokens, cursor, path, out);
        path.pop();
        if first_pos.is_none() {
          first_pos = child_pos;
        }
      }
      if let Some(pos) = first_pos {
        out.insert(path.clone(), pos);
      }
      first_pos
    }
  }
}

pub(crate) fn js_line_slices(value: &str) -> Vec<&str> {
  let mut lines = Vec::new();
  let mut characters = value.char_indices().peekable();
  let mut start = 0;
  while let Some((index, character)) = characters.next() {
    let end = match character {
      '\r' => {
        if characters.peek().is_some_and(|(_, next)| *next == '\n') {
          characters.next();
          index + 2
        } else {
          index + 1
        }
      }
      '\n' => index + 1,
      '\u{2028}' | '\u{2029}' => index + character.len_utf8(),
      _ => continue,
    };
    lines.push(&value[start..index]);
    start = end;
  }
  lines.push(&value[start..]);
  lines
}

fn vlq(mut value: i64) -> String {
  const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
  let negative = value < 0;
  if negative {
    value = -value;
  }
  let mut bits = ((value as u64) << 1) | u64::from(negative);
  let mut result = String::new();
  loop {
    let mut digit = (bits & 31) as u8;
    bits >>= 5;
    if bits != 0 {
      digit |= 32;
    }
    result.push(DIGITS[digit as usize] as char);
    if bits == 0 {
      break;
    }
  }
  result
}

#[cfg(test)]
pub(crate) fn source_map_json(file_name: &str, generated_prefix_lines: usize, mappings: &[FfiLineMapping]) -> String {
  let entries: Vec<SourceMapEntry> = mappings.iter().cloned().map(SourceMapEntry::Ffi).collect();
  source_map_entries_json(file_name, generated_prefix_lines, &entries)
}

fn source_map_entries_json(file_name: &str, generated_prefix_lines: usize, entries: &[SourceMapEntry]) -> String {
  let mut segments: Vec<(usize, usize, usize, usize, usize, Option<usize>)> = vec![];
  let mut sources = vec![];
  let mut sources_content = vec![];
  let mut names = vec![];
  let mut intern_source = |source_name: &str, source_content: &str| -> usize {
    if let Some(existing) = sources.iter().position(|s: &String| s == source_name) {
      existing
    } else {
      let idx = sources.len();
      sources.push(source_name.to_owned());
      sources_content.push(source_content.to_owned());
      idx
    }
  };
  let mut intern_name = |symbol_name: Option<&str>| -> Option<usize> {
    symbol_name.map(|sym| {
      if let Some(existing) = names.iter().position(|n: &String| n == sym) {
        existing
      } else {
        let idx = names.len();
        names.push(sym.to_owned());
        idx
      }
    })
  };
  for entry in entries {
    match entry {
      SourceMapEntry::Explicit(explicit) => {
        let source_index = intern_source(&explicit.source_name, &explicit.source_content);
        for point in &explicit.points {
          let name_index = intern_name(point.symbol_name.as_deref());
          let gen_line = generated_prefix_lines + point.generated_line;
          segments.push((gen_line, 0, source_index, point.original_line, point.original_column, name_index));
          if point.generated_indent_utf16 > 0 {
            segments.push((
              gen_line,
              point.generated_indent_utf16,
              source_index,
              point.original_line,
              point.original_column,
              None,
            ));
          }
        }
      }
      SourceMapEntry::Ffi(mapping) => {
        let source_index = intern_source(&mapping.source_name, &mapping.source_content);
        let name_index = intern_name(mapping.symbol_name.as_deref());
        if mapping.line_only {
          let source_slices = js_line_slices(&mapping.source_content);
          let orig_line_count = if source_slices.last() == Some(&"") {
            source_slices.len().saturating_sub(1)
          } else {
            source_slices.len()
          }
          .max(1);
          for (offset, line) in js_line_slices(&mapping.code).iter().enumerate() {
            let gen_line = generated_prefix_lines + mapping.generated_line + offset;
            let orig_line = (mapping.original_line + offset).min(orig_line_count - 1);
            let seg_name = if offset == 0 { name_index } else { None };
            segments.push((gen_line, 0, source_index, orig_line, mapping.original_first_column, seg_name));
            let indent_utf16 = line[..line.len() - line.trim_start().len()].encode_utf16().count();
            if indent_utf16 > 0 {
              segments.push((gen_line, indent_utf16, source_index, orig_line, mapping.original_first_column, None));
            }
          }
        } else {
          for (offset, line) in js_line_slices(&mapping.code).iter().enumerate() {
            let original_column_offset = if offset == 0 { mapping.original_first_column } else { 0 };
            for column in 0..=line.encode_utf16().count() {
              segments.push((
                generated_prefix_lines + mapping.generated_line + offset,
                column,
                source_index,
                mapping.original_line + offset,
                original_column_offset + column,
                if offset == 0 && column == 0 { name_index } else { None },
              ));
            }
          }
        }
      }
    }
  }
  segments.sort_unstable();
  let mut encoded = String::new();
  let mut generated_line = 0;
  let mut previous_generated_column = 0_i64;
  let mut previous_source = 0_i64;
  let mut previous_original_line = 0_i64;
  let mut previous_original_column = 0_i64;
  let mut previous_name = 0_i64;
  for (line, column, source, original_line, original_column, name_idx) in segments {
    while generated_line < line {
      encoded.push(';');
      generated_line += 1;
      previous_generated_column = 0;
    }
    if !encoded.is_empty() && !encoded.ends_with(';') {
      encoded.push(',');
    }
    encoded.push_str(&vlq(column as i64 - previous_generated_column));
    encoded.push_str(&vlq(source as i64 - previous_source));
    encoded.push_str(&vlq(original_line as i64 - previous_original_line));
    encoded.push_str(&vlq(original_column as i64 - previous_original_column));
    if let Some(n_idx) = name_idx {
      encoded.push_str(&vlq(n_idx as i64 - previous_name));
      previous_name = n_idx as i64;
    }
    previous_generated_column = column as i64;
    previous_source = source as i64;
    previous_original_line = original_line as i64;
    previous_original_column = original_column as i64;
  }
  let map = json!({
    "version": 3,
    "file": file_name,
    "sources": sources,
    "sourcesContent": sources_content,
    "names": names,
    "mappings": encoded,
  });
  map.to_string()
}

#[cfg(test)]
pub(crate) fn source_map_comment(file_name: &str, generated_prefix_lines: usize, mappings: &[FfiLineMapping]) -> String {
  let raw_json = source_map_json(file_name, generated_prefix_lines, mappings);
  let data = base64::engine::general_purpose::STANDARD.encode(raw_json);
  format!("\n//# sourceMappingURL=data:application/json;base64,{data}\n")
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn maps_separated_source_ranges_at_line_granularity() {
    let comment = source_map_comment(
      "app.main.mjs",
      2,
      &[
        FfiLineMapping {
          generated_line: 3,
          original_line: 1,
          original_first_column: 0,
          code: "ab\nc".to_owned(),
          source_name: "calcit://app@0.1/app.main/a/inline".to_owned(),
          source_content: "\n(x) => {\n  throw x\n}".to_owned(),
          symbol_name: None,
          line_only: false,
        },
        FfiLineMapping {
          generated_line: 8,
          original_line: 0,
          original_first_column: 0,
          code: "x".to_owned(),
          source_name: "calcit://app@0.1/app.main/b/file/a.js".to_owned(),
          source_content: "(x) => x".to_owned(),
          symbol_name: None,
          line_only: false,
        },
      ],
    );
    let data = comment.trim().split_once(',').unwrap().1;
    let map: serde_json::Value = serde_json::from_slice(&base64::engine::general_purpose::STANDARD.decode(data).unwrap()).unwrap();
    assert!(map["mappings"].as_str().unwrap().starts_with(";;;;;AACA,CAAC,CAAC;AACF,CAAC"));
    assert_eq!(map["sources"].as_array().unwrap().len(), 2);
    assert_eq!(js_line_slices("α\r\nβ\rγ\u{2028}δ\u{2029}ε"), ["α", "β", "γ", "δ", "ε"]);
  }

  #[test]
  fn cirru_coord_line_map_resolves_nested_expressions_and_empty_lists() {
    let root = Cirru::List(vec![
      Cirru::leaf("defn"),
      Cirru::leaf("sum-to"),
      Cirru::List(vec![Cirru::leaf("n"), Cirru::leaf("acc")]),
      Cirru::List(vec![
        Cirru::leaf("if"),
        Cirru::List(vec![Cirru::leaf("="), Cirru::leaf("n"), Cirru::leaf("0")]),
        Cirru::leaf("acc"),
        Cirru::List(vec![
          Cirru::leaf("recur"),
          Cirru::List(vec![Cirru::leaf("-"), Cirru::leaf("n"), Cirru::leaf("1")]),
          Cirru::List(vec![Cirru::leaf("+"), Cirru::leaf("acc"), Cirru::leaf("n")]),
        ]),
      ]),
    ]);
    let formatted = "defn sum-to (n acc)\n  if (= n 0) acc\n    recur (- n 1) (+ acc n)\n";
    let map = CirruCoordLineMap::from_cirru_and_source(&root, formatted);
    assert_eq!(map.lookup(&[]), Some((0, 0)));
    assert_eq!(map.lookup(&[3]), Some((1, 2)));
    assert_eq!(map.lookup(&[3, 1]), Some((1, 6)));
    assert_eq!(map.lookup(&[3, 3]), Some((2, 4)));
    // Non-existent deeper child falls back to nearest enclosing coordinate
    assert_eq!(map.lookup(&[3, 3, 99]), Some((2, 4)));
  }
}

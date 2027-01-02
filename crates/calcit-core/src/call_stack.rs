use crate::calcit::{Calcit, CalcitListView, NodeLocation};
use crate::data::cirru;
use crate::data::edn;
use cirru_edn::Edn;
use cirru_edn::EdnListView;
use std::borrow::Cow;
use std::cell::RefCell;
use std::fmt;
use std::fs;
use std::hash::Hash;
use std::sync::{
  Arc, LazyLock,
  atomic::{AtomicBool, AtomicU32, Ordering},
};

static TRACK_STACK: AtomicBool = AtomicBool::new(true);
static NEXT_ARENA_THREAD_ID: AtomicU32 = AtomicU32::new(1);
static EMPTY_RPDS_STACK: LazyLock<rpds::ListSync<CalcitStack>> = LazyLock::new(rpds::ListSync::new_sync);

/// control global stack usage
pub fn set_using_stack(b: bool) {
  TRACK_STACK.store(b, Ordering::Relaxed);
}

/// defaults to `true`
#[inline(always)]
pub fn using_stack() -> bool {
  TRACK_STACK.load(Ordering::Relaxed)
}

#[derive(Debug, PartialEq, Clone, Eq, Ord, PartialOrd, Hash)]
pub struct CalcitStack {
  pub ns: Arc<str>,
  pub def: Arc<str>,
  pub code: Calcit, // built in functions may not contain code
  pub args: Vec<Calcit>,
  pub kind: StackKind,
}

impl fmt::Display for CalcitStack {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    write!(f, "Stack {}/{} {}", self.ns, self.def, self.kind)
  }
}

#[derive(Debug, PartialEq, Copy, Clone, Eq, Ord, PartialOrd, Hash)]
pub enum StackKind {
  Fn,
  Proc,
  Method,
  Macro,
  /// tracks builtin syntax
  Syntax,
  /// track preprocessing, mainly used in js backend
  Codegen,
}

impl fmt::Display for StackKind {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    match &self {
      Self::Fn => write!(f, "fn"),
      Self::Proc => write!(f, "proc"),
      Self::Method => write!(f, "method"),
      Self::Macro => write!(f, "macro"),
      Self::Syntax => write!(f, "syntax"),
      Self::Codegen => write!(f, "codegen"),
    }
  }
}

/// Borrowed string handle for a zero-allocation active call-stack frame.
#[derive(Clone, Copy)]
pub(crate) enum FrameStr<'a> {
  Arc(&'a Arc<str>),
  Str(&'a str),
}

/// Borrowed code handle for a zero-allocation active call-stack frame.
#[derive(Clone, Copy)]
pub(crate) enum FrameCode<'a> {
  Nil,
  Expr(&'a Calcit),
  View(&'a CalcitListView<'a>),
}

/// Borrowed arguments handle for a zero-allocation active call-stack frame.
#[derive(Clone, Copy)]
pub(crate) enum FrameArgs<'a> {
  Empty,
  Slice(&'a [Calcit]),
  View(&'a CalcitListView<'a>),
}

#[derive(Clone, Copy)]
enum RawFrameCode {
  Nil,
  Expr(*const Calcit),
  View(*const CalcitListView<'static>),
}

impl RawFrameCode {
  fn to_calcit(self) -> Calcit {
    // SAFETY: Dereferenced only on the owning thread while the enclosing `with_frame`
    // activation is still live on the Rust stack (verified via `thread_key` + `epoch`).
    unsafe {
      match self {
        Self::Nil => Calcit::Nil,
        Self::Expr(ptr) => (*ptr).clone(),
        Self::View(view_ptr) => Calcit::from((*view_ptr).to_vec()),
      }
    }
  }
}

#[derive(Clone, Copy)]
enum RawFrameArgs {
  Empty,
  Slice { ptr: *const Calcit, len: usize },
  View(*const CalcitListView<'static>),
}

impl RawFrameArgs {
  fn to_vec(self) -> Vec<Calcit> {
    // SAFETY: Same lifetime invariant as `RawFrameCode::to_calcit`.
    unsafe {
      match self {
        Self::Empty => Vec::new(),
        Self::Slice { ptr, len } => std::slice::from_raw_parts(ptr, len).to_vec(),
        Self::View(view_ptr) => (*view_ptr).to_vec(),
      }
    }
  }
}

#[derive(Clone, Copy)]
struct RawActiveFrame {
  ns_ptr: *const u8,
  def_ptr: *const u8,
  ns_len: u32,
  def_len: u32,
  kind: StackKind,
  code: RawFrameCode,
  args: RawFrameArgs,
  parent: Option<u32>,
  /// Valid when `parent.is_none()`: points to the root `CallStackList.base` passed to `with_frame`.
  root_base: *const rpds::ListSync<CalcitStack>,
  /// Total number of frames (`active_depth + root_base.len()`) cached on push for O(1) `len()`.
  total_len: u32,
  epoch: u32,
}

impl RawActiveFrame {
  #[inline]
  fn ns_str<'a>(&self) -> &'a str {
    // SAFETY: Derived from a valid `&str` / `&Arc<str>` live for the enclosing `with_frame` call.
    unsafe { std::str::from_utf8_unchecked(std::slice::from_raw_parts(self.ns_ptr, self.ns_len as usize)) }
  }

  #[inline]
  fn def_str<'a>(&self) -> &'a str {
    // SAFETY: Derived from a valid `&str` / `&Arc<str>` live for the enclosing `with_frame` call.
    unsafe { std::str::from_utf8_unchecked(std::slice::from_raw_parts(self.def_ptr, self.def_len as usize)) }
  }

  fn to_calcit_stack(self) -> CalcitStack {
    CalcitStack {
      ns: Arc::from(self.ns_str()),
      def: Arc::from(self.def_str()),
      code: self.code.to_calcit(),
      args: self.args.to_vec(),
      kind: self.kind,
    }
  }
}

struct ActiveFrameArena {
  thread_id: u32,
  frames: Vec<RawActiveFrame>,
  next_epoch: u32,
}

impl Default for ActiveFrameArena {
  fn default() -> Self {
    Self {
      thread_id: NEXT_ARENA_THREAD_ID.fetch_add(1, Ordering::Relaxed),
      frames: Vec::with_capacity(64),
      next_epoch: 1,
    }
  }
}

thread_local! {
  static ACTIVE_FRAME_ARENA: RefCell<ActiveFrameArena> = RefCell::new(ActiveFrameArena::default());
}

#[inline(always)]
fn current_thread_arena_id() -> u32 {
  ACTIVE_FRAME_ARENA.with(|arena| arena.borrow().thread_id)
}

#[derive(Default)]
enum CallStackStorage {
  #[default]
  Empty,
  Active {
    thread_id: u32,
    idx: u32,
    epoch: u32,
  },
  Materialized(Box<rpds::ListSync<CalcitStack>>),
}

#[derive(Default)]
pub struct CallStackList(CallStackStorage);

const _: () = assert!(std::mem::size_of::<CallStackList>() <= 16);

impl Clone for CallStackList {
  #[inline]
  fn clone(&self) -> Self {
    match &self.0 {
      CallStackStorage::Empty => Self(CallStackStorage::Empty),
      CallStackStorage::Materialized(list) => Self(CallStackStorage::Materialized(list.clone())),
      CallStackStorage::Active { .. } => Self::from_rpds(self.materialize_rpds()),
    }
  }
}

impl fmt::Debug for CallStackList {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.debug_tuple("CallStackList").field(&*self.as_list()).finish()
  }
}

impl PartialEq for CallStackList {
  fn eq(&self, other: &Self) -> bool {
    *self.as_list() == *other.as_list()
  }
}

impl Eq for CallStackList {}

struct ActiveFramePopGuard {
  arena_cell: *const RefCell<ActiveFrameArena>,
  expected_idx: usize,
}

impl Drop for ActiveFramePopGuard {
  #[inline(always)]
  fn drop(&mut self) {
    // SAFETY: `ActiveFramePopGuard` is a non-escaping stack local inside `with_frame` on the
    // thread that owns `arena_cell`; `f` has already returned (or unwound) so no borrow is active.
    let arena_ref = unsafe { &*self.arena_cell };
    let mut arena = arena_ref.borrow_mut();
    debug_assert_eq!(arena.frames.len(), self.expected_idx + 1);
    arena.frames.truncate(self.expected_idx);
  }
}

/// Push a lightweight active frame for the duration of `f` without heap allocation.
///
/// If `f` clones `next_stack` (e.g. when constructing a `CalcitErr` or spawning an async task)
/// or inspects stack frames for diagnostics, the active chain is materialized on demand into
/// an owned `rpds::ListSync<CalcitStack>` identical to `CallStackList::extend`.
#[inline]
pub(crate) fn with_frame<'a, R>(
  parent: &'a CallStackList,
  ns: FrameStr<'a>,
  def: FrameStr<'a>,
  kind: StackKind,
  code: FrameCode<'a>,
  args: FrameArgs<'a>,
  f: impl FnOnce(&CallStackList) -> R,
) -> R {
  if !using_stack() {
    return f(parent);
  }

  let ns_s: &str = match ns {
    FrameStr::Arc(a) => a.as_ref(),
    FrameStr::Str(s) => s,
  };
  let def_s: &str = match def {
    FrameStr::Arc(a) => a.as_ref(),
    FrameStr::Str(s) => s,
  };
  let raw_code = match code {
    FrameCode::Nil => RawFrameCode::Nil,
    FrameCode::Expr(c) => RawFrameCode::Expr(c as *const Calcit),
    FrameCode::View(v) => RawFrameCode::View((v as *const CalcitListView<'a>).cast::<CalcitListView<'static>>()),
  };
  let raw_args = match args {
    FrameArgs::Empty => RawFrameArgs::Empty,
    FrameArgs::Slice(s) => RawFrameArgs::Slice {
      ptr: s.as_ptr(),
      len: s.len(),
    },
    FrameArgs::View(v) => RawFrameArgs::View((v as *const CalcitListView<'a>).cast::<CalcitListView<'static>>()),
  };

  let (arena_cell, idx, epoch, thread_id) = ACTIVE_FRAME_ARENA.with(|cell| {
    let cell_ptr = cell as *const RefCell<ActiveFrameArena>;
    let mut arena = cell.borrow_mut();
    let thread_id = arena.thread_id;
    let (parent_idx, root_base, parent_len) = match &parent.0 {
      CallStackStorage::Empty => (None, std::ptr::null(), 0),
      CallStackStorage::Active {
        thread_id: p_tid,
        idx: p_idx,
        epoch: p_epoch,
      } if *p_tid == thread_id => {
        let p_frame = &arena.frames[*p_idx as usize];
        debug_assert_eq!(p_frame.epoch, *p_epoch);
        (Some(*p_idx), std::ptr::null(), p_frame.total_len)
      }
      CallStackStorage::Active { .. } => (None, std::ptr::null(), 0),
      CallStackStorage::Materialized(list) => (None, list.as_ref() as *const rpds::ListSync<CalcitStack>, list.len() as u32),
    };
    let slot_idx = arena.frames.len();
    let epoch = arena.next_epoch;
    arena.next_epoch = epoch.wrapping_add(1);
    arena.frames.push(RawActiveFrame {
      ns_ptr: ns_s.as_ptr(),
      def_ptr: def_s.as_ptr(),
      ns_len: ns_s.len() as u32,
      def_len: def_s.len() as u32,
      kind,
      code: raw_code,
      args: raw_args,
      parent: parent_idx,
      root_base,
      total_len: parent_len.saturating_add(1),
      epoch,
    });
    (cell_ptr, slot_idx, epoch, thread_id)
  });

  let _guard = ActiveFramePopGuard {
    arena_cell,
    expected_idx: idx,
  };
  let next_stack = CallStackList(CallStackStorage::Active {
    thread_id,
    idx: idx as u32,
    epoch,
  });
  f(&next_stack)
}

impl CallStackList {
  #[inline]
  fn from_rpds(list: rpds::ListSync<CalcitStack>) -> Self {
    if list.is_empty() {
      Self(CallStackStorage::Empty)
    } else {
      Self(CallStackStorage::Materialized(Box::new(list)))
    }
  }

  pub fn len(&self) -> usize {
    match &self.0 {
      CallStackStorage::Empty => 0,
      CallStackStorage::Materialized(list) => list.len(),
      CallStackStorage::Active { thread_id, idx, epoch } => {
        if *thread_id == current_thread_arena_id() {
          ACTIVE_FRAME_ARENA.with(|cell| {
            let arena = cell.borrow();
            arena
              .frames
              .get(*idx as usize)
              .filter(|f| f.epoch == *epoch)
              .map(|f| f.total_len as usize)
              .unwrap_or(0)
          })
        } else {
          0
        }
      }
    }
  }

  #[inline]
  pub fn is_empty(&self) -> bool {
    matches!(self.0, CallStackStorage::Empty)
  }

  /// Borrow the underlying materialized list when no lazy active frames exist,
  /// or materialize the full frame list on demand for diagnostics.
  #[inline]
  pub fn as_list(&self) -> Cow<'_, rpds::ListSync<CalcitStack>> {
    match &self.0 {
      CallStackStorage::Empty => Cow::Borrowed(&EMPTY_RPDS_STACK),
      CallStackStorage::Materialized(list) => Cow::Borrowed(list.as_ref()),
      CallStackStorage::Active { .. } => Cow::Owned(self.materialize_rpds()),
    }
  }

  /// Fast inspection of the innermost `(ns, def)` label without materializing the full stack.
  pub(crate) fn top_ns_def_label(&self) -> Option<String> {
    match &self.0 {
      CallStackStorage::Empty => None,
      CallStackStorage::Materialized(list) => list.first().map(|frame| format!("{}/{}", frame.ns, frame.def)),
      CallStackStorage::Active { thread_id, idx, epoch } if *thread_id == current_thread_arena_id() => {
        ACTIVE_FRAME_ARENA.with(|cell| {
          let arena = cell.borrow();
          let frame = arena.frames.get(*idx as usize)?;
          if frame.epoch != *epoch {
            return None;
          }
          Some(format!("{}/{}", frame.ns_str(), frame.def_str()))
        })
      }
      CallStackStorage::Active { .. } => None,
    }
  }

  #[cold]
  fn materialize_rpds(&self) -> rpds::ListSync<CalcitStack> {
    let (thread_id, active_idx, active_epoch) = match &self.0 {
      CallStackStorage::Empty => return rpds::ListSync::new_sync(),
      CallStackStorage::Materialized(list) => return (**list).clone(),
      CallStackStorage::Active { thread_id, idx, epoch } => (*thread_id, *idx, *epoch),
    };
    if thread_id != current_thread_arena_id() {
      return rpds::ListSync::new_sync();
    }
    ACTIVE_FRAME_ARENA.with(|cell| {
      let arena = cell.borrow();
      let mut chain_indices: Vec<usize> = Vec::new();
      let mut cur = Some(active_idx);
      let mut root_base_ptr: *const rpds::ListSync<CalcitStack> = std::ptr::null();

      while let Some(idx) = cur {
        let Some(frame) = arena.frames.get(idx as usize) else {
          break;
        };
        if chain_indices.is_empty() && frame.epoch != active_epoch {
          return rpds::ListSync::new_sync();
        }
        chain_indices.push(idx as usize);
        if frame.parent.is_none() {
          root_base_ptr = frame.root_base;
        }
        cur = frame.parent;
      }

      let mut list = if !root_base_ptr.is_null() {
        // SAFETY: `root_base_ptr` points to the root `CallStackList`'s `ListSync` passed to the
        // outermost `with_frame` in this active chain, which is still alive on this thread's stack.
        unsafe { (*root_base_ptr).clone() }
      } else {
        rpds::ListSync::new_sync()
      };

      for &idx in chain_indices.iter().rev() {
        list = list.push_front(arena.frames[idx].to_calcit_stack());
      }
      list
    })
  }

  pub fn push_left(&self, v: CalcitStack) -> CallStackList {
    let mut base = self.materialize_rpds();
    base = base.push_front(v);
    CallStackList::from_rpds(base)
  }

  /// create new entry to the tree
  pub fn extend(
    &self,
    ns: impl Into<Arc<str>>,
    def: impl Into<Arc<str>>,
    kind: StackKind,
    code: &Calcit,
    args: &[Calcit],
  ) -> CallStackList {
    let b = TRACK_STACK.load(Ordering::Relaxed);
    if b {
      self.push_left(CalcitStack {
        ns: ns.into(),
        def: def.into(),
        code: code.to_owned(),
        args: args.to_owned(),
        kind,
      })
    } else {
      self.to_owned()
    }
  }

  /// create new entry when code and args are already owned, avoiding an extra clone of args
  pub fn extend_owned(
    &self,
    ns: impl Into<Arc<str>>,
    def: impl Into<Arc<str>>,
    kind: StackKind,
    code: Calcit,
    args: Vec<Calcit>,
  ) -> CallStackList {
    let b = TRACK_STACK.load(Ordering::Relaxed);
    if b {
      self.push_left(CalcitStack {
        ns: ns.into(),
        def: def.into(),
        code,
        args,
        kind,
      })
    } else {
      self.to_owned()
    }
  }
}

// show simplified version of stack
pub fn show_stack(stack: &CallStackList) {
  let frames = stack.as_list();
  eprintln!("\ncall stack:");
  for s in frames.iter() {
    let is_macro = s.kind == StackKind::Macro;
    eprintln!("  {}/{}{}", s.ns, s.def, if is_macro { "\t ~macro" } else { "" });
  }
}

pub fn display_stack(failure: &str, stack: &CallStackList, location: Option<&Arc<NodeLocation>>) -> Result<(), String> {
  display_stack_with_docs(failure, stack, location, None)
}

fn stack_argument_to_edn(value: &Calcit) -> Edn {
  edn::calcit_to_edn(value).unwrap_or_else(|error| Edn::str(format!("<non-EDN stack argument: {error}>")))
}

pub fn display_stack_with_docs(
  failure: &str,
  stack: &CallStackList,
  location: Option<&Arc<NodeLocation>>,
  hint: Option<&str>,
) -> Result<(), String> {
  let frames = stack.as_list();
  let fallback_location: Option<Arc<NodeLocation>> = location.cloned().or_else(|| {
    if let Some(loc) = find_preferred_macro_location(stack) {
      return Some(Arc::new(loc));
    }

    let mut candidates: Vec<Arc<NodeLocation>> = vec![];
    for s in frames.iter() {
      if let Some(loc) = find_location_in_calcit(&s.code).or_else(|| s.args.iter().find_map(find_location_in_calcit)) {
        candidates.push(Arc::new(loc));
      }
    }

    candidates
      .iter()
      .find(|loc| loc.ns.as_ref() != crate::calcit::CORE_NS)
      .cloned()
      .or_else(|| candidates.into_iter().next())
      .or_else(|| {
        frames
          .first()
          .map(|s| Arc::new(NodeLocation::new(s.ns.to_owned(), s.def.to_owned(), Arc::new(vec![]))))
      })
  });
  let mut stack_rows: Vec<(usize, &CalcitStack, Option<NodeLocation>)> = vec![];
  for (idx, s) in frames.iter().enumerate() {
    let stack_location = find_location_in_calcit(&s.code).or_else(|| s.args.iter().find_map(find_location_in_calcit));
    stack_rows.push((idx, s, stack_location));
  }

  let current_package = fallback_location
    .as_deref()
    .map(|l| root_ns(&l.ns).to_string())
    .or_else(|| {
      stack_rows.iter().find_map(|(_, _, loc)| {
        loc
          .as_ref()
          .and_then(|l| (!is_calcit_ns(&l.ns)).then(|| root_ns(&l.ns).to_string()))
      })
    })
    .or_else(|| {
      stack_rows
        .iter()
        .find_map(|(_, s, _)| (!is_calcit_ns(&s.ns)).then(|| root_ns(&s.ns).to_string()))
    })
    .unwrap_or_else(|| String::from(crate::calcit::CORE_NS));

  stack_rows.sort_by_key(|(idx, s, loc)| {
    let ns_for_priority = loc.as_ref().map(|l| l.ns.as_ref()).unwrap_or_else(|| s.ns.as_ref());
    let priority = if root_ns(ns_for_priority) == current_package {
      0
    } else if is_calcit_ns(ns_for_priority) {
      2
    } else {
      1
    };
    (priority, *idx)
  });

  eprintln!("\nStack:");
  for (_, s, stack_location) in &stack_rows {
    let is_macro = s.kind == StackKind::Macro;
    match stack_location {
      Some(l) => eprintln!("  {}/{}{} @ {l}", s.ns, s.def, if is_macro { "\t ~macro" } else { "" }),
      None => eprintln!("  {}/{}{}", s.ns, s.def, if is_macro { "\t ~macro" } else { "" }),
    }
  }

  eprintln!("\nFailure: {failure}");
  if let Some(l) = fallback_location.as_deref() {
    eprintln!("  at {l}");
    if let Some(snippet) = crate::data::cirru_snippet::render_location_snippet(l) {
      for line in snippet.lines() {
        eprintln!("    {line}");
      }
    }
  }
  if let Some(h) = hint {
    eprintln!("\n{h}");
  } else if let Some((ns, def, examples)) = find_stack_examples(stack) {
    eprintln!("examples: cargo run --bin calcit -- calcit.cirru query def {ns}/{def} --only examples");
    if !examples.is_empty() {
      eprintln!("sample examples:");
      for line in examples.iter().take(2) {
        eprintln!("  - {line}");
      }
    }
  }

  let mut stack_list = EdnListView::default();
  for (_, s, stack_location) in &stack_rows {
    let mut args = EdnListView::default();
    for v in s.args.iter() {
      let edn_val = stack_argument_to_edn(v);
      args.push(edn::compact_edn_for_display(&edn_val, 0));
    }
    let mut info_map = vec![
      (Edn::tag("def"), format!("{}/{}", s.ns, s.def).into()),
      (
        Edn::tag("code"),
        // Preprocessed code can hold values without a Cirru form (e.g. a hint-fn schema Map);
        // fall back to the Lisp display so reporting never replaces the original failure.
        Edn::str(match cirru::calcit_to_cirru(&s.code) {
          Ok(code) => edn::format_edn_display(&Edn::Quote(code)),
          Err(_) => s.code.lisp_str(),
        }),
      ),
      (Edn::tag("args"), args.into()),
      (Edn::tag("kind"), Edn::tag(s.kind.to_string())),
      (
        Edn::tag("location"),
        match stack_location {
          Some(l) => l.into(),
          None => Edn::Nil,
        },
      ),
    ];

    // Add documentation if available from program data (falling back lazily to bundled core metadata)
    let doc_opt = crate::program::lookup_def_doc(&s.ns, &s.def).or_else(|| {
      (crate::program::has_def_code(&s.ns, &s.def) && crate::program::has_bundled_core_source())
        .then(|| crate::lookup_bundled_core_def_doc(&s.ns, &s.def))
        .flatten()
    });
    if let Some(doc) = doc_opt {
      info_map.push((Edn::tag("doc"), doc.into()));
    }

    // Add examples if available from program data (falling back lazily to bundled core metadata)
    let examples_opt = crate::program::lookup_def_examples(&s.ns, &s.def).or_else(|| {
      (crate::program::has_def_code(&s.ns, &s.def) && crate::program::has_bundled_core_source())
        .then(|| crate::lookup_bundled_core_def_examples(&s.ns, &s.def))
        .flatten()
    });
    if let Some(examples) = examples_opt {
      let mut examples_list = EdnListView::default();
      for example in examples {
        examples_list.push(example.into());
      }
      info_map.push((Edn::tag("examples"), examples_list.into()));
    }

    let info = Edn::map_from_iter(info_map);
    stack_list.push(info);
  }

  let mut snapshot_fields = vec![(Edn::tag("message"), failure.into()), (Edn::tag("stack"), stack_list.into())];
  if let Some(h) = hint {
    snapshot_fields.push((Edn::tag("hint"), h.into()));
  }
  snapshot_fields.push((
    Edn::tag("location"),
    match fallback_location.as_deref() {
      Some(l) => l.into(),
      None => Edn::Nil,
    },
  ));

  let snapshot_edn = Edn::map_from_iter(snapshot_fields);
  let content = cirru_edn::format(&edn::compact_edn_for_display(&snapshot_edn, 0), true)?;
  let error_snapshot = crate::project_state::active_state_file(crate::project_state::ERROR_STATE_FILE);
  if let Some(parent) = error_snapshot.parent() {
    let _ = fs::create_dir_all(parent);
  }
  let _ = fs::write(&error_snapshot, content);
  eprintln!("\nrun `cat {}` to read stack details.", error_snapshot.display());
  Ok(())
}

fn root_ns(ns: &str) -> &str {
  ns.split('.').next().unwrap_or(ns)
}

fn is_calcit_ns(ns: &str) -> bool {
  ns == crate::calcit::CORE_NS || ns.starts_with("calcit.")
}

fn find_location_in_calcit(v: &Calcit) -> Option<NodeLocation> {
  match v {
    Calcit::List(items) => items.iter().find_map(find_location_in_calcit),
    Calcit::Recur(items) => items.iter().find_map(find_location_in_calcit),
    _ => v.get_location(),
  }
}

pub(crate) fn find_preferred_macro_location(stack: &CallStackList) -> Option<NodeLocation> {
  let frames = stack.as_list();
  let mut macro_locations: Vec<NodeLocation> = vec![];
  for item in frames.iter() {
    if item.kind != StackKind::Macro {
      continue;
    }
    if let Some(loc) = find_location_in_calcit(&item.code).or_else(|| item.args.iter().find_map(find_location_in_calcit)) {
      macro_locations.push(loc);
    }
  }

  macro_locations
    .iter()
    .find(|loc| loc.ns.as_ref() != crate::calcit::CORE_NS)
    .cloned()
    .or_else(|| macro_locations.into_iter().next())
}

/// A macro call on the stack written in `ns/def`, when that definition's
/// source is part of the expansion currently being preprocessed.
pub(crate) fn find_macro_location_in_def(stack: &CallStackList, ns: &str, def: &str) -> Option<NodeLocation> {
  stack
    .as_list()
    .iter()
    .filter(|item| item.kind == StackKind::Macro)
    .filter_map(|item| find_location_in_calcit(&item.code).or_else(|| item.args.iter().find_map(find_location_in_calcit)))
    .find(|location| location.ns.as_ref() == ns && location.def.as_ref() == def)
}

fn find_stack_examples(stack: &CallStackList) -> Option<(String, String, Vec<String>)> {
  let frames = stack.as_list();
  let mut macro_fallback: Option<(String, String, Vec<String>)> = None;

  for item in frames.iter() {
    if item.kind != StackKind::Macro {
      continue;
    }
    if is_internal_macro_ns(&item.ns) {
      if macro_fallback.is_none() {
        macro_fallback = lookup_macro_examples_target(item);
      }
      continue;
    }

    if is_macro_called_from_user(item) {
      if let Some(target) = lookup_macro_examples_target(item) {
        return Some(target);
      }
    } else if macro_fallback.is_none() {
      macro_fallback = lookup_macro_examples_target(item);
    }
  }

  if macro_fallback.is_some() {
    return macro_fallback;
  }

  for item in frames.iter() {
    if let Some(examples) = crate::program::lookup_def_examples(&item.ns, &item.def) {
      if examples.is_empty() {
        continue;
      }
      let mut rendered = vec![];
      for example in examples.iter().take(2) {
        rendered.push(match cirru_parser::format_expr_one_liner(example) {
          Ok(v) => v,
          Err(_) => example.to_string(),
        });
      }
      return Some((item.ns.to_string(), item.def.to_string(), rendered));
    }
  }
  None
}

fn lookup_macro_examples_target(item: &CalcitStack) -> Option<(String, String, Vec<String>)> {
  if let Some(examples) = crate::program::lookup_def_examples(&item.ns, &item.def) {
    if examples.is_empty() {
      return Some((item.ns.to_string(), item.def.to_string(), vec![]));
    }
    let mut rendered = vec![];
    for example in examples.iter().take(2) {
      rendered.push(match cirru_parser::format_expr_one_liner(example) {
        Ok(v) => v,
        Err(_) => example.to_string(),
      });
    }
    return Some((item.ns.to_string(), item.def.to_string(), rendered));
  }
  if crate::program::has_def_code(&item.ns, &item.def) {
    return Some((item.ns.to_string(), item.def.to_string(), vec![]));
  }
  None
}

fn is_macro_called_from_user(item: &CalcitStack) -> bool {
  find_location_in_calcit(&item.code)
    .or_else(|| item.args.iter().find_map(find_location_in_calcit))
    .is_some_and(|loc| loc.ns.as_ref() != crate::calcit::CORE_NS)
}

fn is_internal_macro_ns(ns: &str) -> bool {
  ns == "calcit.internal" || ns.starts_with("calcit.internal.")
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn stack_arguments_keep_non_edn_values_from_masking_the_failure() {
    assert_eq!(stack_argument_to_edn(&Calcit::Number(42.0)), Edn::Number(42.0));
    assert_eq!(
      stack_argument_to_edn(&Calcit::Unit),
      Edn::str("<non-EDN stack argument: not able to generate EDN: Unit>")
    );
  }

  #[test]
  fn lazy_with_frame_materializes_identical_frames_and_isolates_fresh_roots() {
    let base = CallStackList::default().extend("app.root", "boot", StackKind::Fn, &Calcit::Nil, &[Calcit::Number(0.0)]);
    let arg1 = [Calcit::Number(1.0)];
    let arg2 = [Calcit::Number(2.0)];

    let cloned_inner = with_frame(
      &base,
      FrameStr::Str("app.main"),
      FrameStr::Str("outer"),
      StackKind::Fn,
      FrameCode::Nil,
      FrameArgs::Slice(&arg1),
      |s1| {
        assert_eq!(s1.len(), 2);
        assert_eq!(s1.top_ns_def_label().as_deref(), Some("app.main/outer"));

        // Fresh default stack used inside a nested call must remain independent of outer active frames.
        let fresh = CallStackList::default();
        let fresh_cloned = with_frame(
          &fresh,
          FrameStr::Str("calcit.core"),
          FrameStr::Str("helper"),
          StackKind::Fn,
          FrameCode::Nil,
          FrameArgs::Empty,
          |sf| {
            assert_eq!(sf.len(), 1);
            sf.clone()
          },
        );
        assert_eq!(fresh_cloned.len(), 1);
        assert_eq!(fresh_cloned.top_ns_def_label().as_deref(), Some("calcit.core/helper"));

        with_frame(
          s1,
          FrameStr::Str("app.main"),
          FrameStr::Str("inner"),
          StackKind::Method,
          FrameCode::Nil,
          FrameArgs::Slice(&arg2),
          |s2| {
            assert_eq!(s2.len(), 3);
            assert_eq!(s2.top_ns_def_label().as_deref(), Some("app.main/inner"));
            s2.clone()
          },
        )
      },
    );

    let expected = base.extend("app.main", "outer", StackKind::Fn, &Calcit::Nil, &arg1).extend(
      "app.main",
      "inner",
      StackKind::Method,
      &Calcit::Nil,
      &arg2,
    );
    assert_eq!(cloned_inner, expected);
  }
}

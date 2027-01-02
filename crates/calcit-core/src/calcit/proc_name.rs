use std::collections::HashMap;
use std::sync::{Arc, LazyLock};

use strum::IntoEnumIterator;
use strum_macros::{AsRefStr, EnumIter, EnumString};

/// represent builtin functions for performance reasons.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, EnumString, EnumIter, strum_macros::Display, AsRefStr)]
pub enum CalcitProc {
  // meta
  #[strum(serialize = "&type-of")]
  TypeOf,
  #[strum(serialize = "recur")]
  Recur,
  #[strum(serialize = "format-to-lisp")]
  FormatToLisp,
  #[strum(serialize = "format-to-cirru")]
  FormatToCirru,
  #[strum(serialize = "&reset-gensym-index!")]
  NativeResetGenSymIndex,
  #[strum(serialize = "&get-calcit-running-mode")]
  NativeGetCalcitRunningMode,
  #[strum(serialize = "generate-id!")]
  GenerateId,
  #[strum(serialize = "turn-symbol")]
  TurnSymbol,
  #[strum(serialize = "&turn-tag")]
  TurnTag,
  #[strum(serialize = "&compare")]
  NativeCompare,
  #[strum(serialize = "&get-os")]
  NativeGetOs,
  #[strum(serialize = "&get-def-doc")]
  NativeGetDefDoc,
  #[strum(serialize = "&get-def-schema")]
  NativeGetDefSchema,
  #[strum(serialize = "&buffer")]
  NativeBuffer,
  #[strum(serialize = "&buffer:count")]
  NativeBufferCount,
  #[strum(serialize = "&buffer:from-utf8")]
  NativeBufferFromUtf8,
  #[strum(serialize = "&buffer:to-utf8")]
  NativeBufferToUtf8,
  #[strum(serialize = "&buffer:from-bytes")]
  NativeBufferFromBytes,
  #[strum(serialize = "&buffer:to-bytes")]
  NativeBufferToBytes,
  #[strum(serialize = "&buffer:get")]
  NativeBufferGet,
  #[strum(serialize = "&buffer:slice")]
  NativeBufferSlice,
  #[strum(serialize = "&buffer:concat")]
  NativeBufferConcat,
  #[strum(serialize = "&hash")]
  NativeHash,
  #[strum(serialize = "&extract-code-into-edn")]
  NativeExtractCodeIntoEdn,
  #[strum(serialize = "&data-to-code")]
  NativeDataToCode,
  #[strum(serialize = "&cirru-type")]
  NativeCirruType,
  #[strum(serialize = "&cirru-nth")]
  NativeCirruNth,
  #[strum(serialize = "::")]
  NativeEnum,
  #[strum(serialize = "%::")]
  NativeNamedEnumNew,
  #[strum(serialize = "&enum:nth")]
  NativeEnumNth,
  #[strum(serialize = "&enum:assoc")]
  NativeEnumAssoc,
  #[strum(serialize = "&enum:count")]
  NativeEnumCount,
  #[strum(serialize = "&enum:impls")]
  NativeEnumImpls,
  #[strum(serialize = "&enum:params")]
  NativeEnumParams,
  #[strum(serialize = "&enum:definition")]
  NativeEnumDefinition,
  #[strum(serialize = "&struct-def:new")]
  NativeStructNew,
  #[strum(serialize = "&enum-def:new")]
  NativeEnumNew,
  #[strum(serialize = "&union-def:new")]
  NativeUnionNew,
  #[strum(serialize = "&trait::new")]
  NativeTraitNew,
  #[strum(serialize = "&impl::new")]
  NativeImplNew,
  #[strum(serialize = "&struct-def:impl-traits")]
  NativeStructImplTraits,
  #[strum(serialize = "&enum-def:impl-traits")]
  NativeEnumImplTraits,
  #[strum(serialize = "&impl:origin")]
  NativeImplOrigin,
  #[strum(serialize = "&impl:get")]
  NativeImplGet,
  #[strum(serialize = "&impl:nth")]
  NativeImplNth,
  #[strum(serialize = "&enum-def:has-variant?")]
  NativeEnumDefHasVariant,
  #[strum(serialize = "&enum-def:variant-arity")]
  NativeEnumDefVariantArity,
  #[strum(serialize = "&enum:validate")]
  NativeEnumValidate,
  #[strum(serialize = "&display-stack")]
  NativeDisplayStack,
  #[strum(serialize = "&trait-call")]
  NativeTraitCall,
  #[strum(serialize = "&inspect-type")]
  NativeInspectType,
  #[strum(serialize = "&assert-traits")]
  NativeAssertTraits,
  #[strum(serialize = "raise")]
  Raise,
  #[strum(serialize = "todo!")]
  Todo,
  #[strum(serialize = "unreachable!")]
  Unreachable,
  /// Lowered `unreachable!`: one String message that already names the site.
  #[strum(serialize = "&unreachable!")]
  NativeUnreachable,
  #[strum(serialize = "quit!")]
  Quit,
  #[strum(serialize = "&get-env")]
  GetEnv,
  #[strum(serialize = "&get-args")]
  GetArgs,
  #[strum(serialize = "&cwd")]
  NativeCwd,
  #[strum(serialize = "&env-map")]
  NativeEnvMap,
  #[strum(serialize = "&stdin-tty?")]
  NativeStdinTty,
  #[strum(serialize = "&stdout-tty?")]
  NativeStdoutTty,
  #[strum(serialize = "&read-stdin-line")]
  NativeReadStdinLine,
  #[strum(serialize = "unix-time-ms")]
  UnixTimeMs,
  #[strum(serialize = "&wait-ms")]
  NativeWaitMs,
  #[strum(serialize = "&secure-random-bytes")]
  NativeSecureRandomBytes,
  #[strum(serialize = "&get-calcit-backend")]
  NativeGetCalcitBackend,
  #[strum(serialize = "register-calcit-builtin-impls")]
  RegisterCalcitBuiltinImpls,
  #[strum(serialize = "&read-file")]
  ReadFile,
  #[strum(serialize = "&fs-read-text")]
  NativeFsReadText,
  #[strum(serialize = "&fs-read-bytes")]
  NativeFsReadBytes,
  #[strum(serialize = "&fs-exists?")]
  NativeFsExists,
  #[strum(serialize = "&read-stdin-text")]
  NativeReadStdinText,
  #[strum(serialize = "&fs-read-dir")]
  NativeFsReadDir,
  #[strum(serialize = "&read-dir")]
  ReadDir,
  #[strum(serialize = "write-file")]
  WriteFile,
  #[strum(serialize = "&fs-write-text")]
  NativeFsWriteText,
  #[strum(serialize = "&fs-write-bytes")]
  NativeFsWriteBytes,
  #[strum(serialize = "&fs-create-dir-all")]
  NativeFsCreateDirAll,
  #[strum(serialize = "&fs-remove-file")]
  NativeFsRemoveFile,
  #[strum(serialize = "&fs-rename")]
  NativeFsRename,
  #[strum(serialize = "&http-stream-response!")]
  NativeHttpStreamResponse,
  #[strum(serialize = "&http-stream-write!")]
  NativeHttpStreamWrite,
  #[strum(serialize = "&http-stream-write-bytes!")]
  NativeHttpStreamWriteBytes,
  #[strum(serialize = "list?")]
  ListQuestion,
  #[strum(serialize = "tag?")]
  TagQuestion,
  #[strum(serialize = "symbol?")]
  SymbolQuestion,
  #[strum(serialize = "nil?")]
  NilQuestion,
  #[strum(serialize = "string?")]
  StringQuestion,
  #[strum(serialize = "map?")]
  MapQuestion,
  #[strum(serialize = "number?")]
  NumberQuestion,
  #[strum(serialize = "bool?")]
  BoolQuestion,
  #[strum(serialize = "set?")]
  SetQuestion,
  #[strum(serialize = "enum?")]
  EnumQuestion,
  #[strum(serialize = "&struct?")]
  StructQuestion,
  #[strum(serialize = "fn?")]
  FnQuestion,
  /// to detect syntax `&`
  #[strum(serialize = "is-spreading-mark?")]
  IsSpreadingMark,
  // external format
  #[strum(serialize = "parse-cirru")]
  ParseCirru,
  #[strum(serialize = "&try-parse-cirru")]
  NativeTryParseCirru,
  #[strum(serialize = "parse-cirru-list")]
  ParseCirruList,
  #[strum(serialize = "&try-parse-cirru-list")]
  NativeTryParseCirruList,
  #[strum(serialize = "format-cirru")]
  FormatCirru,
  #[strum(serialize = "format-cirru-one-liner")]
  FormatCirruOneLiner,
  #[strum(serialize = "&try-parse-edn-value")]
  NativeTryParseEdnValue,
  #[strum(serialize = "format-cirru-edn")]
  FormatCirruEdn,
  #[strum(serialize = "&try-parse-json-value")]
  NativeTryParseJsonValue,
  #[strum(serialize = "json-stringify")]
  JsonStringify,
  #[strum(serialize = "json-pretty")]
  JsonPretty,
  #[strum(serialize = "&cirru-quote:to-list")]
  NativeCirruQuoteToList,
  #[strum(serialize = "&cirru-quote:leaf-text")]
  NativeCirruQuoteLeafText,
  // time
  #[strum(serialize = "monotonic-time-ms")]
  MonotonicTimeMs,
  // logics
  #[strum(serialize = "&=")]
  NativeEquals,
  #[strum(serialize = "&<")]
  NativeLessThan,
  #[strum(serialize = "&>")]
  NativeGreaterThan,
  #[strum(serialize = "not")]
  Not,
  #[strum(serialize = "identical?")]
  Identical,
  // math
  #[strum(serialize = "&+")]
  NativeAdd,
  #[strum(serialize = "&-")]
  NativeMinus,
  #[strum(serialize = "&*")]
  NativeMultiply,
  #[strum(serialize = "&/")]
  NativeDivide,
  #[strum(serialize = "round")]
  Round,
  #[strum(serialize = "floor")]
  Floor,
  #[strum(serialize = "sin")]
  Sin,
  #[strum(serialize = "cos")]
  Cos,
  #[strum(serialize = "pow")]
  Pow,
  #[strum(serialize = "ceil")]
  Ceil,
  #[strum(serialize = "sqrt")]
  Sqrt,
  #[strum(serialize = "integer?")]
  IsInteger,
  #[strum(serialize = "&number:fract")]
  NativeNumberFract,
  #[strum(serialize = "&number:rem")]
  NativeNumberRem,
  #[strum(serialize = "&number:format")]
  NativeNumberFormat,
  #[strum(serialize = "&number:display-by")]
  NativeNumberDisplayBy,
  #[strum(serialize = "&number:fits?")]
  NativeNumberFits,
  #[strum(serialize = "bit-shl")]
  BitShl,
  #[strum(serialize = "bit-shr")]
  BitShr,
  #[strum(serialize = "bit-ushr")]
  BitUshr,
  #[strum(serialize = "bit-and")]
  BitAnd,
  #[strum(serialize = "bit-or")]
  BitOr,
  #[strum(serialize = "bit-xor")]
  BitXor,
  #[strum(serialize = "bit-not")]
  BitNot,
  #[strum(serialize = "bit-imul")]
  BitImul,
  // strings
  #[strum(serialize = "&str:concat")]
  NativeStrConcat,
  #[strum(serialize = "trim")]
  Trim,
  #[strum(serialize = "&str")]
  NativeStr,
  #[strum(serialize = "&turn-string")]
  TurnString,
  #[strum(serialize = "split")]
  Split,
  #[strum(serialize = "split-lines")]
  SplitLines,
  #[strum(serialize = "starts-with?")]
  StartsWith,
  #[strum(serialize = "ends-with?")]
  EndsWith,
  #[strum(serialize = "get-char-code")]
  GetCharCode,
  #[strum(serialize = "char-from-code")]
  CharFromCode,
  #[strum(serialize = "to-lispy-string")]
  PrStr,
  #[strum(serialize = "&parse-float")]
  ParseFloat,
  #[strum(serialize = "blank?")]
  IsBlank,
  #[strum(serialize = "&str:compare")]
  NativeStrCompare,
  #[strum(serialize = "&str:replace")]
  NativeStrReplace,
  #[strum(serialize = "&str:slice")]
  NativeStrSlice,
  #[strum(serialize = "&str:find-index")]
  NativeStrFindIndex,
  #[strum(serialize = "&str:escape")]
  NativeStrEscape,
  #[strum(serialize = "&str:count")]
  NativeStrCount,
  #[strum(serialize = "&str:utf8-byte-count")]
  NativeStrUtf8ByteCount,
  #[strum(serialize = "&str:empty?")]
  NativeStrEmpty,
  #[strum(serialize = "&str:contains?")]
  NativeStrContains,
  #[strum(serialize = "&str:includes?")]
  NativeStrIncludes,
  #[strum(serialize = "&str:nth")]
  NativeStrNth,
  #[strum(serialize = "&str:first")]
  NativeStrFirst,
  #[strum(serialize = "&str:rest")]
  NativeStrRest,
  #[strum(serialize = "&str:pad-left")]
  NativeStrPadLeft,
  #[strum(serialize = "&str:pad-right")]
  NativeStrPadRight,
  #[strum(serialize = "&js-str:check")]
  NativeJsStrCheck,
  #[strum(serialize = "&js-str:to-upper-case")]
  NativeJsStrToUpperCase,
  #[strum(serialize = "&js-str:to-lower-case")]
  NativeJsStrToLowerCase,
  #[strum(serialize = "&js-str:replace")]
  NativeJsStrReplace,
  #[strum(serialize = "&js-str:replace-regex")]
  NativeJsStrReplaceRegex,
  #[strum(serialize = "&js-str:char-code-at")]
  NativeJsStrCharCodeAt,
  #[strum(serialize = "&js-callable:check")]
  NativeJsCallableCheck,
  // lists
  #[strum(serialize = "[]")]
  List,
  #[strum(serialize = "append")]
  Append,
  #[strum(serialize = "prepend")]
  Prepend,
  #[strum(serialize = "butlast")]
  Butlast,
  #[strum(serialize = "range")]
  Range,
  #[strum(serialize = "sort")]
  Sort,
  #[strum(serialize = "foldl")]
  Foldl,
  #[strum(serialize = "&list:reverse")]
  NativeListReverse,
  #[strum(serialize = "&list:concat")]
  NativeListConcat,
  #[strum(serialize = "&list:count")]
  NativeListCount,
  #[strum(serialize = "&list:empty?")]
  NativeListEmpty,
  #[strum(serialize = "&list:slice")]
  NativeListSlice,
  #[strum(serialize = "&list:assoc-before")]
  NativeListAssocBefore,
  #[strum(serialize = "&list:assoc-after")]
  NativeListAssocAfter,
  #[strum(serialize = "&list:contains?")]
  NativeListContains,
  #[strum(serialize = "&list:includes?")]
  NativeListIncludes,
  #[strum(serialize = "&list:nth")]
  NativeListNth,
  #[strum(serialize = "&list:first")]
  NativeListFirst,
  #[strum(serialize = "&list:rest")]
  NativeListRest,
  #[strum(serialize = "&list:assoc")]
  NativeListAssoc,
  #[strum(serialize = "&list:dissoc")]
  NativeListDissoc,
  #[strum(serialize = "&list:to-set")]
  NativeListToSet,
  #[strum(serialize = "&list:distinct")]
  NativeListDistinct,
  #[strum(serialize = "&list:last")]
  NativeListLast,
  #[strum(serialize = "&list:append")]
  NativeListAppend,
  #[strum(serialize = "&list:prepend")]
  NativeListPrepend,
  #[strum(serialize = "&list:butlast")]
  NativeListButlast,
  #[strum(serialize = "&list:sort")]
  NativeListSort,
  #[strum(serialize = "&list:range")]
  NativeListRange,
  #[strum(serialize = "&list:foldl")]
  NativeListFoldl,
  #[strum(serialize = "&list:foldl-shortcut")]
  NativeListFoldlShortcut,
  // type predicate procs
  #[strum(serialize = "&list?")]
  NativeListQ,
  // buf-list (mutable append-only list)
  #[strum(serialize = "&buf-list:new")]
  NativeBufListNew,
  #[strum(serialize = "&buf-list:push")]
  NativeBufListPush,
  #[strum(serialize = "&buf-list:concat")]
  NativeBufListConcat,
  #[strum(serialize = "&buf-list:to-list")]
  NativeBufListToList,
  #[strum(serialize = "&buf-list:count")]
  NativeBufListCount,
  // maps
  #[strum(serialize = "&{}")]
  NativeMap,
  #[strum(serialize = "&merge")]
  NativeMerge,
  #[strum(serialize = "to-pairs")]
  ToPairs,
  #[strum(serialize = "&map:get")]
  NativeMapGet,
  #[strum(serialize = "&map:dissoc")]
  NativeMapDissoc,
  #[strum(serialize = "&map:to-list")]
  NativeMapToList,
  #[strum(serialize = "&map:fold-kv")]
  NativeMapFoldKv,
  #[strum(serialize = "&map:count")]
  NativeMapCount,
  #[strum(serialize = "&map:empty?")]
  NativeMapEmpty,
  #[strum(serialize = "&map:contains?")]
  NativeMapContains,
  #[strum(serialize = "&map:includes?")]
  NativeMapIncludes,
  #[strum(serialize = "&map:destruct")]
  NativeMapDestruct,
  #[strum(serialize = "&map:assoc")]
  NativeMapAssoc,
  #[strum(serialize = "&map:diff-new")]
  NativeMapDiffNew,
  #[strum(serialize = "&map:diff-keys")]
  NativeMapDiffKeys,
  #[strum(serialize = "&map:common-keys")]
  NativeMapCommonKeys,
  #[strum(serialize = "&map:diff-triple")]
  NativeMapDiffTriple,
  #[strum(serialize = "&map:keys")]
  NativeMapKeys,
  #[strum(serialize = "&map:vals")]
  NativeMapVals,
  // sets
  #[strum(serialize = "#{}")]
  Set,
  #[strum(serialize = "&include")]
  NativeInclude,
  #[strum(serialize = "&exclude")]
  NativeExclude,
  #[strum(serialize = "&difference")]
  NativeDifference,
  #[strum(serialize = "&union")]
  NativeUnion,
  #[strum(serialize = "&set:intersection")]
  NativeSetIntersection,
  #[strum(serialize = "&set:to-list")]
  NativeSetToList,
  #[strum(serialize = "&set:count")]
  NativeSetCount,
  #[strum(serialize = "&set:empty?")]
  NativeSetEmpty,
  #[strum(serialize = "&set:includes?")]
  NativeSetIncludes,
  #[strum(serialize = "&set:destruct")]
  NativeSetDestruct,
  // refs
  /// `ref` constructs a local `Ref<T>`.
  #[strum(serialize = "ref")]
  Ref,
  #[strum(serialize = "&atom:deref")]
  AtomDeref,
  // records
  #[strum(serialize = "?{}")]
  NativeLooseStruct,
  #[strum(serialize = "&%{}")]
  NativeStruct,
  #[strum(serialize = "&struct:with")]
  NativeStructWith,
  #[strum(serialize = "&struct:try-with")]
  NativeStructTryWith,
  #[strum(serialize = "&struct:impls")]
  NativeStructImpls,
  #[strum(serialize = "&struct:matches?")]
  NativeStructMatches,
  #[strum(serialize = "&struct:from-map")]
  NativeStructFromMap,
  #[strum(serialize = "&struct:get-name")]
  NativeStructGetName,
  #[strum(serialize = "&struct:definition")]
  NativeStructDefinition,
  #[strum(serialize = "&struct:to-map")]
  NativeStructToMap,
  #[strum(serialize = "&struct:try-to-map")]
  NativeStructTryToMap,
  #[strum(serialize = "&struct:count")]
  NativeStructCount,
  #[strum(serialize = "&struct:contains?")]
  NativeStructContains,
  #[strum(serialize = "&struct:get")]
  NativeStructGet,
  #[strum(serialize = "&struct:nth")]
  NativeStructNth,
  #[strum(serialize = "&struct:field-tag")]
  NativeStructFieldTag,
  #[strum(serialize = "&struct:assoc")]
  NativeStructAssoc,
  #[strum(serialize = "&struct:assoc-at")]
  NativeStructAssocAt,
  #[strum(serialize = "&struct:with-at")]
  NativeStructWithAt,
  #[strum(serialize = "&struct:extend-as")]
  NativeStructExtendAs,
  // type slots
  #[strum(serialize = "deftype-slot")]
  DeftypeSlot,
}

use crate::CalcitTypeAnnotation;

/// Type signature for a Proc (builtin function)
#[derive(Debug, Clone)]
pub struct ProcTypeSignature {
  /// return type declared
  pub return_type: Arc<CalcitTypeAnnotation>,
  /// Argument value types in order. Parameter omission is CalcitProc arity metadata.
  /// `Variadic<T>` supplies rest-element inference evidence; procs whose runtime
  /// contract requires every rest argument to match `T` opt into checking it.
  pub arg_types: Vec<Arc<CalcitTypeAnnotation>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ProcArity {
  pub min: usize,
  pub max: Option<usize>,
}

impl ProcArity {
  /// Whether `actual` argument count falls within `[self.min, self.max]`.
  pub fn accepts(&self, actual: usize) -> bool {
    actual >= self.min && self.max.is_none_or(|m| actual <= m)
  }

  /// Whether a function with `self` arity accepts every call admitted by `expected`
  /// (`self.min <= expected.min` and `self.max >= expected.max`).
  pub fn subsumes(&self, expected: &Self) -> bool {
    self.min <= expected.min && self.max.is_none_or(|a| expected.max.is_some_and(|e| e <= a))
  }

  /// Format the expected argument count for diagnostics with a custom range separator
  /// (e.g. `"..="` for functions/methods or `"~"` for procs).
  pub fn describe_expected_with_sep(&self, range_sep: &str) -> String {
    match self.max {
      None => format!("at least {}", self.min),
      Some(max) if max != self.min => format!("{}{range_sep}{max}", self.min),
      Some(max) => max.to_string(),
    }
  }

  /// Format the expected argument count using `"..="` for bounded ranges.
  pub fn describe_expected(&self) -> String {
    self.describe_expected_with_sep("..=")
  }
}

impl CalcitProc {
  /// Validate argument count and step for low-level struct update procs.
  /// Returns `None` for procs outside the struct-update family.
  pub(crate) fn struct_update_arity_ok(&self, arg_count: usize) -> Option<bool> {
    let ok = match self {
      Self::NativeStructAssoc => arg_count == 3,
      Self::NativeStructAssocAt => arg_count == 4,
      Self::NativeStructWith => arg_count >= 1 && (arg_count - 1).is_multiple_of(2),
      Self::NativeStructWithAt => arg_count >= 1 && (arg_count - 1).is_multiple_of(3),
      Self::NativeStructTryWith => arg_count >= 3 && (arg_count - 1).is_multiple_of(2),
      _ => return None,
    };
    Some(ok)
  }

  /// Validate argument count for `&map:assoc` (a Map followed by zero or more key/value pairs).
  pub(crate) fn map_assoc_arity_ok(arg_count: usize) -> bool {
    arg_count >= 1 && (arg_count - 1).is_multiple_of(2)
  }
}

impl ProcTypeSignature {
  fn arity(&self, optional_parameter_count: usize) -> ProcArity {
    let mut max = 0;
    let mut has_variadic = false;

    for t in &self.arg_types {
      match t.as_ref() {
        CalcitTypeAnnotation::Variadic(_) => {
          has_variadic = true;
          break;
        }
        _ => {
          max += 1;
        }
      }
    }

    debug_assert!(optional_parameter_count <= max);

    ProcArity {
      min: max.saturating_sub(optional_parameter_count),
      max: if has_variadic { None } else { Some(max) },
    }
  }
}

#[cfg(test)]
fn tag_type(name: &str) -> Arc<CalcitTypeAnnotation> {
  Arc::new(CalcitTypeAnnotation::from_tag_name(name))
}

/// Nominal `calcit.core/Option<T>` (#1554): absence-returning primitives return `Option :none`, never nil.
#[cfg(test)]
fn option_of(inner: Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  Arc::new(CalcitTypeAnnotation::TypeRef(
    Arc::from("calcit.core/Option"),
    Arc::new(vec![inner]),
  ))
}

#[cfg(test)]
fn option_tag(name: &str) -> Arc<CalcitTypeAnnotation> {
  option_of(tag_type(name))
}

#[cfg(test)]
fn type_var(name: &str) -> Arc<CalcitTypeAnnotation> {
  Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from(name)))
}

fn variadic_of(inner: Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  Arc::new(CalcitTypeAnnotation::Variadic(inner))
}

impl CalcitProc {
  /// Compiler-internal lowered proc heads without a public `calcit.core` Snapshot entry.
  pub const COMPILER_INTERNAL_PROCS: &'static [Self] =
    &[Self::NativeNamedEnumNew, Self::NativeStructImplTraits, Self::NativeEnumImplTraits];

  /// Whether this proc is a compiler-internal lowered head without a public
  /// `calcit.core` Snapshot entry.
  pub const fn is_compiler_internal(self) -> bool {
    matches!(
      self,
      Self::NativeNamedEnumNew | Self::NativeStructImplTraits | Self::NativeEnumImplTraits
    )
  }

  /// Parse a builtin proc name written in user source code, excluding
  /// compiler-internal lowered constructors and `(:impls …)` attachment heads.
  pub fn parse_source_proc(s: &str) -> Option<Self> {
    let proc = s.parse::<Self>().ok()?;
    if proc.is_compiler_internal() { None } else { Some(proc) }
  }

  /// Whether a typed `Variadic<T>` is a homogeneous call contract rather than
  /// collection-literal inference evidence.
  pub(crate) fn checks_variadic_arg_types(&self) -> bool {
    matches!(
      self,
      Self::NativeBuffer
        | Self::NativeListConcat
        | Self::NativeMerge
        | Self::NativeMapDissoc
        | Self::NativeStructImplTraits
        | Self::NativeEnumImplTraits
    )
  }

  /// Get the namespace and definition name for this proc.
  /// All built-in procs are defined in calcit.core namespace.
  /// Returns (namespace, definition_name)
  pub fn get_ns_def(&self) -> (&'static str, &str) {
    ("calcit.core", self.as_ref())
  }

  /// Get the type signature for this proc if available
  /// Returns None for procs without type annotations
  pub fn get_type_signature(&self) -> Option<&'static ProcTypeSignature> {
    PROC_TYPE_SIGNATURES.get(self)
  }

  fn signature_from_core(&self, core: &crate::snapshot::FileInSnapShot) -> ProcTypeSignature {
    let name = self.as_ref();
    let Some(CalcitTypeAnnotation::Fn(schema)) = core.defs.get(name).map(|entry| entry.schema.as_ref()) else {
      panic!("bundled proc {name} requires a function schema");
    };
    // Call-site effect checking and outer generic where-bounds read the full
    // core definition schema separately via `lookup_def_schema`.
    assert!(
      schema.fn_kind == super::type_annotation::SchemaKind::Fn,
      "bundled proc {name} requires a function schema"
    );

    let qualify = |annotation: &Arc<CalcitTypeAnnotation>| {
      super::type_refs::map_type_references(annotation.clone(), &|name, args| {
        let name = if core.defs.contains_key(name.as_ref()) {
          Arc::from(format!("{}/{name}", super::CORE_NS))
        } else {
          name.clone()
        };
        Arc::new(CalcitTypeAnnotation::TypeRef(name, args))
      })
    };
    let mut arg_types: Vec<_> = schema.arg_types.iter().map(&qualify).collect();
    if let Some(rest) = &schema.rest_type {
      arg_types.push(variadic_of(qualify(rest)));
    }
    ProcTypeSignature {
      arg_types,
      return_type: qualify(&schema.return_type),
    }
  }

  fn build_type_signature(&self, core: &crate::snapshot::FileInSnapShot) -> Option<ProcTypeSignature> {
    match self {
      // These forms are checked during preprocessing and do not carry public `calcit.core` schemas.
      Self::Recur | Self::NativeNamedEnumNew | Self::NativeStructImplTraits | Self::NativeEnumImplTraits => None,
      _ => Some(self.signature_from_core(core)),
    }
  }

  /// Check if this proc has a type signature
  pub fn has_type_signature(&self) -> bool {
    self.get_type_signature().is_some()
  }

  /// Return the runtime call arity without encoding parameter omission as a nullable value type.
  pub fn arity(&self) -> Option<ProcArity> {
    self
      .get_type_signature()
      .map(|signature| signature.arity(self.optional_parameter_count()))
  }

  fn optional_parameter_count(&self) -> usize {
    use CalcitProc::*;
    match self {
      GenerateId | Range | NativeListRange | NativeTraitNew => 2,
      NativeInspectType | Trim | NativeStrSlice | NativeBufferSlice | Sort | NativeListSort | NativeListSlice | NativeStructNth
      | NativeFsReadDir | ReadDir | FormatCirru | FormatCirruEdn | Raise | Todo | Unreachable => 1,
      _ => 0,
    }
  }
}

static PROC_TYPE_SIGNATURES: LazyLock<HashMap<CalcitProc, ProcTypeSignature>> = LazyLock::new(|| {
  let snapshot = crate::core_runtime_snapshot().expect("load bundled core proc signatures");
  let core = &snapshot.files[super::CORE_NS];
  CalcitProc::iter()
    .filter_map(|proc| proc.build_type_signature(core).map(|signature| (proc, signature)))
    .collect()
});

#[cfg(test)]
mod tests {
  use std::str::FromStr;

  use super::*;

  #[test]
  fn variadic_proc_schemas_match_runtime_signatures() {
    let snapshot = crate::load_core_snapshot().expect("bundled core snapshot");
    let definitions = &snapshot.files[crate::calcit::CORE_NS].defs;
    for proc in [
      CalcitProc::NativeBuffer,
      CalcitProc::NativeDisplayStack,
      CalcitProc::NativeMapAssoc,
      CalcitProc::NativeStructNew,
      CalcitProc::NativeEnumNew,
      CalcitProc::NativeUnionNew,
    ] {
      let core = definitions[proc.as_ref()].schema.as_function().expect("core function schema");
      let runtime = proc.get_type_signature().expect("runtime function signature");
      let qualify = |annotation: &Arc<CalcitTypeAnnotation>| {
        crate::calcit::type_refs::map_type_references(annotation.clone(), &|name, args| {
          let name = if definitions.contains_key(name.as_ref()) {
            Arc::from(format!("{}/{name}", crate::calcit::CORE_NS))
          } else {
            name.clone()
          };
          Arc::new(CalcitTypeAnnotation::TypeRef(name, args))
        })
      };
      let mut args: Vec<_> = core.arg_types.iter().map(&qualify).collect();
      let rest = core.rest_type.as_ref().expect("variadic schema has a rest parameter");
      args.push(variadic_of(qualify(rest)));
      assert_eq!(args, runtime.arg_types, "{proc} argument types");
      assert_eq!(qualify(&core.return_type), runtime.return_type, "{proc} return type");
    }
  }

  #[test]
  fn optional_proc_parameters_do_not_make_values_nullable() {
    let trim = CalcitProc::Trim.get_type_signature().expect("trim signature");
    assert_eq!(CalcitProc::Trim.arity(), Some(ProcArity { min: 1, max: Some(2) }));
    assert!(matches!(trim.arg_types[1].as_ref(), CalcitTypeAnnotation::String));

    let generate_id = CalcitProc::GenerateId.get_type_signature().expect("generate-id signature");
    assert_eq!(CalcitProc::GenerateId.arity(), Some(ProcArity { min: 0, max: Some(2) }));
    assert!(matches!(generate_id.arg_types[0].as_ref(), CalcitTypeAnnotation::Number));

    for proc in [
      CalcitProc::GenerateId,
      CalcitProc::Range,
      CalcitProc::NativeListRange,
      CalcitProc::NativeInspectType,
      CalcitProc::Trim,
      CalcitProc::NativeStrSlice,
      CalcitProc::NativeBufferSlice,
      CalcitProc::Sort,
      CalcitProc::NativeListSort,
      CalcitProc::NativeListSlice,
      CalcitProc::NativeStructNth,
      CalcitProc::NativeFsReadDir,
      CalcitProc::ReadDir,
      CalcitProc::FormatCirru,
      CalcitProc::FormatCirruEdn,
    ] {
      let signature = proc.get_type_signature().expect("migrated proc signature");
      assert!(
        signature
          .arg_types
          .iter()
          .all(|arg| !matches!(arg.as_ref(), CalcitTypeAnnotation::Nullable(_))),
        "{proc} must not encode parameter omission as Optional<T>"
      );
    }

    let explicitly_nullable = ProcTypeSignature {
      return_type: crate::calcit::DYNAMIC_TYPE.clone(),
      arg_types: vec![Arc::new(CalcitTypeAnnotation::Nullable(tag_type("string")))],
    };
    assert_eq!(explicitly_nullable.arity(0), ProcArity { min: 1, max: Some(1) });
    assert!(matches!(
      explicitly_nullable.arg_types[0].as_ref(),
      CalcitTypeAnnotation::Nullable(inner) if matches!(inner.as_ref(), CalcitTypeAnnotation::String)
    ));

    for (proc, expected) in [
      (CalcitProc::GenerateId, ProcArity { min: 0, max: Some(2) }),
      (CalcitProc::Todo, ProcArity { min: 0, max: Some(1) }),
      (CalcitProc::Unreachable, ProcArity { min: 0, max: Some(1) }),
      (CalcitProc::Range, ProcArity { min: 1, max: Some(3) }),
      (CalcitProc::NativeListRange, ProcArity { min: 1, max: Some(3) }),
      (CalcitProc::NativeInspectType, ProcArity { min: 1, max: Some(2) }),
      (CalcitProc::Trim, ProcArity { min: 1, max: Some(2) }),
      (CalcitProc::NativeStrSlice, ProcArity { min: 2, max: Some(3) }),
      (CalcitProc::NativeBufferSlice, ProcArity { min: 2, max: Some(3) }),
      (CalcitProc::Sort, ProcArity { min: 1, max: Some(2) }),
      (CalcitProc::NativeListSort, ProcArity { min: 1, max: Some(2) }),
      (CalcitProc::NativeListSlice, ProcArity { min: 2, max: Some(3) }),
      (CalcitProc::NativeStructNth, ProcArity { min: 2, max: Some(3) }),
      (CalcitProc::NativeFsReadDir, ProcArity { min: 4, max: Some(5) }),
      (CalcitProc::ReadDir, ProcArity { min: 1, max: Some(2) }),
      (CalcitProc::FormatCirru, ProcArity { min: 1, max: Some(2) }),
      (CalcitProc::FormatCirruEdn, ProcArity { min: 1, max: Some(2) }),
    ] {
      assert_eq!(proc.arity(), Some(expected), "{proc} arity");
    }
  }

  #[test]
  fn collection_and_ref_primitives_preserve_generic_payloads() {
    let nth = CalcitProc::NativeListNth.get_type_signature().expect("list nth signature");
    assert!(matches!(
      nth.return_type.as_ref(),
      CalcitTypeAnnotation::TypeVar(name) if name.as_ref() == "T"
    ));
    assert!(matches!(
      nth.arg_types.first().map(AsRef::as_ref),
      Some(CalcitTypeAnnotation::List(inner))
        if matches!(inner.as_ref(), CalcitTypeAnnotation::TypeVar(name) if name.as_ref() == "T")
    ));

    let map_contains = CalcitProc::NativeMapContains.get_type_signature().expect("map contains signature");
    assert!(matches!(
      map_contains.arg_types.get(1).map(AsRef::as_ref),
      Some(CalcitTypeAnnotation::TypeVar(name)) if name.as_ref() == "K"
    ));
    let map_includes = CalcitProc::NativeMapIncludes.get_type_signature().expect("map includes signature");
    assert!(matches!(
      map_includes.arg_types.get(1).map(AsRef::as_ref),
      Some(CalcitTypeAnnotation::TypeVar(name)) if name.as_ref() == "V"
    ));
    let map_assoc = CalcitProc::NativeMapAssoc.get_type_signature().expect("map assoc signature");
    assert!(matches!(
      map_assoc.return_type.as_ref(),
      CalcitTypeAnnotation::Map(key, value)
        if matches!(key.as_ref(), CalcitTypeAnnotation::TypeVar(name) if name.as_ref() == "K")
          && matches!(value.as_ref(), CalcitTypeAnnotation::TypeVar(name) if name.as_ref() == "V")
    ));
    assert!(matches!(
      map_assoc.arg_types.get(1).map(AsRef::as_ref),
      Some(CalcitTypeAnnotation::TypeVar(name)) if name.as_ref() == "K"
    ));
    assert!(matches!(
      map_assoc.arg_types.get(2).map(AsRef::as_ref),
      Some(CalcitTypeAnnotation::TypeVar(name)) if name.as_ref() == "V"
    ));
    let map_dissoc = CalcitProc::NativeMapDissoc.get_type_signature().expect("map dissoc signature");
    assert!(matches!(
      map_dissoc.return_type.as_ref(),
      CalcitTypeAnnotation::Map(key, value)
        if matches!(key.as_ref(), CalcitTypeAnnotation::TypeVar(name) if name.as_ref() == "K")
          && matches!(value.as_ref(), CalcitTypeAnnotation::TypeVar(name) if name.as_ref() == "V")
    ));
    assert!(matches!(
      map_dissoc.arg_types.get(2).map(AsRef::as_ref),
      Some(CalcitTypeAnnotation::Variadic(inner))
        if matches!(inner.as_ref(), CalcitTypeAnnotation::TypeVar(name) if name.as_ref() == "K")
    ));
    let set_includes = CalcitProc::NativeSetIncludes.get_type_signature().expect("set includes signature");
    assert!(matches!(
      set_includes.arg_types.first().map(AsRef::as_ref),
      Some(CalcitTypeAnnotation::Set(inner))
        if matches!(inner.as_ref(), CalcitTypeAnnotation::TypeVar(name) if name.as_ref() == "T")
    ));
    assert!(matches!(
      set_includes.arg_types.get(1).map(AsRef::as_ref),
      Some(CalcitTypeAnnotation::TypeVar(name)) if name.as_ref() == "T"
    ));

    for proc in [CalcitProc::Sort, CalcitProc::NativeListSort] {
      let sort = proc.get_type_signature().expect("sort signature");
      assert!(matches!(
        sort.return_type.as_ref(),
        CalcitTypeAnnotation::List(inner)
          if matches!(inner.as_ref(), CalcitTypeAnnotation::TypeVar(name) if name.as_ref() == "T")
      ));
      assert!(matches!(
        sort.arg_types.get(1).map(AsRef::as_ref),
        Some(CalcitTypeAnnotation::Fn(comparator))
          if matches!(comparator.arg_types.as_slice(), [left, right]
            if matches!(left.as_ref(), CalcitTypeAnnotation::TypeVar(name) if name.as_ref() == "T")
              && matches!(right.as_ref(), CalcitTypeAnnotation::TypeVar(name) if name.as_ref() == "T"))
            && matches!(comparator.return_type.as_ref(), CalcitTypeAnnotation::Number)
      ));
    }

    // The removed `atom` spelling is no longer a proc name.
    assert!(CalcitProc::from_str("atom").is_err());
    assert_eq!(CalcitProc::from_str("ref"), Ok(CalcitProc::Ref));
    assert_eq!(CalcitProc::Ref.as_ref(), "ref");
    let atom = CalcitProc::Ref.get_type_signature().expect("ref signature");
    assert!(matches!(
      atom.return_type.as_ref(),
      CalcitTypeAnnotation::Ref(inner, _)
        if matches!(inner.as_ref(), CalcitTypeAnnotation::TypeVar(name) if name.as_ref() == "T")
    ));
    assert!(matches!(
      atom.arg_types.first().map(AsRef::as_ref),
      Some(CalcitTypeAnnotation::TypeVar(name)) if name.as_ref() == "T"
    ));
  }

  #[test]
  fn typed_variadic_proc_policy_distinguishes_contracts_from_literal_inference() {
    for proc in [CalcitProc::NativeListConcat, CalcitProc::NativeMerge, CalcitProc::NativeMapDissoc] {
      assert!(proc.checks_variadic_arg_types(), "{proc} should enforce every typed rest argument");
    }
    for proc in [CalcitProc::List, CalcitProc::Set] {
      assert!(
        !proc.checks_variadic_arg_types(),
        "{proc} should infer a common literal item type and preserve heterogeneous fallback"
      );
    }
  }

  #[test]
  fn absence_returning_proc_signatures_return_nominal_option() {
    for proc in [
      CalcitProc::ParseFloat,
      CalcitProc::GetEnv,
      CalcitProc::NativeStrFirst,
      CalcitProc::NativeStrNth,
      CalcitProc::NativeListFirst,
      CalcitProc::NativeListLast,
      CalcitProc::NativeMapGet,
      CalcitProc::NativeEnumDefinition,
      CalcitProc::NativeImplOrigin,
      CalcitProc::NativeStructDefinition,
      CalcitProc::NativeStructTryToMap,
    ] {
      let signature = proc.get_type_signature().expect("absence-returning proc signature");
      assert!(
        signature.return_type.is_option_type(),
        "{proc} must return nominal Option<T>, got {:?}",
        signature.return_type
      );
    }

    let parse_float = CalcitProc::ParseFloat.get_type_signature().expect("parse-float signature");
    assert_eq!(parse_float.return_type, option_tag("number"));
    let struct_definition = CalcitProc::NativeStructDefinition
      .get_type_signature()
      .expect("struct-definition signature");
    assert_eq!(struct_definition.return_type, option_tag("struct-def"));

    for (proc, name, parameters) in [
      (
        CalcitProc::NativeMapDestruct,
        "calcit.core/MapDestruct",
        vec![type_var("K"), type_var("V")],
      ),
      (CalcitProc::NativeSetDestruct, "calcit.core/SetDestruct", vec![type_var("T")]),
    ] {
      assert_eq!(
        proc.get_type_signature().unwrap().return_type,
        Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from(name), Arc::new(parameters)))
      );
    }

    let list_first = CalcitProc::NativeListFirst.get_type_signature().expect("&list:first signature");
    assert!(
      matches!(list_first.return_type.option_payload().as_deref(), Some(CalcitTypeAnnotation::TypeVar(name)) if name.as_ref() == "T")
    );
    assert_eq!(CalcitProc::GetEnv.arity(), Some(ProcArity { min: 1, max: Some(1) }));
  }

  #[test]
  fn option_primitives_do_not_shadow_their_typed_public_wrappers() {
    assert_eq!(CalcitProc::from_str("&parse-float"), Ok(CalcitProc::ParseFloat));
    assert_eq!(CalcitProc::from_str("&get-env"), Ok(CalcitProc::GetEnv));
    assert_eq!(CalcitProc::from_str("&struct:nth"), Ok(CalcitProc::NativeStructNth));
    assert_eq!(CalcitProc::from_str("&enum:nth"), Ok(CalcitProc::NativeEnumNth));
    assert!(CalcitProc::from_str("parse-float").is_err());
    assert!(CalcitProc::from_str("get-env").is_err());
    assert_eq!(CalcitProc::from_str("&read-file"), Ok(CalcitProc::ReadFile));
    assert_eq!(CalcitProc::from_str("&read-dir"), Ok(CalcitProc::ReadDir));
    assert!(CalcitProc::from_str("read-file").is_err());
    assert!(CalcitProc::from_str("read-dir").is_err());
  }

  #[test]
  fn effect_proc_signatures_use_unit_and_assertions_preserve_values() {
    for proc in [
      CalcitProc::NativeDisplayStack,
      CalcitProc::NativeResetGenSymIndex,
      CalcitProc::NativeEnumValidate,
      CalcitProc::WriteFile,
      CalcitProc::Quit,
      CalcitProc::RegisterCalcitBuiltinImpls,
      CalcitProc::DeftypeSlot,
    ] {
      let signature = proc.get_type_signature().expect("effect proc signature");
      assert!(matches!(signature.return_type.as_ref(), CalcitTypeAnnotation::Unit), "{proc}");
    }

    let signature = CalcitProc::NativeAssertTraits
      .get_type_signature()
      .expect("assert-traits signature");
    assert_eq!(signature.return_type, signature.arg_types[0]);
    assert!(matches!(
      signature.return_type.as_ref(),
      CalcitTypeAnnotation::TypeVar(name) if name.as_ref() == "T"
    ));
  }
}

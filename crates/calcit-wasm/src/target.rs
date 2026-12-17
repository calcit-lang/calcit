use std::fmt;
use std::str::FromStr;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum WasmTarget {
  #[default]
  Core,
  Wasi,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum WasmBoundary {
  #[default]
  Native,
  Component,
}

impl FromStr for WasmBoundary {
  type Err = String;

  fn from_str(value: &str) -> Result<Self, Self::Err> {
    match value {
      "native" => Ok(Self::Native),
      "component" => Ok(Self::Component),
      _ => Err(format!(
        "E_WASM_TARGET: unknown WASM boundary `{value}`; expected `native` or `component`"
      )),
    }
  }
}

impl FromStr for WasmTarget {
  type Err = String;

  fn from_str(value: &str) -> Result<Self, Self::Err> {
    match value {
      "core" => Ok(Self::Core),
      "wasi" => Ok(Self::Wasi),
      _ => Err(format!("E_WASM_TARGET: unknown WASM target `{value}`; expected `core` or `wasi`")),
    }
  }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum WasiWorld {
  #[default]
  Command,
  Http,
  Realtime,
  Component,
}

impl FromStr for WasiWorld {
  type Err = String;

  fn from_str(value: &str) -> Result<Self, Self::Err> {
    match value {
      "command" => Ok(Self::Command),
      "http" => Ok(Self::Http),
      "realtime" => Ok(Self::Realtime),
      "component" => Ok(Self::Component),
      _ => Err(format!(
        "E_WASI_COMMAND: unknown WASI world `{value}`; expected `command`, `http`, `realtime`, or `component`"
      )),
    }
  }
}

/// WASI 0.2.x interface version used by `calcit wasi --world http` (`wasi:http/proxy@0.2.<patch>`).
///
/// Calcit only relies on the stable WASI 0.2.0 subset (`wasi:http/types`, `wasi:io/streams`,
/// `wasi:io/error`, `wasi:clocks`, `wasi:random`, `wasi:cli`), so any `0.2.<patch>` version can
/// be targeted for compatibility with hosts and wasmCloud providers pinned to older 0.2.x releases.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct Wasi02Version {
  patch: u16,
}

impl Wasi02Version {
  pub const V0_2_0: Self = Self { patch: 0 };
  pub const V0_2_12: Self = Self { patch: 12 };

  pub const fn new(patch: u16) -> Self {
    Self { patch }
  }

  pub const fn patch(self) -> u16 {
    self.patch
  }

  pub const fn is_default(self) -> bool {
    self.patch == Self::V0_2_12.patch
  }

  /// Format an unversioned WASI 0.2 interface name such as `"wasi:http/types"` as `"wasi:http/types@0.2.<patch>"`.
  pub fn interface(self, name: &str) -> String {
    format!("{name}@0.2.{}", self.patch)
  }
}

impl Default for Wasi02Version {
  fn default() -> Self {
    Self::V0_2_12
  }
}

impl fmt::Display for Wasi02Version {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    write!(f, "0.2.{}", self.patch)
  }
}

impl FromStr for Wasi02Version {
  type Err = String;

  fn from_str(value: &str) -> Result<Self, Self::Err> {
    let invalid =
      || format!("E_WASI_COMMAND: invalid WASI 0.2 version `{value}`; expected `0.2.<patch>` (for example `0.2.0` or `0.2.12`)");
    let Some(patch_str) = value.strip_prefix("0.2.") else {
      return Err(invalid());
    };
    if patch_str.is_empty() || !patch_str.bytes().all(|b| b.is_ascii_digit()) || (patch_str.len() > 1 && patch_str.starts_with('0')) {
      return Err(invalid());
    }
    let patch: u16 = patch_str.parse().map_err(|_| invalid())?;
    Ok(Self { patch })
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn parses_wasi_02_versions() {
    assert_eq!(Wasi02Version::default(), Wasi02Version::V0_2_12);
    assert_eq!("0.2.0".parse::<Wasi02Version>().unwrap(), Wasi02Version::V0_2_0);
    assert_eq!("0.2.6".parse::<Wasi02Version>().unwrap(), Wasi02Version::new(6));
    assert_eq!("0.2.12".parse::<Wasi02Version>().unwrap(), Wasi02Version::V0_2_12);
    assert_eq!(Wasi02Version::V0_2_0.to_string(), "0.2.0");
    assert_eq!(Wasi02Version::V0_2_0.interface("wasi:http/types"), "wasi:http/types@0.2.0");
    assert!(Wasi02Version::V0_2_12.is_default());
    assert!(!Wasi02Version::V0_2_0.is_default());
  }

  #[test]
  fn rejects_invalid_wasi_02_versions() {
    for bad in [
      "",
      "0.2",
      "0.2.",
      "0.2.00",
      "0.2.01",
      "0.3.0",
      "0.3.1",
      "1.0.0",
      "0.2.0-rc.1",
      "0.2.x",
    ] {
      let err = bad.parse::<Wasi02Version>().expect_err(&format!("should reject `{bad}`"));
      assert!(err.contains("E_WASI_COMMAND"), "unexpected error for `{bad}`: {err}");
    }
  }
}

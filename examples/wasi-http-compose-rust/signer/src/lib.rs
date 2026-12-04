//! Minimal zero-dependency WASI Component provider exporting `demo:crypto/signer@0.1.0`.
//!
//! Implements FIPS 180-4 SHA-256 and RFC 2104 HMAC-SHA256 using Canonical ABI exports
//! so it can be embedded with `wit/deps/crypto/crypto.wit` and composed with Calcit HTTP services.

use std::alloc::{Layout, alloc, dealloc, realloc};
use std::slice;

const K: [u32; 64] = [
  0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be,
  0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa,
  0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85,
  0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3,
  0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f,
  0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

const IV: [u32; 8] = [
  0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
];

fn compress(state: &mut [u32; 8], block: &[u8; 64]) {
  let mut w = [0u32; 64];
  for (i, chunk) in block.as_chunks::<4>().0.iter().enumerate() {
    w[i] = u32::from_be_bytes(*chunk);
  }
  for i in 16..64 {
    let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
    let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
    w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
  }
  let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
  for i in 0..64 {
    let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
    let ch = (e & f) ^ ((!e) & g);
    let temp1 = h.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
    let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
    let maj = (a & b) ^ (a & c) ^ (b & c);
    let temp2 = s0.wrapping_add(maj);

    h = g;
    g = f;
    f = e;
    e = d.wrapping_add(temp1);
    d = c;
    c = b;
    b = a;
    a = temp1.wrapping_add(temp2);
  }
  state[0] = state[0].wrapping_add(a);
  state[1] = state[1].wrapping_add(b);
  state[2] = state[2].wrapping_add(c);
  state[3] = state[3].wrapping_add(d);
  state[4] = state[4].wrapping_add(e);
  state[5] = state[5].wrapping_add(f);
  state[6] = state[6].wrapping_add(g);
  state[7] = state[7].wrapping_add(h);
}

fn sha256(data: &[u8]) -> [u8; 32] {
  let mut state = IV;
  let (blocks, rem) = data.as_chunks::<64>();
  for block in blocks {
    compress(&mut state, block);
  }
  let mut tail = [0u8; 128];
  tail[..rem.len()].copy_from_slice(rem);
  tail[rem.len()] = 0x80;
  let total_bits = (data.len() as u64).wrapping_mul(8);
  let pad_blocks = if rem.len() + 9 <= 64 { 1 } else { 2 };
  let len_offset = pad_blocks * 64 - 8;
  tail[len_offset..len_offset + 8].copy_from_slice(&total_bits.to_be_bytes());
  for block in tail[..pad_blocks * 64].as_chunks::<64>().0 {
    compress(&mut state, block);
  }
  let mut out = [0u8; 32];
  for (i, word) in state.iter().enumerate() {
    out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
  }
  out
}

fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; 32] {
  let mut k_block = [0u8; 64];
  if key.len() > 64 {
    let hashed = sha256(key);
    k_block[..32].copy_from_slice(&hashed);
  } else {
    k_block[..key.len()].copy_from_slice(key);
  }

  let mut inner = Vec::with_capacity(64 + msg.len());
  for b in k_block {
    inner.push(b ^ 0x36);
  }
  inner.extend_from_slice(msg);
  let inner_digest = sha256(&inner);

  let mut outer = [0u8; 64 + 32];
  for (i, b) in k_block.iter().enumerate() {
    outer[i] = b ^ 0x5c;
  }
  outer[64..].copy_from_slice(&inner_digest);
  sha256(&outer)
}

fn encode_hex_lower(bytes: &[u8; 32]) -> String {
  const HEX: &[u8; 16] = b"0123456789abcdef";
  let mut out = String::with_capacity(64);
  for &b in bytes {
    out.push(HEX[(b >> 4) as usize] as char);
    out.push(HEX[(b & 0x0f) as usize] as char);
  }
  out
}

fn constant_time_eq_ascii_ignore_case(expected_lower_hex: &[u8], provided: &[u8]) -> bool {
  if expected_lower_hex.len() != provided.len() {
    return false;
  }
  let mut diff = 0u8;
  for (&exp, &got) in expected_lower_hex.iter().zip(provided.iter()) {
    let folded = got.to_ascii_lowercase();
    diff |= exp ^ folded;
  }
  diff == 0
}

fn alloc_cabi_bytes(bytes: &[u8]) -> (u32, u32) {
  let len = bytes.len();
  if len == 0 {
    return (0, 0);
  }
  let layout = Layout::from_size_align(len, 1).expect("valid byte layout");
  // Safety: `len > 0` checked above and pointer is immediately initialized from `bytes`.
  let ptr = unsafe { alloc(layout) };
  if ptr.is_null() {
    std::alloc::handle_alloc_error(layout);
  }
  unsafe {
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, len);
  }
  (ptr as usize as u32, len as u32)
}

unsafe fn free_cabi_bytes(ptr: u32, len: u32) {
  if len == 0 || ptr == 0 {
    return;
  }
  let layout = Layout::from_size_align(len as usize, 1).expect("valid allocated byte layout");
  // Safety: matches `alloc_cabi_bytes` with exact size and 1-byte alignment.
  unsafe {
    dealloc(ptr as usize as *mut u8, layout);
  }
}

/// RAII guard for nonempty lowered Canonical ABI `string` / `list<u8>` arguments (`align = 1`).
struct OwnedCabiBytes {
  ptr: *mut u8,
  len: usize,
}

impl OwnedCabiBytes {
  /// # Safety
  /// When `len > 0`, `ptr` must have been allocated by `cabi_realloc(..., align=1, len)` and valid for `len` bytes.
  unsafe fn from_raw(ptr: *const u8, len: usize) -> Self {
    Self { ptr: ptr.cast_mut(), len }
  }

  fn as_slice(&self) -> &[u8] {
    if self.len == 0 {
      return &[];
    }
    // Safety: Canonical ABI guarantees non-null `ptr` valid for `len` bytes when `len > 0`.
    unsafe { slice::from_raw_parts(self.ptr, self.len) }
  }
}

impl Drop for OwnedCabiBytes {
  fn drop(&mut self) {
    if self.len > 0 && !self.ptr.is_null() {
      let layout = Layout::from_size_align(self.len, 1).expect("valid lowered byte layout");
      // Safety: Canonical ABI transfers ownership of nonempty lowered `string`/`list<u8>` inputs to the callee.
      unsafe {
        dealloc(self.ptr, layout);
      }
    }
  }
}

// Single-threaded Canonical ABI scratch return areas for exported multi-word results.
static mut DIGEST_RET_AREA: [u32; 4] = [0; 4];
static mut PAIR_RET_AREA: [u32; 2] = [0; 2];

/// Canonical ABI memory allocator export.
///
/// # Safety
/// Callers must pass either a null/zero-sized allocation or a valid pointer/size/align triple
/// returned by a prior `cabi_realloc` call on this module.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cabi_realloc(old_ptr: *mut u8, old_size: usize, align: usize, new_size: usize) -> *mut u8 {
  let align = align.max(1);
  if old_ptr.is_null() || old_size == 0 {
    if new_size == 0 {
      return align as *mut u8;
    }
    let layout = Layout::from_size_align(new_size, align).expect("valid alloc layout");
    // Safety: non-zero `new_size` and power-of-two `align` checked by `Layout::from_size_align`.
    let ptr = unsafe { alloc(layout) };
    if ptr.is_null() {
      std::alloc::handle_alloc_error(layout);
    }
    return ptr;
  }
  let old_layout = Layout::from_size_align(old_size, align).expect("valid old layout");
  if new_size == 0 {
    // Safety: `old_ptr` and `old_layout` originate from a prior `cabi_realloc`.
    unsafe {
      dealloc(old_ptr, old_layout);
    }
    return align as *mut u8;
  }
  // Safety: `old_ptr`, `old_layout`, and non-zero `new_size` satisfy `realloc`.
  let ptr = unsafe { realloc(old_ptr, old_layout, new_size) };
  if ptr.is_null() {
    let new_layout = Layout::from_size_align(new_size, align).expect("valid new layout");
    std::alloc::handle_alloc_error(new_layout);
  }
  ptr
}

fn digest_to_ret_area(digest: [u8; 32]) -> *mut u8 {
  let hex = encode_hex_lower(&digest);
  let (alg_ptr, alg_len) = alloc_cabi_bytes(b"sha256");
  let (hex_ptr, hex_len) = alloc_cabi_bytes(hex.as_bytes());
  // Safety: Wasm component execution is single-threaded; return area is read immediately by lift.
  unsafe {
    DIGEST_RET_AREA = [alg_ptr, alg_len, hex_ptr, hex_len];
    (&raw mut DIGEST_RET_AREA).cast::<u8>()
  }
}

unsafe fn free_digest_ret_area(ret_ptr: *const u32) {
  // Safety: `ret_ptr` points to the 4-word `[alg_ptr, alg_len, hex_ptr, hex_len]` tuple.
  unsafe {
    let words = slice::from_raw_parts(ret_ptr, 4);
    free_cabi_bytes(words[0], words[1]);
    free_cabi_bytes(words[2], words[3]);
  }
}

unsafe fn free_pair_ret_area(ret_ptr: *const u32) {
  // Safety: `ret_ptr` points to the 2-word `[ptr, len]` byte-slice or string tuple.
  unsafe {
    let words = slice::from_raw_parts(ret_ptr, 2);
    free_cabi_bytes(words[0], words[1]);
  }
}

/// Canonical ABI export for `sha256-bytes`.
///
/// # Safety
/// `ptr` must be valid for `len` bytes when `len > 0`.
#[unsafe(export_name = "demo:crypto/signer@0.1.0#sha256-bytes")]
pub unsafe extern "C" fn export_sha256_bytes(ptr: *const u8, len: usize) -> *mut u8 {
  let data = unsafe { OwnedCabiBytes::from_raw(ptr, len) };
  let digest = sha256(data.as_slice());
  drop(data);
  digest_to_ret_area(digest)
}

/// Canonical ABI post-return cleanup for `sha256-bytes`.
///
/// # Safety
/// `ret_ptr` must point to the 4-word return area produced by `export_sha256_bytes`.
#[unsafe(export_name = "cabi_post_demo:crypto/signer@0.1.0#sha256-bytes")]
pub unsafe extern "C" fn post_sha256_bytes(ret_ptr: *const u32) {
  unsafe { free_digest_ret_area(ret_ptr) };
}

/// Canonical ABI export for `sha256-raw`.
///
/// # Safety
/// `ptr` must be valid for `len` bytes when `len > 0`.
#[unsafe(export_name = "demo:crypto/signer@0.1.0#sha256-raw")]
pub unsafe extern "C" fn export_sha256_raw(ptr: *const u8, len: usize) -> *mut u8 {
  let data = unsafe { OwnedCabiBytes::from_raw(ptr, len) };
  let digest = sha256(data.as_slice());
  drop(data);
  let (out_ptr, out_len) = alloc_cabi_bytes(&digest);
  // Safety: single-threaded Wasm guest updates scratch pair before lift consumes it.
  unsafe {
    PAIR_RET_AREA = [out_ptr, out_len];
    (&raw mut PAIR_RET_AREA).cast::<u8>()
  }
}

/// Canonical ABI post-return cleanup for `sha256-raw`.
///
/// # Safety
/// `ret_ptr` must point to the 2-word return area produced by `export_sha256_raw`.
#[unsafe(export_name = "cabi_post_demo:crypto/signer@0.1.0#sha256-raw")]
pub unsafe extern "C" fn post_sha256_raw(ret_ptr: *const u32) {
  unsafe { free_pair_ret_area(ret_ptr) };
}

/// Canonical ABI export for `sha256-text`.
///
/// # Safety
/// `ptr` must point to `len` UTF-8 bytes when `len > 0`.
#[unsafe(export_name = "demo:crypto/signer@0.1.0#sha256-text")]
pub unsafe extern "C" fn export_sha256_text(ptr: *const u8, len: usize) -> *mut u8 {
  let data = unsafe { OwnedCabiBytes::from_raw(ptr, len) };
  let digest = sha256(data.as_slice());
  drop(data);
  digest_to_ret_area(digest)
}

/// Canonical ABI post-return cleanup for `sha256-text`.
///
/// # Safety
/// `ret_ptr` must point to the 4-word return area produced by `export_sha256_text`.
#[unsafe(export_name = "cabi_post_demo:crypto/signer@0.1.0#sha256-text")]
pub unsafe extern "C" fn post_sha256_text(ret_ptr: *const u32) {
  unsafe { free_digest_ret_area(ret_ptr) };
}

/// Canonical ABI export for `hmac-sha256-hex`.
///
/// # Safety
/// `sec_ptr`/`sec_len` and `msg_ptr`/`msg_len` must point to valid byte slices when non-empty.
#[unsafe(export_name = "demo:crypto/signer@0.1.0#hmac-sha256-hex")]
pub unsafe extern "C" fn export_hmac_sha256_hex(sec_ptr: *const u8, sec_len: usize, msg_ptr: *const u8, msg_len: usize) -> *mut u8 {
  let secret = unsafe { OwnedCabiBytes::from_raw(sec_ptr, sec_len) };
  let message = unsafe { OwnedCabiBytes::from_raw(msg_ptr, msg_len) };
  let mac = hmac_sha256(secret.as_slice(), message.as_slice());
  drop(secret);
  drop(message);
  let hex = encode_hex_lower(&mac);
  let (ptr, len) = alloc_cabi_bytes(hex.as_bytes());
  // Safety: single-threaded Wasm guest updates scratch pair before lift consumes it.
  unsafe {
    PAIR_RET_AREA = [ptr, len];
    (&raw mut PAIR_RET_AREA).cast::<u8>()
  }
}

/// Canonical ABI post-return cleanup for `hmac-sha256-hex`.
///
/// # Safety
/// `ret_ptr` must point to the 2-word return area produced by `export_hmac_sha256_hex`.
#[unsafe(export_name = "cabi_post_demo:crypto/signer@0.1.0#hmac-sha256-hex")]
pub unsafe extern "C" fn post_hmac_sha256_hex(ret_ptr: *const u32) {
  unsafe { free_pair_ret_area(ret_ptr) };
}

/// Canonical ABI export for `verify-hmac-sha256`.
///
/// # Safety
/// All non-empty byte-slice pointers must be valid for their declared lengths.
#[unsafe(export_name = "demo:crypto/signer@0.1.0#verify-hmac-sha256")]
pub unsafe extern "C" fn export_verify_hmac_sha256(
  sec_ptr: *const u8,
  sec_len: usize,
  msg_ptr: *const u8,
  msg_len: usize,
  sig_ptr: *const u8,
  sig_len: usize,
) -> i32 {
  let secret = unsafe { OwnedCabiBytes::from_raw(sec_ptr, sec_len) };
  let message = unsafe { OwnedCabiBytes::from_raw(msg_ptr, msg_len) };
  let sig = unsafe { OwnedCabiBytes::from_raw(sig_ptr, sig_len) };
  let mac = hmac_sha256(secret.as_slice(), message.as_slice());
  let expected_hex = encode_hex_lower(&mac);
  let matched = constant_time_eq_ascii_ignore_case(expected_hex.as_bytes(), sig.as_slice());
  drop(sig);
  drop(message);
  drop(secret);
  i32::from(matched)
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn matches_fips_180_4_and_rfc_4231_vectors() {
    // FIPS 180-4 SHA-256("abc")
    assert_eq!(
      encode_hex_lower(&sha256(b"abc")),
      "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    // SHA-256("")
    assert_eq!(
      encode_hex_lower(&sha256(b"")),
      "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    // Non-UTF-8 binary payload [0x00, 0xff, 0x41]
    assert_eq!(
      encode_hex_lower(&sha256(&[0x00, 0xff, 0x41])),
      "a90a10503fbfc95789ff38a1bb5039cb71869ab9c0eb1cb51c4a9099f2933c6b"
    );
    // RFC 4231 Test Case 2
    assert_eq!(
      encode_hex_lower(&hmac_sha256(b"Jefe", b"what do ya want for nothing?")),
      "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
    );
    // Long key > 64 bytes (RFC 4231 Test Case 6)
    let long_key = [0xaa_u8; 131];
    assert_eq!(
      encode_hex_lower(&hmac_sha256(&long_key, b"Test Using Larger Than Block-Size Key - Hash Key First")),
      "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54"
    );
  }

  #[test]
  fn owned_cabi_bytes_handles_empty_and_nonempty_reallocated_inputs() {
    unsafe {
      let empty_ptr = cabi_realloc(std::ptr::null_mut(), 0, 1, 0);
      let empty = OwnedCabiBytes::from_raw(empty_ptr, 0);
      assert!(empty.as_slice().is_empty());
      drop(empty);

      let payload = b"hello-cabi";
      let ptr = cabi_realloc(std::ptr::null_mut(), 0, 1, payload.len());
      std::ptr::copy_nonoverlapping(payload.as_ptr(), ptr, payload.len());
      let owned = OwnedCabiBytes::from_raw(ptr, payload.len());
      assert_eq!(owned.as_slice(), payload);
      drop(owned);
    }
  }
}

#![no_std]

use core::panic::PanicInfo;

#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
  loop {}
}

/// Writes Calcit's canonical decimal text to caller-owned memory.
/// The caller reserves 400 bytes, enough for every finite f64.
#[no_mangle]
pub unsafe extern "C" fn format_f64(value: f64, output: *mut u8) -> usize {
  let mut raw = [0u8; 24];
  let len = unsafe { ryu::raw::format64(value, raw.as_mut_ptr()) };
  let mut exponent_at = len;
  let mut i = 0;
  while i < len {
    if raw[i] == b'e' {
      exponent_at = i;
      break;
    }
    i += 1;
  }
  if exponent_at == len {
    let size = if len >= 2 && raw[len - 2] == b'.' && raw[len - 1] == b'0' {
      len - 2
    } else {
      len
    };
    unsafe { core::ptr::copy_nonoverlapping(raw.as_ptr(), output, size) };
    return size;
  }

  let mut exponent = 0i32;
  let mut cursor = exponent_at + 1;
  let negative_exponent = raw[cursor] == b'-';
  if raw[cursor] == b'-' || raw[cursor] == b'+' {
    cursor += 1;
  }
  while cursor < len {
    exponent = exponent * 10 + (raw[cursor] - b'0') as i32;
    cursor += 1;
  }
  if negative_exponent {
    exponent = -exponent;
  }

  let negative = raw[0] == b'-';
  let begin = usize::from(negative);
  let mut digits_before_dot = 0i32;
  let mut digit_count = 0usize;
  i = begin;
  while i < exponent_at {
    if raw[i] == b'.' {
      digits_before_dot = digit_count as i32;
    } else {
      digit_count += 1;
    }
    i += 1;
  }
  if digits_before_dot == 0 {
    digits_before_dot = digit_count as i32;
  }
  let decimal_index = digits_before_dot + exponent;
  let mut written = 0usize;
  if negative {
    unsafe { output.add(written).write(b'-') };
    written += 1;
  }
  if decimal_index <= 0 {
    unsafe { output.add(written).write(b'0') };
    written += 1;
    unsafe { output.add(written).write(b'.') };
    written += 1;
    let mut zeros = -decimal_index;
    while zeros > 0 {
      unsafe { output.add(written).write(b'0') };
      written += 1;
      zeros -= 1;
    }
  }
  let mut emitted_digits = 0usize;
  i = begin;
  while i < exponent_at {
    if raw[i] != b'.' {
      if decimal_index > 0 && (decimal_index as usize) < digit_count && emitted_digits == decimal_index as usize {
        unsafe { output.add(written).write(b'.') };
        written += 1;
      }
      unsafe { output.add(written).write(raw[i]) };
      written += 1;
      emitted_digits += 1;
    }
    i += 1;
  }
  if decimal_index > digit_count as i32 {
    let mut zeros = decimal_index - digit_count as i32;
    while zeros > 0 {
      unsafe { output.add(written).write(b'0') };
      written += 1;
      zeros -= 1;
    }
  }
  written
}

const BIG_LIMBS: usize = 36;

#[derive(Clone, Copy)]
struct BigUint {
  limbs: [u32; BIG_LIMBS],
  len: usize,
}

impl BigUint {
  fn from_u64(v: u64) -> Self {
    let mut limbs = [0u32; BIG_LIMBS];
    if v == 0 {
      return Self { limbs, len: 0 };
    }
    limbs[0] = v as u32;
    let hi = (v >> 32) as u32;
    let len = if hi != 0 {
      limbs[1] = hi;
      2
    } else {
      1
    };
    Self { limbs, len }
  }

  fn is_zero(&self) -> bool {
    self.len == 0
  }

  fn trim(&mut self) {
    while self.len > 0 && self.limbs[self.len - 1] == 0 {
      self.len -= 1;
    }
  }

  fn mul_u32(&mut self, factor: u32) {
    if self.len == 0 || factor == 1 {
      return;
    }
    if factor == 0 {
      self.len = 0;
      return;
    }
    let mut carry = 0u64;
    let mut i = 0;
    while i < self.len {
      let prod = (self.limbs[i] as u64) * (factor as u64) + carry;
      self.limbs[i] = prod as u32;
      carry = prod >> 32;
      i += 1;
    }
    if carry > 0 && self.len < BIG_LIMBS {
      self.limbs[self.len] = carry as u32;
      self.len += 1;
    }
  }

  fn mul_pow5(&mut self, mut exp: usize) {
    // 5^13 = 1_220_703_125 fits in u32.
    while exp >= 13 {
      self.mul_u32(1_220_703_125);
      exp -= 13;
    }
    let mut factor = 1u32;
    while exp > 0 {
      factor *= 5;
      exp -= 1;
    }
    self.mul_u32(factor);
  }

  fn add_one(&mut self) {
    let mut i = 0;
    while i < self.len {
      let (sum, overflow) = self.limbs[i].overflowing_add(1);
      self.limbs[i] = sum;
      if !overflow {
        return;
      }
      i += 1;
    }
    if self.len < BIG_LIMBS {
      self.limbs[self.len] = 1;
      self.len += 1;
    }
  }

  fn shl(&mut self, bits: usize) {
    if self.len == 0 || bits == 0 {
      return;
    }
    let word_shift = bits / 32;
    let bit_shift = bits % 32;
    if word_shift >= BIG_LIMBS {
      self.len = 0;
      return;
    }
    let new_len = (self.len + word_shift).min(BIG_LIMBS - 1);
    let mut i = new_len;
    while i > word_shift {
      let src_hi = if i - word_shift < self.len {
        self.limbs[i - word_shift]
      } else {
        0
      };
      let lo = if bit_shift == 0 {
        0
      } else {
        let src_lo = if i - word_shift - 1 < self.len {
          self.limbs[i - word_shift - 1]
        } else {
          0
        };
        src_lo >> (32 - bit_shift)
      };
      self.limbs[i] = (src_hi << bit_shift) | lo;
      i -= 1;
    }
    self.limbs[word_shift] = self.limbs[0] << bit_shift;
    let mut z = 0;
    while z < word_shift {
      self.limbs[z] = 0;
      z += 1;
    }
    self.len = new_len + 1;
    self.trim();
  }

  fn shr(&mut self, bits: usize) {
    if self.len == 0 || bits == 0 {
      return;
    }
    let word_shift = bits / 32;
    let bit_shift = bits % 32;
    if word_shift >= self.len {
      self.len = 0;
      return;
    }
    let new_len = self.len - word_shift;
    let mut i = 0;
    while i < new_len {
      let lo = self.limbs[i + word_shift] >> bit_shift;
      let hi = if bit_shift != 0 && i + word_shift + 1 < self.len {
        self.limbs[i + word_shift + 1] << (32 - bit_shift)
      } else {
        0
      };
      self.limbs[i] = lo | hi;
      i += 1;
    }
    while i < self.len {
      self.limbs[i] = 0;
      i += 1;
    }
    self.len = new_len;
    self.trim();
  }

  fn div_rem_10(&mut self) -> u8 {
    let mut rem = 0u64;
    let mut i = self.len;
    while i > 0 {
      i -= 1;
      let cur = (rem << 32) | (self.limbs[i] as u64);
      self.limbs[i] = (cur / 10) as u32;
      rem = cur % 10;
    }
    self.trim();
    rem as u8
  }
}

unsafe fn write_bytes(output: *mut u8, offset: &mut usize, bytes: &[u8]) {
  let mut i = 0;
  while i < bytes.len() {
    output.add(*offset + i).write(bytes[i]);
    i += 1;
  }
  *offset += bytes.len();
}

/// Formats `value` with `decimals` (0..=100) decimal places using exact IEEE-754
/// half-away-from-zero rounding. The caller reserves at least 512 bytes at `output`.
#[no_mangle]
pub unsafe extern "C" fn format_f64_fixed(value: f64, decimals: i32, output: *mut u8) -> usize {
  let size = if decimals < 0 {
    0usize
  } else if decimals > 100 {
    100usize
  } else {
    decimals as usize
  };
  let mut written = 0usize;
  if value != value {
    write_bytes(output, &mut written, b"NaN");
    return written;
  }
  if value == f64::INFINITY {
    write_bytes(output, &mut written, b"inf");
    return written;
  }
  if value == f64::NEG_INFINITY {
    write_bytes(output, &mut written, b"-inf");
    return written;
  }

  let bits = value.to_bits();
  let negative = (bits >> 63) != 0;
  if negative {
    output.add(written).write(b'-');
    written += 1;
  }

  if value == 0.0 {
    output.add(written).write(b'0');
    written += 1;
    if size > 0 {
      output.add(written).write(b'.');
      written += 1;
      let mut i = 0;
      while i < size {
        output.add(written).write(b'0');
        written += 1;
        i += 1;
      }
    }
    return written;
  }

  let biased = ((bits >> 52) & 0x7ff) as i32;
  let fraction = bits & ((1u64 << 52) - 1);
  let (mut mantissa, mut exp2) = if biased == 0 {
    (fraction, -1074i32)
  } else {
    (fraction | (1u64 << 52), biased - 1075)
  };
  let tz = mantissa.trailing_zeros() as i32;
  mantissa >>= tz;
  exp2 += tz;

  let mut rev_digits = [0u8; 320];
  let mut dlen = 0usize;

  if exp2 >= 0 {
    let mut big = BigUint::from_u64(mantissa);
    big.shl(exp2 as usize);
    while !big.is_zero() {
      rev_digits[dlen] = big.div_rem_10();
      dlen += 1;
    }
    let mut i = dlen;
    while i > 0 {
      i -= 1;
      output.add(written).write(b'0' + rev_digits[i]);
      written += 1;
    }
    if size > 0 {
      output.add(written).write(b'.');
      written += 1;
      let mut z = 0;
      while z < size {
        output.add(written).write(b'0');
        written += 1;
        z += 1;
      }
    }
    return written;
  }

  let k = (-exp2) as usize;
  let mut big = if size >= k {
    let mut b = BigUint::from_u64(mantissa);
    b.mul_pow5(size);
    b.shl(size - k);
    b
  } else {
    let shift = k - size;
    // mantissa < 2^53 and 5^100 < 2^233, so mantissa * 5^size < 2^286.
    if shift > 286 {
      BigUint::from_u64(0)
    } else {
      let mut b = BigUint::from_u64(mantissa);
      b.mul_pow5(size);
      b.shr(shift - 1);
      b.add_one();
      b.shr(1);
      b
    }
  };

  if big.is_zero() {
    output.add(written).write(b'0');
    written += 1;
    if size > 0 {
      output.add(written).write(b'.');
      written += 1;
      let mut z = 0;
      while z < size {
        output.add(written).write(b'0');
        written += 1;
        z += 1;
      }
    }
    return written;
  }

  while !big.is_zero() {
    rev_digits[dlen] = big.div_rem_10();
    dlen += 1;
  }

  if size == 0 {
    let mut i = dlen;
    while i > 0 {
      i -= 1;
      output.add(written).write(b'0' + rev_digits[i]);
      written += 1;
    }
  } else if dlen <= size {
    write_bytes(output, &mut written, b"0.");
    let mut z = 0;
    while z < size - dlen {
      output.add(written).write(b'0');
      written += 1;
      z += 1;
    }
    let mut i = dlen;
    while i > 0 {
      i -= 1;
      output.add(written).write(b'0' + rev_digits[i]);
      written += 1;
    }
  } else {
    let mut i = dlen;
    while i > size {
      i -= 1;
      output.add(written).write(b'0' + rev_digits[i]);
      written += 1;
    }
    output.add(written).write(b'.');
    written += 1;
    while i > 0 {
      i -= 1;
      output.add(written).write(b'0' + rev_digits[i]);
      written += 1;
    }
  }
  written
}

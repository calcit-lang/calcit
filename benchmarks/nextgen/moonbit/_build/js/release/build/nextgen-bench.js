function _M0TP213calcit_2dlang15nextgen_2dbench8Particle(param0, param1, param2, param3, param4, param5) {
  this.x = param0;
  this.y = param1;
  this.z = param2;
  this.vx = param3;
  this.vy = param4;
  this.vz = param5;
}
function $oob() {
  throw new Error("Index out of bounds");
}
class $PanicError extends Error {}
function $panic(message) {
  throw new $PanicError(message);
}
function _M0TPB13StringBuilder(param0) {
  this.val = param0;
}
var _M0FPB12random__seed = () => {
  const cryptoObj = globalThis.crypto;
  if (cryptoObj != null && typeof cryptoObj.getRandomValues === "function") {
    try {
      const array = new Uint32Array(1);
      cryptoObj.getRandomValues(array);
      return array[0] | 0; // Convert to signed 32
    } catch (_) {
      // The host refuses Web Crypto here, e.g. Workers at module load
    }
  }
  return Math.floor(Math.random() * 0x100000000) | 0; // Fallback to Math.random
};
function _M0TPC16string10StringView(param0, param1, param2) {
  this.str = param0;
  this.start = param1;
  this.end = param2;
}
var _M0FPB19int__to__string__js = (x, radix) => {
  return x.toString(radix);
};
function _M0TPB5ArrayGlE(param0, param1) {
  this.buf = param0;
  this.len = param1;
}
function $make_array_len_and_init(a, b) {
  const arr = new Array(a);
  arr.fill(b);
  return arr;
}
function _M0TPB3MapGllE(param0, param1, param2, param3, param4, param5, param6) {
  this.entries = param0;
  this.size = param1;
  this.capacity = param2;
  this.capacity_mask = param3;
  this.grow_at = param4;
  this.head = param5;
  this.tail = param6;
}
function _M0TPB5EntryGllE(param0, param1, param2, param3, param4, param5) {
  this.prev = param0;
  this.next = param1;
  this.psl = param2;
  this.hash = param3;
  this.key = param4;
  this.value = param5;
}
function _M0DTP213calcit_2dlang15nextgen_2dbench4Expr3Lit(param0) {
  this._0 = param0;
}
_M0DTP213calcit_2dlang15nextgen_2dbench4Expr3Lit.prototype.$tag = 0;
function _M0DTP213calcit_2dlang15nextgen_2dbench4Expr3Add(param0, param1) {
  this._0 = param0;
  this._1 = param1;
}
_M0DTP213calcit_2dlang15nextgen_2dbench4Expr3Add.prototype.$tag = 1;
function _M0DTP213calcit_2dlang15nextgen_2dbench4Expr3Mul(param0, param1) {
  this._0 = param0;
  this._1 = param1;
}
_M0DTP213calcit_2dlang15nextgen_2dbench4Expr3Mul.prototype.$tag = 2;
function _M0DTP213calcit_2dlang15nextgen_2dbench4Expr3Inc(param0) {
  this._0 = param0;
}
_M0DTP213calcit_2dlang15nextgen_2dbench4Expr3Inc.prototype.$tag = 3;
function $f64_convert_i64(a) {
  return Number(BigInt.asIntN(64, a));
}
var _M0FP092moonbitlang_2fcore_2fbuiltin_2fStringBuilder_24as_24_40moonbitlang_2fcore_2fbuiltin_2eLogger = { method_0: _M0IPB13StringBuilderPB6Logger13write__string, method_1: _M0IP016_24default__implPB6Logger16write__substringGRPB13StringBuilderE, method_2: _M0IPB13StringBuilderPB6Logger11write__view, method_3: _M0IPB13StringBuilderPB6Logger11write__char, method_4: _M0IP016_24default__implPB6Logger28write__string__interpolationGRPB13StringBuilderE, method_5: _M0IP016_24default__implPB6Logger5writeGRPB13StringBuilderE };
var _M0FP213calcit_2dlang15nextgen_2dbench14struct__updateN6recordS251 = new _M0TP213calcit_2dlang15nextgen_2dbench8Particle(1n, 2n, 3n, 4n, 5n, 6n);
var _M0FPB4seed = _M0FPB12random__seed();
function _M0FPB13consume4__acc(acc, input) {
  const _p = (acc >>> 0) + ((Math.imul(input, -1028477379) | 0) >>> 0) | 0;
  return Math.imul(_p << 17 | (_p >>> 15 | 0), 668265263) | 0;
}
function _M0MPC15array10FixedArray12unsafe__blitGRPB17UnsafeMaybeUninitGlEE(dst, dst_offset, src, src_offset, len) {
  if (dst === src && dst_offset < src_offset) {
    let _tmp = 0;
    while (true) {
      const i = _tmp;
      if (i < len) {
        const _tmp$2 = dst_offset + i | 0;
        const _tmp$3 = src_offset + i | 0;
        if (_tmp$2 >>> 0 < dst.length) {
          dst[_tmp$2] = _tmp$3 >>> 0 < src.length ? src[_tmp$3] : $oob();
        } else {
          $oob();
        }
        _tmp = i + 1 | 0;
        continue;
      } else {
        return;
      }
    }
  } else {
    let _tmp = len - 1 | 0;
    let _tmp$2 = len > 0;
    while (true) {
      const i = _tmp;
      const _more = _tmp$2;
      if (_more) {
        const _tmp$3 = dst_offset + i | 0;
        const _tmp$4 = src_offset + i | 0;
        if (_tmp$3 >>> 0 < dst.length) {
          dst[_tmp$3] = _tmp$4 >>> 0 < src.length ? src[_tmp$4] : $oob();
        } else {
          $oob();
        }
        _tmp = i - 1 | 0;
        _tmp$2 = i > 0;
        continue;
      } else {
        return;
      }
    }
  }
}
function _M0MPB18UninitializedArray12unsafe__blitGlE(dst, dst_offset, src, src_offset, len) {
  _M0MPC15array10FixedArray12unsafe__blitGRPB17UnsafeMaybeUninitGlEE(dst, dst_offset, src, src_offset, len);
}
function _M0MPB18UninitializedArray23unsafe__make__and__blitGlE(src, allocate_len, src_offset, dst_offset, blit_len) {
  const dst = new Array(allocate_len);
  _M0MPB18UninitializedArray12unsafe__blitGlE(dst, dst_offset, src, src_offset, blit_len);
  return dst;
}
function _M0MPB13StringBuilder13write__objectGiE(self, obj) {
  _M0IP016_24default__implPB4Show6outputGiE(obj, { self: self, method_table: _M0FP092moonbitlang_2fcore_2fbuiltin_2fStringBuilder_24as_24_40moonbitlang_2fcore_2fbuiltin_2eLogger });
}
function _M0MPB18UninitializedArray23make__and__blit_2einnerGlE(src, allocate_len, len, src_offset, dst_offset) {
  let _tmp;
  if (allocate_len >= 0) {
    let _tmp$2;
    if (len >= 0) {
      let _tmp$3;
      const _p = src.length;
      if (src_offset >= 0 && src_offset <= (_p - len | 0)) {
        _tmp$3 = dst_offset >= 0 && dst_offset <= (allocate_len - len | 0);
      } else {
        _tmp$3 = false;
      }
      _tmp$2 = _tmp$3;
    } else {
      _tmp$2 = false;
    }
    _tmp = _tmp$2;
  } else {
    _tmp = false;
  }
  if (_tmp) {
    return _M0MPB18UninitializedArray23unsafe__make__and__blitGlE(src, allocate_len, src_offset, dst_offset, len);
  } else {
    const _string_builder = _M0MPB13StringBuilder21StringBuilder_2einner(8);
    const _p = "bounds check failed: allocate_len = ";
    _string_builder.val = `${_string_builder.val}${_p}`;
    _M0MPB13StringBuilder13write__objectGiE(_string_builder, allocate_len);
    const _p$2 = ", src_offset = ";
    _string_builder.val = `${_string_builder.val}${_p$2}`;
    _M0MPB13StringBuilder13write__objectGiE(_string_builder, src_offset);
    const _p$3 = ", dst_offset = ";
    _string_builder.val = `${_string_builder.val}${_p$3}`;
    _M0MPB13StringBuilder13write__objectGiE(_string_builder, dst_offset);
    const _p$4 = ", len = ";
    _string_builder.val = `${_string_builder.val}${_p$4}`;
    _M0MPB13StringBuilder13write__objectGiE(_string_builder, len);
    const _p$5 = ", src.length = ";
    _string_builder.val = `${_string_builder.val}${_p$5}`;
    _M0MPB13StringBuilder13write__objectGiE(_string_builder, src.length);
    return $panic(_string_builder.val);
  }
}
function _M0MPB13StringBuilder21StringBuilder_2einner(capacity) {
  return capacity >= 0 ? new _M0TPB13StringBuilder("") : $panic("capacity must be non-negative");
}
function _M0IPB13StringBuilderPB6Logger11write__char(self, ch) {
  self.val = `${self.val}${String.fromCodePoint(ch)}`;
}
function _M0IPB13StringBuilderPB6Logger13write__string(self, str) {
  self.val = `${self.val}${str}`;
}
function _M0FPB14avalanche__acc(acc) {
  let acc$2 = acc;
  acc$2 = acc$2 ^ (acc$2 >>> 15 | 0);
  acc$2 = Math.imul(acc$2, -2048144777) | 0;
  acc$2 = acc$2 ^ (acc$2 >>> 13 | 0);
  acc$2 = Math.imul(acc$2, -1028477379) | 0;
  acc$2 = acc$2 ^ (acc$2 >>> 16 | 0);
  return acc$2;
}
function _M0FPB13finalize__acc(acc) {
  return _M0FPB14avalanche__acc(acc);
}
function _M0IP016_24default__implPB6Logger28write__string__interpolationGRPB13StringBuilderE(self, show) {
  show.method_table.method_0(show.self, { self: self, method_table: _M0FP092moonbitlang_2fcore_2fbuiltin_2fStringBuilder_24as_24_40moonbitlang_2fcore_2fbuiltin_2eLogger });
}
function _M0IP016_24default__implPB6Logger5writeGRPB13StringBuilderE(self, show) {
  show.method_table.method_0(show.self, { self: self, method_table: _M0FP092moonbitlang_2fcore_2fbuiltin_2fStringBuilder_24as_24_40moonbitlang_2fcore_2fbuiltin_2eLogger });
}
function _M0MPC16string6String21clamped__view_2einner(self, start, end) {
  const len = self.length;
  let lo;
  if (start <= 0) {
    lo = 0;
  } else {
    if (start >= len) {
      lo = len;
    } else {
      let _tmp;
      const _p = self.charCodeAt(start);
      if (_p >= 56320 && _p <= 57343) {
        const _p$2 = self.charCodeAt(start - 1 | 0);
        _tmp = _p$2 >= 55296 && _p$2 <= 56319;
      } else {
        _tmp = false;
      }
      if (_tmp) {
        lo = start + 1 | 0;
      } else {
        lo = start;
      }
    }
  }
  let hi;
  if (end === undefined) {
    hi = len;
  } else {
    const _Some = end;
    const _e = _Some;
    if (_e <= 0) {
      hi = 0;
    } else {
      if (_e >= len) {
        hi = len;
      } else {
        let _tmp;
        const _p = self.charCodeAt(_e);
        if (_p >= 56320 && _p <= 57343) {
          const _p$2 = self.charCodeAt(_e - 1 | 0);
          _tmp = _p$2 >= 55296 && _p$2 <= 56319;
        } else {
          _tmp = false;
        }
        if (_tmp) {
          hi = _e - 1 | 0;
        } else {
          hi = _e;
        }
      }
    }
  }
  return lo >= hi ? new _M0TPC16string10StringView(self, lo, lo) : new _M0TPC16string10StringView(self, lo, hi);
}
function _M0IP016_24default__implPB6Logger16write__substringGRPB13StringBuilderE(self, value, start, len) {
  _M0IPB13StringBuilderPB6Logger11write__view(self, _M0MPC16string6String21clamped__view_2einner(value, start, start + len | 0));
}
function _M0IP016_24default__implPB4Show6outputGiE(self, logger) {
  logger.method_table.method_0(logger.self, _M0IPC13int3IntPB4Show10to__string(self));
}
function _M0MPC13int3Int18to__string_2einner(self, radix) {
  return _M0FPB19int__to__string__js(self, radix);
}
function _M0MPC16string10StringView9to__owned(self) {
  return self.str.substring(self.start, self.end);
}
function _M0IPB13StringBuilderPB6Logger11write__view(self, str) {
  self.val = `${self.val}${_M0MPC16string10StringView9to__owned(str)}`;
}
function _M0FPB23array__growth__capacity(current, len, required) {
  if (required < len) {
    $panic("Array capacity overflow");
  }
  const start = current === 0 ? 8 : current;
  let _tmp = start;
  while (true) {
    const space = _tmp;
    if (space < required) {
      const next = Math.imul(space, 2) | 0;
      if (next <= space) {
        return required;
      }
      _tmp = next;
      continue;
    } else {
      return space;
    }
  }
}
function _M0MPC15array5Array8capacityGlE(self) {
  return self.buf.length;
}
function _M0MPC15array5Array14resize__bufferGlE(self, new_capacity) {
  const old_buf = self.buf;
  self.buf = [];
  const len = self.len;
  const copy_len = len < new_capacity ? len : new_capacity;
  const new_buf = _M0MPB18UninitializedArray23make__and__blit_2einnerGlE(old_buf, new_capacity, copy_len, 0, 0);
  self.buf = new_buf;
}
function _M0MPC15array5Array7reallocGlE(self, required) {
  const old_cap = _M0MPC15array5Array8capacityGlE(self);
  const new_cap = _M0FPB23array__growth__capacity(old_cap, self.len, required);
  _M0MPC15array5Array14resize__bufferGlE(self, new_cap);
}
function _M0MPC15array5Array4pushGlE(self, value) {
  if (self.len === self.buf.length) {
    _M0MPC15array5Array7reallocGlE(self, self.len + 1 | 0);
  }
  const length = self.len;
  self.buf[length] = value;
  self.len = length + 1 | 0;
}
function _M0IPC13int3IntPB4Show10to__string(self) {
  return _M0MPC13int3Int18to__string_2einner(self, 10);
}
function _M0MPC15array5Array20unsafe__make__uninitGlE(len) {
  return new _M0TPB5ArrayGlE(new Array(len), len);
}
function _M0MPC16option6Option10unwrap__orGlE(self, default$$) {
  if (self === undefined) {
    return default$$;
  } else {
    const _Some = self;
    const _t = _Some;
    return _t;
  }
}
function _M0FPB21calc__grow__threshold(capacity) {
  return (Math.imul(capacity / 16 | 0, 13) | 0) + ((Math.imul(capacity % 16 | 0, 13) | 0) / 16 | 0) | 0;
}
function _M0MPC13int3Int20next__power__of__two(self) {
  if (self >= 0) {
    if (self <= 1) {
      return 1;
    }
    if (self > 1073741824) {
      return 1073741824;
    }
    return (2147483647 >> (Math.clz32(self - 1 | 0) - 1 | 0)) + 1 | 0;
  } else {
    return $panic();
  }
}
function _M0FPB8new__mapGllE(capacity) {
  const capacity$2 = _M0MPC13int3Int20next__power__of__two(capacity);
  const _bind = capacity$2 - 1 | 0;
  const _bind$2 = _M0FPB21calc__grow__threshold(capacity$2);
  const _bind$3 = $make_array_len_and_init(capacity$2, undefined);
  const _bind$4 = undefined;
  return new _M0TPB3MapGllE(_bind$3, 0, capacity$2, _bind, _bind$2, _bind$4, -1);
}
function _M0MPB3Map20add__entry__to__tailGllE(self, idx, entry) {
  const _bind = self.tail;
  if (_bind === -1) {
    self.head = entry;
  } else {
    const _tmp = self.entries;
    const _p = _bind >>> 0 < _tmp.length ? _tmp[_bind] : $oob();
    let _tmp$2;
    if (_p === undefined) {
      _tmp$2 = $panic();
    } else {
      const _p$2 = _p;
      _tmp$2 = _p$2;
    }
    _tmp$2.next = entry;
  }
  self.tail = idx;
  self.entries[idx] = entry;
  self.size = self.size + 1 | 0;
}
function _M0MPB3Map10set__entryGllE(self, entry, new_idx) {
  const _bind = entry.next;
  if (_bind === undefined) {
    self.tail = new_idx;
  } else {
    const _Some = _bind;
    const _next = _Some;
    _next.prev = new_idx;
  }
  self.entries[new_idx] = entry;
}
function _M0MPB3Map10push__awayGllE(self, idx, entry) {
  let _tmp = entry.psl + 1 | 0;
  let _tmp$2 = idx + 1 & self.capacity_mask;
  let _tmp$3 = entry;
  while (true) {
    const psl = _tmp;
    const idx$2 = _tmp$2;
    const entry$2 = _tmp$3;
    const _bind = self.entries[idx$2];
    if (_bind === undefined) {
      entry$2.psl = psl;
      _M0MPB3Map10set__entryGllE(self, entry$2, idx$2);
      return;
    } else {
      const _Some = _bind;
      const _curr_entry = _Some;
      if (psl > _curr_entry.psl) {
        entry$2.psl = psl;
        _M0MPB3Map10set__entryGllE(self, entry$2, idx$2);
        _tmp = _curr_entry.psl + 1 | 0;
        _tmp$2 = idx$2 + 1 & self.capacity_mask;
        _tmp$3 = _curr_entry;
        continue;
      } else {
        _tmp = psl + 1 | 0;
        _tmp$2 = idx$2 + 1 & self.capacity_mask;
        continue;
      }
    }
  }
}
function _M0MPB3Map20rehash__place__entryGllE(self, outer) {
  const hash = outer.hash;
  let _tmp = 0;
  let _tmp$2 = hash & self.capacity_mask;
  while (true) {
    const psl = _tmp;
    const idx = _tmp$2;
    const _bind = self.entries[idx];
    if (_bind === undefined) {
      outer.psl = psl;
      outer.prev = self.tail;
      _M0MPB3Map20add__entry__to__tailGllE(self, idx, outer);
      return undefined;
    } else {
      const _Some = _bind;
      const _curr = _Some;
      if (psl > _curr.psl) {
        _M0MPB3Map10push__awayGllE(self, idx, _curr);
        outer.psl = psl;
        outer.prev = self.tail;
        _M0MPB3Map20add__entry__to__tailGllE(self, idx, outer);
        return undefined;
      } else {
        _tmp = psl + 1 | 0;
        _tmp$2 = idx + 1 & self.capacity_mask;
        continue;
      }
    }
  }
}
function _M0MPB3Map4growGllE(self) {
  const old_head = self.head;
  const new_capacity = self.capacity << 1;
  self.entries = $make_array_len_and_init(new_capacity, undefined);
  self.capacity = new_capacity;
  self.capacity_mask = new_capacity - 1 | 0;
  self.grow_at = _M0FPB21calc__grow__threshold(self.capacity);
  self.size = 0;
  self.head = undefined;
  self.tail = -1;
  let _tmp = old_head;
  while (true) {
    const x = _tmp;
    if (x === undefined) {
      return;
    } else {
      const _Some = x;
      const _e = _Some;
      const next_in_chain = _e.next;
      _e.next = undefined;
      _M0MPB3Map20rehash__place__entryGllE(self, _e);
      _tmp = next_in_chain;
      continue;
    }
  }
}
function _M0MPB3Map15set__with__hashGllE(self, key, value, hash) {
  let _tmp = 0;
  let _tmp$2 = hash & self.capacity_mask;
  while (true) {
    const psl = _tmp;
    const idx = _tmp$2;
    const _bind = self.entries[idx];
    if (_bind === undefined) {
      if (self.size >= self.grow_at) {
        _M0MPB3Map4growGllE(self);
        _tmp = 0;
        _tmp$2 = hash & self.capacity_mask;
        continue;
      }
      const _bind$2 = self.tail;
      const _bind$3 = undefined;
      const entry = new _M0TPB5EntryGllE(_bind$2, _bind$3, psl, hash, key, value);
      _M0MPB3Map20add__entry__to__tailGllE(self, idx, entry);
      return undefined;
    } else {
      const _Some = _bind;
      const _curr_entry = _Some;
      if (_curr_entry.hash === hash && BigInt.asUintN(64, _curr_entry.key) === BigInt.asUintN(64, key)) {
        _curr_entry.value = value;
        return undefined;
      }
      if (psl > _curr_entry.psl) {
        if (self.size >= self.grow_at) {
          _M0MPB3Map4growGllE(self);
          _tmp = 0;
          _tmp$2 = hash & self.capacity_mask;
          continue;
        }
        _M0MPB3Map10push__awayGllE(self, idx, _curr_entry);
        const _bind$2 = self.tail;
        const _bind$3 = undefined;
        const entry = new _M0TPB5EntryGllE(_bind$2, _bind$3, psl, hash, key, value);
        _M0MPB3Map20add__entry__to__tailGllE(self, idx, entry);
        return undefined;
      }
      _tmp = psl + 1 | 0;
      _tmp$2 = idx + 1 & self.capacity_mask;
      continue;
    }
  }
}
function _M0MPB3Map3setGllE(self, key, value) {
  _M0MPB3Map15set__with__hashGllE(self, key, value, _M0IPC15int645Int64PB4Hash4hash(key));
}
function _M0MPB3Map3getGllE(self, key) {
  const hash = _M0IPC15int645Int64PB4Hash4hash(key);
  let _tmp = 0;
  let _tmp$2 = hash & self.capacity_mask;
  while (true) {
    const i = _tmp;
    const idx = _tmp$2;
    const _bind = self.entries[idx];
    if (_bind === undefined) {
      return undefined;
    } else {
      const _Some = _bind;
      const _entry = _Some;
      if (_entry.hash === hash && BigInt.asUintN(64, _entry.key) === BigInt.asUintN(64, key)) {
        return _entry.value;
      }
      if (i > _entry.psl) {
        return undefined;
      }
      _tmp = i + 1 | 0;
      _tmp$2 = idx + 1 & self.capacity_mask;
      continue;
    }
  }
}
function _M0IPC15int645Int64PB4Hash4hash(self) {
  return _M0IPC16uint646UInt64PB4Hash4hash(self);
}
function _M0IPC16uint646UInt64PB4Hash4hash(self) {
  const acc = (((_M0FPB4seed >>> 0) + (374761393 >>> 0) | 0) >>> 0) + (8 >>> 0) | 0;
  const low = Number(BigInt.asUintN(32, BigInt.asUintN(64, self & 4294967295n))) | 0;
  const high = Number(BigInt.asUintN(32, BigInt.asUintN(64, BigInt.asUintN(64, BigInt.asUintN(64, self) >> BigInt(32 & 63)) & 4294967295n))) | 0;
  const acc$2 = _M0FPB13consume4__acc(acc, low);
  const acc$3 = _M0FPB13consume4__acc(acc$2, high);
  return _M0FPB13finalize__acc(acc$3);
}
function _M0MPB3Map11new_2einnerGllE(capacity) {
  return _M0FPB8new__mapGllE(capacity);
}
function _M0MPB3Map3newGllE(capacity$46$opt) {
  let capacity;
  if (capacity$46$opt === undefined) {
    capacity = 8;
  } else {
    const _Some = capacity$46$opt;
    capacity = _Some;
  }
  return _M0MPB3Map11new_2einnerGllE(capacity);
}
function _M0FP213calcit_2dlang15nextgen_2dbench14fib__recursive(n) {
  return BigInt.asIntN(64, n) < BigInt.asIntN(64, 2n) ? n : BigInt.asUintN(64, _M0FP213calcit_2dlang15nextgen_2dbench14fib__recursive(BigInt.asUintN(64, n - 1n)) + _M0FP213calcit_2dlang15nextgen_2dbench14fib__recursive(BigInt.asUintN(64, n - 2n)));
}
function _M0FP213calcit_2dlang15nextgen_2dbench9sum__loop(n) {
  let acc = 0n;
  let i = 0n;
  while (true) {
    if (BigInt.asIntN(64, i) < BigInt.asIntN(64, n)) {
      if (1000000007n === 0n) {
        $panic();
      }
      acc = BigInt.asUintN(64, BigInt.asIntN(64, BigInt.asUintN(64, BigInt.asUintN(64, acc + BigInt.asUintN(64, i * 3n)) + 1n)) % BigInt.asIntN(64, 1000000007n));
      i = BigInt.asUintN(64, i + 1n);
      continue;
    } else {
      break;
    }
  }
  return acc;
}
function _M0FP213calcit_2dlang15nextgen_2dbench11build__expr(depth, seed) {
  if (BigInt.asIntN(64, depth) <= BigInt.asIntN(64, 0n)) {
    if (7n === 0n) {
      $panic();
    }
    return new _M0DTP213calcit_2dlang15nextgen_2dbench4Expr3Lit(BigInt.asUintN(64, BigInt.asUintN(64, BigInt.asIntN(64, seed) % BigInt.asIntN(64, 7n)) + 1n));
  } else {
    if (3n === 0n) {
      $panic();
    }
    if (BigInt.asUintN(64, BigInt.asUintN(64, BigInt.asIntN(64, depth) % BigInt.asIntN(64, 3n))) === BigInt.asUintN(64, 0n)) {
      return new _M0DTP213calcit_2dlang15nextgen_2dbench4Expr3Add(_M0FP213calcit_2dlang15nextgen_2dbench11build__expr(BigInt.asUintN(64, depth - 1n), BigInt.asUintN(64, BigInt.asUintN(64, seed * 2n) + 1n)), _M0FP213calcit_2dlang15nextgen_2dbench11build__expr(BigInt.asUintN(64, depth - 1n), BigInt.asUintN(64, BigInt.asUintN(64, seed * 2n) + 2n)));
    } else {
      if (3n === 0n) {
        $panic();
      }
      if (BigInt.asUintN(64, BigInt.asUintN(64, BigInt.asIntN(64, depth) % BigInt.asIntN(64, 3n))) === BigInt.asUintN(64, 1n)) {
        return new _M0DTP213calcit_2dlang15nextgen_2dbench4Expr3Inc(new _M0DTP213calcit_2dlang15nextgen_2dbench4Expr3Add(_M0FP213calcit_2dlang15nextgen_2dbench11build__expr(BigInt.asUintN(64, depth - 1n), BigInt.asUintN(64, BigInt.asUintN(64, seed * 2n) + 1n)), _M0FP213calcit_2dlang15nextgen_2dbench11build__expr(BigInt.asUintN(64, depth - 1n), BigInt.asUintN(64, BigInt.asUintN(64, seed * 2n) + 3n))));
      } else {
        if (3n === 0n) {
          $panic();
        }
        return new _M0DTP213calcit_2dlang15nextgen_2dbench4Expr3Mul(_M0FP213calcit_2dlang15nextgen_2dbench11build__expr(BigInt.asUintN(64, depth - 1n), BigInt.asUintN(64, BigInt.asUintN(64, seed * 2n) + 1n)), new _M0DTP213calcit_2dlang15nextgen_2dbench4Expr3Lit(BigInt.asUintN(64, BigInt.asUintN(64, BigInt.asIntN(64, seed) % BigInt.asIntN(64, 3n)) + 1n)));
      }
    }
  }
}
function _M0FP213calcit_2dlang15nextgen_2dbench10eval__expr(e) {
  switch (e.$tag) {
    case 0: {
      const _Lit = e;
      return _Lit._0;
    }
    case 1: {
      const _Add = e;
      const _a = _Add._0;
      const _b = _Add._1;
      if (1000000007n === 0n) {
        $panic();
      }
      return BigInt.asUintN(64, BigInt.asIntN(64, BigInt.asUintN(64, _M0FP213calcit_2dlang15nextgen_2dbench10eval__expr(_a) + _M0FP213calcit_2dlang15nextgen_2dbench10eval__expr(_b))) % BigInt.asIntN(64, 1000000007n));
    }
    case 2: {
      const _Mul = e;
      const _a$2 = _Mul._0;
      const _b$2 = _Mul._1;
      if (1000000007n === 0n) {
        $panic();
      }
      return BigInt.asUintN(64, BigInt.asIntN(64, BigInt.asUintN(64, _M0FP213calcit_2dlang15nextgen_2dbench10eval__expr(_a$2) * _M0FP213calcit_2dlang15nextgen_2dbench10eval__expr(_b$2))) % BigInt.asIntN(64, 1000000007n));
    }
    default: {
      const _Inc = e;
      const _a$3 = _Inc._0;
      if (1000000007n === 0n) {
        $panic();
      }
      return BigInt.asUintN(64, BigInt.asIntN(64, BigInt.asUintN(64, _M0FP213calcit_2dlang15nextgen_2dbench10eval__expr(_a$3) + 1n)) % BigInt.asIntN(64, 1000000007n));
    }
  }
}
function _M0FP213calcit_2dlang15nextgen_2dbench9adt__eval(depth) {
  return _M0FP213calcit_2dlang15nextgen_2dbench10eval__expr(_M0FP213calcit_2dlang15nextgen_2dbench11build__expr(depth, 1n));
}
function _M0FP213calcit_2dlang15nextgen_2dbench14step__particle(p, i) {
  if (1000000007n === 0n) {
    $panic();
  }
  const _tmp = BigInt.asUintN(64, BigInt.asIntN(64, BigInt.asUintN(64, BigInt.asUintN(64, p.x + p.vx) + i)) % BigInt.asIntN(64, 1000000007n));
  if (1000000007n === 0n) {
    $panic();
  }
  const _tmp$2 = BigInt.asUintN(64, BigInt.asIntN(64, BigInt.asUintN(64, BigInt.asUintN(64, p.y + p.vy) + BigInt.asUintN(64, i * 2n))) % BigInt.asIntN(64, 1000000007n));
  if (1000000007n === 0n) {
    $panic();
  }
  const _tmp$3 = BigInt.asUintN(64, BigInt.asIntN(64, BigInt.asUintN(64, BigInt.asUintN(64, p.z + p.vz) + BigInt.asUintN(64, i * 3n))) % BigInt.asIntN(64, 1000000007n));
  if (97n === 0n) {
    $panic();
  }
  const _tmp$4 = BigInt.asUintN(64, BigInt.asIntN(64, BigInt.asUintN(64, p.vx + 1n)) % BigInt.asIntN(64, 97n));
  if (89n === 0n) {
    $panic();
  }
  const _tmp$5 = BigInt.asUintN(64, BigInt.asIntN(64, BigInt.asUintN(64, p.vy + 3n)) % BigInt.asIntN(64, 89n));
  if (83n === 0n) {
    $panic();
  }
  return new _M0TP213calcit_2dlang15nextgen_2dbench8Particle(_tmp, _tmp$2, _tmp$3, _tmp$4, _tmp$5, BigInt.asUintN(64, BigInt.asIntN(64, BigInt.asUintN(64, p.vz + 5n)) % BigInt.asIntN(64, 83n)));
}
function _M0FP213calcit_2dlang15nextgen_2dbench14struct__update(n) {
  let p = _M0FP213calcit_2dlang15nextgen_2dbench14struct__updateN6recordS251;
  let i = 0n;
  while (true) {
    if (BigInt.asIntN(64, i) < BigInt.asIntN(64, n)) {
      p = _M0FP213calcit_2dlang15nextgen_2dbench14step__particle(p, i);
      i = BigInt.asUintN(64, i + 1n);
      continue;
    } else {
      break;
    }
  }
  if (1000000007n === 0n) {
    $panic();
  }
  return BigInt.asUintN(64, BigInt.asIntN(64, BigInt.asUintN(64, BigInt.asUintN(64, p.x + p.y) + p.z)) % BigInt.asIntN(64, 1000000007n));
}
function _M0FP213calcit_2dlang15nextgen_2dbench14list__pipeline(n) {
  const xs = new _M0TPB5ArrayGlE([], 0);
  let i = 0n;
  while (true) {
    if (BigInt.asIntN(64, i) < BigInt.asIntN(64, n)) {
      _M0MPC15array5Array4pushGlE(xs, i);
      i = BigInt.asUintN(64, i + 1n);
      continue;
    } else {
      break;
    }
  }
  const _p = new _M0TPB5ArrayGlE([], 0);
  const _p$2 = xs.len;
  const _p$3 = xs.buf;
  let evens;
  let _tmp = 0;
  while (true) {
    const _p$4 = _tmp;
    if (_p$4 < _p$2) {
      const _p$5 = _p$3[_p$4];
      if (2n === 0n) {
        $panic();
      }
      if (BigInt.asUintN(64, BigInt.asUintN(64, BigInt.asIntN(64, _p$5) % BigInt.asIntN(64, 2n))) === BigInt.asUintN(64, 0n)) {
        _M0MPC15array5Array4pushGlE(_p, _p$5);
      }
      _tmp = _p$4 + 1 | 0;
      continue;
    } else {
      evens = _p;
      break;
    }
  }
  const _p$4 = _M0MPC15array5Array20unsafe__make__uninitGlE(evens.len);
  const _p$5 = evens.len;
  const _p$6 = evens.buf;
  let _tmp$2 = 0;
  while (true) {
    const _p$7 = _tmp$2;
    if (_p$7 < _p$5) {
      const _p$8 = _p$6[_p$7];
      const _p$9 = BigInt.asUintN(64, BigInt.asUintN(64, _p$8 * 3n) + 1n);
      _p$4.buf[_p$7] = _p$9;
      _tmp$2 = _p$7 + 1 | 0;
      continue;
    } else {
      break;
    }
  }
  const mapped = _p$4;
  let acc = 0n;
  const _bind = mapped.len;
  const _bind$2 = mapped.buf;
  let _tmp$3 = 0;
  while (true) {
    const _ = _tmp$3;
    if (_ < _bind) {
      const x = _bind$2[_];
      if (1000000007n === 0n) {
        $panic();
      }
      acc = BigInt.asUintN(64, BigInt.asIntN(64, BigInt.asUintN(64, acc + x)) % BigInt.asIntN(64, 1000000007n));
      _tmp$3 = _ + 1 | 0;
      continue;
    } else {
      break;
    }
  }
  return acc;
}
function _M0FP213calcit_2dlang15nextgen_2dbench14map__aggregate(n) {
  const table = _M0MPB3Map3newGllE(undefined);
  let i = 0n;
  while (true) {
    if (BigInt.asIntN(64, i) < BigInt.asIntN(64, n)) {
      if (256n === 0n) {
        $panic();
      }
      const k = BigInt.asUintN(64, BigInt.asIntN(64, BigInt.asUintN(64, i * 17n)) % BigInt.asIntN(64, 256n));
      const prev = _M0MPC16option6Option10unwrap__orGlE(_M0MPB3Map3getGllE(table, k), 0n);
      if (1000000007n === 0n) {
        $panic();
      }
      _M0MPB3Map3setGllE(table, k, BigInt.asUintN(64, BigInt.asIntN(64, BigInt.asUintN(64, BigInt.asUintN(64, prev + i) + 1n)) % BigInt.asIntN(64, 1000000007n)));
      i = BigInt.asUintN(64, i + 1n);
      continue;
    } else {
      break;
    }
  }
  let total = 0n;
  let k = 0n;
  while (true) {
    if (BigInt.asIntN(64, k) < BigInt.asIntN(64, 256n)) {
      if (1000000007n === 0n) {
        $panic();
      }
      total = BigInt.asUintN(64, BigInt.asIntN(64, BigInt.asUintN(64, total + _M0MPC16option6Option10unwrap__orGlE(_M0MPB3Map3getGllE(table, k), 0n))) % BigInt.asIntN(64, 1000000007n));
      k = BigInt.asUintN(64, k + 1n);
      continue;
    } else {
      break;
    }
  }
  return total;
}
function _M0FP213calcit_2dlang15nextgen_2dbench8run__fib() {
  return $f64_convert_i64(BigInt.asIntN(64, _M0FP213calcit_2dlang15nextgen_2dbench14fib__recursive(32n)));
}
function _M0FP213calcit_2dlang15nextgen_2dbench8run__sum() {
  return $f64_convert_i64(BigInt.asIntN(64, _M0FP213calcit_2dlang15nextgen_2dbench9sum__loop(200000n)));
}
function _M0FP213calcit_2dlang15nextgen_2dbench8run__adt() {
  return $f64_convert_i64(BigInt.asIntN(64, _M0FP213calcit_2dlang15nextgen_2dbench9adt__eval(14n)));
}
function _M0FP213calcit_2dlang15nextgen_2dbench11run__struct() {
  return $f64_convert_i64(BigInt.asIntN(64, _M0FP213calcit_2dlang15nextgen_2dbench14struct__update(50000n)));
}
function _M0FP213calcit_2dlang15nextgen_2dbench9run__list() {
  return $f64_convert_i64(BigInt.asIntN(64, _M0FP213calcit_2dlang15nextgen_2dbench14list__pipeline(20000n)));
}
function _M0FP213calcit_2dlang15nextgen_2dbench8run__map() {
  return $f64_convert_i64(BigInt.asIntN(64, _M0FP213calcit_2dlang15nextgen_2dbench14map__aggregate(20000n)));
}
export { _M0FP213calcit_2dlang15nextgen_2dbench8run__fib as run_fib, _M0FP213calcit_2dlang15nextgen_2dbench8run__sum as run_sum, _M0FP213calcit_2dlang15nextgen_2dbench8run__adt as run_adt, _M0FP213calcit_2dlang15nextgen_2dbench11run__struct as run_struct, _M0FP213calcit_2dlang15nextgen_2dbench9run__list as run_list, _M0FP213calcit_2dlang15nextgen_2dbench8run__map as run_map }

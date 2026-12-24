///|
const MOD : Int64 = 1000000007L

///|
enum Expr {
  Lit(Int64)
  Add(Expr, Expr)
  Mul(Expr, Expr)
  Inc(Expr)
}

///|
struct Particle {
  x : Int64
  y : Int64
  z : Int64
  vx : Int64
  vy : Int64
  vz : Int64
}

///|
pub fn fib_recursive(n : Int64) -> Int64 {
  if n < 2L {
    n
  } else {
    fib_recursive(n - 1L) + fib_recursive(n - 2L)
  }
}

///|
pub fn sum_loop(n : Int64) -> Int64 {
  let mut acc = 0L
  let mut i = 0L
  while i < n {
    acc = (acc + i * 3L + 1L) % MOD
    i = i + 1L
  }
  acc
}

///|
fn build_expr(depth : Int64, seed : Int64) -> Expr {
  if depth <= 0L {
    Lit(seed % 7L + 1L)
  } else if depth % 3L == 0L {
    Add(
      build_expr(depth - 1L, seed * 2L + 1L),
      build_expr(depth - 1L, seed * 2L + 2L),
    )
  } else if depth % 3L == 1L {
    Inc(
      Add(
        build_expr(depth - 1L, seed * 2L + 1L),
        build_expr(depth - 1L, seed * 2L + 3L),
      ),
    )
  } else {
    Mul(build_expr(depth - 1L, seed * 2L + 1L), Lit(seed % 3L + 1L))
  }
}

///|
fn eval_expr(e : Expr) -> Int64 {
  match e {
    Lit(v) => v
    Add(a, b) => (eval_expr(a) + eval_expr(b)) % MOD
    Mul(a, b) => eval_expr(a) * eval_expr(b) % MOD
    Inc(a) => (eval_expr(a) + 1L) % MOD
  }
}

///|
pub fn adt_eval(depth : Int64) -> Int64 {
  eval_expr(build_expr(depth, 1L))
}

///|
fn step_particle(p : Particle, i : Int64) -> Particle {
  {
    x: (p.x + p.vx + i) % MOD,
    y: (p.y + p.vy + i * 2L) % MOD,
    z: (p.z + p.vz + i * 3L) % MOD,
    vx: (p.vx + 1L) % 97L,
    vy: (p.vy + 3L) % 89L,
    vz: (p.vz + 5L) % 83L,
  }
}

///|
pub fn struct_update(n : Int64) -> Int64 {
  let mut p : Particle = { x: 1L, y: 2L, z: 3L, vx: 4L, vy: 5L, vz: 6L, }
  let mut i = 0L
  while i < n {
    p = step_particle(p, i)
    i = i + 1L
  }
  (p.x + p.y + p.z) % MOD
}

///|
pub fn list_pipeline(n : Int64) -> Int64 {
  let xs : Array[Int64] = []
  let mut i = 0L
  while i < n {
    xs.push(i)
    i = i + 1L
  }
  let evens = xs.filter(fn(x) { x % 2L == 0L })
  let mapped = evens.map(fn(x) { x * 3L + 1L })
  let mut acc = 0L
  for x in mapped {
    acc = (acc + x) % MOD
  }
  acc
}

///|
pub fn map_aggregate(n : Int64) -> Int64 {
  let table : Map[Int64, Int64] = {}
  let mut i = 0L
  while i < n {
    let k = i * 17L % 256L
    let prev = table.get(k).unwrap_or(0L)
    table[k] = (prev + i + 1L) % MOD
    i = i + 1L
  }
  let mut total = 0L
  let mut k = 0L
  while k < 256L {
    total = (total + table.get(k).unwrap_or(0L)) % MOD
    k = k + 1L
  }
  total
}

///|
fn main {
  println("fib_recursive=" + fib_recursive(32L).to_string())
  println("sum_loop=" + sum_loop(200000L).to_string())
  println("adt_eval=" + adt_eval(14L).to_string())
  println("struct_update=" + struct_update(50000L).to_string())
  println("list_pipeline=" + list_pipeline(20000L).to_string())
  println("map_aggregate=" + map_aggregate(20000L).to_string())
}

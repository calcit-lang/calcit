use std::collections::HashMap;
use std::time::Instant;

const MOD: i64 = 1_000_000_007;

enum Expr {
    Lit(i64),
    Add(Box<Expr>, Box<Expr>),
    Mul(Box<Expr>, Box<Expr>),
    Inc(Box<Expr>),
}

#[derive(Clone, Copy)]
struct Particle {
    x: i64,
    y: i64,
    z: i64,
    vx: i64,
    vy: i64,
    vz: i64,
}

fn fib_recursive(n: i64) -> i64 {
    if n < 2 {
        n
    } else {
        fib_recursive(n - 1) + fib_recursive(n - 2)
    }
}

fn sum_loop(n: i64) -> i64 {
    let mut acc: i64 = 0;
    for i in 0..n {
        acc = (acc + i * 3 + 1) % MOD;
    }
    acc
}

fn build_expr(depth: i64, seed: i64) -> Expr {
    if depth <= 0 {
        Expr::Lit((seed % 7) + 1)
    } else if depth % 3 == 0 {
        Expr::Add(
            Box::new(build_expr(depth - 1, seed * 2 + 1)),
            Box::new(build_expr(depth - 1, seed * 2 + 2)),
        )
    } else if depth % 3 == 1 {
        Expr::Inc(Box::new(Expr::Add(
            Box::new(build_expr(depth - 1, seed * 2 + 1)),
            Box::new(build_expr(depth - 1, seed * 2 + 3)),
        )))
    } else {
        Expr::Mul(
            Box::new(build_expr(depth - 1, seed * 2 + 1)),
            Box::new(Expr::Lit((seed % 3) + 1)),
        )
    }
}

fn eval_expr(expr: &Expr) -> i64 {
    match expr {
        Expr::Lit(v) => *v,
        Expr::Add(a, b) => (eval_expr(a) + eval_expr(b)) % MOD,
        Expr::Mul(a, b) => (eval_expr(a) * eval_expr(b)) % MOD,
        Expr::Inc(a) => (eval_expr(a) + 1) % MOD,
    }
}

fn adt_eval(depth: i64) -> i64 {
    let tree = build_expr(depth, 1);
    eval_expr(&tree)
}

fn step_particle(p: Particle, i: i64) -> Particle {
    Particle {
        x: (p.x + p.vx + i) % MOD,
        y: (p.y + p.vy + i * 2) % MOD,
        z: (p.z + p.vz + i * 3) % MOD,
        vx: (p.vx + 1) % 97,
        vy: (p.vy + 3) % 89,
        vz: (p.vz + 5) % 83,
    }
}

fn struct_update(n: i64) -> i64 {
    let mut p = Particle {
        x: 1,
        y: 2,
        z: 3,
        vx: 4,
        vy: 5,
        vz: 6,
    };
    for i in 0..n {
        p = step_particle(p, i);
    }
    (p.x + p.y + p.z) % MOD
}

fn list_pipeline(n: i64) -> i64 {
    let mut xs = Vec::with_capacity(n as usize);
    for i in 0..n {
        xs.push(i);
    }
    let evens: Vec<i64> = xs.into_iter().filter(|x| x % 2 == 0).collect();
    let mapped: Vec<i64> = evens.into_iter().map(|x| x * 3 + 1).collect();
    mapped.into_iter().fold(0i64, |acc, x| (acc + x) % MOD)
}

fn map_aggregate(n: i64) -> i64 {
    let mut table: HashMap<i64, i64> = HashMap::new();
    for i in 0..n {
        let k = (i * 17) % 256;
        let prev = *table.get(&k).unwrap_or(&0);
        table.insert(k, (prev + i + 1) % MOD);
    }
    let mut total: i64 = 0;
    for k in 0..256 {
        total = (total + *table.get(&k).unwrap_or(&0)) % MOD;
    }
    total
}

fn measure<F: Fn() -> i64>(name: &str, expected: i64, work: F) {
    let warm = std::hint::black_box(work());
    assert_eq!(warm, expected, "checksum mismatch for {name}");
    let mut samples = Vec::with_capacity(5);
    for _ in 0..5 {
        let t0 = Instant::now();
        let res = std::hint::black_box(work());
        let dt = t0.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(res, expected, "checksum mismatch for {name}");
        samples.push(dt);
    }
    samples.sort_by(|a, b| a.total_cmp(b));
    println!(
        "BENCH:{}:{:.4}:{:.4}:{:.4}:{}",
        name, samples[2], samples[0], samples[4], expected
    );
}

fn main() {
    measure("fib_recursive", 2_178_309, || fib_recursive(std::hint::black_box(32)));
    measure("sum_loop", 999_899_587, || sum_loop(std::hint::black_box(200_000)));
    measure("adt_eval", 66_970, || adt_eval(std::hint::black_box(14)));
    measure("struct_update", 506_498_624, || struct_update(std::hint::black_box(50_000)));
    measure("list_pipeline", 299_980_000, || list_pipeline(std::hint::black_box(20_000)));
    measure("map_aggregate", 200_010_000, || map_aggregate(std::hint::black_box(20_000)));
}

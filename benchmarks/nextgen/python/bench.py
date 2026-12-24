import time
from dataclasses import dataclass

MOD = 1_000_000_007


@dataclass(slots=True)
class Lit:
    v: int


@dataclass(slots=True)
class Add:
    a: object
    b: object


@dataclass(slots=True)
class Mul:
    a: object
    b: object


@dataclass(slots=True)
class Inc:
    a: object


@dataclass(slots=True)
class Particle:
    x: int
    y: int
    z: int
    vx: int
    vy: int
    vz: int


def fib_recursive(n: int) -> int:
    if n < 2:
        return n
    return fib_recursive(n - 1) + fib_recursive(n - 2)


def sum_loop(n: int) -> int:
    acc = 0
    for i in range(n):
        acc = (acc + i * 3 + 1) % MOD
    return acc


def build_expr(depth: int, seed: int):
    if depth <= 0:
        return Lit((seed % 7) + 1)
    r = depth % 3
    if r == 0:
        return Add(build_expr(depth - 1, seed * 2 + 1), build_expr(depth - 1, seed * 2 + 2))
    if r == 1:
        return Inc(Add(build_expr(depth - 1, seed * 2 + 1), build_expr(depth - 1, seed * 2 + 3)))
    return Mul(build_expr(depth - 1, seed * 2 + 1), Lit((seed % 3) + 1))


def eval_expr(expr) -> int:
    match expr:
        case Lit(v):
            return v
        case Add(a, b):
            return (eval_expr(a) + eval_expr(b)) % MOD
        case Mul(a, b):
            return (eval_expr(a) * eval_expr(b)) % MOD
        case Inc(a):
            return (eval_expr(a) + 1) % MOD
        case _:
            raise ValueError("unreachable")


def adt_eval(depth: int) -> int:
    return eval_expr(build_expr(depth, 1))


def step_particle(p: Particle, i: int) -> Particle:
    return Particle(
        x=(p.x + p.vx + i) % MOD,
        y=(p.y + p.vy + i * 2) % MOD,
        z=(p.z + p.vz + i * 3) % MOD,
        vx=(p.vx + 1) % 97,
        vy=(p.vy + 3) % 89,
        vz=(p.vz + 5) % 83,
    )


def struct_update(n: int) -> int:
    p = Particle(1, 2, 3, 4, 5, 6)
    for i in range(n):
        p = step_particle(p, i)
    return (p.x + p.y + p.z) % MOD


def list_pipeline(n: int) -> int:
    xs = list(range(n))
    evens = [x for x in xs if x % 2 == 0]
    mapped = [x * 3 + 1 for x in evens]
    acc = 0
    for x in mapped:
        acc = (acc + x) % MOD
    return acc


def map_aggregate(n: int) -> int:
    table: dict[int, int] = {}
    for i in range(n):
        k = (i * 17) % 256
        table[k] = (table.get(k, 0) + i + 1) % MOD
    total = 0
    for k in range(256):
        total = (total + table.get(k, 0)) % MOD
    return total


def measure(name: str, expected: int, work):
    warm = work()
    assert warm == expected, f"checksum mismatch for {name}: {warm} != {expected}"
    samples = []
    for _ in range(5):
        t0 = time.perf_counter()
        res = work()
        dt = (time.perf_counter() - t0) * 1000.0
        assert res == expected, f"checksum mismatch for {name}: {res} != {expected}"
        samples.append(dt)
    samples.sort()
    print(f"BENCH:{name}:{samples[2]:.4f}:{samples[0]:.4f}:{samples[4]:.4f}:{expected}")


if __name__ == "__main__":
    measure("fib_recursive", 2178309, lambda: fib_recursive(32))
    measure("sum_loop", 999899587, lambda: sum_loop(200000))
    measure("adt_eval", 66970, lambda: adt_eval(14))
    measure("struct_update", 506498624, lambda: struct_update(50000))
    measure("list_pipeline", 299980000, lambda: list_pipeline(20000))
    measure("map_aggregate", 200010000, lambda: map_aggregate(20000))

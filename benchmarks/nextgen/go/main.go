package main

import (
	"fmt"
	"sort"
	"time"
)

const mod int64 = 1000000007

type Expr interface{ isExpr() }
type Lit struct{ v int64 }
type Add struct{ a, b Expr }
type Mul struct{ a, b Expr }
type Inc struct{ a Expr }

func (Lit) isExpr() {}
func (Add) isExpr() {}
func (Mul) isExpr() {}
func (Inc) isExpr() {}

type Particle struct {
	x, y, z, vx, vy, vz int64
}

func fibRecursive(n int64) int64 {
	if n < 2 {
		return n
	}
	return fibRecursive(n-1) + fibRecursive(n-2)
}

func sumLoop(n int64) int64 {
	var acc int64
	for i := int64(0); i < n; i++ {
		acc = (acc + i*3 + 1) % mod
	}
	return acc
}

func buildExpr(depth, seed int64) Expr {
	if depth <= 0 {
		return Lit{v: (seed % 7) + 1}
	}
	switch depth % 3 {
	case 0:
		return Add{a: buildExpr(depth-1, seed*2+1), b: buildExpr(depth-1, seed*2+2)}
	case 1:
		return Inc{a: Add{a: buildExpr(depth-1, seed*2+1), b: buildExpr(depth-1, seed*2+3)}}
	default:
		return Mul{a: buildExpr(depth-1, seed*2+1), b: Lit{v: (seed % 3) + 1}}
	}
}

func evalExpr(e Expr) int64 {
	switch x := e.(type) {
	case Lit:
		return x.v
	case Add:
		return (evalExpr(x.a) + evalExpr(x.b)) % mod
	case Mul:
		return (evalExpr(x.a) * evalExpr(x.b)) % mod
	case Inc:
		return (evalExpr(x.a) + 1) % mod
	default:
		panic("unreachable")
	}
}

func adtEval(depth int64) int64 {
	return evalExpr(buildExpr(depth, 1))
}

func stepParticle(p Particle, i int64) Particle {
	return Particle{
		x:  (p.x + p.vx + i) % mod,
		y:  (p.y + p.vy + i*2) % mod,
		z:  (p.z + p.vz + i*3) % mod,
		vx: (p.vx + 1) % 97,
		vy: (p.vy + 3) % 89,
		vz: (p.vz + 5) % 83,
	}
}

func structUpdate(n int64) int64 {
	p := Particle{x: 1, y: 2, z: 3, vx: 4, vy: 5, vz: 6}
	for i := int64(0); i < n; i++ {
		p = stepParticle(p, i)
	}
	return (p.x + p.y + p.z) % mod
}

func listPipeline(n int64) int64 {
	xs := make([]int64, 0, n)
	for i := int64(0); i < n; i++ {
		xs = append(xs, i)
	}
	evens := make([]int64, 0, n/2)
	for _, x := range xs {
		if x%2 == 0 {
			evens = append(evens, x)
		}
	}
	mapped := make([]int64, len(evens))
	for i, x := range evens {
		mapped[i] = x*3 + 1
	}
	var acc int64
	for _, x := range mapped {
		acc = (acc + x) % mod
	}
	return acc
}

func mapAggregate(n int64) int64 {
	table := make(map[int64]int64, 256)
	for i := int64(0); i < n; i++ {
		k := (i * 17) % 256
		table[k] = (table[k] + i + 1) % mod
	}
	var total int64
	for k := int64(0); k < 256; k++ {
		total = (total + table[k]) % mod
	}
	return total
}

func measure(name string, expected int64, work func() int64) {
	if got := work(); got != expected {
		panic(fmt.Sprintf("checksum mismatch for %s: %d != %d", name, got, expected))
	}
	samples := make([]float64, 5)
	for i := 0; i < 5; i++ {
		t0 := time.Now()
		got := work()
		dt := float64(time.Since(t0).Nanoseconds()) / 1e6
		if got != expected {
			panic(fmt.Sprintf("checksum mismatch for %s: %d != %d", name, got, expected))
		}
		samples[i] = dt
	}
	sort.Float64s(samples)
	fmt.Printf("BENCH:%s:%.4f:%.4f:%.4f:%d\n", name, samples[2], samples[0], samples[4], expected)
}

func main() {
	measure("fib_recursive", 2178309, func() int64 { return fibRecursive(32) })
	measure("sum_loop", 999899587, func() int64 { return sumLoop(200000) })
	measure("adt_eval", 66970, func() int64 { return adtEval(14) })
	measure("struct_update", 506498624, func() int64 { return structUpdate(50000) })
	measure("list_pipeline", 299980000, func() int64 { return listPipeline(20000) })
	measure("map_aggregate", 200010000, func() int64 { return mapAggregate(20000) })
}

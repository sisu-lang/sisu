package main

import (
	"fmt"
	"math"
)

type Vec3 struct {
	x, y, z float64
}

func (a Vec3) add(b Vec3) Vec3     { return Vec3{a.x + b.x, a.y + b.y, a.z + b.z} }
func (a Vec3) sub(b Vec3) Vec3     { return Vec3{a.x - b.x, a.y - b.y, a.z - b.z} }
func (a Vec3) scale(s float64) Vec3 { return Vec3{a.x * s, a.y * s, a.z * s} }
func (a Vec3) dot(b Vec3) float64  { return a.x*b.x + a.y*b.y + a.z*b.z }
func (a Vec3) unit() Vec3 {
	inv := 1.0 / math.Sqrt(a.dot(a))
	return a.scale(inv)
}

type Sphere struct {
	center  Vec3
	radius  float64
	color   Vec3
	reflect float64
}

func intersect(origin, dir Vec3, s Sphere) float64 {
	oc := origin.sub(s.center)
	b := oc.dot(dir)
	c := oc.dot(oc) - s.radius*s.radius
	disc := b*b - c
	if disc < 0.0 {
		return -1.0
	}
	t := -b - math.Sqrt(disc)
	if t > 0.001 {
		return t
	}
	return -1.0
}

func shade(origin, dir Vec3, spheres []Sphere, light Vec3, depth int) Vec3 {
	bestT := 1000000.0
	bestI := -1
	for i := range spheres {
		t := intersect(origin, dir, spheres[i])
		if t > 0.0 && t < bestT {
			bestT = t
			bestI = i
		}
	}
	if bestI < 0 {
		t := 0.5 * (dir.y + 1.0)
		return Vec3{1.0 - 0.5*t, 1.0 - 0.3*t, 1.0}
	}
	s := spheres[bestI]
	hit := origin.add(dir.scale(bestT))
	normal := hit.sub(s.center).unit()
	toLight := light.sub(hit).unit()

	shadowed := false
	for i := range spheres {
		if intersect(hit, toLight, spheres[i]) > 0.0 {
			shadowed = true
			break
		}
	}
	diff := normal.dot(toLight)
	if shadowed || diff < 0.0 {
		diff = 0.0
	}
	local := s.color.scale(0.15 + 0.85*diff)
	if depth > 0 && s.reflect > 0.0 {
		rdir := dir.sub(normal.scale(2.0 * dir.dot(normal))).unit()
		refl := shade(hit, rdir, spheres, light, depth-1)
		return local.scale(1.0 - s.reflect).add(refl.scale(s.reflect))
	}
	return local
}

func clampU8(v float64) int64 {
	c := v
	if c < 0.0 {
		c = 0.0
	} else if c > 1.0 {
		c = 1.0
	}
	return int64(math.Floor(c * 255.0))
}

func main() {
	spheres := []Sphere{
		{Vec3{0.0, -100.5, -3.0}, 100.0, Vec3{0.75, 0.75, 0.72}, 0.1},
		{Vec3{0.0, 0.0, -3.0}, 0.5, Vec3{0.85, 0.25, 0.25}, 0.35},
		{Vec3{-1.1, 0.0, -3.4}, 0.5, Vec3{0.2, 0.55, 0.9}, 0.45},
		{Vec3{1.1, 0.0, -2.8}, 0.5, Vec3{0.25, 0.8, 0.45}, 0.25},
		{Vec3{-0.5, 0.8, -4.2}, 0.45, Vec3{0.95, 0.75, 0.2}, 0.4},
		{Vec3{0.6, 0.75, -4.0}, 0.4, Vec3{0.7, 0.35, 0.9}, 0.3},
	}
	light := Vec3{4.0, 6.0, 2.0}
	origin := Vec3{0.0, 0.25, 0.0}
	width, height := 1280, 960
	aspect := float64(width) / float64(height)
	var sumR, sumG, sumB int64

	for py := 0; py < height; py++ {
		ny := 1.0 - 2.0*(float64(py)+0.5)/float64(height)
		for px := 0; px < width; px++ {
			nx := (2.0*(float64(px)+0.5)/float64(width) - 1.0) * aspect
			dir := Vec3{nx, ny, -1.8}.unit()
			col := shade(origin, dir, spheres, light, 2)
			sumR += clampU8(col.x)
			sumG += clampU8(col.y)
			sumB += clampU8(col.z)
		}
	}
	fmt.Printf("%d %d %d\n", sumR, sumG, sumB)
}

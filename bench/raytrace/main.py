"""Pure scalar ray tracer over a 1280 by 960 image of six spheres."""

import math
from dataclasses import dataclass


@dataclass(frozen=True, slots=True)
class Vec3:
    """3D vector value."""

    x: float
    y: float
    z: float

    def add(self, o: "Vec3") -> "Vec3":
        """Return vector sum."""
        return Vec3(self.x + o.x, self.y + o.y, self.z + o.z)

    def sub(self, o: "Vec3") -> "Vec3":
        """Return vector difference."""
        return Vec3(self.x - o.x, self.y - o.y, self.z - o.z)

    def scale(self, s: float) -> "Vec3":
        """Return scaled vector."""
        return Vec3(self.x * s, self.y * s, self.z * s)

    def dot(self, o: "Vec3") -> float:
        """Return dot product."""
        return self.x * o.x + self.y * o.y + self.z * o.z

    def unit(self) -> "Vec3":
        """Return unit vector."""
        inv = 1.0 / math.sqrt(self.dot(self))
        return self.scale(inv)


@dataclass(frozen=True, slots=True)
class Sphere:
    """Sphere primitive."""

    center: Vec3
    radius: float
    color: Vec3
    reflect: float


def intersect(origin: Vec3, direction: Vec3, s: Sphere) -> float:
    """Return hit distance or -1.0 on miss."""
    oc = origin.sub(s.center)
    b = oc.dot(direction)
    c = oc.dot(oc) - s.radius * s.radius
    disc = b * b - c
    if disc < 0.0:
        return -1.0
    t = -b - math.sqrt(disc)
    return t if t > 0.001 else -1.0


def shade(
    origin: Vec3, direction: Vec3, spheres: tuple[Sphere, ...], light: Vec3, depth: int
) -> Vec3:
    """Trace one ray and return RGB color."""
    best_t = 1_000_000.0
    best_i = -1
    for i, sp in enumerate(spheres):
        t = intersect(origin, direction, sp)
        if 0.0 < t < best_t:
            best_t = t
            best_i = i
    if best_i < 0:
        t = 0.5 * (direction.y + 1.0)
        return Vec3(1.0 - 0.5 * t, 1.0 - 0.3 * t, 1.0)
    s = spheres[best_i]
    hit = origin.add(direction.scale(best_t))
    normal = hit.sub(s.center).unit()
    to_light = light.sub(hit).unit()

    shadowed = False
    for sp in spheres:
        if intersect(hit, to_light, sp) > 0.0:
            shadowed = True
            break
    diff = normal.dot(to_light)
    if shadowed or diff < 0.0:
        diff = 0.0
    local = s.color.scale(0.15 + 0.85 * diff)
    if depth > 0 and s.reflect > 0.0:
        rdir = direction.sub(normal.scale(2.0 * direction.dot(normal))).unit()
        refl = shade(hit, rdir, spheres, light, depth - 1)
        return local.scale(1.0 - s.reflect).add(refl.scale(s.reflect))
    return local


def clamp_u8(v: float) -> int:
    """Clamp [0, 1] float to 0..255 integer."""
    c = 0.0 if v < 0.0 else min(v, 1.0)
    return math.floor(c * 255.0)


def main() -> None:
    """Render scene and print RGB channel sums."""
    spheres = (
        Sphere(Vec3(0.0, -100.5, -3.0), 100.0, Vec3(0.75, 0.75, 0.72), 0.1),
        Sphere(Vec3(0.0, 0.0, -3.0), 0.5, Vec3(0.85, 0.25, 0.25), 0.35),
        Sphere(Vec3(-1.1, 0.0, -3.4), 0.5, Vec3(0.2, 0.55, 0.9), 0.45),
        Sphere(Vec3(1.1, 0.0, -2.8), 0.5, Vec3(0.25, 0.8, 0.45), 0.25),
        Sphere(Vec3(-0.5, 0.8, -4.2), 0.45, Vec3(0.95, 0.75, 0.2), 0.4),
        Sphere(Vec3(0.6, 0.75, -4.0), 0.4, Vec3(0.7, 0.35, 0.9), 0.3),
    )
    light = Vec3(4.0, 6.0, 2.0)
    origin = Vec3(0.0, 0.25, 0.0)
    width, height = 1280, 960
    aspect = width / height
    sum_r = 0
    sum_g = 0
    sum_b = 0

    for py in range(height):
        ny = 1.0 - 2.0 * (py + 0.5) / height
        for px in range(width):
            nx = (2.0 * (px + 0.5) / width - 1.0) * aspect
            direction = Vec3(nx, ny, -1.8).unit()
            col = shade(origin, direction, spheres, light, 2)
            sum_r += clamp_u8(col.x)
            sum_g += clamp_u8(col.y)
            sum_b += clamp_u8(col.z)
    print(f"{sum_r} {sum_g} {sum_b}")


if __name__ == "__main__":
    main()

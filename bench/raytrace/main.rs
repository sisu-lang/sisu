#[derive(Clone, Copy)]
struct Vec3 {
    x: f64,
    y: f64,
    z: f64,
}

impl Vec3 {
    fn add(self, o: Vec3) -> Vec3 { Vec3 { x: self.x + o.x, y: self.y + o.y, z: self.z + o.z } }
    fn sub(self, o: Vec3) -> Vec3 { Vec3 { x: self.x - o.x, y: self.y - o.y, z: self.z - o.z } }
    fn scale(self, s: f64) -> Vec3 { Vec3 { x: self.x * s, y: self.y * s, z: self.z * s } }
    fn dot(self, o: Vec3) -> f64 { self.x * o.x + self.y * o.y + self.z * o.z }
    fn unit(self) -> Vec3 {
        let inv = 1.0 / self.dot(self).sqrt();
        self.scale(inv)
    }
}

#[derive(Clone, Copy)]
struct Sphere {
    center: Vec3,
    radius: f64,
    color: Vec3,
    reflect: f64,
}

fn intersect(origin: Vec3, dir: Vec3, s: Sphere) -> f64 {
    let oc = origin.sub(s.center);
    let b = oc.dot(dir);
    let c = oc.dot(oc) - s.radius * s.radius;
    let disc = b * b - c;
    if disc < 0.0 {
        return -1.0;
    }
    let t = -b - disc.sqrt();
    if t > 0.001 { t } else { -1.0 }
}

fn shade(origin: Vec3, dir: Vec3, spheres: &[Sphere], light: Vec3, depth: i64) -> Vec3 {
    let mut best_t = 1_000_000.0;
    let mut best_i: Option<usize> = None;
    for (i, &s) in spheres.iter().enumerate() {
        let t = intersect(origin, dir, s);
        if t > 0.0 && t < best_t {
            best_t = t;
            best_i = Some(i);
        }
    }
    let Some(idx) = best_i else {
        let t = 0.5 * (dir.y + 1.0);
        return Vec3 { x: 1.0 - 0.5 * t, y: 1.0 - 0.3 * t, z: 1.0 };
    };
    let s = spheres[idx];
    let hit = origin.add(dir.scale(best_t));
    let normal = hit.sub(s.center).unit();
    let to_light = light.sub(hit).unit();

    let mut shadowed = false;
    for &sp in spheres {
        if intersect(hit, to_light, sp) > 0.0 {
            shadowed = true;
            break;
        }
    }
    let mut diff = normal.dot(to_light);
    if shadowed || diff < 0.0 {
        diff = 0.0;
    }
    let local = s.color.scale(0.15 + 0.85 * diff);
    if depth > 0 && s.reflect > 0.0 {
        let rdir = dir.sub(normal.scale(2.0 * dir.dot(normal))).unit();
        let refl = shade(hit, rdir, spheres, light, depth - 1);
        return local.scale(1.0 - s.reflect).add(refl.scale(s.reflect));
    }
    local
}

fn clamp_u8(v: f64) -> i64 {
    let c = v.clamp(0.0, 1.0);
    (c * 255.0).floor() as i64
}

fn main() {
    let spheres = [
        Sphere { center: Vec3 { x: 0.0, y: -100.5, z: -3.0 }, radius: 100.0, color: Vec3 { x: 0.75, y: 0.75, z: 0.72 }, reflect: 0.1 },
        Sphere { center: Vec3 { x: 0.0, y: 0.0, z: -3.0 }, radius: 0.5, color: Vec3 { x: 0.85, y: 0.25, z: 0.25 }, reflect: 0.35 },
        Sphere { center: Vec3 { x: -1.1, y: 0.0, z: -3.4 }, radius: 0.5, color: Vec3 { x: 0.2, y: 0.55, z: 0.9 }, reflect: 0.45 },
        Sphere { center: Vec3 { x: 1.1, y: 0.0, z: -2.8 }, radius: 0.5, color: Vec3 { x: 0.25, y: 0.8, z: 0.45 }, reflect: 0.25 },
        Sphere { center: Vec3 { x: -0.5, y: 0.8, z: -4.2 }, radius: 0.45, color: Vec3 { x: 0.95, y: 0.75, z: 0.2 }, reflect: 0.4 },
        Sphere { center: Vec3 { x: 0.6, y: 0.75, z: -4.0 }, radius: 0.4, color: Vec3 { x: 0.7, y: 0.35, z: 0.9 }, reflect: 0.3 },
    ];
    let light = Vec3 { x: 4.0, y: 6.0, z: 2.0 };
    let origin = Vec3 { x: 0.0, y: 0.25, z: 0.0 };
    let width = 1280;
    let height = 960;
    let aspect = width as f64 / height as f64;
    let mut sum_r = 0i64;
    let mut sum_g = 0i64;
    let mut sum_b = 0i64;

    for py in 0..height {
        let ny = 1.0 - 2.0 * (py as f64 + 0.5) / height as f64;
        for px in 0..width {
            let nx = (2.0 * (px as f64 + 0.5) / width as f64 - 1.0) * aspect;
            let dir = Vec3 { x: nx, y: ny, z: -1.8 }.unit();
            let col = shade(origin, dir, &spheres, light, 2);
            sum_r += clamp_u8(col.x);
            sum_g += clamp_u8(col.y);
            sum_b += clamp_u8(col.z);
        }
    }
    println!("{sum_r} {sum_g} {sum_b}");
}

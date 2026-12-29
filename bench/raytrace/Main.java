public class Main {
    record Vec3(double x, double y, double z) {
        Vec3 add(Vec3 o) { return new Vec3(x + o.x, y + o.y, z + o.z); }
        Vec3 sub(Vec3 o) { return new Vec3(x - o.x, y - o.y, z - o.z); }
        Vec3 scale(double s) { return new Vec3(x * s, y * s, z * s); }
        double dot(Vec3 o) { return x * o.x + y * o.y + z * o.z; }
        Vec3 unit() {
            double inv = 1.0 / Math.sqrt(dot(this));
            return scale(inv);
        }
    }

    record Sphere(Vec3 center, double radius, Vec3 color, double reflect) {}

    static double intersect(Vec3 origin, Vec3 dir, Sphere s) {
        Vec3 oc = origin.sub(s.center);
        double b = oc.dot(dir);
        double c = oc.dot(oc) - s.radius * s.radius;
        double disc = b * b - c;
        if (disc < 0.0) return -1.0;
        double t = -b - Math.sqrt(disc);
        return t > 0.001 ? t : -1.0;
    }

    static Vec3 shade(Vec3 origin, Vec3 dir, Sphere[] spheres, Vec3 light, int depth) {
        double bestT = 1000000.0;
        int bestI = -1;
        for (int i = 0; i < spheres.length; i++) {
            double t = intersect(origin, dir, spheres[i]);
            if (t > 0.0 && t < bestT) {
                bestT = t;
                bestI = i;
            }
        }
        if (bestI < 0) {
            double t = 0.5 * (dir.y + 1.0);
            return new Vec3(1.0 - 0.5 * t, 1.0 - 0.3 * t, 1.0);
        }
        Sphere s = spheres[bestI];
        Vec3 hit = origin.add(dir.scale(bestT));
        Vec3 normal = hit.sub(s.center).unit();
        Vec3 toLight = light.sub(hit).unit();

        boolean shadowed = false;
        for (Sphere sp : spheres) {
            if (intersect(hit, toLight, sp) > 0.0) {
                shadowed = true;
                break;
            }
        }
        double diff = normal.dot(toLight);
        if (shadowed || diff < 0.0) diff = 0.0;
        Vec3 local = s.color.scale(0.15 + 0.85 * diff);
        if (depth > 0 && s.reflect > 0.0) {
            Vec3 rdir = dir.sub(normal.scale(2.0 * dir.dot(normal))).unit();
            Vec3 refl = shade(hit, rdir, spheres, light, depth - 1);
            return local.scale(1.0 - s.reflect).add(refl.scale(s.reflect));
        }
        return local;
    }

    static long clampU8(double v) {
        double c = v < 0.0 ? 0.0 : (v > 1.0 ? 1.0 : v);
        return (long) Math.floor(c * 255.0);
    }

    public static void main(String[] args) {
        Sphere[] spheres = {
            new Sphere(new Vec3(0.0, -100.5, -3.0), 100.0, new Vec3(0.75, 0.75, 0.72), 0.1),
            new Sphere(new Vec3(0.0, 0.0, -3.0), 0.5, new Vec3(0.85, 0.25, 0.25), 0.35),
            new Sphere(new Vec3(-1.1, 0.0, -3.4), 0.5, new Vec3(0.2, 0.55, 0.9), 0.45),
            new Sphere(new Vec3(1.1, 0.0, -2.8), 0.5, new Vec3(0.25, 0.8, 0.45), 0.25),
            new Sphere(new Vec3(-0.5, 0.8, -4.2), 0.45, new Vec3(0.95, 0.75, 0.2), 0.4),
            new Sphere(new Vec3(0.6, 0.75, -4.0), 0.4, new Vec3(0.7, 0.35, 0.9), 0.3)
        };
        Vec3 light = new Vec3(4.0, 6.0, 2.0);
        Vec3 origin = new Vec3(0.0, 0.25, 0.0);
        int width = 1280, height = 960;
        double aspect = (double) width / (double) height;
        long sumR = 0, sumG = 0, sumB = 0;

        for (int py = 0; py < height; py++) {
            double ny = 1.0 - 2.0 * (py + 0.5) / height;
            for (int px = 0; px < width; px++) {
                double nx = (2.0 * (px + 0.5) / width - 1.0) * aspect;
                Vec3 dir = new Vec3(nx, ny, -1.8).unit();
                Vec3 col = shade(origin, dir, spheres, light, 2);
                sumR += clampU8(col.x);
                sumG += clampU8(col.y);
                sumB += clampU8(col.z);
            }
        }
        System.out.printf("%d %d %d%n", sumR, sumG, sumB);
    }
}

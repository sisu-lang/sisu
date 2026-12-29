#include <math.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>

typedef struct {
    double x, y, z;
} Vec3;

typedef struct {
    Vec3 center;
    double radius;
    Vec3 color;
    double reflect;
} Sphere;

static inline Vec3 v_add(Vec3 a, Vec3 b) { return (Vec3){a.x + b.x, a.y + b.y, a.z + b.z}; }
static inline Vec3 v_sub(Vec3 a, Vec3 b) { return (Vec3){a.x - b.x, a.y - b.y, a.z - b.z}; }
static inline Vec3 v_scale(Vec3 a, double s) { return (Vec3){a.x * s, a.y * s, a.z * s}; }
static inline double v_dot(Vec3 a, Vec3 b) { return a.x * b.x + a.y * b.y + a.z * b.z; }
static inline Vec3 v_unit(Vec3 a) {
    double inv = 1.0 / sqrt(v_dot(a, a));
    return v_scale(a, inv);
}

static double intersect(Vec3 origin, Vec3 dir, Sphere s) {
    Vec3 oc = v_sub(origin, s.center);
    double b = v_dot(oc, dir);
    double c = v_dot(oc, oc) - s.radius * s.radius;
    double disc = b * b - c;
    if (disc < 0.0) return -1.0;
    double t = -b - sqrt(disc);
    return t > 0.001 ? t : -1.0;
}

static Vec3 shade(Vec3 origin, Vec3 dir, const Sphere *spheres, int count, Vec3 light, int depth) {
    double best_t = 1000000.0;
    int best_i = -1;
    for (int i = 0; i < count; i++) {
        double t = intersect(origin, dir, spheres[i]);
        if (t > 0.0 && t < best_t) {
            best_t = t;
            best_i = i;
        }
    }
    if (best_i < 0) {
        double t = 0.5 * (dir.y + 1.0);
        return (Vec3){1.0 - 0.5 * t, 1.0 - 0.3 * t, 1.0};
    }
    Sphere s = spheres[best_i];
    Vec3 hit = v_add(origin, v_scale(dir, best_t));
    Vec3 normal = v_unit(v_sub(hit, s.center));
    Vec3 to_light = v_unit(v_sub(light, hit));

    bool shadowed = false;
    for (int i = 0; i < count; i++) {
        if (intersect(hit, to_light, spheres[i]) > 0.0) {
            shadowed = true;
            break;
        }
    }
    double diff = v_dot(normal, to_light);
    if (shadowed || diff < 0.0) diff = 0.0;
    Vec3 local = v_scale(s.color, 0.15 + 0.85 * diff);
    if (depth > 0 && s.reflect > 0.0) {
        Vec3 rdir = v_unit(v_sub(dir, v_scale(normal, 2.0 * v_dot(dir, normal))));
        Vec3 refl = shade(hit, rdir, spheres, count, light, depth - 1);
        return v_add(v_scale(local, 1.0 - s.reflect), v_scale(refl, s.reflect));
    }
    return local;
}

static int64_t clamp_u8(double v) {
    double c = v < 0.0 ? 0.0 : (v > 1.0 ? 1.0 : v);
    return (int64_t)floor(c * 255.0);
}

int main(void) {
    const Sphere spheres[6] = {
        {{0.0, -100.5, -3.0}, 100.0, {0.75, 0.75, 0.72}, 0.1},
        {{0.0, 0.0, -3.0}, 0.5, {0.85, 0.25, 0.25}, 0.35},
        {{-1.1, 0.0, -3.4}, 0.5, {0.2, 0.55, 0.9}, 0.45},
        {{1.1, 0.0, -2.8}, 0.5, {0.25, 0.8, 0.45}, 0.25},
        {{-0.5, 0.8, -4.2}, 0.45, {0.95, 0.75, 0.2}, 0.4},
        {{0.6, 0.75, -4.0}, 0.4, {0.7, 0.35, 0.9}, 0.3}
    };
    Vec3 light = {4.0, 6.0, 2.0};
    Vec3 origin = {0.0, 0.25, 0.0};
    int width = 1280, height = 960;
    double aspect = (double)width / (double)height;
    int64_t sum_r = 0, sum_g = 0, sum_b = 0;

    for (int py = 0; py < height; py++) {
        double ny = 1.0 - 2.0 * ((double)py + 0.5) / (double)height;
        for (int px = 0; px < width; px++) {
            double nx = (2.0 * ((double)px + 0.5) / (double)width - 1.0) * aspect;
            Vec3 dir = v_unit((Vec3){nx, ny, -1.8});
            Vec3 col = shade(origin, dir, spheres, 6, light, 2);
            sum_r += clamp_u8(col.x);
            sum_g += clamp_u8(col.y);
            sum_b += clamp_u8(col.z);
        }
    }
    printf("%lld %lld %lld\n", (long long)sum_r, (long long)sum_g, (long long)sum_b);
    return 0;
}

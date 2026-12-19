//! Math kernels: affine mat4 point transforms in AoS / SoA (f32) and Q16.16
//! fixed point, plus vector normalization with `sqrt` vs fast inverse sqrt.

use crate::common::Rng;

/// Row-major 4x4 matrix: p' = M * [p, 1].
pub type Mat4 = [[f32; 4]; 4];
pub type Mat4Fx = [[i32; 4]; 4];

pub const FX_ONE: f32 = 65536.0;

/// Random affine transform: rotation about a random axis, uniform scale, translation.
pub fn test_matrix(seed: u64) -> Mat4 {
    let mut r = Rng::new(seed ^ 0x51ED);
    let (ax, ay, az) = (r.range(-1.0, 1.0), r.range(-1.0, 1.0), r.range(0.1, 1.0));
    let len = (ax * ax + ay * ay + az * az).sqrt();
    let (x, y, z) = (ax / len, ay / len, az / len);
    let (s, c) = r.range(0.0, std::f32::consts::TAU).sin_cos();
    let k = r.range(0.5, 2.0);
    let t = 1.0 - c;
    [
        [
            k * (t * x * x + c),
            k * (t * x * y - s * z),
            k * (t * x * z + s * y),
            r.range(-50.0, 50.0),
        ],
        [
            k * (t * x * y + s * z),
            k * (t * y * y + c),
            k * (t * y * z - s * x),
            r.range(-50.0, 50.0),
        ],
        [
            k * (t * x * z - s * y),
            k * (t * y * z + s * x),
            k * (t * z * z + c),
            r.range(-50.0, 50.0),
        ],
        [0.0, 0.0, 0.0, 1.0],
    ]
}

pub fn gen_points(n: usize, seed: u64) -> Vec<[f32; 3]> {
    let mut r = Rng::new(seed);
    (0..n)
        .map(|_| {
            [
                r.range(-100.0, 100.0),
                r.range(-100.0, 100.0),
                r.range(-100.0, 100.0),
            ]
        })
        .collect()
}

#[inline]
pub fn transform_aos(m: &Mat4, inp: &[[f32; 3]], out: &mut [[f32; 3]]) {
    for (p, o) in inp.iter().zip(out.iter_mut()) {
        o[0] = m[0][0] * p[0] + m[0][1] * p[1] + m[0][2] * p[2] + m[0][3];
        o[1] = m[1][0] * p[0] + m[1][1] * p[1] + m[1][2] * p[2] + m[1][3];
        o[2] = m[2][0] * p[0] + m[2][1] * p[1] + m[2][2] * p[2] + m[2][3];
    }
}

/// Struct-of-arrays point buffer.
#[derive(Clone, Default)]
pub struct Soa {
    pub x: Vec<f32>,
    pub y: Vec<f32>,
    pub z: Vec<f32>,
}

impl Soa {
    pub fn from_aos(p: &[[f32; 3]]) -> Soa {
        Soa {
            x: p.iter().map(|v| v[0]).collect(),
            y: p.iter().map(|v| v[1]).collect(),
            z: p.iter().map(|v| v[2]).collect(),
        }
    }
    pub fn zeroed(n: usize) -> Soa {
        Soa {
            x: vec![0.0; n],
            y: vec![0.0; n],
            z: vec![0.0; n],
        }
    }
}

/// Single streaming pass over equal-length slices (inputs read once): bounds
/// checks are hoisted, so the loop compiles to packed SIMD multiply-adds.
#[inline]
pub fn transform_soa(m: &Mat4, i: &Soa, o: &mut Soa) {
    let n = i.x.len().min(i.y.len()).min(i.z.len());
    let (x, y, z) = (&i.x[..n], &i.y[..n], &i.z[..n]);
    let (ox, oy, oz) = (&mut o.x[..n], &mut o.y[..n], &mut o.z[..n]);
    let [r0, r1, r2, _] = *m;
    for k in 0..n {
        let (px, py, pz) = (x[k], y[k], z[k]);
        ox[k] = r0[0] * px + r0[1] * py + r0[2] * pz + r0[3];
        oy[k] = r1[0] * px + r1[1] * py + r1[2] * pz + r1[3];
        oz[k] = r2[0] * px + r2[1] * py + r2[2] * pz + r2[3];
    }
}

pub fn to_fx(v: f32) -> i32 {
    (v * FX_ONE).round() as i32
}

pub fn mat_to_fx(m: &Mat4) -> Mat4Fx {
    m.map(|row| row.map(to_fx))
}

/// Q16.16 transform (i64 intermediates, one rounding shift per output),
/// single pass over the inputs.
#[inline]
pub fn transform_fx(m: &Mat4Fx, x: &[i32], y: &[i32], z: &[i32], o: [&mut [i32]; 3]) {
    let n = x.len().min(y.len()).min(z.len());
    let (x, y, z) = (&x[..n], &y[..n], &z[..n]);
    let [ox, oy, oz] = o;
    let (ox, oy, oz) = (&mut ox[..n], &mut oy[..n], &mut oz[..n]);
    let mm = m.map(|r| r.map(|v| v as i64));
    let row = |r: &[i64; 4], px: i64, py: i64, pz: i64| -> i32 {
        (((r[0] * px + r[1] * py + r[2] * pz + (1 << 15)) >> 16) + r[3]) as i32
    };
    for k in 0..n {
        let (px, py, pz) = (x[k] as i64, y[k] as i64, z[k] as i64);
        ox[k] = row(&mm[0], px, py, pz);
        oy[k] = row(&mm[1], px, py, pz);
        oz[k] = row(&mm[2], px, py, pz);
    }
}

/// Quake-style fast inverse square root with one Newton-Raphson step.
#[inline]
pub fn fast_rsqrt(x: f32) -> f32 {
    let y = f32::from_bits(0x5F37_59DF_u32.wrapping_sub(x.to_bits() >> 1));
    y * (1.5 - 0.5 * x * y * y)
}

/// Two Newton steps: ~4.7e-6 relative error.
#[inline]
pub fn fast_rsqrt2(x: f32) -> f32 {
    let y = fast_rsqrt(x);
    y * (1.5 - 0.5 * x * y * y)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum Rsqrt {
    Sqrt,
    Fast1,
    Fast2,
}

#[inline]
fn normalize_with<F: Fn(f32) -> f32>(v: &mut Soa, inv_len: F) {
    for ((x, y), z) in v.x.iter_mut().zip(v.y.iter_mut()).zip(v.z.iter_mut()) {
        let inv = inv_len(*x * *x + *y * *y + *z * *z);
        *x *= inv;
        *y *= inv;
        *z *= inv;
    }
}

/// Normalizes every vector in place; the method is dispatched outside the loop.
pub fn normalize_soa(v: &mut Soa, how: Rsqrt) {
    match how {
        Rsqrt::Sqrt => normalize_with(v, |l2| 1.0 / l2.sqrt()),
        Rsqrt::Fast1 => normalize_with(v, fast_rsqrt),
        Rsqrt::Fast2 => normalize_with(v, fast_rsqrt2),
    }
}

/// Max relative error of an rsqrt approximation over the given inputs.
pub fn rsqrt_max_rel_err(xs: &[f32], f: fn(f32) -> f32) -> f64 {
    xs.iter()
        .map(|&x| {
            let exact = 1.0 / (x as f64).sqrt();
            ((f(x) as f64 - exact) / exact).abs()
        })
        .fold(0.0, f64::max)
}

/// f64 reference transform of one point.
pub fn transform_ref(m: &Mat4, p: [f32; 3]) -> [f64; 3] {
    let mut o = [0.0; 3];
    for (r, ov) in o.iter_mut().enumerate() {
        *ov = m[r][0] as f64 * p[0] as f64
            + m[r][1] as f64 * p[1] as f64
            + m[r][2] as f64 * p[2] as f64
            + m[r][3] as f64;
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aos_and_soa_are_bit_identical() {
        let m = test_matrix(3);
        let p = gen_points(1000, 3);
        let mut a = vec![[0.0; 3]; p.len()];
        transform_aos(&m, &p, &mut a);
        let mut o = Soa::zeroed(p.len());
        transform_soa(&m, &Soa::from_aos(&p), &mut o);
        for (i, v) in a.iter().enumerate() {
            assert_eq!(v[0].to_bits(), o.x[i].to_bits());
            assert_eq!(v[1].to_bits(), o.y[i].to_bits());
            assert_eq!(v[2].to_bits(), o.z[i].to_bits());
        }
    }

    #[test]
    fn fixed_point_error_is_bounded() {
        let m = test_matrix(4);
        let p = gen_points(500, 4);
        let (x, y, z): (Vec<i32>, Vec<i32>, Vec<i32>) = (
            p.iter().map(|v| to_fx(v[0])).collect(),
            p.iter().map(|v| to_fx(v[1])).collect(),
            p.iter().map(|v| to_fx(v[2])).collect(),
        );
        let (mut ox, mut oy, mut oz) = (vec![0; 500], vec![0; 500], vec![0; 500]);
        transform_fx(&mat_to_fx(&m), &x, &y, &z, [&mut ox, &mut oy, &mut oz]);
        for i in 0..500 {
            let r = transform_ref(&m, p[i]);
            assert!((ox[i] as f64 / 65536.0 - r[0]).abs() < 0.01);
            assert!((oz[i] as f64 / 65536.0 - r[2]).abs() < 0.01);
        }
        // identity is exact
        let id = mat_to_fx(&[
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0; 4],
        ]);
        let mut o = [vec![0; 1], vec![0; 1], vec![0; 1]];
        let [a, b, c] = &mut o;
        transform_fx(&id, &[to_fx(3.25)], &[to_fx(-7.5)], &[1], [a, b, c]);
        assert_eq!((o[0][0], o[1][0], o[2][0]), (to_fx(3.25), to_fx(-7.5), 1));
    }

    #[test]
    fn rsqrt_error_bounds() {
        let xs: Vec<f32> = (1..20000).map(|i| i as f32 * 0.37).collect();
        assert!(rsqrt_max_rel_err(&xs, fast_rsqrt) < 1.8e-3);
        assert!(rsqrt_max_rel_err(&xs, fast_rsqrt2) < 1e-5);
        let mut v = Soa::from_aos(&[[3.0, 4.0, 0.0]]);
        normalize_soa(&mut v, Rsqrt::Sqrt);
        assert_eq!((v.x[0], v.y[0]), (0.6, 0.8));
    }
}

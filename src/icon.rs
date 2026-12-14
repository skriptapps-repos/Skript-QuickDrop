// Dessin de l'icône (partagé entre build.rs et l'application) : reprend assets/logo.svg.
pub fn icon_rgba(size: u32) -> Vec<u8> {
    fn in_round(x: f32, y: f32, x0: f32, y0: f32, w: f32, h: f32, r: f32) -> bool {
        let cx = x.clamp(x0 + r, x0 + w - r);
        let cy = y.clamp(y0 + r, y0 + h - r);
        x >= x0 && x <= x0 + w && y >= y0 && y <= y0 + h && (x - cx).powi(2) + (y - cy).powi(2) <= r * r
    }
    fn near(x: f32, y: f32, a: (f32, f32), b: (f32, f32), r: f32) -> bool {
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let t = (((x - a.0) * dx + (y - a.1) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
        (x - a.0 - t * dx).powi(2) + (y - a.1 - t * dy).powi(2) <= r * r
    }
    let pixel = |x: f32, y: f32| -> [f32; 4] {
        if !in_round(x, y, 24.0, 24.0, 464.0, 464.0, 112.0) {
            return [0.0; 4];
        }
        let d2 = (x - 338.0).powi(2) + (y - 332.0).powi(2);
        if d2 <= 55.0 * 55.0 {
            if d2 > 49.0 * 49.0 {
                return [255.0, 255.0, 255.0, 255.0];
            }
            let bolt = near(x, y, (342.0, 312.0), (326.0, 334.0), 7.0)
                || near(x, y, (326.0, 334.0), (348.0, 334.0), 7.0)
                || near(x, y, (348.0, 334.0), (334.0, 355.0), 7.0);
            return if bolt { [52.0, 211.0, 153.0, 255.0] } else { [8.0, 51.0, 68.0, 255.0] };
        }
        if in_round(x, y, 118.0, 118.0, 256.0, 268.0, 34.0) {
            let arrow = near(x, y, (246.0, 296.0), (246.0, 196.0), 14.0)
                || near(x, y, (208.0, 232.0), (246.0, 194.0), 14.0)
                || near(x, y, (246.0, 194.0), (284.0, 232.0), 14.0);
            return if arrow { [2.0, 132.0, 199.0, 255.0] } else { [255.0, 255.0, 255.0, 255.0] };
        }
        let t = ((x + y - 48.0) / 928.0).clamp(0.0, 1.0);
        let (a, b, k) = if t < 0.5 {
            ([2.0, 132.0, 199.0], [6.0, 182.0, 212.0], t * 2.0)
        } else {
            ([6.0, 182.0, 212.0], [16.0, 185.0, 129.0], (t - 0.5) * 2.0)
        };
        [a[0] + (b[0] - a[0]) * k, a[1] + (b[1] - a[1]) * k, a[2] + (b[2] - a[2]) * k, 255.0]
    };
    let mut out = Vec::with_capacity((size * size * 4) as usize);
    let s = 512.0 / size as f32;
    for py in 0..size {
        for px in 0..size {
            // Anticrénelage 3x3
            let mut acc = [0.0f32; 4];
            for i in 0..9 {
                let p = pixel(
                    (px as f32 + ((i % 3) as f32 + 0.5) / 3.0) * s,
                    (py as f32 + ((i / 3) as f32 + 0.5) / 3.0) * s,
                );
                for c in 0..3 {
                    acc[c] += p[c] * p[3] / 255.0;
                }
                acc[3] += p[3];
            }
            let cov = acc[3] / 255.0;
            for c in 0..3 {
                out.push(if cov > 0.0 { (acc[c] / cov) as u8 } else { 0 });
            }
            out.push((acc[3] / 9.0) as u8);
        }
    }
    out
}

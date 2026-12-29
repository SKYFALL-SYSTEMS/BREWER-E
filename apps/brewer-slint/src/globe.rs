use std::f32::consts::{PI, TAU};

use slint::{Image, Rgba8Pixel, SharedPixelBuffer};

const MASK_W: usize = 720;
const MASK_H: usize = 360;
const WORLD_MASK: &[u8] = include_bytes!("world_mask.bin");

#[derive(Clone, Copy)]
pub struct GlobeMarker {
    pub lat: f32,
    pub lon: f32,
    pub color: [u8; 3],
    pub active: bool,
}

#[derive(Clone, Copy)]
pub struct GlobeArc {
    pub from: (f32, f32),
    pub to: (f32, f32),
    pub color: [u8; 3],
    pub active: bool,
}

#[derive(Clone, Copy)]
struct Dot {
    x: f32,
    y: f32,
    z: f32,
}

/// Pure-Rust COBE-inspired dotted 3D globe renderer with elevated geodesic route arcs,
/// origin beacon, and animated traffic pulses (zero WebGL / WebView2).
pub struct GlobeRenderer {
    dots: Vec<Dot>,
    graticule: Vec<Dot>,
    cached_size: u32,
    cached_bg: Vec<u8>,
    coast: Vec<Dot>,
    terrain: Vec<u8>,
    terrain_key: Option<(u32, u32, u32)>,
    pub phi: f32,
    pub theta: f32,
}

impl Default for GlobeRenderer {
    fn default() -> Self {
        Self::new()
    }
}

impl GlobeRenderer {
    pub fn new() -> Self {
        let dots = build_land_dots(22_000);
        let graticule = build_graticule_dots();
        Self {
            dots,
            graticule,
            cached_size: 0,
            cached_bg: Vec::new(),
            coast: build_coast(),
            terrain: Vec::new(),
            terrain_key: None,
            phi: -0.45,  // Centered over Europe / Russia by default
            theta: 0.72, // Northern hemisphere view
        }
    }

    pub fn focus(&mut self, lat_deg: f64, lon_deg: f64) {
        self.phi = -(lon_deg as f32).to_radians();
        self.theta = (lat_deg as f32).to_radians().clamp(-1.32, 1.32);
    }

    /// Smoothly frames the midpoint between the user's origin and active route servers.
    pub fn focus_points(&mut self, points: &[(f32, f32)]) {
        if points.is_empty() {
            return;
        }
        let mut sx = 0.0_f32;
        let mut sy = 0.0_f32;
        let mut sz = 0.0_f32;
        for &(lat, lon) in points {
            let (x, y, z) = latlon_to_xyz(lat, lon);
            sx += x;
            sy += y;
            sz += z;
        }
        let len = (sx * sx + sy * sy + sz * sz).sqrt();
        if len < 0.05 {
            let (lat, lon) = points[0];
            self.focus(lat as f64, lon as f64);
            return;
        }
        let lat = (sy / len).clamp(-1.0, 1.0).asin().to_degrees() as f64;
        let lon = sx.atan2(sz).to_degrees() as f64;
        self.focus(lat, lon);
    }

    pub fn rotate(&mut self, d_phi: f32, d_theta: f32) {
        self.phi = (self.phi + d_phi).rem_euclid(TAU);
        self.theta = (self.theta + d_theta).clamp(-1.32, 1.32);
    }

    pub fn reset(&mut self) {
        self.phi = -0.45;
        self.theta = 0.72;
    }

    fn ensure_bg_cache(&mut self, size: u32) {
        if self.cached_size == size && self.cached_bg.len() == (size as usize * size as usize * 4) {
            return;
        }
        let w = size as usize;
        let mut bg = vec![0u8; w * w * 4];
        let cx = (size as f32) * 0.5;
        let cy = (size as f32) * 0.5;
        let radius = (size as f32) * 0.395;
        let inv_r = 1.0 / radius;
        let orbit_r = radius * 1.13;

        for py in 0..w {
            let dy = (py as f32 + 0.5) - cy;
            for px in 0..w {
                let dx = (px as f32 + 0.5) - cx;
                let dist = (dx * dx + dy * dy).sqrt();
                let idx = (py * w + px) * 4;

                if dist <= radius {
                    let nx = dx * inv_r;
                    let ny = dy * inv_r;
                    let nz = (1.0 - nx * nx - ny * ny).max(0.0).sqrt();

                    // Soft directional lighting + atmospheric neutral Fresnel rim.
                    let light = (nx * -0.35 + ny * -0.38 + nz * 0.86).max(0.0);
                    let fresnel = (1.0 - nz).powf(2.7);
                    bg[idx] = (13.0 + light * 20.0 + fresnel * 48.0).min(255.0) as u8;
                    bg[idx + 1] = (15.0 + light * 22.0 + fresnel * 50.0).min(255.0) as u8;
                    bg[idx + 2] = (18.0 + light * 25.0 + fresnel * 54.0).min(255.0) as u8;
                    bg[idx + 3] = 255;
                } else {
                    // Ambient atmospheric halo + subtle outer orbital ring blending into #101112.
                    let edge = (dist - radius) * inv_r;
                    let glow = (-edge * 5.0).exp();
                    let ring = (-(dist - orbit_r).abs() * 1.05).exp() * 0.24;
                    bg[idx] = (16.0 + glow * 8.0 + ring * 80.0).min(255.0) as u8;
                    bg[idx + 1] = (17.0 + glow * 9.0 + ring * 84.0).min(255.0) as u8;
                    bg[idx + 2] = (18.0 + glow * 11.0 + ring * 90.0).min(255.0) as u8;
                    bg[idx + 3] = 255;
                }
            }
        }

        self.cached_size = size;
        self.cached_bg = bg;
    }

    pub fn render(
        &mut self,
        size: u32,
        origin: Option<(f32, f32)>,
        markers: &[GlobeMarker],
        arcs: &[GlobeArc],
        pulse_phase: f32,
    ) -> Image {
        let size = size.clamp(160, 640);
        self.ensure_bg_cache(size);

        let mut buf = SharedPixelBuffer::<Rgba8Pixel>::new(size, size);
        let pixels = buf.make_mut_bytes();

        let w = size as usize;
        let cx = (size as f32) * 0.5;
        let cy = (size as f32) * 0.5;
        let radius = (size as f32) * 0.395;
        let scale = (size as f32 / 360.0).clamp(0.85, 1.55);

        let (sin_p, cos_p) = self.phi.sin_cos();
        let (sin_t, cos_t) = self.theta.sin_cos();

        // The ocean, grid and coastlines only change on rotation or resize.
        let key = (size, self.phi.to_bits(), self.theta.to_bits());
        if self.terrain_key == Some(key) {
            pixels.copy_from_slice(&self.terrain);
        } else {
            pixels.copy_from_slice(&self.cached_bg);
            // 1. Subtle latitude/longitude graticule on front hemisphere.
            for d in &self.graticule {
                if let Some((sx, sy, depth)) =
                    project_surface(d.x, d.y, d.z, sin_p, cos_p, sin_t, cos_t, cx, cy, radius)
                {
                    blend_dot(
                        pixels,
                        w,
                        sx,
                        sy,
                        0.72 * scale,
                        [145, 153, 165],
                        0.32 * depth,
                    );
                }
            }

            // 2. Fibonacci-sphere land dots.
            let dot_radius = (size as f32 / 345.0).clamp(0.95, 1.8);
            for d in &self.dots {
                if let Some((sx, sy, depth)) =
                    project_surface(d.x, d.y, d.z, sin_p, cos_p, sin_t, cos_t, cx, cy, radius)
                {
                    let shade = 0.25 + 0.75 * depth;
                    let col = [
                        (129.0 * shade + 20.0) as u8,
                        (137.0 * shade + 20.0) as u8,
                        (144.0 * shade + 20.0) as u8,
                    ];
                    blend_dot(pixels, w, sx, sy, dot_radius, col, 0.85 * shade);
                }
            }

            for d in &self.coast {
                if let Some((sx, sy, depth)) =
                    project_surface(d.x, d.y, d.z, sin_p, cos_p, sin_t, cos_t, cx, cy, radius)
                {
                    blend_dot(
                        pixels,
                        w,
                        sx,
                        sy,
                        0.85 * scale,
                        [207, 211, 218],
                        0.32 + depth * 0.42,
                    );
                }
            }
            self.terrain.clear();
            self.terrain.extend_from_slice(pixels);
            self.terrain_key = Some(key);
        }
        // 3. Elevated 3D geodesic route arcs + ground trace + live moving traffic pulses.
        for arc in arcs {
            let p0 = latlon_to_xyz(arc.from.0, arc.from.1);
            let p1 = latlon_to_xyz(arc.to.0, arc.to.1);
            let dot = (p0.0 * p1.0 + p0.1 * p1.1 + p0.2 * p1.2).clamp(-0.9999, 0.9999);
            let omega = dot.acos();
            if omega < 0.008 {
                continue;
            }
            let sin_omega = omega.sin();
            if sin_omega.abs() < 1e-4 {
                continue;
            }
            let chord =
                ((p1.0 - p0.0).powi(2) + (p1.1 - p0.1).powi(2) + (p1.2 - p0.2).powi(2)).sqrt();
            let peak = 0.055 + (chord * 0.165).min(0.28);
            let steps = (omega * 68.0).clamp(36.0, 128.0) as usize;

            let p_a = pulse_phase.rem_euclid(1.0);
            let p_b = (pulse_phase + 0.5).rem_euclid(1.0);

            for i in 0..=steps {
                let t = i as f32 / steps as f32;
                let w0 = ((1.0 - t) * omega).sin() / sin_omega;
                let w1 = (t * omega).sin() / sin_omega;
                let ux = p0.0 * w0 + p1.0 * w1;
                let uy = p0.1 * w0 + p1.1 * w1;
                let uz = p0.2 * w0 + p1.2 * w1;

                // Subtle ground-projection shadow on the sphere surface for 3D depth cue.
                if i % 2 == 0
                    && let Some((gx, gy, gdepth)) =
                        project_surface(ux, uy, uz, sin_p, cos_p, sin_t, cos_t, cx, cy, radius)
                {
                    let shadow_a = if arc.active { 0.15 } else { 0.08 };
                    blend_dot(pixels, w, gx, gy, 1.3 * scale, arc.color, shadow_a * gdepth);
                }

                // Elevated orbital point (visible even when curving above the limb/horizon!).
                let alt = 1.0 + (t * PI).sin() * peak;
                if let Some((sx, sy, depth)) = project_elevated(
                    ux * alt,
                    uy * alt,
                    uz * alt,
                    sin_p,
                    cos_p,
                    sin_t,
                    cos_t,
                    cx,
                    cy,
                    radius,
                ) {
                    if arc.active {
                        // Outer soft glow + crisp luminous filament.
                        blend_dot(pixels, w, sx, sy, 3.6 * scale, arc.color, 0.16 * depth);
                        blend_dot(pixels, w, sx, sy, 1.55 * scale, arc.color, 0.72 * depth);

                        // Animated traveling data pulses from origin -> server.
                        let dist_a = cyclic_trail_dist(t, p_a);
                        let dist_b = cyclic_trail_dist(t, p_b);
                        let pulse = dist_a.max(dist_b);
                        if pulse > 0.02 {
                            let head = pulse.powf(3.0);
                            blend_dot(
                                pixels,
                                w,
                                sx,
                                sy,
                                (2.8 + head * 2.6) * scale,
                                arc.color,
                                0.45 * pulse * depth,
                            );
                            blend_dot(
                                pixels,
                                w,
                                sx,
                                sy,
                                (1.5 + head * 1.4) * scale,
                                [245, 255, 255],
                                0.92 * head * depth,
                            );
                        }
                    } else {
                        // Preview arc when disconnected: dashed translucent guide.
                        if (i / 2) % 2 == 0 {
                            blend_dot(pixels, w, sx, sy, 2.3 * scale, arc.color, 0.10 * depth);
                            blend_dot(pixels, w, sx, sy, 1.2 * scale, arc.color, 0.42 * depth);
                        }
                    }
                }
            }
        }

        // 4. User's original location beacon (warm gold/amber, distinct from VPN servers).
        if let Some((olat, olon)) = origin {
            let (x, y, z) = latlon_to_xyz(olat, olon);
            if let Some((sx, sy, depth)) =
                project_surface(x, y, z, sin_p, cos_p, sin_t, cos_t, cx, cy, radius)
            {
                let origin_col = [255, 212, 118];
                let ring_r = (5.0 + pulse_phase.rem_euclid(1.0) * 10.5) * scale;
                let ring_alpha = (1.0 - pulse_phase.rem_euclid(1.0)) * 0.42 * depth;
                blend_ring(
                    pixels,
                    w,
                    sx,
                    sy,
                    ring_r,
                    1.15 * scale,
                    origin_col,
                    ring_alpha,
                );
                blend_dot(pixels, w, sx, sy, 10.0 * scale, origin_col, 0.24 * depth);
                blend_dot(pixels, w, sx, sy, 5.2 * scale, origin_col, 0.65 * depth);
                blend_dot(pixels, w, sx, sy, 2.5 * scale, [255, 252, 238], 0.98);
            }
        }

        // 5. Glowing VPN server markers.
        for marker in markers {
            let (x, y, z) = latlon_to_xyz(marker.lat, marker.lon);
            if let Some((sx, sy, depth)) =
                project_surface(x, y, z, sin_p, cos_p, sin_t, cos_t, cx, cy, radius)
            {
                if marker.active {
                    let ring_t = (pulse_phase + 0.35).rem_euclid(1.0);
                    let ring_r = (5.5 + ring_t * 11.0) * scale;
                    let ring_alpha = (1.0 - ring_t) * 0.45 * depth;
                    blend_ring(
                        pixels,
                        w,
                        sx,
                        sy,
                        ring_r,
                        1.2 * scale,
                        marker.color,
                        ring_alpha,
                    );
                    blend_dot(pixels, w, sx, sy, 10.5 * scale, marker.color, 0.26 * depth);
                    blend_dot(pixels, w, sx, sy, 5.5 * scale, marker.color, 0.62 * depth);
                    blend_dot(pixels, w, sx, sy, 2.7 * scale, [245, 255, 255], 0.98);
                } else {
                    blend_dot(pixels, w, sx, sy, 7.2 * scale, marker.color, 0.16 * depth);
                    blend_dot(pixels, w, sx, sy, 4.0 * scale, marker.color, 0.45 * depth);
                    blend_dot(pixels, w, sx, sy, 2.0 * scale, [225, 240, 242], 0.85);
                }
            }
        }

        Image::from_rgba8(buf)
    }
}

/// Returns brightness `0.0..=1.0` for a directional comet pulse moving forward at `head` (`0..1`).
fn cyclic_trail_dist(t: f32, head: f32) -> f32 {
    let behind = (head - t).rem_euclid(1.0);
    let trail_len = 0.16;
    if behind <= trail_len {
        1.0 - (behind / trail_len)
    } else if behind >= 0.97 {
        // Tiny soft leading edge ahead of the comet head.
        1.0 - ((1.0 - behind) / 0.03)
    } else {
        0.0
    }
}

fn latlon_to_xyz(lat_deg: f32, lon_deg: f32) -> (f32, f32, f32) {
    let lat = lat_deg.to_radians();
    let lon = lon_deg.to_radians();
    let cl = lat.cos();
    (cl * lon.sin(), lat.sin(), cl * lon.cos())
}

#[allow(clippy::too_many_arguments)]
fn project_surface(
    x: f32,
    y: f32,
    z: f32,
    sin_p: f32,
    cos_p: f32,
    sin_t: f32,
    cos_t: f32,
    cx: f32,
    cy: f32,
    radius: f32,
) -> Option<(f32, f32, f32)> {
    let x1 = x * cos_p + z * sin_p;
    let z1 = -x * sin_p + z * cos_p;
    let y2 = y * cos_t - z1 * sin_t;
    let z2 = y * sin_t + z1 * cos_t;
    if z2 <= -0.02 {
        return None;
    }
    let sx = cx + x1 * radius;
    let sy = cy - y2 * radius;
    Some((sx, sy, z2.clamp(0.0, 1.0)))
}

#[allow(clippy::too_many_arguments)]
fn project_elevated(
    x: f32,
    y: f32,
    z: f32,
    sin_p: f32,
    cos_p: f32,
    sin_t: f32,
    cos_t: f32,
    cx: f32,
    cy: f32,
    radius: f32,
) -> Option<(f32, f32, f32)> {
    let x1 = x * cos_p + z * sin_p;
    let z1 = -x * sin_p + z * cos_p;
    let y2 = y * cos_t - z1 * sin_t;
    let z2 = y * sin_t + z1 * cos_t;
    // Occlude only if behind the center plane AND inside the opaque unit sphere silhouette.
    if z2 < 0.0 && (x1 * x1 + y2 * y2) < 1.004 {
        return None;
    }
    let sx = cx + x1 * radius;
    let sy = cy - y2 * radius;
    let depth = ((z2 + 0.4) / 1.45).clamp(0.22, 1.0);
    Some((sx, sy, depth))
}

#[allow(clippy::too_many_arguments)]
fn blend_ring(
    pixels: &mut [u8],
    width: usize,
    x: f32,
    y: f32,
    ring_r: f32,
    thickness: f32,
    color: [u8; 3],
    alpha: f32,
) {
    if alpha <= 0.01 {
        return;
    }
    let outer = ring_r + thickness + 1.0;
    let min_x = (x - outer).floor().max(0.0) as usize;
    let max_x = ((x + outer).ceil() as usize).min(width.saturating_sub(1));
    let min_y = (y - outer).floor().max(0.0) as usize;
    let max_y = ((y + outer).ceil() as usize).min(width.saturating_sub(1));
    for py in min_y..=max_y {
        let dy = (py as f32 + 0.5) - y;
        for px in min_x..=max_x {
            let dx = (px as f32 + 0.5) - x;
            let d = (dx * dx + dy * dy).sqrt();
            let diff = (d - ring_r).abs();
            if diff >= thickness {
                continue;
            }
            let cov = 1.0 - (diff / thickness);
            let a = (cov * cov * alpha).clamp(0.0, 1.0);
            let idx = (py * width + px) * 4;
            let inv = 1.0 - a;
            pixels[idx] = (pixels[idx] as f32 * inv + color[0] as f32 * a).min(255.0) as u8;
            pixels[idx + 1] = (pixels[idx + 1] as f32 * inv + color[1] as f32 * a).min(255.0) as u8;
            pixels[idx + 2] = (pixels[idx + 2] as f32 * inv + color[2] as f32 * a).min(255.0) as u8;
        }
    }
}

fn blend_dot(pixels: &mut [u8], width: usize, x: f32, y: f32, r: f32, color: [u8; 3], alpha: f32) {
    if alpha <= 0.005 {
        return;
    }
    let min_x = (x - r - 1.0).floor().max(0.0) as usize;
    let max_x = ((x + r + 1.0).ceil() as usize).min(width.saturating_sub(1));
    let min_y = (y - r - 1.0).floor().max(0.0) as usize;
    let max_y = ((y + r + 1.0).ceil() as usize).min(width.saturating_sub(1));
    for py in min_y..=max_y {
        let dy = (py as f32 + 0.5) - y;
        for px in min_x..=max_x {
            let dx = (px as f32 + 0.5) - x;
            let d = (dx * dx + dy * dy).sqrt();
            let cov = (1.0 - (d / r)).clamp(0.0, 1.0);
            let a = (cov * cov * alpha).clamp(0.0, 1.0);
            if a <= 0.005 {
                continue;
            }
            let idx = (py * width + px) * 4;
            let inv = 1.0 - a;
            pixels[idx] = (pixels[idx] as f32 * inv + color[0] as f32 * a).min(255.0) as u8;
            pixels[idx + 1] = (pixels[idx + 1] as f32 * inv + color[1] as f32 * a).min(255.0) as u8;
            pixels[idx + 2] = (pixels[idx + 2] as f32 * inv + color[2] as f32 * a).min(255.0) as u8;
        }
    }
}

// Natural Earth shoreline samples, stored in hundredths of a degree.
fn build_coast() -> Vec<Dot> {
    include_bytes!("coast.bin")
        .chunks_exact(4)
        .map(|p| {
            let lat = i16::from_le_bytes([p[0], p[1]]) as f32 / 100.0;
            let lon = i16::from_le_bytes([p[2], p[3]]) as f32 / 100.0;
            let (x, y, z) = latlon_to_xyz(lat, lon);
            Dot { x, y, z }
        })
        .collect()
}

fn build_graticule_dots() -> Vec<Dot> {
    let mut dots = Vec::with_capacity(600);
    for lat_step in (-75..=75).step_by(15) {
        let lat = (lat_step as f32).to_radians();
        let (s_lat, c_lat) = lat.sin_cos();
        for lon_step in 0..360 {
            let lon = (lon_step as f32).to_radians();
            dots.push(Dot {
                x: c_lat * lon.sin(),
                y: s_lat,
                z: c_lat * lon.cos(),
            });
        }
    }
    for longitude in (-180..180).step_by(15) {
        for latitude in -85..=85 {
            let (x, y, z) = latlon_to_xyz(latitude as f32, longitude as f32);
            dots.push(Dot { x, y, z });
        }
    }
    dots
}

fn build_land_dots(samples: usize) -> Vec<Dot> {
    let golden = PI * (3.0 - 5.0_f32.sqrt());
    let mut dots = Vec::with_capacity(samples / 3);
    for i in 0..samples {
        let y = 1.0 - (i as f32 / (samples - 1) as f32) * 2.0;
        let r = (1.0 - y * y).max(0.0).sqrt();
        let angle = golden * i as f32;
        let x = angle.cos() * r;
        let z = angle.sin() * r;
        let lat = y.asin().to_degrees();
        let lon = x.atan2(z).to_degrees();
        if is_land(lat, lon) {
            dots.push(Dot { x, y, z });
        }
    }
    dots
}

fn is_land(lat_deg: f32, lon_deg: f32) -> bool {
    let px = (((lon_deg + 180.0) * 2.0).floor() as isize).clamp(0, (MASK_W - 1) as isize) as usize;
    let py = (((90.0 - lat_deg) * 2.0).floor() as isize).clamp(0, (MASK_H - 1) as isize) as usize;
    let idx = py * MASK_W + px;
    let byte = idx >> 3;
    let bit = idx & 7;
    WORLD_MASK.get(byte).is_some_and(|b| (b & (1 << bit)) != 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn offline_geography() {
        assert_eq!(WORLD_MASK.len() * 8, MASK_W * MASK_H);
        assert!(is_land(48.85, 2.35));
        assert!(!is_land(0.0, -30.0));
        assert!(build_coast().len() > 10_000);
    }

    #[test]
    fn orientation_invalidates_only_the_terrain_layer() {
        let mut globe = GlobeRenderer::new();
        let _ = globe.render(240, None, &[], &[], 0.0);
        let before = globe.terrain.clone();
        let _ = globe.render(240, Some((52.0, 10.0)), &[], &[], 0.5);
        assert_eq!(globe.terrain, before);
        globe.rotate(0.4, 0.1);
        let _ = globe.render(240, None, &[], &[], 0.5);
        assert_ne!(globe.terrain, before);
    }
}

use super::*;

// ------------------------------------------------------------------ 流光光晕 (Halo)

const HALO_CELL_DP: f32 = 7.0;

struct HaloCache {
    gw: usize,
    gh: usize,
    sw_lut: i32,
    s_lut: f32,
    pad_lut: usize,
    reach_lut: usize,
    dot_grid: Vec<[f32; 2]>,
    l1_u64: Vec<u64>,
    row_mix: Vec<u64>,
    w_lut: Vec<(u16, u16)>,
    dot_x_cell: Vec<i32>,
    dot_spacing_px: usize,
    dot_size_px: usize,
    full_runs: Vec<(u16, u16, u16)>,
    left_runs: Vec<(u16, u16, u16)>,
    right_runs: Vec<(u16, u16, u16)>,
}

fn build_gx_runs(gx_of_px: &[u16], x_lo: usize, x_hi: usize, out: &mut Vec<(u16, u16, u16)>) {
    out.clear();
    if x_lo >= x_hi {
        return;
    }
    let mut cur = gx_of_px[x_lo];
    let mut start = x_lo;
    for (px, &g) in gx_of_px.iter().enumerate().take(x_hi).skip(x_lo + 1) {
        if g != cur {
            out.push((cur, start as u16, px as u16));
            cur = g;
            start = px;
        }
    }
    out.push((cur, start as u16, x_hi as u16));
}

impl HaloCache {
    fn prepare(&mut self, gw: usize, gh: usize, sw: usize, pad_c: usize, reach_u: usize, s: f32) {
        let need = gw * gh;
        if self.gw != gw || self.gh != gh || self.dot_grid.len() != need {
            self.gw = gw;
            self.gh = gh;
            self.dot_grid.resize(need, [0.0; 2]);
            self.l1_u64.resize(need, 0);
            self.row_mix.resize(gw, 0);
        }
        unsafe {
            std::ptr::write_bytes(self.dot_grid.as_mut_ptr(), 0, need);
            std::ptr::write_bytes(self.l1_u64.as_mut_ptr(), 0, need);
        }
        if self.sw_lut != sw as i32
            || (self.s_lut - s).abs() > 1e-4
            || self.pad_lut != pad_c
            || self.reach_lut != reach_u
            || self.w_lut.len() != sw
        {
            self.sw_lut = sw as i32;
            self.s_lut = s;
            self.pad_lut = pad_c;
            self.reach_lut = reach_u;
            let inv_cell = 1.0 / (HALO_CELL_DP * s);
            let pad_f = pad_c as f32 - 0.5;
            let max_gx = (gw.saturating_sub(2)) as f32;
            self.w_lut.clear();
            self.w_lut.reserve(sw);
            let mut gx_of_px = Vec::with_capacity(sw);
            for px in 0..sw {
                let gxf = (px as f32 * inv_cell + pad_f).clamp(0.0, max_gx);
                let gx0 = gxf as usize;
                let fx = gxf - gx0 as f32;
                let w1 = (fx * 64.0 + 0.5) as u16;
                let w0 = 64 - w1;
                self.w_lut.push((w0, w1));
                gx_of_px.push(gx0 as u16);
            }
            let spacing_px = (8.0 * s).round().max(4.0) as usize;
            let dot_px = (2.0 * s).round().max(1.0) as usize;
            self.dot_spacing_px = spacing_px;
            self.dot_size_px = dot_px;
            self.dot_x_cell.clear();
            self.dot_x_cell.reserve(sw);
            for px in 0..sw {
                if (px % spacing_px) < dot_px {
                    self.dot_x_cell.push((px / spacing_px) as i32);
                } else {
                    self.dot_x_cell.push(-1);
                }
            }
            build_gx_runs(&gx_of_px, 0, sw, &mut self.full_runs);
            build_gx_runs(&gx_of_px, 0, reach_u, &mut self.left_runs);
            build_gx_runs(
                &gx_of_px,
                sw.saturating_sub(reach_u),
                sw,
                &mut self.right_runs,
            );
        }
    }
}

thread_local! {
    static HALO_CACHE: std::cell::RefCell<Option<HaloCache>> =
        const { std::cell::RefCell::new(None) };
}

pub(super) fn halo_reach_dp(cfg: &GlowConfig) -> f32 {
    (1.15 * cfg.peak_thickness + 1.65 * cfg.blur_radius + 2.0 * HALO_CELL_DP).clamp(48.0, 260.0)
}

pub(super) fn halo_reach_px_cfg(cfg: &GlowConfig, sw: i32, sh: i32, s: f32) -> i32 {
    let s = s.max(0.5);
    let reach_dp = halo_reach_dp(cfg);
    ((reach_dp * s).ceil() as i32).min(sw / 2).min(sh / 2).max(0)
}

pub(super) fn halo_clock_secs() -> f64 {
    use std::sync::LazyLock;
    use std::time::Instant;
    static START: LazyLock<Instant> = LazyLock::new(Instant::now);
    START.elapsed().as_secs_f64()
}

#[inline]
fn lerp3(a: (f32, f32, f32), b: (f32, f32, f32), t: f32) -> (f32, f32, f32) {
    let t = t.clamp(0.0, 1.0);
    (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t, a.2 + (b.2 - a.2) * t)
}

#[inline]
pub(super) fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[inline]
fn hash2i(ix: i32, iy: i32) -> f32 {
    let mut h = (ix as u32).wrapping_mul(374_761_393)
        ^ (iy as u32).wrapping_mul(668_265_263);
    h = (h ^ (h >> 13)).wrapping_mul(1_274_126_177);
    ((h ^ (h >> 16)) & 0x00FF_FFFF) as f32 * (1.0 / 16_777_215.0)
}

#[inline]
fn vnoise2(x: f32, y: f32) -> f32 {
    let ix = x.floor() as i32;
    let iy = y.floor() as i32;
    let fx = x - ix as f32;
    let fy = y - iy as f32;
    let ux = fx * fx * (3.0 - 2.0 * fx);
    let uy = fy * fy * (3.0 - 2.0 * fy);
    let a = hash2i(ix, iy);
    let b = hash2i(ix + 1, iy);
    let c = hash2i(ix, iy + 1);
    let d = hash2i(ix + 1, iy + 1);
    let ab = a + (b - a) * ux;
    let cd = c + (d - c) * ux;
    ab + (cd - ab) * uy
}

/// 多倍频旋转 FBM 噪声（旋转八度消除轴向晶格感，保留烟雾卷曲轮廓）。
fn fbm_smoke(mut x: f32, mut y: f32, octaves: usize) -> f32 {
    let mut v = 0.0f32;
    let mut amp = 0.5f32;
    let mut total = 0.0f32;
    for _ in 0..octaves {
        v += amp * vnoise2(x, y);
        total += amp;
        let nx = (0.8 * x - 0.6 * y) * 2.02 + 11.3;
        let ny = (0.6 * x + 0.8 * y) * 2.02 + 7.7;
        x = nx;
        y = ny;
        amp *= 0.5;
    }
    v / total
}

/// 在整屏 DIB (`bits`, 32bpp premultiplied BGRA) 里绘制三层烟雾缭绕流光（域扭曲 FBM 烟雾 + 微点阵 + 高光细线）。
pub(super) unsafe fn paint_halo_with_cfg(
    bits: *mut u8,
    sw: i32,
    sh: i32,
    level: f32,
    cfg: &GlowConfig,
    s: f32,
) {
    paint_halo_with_time_cfg(bits, sw, sh, level, halo_clock_secs(), cfg, s);
}

#[cfg(test)]
pub(super) unsafe fn paint_halo_with_time(bits: *mut u8, sw: i32, sh: i32, level: f32, raw_secs: f64) {
    paint_halo_with_time_cfg(bits, sw, sh, level, raw_secs, &halo_config(), scale().max(0.5));
}

pub(super) unsafe fn paint_halo_with_time_cfg(
    bits: *mut u8,
    sw: i32,
    sh: i32,
    level: f32,
    raw_secs: f64,
    cfg: &GlowConfig,
    s: f32,
) {
    if level <= 0.002 || sw <= 0 || sh <= 0 || bits.is_null() {
        return;
    }
    let s = s.max(0.5);
    let tint = halo_tint();
    let pal = tint.palette();
    let (_, hi_col, _) = pal;
    let eff_opacity = (cfg.opacity * level).clamp(0.0, 1.0);
    if eff_opacity <= 0.002 {
        return;
    }

    let reach_px = halo_reach_px_cfg(cfg, sw, sh, s);
    if reach_px <= 0 {
        return;
    }

    let dw = sw as f32 / s;
    let dh = sh as f32 / s;
    if dw <= 1.0 || dh <= 1.0 {
        return;
    }

    // 用 f64 取模避免长时间运行后 f32 相位丢失精度；采用闭合圆周涡旋 + 沿四边循环滚动烟波（杜绝单向西北飘移）
    let t_s = raw_secs * cfg.flow_speed as f64;
    let t_f = (t_s.rem_euclid(std::f64::consts::TAU * 120.0)) as f32;
    let orbit_ax = (t_f * 0.65).cos() * 0.78;
    let orbit_ay = (t_f * 0.65).sin() * 0.78;
    let orbit_bx = (t_f * 0.48 + 1.8).sin() * 0.64;
    let orbit_by = (t_f * 0.54 + 0.7).cos() * 0.64;
    let ph_cw = t_f * 1.75;
    let ph_ccw = t_f * 1.20;
    let ph_rad = t_f * 2.50;
    let ph_conic = ((t_s * 0.5).rem_euclid(std::f64::consts::TAU)) as f32;

    let pad_c = 2usize;
    let reach_dp = halo_reach_dp(cfg);
    let reach_c = (reach_dp / HALO_CELL_DP).ceil() as usize + 2;
    let band = pad_c + reach_c;

    let cw = (dw / HALO_CELL_DP).ceil() as usize;
    let ch = (dh / HALO_CELL_DP).ceil() as usize;
    let gw = cw + 2 * pad_c;
    let gh = ch + 2 * pad_c;
    let sw_u = sw as usize;
    let sh_u = sh as usize;
    let reach_u = (reach_px as usize).min(sw_u / 2).min(sh_u / 2);

    // 烟雾 3 色阶：暗谷深蓝 → 主体电光蓝 → 烟丝亮芯（保持高饱和冰青，浅深色桌面都不发白灰）
    let c_deep = pal.2;
    let c_mid = pal.0;
    let c_bright = lerp3(pal.1, (0.75, 0.94, 1.0), 0.28);
    let dot_col = lerp3(hi_col, (0.90, 0.97, 1.0), 0.55);
    let dot_rgb_soft = (
        (dot_col.0 * 255.0 + 0.5) as u32,
        (dot_col.1 * 255.0 + 0.5) as u32,
        (dot_col.2 * 255.0 + 0.5) as u32,
    );
    let aspect = (dw / dh).max(0.5);
    let noise_scale = 5.0f32;
    let dyn_mix = cfg.dynamics.clamp(0.0, 1.0);
    let valley_ratio = (cfg.valley_thickness / reach_dp).clamp(0.06, 0.40);
    let peak_ratio = (cfg.peak_thickness / 33.0).clamp(0.55, 1.65);
    let half_dw = dw * 0.5;
    let half_dh = dh * 0.5;

    HALO_CACHE.with(|slot| {
        let mut guard = slot.borrow_mut();
        let cache = guard.get_or_insert_with(|| HaloCache {
            gw: 0,
            gh: 0,
            sw_lut: 0,
            s_lut: 0.0,
            pad_lut: 0,
            reach_lut: 0,
            dot_grid: Vec::new(),
            l1_u64: Vec::new(),
            row_mix: Vec::new(),
            w_lut: Vec::new(),
            dot_x_cell: Vec::new(),
            dot_spacing_px: 8,
            dot_size_px: 2,
            full_runs: Vec::new(),
            left_runs: Vec::new(),
            right_runs: Vec::new(),
        });
        cache.prepare(gw, gh, sw_u, pad_c, reach_u, s);

        // 1. 粗网格计算域扭曲 FBM 烟雾（仅扫边框 band，跳过屏中 ~80% 空白）
        let bx_m = band.min(gw);
        let by_m = band.min(gh);
        let full_m = 2 * bx_m >= gw;
        let inv_dw = 1.0 / dw;
        let inv_dh = 1.0 / dh;
        for gy in 0..gh {
            let y = (gy as f32 - pad_c as f32 + 0.5) * HALO_CELL_DP;
            let y_clamped = y.clamp(0.0, dh);
            let my = y_clamped.min(dh - y_clamped);
            let dy_c = y_clamped - half_dh;
            let full_row = full_m || gy < by_m || gy >= gh.saturating_sub(by_m);
            let row_start = gy * gw;

            let eval_cell = |gx: usize, dot_grid: &mut [[f32; 2]], l1_u64: &mut [u64]| {
                let x = (gx as f32 - pad_c as f32 + 0.5) * HALO_CELL_DP;
                let x_clamped = x.clamp(0.0, dw);
                let mx = x_clamped.min(dw - x_clamped);
                if mx >= reach_dp && my >= reach_dp {
                    return;
                }
                let d_edge = if mx < reach_dp && my < reach_dp {
                    let rx = reach_dp - mx;
                    let ry = reach_dp - my;
                    (reach_dp - (rx * rx + ry * ry).sqrt()).max(0.0)
                } else {
                    mx.min(my)
                };
                if d_edge >= reach_dp {
                    return;
                }
                let corner_boost = ((1.0 - (mx / reach_dp).clamp(0.0, 1.0))
                    * (1.0 - (my / reach_dp).clamp(0.0, 1.0)))
                .sqrt()
                    * 0.25;

                // 闭合圆周涡旋 + 绕四边顺/逆时针循环滚动烟波 + 径向呼吸波
                let ang = dy_c.atan2(x_clamped - half_dw);
                let px = x_clamped * inv_dw * noise_scale * aspect + orbit_ax;
                let py = y_clamped * inv_dh * noise_scale + orbit_ay;
                let qx = fbm_smoke(px, py, 2) - 0.5;
                let qy = fbm_smoke(px + 5.2, py + 1.3, 2) - 0.5;
                let n_warp = fbm_smoke(px + qx * 1.85 + orbit_bx, py + qy * 1.85 + orbit_by, 3);
                let n_wisp = fbm_smoke(
                    px * 2.20 - qx * 0.95 - orbit_bx * 1.1,
                    py * 2.20 - qy * 0.95 - orbit_by * 1.1,
                    2,
                );
                let w_cw = 0.5 + 0.5 * (ang * 3.0 - ph_cw + n_warp * 3.2).sin();
                let w_ccw = 0.5 + 0.5 * (ang * 2.0 + ph_ccw - n_wisp * 2.4).sin();
                let w_rad = 0.5 + 0.5 * (d_edge * 0.068 - ph_rad + ang).sin();
                let wave_mod = 0.48 + 0.32 * w_cw + 0.20 * w_ccw;
                let smoke_raw = (n_warp * 0.62 + n_wisp * 0.24 + w_rad * 0.14) * (0.72 + 0.42 * wave_mod);
                let t_smoke = ((smoke_raw - 0.44) * (1.95 + 0.95 * dyn_mix) + 0.50).clamp(0.0, 1.0);

                let local_reach = reach_dp
                    * (valley_ratio + (0.54 * peak_ratio - valley_ratio) * (0.24 + 0.76 * t_smoke))
                    * (1.0 + corner_boost);
                let norm_d = (d_edge / local_reach.max(6.0)).clamp(0.0, 4.0);
                let env_mist = (-norm_d.powf(1.45)).exp();
                let env_plume = (-(d_edge / (local_reach * 0.42).max(4.0)).powf(1.25)).exp()
                    * smoothstep(0.30, 0.88, t_smoke);
                let hard_cut = smoothstep(reach_dp, reach_dp * 0.64, d_edge);
                let a_smoke = ((env_mist * (0.18 + 0.44 * t_smoke) + env_plume * 0.42) * hard_cut * eff_opacity)
                    .clamp(0.0, 0.84);

                if a_smoke > 0.002 {
                    let col = if tint == HaloTint::Rainbow {
                        let h = (ang / std::f32::consts::TAU - ph_conic / std::f32::consts::TAU + t_smoke * 0.16).rem_euclid(1.0);
                        let base = hue_to_rgb(h);
                        lerp3(base, (0.90, 0.97, 1.0), env_plume * 0.48)
                    } else if tint == HaloTint::Cyberpunk {
                        // 赛博霓虹：电光青 ↔ 紫外紫 ↔ 热品红 沿四边巡游碰撞，亮芯注入冰青白光
                        let wave = 0.5 + 0.5 * (ang * 2.0 - ph_conic * 1.4 + n_warp * 2.6).sin();
                        let neon = if wave < 0.45 {
                            lerp3(c_deep, c_mid, wave / 0.45)
                        } else {
                            lerp3(c_mid, hi_col, (wave - 0.45) / 0.55)
                        };
                        lerp3(neon, (0.72, 0.98, 1.0), env_plume * 0.45)
                    } else {
                        let ct = (t_smoke * 0.56 + env_plume * 0.52).clamp(0.0, 1.0);
                        if ct < 0.5 {
                            lerp3(c_deep, c_mid, ct * 2.0)
                        } else {
                            lerp3(c_mid, c_bright, (ct - 0.5) * 2.0)
                        }
                    };
                    let a_q = (a_smoke * 1020.0 + 0.5) as u64;
                    let r_q = ((col.0 * a_smoke * 1020.0 + 0.5) as u64).min(a_q);
                    let g_q = ((col.1 * a_smoke * 1020.0 + 0.5) as u64).min(a_q);
                    let b_q = ((col.2 * a_smoke * 1020.0 + 0.5) as u64).min(a_q);
                    l1_u64[row_start + gx] = (a_q << 48) | (r_q << 32) | (g_q << 16) | b_q;
                } else {
                    l1_u64[row_start + gx] = 0;
                }
                let dot_edge = smoothstep(reach_dp * 0.78, 0.0, d_edge) * (0.60 + 0.40 * corner_boost * 4.0);
                dot_grid[row_start + gx] = [t_smoke, dot_edge.clamp(0.0, 1.0)];
            };

            if full_row {
                for gx in 0..gw {
                    eval_cell(gx, &mut cache.dot_grid, &mut cache.l1_u64);
                }
            } else {
                for gx in 0..bx_m {
                    eval_cell(gx, &mut cache.dot_grid, &mut cache.l1_u64);
                }
                for gx in (gw - bx_m)..gw {
                    eval_cell(gx, &mut cache.dot_grid, &mut cache.l1_u64);
                }
            }
        }

        // 3. 纯整型 SWAR 垂直混合 + gx 块双线性上采样直写 DIB（零像素级零区分支）
        let inv_cell = 1.0 / (HALO_CELL_DP * s);
        let pad_f = pad_c as f32 - 0.5;
        let max_gy = (gh - 2) as f32;
        let bx_mix = cache
            .left_runs
            .last()
            .map(|r| (r.0 as usize + 2).min(gw))
            .unwrap_or(0);
        let x_right_gx_lo = cache
            .right_runs
            .first()
            .map(|r| (r.0 as usize).min(gw.saturating_sub(2)))
            .unwrap_or(0);
        let l1_u64 = &cache.l1_u64;
        let dot_grid = &cache.dot_grid;
        let w_lut = &cache.w_lut;
        let dot_x_cell = &cache.dot_x_cell;
        let spacing_px = cache.dot_spacing_px.max(4);
        let dot_px = cache.dot_size_px.max(1);
        let full_runs = &cache.full_runs;
        let left_runs = &cache.left_runs;
        let right_runs = &cache.right_runs;
        let mix = &mut cache.row_mix;

        let paint_row_runs = |py: usize, runs: &[(u16, u16, u16)], is_full: bool, mix: &mut [u64]| {
            let gyf = (py as f32 * inv_cell + pad_f).clamp(0.0, max_gy);
            let gy0 = gyf as usize;
            let fy = gyf - gy0 as f32;
            let wy1 = (fy * 64.0 + 0.5) as u64;
            let wy0 = 64 - wy1;
            let r0 = &l1_u64[gy0 * gw..(gy0 + 1) * gw];
            let r1 = &l1_u64[(gy0 + 1) * gw..(gy0 + 2) * gw];
            let mix_range = |m: &mut [u64], lo: usize, hi: usize| {
                for gx in lo..hi {
                    let c0 = *r0.get_unchecked(gx);
                    let c1 = *r1.get_unchecked(gx);
                    let v = (c0
                        .wrapping_mul(wy0)
                        .wrapping_add(c1.wrapping_mul(wy1))
                        .wrapping_add(0x0020_0020_0020_0020)
                        >> 6)
                        & 0x03FF_03FF_03FF_03FF;
                    *m.get_unchecked_mut(gx) = v;
                }
            };
            if is_full {
                mix_range(mix, 0, gw);
            } else {
                mix_range(mix, 0, bx_mix);
                mix_range(mix, x_right_gx_lo, gw);
            }

            let row_ptr = (bits.add(py * sw_u * 4)) as *mut u32;
            for &(gx, px0, px1) in runs {
                let c0 = *mix.get_unchecked(gx as usize);
                let c1 = *mix.get_unchecked(gx as usize + 1);
                if (c0 | c1) == 0 {
                    continue;
                }
                for px in (px0 as usize)..(px1 as usize) {
                    let (w0, w1) = *w_lut.get_unchecked(px);
                    let sum = c0
                        .wrapping_mul(w0 as u64)
                        .wrapping_add(c1.wrapping_mul(w1 as u64))
                        .wrapping_add(0x0080_0080_0080_0080);
                    let x = (sum >> 8) & 0x00FF_00FF_00FF_00FF;
                    let lo = x | (x >> 8);
                    *row_ptr.add(px) = ((lo & 0xFFFF) | ((lo >> 16) & 0xFFFF_0000)) as u32;
                }
            }

            // 2. 纯整型定点叠加微点阵（仅命中点阵行 ~25% 且仅命中 dot_x_cell 列，零逐像素浮点转换）
            if (py % spacing_px) < dot_px {
                let cell_y = (py / spacing_px) as i32;
                let dot_row = &dot_grid[gy0 * gw..(gy0 + 1) * gw];
                for &(gx, px0, px1) in runs {
                    let [t_smoke, dot_edge] = *dot_row.get_unchecked(gx as usize);
                    if dot_edge <= 0.01 || t_smoke <= 0.24 {
                        continue;
                    }
                    let a_soft = smoothstep(0.24, 0.78, t_smoke) * dot_edge * 0.28 * eff_opacity;
                    let da_soft = (a_soft * 255.0 + 0.5) as u32;
                    if da_soft == 0 {
                        continue;
                    }
                    let da_spark = ((a_soft.max(dot_edge * 0.56 * eff_opacity)).clamp(0.0, 0.88) * 255.0 + 0.5) as u32;
                    for px in (px0 as usize)..(px1 as usize) {
                        let cell_x = *dot_x_cell.get_unchecked(px);
                        if cell_x < 0 {
                            continue;
                        }
                        let spark = t_smoke > 0.60
                            && hash2i(cell_x + 17, cell_y + 31) < (t_smoke - 0.55) * 0.85;
                        let da = if spark { da_spark } else { da_soft };
                        let (dr, dg, db) = if spark { (240, 252, 255) } else { dot_rgb_soft };
                        let inv_da = 255 - da;
                        let p = (row_ptr.add(px)) as *mut u8;
                        let b0 = *p as u32;
                        let g0 = *p.add(1) as u32;
                        let r0 = *p.add(2) as u32;
                        let a0 = *p.add(3) as u32;
                        let a_out = (da + ((a0 * inv_da + 127) / 255)).min(255);
                        *p = (((db * da + b0 * inv_da + 127) / 255).min(a_out)) as u8;
                        *p.add(1) = (((dg * da + g0 * inv_da + 127) / 255).min(a_out)) as u8;
                        *p.add(2) = (((dr * da + r0 * inv_da + 127) / 255).min(a_out)) as u8;
                        *p.add(3) = a_out as u8;
                    }
                }
            }
        };

        if 2 * reach_u >= sh_u {
            for py in 0..sh_u {
                paint_row_runs(py, full_runs, true, mix);
            }
        } else {
            for py in 0..reach_u {
                paint_row_runs(py, full_runs, true, mix);
            }
            for py in (sh_u - reach_u)..sh_u {
                paint_row_runs(py, full_runs, true, mix);
            }
            if 2 * reach_u >= sw_u {
                for py in reach_u..(sh_u - reach_u) {
                    paint_row_runs(py, full_runs, true, mix);
                }
            } else {
                for py in reach_u..(sh_u - reach_u) {
                    paint_row_runs(py, left_runs, false, mix);
                    paint_row_runs(py, right_runs, false, mix);
                }
            }
        }

        // 4. 贴边 1.5dp 柔高光线单独后叠加（仅 ~1% 边框像素，不拖慢主采样循环）
        let rim_alpha_base = eff_opacity * cfg.rim_opacity;
        if rim_alpha_base > 0.002 {
            let rim_px = ((1.5 * s).ceil() as usize).min(sw_u / 2).min(sh_u / 2);
            let inv_255 = 1.0 / 255.0;
            let blend_rim_px = |py: usize, px: usize| {
                let dy_edge = (py as f32).min((sh_u - 1 - py) as f32) / s;
                let dx_edge = (px as f32).min((sw_u - 1 - px) as f32) / s;
                let d_edge = dy_edge.min(dx_edge);
                if d_edge >= 1.5 {
                    return;
                }
                let ra = rim_alpha_base * (1.5 - d_edge).min(1.0);
                let (rh, gh_c, bh) = if tint == HaloTint::Rainbow {
                    hue_to_rgb((px as f32 / sw_u.max(1) as f32 - ph_conic / std::f32::consts::TAU).rem_euclid(1.0))
                } else {
                    hi_col
                };
                let rr = rh * ra;
                let rg = gh_c * ra;
                let rb = bh * ra;
                let p = bits.add((py * sw_u + px) * 4);
                let b0 = *p as f32 * inv_255;
                let g0 = *p.add(1) as f32 * inv_255;
                let r0 = *p.add(2) as f32 * inv_255;
                let a0 = *p.add(3) as f32 * inv_255;
                let a = a0 + ra - a0 * ra;
                let a_u8 = (a.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                if a_u8 == 0 {
                    return;
                }
                let b_u8 = (((b0 + rb - b0 * rb).clamp(0.0, 1.0) * 255.0 + 0.5) as u8).min(a_u8);
                let g_u8 = (((g0 + rg - g0 * rg).clamp(0.0, 1.0) * 255.0 + 0.5) as u8).min(a_u8);
                let r_u8 = (((r0 + rr - r0 * rr).clamp(0.0, 1.0) * 255.0 + 0.5) as u8).min(a_u8);
                *p = b_u8;
                *p.add(1) = g_u8;
                *p.add(2) = r_u8;
                *p.add(3) = a_u8;
            };
            for py in 0..rim_px {
                for px in 0..sw_u {
                    blend_rim_px(py, px);
                }
            }
            for py in (sh_u - rim_px)..sh_u {
                for px in 0..sw_u {
                    blend_rim_px(py, px);
                }
            }
            for py in rim_px..(sh_u - rim_px) {
                for px in 0..rim_px {
                    blend_rim_px(py, px);
                }
                for px in (sw_u - rim_px)..sw_u {
                    blend_rim_px(py, px);
                }
            }
        }
    });
}


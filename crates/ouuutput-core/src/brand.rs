//! ouuut 官方品牌标记（方案 D：和色六景 6 扇区拼接手绘 O）。
//!
//! **唯一真相源**：源自 `F:/capabilities/ouuut-brand/logo/ouuut-mark-square.svg`
//! （viewBox `0 0 64 64`，0.86 安全留边，深浅主题双色板）。
//! 系统托盘图标（`tray.rs`）、托盘浮窗顶栏（`tray_menu.rs`）、新手引导窗口与任务栏图标
//! （`onboarding.rs`）以及 `tools/make_icon.py` 生成的 `assets/ouuutput.ico` 全部共用本模块，
//! 保证整套产品从桌面快捷方式、任务栏到界面内标完全一致。

#![cfg(windows)]

use std::ptr;
use std::sync::Mutex;

type D2dMarkCache = Vec<((u32, bool), Vec<u8>)>;
static D2D_MARK_CACHE: Mutex<D2dMarkCache> = Mutex::new(Vec::new());
/// 深色背景色板（深色任务栏 / 深色 Fluent 面板），来自 `ouuut-mark-square.svg` dark media。
/// 顺序：青磁 w1 / 琥珀 w2 / 朱红 w3 / 群青 w4 / 抹茶 w5 / 紫藤 w6（RGB）。
pub const COLORS_DARK: [(u8, u8, u8); 6] = [
    (0x3F, 0xBF, 0xA9),
    (0xE2, 0xA7, 0x3B),
    (0xEE, 0x77, 0x66),
    (0x6F, 0xA3, 0xE0),
    (0x95, 0xBA, 0x47),
    (0xC6, 0x90, 0xCF),
];

/// 浅色背景色板（浅色任务栏 / 浅色面板），来自 `ouuut-mark-square.svg` light 默认。
pub const COLORS_LIGHT: [(u8, u8, u8); 6] = [
    (0x0C, 0x8B, 0x7A),
    (0xA7, 0x71, 0x09),
    (0xCD, 0x55, 0x45),
    (0x3F, 0x7D, 0xCA),
    (0x67, 0x86, 0x18),
    (0xA1, 0x65, 0xAE),
];

/// 手绘 O 轮廓多边形（64×64 坐标系，由 `ouuut-mark-square.svg` 的三次贝塞尔路径精确细分而来）。
pub const MARK_64: [(f32, f32); 237] = [
    (26.71, 4.48), (25.74, 5.03), (24.79, 5.64), (23.70, 6.46), (22.64, 7.33), (21.61, 8.23),
    (20.94, 8.90), (20.32, 9.62), (19.70, 10.33), (19.15, 11.02), (18.41, 12.06), (17.71, 13.14),
    (17.05, 14.24), (16.45, 15.38), (15.92, 16.55), (15.45, 17.74), (15.07, 18.96), (14.72, 20.26),
    (14.41, 21.58), (14.17, 22.91), (14.00, 24.25), (13.93, 25.59), (13.91, 26.57), (13.91, 27.55),
    (13.99, 28.82), (14.12, 30.08), (14.31, 31.34), (14.57, 32.59), (14.76, 33.39), (15.00, 34.19),
    (15.31, 35.17), (15.63, 36.14), (16.14, 37.36), (16.71, 38.56), (17.35, 39.72), (18.06, 40.84),
    (18.84, 41.92), (19.68, 42.93), (20.61, 43.89), (21.71, 44.87), (22.88, 45.78), (24.10, 46.60),
    (25.39, 47.32), (26.72, 47.95), (28.10, 48.48), (29.51, 48.90), (30.96, 49.20), (32.22, 49.39),
    (33.49, 49.52), (34.76, 49.59), (36.03, 49.57), (37.01, 49.53), (37.98, 49.47), (39.19, 49.30),
    (40.39, 49.06), (41.58, 48.76), (42.74, 48.40), (43.29, 48.19), (44.19, 47.82), (45.05, 47.37),
    (45.64, 47.02), (46.21, 46.65), (47.06, 45.94), (47.85, 45.16), (48.50, 44.26), (48.89, 43.58),
    (49.25, 42.89), (49.65, 41.74), (49.96, 40.56), (50.13, 39.45), (50.21, 38.33), (50.24, 37.02),
    (50.18, 35.71), (50.03, 34.40), (49.83, 33.10), (49.59, 31.82), (49.32, 30.63), (48.99, 29.45),
    (48.61, 28.29), (48.20, 27.15), (47.99, 26.60), (47.75, 26.06), (47.30, 25.16), (46.86, 24.26),
    (46.36, 23.38), (45.62, 22.27), (44.83, 21.20), (43.99, 20.16), (43.21, 19.35), (42.36, 18.60),
    (40.85, 17.47), (39.20, 16.58), (37.44, 15.93), (35.62, 15.53), (33.75, 15.37), (31.87, 15.46),
    (30.02, 15.80), (28.23, 16.39), (27.06, 16.93), (25.93, 17.52), (27.02, 16.52), (28.12, 15.53),
    (29.23, 14.55), (30.34, 13.57), (31.45, 12.59), (32.56, 11.61), (33.67, 10.63), (34.78, 9.65),
    (35.43, 9.05), (36.10, 8.48), (37.03, 7.66), (37.95, 6.83), (38.95, 6.10), (39.39, 5.89),
    (39.85, 5.73), (40.37, 5.63), (41.35, 5.59), (42.07, 5.73), (42.53, 5.88), (42.99, 6.05),
    (44.11, 6.57), (45.21, 7.13), (46.28, 7.75), (47.33, 8.40), (48.35, 9.10), (49.34, 9.84),
    (50.31, 10.64), (51.24, 11.49), (52.12, 12.39), (52.96, 13.33), (53.76, 14.30), (54.52, 15.30),
    (55.24, 16.33), (55.57, 16.88), (55.91, 17.41), (56.16, 17.83), (56.73, 18.92), (57.26, 20.04),
    (57.74, 21.19), (58.16, 22.35), (58.52, 23.54), (58.81, 24.74), (59.06, 26.00), (59.26, 27.28),
    (59.40, 28.56), (59.45, 29.85), (59.41, 31.14), (59.36, 31.83), (59.26, 32.50), (59.04, 33.60),
    (58.77, 34.69), (58.34, 35.88), (57.83, 37.05), (57.20, 38.23), (56.46, 39.35), (55.65, 40.42),
    (54.80, 41.46), (54.00, 42.38), (53.17, 43.26), (52.33, 44.14), (51.48, 45.01), (50.64, 45.89),
    (49.70, 46.89), (48.75, 47.87), (47.79, 48.85), (46.82, 49.82), (45.85, 50.78), (44.86, 51.74),
    (43.88, 52.70), (42.89, 53.65), (42.34, 54.20), (41.76, 54.73), (41.02, 55.37), (40.29, 56.02),
    (39.51, 56.61), (38.70, 57.15), (37.86, 57.66), (36.99, 58.10), (36.11, 58.50), (34.79, 58.97),
    (33.43, 59.29), (32.06, 59.47), (30.67, 59.52), (29.28, 59.46), (27.90, 59.30), (26.52, 59.06),
    (25.16, 58.75), (23.90, 58.39), (22.65, 57.98), (21.42, 57.50), (20.22, 56.95), (19.09, 56.38),
    (17.98, 55.76), (16.83, 55.02), (15.72, 54.23), (14.64, 53.39), (13.59, 52.50), (12.51, 51.47),
    (11.49, 50.37), (10.53, 49.21), (9.64, 48.00), (8.82, 46.74), (8.06, 45.44), (7.37, 44.11),
    (6.74, 42.74), (6.26, 41.52), (5.84, 40.28), (5.49, 39.02), (5.19, 37.74), (4.95, 36.45),
    (4.77, 35.16), (4.64, 33.85), (4.55, 31.36), (4.71, 28.87), (5.11, 26.41), (5.72, 24.00),
    (6.55, 21.65), (7.58, 19.37), (8.79, 17.19), (10.18, 15.13), (10.85, 14.25), (11.56, 13.41),
    (12.30, 12.60), (13.07, 11.81), (13.81, 11.10), (14.59, 10.42), (15.31, 9.82), (16.06, 9.23),
    (16.84, 8.70), (17.95, 8.00), (19.09, 7.34), (20.35, 6.71), (21.61, 6.11), (22.91, 5.59),
    (24.16, 5.16), (25.42, 4.78), (26.71, 4.48),
];

/// 六色扇区多边形（64×64 坐标系，与 `ouuut-mark-square.svg` 逐顶点一致）。
pub const WEDGES_64: [&[(f32, f32)]; 6] = [
    // w1 青磁（右上笔头）
    &[(24.51, 20.27), (30.70, -22.73), (54.78, -24.37), (73.00, -12.90), (32.00, 32.00)],
    // w2 琥珀（右侧）
    &[(32.00, 32.00), (72.37, -13.47), (89.82, 13.21), (91.38, 45.06)],
    // w3 朱红（右下）
    &[(32.00, 32.00), (91.56, 44.23), (77.18, 72.68), (50.38, 89.95)],
    // w4 群青（底部）
    &[(32.00, 32.00), (51.19, 89.69), (19.36, 91.47), (-9.00, 76.90)],
    // w5 抹茶（左下）
    &[(32.00, 32.00), (-8.37, 77.47), (-25.82, 50.79), (-27.38, 18.94)],
    // w6 紫藤（左上笔锋）
    &[(32.00, 32.00), (-27.56, 19.77), (-10.99, -10.99), (30.70, -22.73), (24.51, 20.27)],
];

#[inline]
fn in_poly(poly: &[(f32, f32)], x: f32, y: f32) -> bool {
    let n = poly.len();
    let mut inside = false;
    let mut j = n - 1;
    for i in 0..n {
        let (xi, yi) = poly[i];
        let (xj, yj) = poly[j];
        if (yi > y) != (yj > y) {
            let xint = (xj - xi) * (y - yi) / (yj - yi) + xi;
            if x < xint {
                inside = !inside;
            }
        }
        j = i;
    }
    inside
}

/// 给定 64×64 空间内一点，返回命中的扇区色索引（逆序匹配与 SVG 绘制叠放次序一致）。
#[inline]
fn wedge_index_64(x: f32, y: f32) -> usize {
    for i in (0..6).rev() {
        if in_poly(WEDGES_64[i], x, y) {
            return i;
        }
    }
    0
}

/// 将六色 ouuut 标记栅格化为 `size × size` 的 32bpp BGRA 缓冲区。
///
/// - `dark = true`：使用深色表面高明度色板（深色任务栏、深色 Fluent 面板）
/// - `premul = true`：输出预乘 Alpha（供 Direct2D `ID2D1Bitmap` 使用）
/// - `premul = false`：输出非预乘直通 Alpha（供 Win32 `CreateIconIndirect` 使用）
/// - `ss`：每轴超采样倍数（推荐 4，共 16 次子像素采样抗锯齿）
pub fn rasterize_mark_bgra(size: u32, dark: bool, premul: bool, ss: u32) -> Vec<u8> {
    let s = size.max(1);
    let ss = ss.clamp(1, 8);
    let colors = if dark { &COLORS_DARK } else { &COLORS_LIGHT };
    let mut out = vec![0u8; (s * s * 4) as usize];
    let inv = 64.0 / (s as f32);
    let inv_ss = 1.0 / (ss as f32);
    let total = ss * ss;

    for py in 0..s {
        for px in 0..s {
            let mut hits = 0u32;
            let mut sum_r = 0u32;
            let mut sum_g = 0u32;
            let mut sum_b = 0u32;

            for sy in 0..ss {
                let y64 = (py as f32 + (sy as f32 + 0.5) * inv_ss) * inv;
                for sx in 0..ss {
                    let x64 = (px as f32 + (sx as f32 + 0.5) * inv_ss) * inv;
                    if in_poly(&MARK_64, x64, y64) {
                        let (r, g, b) = colors[wedge_index_64(x64, y64)];
                        sum_r += r as u32;
                        sum_g += g as u32;
                        sum_b += b as u32;
                        hits += 1;
                    }
                }
            }

            if hits == 0 {
                continue;
            }
            let o = ((py * s + px) * 4) as usize;
            let a = ((hits * 255 + total / 2) / total).min(255) as u8;
            if premul {
                // 预乘值 = sum_c / total（直接等于 straight_avg * (hits / total)）
                let b = ((sum_b + total / 2) / total).min(a as u32) as u8;
                let g = ((sum_g + total / 2) / total).min(a as u32) as u8;
                let r = ((sum_r + total / 2) / total).min(a as u32) as u8;
                out[o] = b;
                out[o + 1] = g;
                out[o + 2] = r;
                out[o + 3] = a;
            } else {
                let b = ((sum_b + hits / 2) / hits).min(255) as u8;
                let g = ((sum_g + hits / 2) / hits).min(255) as u8;
                let r = ((sum_r + hits / 2) / hits).min(255) as u8;
                out[o] = b;
                out[o + 1] = g;
                out[o + 2] = r;
                out[o + 3] = a;
            }
        }
    }
    out
}

// ------------------------------------------------------------------ Win32 HICON & Theme

#[repr(C)]
#[derive(Default)]
struct BitmapInfoHeader {
    bi_size: u32,
    bi_width: i32,
    bi_height: i32,
    bi_planes: u16,
    bi_bit_count: u16,
    bi_compression: u32,
    bi_size_image: u32,
    bi_x_pels_per_meter: i32,
    bi_y_pels_per_meter: i32,
    bi_clr_used: u32,
    bi_clr_important: u32,
}

#[repr(C)]
struct BitmapInfo {
    header: BitmapInfoHeader,
    colors: [u32; 3],
}

#[repr(C)]
struct IconInfo {
    f_icon: i32,
    x_hotspot: u32,
    y_hotspot: u32,
    hbm_mask: isize,
    hbm_color: isize,
}

#[link(name = "user32")]
extern "system" {
    fn CreateIconIndirect(info: *const IconInfo) -> isize;
    pub(crate) fn DestroyIcon(hicon: isize) -> i32;
}

#[link(name = "gdi32")]
extern "system" {
    fn CreateDIBSection(
        hdc: isize,
        pbmi: *const BitmapInfo,
        usage: u32,
        ppv_bits: *mut *mut u8,
        h_section: isize,
        offset: u32,
    ) -> isize;
    fn CreateBitmap(w: i32, h: i32, planes: u32, bpp: u32, bits: *const u8) -> isize;
    fn DeleteObject(obj: isize) -> i32;
}

#[link(name = "advapi32")]
extern "system" {
    fn RegOpenKeyExW(
        hkey: isize,
        subkey: *const u16,
        options: u32,
        sam: u32,
        out: *mut isize,
    ) -> i32;
    fn RegQueryValueExW(
        hkey: isize,
        name: *const u16,
        reserved: *mut u32,
        kind: *mut u32,
        data: *mut u8,
        len: *mut u32,
    ) -> i32;
    fn RegCloseKey(hkey: isize) -> i32;
}

/// 读取 Windows 系统任务栏是否处于深色主题（`SystemUsesLightTheme == 0`）。
pub fn taskbar_is_dark() -> bool {
    const HKEY_CURRENT_USER: isize = -2147483647isize; // 0x8000_0001
    const KEY_QUERY_VALUE: u32 = 0x0001;
    let sub: Vec<u16> = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let name: Vec<u16> = "SystemUsesLightTheme"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let mut h: isize = 0;
        if RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, KEY_QUERY_VALUE, &mut h) != 0 {
            return true;
        }
        let mut val: u32 = 0;
        let mut len: u32 = 4;
        let mut kind: u32 = 0;
        let rc = RegQueryValueExW(
            h,
            name.as_ptr(),
            ptr::null_mut(),
            &mut kind,
            &mut val as *mut u32 as *mut u8,
            &mut len,
        );
        RegCloseKey(h);
        if rc != 0 {
            return true;
        }
        val == 0
    }
}

/// 构造 Win32 32bpp 透明六色 ouuut `HICON`（调用方负责 `DestroyIcon`）。
///
/// # Safety
/// 调用方须在有 Win32 GDI/User 环境的线程上调用，并在不再使用时对返回的非零 `HICON` 调用 `DestroyIcon`。
pub unsafe fn make_hicon(size: i32, dark: bool) -> isize {
    let s = size.clamp(16, 256);
    let mut bits_ptr: *mut u8 = ptr::null_mut();
    let bmi = BitmapInfo {
        header: BitmapInfoHeader {
            bi_size: std::mem::size_of::<BitmapInfoHeader>() as u32,
            bi_width: s,
            bi_height: -s,
            bi_planes: 1,
            bi_bit_count: 32,
            bi_compression: 0,
            bi_size_image: (s * s * 4) as u32,
            ..Default::default()
        },
        colors: [0; 3],
    };
    let dib = CreateDIBSection(0, &bmi, 0, &mut bits_ptr, 0, 0);
    if dib == 0 || bits_ptr.is_null() {
        return 0;
    }
    let buf = rasterize_mark_bgra(s as u32, dark, false, 4);
    ptr::copy_nonoverlapping(buf.as_ptr(), bits_ptr, buf.len());

    let mask_bytes = (((s + 31) / 32) * 4 * s) as usize;
    let mask_buf = vec![0u8; mask_bytes];
    let mask = CreateBitmap(s, s, 1, 1, mask_buf.as_ptr());
    if mask == 0 {
        DeleteObject(dib);
        return 0;
    }
    let info = IconInfo {
        f_icon: 1,
        x_hotspot: 0,
        y_hotspot: 0,
        hbm_mask: mask,
        hbm_color: dib,
    };
    let icon = CreateIconIndirect(&info);
    DeleteObject(mask);
    DeleteObject(dib);
    icon
}

// ------------------------------------------------------------------ Direct2D 绘制

/// 在 Direct2D 目标矩形内绘制清晰的六色 ouuut 品牌标记（4×4 超采样，自动匹配深浅主题）。
///
/// # Safety
/// `target` 须为当前处于 `BeginDraw` 状态的有效 Direct2D 渲染目标，调用方须位于拥有该目标的 UI/渲染线程。
pub unsafe fn draw_d2d_mark(
    target: &windows::Win32::Graphics::Direct2D::ID2D1RenderTarget,
    rect: windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F,
    dark: bool,
) {
    use windows::Win32::Graphics::Direct2D as d2d;
    use windows::Win32::Graphics::Direct2D::Common as d2dc;
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;

    let w = (rect.right - rect.left).round().max(16.0);
    let h = (rect.bottom - rect.top).round().max(16.0);
    let side = w.min(h).clamp(16.0, 256.0) as u32;
    let buf = {
        let mut cached = None;
        if let Ok(cache) = D2D_MARK_CACHE.lock() {
            if let Some((_, bytes)) = cache.iter().find(|(k, _)| *k == (side, dark)) {
                cached = Some(bytes.clone());
            }
        }
        match cached {
            Some(b) => b,
            None => {
                let fresh = rasterize_mark_bgra(side, dark, true, 4);
                if let Ok(mut cache) = D2D_MARK_CACHE.lock() {
                    if !cache.iter().any(|(k, _)| *k == (side, dark)) {
                        if cache.len() >= 8 {
                            cache.remove(0);
                        }
                        cache.push(((side, dark), fresh.clone()));
                    }
                }
                fresh
            }
        }
    };
    let props = d2d::D2D1_BITMAP_PROPERTIES {
        pixelFormat: d2dc::D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: d2dc::D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: 96.0,
        dpiY: 96.0,
    };
    let size_u = d2dc::D2D_SIZE_U { width: side, height: side };
    let Ok(bmp) = target.CreateBitmap(size_u, Some(buf.as_ptr() as *const _), side * 4, &props)
    else {
        return;
    };
    // 居中保持正方形纵横比绘制
    let side_f = w.min(h);
    let cx = (rect.left + rect.right) * 0.5;
    let cy = (rect.top + rect.bottom) * 0.5;
    let dst = d2dc::D2D_RECT_F {
        left: cx - side_f * 0.5,
        top: cy - side_f * 0.5,
        right: cx + side_f * 0.5,
        bottom: cy + side_f * 0.5,
    };
    target.DrawBitmap(
        &bmp,
        Some(&dst),
        1.0,
        d2d::D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
        None,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn six_brand_colors_present_and_corners_transparent() {
        let size = 64u32;
        let bgra = rasterize_mark_bgra(size, true, false, 4);
        assert_eq!(bgra.len(), (size * size * 4) as usize);
        // 四个角必须全透明
        for &(x, y) in &[(0, 0), (size - 1, 0), (0, size - 1), (size - 1, size - 1)] {
            let o = ((y * size + x) * 4) as usize;
            assert_eq!(bgra[o + 3], 0, "corner ({x},{y}) must be transparent");
        }
        // 六个官方和色扇区都必须实实在在出现在不透明像素中
        let mut seen = [false; 6];
        for px in bgra.as_chunks::<4>().0 {
            if px[3] == 255 {
                let rgb = (px[2], px[1], px[0]);
                for (i, &c) in COLORS_DARK.iter().enumerate() {
                    if rgb == c {
                        seen[i] = true;
                    }
                }
            }
        }
        assert!(seen.iter().all(|&v| v), "all 6 Wa-iro sectors must be visible: {seen:?}");
    }

    #[test]
    fn premultiplied_invariant_and_light_dark_distinct() {
        let dark = rasterize_mark_bgra(48, true, true, 4);
        let light = rasterize_mark_bgra(48, false, true, 4);
        assert_ne!(dark, light, "dark and light palettes must differ");
        for px in dark.as_chunks::<4>().0.iter().chain(light.as_chunks::<4>().0.iter()) {
            let a = px[3];
            assert!(px[0] <= a && px[1] <= a && px[2] <= a, "premul violated: {px:?}");
        }
    }
}

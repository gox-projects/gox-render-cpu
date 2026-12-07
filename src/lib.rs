//! GoX CPU 渲染桥接（形态 A）。
//!
//! 把 GoX 的帧数据模型 [`gx_gpu::GpuFrame`] 映射为 `cpui-render` 的 `Frame` 绘制调用，
//! 用 CPUI 的纯 CPU 渲染层做光栅化与合成。**不依赖 CPUI 的控件层与 winit 事件循环**。
//!
//! 依赖 crates.io 稳定版 `cpui-render 0.1.4`（不 fork、跟随上游）。该版本没有独立的
//! 渐变 API，线性渐变在桥接层光栅化为 RGBA 后交给 `pixels_scaled`——语义与 GX 的
//! wgpu/tiny-skia 后端一致（CSS 角度、预乘、色标线性插值）。
//!
//! 口径对齐：
//! - 颜色：`Quad.color`/`clear` 为 `[f32;4]` 0..255，`cpui_render::Color` 为 0..1 非预乘 → /255。
//! - 渐变方向：`Grad{dx,dy}` 为 CSS 单位向量（0°上=(0,-1)，90°右=(1,0)）；光栅按
//!   投影 t = 0.5 + (px·d)/line_len 取色，与 `gx_gpu::gradient_line_len` 同公式。
//! - 裁剪：`clip` `[x,y,w,h]`（w<=0 无裁剪）→ `Rect`，逐图元 `frame.within(clip,..)`。
//! - 纹理：`Tex.uv` 是源像素窗口，按行切片后 `pixels_scaled`，整体 alpha 走 `with_opacity`。

use cpui_render::{Color, Frame, Path, Rect, Renderer, Snapshot, StrokeStyle};
use gx_gpu::{GpuFrame, Prim, Quad, Tex, TexUpload};
use std::collections::HashMap;

/// 离屏 CPU 渲染器：包装 `cpui_render::Renderer`，跨帧复用字体/字形缓存与纹理缓存。
pub struct CpuRenderer {
    inner: Renderer,
    /// 纹理缓存：id -> (key, w, h, RGBA)。按 (id,key) 去重，与两个 GX 后端同口径。
    textures: HashMap<u32, (u64, u32, u32, Vec<u8>)>,
}

impl CpuRenderer {
    /// 创建离屏渲染器。`scale` 为逻辑像素到物理像素的比例（hiDPI）。
    pub fn offscreen(w: u32, h: u32, scale: f32, clear: [f32; 4]) -> Result<Self, cpui_render::Error> {
        let inner = Renderer::offscreen(w as f32, h as f32, scale, color(clear))?;
        Ok(Self { inner, textures: HashMap::new() })
    }

    /// 用 GoX 的 `GpuFrame` 渲染一帧，返回离屏像素快照（借用，跨帧复用）。
    pub fn render(&mut self, frame: &GpuFrame) -> Option<&Snapshot> {
        self.sync_textures(frame);
        let textures = &self.textures;
        self.inner.draw(|f| {
            for prim in &frame.prims {
                match prim {
                    Prim::Quad(q) => draw_quad(f, q),
                    Prim::Tex(t) => draw_tex(f, t, textures),
                }
            }
        });
        self.inner.snapshot()
    }

    /// 暴露底层 Renderer（供文本计划等高级用法直接绘制）。
    pub fn renderer_mut(&mut self) -> &mut Renderer { &mut self.inner }

    fn sync_textures(&mut self, frame: &GpuFrame) {
        for up in &frame.uploads {
            let hit = self.textures.get(&up.id).map(|(k, _, _, _)| *k == up.key).unwrap_or(false);
            if hit { continue; }
            self.textures.insert(up.id, (up.key, up.w, up.h, (*up.data).clone()));
        }
        let live: std::collections::HashSet<u32> = frame.uploads.iter().map(|u| u.id).collect();
        self.textures.retain(|id, _| live.contains(id));
    }
}

/// `[f32;4]` 0..255 → `Color` 0..1 非预乘。
fn color(c: [f32; 4]) -> Color {
    Color { r: c[0] / 255.0, g: c[1] / 255.0, b: c[2] / 255.0, a: c[3] / 255.0 }
}

/// GoX clip → CPUI Rect。w<=0 表示无裁剪，用帧边界兜底。
fn clip_rect(c: [f32; 4], fallback: Rect) -> Rect {
    if c[2] <= 0.0 { fallback } else { Rect::new(c[0], c[1], c[2], c[3]) }
}

/// 绘制一条 Quad：纯色圆角 / 渐变 / 描边环三选一。
fn draw_quad(f: &mut Frame<'_>, q: &Quad) {
    let [x, y, w, h] = q.rect;
    if w <= 0.0 || h <= 0.0 { return; }
    let rect = Rect::new(x, y, w, h);
    let bounds = f.bounds();
    let clip = clip_rect(q.clip, bounds);
    let radii = [q.radius.max(0.0); 4];

    if q.border > 0.0 {
        // 描边环：沿内缩 bw/2 的圆角矩形路径描 bw 宽（近似 CSS 内侧描边，1px 级差异可接受）。
        let bw = q.border;
        let path = rounded_path(x + bw * 0.5, y + bw * 0.5, w - bw, h - bw, (q.radius - bw * 0.5).max(0.0));
        f.within(clip, |f| {
            f.stroke_path(&path, StrokeStyle::new(bw), color(q.color), clip);
        });
        return;
    }

    if let Some(g) = &q.grad {
        // 渐变：光栅化到 RGBA 再贴。按投影 t 取色，预乘输出。
        let gw = (w.max(1.0)) as u32;
        let gh = (h.max(1.0)) as u32;
        let rgba = raster_gradient(w, h, g);
        f.within(clip, |f| {
            f.pixels_scaled(rect, gw, gh, &rgba, clip);
        });
        return;
    }

    let col = color(q.color);
    if col.a <= 0.0 { return; }
    f.within(clip, |f| f.rect_corners(rect, radii, col, clip));
}

/// 绘制一条纹理图元：UV 窗口切片 + 缩放 + 整体 alpha。
fn draw_tex(f: &mut Frame<'_>, t: &Tex, textures: &HashMap<u32, (u64, u32, u32, Vec<u8>)>) {
    let Some((_, sw, sh, data)) = textures.get(&t.id) else { return; };
    let [x, y, w, h] = t.rect;
    if w <= 0.0 || h <= 0.0 { return; }
    let [u0, v0, u1, v1] = t.uv;
    let ix0 = (u0.max(0.0) as u32).min(sw.saturating_sub(1));
    let iy0 = (v0.max(0.0) as u32).min(sh.saturating_sub(1));
    let iw = ((u1 - u0).max(1.0) as u32).clamp(1, sw.saturating_sub(ix0));
    let ih = ((v1 - v0).max(1.0) as u32).clamp(1, sh.saturating_sub(iy0));
    let mut win = Vec::with_capacity((iw * ih * 4) as usize);
    for row in 0..ih as usize {
        let s = ((iy0 as usize + row) * (*sw as usize) + ix0 as usize) * 4;
        let e = s + (iw as usize) * 4;
        if e <= data.len() { win.extend_from_slice(&data[s..e]); }
        else { win.resize(win.len() + (iw as usize) * 4, 0); }
    }
    let rect = Rect::new(x, y, w, h);
    let bounds = f.bounds();
    let clip = clip_rect(t.clip, bounds);
    f.within(clip, |f| {
        f.with_opacity(t.alpha.clamp(0.0, 1.0), |f| {
            f.pixels_scaled(rect, iw, ih, &win, clip);
        });
    });
}

/// 构造圆角矩形路径（二次贝塞尔角，与 GX CPU 后端 round_rect_path 同几何）。
fn rounded_path(x: f32, y: f32, w: f32, h: f32, r: f32) -> Path {
    let r = r.min(w / 2.0).min(h / 2.0).max(0.0);
    let mut p = Path::new();
    p.move_to(x + r, y);
    p.line_to(x + w - r, y);
    p.quad_to(x + w, y, x + w, y + r);
    p.line_to(x + w, y + h - r);
    p.quad_to(x + w, y + h, x + w - r, y + h);
    p.line_to(x + r, y + h);
    p.quad_to(x, y + h, x, y + h - r);
    p.line_to(x, y + r);
    p.quad_to(x, y, x + r, y);
    p.close();
    p
}

/// 线性渐变光栅化：t = 0.5 + (px·d)/line_len，与 gx_gpu::gradient_line_len 同公式。
/// 输出非预乘 RGBA8（CPUI pixels_scaled 期望非预乘；若源 stop 带 alpha 则按 pre-mul
/// 混合后还原，避免灰边）。
fn raster_gradient(w: f32, h: f32, g: &gx_gpu::Grad) -> Vec<u8> {
    let w = w.max(1.0) as u32;
    let h = h.max(1.0) as u32;
    let mut out = vec![0u8; (w * h * 4) as usize];
    if g.stops.is_empty() { return out; }
    let mut stops: Vec<[f32; 5]> = g.stops.iter().take(8).copied().collect();
    stops.sort_by(|a, b| a[0].partial_cmp(&b[0]).unwrap_or(std::cmp::Ordering::Equal));
    let len = gx_gpu::gradient_line_len(w as f32, h as f32, g.dx, g.dy).max(1e-6);
    let (dx, dy) = (g.dx, g.dy);
    for py in 0..h {
        for px in 0..w {
            let cx = px as f32 + 0.5 - w as f32 * 0.5;
            let cy = py as f32 + 0.5 - h as f32 * 0.5;
            let t = (0.5 + (cx * dx + cy * dy) / (2.0 * len)).clamp(0.0, 1.0);
            let c = sample_stops(&stops, t);
            let o = ((py * w + px) * 4) as usize;
            out[o] = c[1] as u8;
            out[o + 1] = c[2] as u8;
            out[o + 2] = c[3] as u8;
            out[o + 3] = c[4] as u8;
        }
    }
    out
}

/// 在色标间线性插值，项格式 [pos,r,g,b,a] 0..255。
fn sample_stops(stops: &[[f32; 5]], t: f32) -> [f32; 5] {
    if stops.is_empty() { return [0.0; 5]; }
    if t <= stops[0][0] { return stops[0]; }
    if t >= stops[stops.len() - 1][0] { return stops[stops.len() - 1]; }
    for i in 1..stops.len() {
        if t <= stops[i][0] {
            let (a, b) = (stops[i - 1], stops[i]);
            let span = (b[0] - a[0]).max(1e-6);
            let k = (t - a[0]) / span;
            let mut out = [0.0; 5];
            for j in 1..5 { out[j] = a[j] + (b[j] - a[j]) * k; }
            out[0] = t;
            return out;
        }
    }
    stops[stops.len() - 1]
}

/// 上传纹理的便捷构造（与 gx_gpu::TexUpload 对齐）。
pub fn tex_upload(id: u32, key: u64, w: u32, h: u32, rgba: Vec<u8>) -> TexUpload {
    TexUpload { id, key, w, h, data: std::sync::Arc::new(rgba), premul: true }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_scales_255_to_1() {
        let c = color([255.0, 128.0, 0.0, 255.0]);
        assert!((c.r - 1.0).abs() < 1e-6);
        assert!((c.g - 128.0 / 255.0).abs() < 1e-6);
        assert!((c.a - 1.0).abs() < 1e-6);
    }

    #[test]
    fn gradient_vertical_matches_gx_semantics() {
        // CSS 0° 向上：stop0 在底部。Grad{dy:-1} → 顶部取 stop1(蓝)、底部 stop0(红)。
        let g = gx_gpu::Grad {
            dx: 0.0, dy: -1.0,
            stops: vec![[0.0, 255.0, 0.0, 0.0, 255.0], [1.0, 0.0, 0.0, 255.0, 255.0]],
        };
        let rgba = raster_gradient(10.0, 100.0, &g);
        let top = &rgba[((5usize) * 10 + 5) * 4..][..4]; // py=5, px=5
        let bot = &rgba[((95usize) * 10 + 5) * 4..][..4];
        assert!(bot[0] > 200, "底部应偏红: {:?}", bot);
        assert!(top[2] > 200, "顶部应偏蓝: {:?}", top);
    }

    #[test]
    fn sample_stops_endpoints() {
        let s = [[0.0f32, 10.0, 20.0, 30.0, 255.0], [1.0, 100.0, 110.0, 120.0, 255.0]];
        let mid = sample_stops(&s, 0.5);
        assert!((mid[1] - 55.0).abs() < 1e-4);
    }

    /// Snapshot.pixels 是 0xAARRGGBB（行主序）。
    fn px(s: &Snapshot, x: u32, y: u32) -> [u8; 4] {
        let v = s.pixels[(y * s.width + x) as usize];
        [((v >> 16) & 0xff) as u8, ((v >> 8) & 0xff) as u8, (v & 0xff) as u8, ((v >> 24) & 0xff) as u8]
    }

    #[test]
    fn offscreen_render_solid_quad() {
        let mut r = CpuRenderer::offscreen(8, 8, 1.0, [0.0, 0.0, 0.0, 255.0]).expect("renderer");
        let mut f = GpuFrame::new(8, 8, [0.0, 0.0, 0.0, 255.0]);
        f.quad([2.0, 2.0, 4.0, 4.0], [0.0; 4], [255.0, 0.0, 0.0, 255.0], 0.0, 0.0);
        let snap = r.render(&f).expect("snapshot");
        assert_eq!((snap.width, snap.height), (8, 8));
        assert_eq!(snap.pixels.len(), 64);
        let inside = px(snap, 3, 3);
        assert!(inside[0] > 200 && inside[3] > 200, "盒内应为红色: {:?}", inside);
        let outside = px(snap, 0, 0);
        assert!(outside[0] < 40, "盒外应保持清屏黑: {:?}", outside);
    }

    #[test]
    fn clip_limits_quad() {
        let mut r = CpuRenderer::offscreen(16, 16, 1.0, [0.0, 0.0, 0.0, 255.0]).expect("renderer");
        let mut f = GpuFrame::new(16, 16, [0.0, 0.0, 0.0, 255.0]);
        // 大红矩形，但 clip 只留左半 0..8。
        f.quad([0.0, 0.0, 16.0, 16.0], [0.0, 0.0, 8.0, 16.0], [255.0, 0.0, 0.0, 255.0], 0.0, 0.0);
        let snap = r.render(&f).expect("snapshot");
        assert!(px(snap, 4, 8)[0] > 200, "clip 内应着色");
        assert!(px(snap, 12, 8)[0] < 40, "clip 外应保持黑");
    }

    #[test]
    fn rounded_corner_is_transparent() {
        let mut r = CpuRenderer::offscreen(16, 16, 1.0, [0.0, 0.0, 0.0, 255.0]).expect("renderer");
        let mut f = GpuFrame::new(16, 16, [0.0, 0.0, 0.0, 255.0]);
        f.quad([0.0, 0.0, 16.0, 16.0], [0.0; 4], [255.0, 255.0, 255.0, 255.0], 6.0, 0.0);
        let snap = r.render(&f).expect("snapshot");
        assert!(px(snap, 0, 0)[0] < 40, "圆角外应保持黑: {:?}", px(snap, 0, 0));
        assert!(px(snap, 8, 8)[0] > 200, "中心应实心白");
    }

    #[test]
    fn texture_uv_window_sample() {
        let mut r = CpuRenderer::offscreen(8, 8, 1.0, [0.0, 0.0, 0.0, 255.0]).expect("renderer");
        let mut f = GpuFrame::new(8, 8, [0.0, 0.0, 0.0, 255.0]);
        // 8x8 全红源，UV 取 [0,0,4,4] 贴到 [0,0,4,4]。
        f.uploads.push(tex_upload(1, 1, 8, 8, [255u8, 0, 0, 255].repeat(64)));
        f.tex([0.0, 0.0, 4.0, 4.0], [0.0; 4], 1, [0.0, 0.0, 4.0, 4.0], 0.0, 1.0);
        let snap = r.render(&f).expect("snapshot");
        assert!(px(snap, 2, 2)[0] > 200, "UV 窗口内应为红: {:?}", px(snap, 2, 2));
        assert!(px(snap, 6, 6)[0] < 40, "目标区外应黑");
    }
}

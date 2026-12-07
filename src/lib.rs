//! GoX CPU 渲染桥接（形态 A，跟随上游 dev 分支）。
//!
//! 把 GoX 的帧数据模型 [`gx_gpu::GpuFrame`] 映射为 `cpui-render` 的 `Frame` 绘制调用，
//! 用 CPUI 的纯 CPU 渲染层做光栅化与合成。**不依赖 CPUI 的控件层与 winit 事件循环**。
//!
//! 依赖上游 dev 分支（git，非 fork）：其具备原生 `fill_gradient` / `stroke_rounded` /
//! `rounded(Corners)` / `text` API，使渲染表现与 CPUI 一致。crates.io 0.1.4 缺这些 API。
//!
//! 口径对齐：
//! - 颜色：`Quad.color`/`clear` 为 `[f32;4]` 0..255，`cpui_render::Color` 为 0..1 非预乘 → /255。
//! - 渐变：`Grad{dx,dy}` 为 CSS 单位向量（0°上=(0,-1)，90°右=(1,0)），
//!   `GradientShape::Linear` 从正上顺时针计度 → `angle = atan2(dx, -dy)`（度）。
//! - 裁剪：`clip` `[x,y,w,h]`（w<=0 无裁剪）→ `Rect`，逐图元 `frame.within(clip,..)`。
//! - 纹理：`Tex.uv` 源像素窗口，行切片后 `pixels_scaled`，alpha 走 `with_opacity`。
//! - 文本：`TextSpec` 携带 font/位置/内容/颜色，`frame.text()` 用 CPUI 原生整形与字形光栅。

use cpui_render::{
    Color, ColorStop, Corners, Font, FontKind, FontWeight, Frame, GradientShape, Rect, Renderer,
    Snapshot, StrokeStyle,
};
use gx_gpu::{GpuFrame, Prim, Quad, Tex, TexUpload};
use std::collections::HashMap;

/// 离屏 CPU 渲染器：包装 `cpui_render::Renderer`，跨帧复用字体/字形缓存与纹理缓存。
pub struct CpuRenderer {
    inner: Renderer,
    /// 纹理缓存：id -> (key, w, h, RGBA, premul)。按 (id,key) 去重，与两个 GX 后端同口径。
    textures: HashMap<u32, (u64, u32, u32, Vec<u8>, bool)>,
}

impl CpuRenderer {
    /// 创建离屏渲染器。`scale` 为逻辑像素到物理像素的比例（hiDPI）。
    pub fn offscreen(w: u32, h: u32, scale: f32, clear: [f32; 4]) -> Result<Self, cpui_render::Error> {
        let inner = Renderer::offscreen(w as f32, h as f32, scale, color(clear))?;
        Ok(Self { inner, textures: HashMap::new() })
    }

    /// 用 GoX 的 `GpuFrame` 渲染一帧图元，返回离屏像素快照（借用，跨帧复用）。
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

    /// 渲染一帧：先图元（GpuFrame），后文本（TextSpec 列表，按 z 序覆盖）。
    /// 文本在 quad 之后绘制，与 GoX 的“shape 层 → text 层”分层顺序一致。
    pub fn render_with_text<'a>(
        &'a mut self,
        frame: &GpuFrame,
        texts: &[TextSpec],
    ) -> Option<&'a Snapshot> {
        self.sync_textures(frame);
        let textures = &self.textures;
        self.inner.draw(|f| {
            for prim in &frame.prims {
                match prim {
                    Prim::Quad(q) => draw_quad(f, q),
                    Prim::Tex(t) => draw_tex(f, t, textures),
                }
            }
            for t in texts {
                draw_text(f, t);
            }
        });
        self.inner.snapshot()
    }

    /// 暴露底层 Renderer（供文本计划高级用法直接用 FontSystem 测量等）。
    pub fn renderer_mut(&mut self) -> &mut Renderer { &mut self.inner }

    fn sync_textures(&mut self, frame: &GpuFrame) {
        for up in &frame.uploads {
            let hit = self.textures.get(&up.id).map(|(k, _, _, _, _)| *k == up.key).unwrap_or(false);
            if hit { continue; }
            self.textures.insert(up.id, (up.key, up.w, up.h, (*up.data).clone(), up.premul));
        }
        let live: std::collections::HashSet<u32> = frame.uploads.iter().map(|u| u.id).collect();
        self.textures.retain(|id, _| live.contains(id));
    }
}

/// 文本绘制规格：与 GoX FrameText 的 TextAreaSpec 语义对齐，交给 CPUI 原生渲染。
#[derive(Debug, Clone)]
pub struct TextSpec {
    /// 逻辑像素坐标（基线起点）。
    pub at: (f32, f32),
    /// UTF-8 文本。
    pub text: String,
    /// CPUI Font（font kind + 字号），用 `Font::ui(size)` 或自定义 FontSet 的 kind。
    pub font: Font,
    /// 字重 100..900（None 用 font 默认）。构造时经 `Font::weight()` 应用。
    pub weight: Option<u32>,
    /// 颜色（0..255，非预乘）。
    pub color: [f32; 4],
    /// 裁剪矩形 [x,y,w,h]（w<=0 无裁剪）。
    pub clip: [f32; 4],
    /// `at.1` 的语义：false=已是基线（默认，与 CPUI `frame.text` 原生一致）；
    /// true=顶部坐标，绘制时按 `font` 的 CPUI ascent 下移到基线。
    /// 仅 `from_gx_top` 置 true；`new`/`from_gx` 保持 false 以维持原生 parity 语义。
    pub baseline_from_top: bool,
}

impl TextSpec {
    pub fn new(at: (f32, f32), text: impl Into<String>, font: Font, color: [f32; 4]) -> Self {
        TextSpec { at, text: text.into(), font, weight: None, color, clip: [0.0; 4], baseline_from_top: false }
    }

    /// 从 GoX TextDraw 的通用参数构造（family 暂映射到 Ui/Mono，weight 应用到 Font）。
    /// `at` 为基线逻辑坐标，`size` 为逻辑字号，`weight` 为 100..900。
    pub fn from_gx(
        at: (f32, f32),
        text: impl Into<String>,
        size: f32,
        weight: Option<u32>,
        monospaced: bool,
        color: [f32; 4],
        clip: [f32; 4],
    ) -> Self {
        let kind = if monospaced { FontKind::Mono } else { FontKind::Ui };
        let mut font = Font::new(kind, size);
        if let Some(w) = weight {
            font = font.weight(FontWeight(w.clamp(100, 900) as u16));
        }
        TextSpec { at, text: text.into(), font, weight: None, color, clip, baseline_from_top: false }
    }

    /// 从 GoX 后端 `TextDraw` 直接构造（接入层专用）。
    ///
    /// GoX 布局在逻辑空间，`x/y/size/clip` 均为逻辑值；本渲染器在物理空间绘制
    /// （offscreen scale=1，画布=w×h 物理像素），故这里统一乘 `scale` 变物理：
    /// - 字号 `size*scale`；
    /// - 左上角 `(x*scale, y*scale)`，其中 `y*scale` 是**顶部**；绘制时按 CPUI
    ///   该字号的 `ascent` 下移到基线（GoX 的 `TextDraw.y` 语义是顶部）。
    /// - clip 四元组同样乘 `scale`。
    ///
    /// `alpha` 以 0..1 传入，写进颜色的 alpha 通道（0..255），与 wgpu 端对
    /// glyphon 颜色乘 alpha 的口径一致（CPUI 内部做 alpha 混合）。
    pub fn from_gx_top(
        x: f32,
        y: f32,
        text: impl Into<String>,
        size: f32,
        weight: Option<u32>,
        monospaced: bool,
        rgb: (u8, u8, u8),
        alpha: f32,
        clip: Option<(f32, f32, f32, f32)>,
        scale: f32,
    ) -> Self {
        let kind = if monospaced { FontKind::Mono } else { FontKind::Ui };
        let mut font = Font::new(kind, size * scale);
        if let Some(w) = weight {
            font = font.weight(FontWeight(w.clamp(100, 900) as u16));
        }
        let a = (alpha.clamp(0.0, 1.0) * 255.0).round();
        let color = [rgb.0 as f32, rgb.1 as f32, rgb.2 as f32, a];
        let clip = match clip {
            Some((cx, cy, cw, ch)) => [cx * scale, cy * scale, cw * scale, ch * scale],
            None => [0.0; 4],
        };
        TextSpec {
            at: (x * scale, y * scale),
            text: text.into(),
            font,
            weight: None,
            color,
            clip,
            baseline_from_top: true,
        }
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

fn corners(radius: f32) -> Corners { Corners::all(radius.max(0.0)) }

/// 绘制一条 Quad：纯色圆角 / 渐变 / 描边环三选一（全部走 CPUI 原生 API）。
fn draw_quad(f: &mut Frame<'_>, q: &Quad) {
    let [x, y, w, h] = q.rect;
    if w <= 0.0 || h <= 0.0 { return; }
    let rect = Rect::new(x, y, w, h);
    let bounds = f.bounds();
    let clip = clip_rect(q.clip, bounds);

    if q.border > 0.0 {
        // 描边环：CPU 后端用 EvenOdd 内侧环。CPUI stroke_rounded 沿路径中心线描边，
        // 用内缩 bw/2 的路径 + bw 宽度近似 CSS 内侧描边（1px 级差异可接受）。
        let bw = q.border;
        let inner = Rect::new(x + bw * 0.5, y + bw * 0.5, (w - bw).max(0.0), (h - bw).max(0.0));
        f.stroke_rounded(
            inner,
            corners((q.radius - bw * 0.5).max(0.0)),
            StrokeStyle::new(bw),
            color(q.color),
            clip,
        );
        return;
    }

    if let Some(g) = &q.grad {
        // 原生线性渐变：方向向量 → 角度，色标 [pos,r,g,b,a] 0..255 → ColorStop。
        let angle = g.dx.atan2(-g.dy).to_degrees();
        let mut stops: Vec<ColorStop> = g.stops.iter().take(8).map(|s| {
            ColorStop::new(
                Color { r: s[1] / 255.0, g: s[2] / 255.0, b: s[3] / 255.0, a: s[4] / 255.0 },
                s[0].clamp(0.0, 1.0),
            )
        }).collect();
        stops.sort_by(|a, b| a.at.partial_cmp(&b.at).unwrap_or(std::cmp::Ordering::Equal));
        f.fill_gradient(rect, corners(q.radius), GradientShape::Linear(angle), &stops, clip);
        return;
    }

    let col = color(q.color);
    if col.a <= 0.0 { return; }
    f.rect_clipped(rect, corners(q.radius), col, clip);
}

/// 绘制一条纹理图元：UV 窗口切片 + 缩放 + 整体 alpha。
fn draw_tex(f: &mut Frame<'_>, t: &Tex, textures: &HashMap<u32, (u64, u32, u32, Vec<u8>, bool)>) {
    let Some((_, sw, sh, data, premul)) = textures.get(&t.id) else { return; };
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
    // CPUI 的 pixels_scaled 期望非预乘 RGBA；GoX 纹理由 TexUpload.premul 声明，
    // 预乘源需反预乘（c' = c*255/a），否则半透明纹理会偏暗、与 CPUI 原生表现不一致。
    if *premul { unpremultiply(&mut win); }
    let rect = Rect::new(x, y, w, h);
    let bounds = f.bounds();
    let clip = clip_rect(t.clip, bounds);
    f.with_opacity(t.alpha.clamp(0.0, 1.0), |f| {
        f.pixels_scaled(rect, iw, ih, &win, clip);
    });
}

/// 预乘 RGBA → 非预乘 RGBA（原地）。a=0 时颜色置 0；a=255 时不变。
fn unpremultiply(rgba: &mut [u8]) {
    for px in rgba.chunks_exact_mut(4) {
        let a = px[3] as u32;
        if a == 0 {
            px[0] = 0; px[1] = 0; px[2] = 0;
        } else if a < 255 {
            for c in &mut px[..3] {
                *c = ((*c as u32 * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
}

/// 绘制文本（CPUI 原生整形 + 字形光栅）。
fn draw_text(f: &mut Frame<'_>, t: &TextSpec) {
    if t.text.is_empty() { return; }
    let bounds = f.bounds();
    let clip = clip_rect(t.clip, bounds);
    let font = match t.weight {
        Some(w) => t.font.weight(FontWeight(w.clamp(100, 900) as u16)),
        None => t.font,
    };
    // GoX 的 TextDraw.y 语义是文本顶部；CPUI frame.text 接收基线。
    // 用 CPUI 自身对该字号的 ascent 做语义转换，保证整形/度量口径不引入偏差。
    let at = if t.baseline_from_top {
        (t.at.0, t.at.1 + f.metrics(font).ascent)
    } else {
        t.at
    };
    f.text(font, at, &t.text, color(t.color), clip);
}

/// 上传纹理的便捷构造（与 gx_gpu::TexUpload 对齐）。
pub fn tex_upload(id: u32, key: u64, w: u32, h: u32, rgba: Vec<u8>) -> TexUpload {
    TexUpload { id, key, w, h, data: std::sync::Arc::new(rgba), premul: true }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn px(s: &Snapshot, x: u32, y: u32) -> [u8; 4] {
        let v = s.pixels[(y * s.width + x) as usize];
        [((v >> 16) & 0xff) as u8, ((v >> 8) & 0xff) as u8, (v & 0xff) as u8, ((v >> 24) & 0xff) as u8]
    }

    #[test]
    fn color_scales_255_to_1() {
        let c = color([255.0, 128.0, 0.0, 255.0]);
        assert!((c.r - 1.0).abs() < 1e-6);
        assert!((c.g - 128.0 / 255.0).abs() < 1e-6);
        assert!((c.a - 1.0).abs() < 1e-6);
    }

    #[test]
    fn offscreen_solid_quad_pixels() {
        let mut r = CpuRenderer::offscreen(8, 8, 1.0, [0.0, 0.0, 0.0, 255.0]).expect("renderer");
        let mut f = GpuFrame::new(8, 8, [0.0, 0.0, 0.0, 255.0]);
        f.quad([2.0, 2.0, 4.0, 4.0], [0.0; 4], [255.0, 0.0, 0.0, 255.0], 0.0, 0.0);
        let snap = r.render(&f).expect("snapshot");
        assert_eq!((snap.width, snap.height), (8, 8));
        assert!(px(snap, 3, 3)[0] > 200, "盒内应红: {:?}", px(snap, 3, 3));
        assert!(px(snap, 0, 0)[0] < 40, "盒外应黑: {:?}", px(snap, 0, 0));
    }

    #[test]
    fn clip_limits_quad() {
        let mut r = CpuRenderer::offscreen(16, 16, 1.0, [0.0, 0.0, 0.0, 255.0]).expect("renderer");
        let mut f = GpuFrame::new(16, 16, [0.0, 0.0, 0.0, 255.0]);
        f.quad([0.0, 0.0, 16.0, 16.0], [0.0, 0.0, 8.0, 16.0], [255.0, 0.0, 0.0, 255.0], 0.0, 0.0);
        let snap = r.render(&f).expect("snapshot");
        assert!(px(snap, 4, 8)[0] > 200, "clip 内着色");
        assert!(px(snap, 12, 8)[0] < 40, "clip 外黑");
    }

    #[test]
    fn rounded_corner_is_transparent() {
        let mut r = CpuRenderer::offscreen(16, 16, 1.0, [0.0, 0.0, 0.0, 255.0]).expect("renderer");
        let mut f = GpuFrame::new(16, 16, [0.0, 0.0, 0.0, 255.0]);
        f.quad([0.0, 0.0, 16.0, 16.0], [0.0; 4], [255.0, 255.0, 255.0, 255.0], 6.0, 0.0);
        let snap = r.render(&f).expect("snapshot");
        assert!(px(snap, 0, 0)[0] < 40, "圆角外黑: {:?}", px(snap, 0, 0));
        assert!(px(snap, 8, 8)[0] > 200, "中心白");
    }

    #[test]
    fn gradient_matches_native_fill_gradient() {
        // 一致性基准：桥接产出的渐变像素 == 直接调用 CPUI 原生 fill_gradient。
        let grad = gx_gpu::Grad {
            dx: 0.0, dy: -1.0,
            stops: vec![
                [0.0, 255.0, 0.0, 0.0, 255.0],
                [1.0, 0.0, 0.0, 255.0, 255.0],
            ],
        };
        let mut through = CpuRenderer::offscreen(10, 100, 1.0, [0.0, 0.0, 0.0, 255.0]).unwrap();
        let mut f = GpuFrame::new(10, 100, [0.0, 0.0, 0.0, 255.0]);
        f.gradient([0.0, 0.0, 10.0, 100.0], [0.0; 4], 0.0, grad.clone());
        let a = through.render(&f).expect("snapshot").pixels.clone();

        let mut native = Renderer::offscreen(10.0, 100.0, 1.0, Color::hex(0)).unwrap();
        native.draw(|fr| {
            let stops: Vec<ColorStop> = grad.stops.iter().map(|s| {
                ColorStop::new(
                    Color { r: s[1] / 255.0, g: s[2] / 255.0, b: s[3] / 255.0, a: s[4] / 255.0 },
                    s[0].clamp(0.0, 1.0),
                )
            }).collect();
            let angle = grad.dx.atan2(-grad.dy).to_degrees();
            fr.fill_gradient(Rect::new(0.0, 0.0, 10.0, 100.0), 0.0,
                GradientShape::Linear(angle), &stops, fr.bounds());
        });
        let b = native.snapshot().unwrap().pixels.clone();
        assert_eq!(a, b, "桥接渐变应与 CPUI 原生 fill_gradient 逐像素一致");
    }

    #[test]
    fn texture_uv_window_sample() {
        let mut r = CpuRenderer::offscreen(8, 8, 1.0, [0.0, 0.0, 0.0, 255.0]).expect("renderer");
        let mut f = GpuFrame::new(8, 8, [0.0, 0.0, 0.0, 255.0]);
        f.uploads.push(tex_upload(1, 1, 8, 8, [255u8, 0, 0, 255].repeat(64)));
        f.tex([0.0, 0.0, 4.0, 4.0], [0.0; 4], 1, [0.0, 0.0, 4.0, 4.0], 0.0, 1.0);
        let snap = r.render(&f).expect("snapshot");
        assert!(px(snap, 2, 2)[0] > 200, "UV 窗口内红: {:?}", px(snap, 2, 2));
        assert!(px(snap, 6, 6)[0] < 40, "区外黑");
    }

    #[test]
    fn unpremultiply_restores_straight_alpha() {
        // 预乘红 50%：RGB=(128,0,0), A=128 → 非预乘应≈(255,0,0,128)。
        let mut px = [128u8, 0, 0, 128];
        unpremultiply(&mut px);
        assert!(px[0] >= 250, "应还原为近纯红: {:?}", px);
        assert_eq!(px[3], 128);
    }

    #[test]
    fn from_gx_top_maps_logical_to_physical() {
        // 逻辑 (10,20) size 12 clip (1,2,30,40) dpr=2 → 物理 (20,40) size 24 clip (2,4,60,80)。
        let s = TextSpec::from_gx_top(
            10.0, 20.0, "Hi", 12.0, Some(700), false,
            (10, 20, 30), 0.5, Some((1.0, 2.0, 30.0, 40.0)), 2.0,
        );
        assert_eq!(s.at, (20.0, 40.0));
        assert_eq!(s.font.size, 24.0);
        assert_eq!(s.font.kind, FontKind::Ui);
        assert_eq!(s.clip, [2.0, 4.0, 60.0, 80.0]);
        assert!((s.color[3] - 127.5).abs() <= 0.5);
        assert!(s.baseline_from_top);
        assert_eq!(s.weight, None, "weight 应在构造时应用到 font，不重复应用");
        assert_eq!(s.font.weight, FontWeight(700));
    }

    #[test]
    fn from_gx_top_no_clip_and_mono() {
        let s = TextSpec::from_gx_top(
            0.0, 0.0, "x", 14.0, None, true, (0, 0, 0), 1.0, None, 1.0,
        );
        assert_eq!(s.clip, [0.0; 4]);
        assert_eq!(s.font.kind, FontKind::Mono);
        assert_eq!(s.color[3], 255.0);
    }

    #[test]
    fn text_renders_ink() {
        let mut r = CpuRenderer::offscreen(120, 40, 1.0, [255.0, 255.0, 255.0, 255.0]).unwrap();
        let f = GpuFrame::new(120, 40, [255.0, 255.0, 255.0, 255.0]);
        let spec = TextSpec::new((4.0, 26.0), "Hello CPUI", Font::ui(16.0), [0.0, 0.0, 0.0, 255.0]);
        let snap = r.render_with_text(&f, &[spec]).expect("snapshot");
        // 文本区内应出现非白像素（墨迹）。
        let mut inked = 0;
        for y in 8..34 { for x in 4..110 { if px(snap, x, y)[0] < 200 { inked += 1; } } }
        assert!(inked > 20, "应渲染出文字墨迹，实际 {} 像素", inked);
    }
}

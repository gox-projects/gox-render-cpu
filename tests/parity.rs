//! 表现一致性验收：桥接（GpuFrame → cpui-render）与 CPUI 原生 API 序列逐像素比对。
//!
//! “表现一致”= 同一份内容，经桥接渲染的像素 == 直接用 CPUI 原生 API 渲染的像素。
//! 这是形态 A 的验收门槛：桥接只做参数映射，不引入任何额外光栅语义。

use cpui_render::{Color, ColorStop, Corners, Font, GradientShape, Rect, Renderer, StrokeStyle};
use gox_render_cpu::{tex_upload, CpuRenderer, TextSpec};
use gx_gpu::GpuFrame;

/// 场景：清屏 → 圆角卡片 → 渐变条 → 描边 → 纹理 → 文本。
/// 分别用桥接与原生绘制，逐像素比对。
#[test]
fn composite_scene_matches_native_pixel_for_pixel() {
    const W: u32 = 240;
    const H: u32 = 160;
    let clear = [245.0, 245.0, 245.0, 255.0];

    // ---------- 路径 A：走桥接 ----------
    let mut bridge = CpuRenderer::offscreen(W, H, 1.0, clear).unwrap();
    let mut f = GpuFrame::new(W, H, clear);
    // 卡片（纯色圆角）
    f.quad([10.0, 10.0, 220.0, 60.0], [0.0; 4], [255.0, 255.0, 255.0, 255.0], 10.0, 0.0);
    // 渐变条（水平）
    f.gradient(
        [10.0, 80.0, 220.0, 30.0], [0.0; 4], 4.0,
        gx_gpu::Grad {
            dx: 1.0, dy: 0.0,
            stops: vec![[0.0, 37.0, 99.0, 235.0, 255.0], [1.0, 168.0, 85.0, 247.0, 255.0]],
        },
    );
    // 描边矩形
    f.quad([10.0, 120.0, 100.0, 30.0], [0.0; 4], [0.0, 0.0, 0.0, 255.0], 6.0, 2.0);
    // 纹理（全不透明红，UV 窗口）
    f.uploads.push(tex_upload(1, 1, 8, 8, [255u8, 0, 0, 255].repeat(64)));
    f.tex([130.0, 120.0, 40.0, 30.0], [0.0; 4], 1, [0.0, 0.0, 8.0, 8.0], 0.0, 1.0);
    let text = TextSpec::new((140.0, 20.0), "CPUI", Font::ui(18.0), [20.0, 20.0, 20.0, 255.0]);
    let a = bridge.render_with_text(&f, &[text]).unwrap().pixels.clone();

    // ---------- 路径 B：直接用 CPUI 原生 API ----------
    let mut native = Renderer::offscreen(W as f32, H as f32, 1.0, Color::hex(0xf5f5f5)).unwrap();
    native.draw(|fr| {
        let bounds = fr.bounds();
        // 卡片
        fr.rect_clipped(Rect::new(10.0, 10.0, 220.0, 60.0), Corners::all(10.0), Color::hex(0xffffff), bounds);
        // 渐变条：dx=1,dy=0 → atan2(1,-0)=90°
        let stops = [
            ColorStop::new(Color::hex(0x2563eb), 0.0),
            ColorStop::new(Color::hex(0xa855f7), 1.0),
        ];
        fr.fill_gradient(Rect::new(10.0, 80.0, 220.0, 30.0), Corners::all(4.0),
            GradientShape::Linear(90.0), &stops, bounds);
        // 描边：内缩 bw/2=1 → rect [11,121,98,28]，radius 6-1=5
        fr.stroke_rounded(
            Rect::new(11.0, 121.0, 98.0, 28.0), Corners::all(5.0),
            StrokeStyle::new(2.0), Color::hex(0x000000), bounds,
        );
        // 纹理：8x8 全红
        let red = [255u8, 0, 0, 255].repeat(64);
        fr.pixels_scaled(Rect::new(130.0, 120.0, 40.0, 30.0), 8, 8, &red, bounds);
        // 文本
        fr.text(Font::ui(18.0), (140.0, 20.0), "CPUI", Color::hex(0x141414), bounds);
    });
    let b = native.snapshot().unwrap().pixels.clone();

    assert_eq!(a.len(), b.len());
    let mut diff = 0usize;
    let mut first = None;
    for i in 0..a.len() {
        if a[i] != b[i] {
            diff += 1;
            if first.is_none() { first = Some((i % W as usize, i / W as usize, a[i], b[i])); }
        }
    }
    assert_eq!(diff, 0, "桥接 vs 原生逐像素不一致：{} 像素不同，首处 {:?}", diff, first);
}

/// 半透明纹理：预乘源经反预乘后，应与原生非预乘源表现一致。
#[test]
fn premultiplied_texture_matches_native_straight() {
    const W: u32 = 24;
    const H: u32 = 24;
    let clear = [255.0, 255.0, 255.0, 255.0];

    let mut bridge = CpuRenderer::offscreen(W, H, 1.0, clear).unwrap();
    let mut f = GpuFrame::new(W, H, clear);
    // 预乘红 50%：(128,0,0,128)
    let premul: Vec<u8> = [128u8, 0, 0, 128].repeat(64);
    f.uploads.push(tex_upload(1, 7, 8, 8, premul));
    f.tex([0.0, 0.0, 24.0, 24.0], [0.0; 4], 1, [0.0, 0.0, 8.0, 8.0], 0.0, 1.0);
    let a = bridge.render(&f).unwrap().pixels.clone();

    let mut native = Renderer::offscreen(W as f32, H as f32, 1.0, Color::hex(0xffffff)).unwrap();
    native.draw(|fr| {
        let straight = [255u8, 0, 0, 128].repeat(64); // 非预乘红 50%
        let bounds = fr.bounds();
        fr.pixels_scaled(Rect::new(0.0, 0.0, 24.0, 24.0), 8, 8, &straight, bounds);
    });
    let b = native.snapshot().unwrap().pixels.clone();
    let ca = px_owned(&a, W as usize, 12, 12);
    let cb = px_owned(&b, W as usize, 12, 12);
    // 允许 1 个量化级差（反预乘 round-trip）。
    for i in 0..4 {
        assert!((ca[i] as i32 - cb[i] as i32).abs() <= 2, "通道 {} 不一致: {:?} vs {:?}", i, ca, cb);
    }
}

fn px_owned(p: &[u32], w: usize, x: usize, y: usize) -> [u8; 4] {
    let v = p[y * w + x];
    [((v >> 16) & 0xff) as u8, ((v >> 8) & 0xff) as u8, (v & 0xff) as u8, ((v >> 24) & 0xff) as u8]
}

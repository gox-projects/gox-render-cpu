//! 走桥接渲染一个复合场景，输出 0xAARRGGBB 原始像素到 stdout（供转 PNG）。
use gox_render_cpu::{tex_upload, CpuRenderer, TextSpec};
use cpui_render::Font;
use gx_gpu::GpuFrame;

fn main() {
    let (w, h): (u32, u32) = (480, 300);
    let clear = [245.0, 245.0, 245.0, 255.0];
    let mut r = CpuRenderer::offscreen(w, h, 1.0, clear).unwrap();
    let mut f = GpuFrame::new(w, h, clear);
    // 标题卡片
    f.quad([20.0, 20.0, 440.0, 70.0], [0.0; 4], [255.0, 255.0, 255.0, 255.0], 14.0, 0.0);
    // 渐变主按钮
    f.gradient([20.0, 110.0, 200.0, 48.0], [0.0; 4], 10.0, gx_gpu::Grad {
        dx: 1.0, dy: 0.0,
        stops: vec![[0.0, 37.0, 99.0, 235.0, 255.0], [1.0, 168.0, 85.0, 247.0, 255.0]],
    });
    // 描边标签
    f.quad([240.0, 110.0, 120.0, 48.0], [0.0; 4], [60.0, 60.0, 60.0, 255.0], 10.0, 2.0);
    // 纹理色块
    f.uploads.push(tex_upload(1, 1, 8, 8, [34u8, 197, 94, 255].repeat(64)));
    f.tex([380.0, 110.0, 80.0, 48.0], [0.0; 4], 1, [0.0, 0.0, 8.0, 8.0], 8.0, 1.0);
    // 圆角小卡
    for i in 0..3 {
        f.quad([20.0 + i as f32 * 150.0, 180.0, 140.0, 90.0], [0.0; 4],
            [255.0, 255.0, 255.0, 255.0], 12.0, 0.0);
    }
    let texts = vec![
        TextSpec::new((40.0, 62.0), "gox-render-cpu  /  CPUI parity", Font::ui(20.0), [24.0, 24.0, 27.0, 255.0]),
        TextSpec::new((36.0, 140.0), "Gradient button", Font::ui(15.0), [255.0, 255.0, 255.0, 255.0]),
        TextSpec::new((252.0, 140.0), "Outline", Font::ui(15.0), [60.0, 60.0, 60.0, 255.0]),
        TextSpec::new((36.0, 232.0), "Bridge == native", Font::ui(14.0), [40.0, 40.0, 40.0, 255.0]),
    ];
    let snap = r.render_with_text(&f, &texts).expect("snapshot");
    use std::io::Write;
    let mut out = std::io::stdout();
    out.write_all(&(snap.width as u32).to_le_bytes()).unwrap();
    out.write_all(&(snap.height as u32).to_le_bytes()).unwrap();
    for &p in &snap.pixels { out.write_all(&p.to_le_bytes()).unwrap(); }
}

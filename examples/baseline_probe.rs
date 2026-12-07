//! 探测 CPUI 文本基线语义：
//! 1) 打印各字号的 Metrics（ascent/descent/cell/...）；
//! 2) 用 frame.text 在已知 baseline 画一条下划线参考线 + 文本，
//!    通过扫描墨迹行确认 frame.text 的 at.y 就是 baseline（字的主体在其上方）。
use cpui_render::{Color, Font, FontKind, Renderer};

fn main() {
    let mut r = Renderer::offscreen(240.0, 100.0, 1.0, Color::hex(0xffffff)).unwrap();
    {
        let fs = r.font_system();
        for &size in &[14.0f32, 16.0, 20.0, 24.0] {
            for kind in [FontKind::Ui, FontKind::Mono] {
                let m = fs.metrics(Font::new(kind, size));
                println!(
                    "kind={:?} size={} ascent={:.3} descent={:.3} cell={:.3} x_height={:.3} cap_height={:.3}",
                    kind, size, m.ascent, m.descent, m.cell, m.x_height, m.cap_height
                );
            }
        }
    }

    // baseline=50 画文本 + 在 y=50 画一条 1px 红色参考线。
    let baseline = 50.0f32;
    r.draw(|f| {
        let clip = f.bounds();
        f.text(Font::ui(20.0), (10.0, baseline), "Hg CPUI", Color::hex(0x000000), clip);
        f.rect_clipped(
            cpui_render::Rect::new(0.0, baseline, 240.0, 1.0),
            0.0,
            Color::hex(0xff0000),
            clip,
        );
    });
    let snap = r.snapshot().unwrap();
    // 逐行统计非白像素，打印墨迹的 y 范围（红色参考线单独标注）。
    for y in 0..snap.height {
        let mut ink = 0u32;
        let mut red = 0u32;
        for x in 0..snap.width {
            let v = snap.pixels[(y * snap.width + x) as usize];
            let rr = (v >> 16) & 0xff;
            let gg = (v >> 8) & 0xff;
            let bb = v & 0xff;
            if rr > 200 && gg < 80 && bb < 80 { red += 1; }
            else if rr < 220 || gg < 220 || bb < 220 { ink += 1; }
        }
        if ink > 0 || red > 0 {
            println!("y={:3} ink={:4} red={:4}", y, ink, red);
        }
    }
}

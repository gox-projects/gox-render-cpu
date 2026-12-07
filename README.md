# gox-render-cpu

GoX 的 **CPU 渲染桥接**（形态 A）：把 GoX 的帧数据模型 `gx_gpu::GpuFrame` 映射为
[CPUI](https://github.com/DEEIX-AI/cpui) 纯渲染层 `cpui-render` 的 `Frame` 绘制调用，
用 CPU 光栅化输出像素。**不依赖 CPUI 的控件层与 winit 事件循环**。

> 形态 A = 直接依赖 crates.io 稳定版 `cpui-render`，不 fork、跟随上游。
> 若后续需要深度改造渲染语义（如原生渐变 API），再升级为 fork（形态 B）。

## 架构

```
GoX 场景树 → paint.rs 生成 GpuFrame（Quad/Tex + clip）
                    │
                    ▼
        gox-render-cpu 桥接（本仓）
        GpuFrame → cpui_render::Frame
                    │
                    ▼
        cpui-render 0.1.4（CPU 光栅：rect/path/text/pixels）
                    │
                    ▼
        Snapshot { pixels: 0xAARRGGBB, w, h }  → 离屏 probe / 截图
```

依赖方向：`gox-render-cpu → { gx_gpu(cpu feature), cpui-render }`。
本仓不依赖 gox-core，可独立编译；`gx_gpu` 仅启用 `cpu` feature（不拉 wgpu）。

## 图元映射

| GoX `GpuFrame` | CPUI `Frame` |
|----------------|--------------|
| `Quad` 纯色 + radius | `rect_corners(rect, [r;4], color, clip)` |
| `Quad` 渐变 | 桥接层光栅化线性渐变 → `pixels_scaled`（见下） |
| `Quad` 描边环 (border>0) | `stroke_path(rounded_path, StrokeStyle::new(bw))` |
| `Tex` (UV 窗口 + alpha) | UV 行切片 → `pixels_scaled` + `with_opacity` |
| `clip` `[x,y,w,h]` | `frame.within(clip, ..)` |

### 渐变（0.1.4 无原生渐变 API）

crates.io 的 `cpui-render 0.1.4` 没有 `GradientShape`/`ColorStop`，因此线性渐变在
桥接层按 `t = 0.5 + (px·d)/(2·line_len)` 逐像素采样色标（`line_len` 用
`gx_gpu::gradient_line_len`，与 GX 两后端同公式），生成 RGBA 后交 `pixels_scaled`。

## 口径对齐

- **颜色**：GX 用 `[f32;4]` 0..255，CPUI `Color` 用 0..1 非预乘 → 除以 255。
- **渐变方向**：CSS 单位向量 (dx,dy)，0°上=(0,-1)，90°右=(1,0)。
- **裁剪**：`clip.w<=0` 表示无裁剪，用帧边界兜底。
- **纹理**：按 (id,key) 去重，帧末淘汰未引用纹理（与 GX 两后端同口径）。

## 使用

```rust
use gox_render_cpu::CpuRenderer;
use gx_gpu::GpuFrame;

let mut r = CpuRenderer::offscreen(800, 600, 1.0, [16.0, 24.0, 48.0, 255.0])?;
let mut f = GpuFrame::new(800, 600, [16.0, 24.0, 48.0, 255.0]);
f.quad([10.0, 10.0, 100.0, 40.0], [0.0; 4], [255.0, 255.0, 255.0, 255.0], 8.0, 0.0);
let snapshot = r.render(&f).expect("offscreen frame");
// snapshot.pixels: Vec<u32> (0xAARRGGBB), width/height 为物理像素
```

## 构建与测试

```bash
cargo test        # 7 项：颜色/渐变/插值/纯色/裁剪/圆角/纹理 UV
cargo build --release
```

## 已知边界

- 渐变是桥接层软件采样（非 CPUI 原生 API），圆角渐变当前为矩形贴图（圆角渐变场景少）。
- 描边环为 CSS 内侧描边的近似（沿内缩 bw/2 中心线描 bw 宽），1px 级差异可接受。
- 文本需通过 `renderer_mut()` 另接 GX 的文本计划（FrameText），本仓只覆盖 GpuFrame 图元。
- 本仓不提供 C ABI / `app.Backend` 实现；那是桥接之上的接入层职责。

## 许可证

Apache-2.0。依赖 `cpui-render`（Apache-2.0，渲染层派生自 Winc，同 Apache-2.0）。
本仓不使用 CPUI 名称或 logo，遵守其 `TRADEMARKS.md`。

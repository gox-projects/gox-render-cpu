# gox-render-cpu

GoX 的 **CPU 渲染桥接**（形态 A）：把 GoX 的帧数据模型 `gx_gpu::GpuFrame` 映射为
[CPUI](https://github.com/DEEIX-AI/cpui) 纯渲染层 `cpui-render` 的 `Frame` 绘制调用，
用 CPU 光栅化输出像素。**不依赖 CPUI 的控件层与 winit 事件循环**。

> 形态 A = 跟随上游、不 fork。`cpui-render` 用 GitHub **dev 分支**（git 依赖），
> 因为 crates.io 0.1.4 缺渐变/描边圆角/原生文本 API，做不到与 CPUI 表现一致。
> **验收门槛**：桥接渲染与 CPUI 原生 API 逐像素一致（见 `tests/parity.rs`）。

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

依赖方向：`gox-render-cpu → { gx_gpu(cpu feature), cpui-render(dev) }`。
本仓不依赖 gox-core，可独立编译；`gx_gpu` 仅启用 `cpu` feature（不拉 wgpu）。
`cpui-render` 走上游 dev 分支（git 依赖），首次构建需联网拉取。

## 图元映射

| GoX `GpuFrame` | CPUI `Frame` |
|----------------|--------------|
| `Quad` 纯色 + radius | `rect_corners(rect, [r;4], color, clip)` |
| `Quad` 渐变 | 桥接层光栅化线性渐变 → `pixels_scaled`（见下） |
| `Quad` 描边环 (border>0) | `stroke_path(rounded_path, StrokeStyle::new(bw))` |
| `Tex` (UV 窗口 + alpha) | UV 行切片 → `pixels_scaled` + `with_opacity` |
| `clip` `[x,y,w,h]` | `frame.within(clip, ..)` |

### 表现一致性（验收门槛）

桥接只做**参数映射 + 原生 API 直调**，不引入额外光栅语义：

- 颜色 `[f32;4]`/255 → `Color`；渐变方向 (dx,dy) → `atan2(dx,-dy)` 角度 → `fill_gradient`。
- 纹理：`TexUpload.premul` 为真时先反预乘（CPUI `pixels_scaled` 期望非预乘）。
- `tests/parity.rs` 证明：复合场景（圆角/渐变/描边/纹理/文本）与 CPUI 原生 API
  序列**逐像素一致**，半透明纹理亦一致。

> 早期曾用 crates.io 0.1.4 + 自研渐变光栅化；因 0.1.4 无原生渐变/描边圆角/文本 API，
> 无法与 CPUI 表现一致，已改为上游 dev 分支 + 原生 API。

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
cargo test                    # 10 项：8 单元 + 2 一致性（parity）
cargo run --release --example demo   # 输出复合场景 0xAARRGGBB 像素
cargo build --release
```

## 已知边界

- 描边环用 CPUI `stroke_rounded` 沿内缩 bw/2 中心线描 bw 宽近似 CSS 内侧描边（1px 级差异）。
- 文本通过 `TextSpec` 列表接入（由调用方把 GX 的 FrameText 转成 TextSpec），用 CPUI 原生整形。
- 本仓不提供 C ABI / `app.Backend` 实现；那是桥接之上的接入层职责。

## 许可证

Apache-2.0。依赖 `cpui-render`（Apache-2.0，渲染层派生自 Winc，同 Apache-2.0）。
本仓不使用 CPUI 名称或 logo，遵守其 `TRADEMARKS.md`。

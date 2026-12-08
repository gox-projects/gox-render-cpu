# gox-render-cpu

GoX 的 **CPU 渲染桥接**（形态 A）：把 GoX 的帧数据模型 `gx_gpu::GpuFrame` 映射为
[CPUI](https://github.com/DEEIX-AI/cpui) 纯渲染层 `cpui-render` 的 `Frame` 绘制调用，
用 CPU 光栅化输出像素。**不依赖 CPUI 的控件层与 winit 事件循环**。

> 形态 A = 跟随上游、不 fork。`cpui-render` 用 GitHub **dev 分支**（git 依赖），
> 因为 crates.io 0.1.4 缺渐变/描边圆角/原生文本 API，做不到与 CPUI 表现一致。
> **验收门槛**：桥接渲染与 CPUI 原生 API 逐像素一致（见 `tests/parity.rs`）。

## 架构

```
GoX 场景树 → Renderer::prepare() → GpuFrame（Quad/Tex + clip）
                                       │
                    TextDraw ──来自同源 DisplayList ──┐
                                       │             │
                                       ▼             ▼
        gox-render-cpu 桥接（本仓）：GpuFrame → cpui_render::Frame
                                       │  + TextSpec（文本）
                                       ▼
        cpui-render (dev 分支) 原生 API：rect_clipped / fill_gradient /
                                  stroke_rounded / pixels_scaled / text
                                       │
                                       ▼
        Snapshot { pixels: 0xAARRGGBB, w, h }  → CPU 离屏 probe / 截图
```

依赖方向：`gox-render-cpu → { gx_gpu(cpu feature), cpui-render(dev) }`。
本仓不依赖 gox-core，可独立编译；`gx_gpu` 仅启用 `cpu` feature（不拉 wgpu）。
`cpui-render` 走上游 dev 分支（git 依赖），首次构建需联网拉取。

## 图元映射

| GoX `GpuFrame` | CPUI `Frame` |
|----------------|--------------|
| `Quad` 纯色 + radius | `rect_clipped(rect, Corners::all(r), color, clip)` |
| `Quad` 渐变 | `fill_gradient(rect, corners, Linear(angle), stops, clip)`（原生） |
| `Quad` 描边环 (border>0) | `stroke_rounded(内缩 rect, corners, StrokeStyle::new(bw), color, clip)` |
| `Tex` (UV 窗口 + alpha) | UV 行切片 → `pixels_scaled` + `with_opacity`；预乘源先反预乘 |
| `TextDraw` (logical x/y/size) | `TextSpec::from_gx_top` → 物理坐标 + `frame.text(baseline)` |
| `clip` `[x,y,w,h]` | CPUI `Rect`，`w<=0` 用帧边界兜底 |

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
cargo test                    # 12 项：10 单元 + 2 一致性（parity）
cargo run --release --example demo   # 输出复合场景 0xAARRGGBB 像素
cargo build --release
```

## 接入层（GoX 后端）

本仓只做桥接；接入在 `gox-backend`：

- `gx_offscreen_render_scene_cpu` C ABI：与 wgpu 版同源的场景帧 → `Renderer::prepare()`
  得 `GpuFrame`，末端的形状 + 文本交给本桥接渲染，输出 RGBA8888。
- Go 侧 `CPUIProbeDriver`（`rust/go/cpui_driver.go`）：模仿 `GPUProbeDriver` 实现
  `probe.AppDriver`，渲染走上述 C ABI，模式声明为 `cpu-raster`、后端名
  `rust-cpui-offscreen`。`RenderCPU()`/`RenderGPU()` 可对同场景双渲染对照。
- 文本坐标：`TextDraw.x/y/size` 是逻辑值，`from_gx_top` 乘 dpr 变物理；GoX 的
  `TextDraw.y` 是顶部，绘制时按 CPUI 该字号的 `ascent` 下移到 `frame.text` 的基线。
- **完整后端 `CPUIBackend`（`rust/go/cpui_backend.go`）**：实现 `app.Backend` 及可选接口，
  可 `app.Use(rustbackend.NewCPUIBackend())` 注入驱动真实窗口应用（后端名 `rust-cpui`）。
  `NewWindow` 复用同一个 `*Window`（仅置 `cpuMode=true`），窗口/事件/输入/平台/诊断全部复用。
  Rust 侧 `gx_window_new_cpui` 让 `RedrawRequested` 走 `prepare()` → `cpu_text_specs()` →
  `CpuRenderer::render_with_text()` → softbuffer `present()`，像素不经 wgpu surface 直写窗口
  （CPU 模式用 `OffscreenProvider` 构造 Renderer，跳过 surface 创建，无 GPU/Xvfb 下不崩溃）。
  **默认休眠**：gox-backend 的 CPUI 代码统一 `cfg(feature="cpui")`（Rust）+ build tag
  `gox_cpui`（Go），避免 CI 未检出本独立仓时默认构建失败；Go 侧经 `cpuWindowNew` 钩子
  隔离建窗符号。启用：检出本仓到 gox-backend 同级 → 恢复 optional path 依赖 + `cpui`
  feature → `cargo build --release --lib --features cpui` → `go -tags gox_cpui`。双模式均实测通过。

### 一致性验收（`rust/go/cpui_parity_test.go`）

| 场景 | 结论 |
|------|------|
| 纯色图元 CPUI vs GPU | 内部区域 0 差异；最外 1px 边缘 GPU WGSL SDF 柔化 vs CPUI 硬边（固有差异） |
| 文本 "CPUI 123" | 墨迹 bbox 完全一致 (1,7,84,20)；2.44% 像素差异来自 HarfRust vs glyphon 抗锯齿/度量 |
| 桥接 vs CPUI 原生 API | `tests/parity.rs` 复合场景逐像素一致 |

## 已知边界

- 描边环用 CPUI `stroke_rounded` 沿内缩 bw/2 中心线描 bw 宽近似 CSS 内侧描边（1px 级差异）。
- 文本用 CPUI HarfRust/Skrifa，与 GPU 后端 glyphon/cosmic-text 字体度量不同：位置/包围盒
  一致，但字形抗锯齿不做逐像素承诺（实测差异约 2.4%）。
- `prepare()` 仍用 GPU adapter 构造 Renderer 做场景解析（离屏 probe 模式无 adapter 返回错误码 2）。
  完整 CPUIBackend 的 CPU 模式跳过 wgpu surface 创建与 present（softbuffer 上屏），但仍构造
  adapter/device 供 `prepare()` 解析；严格「零 GPU device」需把解析链从 Renderer 剥离，属可选优化。

## 许可证

Apache-2.0。依赖 `cpui-render`（Apache-2.0，渲染层派生自 Winc，同 Apache-2.0）。
本仓不使用 CPUI 名称或 logo，遵守其 `TRADEMARKS.md`。

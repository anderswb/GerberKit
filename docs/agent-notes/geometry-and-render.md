# Agent Notes: Geometry, GPU Rendering & Golden Tests (`pcb-geom`, `pcb-render`, `pcb-diff`)

Read this note when editing `crates/pcb-geom`, `crates/pcb-render`, or `crates/pcb-diff`.

## `i64` nm, `i_overlay 9` & Lossless Regions
- **`i_overlay 9` Range & API:**
  - Integer inputs must stay within `[-2^(N-2), 2^(N-2)-1]` — for `Overlay<i32>`, validate rebased coordinates against `±(2^30 - 1)` (`±1.07 m`), not `i32::MAX`.
  - Use `ring.simplify(FillRule::NonZero, IntOverlayOptions::<u64>::default())` and `Overlay::<i32>::from_subj_and_clip(&a, &b).overlay(OverlayRule::..., FillRule::NonZero)`.
- **`i64` nm ↔ `i32` Rebasing:** `pcb-ir` stores coordinates in `i64` nanometers (`1 nm` resolution). Always rebase contours relative to their local `i64` bbox center before casting to `i_overlay`'s `i32` coordinates and restore the `i64` offset afterward (prevents overflow on `+1000 mm` far-origin boards).
- **Lossless `Region` + Two-Step `G36/G37` Union:** Store lossless exact line+arc `Contour`s in `pcb-ir::Region`. Normalize per consumer tolerance (`0.5–1 µm` GPU, `≤ 50–100 nm` DRC) by simplifying **each `D02`-separated contour individually** via `FillRule::NonZero` first (preserving cut-ins), then unioning across contours (required for Ucamco §4.10.4.3 opposite-wound overlapping contours).
- When linearizing `ContourSegment::Arc`, always short-circuit `!full_circle && start == end` (valid `G74` 0° arc) before sweep-angle wrapping so it never expands into a spurious 360° circle.

## `wgpu` Shaders, Pipelines & GPU Backends
- WGSL has no `@builtin(sample_pos)` — use `@interpolate(perspective, sample)` (NOT `@builtin(sample_mask)`, which crashes Intel Windows Vulkan drivers like Iris Xe `101.7088` inside `vkCreateGraphicsPipelines` on Naga SPIR-V). Always verify shader/pipeline changes on **both** Intel iGPU (Vulkan + DX12) and discrete GPU — `HeadlessRenderer` defaults to `HighPerformance` and will miss Intel-only Vulkan crashes.
- `pcb-render` uses a single-pass reverse-order `TextureFormat::Stencil8` renderer (`1x` during interactive pan/zoom, `4x` MSAA when settled / headless) into linear `Rgba8Unorm` (`StoreOp::Discard` on MSAA/stencil), reserving stencil bit 7 (`0x80`) for `BoardProfile` and bits `0..6` (`1..=127`, with fullscreen stencil-reset for `>127` layers) for per-layer slots. Avoid per-layer offscreen `R8Unorm` passes (bandwidth-bound even when empty), and prefer `Stencil8` over `Depth24PlusStencil8` (cuts stencil bandwidth 4× and halves `4x` MSAA time on MX550).
- **Realistic 2D PCB Preview (`RenderMode::Realistic2D`):** Reuses the same single-pass `Rgba8Unorm` + `Stencil8` target via additive channel packing (`BlendFactor::One` + `BlendFactor::One`: `R` = outer copper, `G` = solder mask opening, `B` = silkscreen, `A` = `BoardProfile` / `board.bbox` substrate minus stencil-punched piercing drills/routs) and shades in `realistic.wgsl` (linearizing sRGB material colors when `target_format.is_srgb()`). Respect solder mask `file_polarity` inverted between `Negative` (standard openings → resist film everywhere else) and `Positive` (resist film → openings everywhere else), always clipped to the PCB border via `A`. Changing material presets updates only `RealisticMaterialUniform` without re-rasterizing geometry. Keep `realistic_pipelines_compile_on_all_available_gpu_backends` testing every non-CPU `wgpu` adapter.
- Keep `eframe` on default `PowerPreference::None` (do not hardcode `HighPerformance`): with single-pass `Stencil8`, Intel Iris Xe Vulkan is 2.2×–2.7× faster than 64-bit/16-ROP laptop dGPUs (MX550) and avoids Optimus copy latency.
- Spatial culling & shaders: Morton-sort and chunk (`256` items) large contiguous same-polarity `SdfRun` and macro `MeshRun` batches, coalescing adjacent visible chunks during reverse-order `collect_block_ops`; use tight oriented `SDF_ARC` quads; blit `resolved_color` via `textureLoad` indexed by `in.uv * textureDimensions(resolved_tex)` (not raw `@builtin(position)`, since `egui-wgpu` uses non-zero viewport offsets).
- Use `cull_mode: None` on the transformed region/macro mesh pipeline for odd-parity mirrored instances.
- Render `C,0` strokes/pins on `Outline`/`Component`/`VScore` layers as cosmetic 1–2 px screen-space hairlines/markers.

## Golden Render Tests
- Ucamco's 8 golden `.png` files are binary `(255, 92, 38)` on `(0, 0, 0)` with arbitrary margins: compare by cropping each golden PNG to its non-black content bbox, rendering the Gerber world bbox to that exact pixel span, binarizing, and checking IoU + 1-px edge tolerance.

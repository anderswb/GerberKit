# GUI Design Mockups (Exploratory Ideas — Not Final Truth)

> [!NOTE]
> These HTML files are **interactive design mockups and visual ideas only — not the final truth or a pixel-for-pixel specification.**
>
> The actual desktop application (`crates/pcb-ui`) is a native Rust + `egui` / `wgpu` application. Implementing agents should treat [SPEC.md](../SPEC.md) and [MILESTONE_1.md](../MILESTONE_1.md) as the authoritative functional specification, and use these mockups as a visual reference for layout hierarchy, density, and interaction patterns while adapting controls idiomatically to `egui`.

## Files

- [`gui_mockups.html`](./gui_mockups.html) — Open directly in any modern browser to explore interactive layout concepts:
  - **Concept D · Hybrid Workbench (Chosen Direction):** Slim left activity rail + collapsible compact left drawer with single-line layer rows that expand on click for full metadata/opacity, full top toolbar with `File → Import…` review dialog, center viewport with single-click + `Tab` / double-click overlapping-feature disambiguation, collapsible bottom Diagnostics drawer, permanent right Inspector / DRC dock, and bottom status bar.
  - **Concepts A, B, C:** Earlier layout explorations kept for historical context and comparison.

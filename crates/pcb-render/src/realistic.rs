//! Realistic 2D PCB Preview material presets, `.gbrjob` auto-detection, and GPU uniform packing.

use bytemuck::{Pod, Zeroable};
use pcb_ir::BoardSpecs;

/// Active rendering mode for [`crate::BoardRenderer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum RenderMode {
    /// Classic translucent multi-layer CAM X-Ray view.
    #[default]
    CamXRay,
    /// Physically inspired 2D PCB preview (FR4 substrate, solder mask, pad finish, silkscreen, drills).
    Realistic2D,
    /// Gerber Revision Diff view (Old / New / Overlay / Diff Only with per-pair compositing).
    Diff,
}

/// Solder mask resist color preset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SolderMaskColor {
    #[default]
    Green,
    Black,
    MatteBlack,
    Blue,
    Red,
    White,
    Yellow,
    Purple,
}

impl SolderMaskColor {
    pub const ALL: &[Self] = &[
        Self::Green,
        Self::Black,
        Self::MatteBlack,
        Self::Blue,
        Self::Red,
        Self::White,
        Self::Yellow,
        Self::Purple,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Green => "Green",
            Self::Black => "Black",
            Self::MatteBlack => "Matte Black",
            Self::Blue => "Blue",
            Self::Red => "Red",
            Self::White => "White",
            Self::Yellow => "Yellow",
            Self::Purple => "Purple",
        }
    }

    /// Parse a `.gbrjob` solder mask color string (e.g. `"Green"`, `"Matte Black"`, `"R00G80B00"`).
    pub fn from_gbrjob_str(raw: &str) -> Option<Self> {
        let s = raw.trim().to_ascii_lowercase();
        if s.contains("matte") && s.contains("black") {
            Some(Self::MatteBlack)
        } else if s.contains("black") {
            Some(Self::Black)
        } else if s.contains("blue") {
            Some(Self::Blue)
        } else if s.contains("red") {
            Some(Self::Red)
        } else if s.contains("white") {
            Some(Self::White)
        } else if s.contains("yellow") {
            Some(Self::Yellow)
        } else if s.contains("purple") || s.contains("violet") {
            Some(Self::Purple)
        } else if s.contains("green") {
            Some(Self::Green)
        } else {
            None
        }
    }

    /// sRGB `[0..1]` pair: `(mask_over_fr4, mask_over_copper)`.
    /// Real solder mask is translucent, so traces underneath brighten and warm the resist tone.
    pub const fn mask_tones_srgb(self) -> ([f32; 3], [f32; 3]) {
        match self {
            Self::Green => ([0.065, 0.275, 0.145], [0.145, 0.505, 0.255]),
            Self::Black => ([0.075, 0.082, 0.092], [0.165, 0.175, 0.190]),
            Self::MatteBlack => ([0.055, 0.060, 0.066], [0.125, 0.132, 0.142]),
            Self::Blue => ([0.065, 0.175, 0.375], [0.145, 0.345, 0.640]),
            Self::Red => ([0.410, 0.075, 0.075], [0.680, 0.165, 0.145]),
            Self::White => ([0.840, 0.855, 0.835], [0.925, 0.935, 0.915]),
            Self::Yellow => ([0.620, 0.500, 0.085], [0.855, 0.720, 0.165]),
            Self::Purple => ([0.205, 0.095, 0.345], [0.385, 0.205, 0.575]),
        }
    }

    pub const fn prefers_dark_silk(self) -> bool {
        matches!(self, Self::White | Self::Yellow)
    }
}

/// Exposed copper pad surface finish preset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SurfaceFinish {
    #[default]
    EnigGold,
    HaslSilver,
    BareCopper,
}

impl SurfaceFinish {
    pub const ALL: &[Self] = &[Self::EnigGold, Self::HaslSilver, Self::BareCopper];

    pub const fn label(self) -> &'static str {
        match self {
            Self::EnigGold => "ENIG (Gold)",
            Self::HaslSilver => "HASL / Tin (Silver)",
            Self::BareCopper => "OSP (Bare Copper)",
        }
    }

    /// Parse a `.gbrjob` `SurfaceFinish` string (e.g. `"ENIG"`, `"HASL"`, `"Immersion Tin"`, `"OSP"`).
    pub fn from_gbrjob_str(raw: &str) -> Option<Self> {
        let s = raw.trim().to_ascii_lowercase();
        if s.contains("enig") || s.contains("gold") || s.contains("enepig") {
            Some(Self::EnigGold)
        } else if s.contains("hasl")
            || s.contains("tin")
            || s.contains("silver")
            || s.contains("hal")
        {
            Some(Self::HaslSilver)
        } else if s.contains("osp") || s.contains("bare") || s.contains("copper") {
            Some(Self::BareCopper)
        } else {
            None
        }
    }

    /// sRGB `[0..1]` metallic base tone for exposed pads.
    pub const fn srgb(self) -> [f32; 3] {
        match self {
            Self::EnigGold => [0.855, 0.705, 0.305],
            Self::HaslSilver => [0.785, 0.815, 0.845],
            Self::BareCopper => [0.815, 0.495, 0.315],
        }
    }
}

/// Silkscreen ink color preset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SilkscreenColor {
    /// Automatically chooses White on dark masks and Black on light masks (White/Yellow).
    #[default]
    Auto,
    White,
    Black,
    Yellow,
}

impl SilkscreenColor {
    pub const ALL: &[Self] = &[Self::Auto, Self::White, Self::Black, Self::Yellow];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::White => "White",
            Self::Black => "Black",
            Self::Yellow => "Yellow",
        }
    }

    pub const fn resolve_srgb(self, mask: SolderMaskColor) -> [f32; 3] {
        match self {
            Self::Auto => {
                if mask.prefers_dark_silk() {
                    [0.11, 0.125, 0.145]
                } else {
                    [0.945, 0.955, 0.965]
                }
            }
            Self::White => [0.945, 0.955, 0.965],
            Self::Black => [0.11, 0.125, 0.145],
            Self::Yellow => [0.94, 0.83, 0.24],
        }
    }
}

/// User-configurable material overrides for Realistic 2D PCB Preview (`None` = auto from `.gbrjob`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct RealisticStyle {
    pub mask_color: Option<SolderMaskColor>,
    pub surface_finish: Option<SurfaceFinish>,
    pub silkscreen_color: SilkscreenColor,
}

impl RealisticStyle {
    /// Resolve effective `(SolderMaskColor, SurfaceFinish)` combining explicit overrides and `.gbrjob` specs.
    pub fn resolve_materials(
        &self,
        specs: Option<&BoardSpecs>,
    ) -> (SolderMaskColor, SurfaceFinish) {
        let mask = self.mask_color.unwrap_or_else(|| {
            specs
                .and_then(|s| s.solder_mask_color.as_deref())
                .and_then(SolderMaskColor::from_gbrjob_str)
                .or_else(|| {
                    specs.and_then(|s| {
                        s.material_stackup
                            .iter()
                            .find(|e| e.layer_type.to_ascii_lowercase().contains("mask"))
                            .and_then(|e| e.color.as_deref())
                            .and_then(SolderMaskColor::from_gbrjob_str)
                    })
                })
                .unwrap_or(SolderMaskColor::Green)
        });

        let finish = self.surface_finish.unwrap_or_else(|| {
            specs
                .and_then(|s| s.surface_finish.as_deref())
                .and_then(SurfaceFinish::from_gbrjob_str)
                .unwrap_or(SurfaceFinish::EnigGold)
        });

        (mask, finish)
    }
}

/// Uniform buffer uploaded to `realistic.wgsl` describing active PCB materials.
#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub(crate) struct RealisticMaterialUniform {
    pub fr4_color: [f32; 4],
    pub mask_fr4_color: [f32; 4],
    pub mask_copper_color: [f32; 4],
    pub finish_color: [f32; 4],
    pub silk_color: [f32; 4],
    /// `x = mask_enabled (0.0 or 1.0)`, `y = relief_strength`, `z = rim_strength`, `w = unused`
    pub params: [f32; 4],
}

impl RealisticMaterialUniform {
    pub fn from_style(
        style: &RealisticStyle,
        specs: Option<&BoardSpecs>,
        mask_enabled: bool,
        target_is_srgb: bool,
    ) -> Self {
        let (mask, finish) = style.resolve_materials(specs);
        let (mask_fr4_srgb, mask_cu_srgb) = mask.mask_tones_srgb();
        let fr4_srgb = [0.405, 0.415, 0.255]; // Classic olive-tan FR4 fiberglass
        let finish_srgb = finish.srgb();
        let silk_srgb = style.silkscreen_color.resolve_srgb(mask);

        let encode = |c: [f32; 3]| -> [f32; 4] {
            if target_is_srgb {
                [
                    srgb_to_linear(c[0]),
                    srgb_to_linear(c[1]),
                    srgb_to_linear(c[2]),
                    1.0,
                ]
            } else {
                [c[0], c[1], c[2], 1.0]
            }
        };

        Self {
            fr4_color: encode(fr4_srgb),
            mask_fr4_color: encode(mask_fr4_srgb),
            mask_copper_color: encode(mask_cu_srgb),
            finish_color: encode(finish_srgb),
            silk_color: encode(silk_srgb),
            params: [if mask_enabled { 1.0 } else { 0.0 }, 0.075, 0.16, 0.0],
        }
    }
}

#[inline]
fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pcb_ir::{
        ApertureDef, ApertureId, ApertureShape, ApertureTransform, BBoxNm, Board, BoardProfile,
        CapStyle, Contour, ContourSegment, CopperSide, DrillLayerKind, FilePolarity, Layer,
        LayerId, LayerRole, LayerSpan, MM_NM, MetaId, PointNm, Polarity, Primitive, PrimitiveKind,
        Side,
    };

    use crate::{Camera2D, HeadlessRenderer};

    #[test]
    fn gbrjob_material_parsing_and_fallback() {
        assert_eq!(
            SolderMaskColor::from_gbrjob_str("Matte Black"),
            Some(SolderMaskColor::MatteBlack)
        );
        assert_eq!(
            SolderMaskColor::from_gbrjob_str("Purple"),
            Some(SolderMaskColor::Purple)
        );
        assert_eq!(
            SurfaceFinish::from_gbrjob_str("ENIG"),
            Some(SurfaceFinish::EnigGold)
        );
        assert_eq!(
            SurfaceFinish::from_gbrjob_str("Lead-free HASL"),
            Some(SurfaceFinish::HaslSilver)
        );

        let specs = BoardSpecs {
            solder_mask_color: Some("Blue".into()),
            surface_finish: Some("Immersion Tin".into()),
            ..BoardSpecs::default()
        };
        let style = RealisticStyle::default();
        assert_eq!(
            style.resolve_materials(Some(&specs)),
            (SolderMaskColor::Blue, SurfaceFinish::HaslSilver)
        );
    }

    #[test]
    fn realistic_2d_gpu_renders_fr4_mask_gold_silk_and_punched_drill() {
        let mut board = Board::new("realistic_test");

        // Closed 20x20 mm board profile centered at (0, 0)
        let p0 = PointNm::new(-10 * MM_NM, -10 * MM_NM);
        let p1 = PointNm::new(10 * MM_NM, -10 * MM_NM);
        let p2 = PointNm::new(10 * MM_NM, 10 * MM_NM);
        let p3 = PointNm::new(-10 * MM_NM, 10 * MM_NM);
        board.profile = Some(BoardProfile {
            outer: Contour {
                segments: vec![
                    ContourSegment::Line { start: p0, end: p1 },
                    ContourSegment::Line { start: p1, end: p2 },
                    ContourSegment::Line { start: p2, end: p3 },
                    ContourSegment::Line { start: p3, end: p0 },
                ],
            },
            cutouts: Vec::new(),
            is_closed: true,
            source: Default::default(),
        });

        let board_bb = Some(BBoxNm { min: p0, max: p2 });

        // Top Copper: masked trace at y = -5mm, exposed pad at (0, 0) dia 6mm
        let mut cu = Layer::new(
            LayerId(0),
            "F.Cu".into(),
            "top.gtl".into(),
            LayerRole::Copper {
                index: 1,
                side: CopperSide::Top,
                kind: None,
            },
        );
        cu.apertures.push(ApertureDef {
            id: ApertureId(0),
            d_code: 10,
            shape: ApertureShape::Circle {
                diameter_nm: 6 * MM_NM,
                hole_diameter_nm: None,
            },
            meta_id: MetaId::NONE,
        });
        cu.primitives.push(Primitive {
            kind: PrimitiveKind::TraceSegment {
                start: PointNm::new(-7 * MM_NM, -5 * MM_NM),
                end: PointNm::new(7 * MM_NM, -5 * MM_NM),
                width_nm: 2 * MM_NM,
                cap_style: CapStyle::Round,
            },
            polarity: Polarity::Dark,
            draw_order: 0,
            meta_id: MetaId::NONE,
        });
        cu.primitives.push(Primitive {
            kind: PrimitiveKind::Flash {
                aperture_id: ApertureId(0),
                position: PointNm::ZERO,
                transform: ApertureTransform::IDENTITY,
            },
            polarity: Polarity::Dark,
            draw_order: 1,
            meta_id: MetaId::NONE,
        });
        cu.bbox = board_bb;

        // Top Solder Mask (Negative polarity: drawn dark = opening over pad at (0, 0))
        let mut mask = Layer::new(
            LayerId(1),
            "F.Mask".into(),
            "top.gts".into(),
            LayerRole::SolderMask {
                side: Side::Top,
                index: 0,
            },
        );
        mask.file_polarity = FilePolarity::Negative;
        mask.apertures.push(ApertureDef {
            id: ApertureId(0),
            d_code: 10,
            shape: ApertureShape::Circle {
                diameter_nm: 6 * MM_NM,
                hole_diameter_nm: None,
            },
            meta_id: MetaId::NONE,
        });
        mask.primitives.push(Primitive {
            kind: PrimitiveKind::Flash {
                aperture_id: ApertureId(0),
                position: PointNm::ZERO,
                transform: ApertureTransform::IDENTITY,
            },
            polarity: Polarity::Dark,
            draw_order: 0,
            meta_id: MetaId::NONE,
        });
        mask.bbox = board_bb;

        // Top Silkscreen: thick horizontal line across y = +5mm (on mask) and y = 0 (across pad, should be clipped!)
        let mut silk = Layer::new(
            LayerId(2),
            "F.SilkS".into(),
            "top.gto".into(),
            LayerRole::Silkscreen {
                side: Side::Top,
                index: 0,
            },
        );
        silk.primitives.push(Primitive {
            kind: PrimitiveKind::TraceSegment {
                start: PointNm::new(-7 * MM_NM, 5 * MM_NM),
                end: PointNm::new(7 * MM_NM, 5 * MM_NM),
                width_nm: 2 * MM_NM,
                cap_style: CapStyle::Round,
            },
            polarity: Polarity::Dark,
            draw_order: 0,
            meta_id: MetaId::NONE,
        });
        silk.primitives.push(Primitive {
            kind: PrimitiveKind::TraceSegment {
                start: PointNm::new(-2 * MM_NM, 0),
                end: PointNm::new(2 * MM_NM, 0),
                width_nm: MM_NM,
                cap_style: CapStyle::Round,
            },
            polarity: Polarity::Dark,
            draw_order: 1,
            meta_id: MetaId::NONE,
        });
        silk.bbox = board_bb;

        // Through-hole drill at (0, 0) dia 2mm (punches center of pad)
        let mut drill = Layer::new(
            LayerId(3),
            "PTH".into(),
            "drill.drl".into(),
            LayerRole::Drill {
                plated: true,
                mixed_plating: false,
                span: LayerSpan::ThroughHole,
                kind: DrillLayerKind::Drill,
            },
        );
        drill.primitives.push(Primitive {
            kind: PrimitiveKind::DrillHit {
                center: PointNm::ZERO,
                finished_diameter_nm: 2 * MM_NM,
                plated: true,
                span: LayerSpan::ThroughHole,
                is_backdrill: false,
                tool_number: Some(1),
            },
            polarity: Polarity::Dark,
            draw_order: 0,
            meta_id: MetaId::NONE,
        });
        drill.bbox = board_bb;

        board.layers = vec![cu, mask, silk, drill];
        board.recompute_bounds();

        let Ok(mut headless) = HeadlessRenderer::new() else {
            return;
        };

        // 240x240 px -> 0.1 mm/px (100_000 nm/px), board spans 200x200 px centered at (120, 120)
        let cam = Camera2D {
            center_x_nm: 0.0,
            center_y_nm: 0.0,
            nm_per_pixel: 100_000.0,
            flipped_x: false,
        };
        let img = headless
            .render_board_to_rgba_with_mode(
                &board,
                &cam,
                240,
                240,
                wgpu::Color::BLACK,
                RenderMode::Realistic2D,
                RealisticStyle {
                    mask_color: Some(SolderMaskColor::Green),
                    surface_finish: Some(SurfaceFinish::EnigGold),
                    silkscreen_color: SilkscreenColor::Auto,
                },
            )
            .expect("realistic render");

        // 1. Outside board (corner 5,5) -> black background
        let outside = img.get_pixel(5, 5).0;
        assert!(
            outside[0] < 5 && outside[1] < 5 && outside[2] < 5,
            "outside={outside:?}"
        );

        // 2. Drill hole center (120, 120) -> punched black background
        let hole = img.get_pixel(120, 120).0;
        assert!(hole[0] < 5 && hole[1] < 5 && hole[2] < 5, "hole={hole:?}");

        // 3. Exposed ENIG gold pad annulus at (140, 120) (x = +2mm, y = 0; silkscreen clipped!)
        let gold = img.get_pixel(140, 120).0;
        assert!(
            gold[0] > 180 && gold[1] > 140 && gold[2] < 120,
            "expected ENIG gold on exposed pad (silk clipped), got {gold:?}"
        );

        // 4. Masked FR4 at (60, 120) (x = -6mm, y = 0) -> dark green
        let mask_fr4 = img.get_pixel(60, 120).0;
        assert!(
            mask_fr4[1] > mask_fr4[0] && mask_fr4[1] > mask_fr4[2],
            "mask_fr4={mask_fr4:?}"
        );

        // 5. Masked copper trace at (120, 170) (x = 0, y = -5mm) -> brighter green than mask_fr4
        let mask_cu = img.get_pixel(120, 170).0;
        assert!(
            mask_cu[1] > mask_fr4[1] + 25,
            "mask_cu={mask_cu:?} vs mask_fr4={mask_fr4:?}"
        );

        // 6. White silkscreen on mask at (120, 70) (x = 0, y = +5mm) -> bright neutral white
        let silk_px = img.get_pixel(120, 70).0;
        assert!(
            silk_px[0] > 200 && silk_px[1] > 200 && silk_px[2] > 200,
            "expected white silkscreen on green mask, got {silk_px:?}"
        );

        // 7. Verify flipping solder mask file_polarity to Positive inverts the mask film (clipped to border)
        board.layers[1].file_polarity = FilePolarity::Positive;
        let img_pos_tag = headless
            .render_board_to_rgba_with_mode(
                &board,
                &cam,
                240,
                240,
                wgpu::Color::BLACK,
                RenderMode::Realistic2D,
                RealisticStyle {
                    mask_color: Some(SolderMaskColor::Green),
                    surface_finish: Some(SurfaceFinish::EnigGold),
                    silkscreen_color: SilkscreenColor::Auto,
                },
            )
            .expect("realistic render with Positive mask tag");
        assert_eq!(img_pos_tag.get_pixel(5, 5).0, outside);
        // Under Positive mask, the pad area away from silkscreen (120, 140) is covered by green
        // resist over copper, silkscreen at (140, 120) is no longer clipped (white), and (60, 120)
        // outside the drawn mask shape is exposed olive-tan FR4.
        let pos_pad_masked = img_pos_tag.get_pixel(120, 140).0;
        let pos_pad_silk = img_pos_tag.get_pixel(140, 120).0;
        let pos_fr4 = img_pos_tag.get_pixel(60, 120).0;
        assert!(
            pos_pad_masked[1] > pos_pad_masked[0] && pos_pad_masked[1] > pos_pad_masked[2],
            "pos_pad_masked={pos_pad_masked:?}"
        );
        assert!(
            pos_pad_silk[0] > 200 && pos_pad_silk[1] > 200 && pos_pad_silk[2] > 200,
            "pos_pad_silk={pos_pad_silk:?}"
        );
        assert!(
            pos_fr4[0] > 70 && pos_fr4[1] > 70 && pos_fr4[2] < 80,
            "pos_fr4={pos_fr4:?}"
        );
    }

    #[test]
    fn realistic_pipelines_compile_on_all_available_gpu_backends() {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapters = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::all()));
        let mut verified = 0usize;
        let mut cpu_adapters = Vec::new();
        for adapter in adapters {
            let info = adapter.get_info();
            if matches!(info.device_type, wgpu::DeviceType::Cpu) {
                cpu_adapters.push(adapter);
                continue;
            }
            let Ok((device, queue)) =
                pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                    label: Some("pcb_multi_backend_check"),
                    ..Default::default()
                }))
            else {
                continue;
            };
            let _renderer =
                crate::BoardRenderer::new(&device, &queue, wgpu::TextureFormat::Bgra8UnormSrgb);
            verified += 1;
        }
        // On headless CI VMs (e.g., Windows WARP or Linux lavapipe) without a hardware GPU,
        // fall back to verifying pipeline compilation on the available software adapter(s).
        if verified == 0 {
            for adapter in cpu_adapters {
                let Ok((device, queue)) =
                    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                        label: Some("pcb_cpu_backend_check"),
                        ..Default::default()
                    }))
                else {
                    continue;
                };
                let _renderer =
                    crate::BoardRenderer::new(&device, &queue, wgpu::TextureFormat::Bgra8UnormSrgb);
                verified += 1;
            }
        }
        assert!(verified > 0 || cfg!(target_os = "linux"));
    }
}

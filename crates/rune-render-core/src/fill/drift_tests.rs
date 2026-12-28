//! Unit and GPU readback tests for `FillDrift`, `Renderer::fill_drift`, and
//! `Renderer::fill_drift_with_text`.

use super::FillDrift;

#[test]
fn zero_masks_and_unavailable_are_distinguishable_from_exact_agreement() {
    let empty = FillDrift::default();
    assert!(!empty.has_comparisons());
    assert!(empty.is_complete());
    assert!(!empty.is_exact());

    let exact = FillDrift {
        masks: 12,
        texels: 1024,
        off_by: [0; 3],
        max: 0,
        unavailable: 0,
    };
    assert!(exact.has_comparisons());
    assert!(exact.is_complete());
    assert!(exact.is_exact());

    let partial_unavailable = FillDrift {
        masks: 12,
        texels: 1024,
        off_by: [0; 3],
        max: 0,
        unavailable: 1,
    };
    assert!(partial_unavailable.has_comparisons());
    assert!(!partial_unavailable.is_complete());
    assert!(!partial_unavailable.is_exact());

    let all_unavailable = FillDrift {
        masks: 0,
        texels: 0,
        off_by: [0; 3],
        max: 0,
        unavailable: 7,
    };
    assert!(!all_unavailable.has_comparisons());
    assert!(!all_unavailable.is_complete());
    assert!(!all_unavailable.is_exact());

    let drifted = FillDrift {
        masks: 12,
        texels: 1024,
        off_by: [1, 0, 0],
        max: 1,
        unavailable: 0,
    };
    assert!(drifted.has_comparisons());
    assert!(drifted.is_complete());
    assert!(!drifted.is_exact());

    // `release_cpu_outlines` must gate on explicit `RUNE_FILL_DRIFT` (`fill_drift_enabled()`),
    // NOT `atlas_copy_src()` (which is unconditionally `true` under `#[cfg(test)]`).
    let mut atlas = rune_text::Atlas::new();
    atlas.outlines = rune_text::outline::OutlineStore::from_texels(vec![
        [1u32; 4];
        rune_text::outline::WIDTH as usize + 4
    ]);
    atlas.outlines.drain_dirty_rects(|_, _, _, _, _| {});
    crate::Renderer::release_cpu_outlines(&mut atlas, false);
    if cfg!(target_vendor = "apple")
        || super::fill_drift_enabled()
        || rune_text::fill_bench::is_recording()
    {
        assert_eq!(atlas.outlines.backing(), rune_text::OutlineBacking::Cpu);
    } else {
        assert_eq!(
            atlas.outlines.backing(),
            rune_text::OutlineBacking::Gpu,
            "release_cpu_outlines must still switch to OutlineBacking::Gpu in #[cfg(test)] when RUNE_FILL_DRIFT and RUNE_FILL_RECORD are unset",
        );
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn real_test_device_and_queue() -> Option<(rune_gpu::Device, rune_gpu::Queue)> {
    let instance = rune_gpu::Instance::new(rune_gpu::InstanceDescriptor::new_without_display_handle());
    let adapter = rune_core::task::block_on(
        instance.request_adapter(&rune_gpu::RequestAdapterOptions::default()),
    )
    .ok()?;
    if adapter.get_info().backend == rune_gpu::Backend::Noop {
        return None;
    }
    rune_core::task::block_on(adapter.request_device(&rune_gpu::DeviceDescriptor::default())).ok()
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn fill_drift_after_outline_release_reports_unavailable_regenerates_clean_and_catches_tampered_texels() {
    let Some((device, queue)) = real_test_device_and_queue() else {
        return;
    };
    // Explicitly request Windfoil (`classic = false`) so macOS does not start in `Uber::Classic`
    // (`Support::Untried`, which fills masks on CPU instead of queueing GPU fills), and check
    // Windfoil availability before rasterizing.
    let Ok(mut renderer) = crate::Renderer::try_create(&device, crate::OFFSCREEN_FORMAT, false)
    else {
        return;
    };
    if !matches!(renderer.uber, crate::variant::Uber::Windfoil { .. }) {
        return;
    }
    // Force hardware GPU FillPass path even on software CI adapters (WARP / lavapipe) while
    // skipping only `wgpu::Backend::Noop` above.
    renderer.set_software_adapter_for_test(false);
    if !renderer.atlas.usage().contains(rune_gpu::TextureUsages::RENDER_ATTACHMENT) {
        renderer.atlas =
            crate::Renderer::atlas_texture(&device, true, crate::ATLAS_PAGE0_START_ROWS).into();
        renderer.rebind_all(&device);
    }

    let mut text = rune_text::TextSystem::default();
    let _ = text.set_respect_user_font_smoothing(false);
    text.set_font_smoothing(rune_text::FontSmoothing::WindfoilChromium);
    renderer.attach_text(&mut text.atlas);

    let mut quads = Vec::new();
    for &(size, line) in &[
        (14.0f32, "GPU fill drift baseline 0123456789!"),
        (24.0f32, "Second shelf ABCDEFG"),
    ] {
        let style = rune_core::TextStyle::new(size, 400.0);
        let layout = text.layout_rich(line, &[], style, 1.0, None);
        quads.clear();
        text.glyphs_for_layout(&layout, 1.0, [0.0, 0.0], true, &mut quads);
    }
    assert!(text.atlas.has_pending_fills(), "expected Windfoil pending fills");

    // 1. Upload outlines and run GPU FillPass while retaining CPU outlines (`retain_cpu = true`).
    renderer.prepare_inner_impl(
        &device,
        &queue,
        &mut text.atlas,
        &[],
        (256, 256),
        false,
        false,
        true,
        false,
        true,
        false,
    );
    assert_eq!(text.atlas.outlines.backing(), rune_text::OutlineBacking::Cpu);

    let retained = renderer.fill_drift(&device, &queue, &text.atlas);
    assert!(retained.has_comparisons(), "expected compared GPU-filled masks");
    assert!(retained.is_complete(), "retained CPU outlines must report 0 unavailable masks");
    assert!(retained.texels > 0);
    assert!(
        retained.max <= 1 && retained.off_by[1] == 0 && retained.off_by[2] == 0,
        "retained GPU-vs-CPU fill drift should be at most 1 rounding level, got {retained:?}",
    );

    // 2. Drop CPU outline texels (`OutlineBacking::Gpu`): `fill_drift` must report every mask as
    //    `unavailable` instead of comparing against blank CPU references, while
    //    `fill_drift_with_text` reconstructs the exact CPU reference and matches `retained`.
    text.atlas.outlines.drain_dirty_rects(|_, _, _, _, _| {});
    assert!(!text.atlas.outlines.set_backing(rune_text::OutlineBacking::Gpu));
    assert_eq!(text.atlas.outlines.cpu_texel_bytes(), 0);

    let released = renderer.fill_drift(&device, &queue, &text.atlas);
    assert_eq!(released.masks, 0, "dropped CPU outlines must not compare against blank masks");
    assert_eq!(released.texels, 0);
    assert_eq!(released.max, 0);
    assert_eq!(released.off_by, [0; 3]);
    assert_eq!(released.unavailable, retained.masks);
    assert!(!released.has_comparisons());
    assert!(!released.is_complete());
    assert!(!released.is_exact());

    let regenerated = renderer.fill_drift_with_text(&device, &queue, &text);
    assert_eq!(
        regenerated, retained,
        "fill_drift_with_text after OutlineBacking::Gpu drop must match retained fill_drift identically",
    );

    // 3. Tamper with one filled glyph mask in the GPU atlas (`^ 0xFF`) and verify
    //    `fill_drift_with_text` catches the corruption instead of silently reporting clean.
    let (reconstructed_fills, unavail) = text.gpu_fills_reconstructed();
    assert_eq!(unavail, 0);
    let (page, [x, y, w, h], cpu) = reconstructed_fills
        .into_iter()
        .find(|(_, _, bytes)| bytes.iter().any(|&b| b > 0))
        .expect("expected at least one non-blank reconstructed glyph mask");
    let target: &rune_gpu::Texture = if page == 0 {
        renderer.atlas.as_ref()
    } else {
        renderer.atlas_pages[usize::from(page) - 1].0.as_ref()
    };
    let inverted: Vec<u8> = cpu.iter().map(|&b| b ^ 0xFF).collect();
    queue.write_texture(
        rune_gpu::TexelCopyTextureInfo {
            texture: target,
            mip_level: 0,
            origin: rune_gpu::Origin3d { x, y, z: 0 },
            aspect: rune_gpu::TextureAspect::All,
        },
        &inverted,
        rune_gpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(w),
            rows_per_image: Some(h),
        },
        rune_gpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
    );

    let tampered = renderer.fill_drift_with_text(&device, &queue, &text);
    assert_eq!(tampered.masks, retained.masks);
    assert_eq!(tampered.unavailable, 0);
    assert!(
        tampered.max >= 128 && tampered.off_by[2] > 0,
        "tampered GPU atlas texels must be caught by fill_drift_with_text, got {tampered:?}",
    );
    assert!(!tampered.is_exact());
}
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn fill_drift_zero_a1_monotone_quad_matches_cpu_without_citardauq_sign_flip() {
    let Some((device, queue)) = real_test_device_and_queue() else {
        return;
    };
    let Ok(mut renderer) = crate::Renderer::try_create(&device, crate::OFFSCREEN_FORMAT, false)
    else {
        return;
    };
    if !matches!(renderer.uber, crate::variant::Uber::Windfoil { .. }) {
        return;
    }
    renderer.set_software_adapter_for_test(false);
    if !renderer.atlas.usage().contains(rune_gpu::TextureUsages::RENDER_ATTACHMENT) {
        renderer.atlas =
            crate::Renderer::atlas_texture(&device, true, crate::ATLAS_PAGE0_START_ROWS).into();
        renderer.rebind_all(&device);
    }

    // Exact `CascadiaCode.ttf` `'6'` (`ppem = 22.0`) vertical-tangent quadratic (`p0.x == p1.x`,
    // `0x43af45d1`) where `350.54544 * (22/2048)` is inexact in f32 (diff = 8.94e-8), plus its
    // 90-degree transpose (`p0.y == p1.y`) and a straight closing edge for each closed contour.
    let f = f32::to_bits;
    let x_eq = f32::from_bits(0x43af_45d1);
    let y0 = 661.8182_f32;
    let y1 = 1184.0_f32;
    let x2 = 984.7273_f32;
    let y2 = 1210.1818_f32;
    let texels = vec![
        [0u32; 4], // sentinel at index 0
        // Record 1: vertical initial tangent (`p0.x == p1.x`, `a1.x == 0`), 1 band (2 elements).
        [2, 1, f(y0), 0],
        [3, 2, 0, 0],
        [f(x_eq), f(y0), f(x_eq), f(y1)],
        [f(x2), f(y2), 0x22, f(x2)],
        [f(x2), f(y2), f(x2), f(0.5 * (y0 + y2))],
        [f(x2), f(y0), 0x44, f(x2)],
        // Record 7: horizontal initial tangent (`p0.y == p1.y`, `a1.y == 0`), 1 band (2 elements).
        [8, 1, f(x_eq), 0],
        [9, 2, 0, 0],
        [f(y0), f(x_eq), f(y1), f(x_eq)],
        [f(y2), f(x2), 0x22, f(y2)],
        [f(y2), f(x2), f(y2), f(0.5 * (x_eq + x2))],
        [f(y2), f(x_eq), 0x44, f(y2)],
    ];

    let mut atlas = rune_text::Atlas::new();
    atlas.outlines = rune_text::outline::OutlineStore::from_texels(texels);
    renderer.attach_text(&mut atlas);

    let scale = 22.0_f32 / 2048.0_f32;
    let mut queued = Vec::with_capacity(16);
    let mut expected = Vec::with_capacity(16);
    let mut cursor_x = 1u32;
    for &(record, pen_y, w, h) in &[(1u32, 16.0_f32, 13u32, 18u32), (7u32, 13.0_f32, 16u32, 15u32)] {
        for &subpx in &[0u8, 15, 30, 45] {
            let phase_x = f32::from(subpx) / 60.0;
            for &radius in &[0.0_f32, 0.27_f32] {
                let fill = rune_paint::atlas::Fill {
                    record,
                    hint: 0,
                    scale,
                    radius,
                    pen: [phase_x, pen_y],
                    coverage: 0,
                };
                let rect = [cursor_x, 1, w, h];
                let mut cpu = Vec::with_capacity((w * h) as usize);
                rune_text::outline::fill_mask(&atlas.outlines, &fill, [cursor_x, 1], w, h, &mut cpu);
                queued.push(rune_paint::atlas::QueuedFill { rect, fill });
                expected.push((0u16, rect, cpu));
                cursor_x += w + 2;
            }
        }
    }

    let staging = renderer.uploads.staging(&device, &queue);
    let _ = renderer.upload_outlines(&device, &staging, &mut atlas);
    renderer.ensure_fill_pass(&device);
    let ranges = {
        let crate::variant::Uber::Windfoil { fill, .. } = &mut renderer.uber else {
            return;
        };
        if !fill.is_ready() {
            return;
        }
        fill.stage(&device, &staging, &[(0, queued)])
    };
    let mut encoder = device.create_command_encoder(&Default::default());
    staging.flush(&mut encoder);
    {
        let crate::variant::Uber::Windfoil { fill, .. } = &renderer.uber else {
            return;
        };
        fill.encode(&mut encoder, &[(0, renderer.atlas.as_ref(), ranges[0].1.clone())]);
    }
    queue.submit([encoder.finish()]);

    let drift = renderer.compare_gpu_fills(&device, &queue, expected, 0);
    assert!(drift.has_comparisons() && drift.is_complete(), "incomplete drift: {drift:?}");
    assert_eq!(drift.masks, 16, "expected all 16 synthetic zero-a1 masks compared");
    assert!(
        drift.max <= 1 && drift.off_by[1] == 0 && drift.off_by[2] == 0,
        "zero-a1 monotone quadratic drifted on GPU FillPass (Citardauq sign flip?): {drift:?}",
    );
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn fill_drift_slug_straight_diagonal_avoids_quadratic_cancellation() {
    let Some((device, queue)) = real_test_device_and_queue() else {
        return;
    };
    let Ok(mut renderer) = crate::Renderer::try_create(&device, crate::OFFSCREEN_FORMAT, false)
    else {
        return;
    };
    if !matches!(renderer.uber, crate::variant::Uber::Windfoil { .. }) {
        return;
    }
    renderer.set_software_adapter_for_test(false);
    if !renderer.atlas.usage().contains(rune_gpu::TextureUsages::RENDER_ATTACHMENT) {
        renderer.atlas =
            crate::Renderer::atlas_texture(&device, true, crate::ATLAS_PAGE0_START_ROWS).into();
        renderer.rebind_all(&device);
    }

    // Closed diagonal parallelogram (`p1 = (p0 + p2) * 0.5` in font units) matching the straight
    // diagonal strokes of `v`, `y`, `w`, `Z`, `K`. At ~40 px scale, subtracting `local` produces
    // `|a2| ~ 2e-6..8e-6` in f32, which sent the naive quadratic in `outline_root` into
    // catastrophic cancellation on hardware GPUs (Apple AGX / Borealis).
    let f = f32::to_bits;
    let pts: [([f32; 2], [f32; 2]); 4] = [
        ([120.0, 720.0], [360.0, 0.0]),
        ([360.0, 0.0], [500.0, 0.0]),
        ([500.0, 0.0], [260.0, 720.0]),
        ([260.0, 720.0], [120.0, 720.0]),
    ];
    let mut texels = vec![
        [0u32; 4],            // sentinel at index 0
        [2, 1, f(0.0), 0],    // record 1: 1 band covering the whole contour
        [3, 4, 0, 0],         // band 0: 4 pieces starting at texel 3
    ];
    for (p0, p2) in pts {
        let p1 = [0.5 * (p0[0] + p2[0]), 0.5 * (p0[1] + p2[1])];
        let max_x = p0[0].max(p2[0]);
        texels.push([f(p0[0]), f(p0[1]), f(p1[0]), f(p1[1])]);
        texels.push([f(p2[0]), f(p2[1]), 0x00, f(max_x)]);
    }

    let mut atlas = rune_text::Atlas::new();
    atlas.outlines = rune_text::outline::OutlineStore::from_texels(texels);
    renderer.attach_text(&mut atlas);

    let scale = 44.0_f32 / 720.0_f32;
    let (w, h) = (40u32, 48u32);
    let mut queued = Vec::with_capacity(4);
    let mut refs = Vec::with_capacity(4);
    let mut cursor_x = 1u32;
    for &subpx in &[0u8, 15, 30, 45] {
        let phase_x = f32::from(subpx) / 60.0;
        let base_fill = rune_paint::atlas::Fill {
            record: 1,
            hint: 0,
            scale,
            radius: 0.0,
            pen: [phase_x + 2.0, 46.0],
            coverage: 0,
        };
        let slug_fill = rune_paint::atlas::Fill {
            coverage: rune_paint::shader_consts::OUTLINE_MODE_SLUG,
            ..base_fill
        };
        let rect = [cursor_x, 1, w, h];
        let mut cpu = Vec::with_capacity((w * h) as usize);
        rune_text::outline::fill_mask(&atlas.outlines, &base_fill, [cursor_x, 1], w, h, &mut cpu);
        queued.push(rune_paint::atlas::QueuedFill { rect, fill: slug_fill });
        refs.push((0u16, rect, cpu));
        cursor_x += w + 2;
    }

    let staging = renderer.uploads.staging(&device, &queue);
    let _ = renderer.upload_outlines(&device, &staging, &mut atlas);
    renderer.ensure_fill_pass(&device);
    let ranges = {
        let crate::variant::Uber::Windfoil { fill, .. } = &mut renderer.uber else {
            return;
        };
        if !fill.is_ready() {
            return;
        }
        fill.stage(&device, &staging, &[(0, queued)])
    };
    let mut encoder = device.create_command_encoder(&Default::default());
    staging.flush(&mut encoder);
    {
        let crate::variant::Uber::Windfoil { fill, .. } = &renderer.uber else {
            return;
        };
        fill.encode(&mut encoder, &[(0, renderer.atlas.as_ref(), ranges[0].1.clone())]);
    }
    queue.submit([encoder.finish()]);

    // Read back GPU Slug masks from atlas page 0 and verify every solid interior/exterior pixel
    // (3x3 uniform neighborhood in the analytic CPU reference) matches without root-cancellation
    // streaks.
    let rows = renderer.atlas.height();
    let stride = crate::ATLAS_SIZE;
    let buf_size = u64::from(stride) * u64::from(rows);
    let readback = device.create_buffer(&rune_gpu::BufferDescriptor {
        label: Some("slug diagonal readback"),
        size: buf_size,
        usage: rune_gpu::BufferUsages::COPY_DST | rune_gpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut rb_enc = device.create_command_encoder(&Default::default());
    rb_enc.copy_texture_to_buffer(
        renderer.atlas.as_image_copy(),
        rune_gpu::TexelCopyBufferInfo {
            buffer: &readback,
            layout: rune_gpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(stride),
                rows_per_image: Some(rows),
            },
        },
        rune_gpu::Extent3d {
            width: stride,
            height: rows,
            depth_or_array_layers: 1,
        },
    );
    queue.submit([rb_enc.finish()]);
    let slice = readback.slice(..);
    slice.map_async(rune_gpu::MapMode::Read, |_| {});
    rune_gpu::health::poll(&device, rune_gpu::PollType::wait_indefinitely()).expect("poll");
    let atlas_bytes = slice.get_mapped_range().expect("mapped").to_vec();
    readback.unmap();

    let mut bad_interior_or_exterior = 0usize;
    let mut max_flat_diff = 0u8;
    let mut solid_interior_checked = 0usize;
    for &(_page, [x, y, rw, rh], ref cpu) in &refs {
        let (rw_u, rh_u) = (rw as usize, rh as usize);
        for py in 1..rh_u - 1 {
            for px in 1..rw_u - 1 {
                let center = cpu[py * rw_u + px];
                let mut uniform = true;
                for dy in -1isize..=1 {
                    for dx in -1isize..=1 {
                        let nb = cpu[(py as isize + dy) as usize * rw_u + (px as isize + dx) as usize];
                        if nb != center {
                            uniform = false;
                            break;
                        }
                    }
                    if !uniform {
                        break;
                    }
                }
                if uniform {
                    if center == 255 {
                        solid_interior_checked += 1;
                    }
                    let g = atlas_bytes[((y + py as u32) * stride + x + px as u32) as usize];
                    let d = g.abs_diff(center);
                    max_flat_diff = max_flat_diff.max(d);
                    if d > 2 {
                        bad_interior_or_exterior += 1;
                    }
                }
            }
        }
    }
    assert!(solid_interior_checked > 50, "expected solid interior pixels in diagonal test shape");
    assert_eq!(
        bad_interior_or_exterior, 0,
        "Slug GPU FillPass produced {bad_interior_or_exterior} corrupted solid interior/exterior pixels (max diff {max_flat_diff}) on straight diagonal stroke",
    );
}

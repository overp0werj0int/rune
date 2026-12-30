use std::f32::consts::FRAC_PI_2;

use super::{Scene, Target, paint};

#[test]
fn rotated_text_label_paints_on_the_cpu() {
    use crate::{Cx, El, Env, Runtime, col, row, text};
    fn view(rotate: &bool, _: &mut Cx<bool>) -> El {
        let label = text("Time");
        // In a row, the label is only as wide as its text, so it turns about the text's centre.
        col().padding(24.0).child(row().child(if *rotate { label.rotate(FRAC_PI_2) } else { label }))
    }
    // The extent of the pixels that aren't the clear colour: (width, height).
    let extent = |rotate: bool| {
        let (w, h) = (200u32, 120u32);
        let mut rt = Runtime::new(rotate, view, (w as f32, h as f32), Env::new(true, 1.0));
        super::attach_text(&mut rt.text.atlas);
        rt.frame(0.0);
        super::fill_masks(&mut rt.text.atlas, 1);
        let scene = Scene::new(&rt.instances, &rt.text.atlas, &rt.images, (w, h), rt.clear_color());
        assert_eq!(scene.needs_gpu(), None, "rotate = {rotate}");
        let mut px = vec![0u8; (w * h * 4) as usize];
        paint(&scene, &mut Target::new(&mut px, w, h), 1).expect("the CPU paints the frame");
        let bg = [px[0], px[1], px[2], px[3]];
        let mut b = [u32::MAX, u32::MAX, 0, 0];
        for y in 0..h {
            for x in 0..w {
                let at = ((y * w + x) * 4) as usize;
                if px[at..at + 4] != bg { b = [b[0].min(x), b[1].min(y), b[2].max(x + 1), b[3].max(y + 1)]; }
            }
        }
        assert!(b[2] > b[0], "rotate = {rotate}: the label drew");
        (b[2] - b[0], b[3] - b[1])
    };
    let (upright, rotated) = (extent(false), extent(true));
    assert!(upright.0 > upright.1, "{upright:?}");
    assert!(rotated.1 > rotated.0, "{rotated:?}");
    assert!(rotated.0.abs_diff(upright.1) <= 1 && rotated.1.abs_diff(upright.0) <= 1, "{upright:?} turned is {rotated:?}");
}

#[test]
fn orthogonal_rotation_snaps_pivot_to_texel_exact_lattice_across_scales() {
    use std::f32::consts::PI;
    use crate::{Color, Cx, Env, Runtime, el, text};
    use crate::render::LayerTransform;

    // 1. Quarter-turns (+/-90 deg) at fractional pivot coordinates across 1x, 1.5x, and 2x
    //    (including 2x at a 0.25 pt offset -> 0.5 px on one axis, 0.0 px on the other) must
    //    snap onto the texel-exact lattice where both `px + py` and `px - py` are integers.
    for &(scale, x, y, w, h, angle) in &[
        (1.0_f32, 20.5_f32, 10.0_f32, 32.0_f32, 16.0_f32, FRAC_PI_2),
        (1.0, 20.0, 10.0, 33.0, 16.0, -FRAC_PI_2),
        (1.5, 20.0, 10.0, 33.0, 16.0, FRAC_PI_2),
        (2.0, 20.25, 10.0, 32.0, 16.0, FRAC_PI_2),
        (2.0, 20.0, 10.25, 32.0, 16.0, -FRAC_PI_2),
    ] {
        let mut rt = Runtime::new(
            (x, y, w, h, angle),
            |&(x, y, w, h, a), _: &mut Cx<_>| {
                el().size(120.0, 120.0).child(
                    text("Still thinking").absolute(x, y).size(w, h).rotate(a),
                )
            },
            (120.0, 120.0),
            Env::new(true, scale),
        );
        rt.frame(0.0);
        let pivot = rt.instances.iter().find_map(|inst| match inst.layer_transform() {
            Some(LayerTransform::Rotate { pivot, .. }) => Some(pivot),
            _ => None,
        }).expect("quarter-turn text emits LayerTransform::Rotate");
        assert_eq!(
            (pivot[0] + pivot[1]).fract(), 0.0,
            "scale={scale} angle={angle} pivot={pivot:?}: px+py must be integer"
        );
        assert_eq!(
            (pivot[0] - pivot[1]).fract(), 0.0,
            "scale={scale} angle={angle} pivot={pivot:?}: px-py must be integer"
        );
    }

    // 2. Half-turn (180 deg) snaps each pivot axis to a half-pixel multiple (`2*p` integer).
    let mut rt_pi = Runtime::new(
        (),
        |_, _: &mut Cx<()>| {
            el().size(120.0, 120.0).child(
                text("Flip").absolute(20.125, 10.375).size(32.0, 16.0).rotate(PI),
            )
        },
        (120.0, 120.0),
        Env::new(true, 2.0),
    );
    rt_pi.frame(0.0);
    let pi_pivot = rt_pi.instances.iter().find_map(|inst| match inst.layer_transform() {
        Some(LayerTransform::Rotate { pivot, .. }) => Some(pivot),
        _ => None,
    }).expect("180-deg text emits LayerTransform::Rotate");
    assert_eq!((pi_pivot[0] * 2.0).fract(), 0.0, "180-deg pivot.x={pi_pivot:?}");
    assert_eq!((pi_pivot[1] * 2.0).fract(), 0.0, "180-deg pivot.y={pi_pivot:?}");

    // 3. Non-orthogonal angle and `pixel_snap(false)` preserve exact unsnapped pivot.
    let mut rt_optout = Runtime::new(
        (),
        |_, _: &mut Cx<()>| {
            el().size(120.0, 120.0)
                .child(text("A").absolute(20.25, 10.0).size(32.0, 16.0).rotate(FRAC_PI_2).pixel_snap(false))
                .child(text("B").absolute(20.25, 40.0).size(32.0, 16.0).rotate(0.35))
        },
        (120.0, 120.0),
        Env::new(true, 2.0),
    );
    rt_optout.frame(0.0);
    let pivots: Vec<[f32; 2]> = rt_optout.instances.iter().filter_map(|inst| match inst.layer_transform() {
        Some(LayerTransform::Rotate { pivot, .. }) => Some(pivot),
        _ => None,
    }).collect();
    assert_eq!(pivots.len(), 2);
    assert!((pivots[0][0] - (20.25 + 16.0) * 2.0).abs() < 1e-4, "pixel_snap(false) must not snap: {:?}", pivots[0]);
    assert!((pivots[1][0] - (20.25 + 16.0) * 2.0).abs() < 1e-4, "non-orthogonal angle must not snap: {:?}", pivots[1]);

    // 4. Pixel proof: crisp 1px horizontal bars on integer device-pixel rows inside a 90-deg
    //    rotated layer whose raw pivot has fractional parity (`(26.5, 26.0)` at 1x and
    //    `(52.5, 52.0)` at 2x) must rotate into crisp vertical bars with full 255 peak and
    //    zero bilinear blur halos.
    for &(scale, box_w) in &[(1.0_f32, 13.0_f32), (2.0_f32, 12.5_f32)] {
        let (lw, lh) = (80.0_f32, 80.0_f32);
        let (pw, ph) = ((lw * scale) as u32, (lh * scale) as u32);
        let mut rt = Runtime::new(
            (lw, lh, box_w),
            |&(lw, lh, box_w), _: &mut Cx<(f32, f32, f32)>| {
                // Two children prevent direct-shape fast path so the offscreen turned layer runs.
                el().size(lw, lh).fill(Color::BLACK).child(
                    el().absolute(20.0, 20.0).size(box_w, 12.0).rotate(FRAC_PI_2)
                        .child(el().absolute(0.0, 5.0).size(12.0, 1.0).fill(Color::WHITE))
                        .child(el().absolute(0.0, 9.0).size(12.0, 1.0).fill(Color::WHITE)),
                )
            },
            (lw, lh),
            Env::new(true, scale),
        );
        rt.frame(0.0);
        let scene = Scene::new(&rt.instances, &rt.text.atlas, &rt.images, (pw, ph), rt.clear_color());
        assert_eq!(scene.needs_gpu(), None);
        let mut px = vec![0u8; (pw * ph * 4) as usize];
        paint(&scene, &mut Target::new(&mut px, pw, ph), 1).expect("cpu paint");
        let mut peaks = 0usize;
        let mut blurred = 0usize;
        for chunk in px.chunks_exact(4) {
            let r = chunk[2];
            if r == 255 {
                peaks += 1;
            } else if r > 0 {
                blurred += 1;
            }
        }
        assert!(peaks >= (24.0 * scale * scale) as usize, "scale={scale}: rotated bars must hit full 255 (peaks={peaks}, blurred={blurred})");
        assert_eq!(blurred, 0, "scale={scale}: orthogonal rotated layer must have zero bilinear blur halos (peaks={peaks}, blurred={blurred})");
    }
}

//! Short, frame-clocked transitions. Sample each visible track every frame;
//! keys absent for a frame are forgotten, including already-closed panes.
use eframe::egui::{Context, Id, cache::FramePublisher};
use std::hash::Hash;

const REDUCED: &str = "mars.motion.reduced";

/// Set before drawing. Reducing motion also ends any in-flight transitions.
pub fn set_reduced(ctx: &Context, reduced: bool) {
    ctx.data_mut(|data| data.insert_temp(Id::new(REDUCED), reduced));
}

/// Fraction of an open modal (0..=1). Continue sampling while it closes.
pub fn slide(ctx: &Context, id: impl Hash, open: bool) -> f32 {
    let (_, alpha) = transition(ctx, Id::new(("mars.slide", id)), false, open, 0.180);
    if open { alpha } else { 1. - alpha }
}

/// Highlight weight for a pane's active or ready state. Use stable IDs per effect.
pub fn highlight(ctx: &Context, id: impl Hash, active: bool) -> f32 {
    let (_, alpha) = transition(ctx, Id::new(("mars.highlight", id)), active, active, 0.120);
    if active { alpha } else { 1. - alpha }
}

/// Returns (outgoing key, incoming opacity). The outgoing layer, if painted,
/// should be non-interactive with opacity 1 - alpha. The first view starts fully visible.
pub fn crossfade<K: Copy + Eq + Send + Sync + 'static>(
    ctx: &Context,
    id: impl Hash,
    current: K,
) -> (Option<K>, f32) {
    transition(ctx, Id::new(("mars.fade", id)), current, current, 0.150)
}

#[derive(Clone, Copy)]
struct Track<K> {
    outgoing: Option<K>,
    current: K,
    start: f64,
}

impl<K: Copy + Eq> Track<K> {
    fn settled(current: K) -> Self {
        Self {
            outgoing: None,
            current,
            start: 0.,
        }
    }

    fn sample(&mut self, now: f64, duration: f64, target: K) -> f32 {
        let mut phase = ((now - self.start) / duration).clamp(0., 1.);
        if target != self.current {
            // Smoothstep is symmetric: reversing time preserves both opacities.
            let reverse = self.outgoing == Some(target);
            if reverse || self.outgoing.is_none() || phase >= 0.5 {
                self.outgoing = Some(self.current);
            } // A third destination fades from whichever layer is still dominant.
            self.current = target;
            phase = if reverse { 1. - phase } else { 0. };
            self.start = now - phase * duration;
        }
        let alpha = (phase * phase * (3. - 2. * phase)) as f32;
        if self.outgoing.is_none() || alpha >= 1. {
            self.outgoing = None;
            1.
        } else {
            alpha
        }
    }
}

fn transition<K: Copy + Eq + Send + Sync + 'static>(
    ctx: &Context,
    id: Id,
    initial: K,
    target: K,
    duration: f64,
) -> (Option<K>, f32) {
    let now = ctx.input(|i| i.time);
    let frame = ctx.memory_mut(|mem| {
        let reduced = mem
            .data
            .get_temp::<bool>(Id::new(REDUCED))
            .unwrap_or_default();
        let tracks = mem.caches.cache::<FramePublisher<Id, Track<K>>>();
        let mut track = if reduced {
            Track::settled(target)
        } else {
            tracks
                .get(&id)
                .copied()
                .unwrap_or_else(|| Track::settled(initial))
        };
        let alpha = track.sample(now, duration, target);
        tracks.set(id, track);
        (track.outgoing, alpha)
    });
    if frame.0.is_some() {
        ctx.request_repaint();
    }
    frame
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::RawInput;

    fn frame<T>(ctx: &Context, time: f64, draw: impl FnOnce() -> T) -> T {
        ctx.begin_pass(RawInput {
            time: Some(time),
            ..Default::default()
        });
        let value = draw();
        let _ = ctx.end_pass();
        value
    }

    fn near(actual: f32, expected: f32) {
        assert!((actual - expected).abs() < 1e-5, "{actual} != {expected}");
    }

    #[test]
    fn slide_eases_open_and_reverses_without_jumping_or_restarting() {
        let ctx = Context::default();
        let panel = |t, open| frame(&ctx, t, || slide(&ctx, "editor", open));
        near(panel(0., true), 0.);
        near(panel(0.045, true), 0.15625);
        near(panel(0.090, true), 0.5);
        near(panel(0.090, false), 0.5);
        near(panel(0.135, false), 0.15625);
        near(panel(0.180, false), 0.);
        near(panel(0.200, true), 0.);
        near(panel(0.380, true), 1.);
    }

    #[test]
    fn panes_transition_independently_and_closed_tracks_expire() {
        let ctx = Context::default();
        let panes = |t, active| {
            frame(&ctx, t, || {
                (
                    highlight(&ctx, 1, active == 1),
                    highlight(&ctx, 2, active == 2),
                )
            })
        };
        assert_eq!(panes(0., 1), (1., 0.));
        assert_eq!(panes(0.010, 2), (1., 0.));
        let (a, b) = panes(0.070, 2);
        near(a, 0.5);
        near(b, 0.5);
        assert_eq!(panes(0.130, 2), (0., 1.));
        frame(&ctx, 0.140, || {});
        assert_eq!(panes(0.150, 1), (1., 0.));
    }

    #[test]
    fn view_change_and_back_keep_complementary_opacity() {
        let ctx = Context::default();
        let view = |t, key| frame(&ctx, t, || crossfade(&ctx, "screen", key));
        assert_eq!(view(0., 'A'), (None, 1.));
        assert_eq!(view(1., 'B'), (Some('A'), 0.));
        let (_, before) = view(1.050, 'B');
        assert!(before > 0. && before < 0.5);
        let (old, after) = view(1.050, 'A');
        assert_eq!(old, Some('B'));
        near(before + after, 1.);
        assert_eq!(view(1.101, 'A'), (None, 1.));
        assert_eq!(view(2., 'C'), (Some('A'), 0.));
        assert_eq!(view(2.150, 'C'), (None, 1.));
    }

    #[test]
    fn rapid_third_destination_fades_from_the_dominant_view() {
        let ctx = Context::default();
        let view = |t, key| frame(&ctx, t, || crossfade(&ctx, "screen", key));
        view(0., 1);
        view(0.010, 2);
        assert_eq!(view(0.030, 3), (Some(1), 0.));
        assert_eq!(view(0.140, 4), (Some(3), 0.));
    }

    #[test]
    fn reduced_motion_snaps_all_tracks_without_resuming_stale_animations() {
        let ctx = Context::default();
        let draw = |t, target| {
            frame(&ctx, t, || {
                (
                    slide(&ctx, 1, target),
                    highlight(&ctx, 1, target),
                    crossfade(&ctx, 1, target),
                )
            })
        };
        draw(0., false);
        assert_eq!(draw(0.01, true), (0., 0., (Some(false), 0.)));
        set_reduced(&ctx, true);
        assert_eq!(draw(0.02, true), (1., 1., (None, 1.)));
        assert_eq!(draw(0.03, false), (0., 0., (None, 1.)));
        set_reduced(&ctx, false);
        assert_eq!(draw(0.04, false), (0., 0., (None, 1.)));
    }

    #[test]
    fn repaints_only_while_in_motion() {
        let ctx = Context::default();
        let draw = |t, open| {
            frame(&ctx, t, || {
                slide(&ctx, "panel", open);
                ctx.has_requested_repaint()
            })
        };
        // egui itself schedules an extra repaint when a viewport opens or changes.
        draw(0., false);
        draw(0.01, false);
        assert!(!draw(0.02, false));
        assert!(draw(0.03, true));
        assert!(draw(0.10, true));
        draw(0.25, true);
        assert!(!draw(0.26, true));
    }
}

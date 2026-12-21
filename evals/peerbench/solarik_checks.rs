use super::*;
use wgpu::TextureFormat::{R32Float, Rg32Float};
fn recreate() {
    // INSERT_REGISTERED_CALLBACK
}

#[test]
fn options_refresh() {
    let (d, _queue) = setup();
    normal(&d, 1);
    normal(&d, 2);
    assert_eq!(modes(), [DLSSG_MODE_ON]);
    for (i, (render, display, mv, depth)) in [
        ([5, 4], [8, 8], Rg16Float, Depth32Float),
        ([5, 5], [8, 8], Rg16Float, Depth32Float),
        ([5, 5], [9, 8], Rg16Float, Depth32Float),
        ([5, 5], [9, 9], Rg16Float, Depth32Float),
        ([5, 5], [9, 9], Rg32Float, Depth32Float),
        ([5, 5], [9, 9], Rg32Float, R32Float),
    ]
    .into_iter()
    .enumerate()
    {
        frame(&d, 3 + i as u32, 1, render, display, mv, depth);
        assert_eq!(modes().len(), i + 2);
    }
    frame(&d, 9, 2, [5, 5], [9, 9], Rg32Float, R32Float);
    assert_eq!(modes().len(), 8);
    FAIL_NEXT.store(true, SeqCst);
    normal(&d, 10);
    normal(&d, 11);
    normal(&d, 12);
    assert_eq!(modes().len(), 10);
}

#[test]
fn repeated_views() {
    let (d, _queue) = setup();
    // Some runtimes enable Reflex sleep only after a real present marker.
    normal(&d, u32::MAX);
    on_present_start();
    on_present_end();
    TOKENS.store(0, SeqCst);
    SLEEPS.store(0, SeqCst);
    let a = normal(&d, 0);
    let markers = MARKERS.load(SeqCst);
    assert_eq!(normal(&d, 0), a);
    assert_eq!(TOKENS.load(SeqCst), 1);
    assert_eq!(SLEEPS.load(SeqCst), 1);
    assert_eq!(MARKERS.load(SeqCst), markers);
    normal(&d, 1);
    assert_eq!(TOKENS.load(SeqCst), 2);
    assert_eq!(SLEEPS.load(SeqCst), 2);
    let off = frame(&d, 2, 0, [4, 4], [8, 8], Rg16Float, Depth32Float);
    assert_eq!(normal(&d, 2), off);
    let disabled = frame(&d, 3, 0, [4, 4], [8, 8], Rg16Float, Depth32Float);
    assert_eq!(normal(&d, 3), disabled);
    assert_eq!(modes(), [DLSSG_MODE_ON, DLSSG_MODE_OFF]);
}

fn resized(views: u32) {
    let (d, _queue) = setup();
    normal(&d, 1);
    recreate();
    assert_eq!(modes(), [DLSSG_MODE_ON, DLSSG_MODE_OFF]);
    for i in 2..32 {
        for _ in 0..views {
            let state = normal(&d, i);
            assert_eq!(state.num_frames_actually_presented, 1, "frame {i}");
            assert_eq!(state.max_generated_frames, 3);
        }
    }
    assert_eq!(modes(), [DLSSG_MODE_ON, DLSSG_MODE_OFF]);
    assert_eq!(normal(&d, 32).num_frames_actually_presented, 2);
    assert_eq!(modes(), [DLSSG_MODE_ON, DLSSG_MODE_OFF, DLSSG_MODE_ON]);
}
#[test]
fn resize_pause() {
    resized(1);
}
#[test]
fn integration_two_cameras() {
    resized(2);
}

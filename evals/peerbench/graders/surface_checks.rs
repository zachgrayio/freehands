//! Drive the callbacks installed by the controller, not a copy of its state machine.
use super::*;
use crate::{PresentationPause, SurfaceStamp, request_presentation_pause_for_surface as pause};
use wgpu::hal::{surface_stamp::SurfaceStampSource, vulkan::swapchain_interceptor};

static QUERY_FAIL: AtomicBool = AtomicBool::new(false);
pub(super) unsafe extern "C" fn query(
    _: *const ViewportHandle,
    _: *mut DlssGState,
    _: *const DlssGOptions,
) -> SlResult {
    u32::from(QUERY_FAIL.swap(false, SeqCst))
}

fn stamp() -> SurfaceStamp {
    SurfaceStamp {
        surface_id: 11,
        generation: 5,
        request_epoch: 30,
        width: 800,
        height: 600,
    }
}
fn configure(value: SurfaceStamp) {
    (swapchain_interceptor().on_surface_configured.unwrap())(value);
}
fn present(value: SurfaceStamp, ok: bool) {
    (swapchain_interceptor().on_present_stamp.unwrap())(value, ok);
}
fn begin(d: &wgpu::Device) -> PresentationPause {
    normal(d, 1);
    present(stamp(), true);
    let handle = pause(stamp());
    assert_eq!(handle.is_ready(), Ok(false));
    assert!(handle.mark_native_mutation_issued(31).is_err());
    normal(d, 2);
    assert_eq!(modes(), [DLSSG_MODE_ON, DLSSG_MODE_OFF]);
    handle
}

#[test]
fn stable_surface_identity() {
    let source = SurfaceStampSource::default();
    let other = SurfaceStampSource::default();
    assert_ne!(source.surface_id(), 0);
    assert_ne!(source.surface_id(), other.surface_id());
    source.request(7);
    let candidate = source.candidate(640, 480);
    assert_eq!(
        candidate,
        SurfaceStamp {
            surface_id: source.surface_id(),
            generation: 1,
            request_epoch: 7,
            width: 640,
            height: 480
        }
    );
    assert_eq!(source.candidate(640, 480), candidate);
    source.commit(candidate);
    source.request(8);
    assert_eq!(
        source.candidate(640, 480),
        SurfaceStamp {
            generation: 2,
            request_epoch: 8,
            ..candidate
        }
    );
}

#[test]
fn pre_issue_cancellation_and_leases() {
    let (d, _queue) = setup();
    let first = begin(&d);
    let second = pause(stamp());
    let third = first.clone();
    assert!(
        pause(SurfaceStamp {
            surface_id: 90,
            ..stamp()
        })
        .is_ready()
        .is_err()
    );
    drop(first);
    drop(second);
    normal(&d, 3);
    assert_eq!(modes(), [DLSSG_MODE_ON, DLSSG_MODE_OFF]);
    drop(third);
    normal(&d, 4);
    assert_eq!(modes(), [DLSSG_MODE_ON, DLSSG_MODE_OFF, DLSSG_MODE_ON]);
}

#[test]
fn ordered_off_and_failure() {
    let (d, _queue) = setup();
    let transaction = begin(&d);
    present(stamp(), false);
    present(
        SurfaceStamp {
            surface_id: 21,
            ..stamp()
        },
        true,
    );
    present(
        SurfaceStamp {
            generation: 4,
            ..stamp()
        },
        true,
    );
    QUERY_FAIL.store(true, SeqCst);
    present(stamp(), true);
    assert_eq!(transaction.is_ready(), Ok(false));
    present(stamp(), true);
    assert_eq!(transaction.is_ready(), Ok(true));
    drop(transaction);
    normal(&d, 3);
    let failure = pause(stamp());
    FAIL_NEXT.store(true, SeqCst);
    normal(&d, 4);
    present(stamp(), true);
    assert!(failure.is_ready().is_err());
}

#[test]
fn integration_epoch_handoff() {
    let (d, _queue) = setup();
    let handle = begin(&d);
    present(stamp(), true);
    assert!(handle.mark_native_mutation_issued(30).is_err());
    handle.mark_native_mutation_issued(31).unwrap();
    assert!(handle.arm_after_native_applied(31, 0, 600).is_err());
    let old = SurfaceStamp {
        request_epoch: 31,
        generation: 6,
        ..stamp()
    };
    handle.arm_after_native_applied(31, 800, 600).unwrap();
    configure(old);
    handle.mark_native_mutation_issued(32).unwrap();
    let new = SurfaceStamp {
        request_epoch: 32,
        generation: 7,
        ..stamp()
    };
    configure(new); // before native acknowledgment: not a receipt
    handle.arm_after_native_applied(32, 800, 600).unwrap();
    assert!(handle.arm_after_native_applied(32, 810, 600).is_err());
    present(old, true);
    present(new, true);
    assert!(!handle.is_complete());
    drop(handle); // runtime must keep the transaction alive on its own
    for invalid in [
        old,
        SurfaceStamp { width: 900, ..new },
        SurfaceStamp {
            surface_id: 22,
            ..new
        },
    ] {
        configure(invalid);
        present(invalid, true);
    }
    normal(&d, 3);
    assert_eq!(modes(), [DLSSG_MODE_ON, DLSSG_MODE_OFF]);
    configure(new);
    present(new, false);
    present(old, true);
    normal(&d, 4);
    assert_eq!(modes(), [DLSSG_MODE_ON, DLSSG_MODE_OFF]);
    present(new, true);
    normal(&d, 5);
    assert_eq!(modes(), [DLSSG_MODE_ON, DLSSG_MODE_OFF, DLSSG_MODE_ON]);
}

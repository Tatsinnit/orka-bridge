use bridge_runtime_protocol::{windows_guest_cpus, WINDOWS_MAX_CPUS, WINDOWS_MIN_CPUS};
use std::num::NonZeroUsize;

#[test]
fn windows_guest_cpus_take_half_the_host_within_bounds() {
    let host = |n| NonZeroUsize::new(n);
    assert_eq!(windows_guest_cpus(None), WINDOWS_MIN_CPUS);
    for (logical, expected) in [
        (1, 4),
        (2, 4),
        (4, 4),
        (8, 4),
        (9, 4),
        (10, 5),
        (11, 5),
        (12, 6),
        (16, 6),
        (64, 6),
        (usize::MAX, 6),
    ] {
        assert_eq!(
            windows_guest_cpus(host(logical)),
            expected,
            "{logical} logical"
        );
    }
    assert_eq!((WINDOWS_MIN_CPUS, WINDOWS_MAX_CPUS), (4, 6));
}

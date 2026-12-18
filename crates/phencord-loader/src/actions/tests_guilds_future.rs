use super::ops::build_guilds_future;
use super::store_addrs::ResolvedStoreActions;
use super::tests::full_fake_addrs;
use super::tests_store::full_store_addrs;

extern "C" fn fake_wrap(out: *mut u8, slot: *const usize, inner: *const u8) -> *mut u8 {
    // SAFETY: the test passes a `0x118`-byte `out`, a live `usize` slot and a `0x80`-byte `inner`.
    unsafe {
        std::ptr::write(out.cast::<usize>(), *slot ^ 0xA5);
        std::ptr::copy_nonoverlapping(inner, out.add(8), 0x80);
        std::ptr::write(out.add(0x110), 0);
    }
    out
}

#[test]
fn flat_future_keeps_the_vec_and_arc_layout_of_the_old_build() {
    // SAFETY: `wrap` is `None`, so no foreign call is made.
    let fut = unsafe { build_guilds_future(0x48, None, 0, (0x1000, 3), 0x2000) };
    assert_eq!(fut.len(), 9);
    assert_eq!(&fut[..4], &[3, 0x1000, 3, 0x2000]);
    assert!(fut[4..].iter().all(|&w| w == 0));
}

#[test]
fn wrapped_future_runs_discords_wrapper_on_the_inner_future() {
    let slot = 0x77usize;
    let wrap = fake_wrap as *const () as usize;
    // SAFETY: `fake_wrap` matches `W(out, &slot, &inner)` and `slot` outlives the call.
    let fut = unsafe {
        build_guilds_future(0x118, Some((wrap, 0x80)), &raw const slot as usize, (0x1000, 3), 0x2000)
    };
    assert_eq!(fut.len(), 0x118 / 8);
    assert_eq!(fut[0], 0x77 ^ 0xA5);
    assert_eq!(&fut[1..5], &[3, 0x1000, 3, 0x2000]);
    assert!(fut[5..0x110 / 8].iter().all(|&w| w == 0));
    assert_eq!(fut[0x110 / 8], 0);
}

#[test]
fn guild_op_needs_a_consistent_wrapped_or_flat_layout() {
    let core = full_fake_addrs();
    let flat = full_store_addrs();
    assert!(flat.has_mark_guilds(&core));

    let wrapped = ResolvedStoreActions {
        mark_guilds_read_fut_size: Some(0x118),
        mark_guilds_read_wrap: Some(0x3000),
        mark_guilds_read_inner_size: Some(0x80),
        ..flat
    };
    assert!(wrapped.has_mark_guilds(&core));

    for broken in [
        ResolvedStoreActions { mark_guilds_read_inner_size: None, ..wrapped },
        ResolvedStoreActions { mark_guilds_read_wrap: None, ..wrapped },
        ResolvedStoreActions { mark_guilds_read_inner_size: Some(0x118), ..wrapped },
        ResolvedStoreActions { mark_guilds_read_inner_size: Some(0x84), ..wrapped },
    ] {
        assert!(!broken.has_mark_guilds(&core));
    }
}

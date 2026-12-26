use core::mem::{align_of, offset_of, size_of};

use crate::{
    AbiError, HostApiV1, HostApiV5, HostApiV6, SpawnRequestV1, SpawnResultV1, read_host_api_v6,
};

#[test]
fn spawn_abi_offsets_preserve_the_complete_v5_prefix() {
    assert_eq!(size_of::<HostApiV5>(), 288);
    assert_eq!(offset_of!(HostApiV5, facade_call), 280);
    assert_eq!(size_of::<HostApiV6>(), 336);
    assert_eq!(align_of::<HostApiV6>(), 8);
    assert_eq!(offset_of!(HostApiV6, v5), 0);
    assert_eq!(offset_of!(HostApiV6, spawn_version), 288);
    assert_eq!(offset_of!(HostApiV6, spawn_size), 292);
    assert_eq!(offset_of!(HostApiV6, spawn_open), 296);
    assert_eq!(offset_of!(HostApiV6, spawn_submit), 304);
    assert_eq!(offset_of!(HostApiV6, spawn_poll), 312);
    assert_eq!(offset_of!(HostApiV6, spawn_delete), 320);
    assert_eq!(offset_of!(HostApiV6, spawn_close), 328);

    assert_eq!(size_of::<SpawnRequestV1>(), 40);
    assert_eq!(offset_of!(SpawnRequestV1, model), 16);
    assert_eq!(offset_of!(SpawnRequestV1, offset), 24);
    assert_eq!(size_of::<SpawnResultV1>(), 112);
    assert_eq!(offset_of!(SpawnResultV1, model), 32);
    assert_eq!(offset_of!(SpawnResultV1, entity), 40);
    assert_eq!(offset_of!(SpawnResultV1, handle), 72);
    assert_eq!(offset_of!(SpawnResultV1, position), 88);
    assert_eq!(offset_of!(SpawnResultV1, health), 100);
    assert_eq!(offset_of!(SpawnResultV1, heading_degrees), 104);
}

#[test]
fn rejects_a_short_host_before_reading_any_extension_bytes() {
    for prefix in [128, 168, 208, 264, 288, 335] {
        let header = [1u32, prefix];
        let host = header.as_ptr().cast::<HostApiV1>();
        assert_eq!(
            unsafe { read_host_api_v6(host) }.err(),
            Some(AbiError::PrefixTooSmall {
                got: prefix,
                need: 336
            })
        );
    }
}

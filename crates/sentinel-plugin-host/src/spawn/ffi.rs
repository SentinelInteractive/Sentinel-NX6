use std::ffi::c_void;
use std::mem::size_of;
use std::ops::Range;
use std::ptr;

use sentinel_plugin_abi::managed_native::NativeCallStatus as Status;
use sentinel_plugin_abi::{
    HostApiV5, HostApiV6, SPAWN_VERSION_V1, SpawnRequestV1, SpawnResultV1, WorldEntityRefV1,
    WorldOwnerV1, host_api_v6_prefix,
};

use crate::managed::ManagedHostState;

use super::SpawnService;

pub(crate) fn extend_host_api(mut v5: HostApiV5) -> HostApiV6 {
    let size = host_api_v6_prefix();
    v5.v4.v3.v2.v1.prefix_size = size;
    HostApiV6 {
        v5,
        spawn_version: SPAWN_VERSION_V1,
        spawn_size: size,
        spawn_open: Some(open),
        spawn_submit: Some(submit),
        spawn_poll: Some(poll),
        spawn_delete: Some(delete),
        spawn_close: Some(close),
    }
}

unsafe fn service<'a>(ctx: *mut c_void) -> Result<&'a SpawnService, Status> {
    if ctx.is_null() {
        return Err(Status::InvalidArgument);
    }
    // The publisher retains the V1 context and its Arc for the CLR lifetime.
    let state = unsafe { &*ctx.cast::<ManagedHostState>() };
    state.spawn_service.as_deref().ok_or(Status::Unsupported)
}

fn range<T>(ptr: *const T) -> Result<Range<usize>, Status> {
    if ptr.is_null() {
        return Err(Status::InvalidArgument);
    }
    let start = ptr.addr();
    let end = start.checked_add(size_of::<T>()).ok_or(Status::Bounds)?;
    Ok(start..end)
}

fn disjoint(ranges: &[Range<usize>]) -> Result<(), Status> {
    for (index, range) in ranges.iter().enumerate() {
        if ranges[..index]
            .iter()
            .any(|other| range.start < other.end && other.start < range.end)
        {
            return Err(Status::InvalidArgument);
        }
    }
    Ok(())
}

unsafe fn check_header<T>(ptr: *const T) -> Result<(), Status> {
    let bytes = ptr.cast::<u8>();
    let size = unsafe { ptr::read_unaligned(bytes.cast::<u32>()) };
    let version = unsafe { ptr::read_unaligned(bytes.add(4).cast::<u32>()) };
    if size as usize != size_of::<T>() || version != SPAWN_VERSION_V1 {
        return Err(Status::BadVersion);
    }
    Ok(())
}

fn code(result: Result<(), Status>) -> i32 {
    result.map_or_else(|error| error as i32, |()| Status::Ok as i32)
}

unsafe extern "system" fn open(ctx: *mut c_void, out: *mut WorldOwnerV1) -> i32 {
    code((|| unsafe {
        let service = service(ctx)?;
        range(out)?;
        check_header(out)?;
        ptr::write_unaligned(out, service.open()?);
        Ok(())
    })())
}

unsafe extern "system" fn submit(
    ctx: *mut c_void,
    owner: *const WorldOwnerV1,
    request: *const SpawnRequestV1,
    out: *mut SpawnResultV1,
) -> i32 {
    code((|| unsafe {
        let service = service(ctx)?;
        let ranges = [range(owner)?, range(request)?, range(out)?];
        check_header(owner)?;
        check_header(request)?;
        check_header(out)?;
        disjoint(&ranges)?;
        let receipt = service.submit(ptr::read_unaligned(owner), ptr::read_unaligned(request))?;
        ptr::write_unaligned(out, receipt);
        // Stage the ped before the next owned hit. Its normal mailbox pump runs
        // after the title queue, which would otherwise cost a sparse callback.
        if receipt.kind == 1 {
            service.pump_mailbox();
        }
        Ok(())
    })())
}

unsafe extern "system" fn poll(
    ctx: *mut c_void,
    owner: *const WorldOwnerV1,
    operation: u32,
    ticket: u64,
    out: *mut SpawnResultV1,
) -> i32 {
    code((|| unsafe {
        let service = service(ctx)?;
        let ranges = [range(owner)?, range(out)?];
        check_header(owner)?;
        check_header(out)?;
        disjoint(&ranges)?;
        let receipt = service.poll(ptr::read_unaligned(owner), operation, ticket)?;
        ptr::write_unaligned(out, receipt);
        Ok(())
    })())
}

unsafe extern "system" fn delete(
    ctx: *mut c_void,
    owner: *const WorldOwnerV1,
    entity: *const WorldEntityRefV1,
    timeout_ms: u32,
) -> i32 {
    code((|| unsafe {
        let service = service(ctx)?;
        let ranges = [range(owner)?, range(entity)?];
        check_header(owner)?;
        check_header(entity)?;
        disjoint(&ranges)?;
        service.request_delete(
            ptr::read_unaligned(owner),
            ptr::read_unaligned(entity),
            timeout_ms,
        )
    })())
}

unsafe extern "system" fn close(ctx: *mut c_void, owner: *const WorldOwnerV1) -> i32 {
    code((|| unsafe {
        let service = service(ctx)?;
        range(owner)?;
        check_header(owner)?;
        service.close(ptr::read_unaligned(owner))
    })())
}

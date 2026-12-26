// Plain C keeps the SEH frame between Rust and the native target. Only access
// violations return a fault result; every other exception continues searching.
// Targets must not call Rust before faulting. Partial effects are not repaired.
#include <stdint.h>
#include <string.h>
#include <windows.h>

#if !defined(_MSC_VER) || !defined(_M_X64)
#error This boundary requires Windows x64 MSVC structured exception handling.
#endif

// A title getter in the Rust ABI: `(ctx, script)`, no return value. The
// concrete layout behind `ctx`/`script` is the caller's business; this file
// has no title or plugin-ABI dependency. `sentinel_t3_fault_call` returns 1
// when `function` returns normally and 0 when it faults with an access
// violation (or when `function` is null, without calling it).
typedef void (*sentinel_native_getter_fn)(void *ctx, void *script);

struct ViseCtx { uint64_t *args; uint64_t *ret; uint32_t argc; uint32_t retc; };
struct ViseFault {
    uintptr_t rip;
    struct ViseCtx ctx;
    uint64_t cells[16];
};

static int capture_av(EXCEPTION_POINTERS *info, struct ViseFault *fault,
                      const void *ctx, const uint64_t *owned_args) {
    if (info->ExceptionRecord->ExceptionCode != EXCEPTION_ACCESS_VIOLATION)
        return EXCEPTION_CONTINUE_SEARCH;
    if (fault) {
        fault->rip = info->ContextRecord->Rip;
        // Snapshot before unwind. Never follow a handler-modified pointer.
        memcpy(&fault->ctx, ctx, sizeof(fault->ctx));
        memcpy(fault->cells, owned_args, sizeof(fault->cells));
    }
    return EXCEPTION_EXECUTE_HANDLER;
}

int sentinel_t3_fault_call(sentinel_native_getter_fn function, void *ctx, void *script,
                           struct ViseFault *fault, const uint64_t *owned_args) {
    if (!function) {
        return 0;
    }
    __try {
        function(ctx, script);
        return 1;
    } __except (capture_av(GetExceptionInformation(), fault, ctx, owned_args)) {
        return 0;
    }
}

// Keep potentially faulting reads and the two task-holder calls inside C SEH.
int sentinel_vise_read(const unsigned char *src, unsigned char *out, size_t len) {
    __try {
        memcpy(out, src, len);
        return 1;
    } __except (GetExceptionCode() == EXCEPTION_ACCESS_VIOLATION
                    ? EXCEPTION_EXECUTE_HANDLER : EXCEPTION_CONTINUE_SEARCH) {
        return 0;
    }
}

// Synthetic C fixtures avoid unwinding through a Rust frame on the AV path.
// NativeCtx starts with args and ret pointers; write only ret[0].
void sentinel_fixture_clean_getter(void *ctx, void *script) {
    (void)script;
    if (ctx) {
        struct FixtureNativeCtx { void *args; uint64_t *ret; uint32_t argc; uint32_t retc; };
        ((struct FixtureNativeCtx *)ctx)->ret[0] = 0x12345678ULL;
    }
}

// `sentinel_fixture_null_write_getter` always faults: it stores through a
// pointer obtained from a volatile read of a runtime zero, so the compiler
// must emit a real store to address 0 (which raises an access violation)
// rather than folding the call away. Call it only inside
// `sentinel_t3_fault_call`.
void sentinel_fixture_null_write_getter(void *ctx, void *script) {
    volatile uintptr_t zero_slot = 0;
    uintptr_t zero = zero_slot;
    (void)ctx;
    (void)script;
    *(volatile uint64_t *)(uintptr_t)zero = 0xBAADF00DULL;
}

// Model getter: a two-cell handle in, one full-width hash out.
void sentinel_fixture_model(void *ctx, void *script) {
    struct ViseCtx *c = (struct ViseCtx *)ctx;
    if (c->argc != 2 || c->retc != 1 || !c->args || !c->ret ||
        c->args[0] != 0x1111222233334444ULL || c->args[1] != 0x5555666677778888ULL) {
        sentinel_fixture_null_write_getter(ctx, script);
        return;
    }
    c->ret[0] = 0xFEDCBA9876543210ULL;
}


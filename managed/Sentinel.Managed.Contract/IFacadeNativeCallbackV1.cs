namespace Sentinel.Managed.Contract
{
    /// <summary>
    /// Default-domain transport for the HostApiV5 facade callback.
    /// Implementations must derive from MarshalByRefObject so the object
    /// stays resident in the default AppDomain and only calls cross the
    /// boundary. The bootstrap host passes one instance to the child
    /// loader through <see cref="IChildLoaderV1.ConfigureFacade"/> before
    /// Initialize; the child-side resident facade services are built from
    /// it and never invoke a native function pointer directly.
    ///
    /// Invocation contract:
    /// - <paramref name="words"/> is exactly 16 unsigned 64-bit words on
    ///   entry and <paramref name="resultWords"/> is exactly 16 words on
    ///   return. Input words are copied in and output words are copied
    ///   out by the production transport. On a non-Ok status the result
    ///   words carry no meaning. Local rejection and ordinary callback
    ///   faults return a zeroed array; a host rejection may preserve inputs.
    /// - <paramref name="payload"/> may be null (an empty payload). The
    ///   production transport refuses payloads above 65536 bytes locally
    ///   with InvalidArgument and never forwards them.
    /// - The return value is a raw <see cref="NativeCallStatus"/> numeric
    ///   status. Callers validate it with
    ///   <see cref="NativeCallStatusInfo.IsKnown"/> before interpreting
    ///   any result word.
    /// - Implementations may throw ordinary exceptions; the production
    ///   per-generation proxy converts them to Fault. An access violation
    ///   from an invalid native pointer is not an ordinary exception and
    ///   is not claimed catchable anywhere on this path.
    ///
    /// Operation numbers are owned by the bootstrap assembly
    /// (FacadeNativeOps): 1 focus, 2 raw key, 3 control sample,
    /// 4 control disable, 5 tick, 10 graphics enqueue, 11 resolution,
    /// 12 world projection, 20/21 checkpoint upsert/delete. Owner open/close
    /// (23/22) are internal bootstrap operations denied on this interface.
    /// </summary>
    public interface IFacadeNativeCallbackV1
    {
        int Invoke(uint operation, ulong[] words, byte[] payload, out ulong[] resultWords);

        /// <summary>
        /// Trusted cleanup invocation, reachable only from bootstrap-owned
        /// cleanup code (never from a plugin-facing service). The
        /// production transport restricts this to the checkpoint delete
        /// operation (21), bypasses the generation's closed admission so
        /// the child cleanup thread can still delete resident records
        /// after the facade gate closed at unload, and otherwise behaves
        /// exactly like <see cref="Invoke"/> (16 words, owner token
        /// stamped by the transport, raw status returned, in-flight
        /// calls tracked for drain). Owner open/close operations (23/22)
        /// are denied through both entry points; only the default-domain
        /// bootstrap host sends them.
        /// </summary>
        int InvokeCleanup(uint operation, ulong[] words, byte[] payload, out ulong[] resultWords);
    }
}

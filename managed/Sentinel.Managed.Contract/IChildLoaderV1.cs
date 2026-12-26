using System;

namespace Sentinel.Managed.Contract
{
    /// <summary>
    /// Shared proxy contract for the child-domain loader. The default
    /// domain calls this interface and the plugin generation domain
    /// implements it. Both domains load the interface from the same
    /// contract assembly, so the remoting proxy can be cast by interface
    /// identity instead of a cross-domain class identity.
    /// </summary>
    public interface IChildLoaderV1
    {
        int ConfigureWorld(IWorldServiceV1 worldService, out string error);

        int ConfigureConsole(IConsoleServiceV1 consoleService, out string error);
        int ConfigureNativeCall(INativeCallServiceV1 nativeCallService, out string error);

        /// <summary>
        /// Binds the default-domain HostApiV5 facade callback transport
        /// before Initialize. The child loader builds its resident facade
        /// services from this object only when SENTINEL_FACADE_SERVICES is
        /// exactly "1"; a null transport is a legitimate binding meaning
        /// the host advertised no validated V5 tail (only transport-free
        /// pending/desired-state services are then installed).
        /// </summary>
        int ConfigureFacade(IFacadeNativeCallbackV1 facadeCallbacks, ulong ownerToken, out string error);

        int Initialize(
            string pluginPath,
            string entryTypeName,
            string contractPath,
            string expectedContractIdentity,
            string mode,
            IntPtr nativeLogFunction,
            IntPtr nativeLogContext,
            out string error);

        StepResultV1 Tick(TickV1 tick, out ulong tickAttempts, out string error);

        int TryCleanup(int drainTimeoutMs, out ulong cleanupAttempts, out string error);

        int ReleaseBlockedFixture(out string error);
    }
}

using System;
using Sentinel.Managed.Contract;

namespace Rage.Native
{
    /// <summary>
    /// Adapter from the Rage.Native facade to the existing copied-record
    /// transport on the bound Sentinel.PluginContext:
    /// PluginContext.Native (Sentinel.NativeCalls) validates the request,
    /// returns Unsupported with Started=0 when no INativeCallServiceV1 is
    /// bound, otherwise invokes that service exactly once and validates
    /// its response. This adapter adds only the facade-side resolution of
    /// the bound context and string table, plus a second echo check on
    /// the response, so NativeFunction never touches a service directly.
    ///
    /// Status contract at this layer:
    ///   no bound context / no transport / no fixture string table
    ///       -> NativeCallException(Unsupported, operation, false)
    ///   malformed service response
    ///       -> NativeCallException(BadState, operation, MayHaveStarted
    ///          from the response StartedFlag)
    ///   otherwise the service response (including any non-Ok status) is
    ///   returned verbatim for NativeFunction to propagate or decode.
    /// Service exceptions are never caught or retried here: a thrown Call
    /// is possibly started and propagates unchanged to the caller.
    ///
    /// String lifetime: RequireStringTable returns the host-owned
    /// MarshalByRefObject table bound for the current EnterFixture scope.
    /// NativeFunction holds it in a local across Pack (Intern), the
    /// synchronous transport call, and the return-value Read, all on the
    /// binding thread; the caller-held scope therefore roots the table
    /// for the whole operation and no copied NativeCallV1 slot ever
    /// carries a managed pointer, only the opaque nonzero table ID.
    /// </summary>
    internal static class NativeCallServiceAdapter
    {
        internal static Sentinel.PluginContext RequireContext(string operation)
        {
            try
            {
                return LocalCompatibility.RequireContext();
            }
            catch (NativeCallException exception)
            {
                // No binding and no ambient plugin context: precise caller
                // operation, same status, still not started.
                throw new NativeCallException(exception.Status, operation,
                    exception.MayHaveStarted);
            }
        }

        internal static INativeStringTableV1 RequireStringTable(string operation)
        {
            return LocalCompatibility.RequireFixtureStringTable(operation);
        }

        internal static NativeCallV1 Call(Sentinel.PluginContext context,
            NativeCallV1 request, string operation)
        {
            if (context == null || context.Native == null)
            {
                throw new NativeCallException(NativeCallStatus.Unsupported,
                    operation, false);
            }

            NativeCallV1 response = context.Native.Call(request);
            bool started = (response.Flags & NativeCallV1.StartedFlag) != 0;
            if (!ValidResponse(request, response))
            {
                throw new NativeCallException(NativeCallStatus.BadState,
                    operation, started);
            }
            return response;
        }

        private static bool ValidResponse(NativeCallV1 request, NativeCallV1 response)
        {
            if (response.Size != request.Size || response.Version != request.Version
                || response.NativeId != request.NativeId
                || response.ArgumentCount != request.ArgumentCount
                || response.ReturnCount != request.ReturnCount
                || response.TimeoutMilliseconds != request.TimeoutMilliseconds
                || response.Reserved != 0
                || (response.Flags & ~NativeCallV1.StartedFlag) != 0
                || !NativeCallStatusInfo.IsKnown((NativeCallStatus)response.Status)
                || !response.Arguments.Equals(request.Arguments))
            {
                return false;
            }
            if (response.Status != (int)NativeCallStatus.Ok)
            {
                return response.Returns.Equals(request.Returns);
            }
            for (uint index = response.ReturnCount; index < NativeCallV1.ReturnCapacity; index++)
            {
                if (ReturnAt(response.Returns, index) != 0) return false;
            }
            return true;
        }

        private static ulong ReturnAt(NativeReturnSlotsV1 slots, uint index)
        {
            switch (index)
            {
                case 0: return slots.Slot00;
                case 1: return slots.Slot01;
                case 2: return slots.Slot02;
                case 3: return slots.Slot03;
                case 4: return slots.Slot04;
                case 5: return slots.Slot05;
                case 6: return slots.Slot06;
                default: return slots.Slot07;
            }
        }
    }
}

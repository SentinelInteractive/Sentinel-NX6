using System;
using Sentinel.Managed.Contract;

namespace Sentinel.Managed.Bootstrap
{
    // Child-domain side of the synchronous native-call service, handed
    // to the plugin through PluginContextV1.NativeCallService. It adds
    // generation admission (the same gate as world calls: refused once
    // cleanup starts, so TryCleanup drains in-flight scalar calls)
    // around the default-domain SyncNativeCallProxy. Admission refusal
    // is a typed BadState record with the caller's returns preserved
    // and Started clear -- this request provably never left the child.
    // Ordinary remoting/service exceptions are contained here as Fault
    // with Started set (the call may have reached the host) and are
    // never retried. A null inner service reports Unsupported the same
    // way; production passes a null NativeCallService (not this proxy)
    // when no HostApiV2 native tail exists, so null here is only a
    // defensive path.
    internal sealed class ChildNativeCallProxy : MarshalByRefObject, INativeCallServiceV1
    {
        private readonly ChildLoader _owner;
        private readonly INativeCallServiceV1 _service;

        internal ChildNativeCallProxy(ChildLoader owner, INativeCallServiceV1 service)
        {
            _owner = owner;
            _service = service;
        }

        public override object InitializeLifetimeService()
        {
            return null;
        }

        public NativeCallV1 Call(NativeCallV1 request)
        {
            if (_owner == null || !_owner.TryBeginNativeCall())
            {
                return NativeCallValidation.Failure(request,
                    NativeCallStatus.BadState, false);
            }
            try
            {
                if (_service == null)
                {
                    return NativeCallValidation.Failure(request,
                        NativeCallStatus.Unsupported, false);
                }
                NativeCallV1 response = _service.Call(request);
                if (!NativeCallStatusInfo.IsKnown((NativeCallStatus)response.Status))
                {
                    return NativeCallValidation.Failure(request,
                        NativeCallStatus.BadState, true);
                }
                return response;
            }
            catch (Exception)
            {
                return NativeCallValidation.Failure(request,
                    NativeCallStatus.Fault, true);
            }
            finally
            {
                _owner.EndNativeCall();
            }
        }
    }
}

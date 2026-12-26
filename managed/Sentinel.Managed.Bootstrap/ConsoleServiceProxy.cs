using System;
using Sentinel.Managed.Contract;

namespace Sentinel.Managed.Bootstrap
{
    // Default-domain console service handed (through the child wrapper)
    // to the plugin generation. It owns no per-generation state: the
    // console queue and open state are process-global host services
    // behind the HostApiV3 callbacks, exactly like the log sink. There
    // is therefore no close/quiescence phase for this proxy; generation
    // cleanup only drains in-flight calls in the child wrapper, and the
    // rooted delegates in HostConsoleCallbacks stay resident for the
    // process lifetime with the other host callbacks.
    //
    // Every operation validates the raw host status: unknown values are
    // malformed host output and become BadState with no payload. Ordinary
    // callback exceptions become Fault; for Print/RequestOpen the caller
    // must treat Fault as possibly started (the callback was entered),
    // while a returned BadState from a rejected queue request proves
    // nothing was queued. Nothing here retries.
    internal sealed class ConsoleServiceProxy : MarshalByRefObject, IConsoleServiceV1
    {
        private readonly HostConsoleCallbacks _callbacks;

        internal ConsoleServiceProxy(HostConsoleCallbacks callbacks)
        {
            if (callbacks == null)
            {
                throw new ArgumentNullException("callbacks");
            }
            _callbacks = callbacks;
        }

        public override object InitializeLifetimeService()
        {
            return null;
        }

        public NativeCallStatus Print(string message)
        {
            try
            {
                return Known(_callbacks.Print(message));
            }
            catch (Exception)
            {
                return NativeCallStatus.Fault;
            }
        }

        public NativeCallStatus GetIsOpen(out bool isOpen)
        {
            isOpen = false;
            try
            {
                bool observed;
                NativeCallStatus status = Known(_callbacks.GetIsOpen(out observed));
                if (status == NativeCallStatus.Ok)
                {
                    isOpen = observed;
                }
                return status;
            }
            catch (Exception)
            {
                isOpen = false;
                return NativeCallStatus.Fault;
            }
        }

        public NativeCallStatus RequestOpen(bool open)
        {
            try
            {
                return Known(_callbacks.RequestOpen(open));
            }
            catch (Exception)
            {
                return NativeCallStatus.Fault;
            }
        }

        private static NativeCallStatus Known(int rawStatus)
        {
            NativeCallStatus status = (NativeCallStatus)rawStatus;
            return NativeCallStatusInfo.IsKnown(status)
                ? status
                : NativeCallStatus.BadState;
        }
    }
}

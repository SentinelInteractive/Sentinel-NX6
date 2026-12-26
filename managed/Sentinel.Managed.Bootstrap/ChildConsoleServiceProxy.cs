using System;
using Sentinel.Managed.Contract;

namespace Sentinel.Managed.Bootstrap
{
    // Child-domain console wrapper, mirroring ChildWorldServiceProxy.
    // It enforces generation admission around every call (active console
    // calls drain during cleanup, like ticks/world/log calls), forwards
    // to the default-domain ConsoleServiceProxy, and contains remoting
    // exceptions as Fault so a host fault cannot fault the plugin tick
    // through this boundary. A null inner service (the host published no
    // console tail) reports Unsupported for every operation; the Rage
    // facade relies on that status for its log-only Print fallback and
    // must never be handed a fabricated state instead.
    internal sealed class ChildConsoleServiceProxy : MarshalByRefObject, IConsoleServiceV1
    {
        private readonly ChildLoader _owner;
        private readonly IConsoleServiceV1 _service;

        internal ChildConsoleServiceProxy(ChildLoader owner, IConsoleServiceV1 service)
        {
            _owner = owner;
            _service = service;
        }

        public override object InitializeLifetimeService()
        {
            return null;
        }

        public NativeCallStatus Print(string message)
        {
            if (!_owner.TryBeginConsole())
            {
                return NativeCallStatus.BadState;
            }
            try
            {
                if (_service == null)
                {
                    return NativeCallStatus.Unsupported;
                }
                NativeCallStatus status = _service.Print(message);
                return NativeCallStatusInfo.IsKnown(status)
                    ? status
                    : NativeCallStatus.BadState;
            }
            catch (Exception)
            {
                return NativeCallStatus.Fault;
            }
            finally
            {
                _owner.EndConsole();
            }
        }

        public NativeCallStatus GetIsOpen(out bool isOpen)
        {
            isOpen = false;
            if (!_owner.TryBeginConsole())
            {
                return NativeCallStatus.BadState;
            }
            try
            {
                if (_service == null)
                {
                    return NativeCallStatus.Unsupported;
                }
                bool observed;
                NativeCallStatus status = _service.GetIsOpen(out observed);
                if (!NativeCallStatusInfo.IsKnown(status))
                {
                    return NativeCallStatus.BadState;
                }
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
            finally
            {
                _owner.EndConsole();
            }
        }

        public NativeCallStatus RequestOpen(bool open)
        {
            if (!_owner.TryBeginConsole())
            {
                return NativeCallStatus.BadState;
            }
            try
            {
                if (_service == null)
                {
                    return NativeCallStatus.Unsupported;
                }
                NativeCallStatus status = _service.RequestOpen(open);
                return NativeCallStatusInfo.IsKnown(status)
                    ? status
                    : NativeCallStatus.BadState;
            }
            catch (Exception)
            {
                return NativeCallStatus.Fault;
            }
            finally
            {
                _owner.EndConsole();
            }
        }
    }
}

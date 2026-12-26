using Sentinel.Managed.Contract;
using Rage.Native;

namespace Rage
{
    /// <summary>
    /// Output and open-state over the bound local context. Print writes
    /// once to the bound log sink first (the pre-service behavior,
    /// preserved unconditionally, including for messages the console leg
    /// later rejects), then forwards once to the bound console host
    /// service when one is present. A console status of Unsupported (the
    /// wrapper reports the host tail is absent) is then simply log-only
    /// output for Print, but IsOpen/Open/Close remain Unsupported without
    /// a service: no live state is ever fabricated.
    ///
    /// Open/Close only queue a request for the host UI thread that owns
    /// the console; they do not change IsOpen synchronously. Acceptance
    /// means the bounded request queue took the request, nothing more.
    /// </summary>
    public static class Console
    {
        public static void Print(string message)
        {
            Sentinel.PluginContext context = LocalCompatibility.RequireContext();
            // Log leg first, exactly as before the console service
            // existed: one write, sink exceptions propagate without
            // retry (and the console leg is not attempted after a sink
            // fault). Only a missing sink is deferred, so a console-only
            // binding can still print.
            ILogSinkV1 log = context.Log;
            bool hasLog = log != null;
            if (hasLog)
            {
                log.Write(message);
            }
            IConsoleServiceV1 console = context.ConsoleService;
            if (console == null)
            {
                if (!hasLog) throw LocalCompatibility.Unsupported("Console.Print");
                return;
            }
            NativeCallStatus status = console.Print(message);
            if (status == NativeCallStatus.Ok)
            {
                return;
            }
            if (status == NativeCallStatus.Unsupported)
            {
                // The wrapper has no console tail behind it: log-only
                // output already happened, if a sink was bound.
                if (!hasLog) throw LocalCompatibility.Unsupported("Console.Print");
                return;
            }
            throw Failure("Console.Print", status, true);
        }

        public static void Print()
        {
            Print("");
        }

        /// <summary>
        /// The host's real published console-open state, read through the
        /// bound console service. Unsupported without that service.
        /// </summary>
        public static bool IsOpen
        {
            get
            {
                IConsoleServiceV1 console = RequireConsole("Console.IsOpen");
                bool isOpen;
                NativeCallStatus status = console.GetIsOpen(out isOpen);
                if (status == NativeCallStatus.Ok)
                {
                    return isOpen;
                }
                // A read-only query has no effectful operation that could
                // have started, including on Fault.
                throw Failure("Console.IsOpen", status, false);
            }
        }

        /// <summary>
        /// Queues an open request with the host console owner. Does not
        /// open the console synchronously and does not change IsOpen until
        /// the host applies the request.
        /// </summary>
        public static void Open()
        {
            RequestOpen(true, "Console.Open");
        }

        /// <summary>
        /// Queues a close request with the host console owner. Does not
        /// close the console synchronously and does not change IsOpen until
        /// the host applies the request.
        /// </summary>
        public static void Close()
        {
            RequestOpen(false, "Console.Close");
        }

        private static void RequestOpen(bool open, string operation)
        {
            IConsoleServiceV1 console = RequireConsole(operation);
            NativeCallStatus status = console.RequestOpen(open);
            if (status != NativeCallStatus.Ok)
            {
                throw Failure(operation, status, true);
            }
        }

        private static IConsoleServiceV1 RequireConsole(string operation)
        {
            Sentinel.PluginContext context = LocalCompatibility.RequireContext();
            IConsoleServiceV1 console = context.ConsoleService;
            if (console == null)
            {
                throw LocalCompatibility.Unsupported(operation);
            }
            return console;
        }

        // Maps a service status to the facade exception. Unknown status
        // values are malformed service responses and become BadState.
        // faultMayHaveStarted selects the conservative Started=true
        // reading for Fault: the host callback was entered, so output may
        // have been queued or a request may have been accepted before the
        // fault. Every proven pre-service rejection keeps Started=false.
        private static NativeCallException Failure(string operation,
            NativeCallStatus status, bool faultMayHaveStarted)
        {
            if (!NativeCallStatusInfo.IsKnown(status))
            {
                return new NativeCallException(NativeCallStatus.BadState, operation, false);
            }
            bool mayHaveStarted = faultMayHaveStarted && status == NativeCallStatus.Fault;
            return new NativeCallException(status, operation, mayHaveStarted);
        }
    }
}

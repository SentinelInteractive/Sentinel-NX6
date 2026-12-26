using System;
using Sentinel.Managed.Contract;

namespace Rage.Native
{
    public sealed class NativeCallException : InvalidOperationException
    {
        public NativeCallException(NativeCallStatus status, string operation,
            bool mayHaveStarted)
            : base((operation ?? "Native call") + " failed with " + status + ".")
        {
            Status = status;
            Operation = operation ?? "Native call";
            MayHaveStarted = mayHaveStarted;
        }

        public NativeCallStatus Status { get; private set; }
        public string Operation { get; private set; }
        public bool MayHaveStarted { get; private set; }
    }
}

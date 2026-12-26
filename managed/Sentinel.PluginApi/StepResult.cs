using System;
using System.Runtime.InteropServices;
using Sentinel.Managed.Contract;

namespace Sentinel
{
    /// <summary>
    /// Plugin-facing step result. Status mapping:
    /// YieldNextTick -&gt; ManagedStatus.Ok (0),
    /// Completed -&gt; ManagedStatus.Completed (7),
    /// Fault -&gt; ManagedStatus.Fault (1).
    /// Completed (7) is distinct from Unloaded (5): the former means
    /// the program finished on this tick, the latter that an unload
    /// operation already succeeded. FromContract maps any status
    /// other than Ok/Completed/Fault to Fault, preserving the raw
    /// Status value for diagnostics.
    /// </summary>
    [Serializable]
    [StructLayout(LayoutKind.Sequential, Pack = 8)]
    public struct StepResult : IEquatable<StepResult>
    {
        private StepResultKind _kind;
        private int _status;
        private ulong _tickCount;

        private StepResult(StepResultKind kind, int status, ulong tickCount)
        {
            _kind = kind;
            _status = status;
            _tickCount = tickCount;
        }

        public StepResultKind Kind
        {
            get { return _kind; }
        }

        public int Status
        {
            get { return _status; }
        }

        public ulong TickCount
        {
            get { return _tickCount; }
        }

        public bool IsYieldNextTick
        {
            get { return _kind == StepResultKind.YieldNextTick; }
        }

        public bool IsCompleted
        {
            get { return _kind == StepResultKind.Completed; }
        }

        public bool IsFault
        {
            get { return _kind == StepResultKind.Fault; }
        }

        public static StepResult YieldNextTick(ulong tickCount)
        {
            return new StepResult(StepResultKind.YieldNextTick, ManagedStatus.Ok, tickCount);
        }

        public static StepResult Completed(ulong tickCount)
        {
            return new StepResult(StepResultKind.Completed, ManagedStatus.Completed, tickCount);
        }

        public static StepResult Fault(ulong tickCount)
        {
            return new StepResult(StepResultKind.Fault, ManagedStatus.Fault, tickCount);
        }

        internal StepResultV1 ToContract()
        {
            return new StepResultV1(_status, _tickCount);
        }

        internal static StepResult FromContract(StepResultV1 result)
        {
            StepResultKind kind;
            if (result.Status == ManagedStatus.Completed)
            {
                kind = StepResultKind.Completed;
            }
            else if (result.Status == ManagedStatus.Ok)
            {
                kind = StepResultKind.YieldNextTick;
            }
            else
            {
                // Fault (1) and every unknown status land here: never
                // reinterpret an unrecognized status as a yield.
                kind = StepResultKind.Fault;
            }
            return new StepResult(kind, result.Status, result.TickCount);
        }

        public bool Equals(StepResult other)
        {
            return _kind == other._kind
                && _status == other._status
                && _tickCount == other._tickCount;
        }

        public override bool Equals(object obj)
        {
            if (!(obj is StepResult))
            {
                return false;
            }
            return Equals((StepResult)obj);
        }

        public override int GetHashCode()
        {
            unchecked
            {
                int hash = (int)_kind;
                hash = (hash * 397) ^ _status;
                hash = (hash * 397) ^ _tickCount.GetHashCode();
                return hash;
            }
        }

        public static bool operator ==(StepResult left, StepResult right)
        {
            return left.Equals(right);
        }

        public static bool operator !=(StepResult left, StepResult right)
        {
            return !left.Equals(right);
        }
    }
}

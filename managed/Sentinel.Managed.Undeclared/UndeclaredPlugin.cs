// Negative fixture, part 2 of 2: plugin assembly that references the
// undeclared dependency assembly.
//
// Intended build (see README.md in this folder): compile this file on
// its own with csc (/langversion:5) into Sentinel.Managed.Undeclared.dll,
// referencing Sentinel.PluginApi.dll, Sentinel.Managed.Contract.dll and
// the separately compiled UndeclaredDependency.dll from part 1. Do not
// add a .csproj for this folder and do not compile the two files in a
// single csc invocation.
//
// Entry point: Sentinel.Managed.Undeclared.UndeclaredPlugin.

using System;
using Sentinel;
using UndeclaredDependency;

[assembly: SentinelPlugin("Sentinel.Managed.Undeclared", Version = "0.1.0")]

namespace Sentinel.Managed.Undeclared
{
    /// <summary>
    /// Negative-fixture plugin. OnTick reads Marker.Value from the
    /// undeclared dependency assembly, so the reference to that assembly
    /// is preserved in this assembly's manifest and cannot be discarded
    /// as unused. The host is expected to reject this plugin before the
    /// entry type is instantiated or ticked, because UndeclaredDependency
    /// is not a declared/allowed dependency; OnTick reading the marker is
    /// what keeps the offending reference present for that check.
    /// </summary>
    public sealed class UndeclaredPlugin : Plugin
    {
        private ulong _tickCount;

        public UndeclaredPlugin()
        {
        }

        public override StepResult OnTick(Tick tick)
        {
            _tickCount++;
            ulong count = _tickCount;

            // The read below is load-bearing: it emits the reference to
            // UndeclaredDependency into this assembly.
            string marker = Marker.Value;
            if (string.IsNullOrEmpty(marker))
            {
                return StepResult.Fault(count);
            }

            return StepResult.YieldNextTick(count);
        }
    }
}

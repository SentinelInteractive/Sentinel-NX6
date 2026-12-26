using System;
using System.Globalization;
using Sentinel;

namespace Sentinel.Managed.Fixture
{
    /// <summary>
    /// Failed-load fixture. OnLoad submits one ped spawn through the
    /// public PluginContext.World facade, polls the returned request
    /// exactly three times (bounded, without waiting), logs the submit
    /// and pre-throw snapshots, then deliberately throws so the
    /// generation is rejected after the spawn request was admitted.
    /// With the runner's synthetic model delay of zero, the polls issue
    /// the creator receipt the host must clean up on load failure.
    /// OnTick is a negative oracle: a correctly rejected generation
    /// never ticks.
    /// </summary>
    public sealed class FailedLoadPlugin : Plugin
    {
        private const ulong ModelKeyFailedLoad = 0xDDDDDDDDDDDDDDDDUL;
        private const float HeadingDegrees = 87.5f;
        private const uint TimeoutMilliseconds = 5000;
        private const int PollCount = 3;

        private PluginContext _context;

        public FailedLoadPlugin()
        {
        }

        public override void OnLoad(PluginContext context)
        {
            _context = context;

            SpawnRequest request = context.World.SpawnPed(
                new ModelKey(ModelKeyFailedLoad),
                new WorldPosition(12.5f, -3.25f, 7.0f),
                HeadingDegrees,
                TimeoutMilliseconds);
            LogRequest("fixture failed_load submit", request);

            for (int poll = 0; poll < PollCount; poll++)
            {
                request.Poll();
            }
            LogRequest("fixture failed_load throw", request);

            throw new InvalidOperationException("fixture failed_load deliberate throw");
        }

        public override StepResult OnTick(Tick tick)
        {
            throw new InvalidOperationException("failed-load generation must never tick");
        }

        public override void OnUnload()
        {
        }

        private void LogRequest(string label, SpawnRequest request)
        {
            EntityRef entity;
            bool hasEntity = request.TryGetEntity(out entity);
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "{0} state={1} status={2} mayHaveStarted={3} entityValid={4}",
                label,
                request.State,
                (int)request.Status,
                request.MayHaveStarted,
                hasEntity && entity.IsValid));
        }

        private void TryLog(string message)
        {
            if (_context != null && _context.Log != null)
            {
                _context.Log.Write(message);
            }
        }
    }
}

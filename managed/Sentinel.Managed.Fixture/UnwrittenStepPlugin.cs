using Sentinel.Managed.Contract;

namespace Sentinel.Managed.Fixture
{
    public sealed class UnwrittenStepPlugin : IManagedProgramV1
    {
        private PluginContextV1 _context;

        public UnwrittenStepPlugin()
        {
        }

        public void OnLoad(PluginContextV1 context)
        {
            _context = context;
            TryLog("fixture unwritten_step load");
        }

        public StepResultV1 OnTick(TickV1 tick)
        {
            TryLog("fixture unwritten_step tick returning_default=True");
            return default(StepResultV1);
        }

        public void OnUnload()
        {
            TryLog("fixture unwritten_step unload");
        }

        private void TryLog(string message)
        {
            try
            {
                if (_context != null && _context.LogSink != null)
                {
                    _context.LogSink.Write(message);
                }
            }
            catch
            {
                // Logging must not change the step result or unload outcome.
            }
        }
    }
}

using System.Drawing;
using Sentinel.Managed.Contract;

namespace Rage
{
    public static class PluginControls
    {
        private static IControlsServiceV1 Service()
        {
            return LocalCompatibility.RequireService<IControlsServiceV1>("PluginControls", "Controls unavailable");
        }

        public static void Register()
        {
            LocalCompatibility.CheckStatus(Service().Register(), "PluginControls.Register", null);
        }

        public static int Poll(out ulong frame, out bool focused)
        {
            int events;
            LocalCompatibility.CheckStatus(Service().Poll(out events, out frame, out focused),
                "PluginControls.Poll", null);
            return events;
        }

        public static void Draw(string message)
        {
            Graphics.DrawRectangle(new RectangleF(24, 64, 375, 40), Color.FromArgb(255, 10, 15, 20));
            Graphics.DrawText(message, "Arial", 18, new PointF(34, 72), Color.White);
        }
    }
}

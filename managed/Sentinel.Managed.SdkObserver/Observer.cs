using System;
using Sentinel;
using Sentinel.Managed.Contract;
using Rage.Native;

[assembly: SentinelPlugin("Sentinel.Managed.SdkObserver", Version = "1.0.0")]
namespace Sentinel.Managed.SdkObserver
{
    public sealed class Observer : Rage.Plugin
    {
        private ILogSinkV1 log;
        public override void OnLoad(PluginContext context) { log = context.Log; }

        public override StepResult OnTick(Tick tick)
        {
            if (tick.Index == 10)
            {
                Rage.Ped player = Rage.Player.GetCharacter(Rage.WorldMode.Synthetic);
                if (player == null || player.HeadingDegrees != 45f || player.Position.X != 2f
                    || player.Model.Value != 0x123456789abcdef0UL)
                    throw new InvalidOperationException("Unexpected player observation");
                log.Write("sdk:player");
                return StepResult.YieldNextTick(tick.Index);
            }
            Rage.Entity[] rows = Rage.World.GetAllEntities();
            Rage.Ped ped = Array.Find(rows, e => e is Rage.Ped) as Rage.Ped;
            Rage.Vehicle vehicle;
            if (rows.Length != 3 || ped == null || ped.HeadingDegrees != 0.5f
                || !ped.TryGetCurrentVehicle(out vehicle) || vehicle.Speed != 12.5f
                || vehicle.Model.Value != 0x777788889999aaaaUL || !vehicle.HasColorPair(7, 9)
                || vehicle.HasColorPair(9, 7))
                throw new InvalidOperationException("Unexpected fixture observations");
            try
            {
                GC.KeepAlive(vehicle.Occupants);
                throw new InvalidOperationException("Count alone cannot identify occupants");
            }
            catch (NativeCallException error) { if (error.Status != NativeCallStatus.Unsupported) throw; }
            try
            {
                GC.KeepAlive(Rage.Game.Player);
                throw new InvalidOperationException("V4 has no player service");
            }
            catch (NativeCallException error) { if (error.Status != NativeCallStatus.Unsupported) throw; }
            log.Write("sdk:observer:" + tick.Index);
            return StepResult.YieldNextTick(tick.Index);
        }
    }
}

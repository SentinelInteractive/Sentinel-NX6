using System;
using Sentinel.Managed.Contract;

namespace Sentinel.Managed.Companion
{
    internal sealed class Pair
    {
        private Rage.EntitySpawnRequest<Rage.Ped> walking;
        private Rage.EntitySpawnRequest<Rage.Vehicle> parking;
        private Rage.Ped ped;
        private Rage.Vehicle car;
        private bool closed;
        internal bool Ready { get { return !closed && ped != null && car != null; } }

        internal void Advance()
        {
            if (closed || Ready) return;
            if (walking == null)
            {
                walking = Rage.World.CreatePed(Rage.WorldMode.Synthetic, new ModelKey(1),
                    new WorldPosition(8, 0, 0), 0);
                return;
            }
            if (ped == null)
            {
                if (walking.Poll() == RequestState.Pending) return;
                if (!walking.TryGetEntity(out ped)) throw new InvalidOperationException("Ped: " + walking.Status);
                parking = Rage.World.CreateVehicle(Rage.WorldMode.Synthetic, new ModelKey(2),
                    new WorldPosition(0, 4, 0), 0);
                return;
            }
            if (parking.Poll() == RequestState.Pending) return;
            if (!parking.TryGetEntity(out car)) throw new InvalidOperationException("Car: " + parking.Status);
        }

        private static void Release<T>(Rage.EntitySpawnRequest<T> request) where T : Rage.Entity
        {
            if (request == null) return;
            if (!request.IsTerminal) request.Cancel();
            T entity;
            if (request.TryGetEntity(out entity))
            {
                NativeCallStatus result = Rage.World.Delete(entity);
                if (result != NativeCallStatus.Ok) throw new InvalidOperationException("Delete: " + result);
            }
            else if (!request.IsTerminal || request.MayHaveStarted)
                throw new InvalidOperationException("Unresolved spawn: " + request.Status);
        }

        internal void Close()
        {
            if (closed) return;
            closed = true;
            try { Release(parking); }
            finally { Release(walking); }
        }
    }
}

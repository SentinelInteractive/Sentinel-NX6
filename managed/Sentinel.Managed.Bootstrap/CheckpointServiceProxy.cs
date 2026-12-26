using System;
using System.Collections.Generic;
using System.Drawing;
using System.Drawing.Drawing2D;
using Sentinel.Managed.Contract;

namespace Sentinel.Managed.Bootstrap
{
    // Explicitly supplied world-to-screen projector for checkpoint
    // effects. Coordinates and radius are in virtual 1920x1080 units.
    // Returning false means the checkpoint is not drawable this frame
    // (for example behind the camera); it is not an error. The host
    // owns this callback and its camera source; the checkpoint proxy
    // never invents a projection of its own.
    internal delegate bool CheckpointProjector(CheckpointRecordV1 checkpoint,
        out float screenX, out float screenY, out float screenRadius);

    // Bounded host checkpoint desired-state store (at most 128
    // accepted registrations). Create/update/delete mutate only the
    // record store under a lock, on copied records; no drawing
    // happens there and acceptance is not an applied visual effect
    // or a title checkpoint: RecordCount/Exists/Get report accepted
    // registrations only. A checkpoint's
    // visual effect appears or disappears solely when the host calls
    // FlushPostPresent with a real graphics target, which snapshots
    // the accepted records, invokes the supplied projector outside the
    // lock (on copies), and draws each projected marker. Without an
    // explicitly supplied projector there is no camera source, so
    // creation is refused with Unsupported instead of faking a
    // projection. This proxy claims no wiring to any live present
    // pass.
    internal sealed class CheckpointServiceProxy : MarshalByRefObject, ICheckpointServiceV1
    {
        private readonly object _gate = new object();
        private readonly CheckpointProjector _projector;
        private readonly bool _residentDesiredState;
        private readonly Dictionary<ulong, CheckpointRecordV1> _records =
            new Dictionary<ulong, CheckpointRecordV1>();
        private ulong _nextId = 1UL;

        // Default (no projector): creation is refused Unsupported, exactly
        // as before. Preserved verbatim for existing hosts/tests.
        public CheckpointServiceProxy()
            : this(null, false)
        {
        }

        public CheckpointServiceProxy(CheckpointProjector projector)
            : this(projector, false)
        {
        }

        // Explicit resident desired-state mode: registrations are
        // accepted into the bounded store WITHOUT a projector. Acceptance
        // still means desired state only -- FlushPostPresent emits no
        // marker and no visual effect while _projector is null, and no
        // fake projector is installed. The resident wrapper
        // (ResidentCheckpointService) layers op20/op21 synchronization to
        // the Rust runtime registry on top of this store; marker
        // production from a proven camera stays with the runtime world
        // producer, and this proxy's own projection conversions keep the
        // exact Unsupported behavior.
        public CheckpointServiceProxy(bool residentDesiredState)
            : this(null, residentDesiredState)
        {
        }

        private CheckpointServiceProxy(CheckpointProjector projector, bool residentDesiredState)
        {
            _projector = projector;
            _residentDesiredState = residentDesiredState;
        }

        public bool AllowsRegistrationWithoutProjector
        {
            get { return _residentDesiredState; }
        }

        public override object InitializeLifetimeService()
        {
            return null;
        }

        public bool HasProjector
        {
            get { return _projector != null; }
        }

        public int RecordCount
        {
            get { lock (_gate) { return _records.Count; } }
        }

        public NativeCallStatus CreateCheckpoint(CheckpointRecordV1 record,
            out ulong checkpointId, out string reason)
        {
            checkpointId = 0UL;
            if (record.Id != 0UL)
            {
                reason = "checkpoint creation record id must be 0; the host assigns ids";
                return NativeCallStatus.InvalidArgument;
            }
            CheckpointRecordV1 stored;
            if (!TryValidate(record, out stored, out reason))
            {
                return NativeCallStatus.InvalidArgument;
            }
            if (_projector == null && !_residentDesiredState)
            {
                reason = "no checkpoint projector supplied; refusing to fake a world projection";
                return NativeCallStatus.Unsupported;
            }
            lock (_gate)
            {
                if (_records.Count >= CheckpointContractV1.MaximumRecords)
                {
                    reason = "checkpoint limit exceeded (128 records)";
                    return NativeCallStatus.LimitExceeded;
                }
                ulong id = _nextId;
                for (;;)
                {
                    _nextId++;
                    if (_nextId == 0UL)
                    {
                        _nextId = 1UL;
                    }
                    if (!_records.ContainsKey(id))
                    {
                        break;
                    }
                    id = _nextId;
                }
                stored.Id = id;
                _records.Add(id, stored);
                checkpointId = id;
            }
            reason = null;
            return NativeCallStatus.Ok;
        }

        public NativeCallStatus UpdateCheckpoint(CheckpointRecordV1 record, out string reason)
        {
            if (record.Id == 0UL)
            {
                reason = "checkpoint id must not be 0";
                return NativeCallStatus.InvalidArgument;
            }
            CheckpointRecordV1 stored;
            if (!TryValidate(record, out stored, out reason))
            {
                return NativeCallStatus.InvalidArgument;
            }
            lock (_gate)
            {
                if (!_records.ContainsKey(record.Id))
                {
                    reason = "checkpoint not found";
                    return NativeCallStatus.NotFound;
                }
                _records[record.Id] = stored;
            }
            reason = null;
            return NativeCallStatus.Ok;
        }

        public NativeCallStatus DeleteCheckpoint(ulong checkpointId, out string reason)
        {
            if (checkpointId == 0UL)
            {
                reason = "checkpoint id must not be 0";
                return NativeCallStatus.InvalidArgument;
            }
            lock (_gate)
            {
                if (!_records.Remove(checkpointId))
                {
                    reason = "checkpoint not found";
                    return NativeCallStatus.NotFound;
                }
            }
            reason = null;
            return NativeCallStatus.Ok;
        }

        public NativeCallStatus GetCheckpoint(ulong checkpointId,
            out CheckpointRecordV1 record, out string reason)
        {
            record = new CheckpointRecordV1();
            if (checkpointId == 0UL)
            {
                reason = "checkpoint id must not be 0";
                return NativeCallStatus.InvalidArgument;
            }
            lock (_gate)
            {
                CheckpointRecordV1 stored;
                if (!_records.TryGetValue(checkpointId, out stored))
                {
                    reason = "checkpoint not found";
                    return NativeCallStatus.NotFound;
                }
                record = stored;
            }
            reason = null;
            return NativeCallStatus.Ok;
        }

        public NativeCallStatus Exists(ulong checkpointId, out bool exists, out string reason)
        {
            exists = false;
            if (checkpointId == 0UL)
            {
                reason = "checkpoint id must not be 0";
                return NativeCallStatus.InvalidArgument;
            }
            lock (_gate)
            {
                exists = _records.ContainsKey(checkpointId);
            }
            reason = null;
            return NativeCallStatus.Ok;
        }

        // Draws every accepted checkpoint registration onto a host-supplied target using
        // the supplied projector. Resolution is the actual observed
        // host size; projector coordinates are virtual 1920x1080 and
        // are scaled by resolution / 1920x1080. Returns the number of
        // checkpoints actually drawn. Records whose projector returns
        // false, faults, or reports non-finite or non-positive output
        // are skipped this frame without affecting the others. The
        // caller owns the target and must call this from its own UI
        // pass each frame it wants effects visible.
        public int FlushPostPresent(Graphics target, Size resolution)
        {
            if (target == null)
            {
                throw new ArgumentNullException("target");
            }
            if (resolution.Width <= 0 || resolution.Height <= 0)
            {
                throw new ArgumentOutOfRangeException("resolution",
                    "Resolution must be a positive actual host size.");
            }
            if (_projector == null)
            {
                return 0;
            }
            List<CheckpointRecordV1> snapshot;
            lock (_gate)
            {
                snapshot = new List<CheckpointRecordV1>(_records.Values);
            }
            if (snapshot.Count == 0)
            {
                return 0;
            }
            int drawn = 0;
            GraphicsState state = target.Save();
            try
            {
                float scaleX = (float)resolution.Width / GraphicsContractV1.VirtualWidth;
                float scaleY = (float)resolution.Height / GraphicsContractV1.VirtualHeight;
                target.ScaleTransform(scaleX, scaleY);
                for (int index = 0; index < snapshot.Count; index++)
                {
                    CheckpointRecordV1 record = snapshot[index];
                    float screenX;
                    float screenY;
                    float screenRadius;
                    bool projected;
                    try
                    {
                        projected = _projector(record, out screenX, out screenY, out screenRadius);
                    }
                    catch (Exception)
                    {
                        continue;
                    }
                    if (!projected
                        || !Finite(screenX) || !Finite(screenY) || !Finite(screenRadius)
                        || screenRadius <= 0f)
                    {
                        continue;
                    }
                    float radius = screenRadius > 512f ? 512f : screenRadius;
                    try
                    {
                        DrawCheckpoint(target, record, screenX, screenY, radius);
                        drawn++;
                    }
                    catch (Exception)
                    {
                        // Skip the faulting record; the frame continues.
                    }
                }
            }
            finally
            {
                target.Restore(state);
            }
            return drawn;
        }

        private static void DrawCheckpoint(Graphics target, CheckpointRecordV1 record,
            float centerX, float centerY, float radius)
        {
            Color color = Color.FromArgb(record.Argb);
            float x = centerX - radius;
            float y = centerY - radius;
            float diameter = radius * 2f;
            using (SolidBrush brush = new SolidBrush(color))
            using (Pen pen = new Pen(Color.FromArgb(255, 255, 255, 255), 2f))
            {
                target.FillEllipse(brush, x, y, diameter, diameter);
                target.DrawEllipse(pen, x, y, diameter, diameter);
            }
            if (!string.IsNullOrEmpty(record.Name))
            {
                using (Font font = new Font("Arial", 12f, FontStyle.Regular, GraphicsUnit.Point))
                using (SolidBrush brush = new SolidBrush(color))
                {
                    target.DrawString(record.Name, font, brush,
                        centerX + radius + 4f, centerY - 8f);
                }
            }
        }

        private static bool TryValidate(CheckpointRecordV1 record,
            out CheckpointRecordV1 stored, out string reason)
        {
            stored = record;
            if (!Finite(record.PositionX) || !Finite(record.PositionY) || !Finite(record.PositionZ))
            {
                reason = "checkpoint position must be finite";
                return false;
            }
            if (!Finite(record.Radius) || record.Radius <= 0f
                || record.Radius > CheckpointContractV1.MaximumRadius)
            {
                reason = "checkpoint radius is out of range";
                return false;
            }
            if (!Finite(record.DirectionX) || !Finite(record.DirectionY) || !Finite(record.DirectionZ))
            {
                reason = "checkpoint direction must be finite";
                return false;
            }
            if (record.DirectionX == 0f && record.DirectionY == 0f && record.DirectionZ == 0f)
            {
                reason = "checkpoint direction must not be zero";
                return false;
            }
            string name = record.Name == null ? string.Empty : record.Name;
            if (name.Length > CheckpointContractV1.MaximumNameLength)
            {
                reason = "checkpoint name exceeds the maximum length";
                return false;
            }
            stored.Name = name;
            reason = null;
            return true;
        }

        internal static bool Finite(float value)
        {
            return !float.IsNaN(value) && !float.IsInfinity(value);
        }
    }
}

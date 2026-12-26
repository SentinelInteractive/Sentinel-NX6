using System;
using System.Collections.Generic;
using System.Drawing;
using System.Drawing.Drawing2D;
using System.Windows.Forms;
using Sentinel.Managed.Contract;

namespace Sentinel.Managed.Bootstrap
{
    // Resident-mode enqueue transport behind GraphicsServiceProxy. When a
    // sink is supplied, every validated command is forwarded to the Rust
    // host through facade operation 10 instead of the local GDI queue:
    // kind is 1 text, 2 rectangle, 3 line, 4 marker; words is exactly 16
    // u64 slots with words[0]=kind, words[1..8] the f32 geometry (one f32
    // bit pattern in the low 32 bits of each word, in DrawCommand args
    // order), words[9]=ARGB, words[10]=font size bits (text only, else
    // 0), words[11..15]=0. Text payload is UTF-8 of fontName + '\n' +
    // text; other kinds carry a null payload. Implementations return a
    // NativeCallStatus plus a bounded reason (null on Ok) and must not
    // throw ordinary exceptions into the proxy (the proxy also contains
    // them as Fault). Validation stays in the proxy; the sink only
    // transports an already-validated command.
    internal interface IGraphicsEnqueueSink
    {
        NativeCallStatus Enqueue(uint kind, ulong[] words, byte[] payload, out string reason);
    }

    // Resident-mode resolution source behind GraphicsServiceProxy. When a
    // source is supplied, GetResolution delegates to it (facade operation
    // 11) instead of reporting the locally observed flush size. A
    // NotReady result means the host has not observed a real size yet;
    // the virtual 1920x1080 size is never reported as an observed host
    // size through either path.
    internal interface IGraphicsResolutionSource
    {
        NativeCallStatus TryGetResolution(out int width, out int height, out string reason);
    }

    // Resident-mode camera projection source behind GraphicsServiceProxy
    // (facade operation 12: words[0..2] world xyz f32 bits in, words[3]
    // screen x and words[4] screen y f32 bits out). Until the host has
    // captured a real camera the source answers Unsupported and the
    // proxy maps it to the exact existing projection reason; no
    // projection is ever fabricated managed-side. ScreenToWorld has no
    // resident operation and stays Unsupported in both modes.
    internal interface IGraphicsWorldProjectionSource
    {
        NativeCallStatus WorldToScreen(float worldX, float worldY, float worldZ,
            out float screenX, out float screenY, out string reason);
    }
    // Bounded host 2D draw queue with a real GDI+ flush. Enqueue calls
    // copy and bound each payload and return promptly; nothing is drawn
    // until the host supplies a real System.Drawing.Graphics target and
    // an actual resolution to FlushPostPresent. This proxy claims no
    // wiring to any live present pass: a host that never calls
    // FlushPostPresent draws nothing, and a queued item is accepted by
    // this queue only because this proxy itself contains the renderer
    // used by that flush. All plugin coordinates are virtual
    // 1920x1080 and are scaled to the observed resolution at flush.
    // The queue holds at most 4096 items per frame; FlushPostPresent
    // atomically swaps the queue out (items enqueued during a flush
    // belong to the next frame) and renders the snapshot outside the
    // lock, so enqueue threads never block behind drawing and the
    // projector-free rendering path cannot deadlock on reentry.
    // No actual resolution is observed until a flush supplies one:
    // the observed fields start unset (0) and GetResolution reports
    // NotReady rather than fabricating the virtual size as host size.
    internal sealed class GraphicsServiceProxy : MarshalByRefObject, IGraphicsServiceV1
    {
        // Resident-mode (operation 11) NotReady reason. The local-mode
        // reason below is unchanged: it names FlushPostPresent, which is
        // the only local observation path.
        internal const string ResidentResolutionNotReadyReason =
            "No host resolution has been observed yet; the resident host has not reported an actual size.";

        // Exact existing projection refusal, shared by both local
        // conversions and the resident WorldToScreen path (operation 12
        // answers Unsupported until the host captures a real camera).
        internal const string ProjectionUnavailableReason =
            "camera source is not proven; no world projection is available";

        // Resident-mode alpha refusal: the host copy seam cannot blend,
        // so a non-opaque ARGB (alpha byte other than 0xFF) is rejected
        // Unsupported here instead of being forwarded and silently
        // drawn opaque or dropped host-side. Local (GDI) mode blends
        // correctly and is unaffected. Single definition point if the
        // exact wording is revised.
        internal const string ResidentAlphaUnsupportedReason =
            "resident graphics enqueue rejected: non-opaque alpha cannot be blended by the host copy seam";

        private static readonly System.Text.Encoding ResidentPayloadEncoding =
            new System.Text.UTF8Encoding(false, false);

        private readonly object _gate = new object();
        private readonly List<DrawItem> _queue = new List<DrawItem>();
        private readonly IGraphicsEnqueueSink _enqueueSink;
        private readonly IGraphicsResolutionSource _resolutionSource;
        private readonly IGraphicsWorldProjectionSource _worldProjectionSource;
        private int _observedWidth;
        private int _observedHeight;
        private int _totalDrawn;

        private sealed class DrawItem
        {
            internal GraphicsDrawKind Kind;
            internal string Text;
            internal string FontName;
            internal float FontSize;
            internal float X1;
            internal float Y1;
            internal float X2;
            internal float Y2;
            internal float Width;
            internal float Height;
            internal float Thickness;
            internal float Diameter;
            internal int Argb;
            internal bool HasClip;
            internal float ClipX;
            internal float ClipY;
            internal float ClipWidth;
            internal float ClipHeight;
        }

        private enum GraphicsDrawKind
        {
            Text = 0,
            Rectangle = 1,
            Line = 2,
            Marker = 3
        }

        public GraphicsServiceProxy()
            : this(null, null, null)
        {
        }

        // Resident mode: validated commands forward to the host sink
        // (facade operation 10) and GetResolution delegates to the host
        // resolution source (operation 11). The local queue and the
        // FlushPostPresent/GDI path stay inert in this mode (the queue
        // remains empty). MeasureText and ScreenToWorld are unchanged;
        // WorldToScreen uses the optional resident projection source.
        internal GraphicsServiceProxy(IGraphicsEnqueueSink enqueueSink,
            IGraphicsResolutionSource resolutionSource)
            : this(enqueueSink, resolutionSource, null)
        {
        }

        internal GraphicsServiceProxy(IGraphicsEnqueueSink enqueueSink,
            IGraphicsResolutionSource resolutionSource,
            IGraphicsWorldProjectionSource worldProjectionSource)
        {
            _enqueueSink = enqueueSink;
            _resolutionSource = resolutionSource;
            _worldProjectionSource = worldProjectionSource;
        }

        internal bool IsResidentMode
        {
            get
            {
                return _enqueueSink != null || _resolutionSource != null
                    || _worldProjectionSource != null;
            }
        }

        public override object InitializeLifetimeService()
        {
            return null;
        }

        public int QueuedCount
        {
            get { lock (_gate) { return _queue.Count; } }
        }

        public int TotalDrawnCount
        {
            get { lock (_gate) { return _totalDrawn; } }
        }

        public NativeCallStatus EnqueueText(GraphicsTextCommandV1 command, out string reason)
        {
            if (command.Text == null)
            {
                reason = "text must not be null";
                return NativeCallStatus.InvalidArgument;
            }
            if (command.Text.Length > GraphicsContractV1.MaximumTextLength)
            {
                reason = "text exceeds the maximum length";
                return NativeCallStatus.InvalidArgument;
            }
            if (!ValidFont(command.FontName, command.FontSize, out reason))
            {
                return NativeCallStatus.InvalidArgument;
            }
            if (!Finite(command.X) || !Finite(command.Y))
            {
                reason = "text position must be finite";
                return NativeCallStatus.InvalidArgument;
            }
            if (command.HasClip
                && (!Finite(command.ClipX) || !Finite(command.ClipY)
                    || !Finite(command.ClipWidth) || !Finite(command.ClipHeight)
                    || command.ClipWidth < 0f || command.ClipHeight < 0f))
            {
                reason = "clip rectangle must be finite with non-negative size";
                return NativeCallStatus.InvalidArgument;
            }
            DrawItem item = new DrawItem();
            item.Kind = GraphicsDrawKind.Text;
            item.Text = command.Text;
            item.FontName = command.FontName;
            item.FontSize = command.FontSize;
            item.X1 = command.X;
            item.Y1 = command.Y;
            item.Argb = command.Argb;
            item.HasClip = command.HasClip;
            item.ClipX = command.ClipX;
            item.ClipY = command.ClipY;
            item.ClipWidth = command.ClipWidth;
            item.ClipHeight = command.ClipHeight;
            return Enqueue(item, out reason);
        }

        public NativeCallStatus EnqueueRectangle(GraphicsRectangleCommandV1 command, out string reason)
        {
            if (!Finite(command.X) || !Finite(command.Y)
                || !Finite(command.Width) || !Finite(command.Height))
            {
                reason = "rectangle coordinates must be finite";
                return NativeCallStatus.InvalidArgument;
            }
            if (command.Width < 0f || command.Height < 0f)
            {
                reason = "rectangle size must not be negative";
                return NativeCallStatus.InvalidArgument;
            }
            DrawItem item = new DrawItem();
            item.Kind = GraphicsDrawKind.Rectangle;
            item.X1 = command.X;
            item.Y1 = command.Y;
            item.Width = command.Width;
            item.Height = command.Height;
            item.Argb = command.Argb;
            return Enqueue(item, out reason);
        }

        public NativeCallStatus EnqueueLine(GraphicsLineCommandV1 command, out string reason)
        {
            if (!Finite(command.X1) || !Finite(command.Y1)
                || !Finite(command.X2) || !Finite(command.Y2)
                || !Finite(command.Thickness))
            {
                reason = "line coordinates and thickness must be finite";
                return NativeCallStatus.InvalidArgument;
            }
            if (command.Thickness <= 0f
                || command.Thickness > GraphicsContractV1.MaximumLineThickness)
            {
                reason = "line thickness is out of range";
                return NativeCallStatus.InvalidArgument;
            }
            DrawItem item = new DrawItem();
            item.Kind = GraphicsDrawKind.Line;
            item.X1 = command.X1;
            item.Y1 = command.Y1;
            item.X2 = command.X2;
            item.Y2 = command.Y2;
            item.Thickness = command.Thickness;
            item.Argb = command.Argb;
            return Enqueue(item, out reason);
        }

        public NativeCallStatus EnqueueMarker(GraphicsMarkerCommandV1 command, out string reason)
        {
            if (!Finite(command.X) || !Finite(command.Y) || !Finite(command.Diameter))
            {
                reason = "marker coordinates and diameter must be finite";
                return NativeCallStatus.InvalidArgument;
            }
            if (command.Diameter <= 0f
                || command.Diameter > GraphicsContractV1.MaximumMarkerDiameter)
            {
                reason = "marker diameter is out of range";
                return NativeCallStatus.InvalidArgument;
            }
            DrawItem item = new DrawItem();
            item.Kind = GraphicsDrawKind.Marker;
            item.X1 = command.X;
            item.Y1 = command.Y;
            item.Diameter = command.Diameter;
            item.Argb = command.Argb;
            return Enqueue(item, out reason);
        }

        public NativeCallStatus MeasureText(string text, string fontName, float fontSize,
            out int width, out int height, out string reason)
        {
            width = 0;
            height = 0;
            if (text == null)
            {
                reason = "text must not be null";
                return NativeCallStatus.InvalidArgument;
            }
            if (text.Length > GraphicsContractV1.MaximumTextLength)
            {
                reason = "text exceeds the maximum length";
                return NativeCallStatus.InvalidArgument;
            }
            if (!ValidFont(fontName, fontSize, out reason))
            {
                return NativeCallStatus.InvalidArgument;
            }
            try
            {
                using (Font font = CreateFont(fontName, fontSize))
                {
                    Size measured = TextRenderer.MeasureText(text, font);
                    width = measured.Width;
                    height = measured.Height;
                }
                reason = null;
                return NativeCallStatus.Ok;
            }
            catch (ArgumentException)
            {
                reason = "font is not available";
                return NativeCallStatus.InvalidArgument;
            }
            catch (Exception)
            {
                reason = "text measurement faulted";
                return NativeCallStatus.Fault;
            }
        }

        public NativeCallStatus GetResolution(out int width, out int height, out string reason)
        {
            if (_resolutionSource != null)
            {
                int residentWidth;
                int residentHeight;
                NativeCallStatus residentStatus;
                try
                {
                    residentStatus = _resolutionSource.TryGetResolution(
                        out residentWidth, out residentHeight, out reason);
                }
                catch (Exception)
                {
                    width = 0;
                    height = 0;
                    reason = "resident host resolution query faulted";
                    return NativeCallStatus.Fault;
                }
                if (!NativeCallStatusInfo.IsKnown(residentStatus))
                {
                    width = 0;
                    height = 0;
                    reason = "resident host resolution query returned an unknown status";
                    return NativeCallStatus.BadState;
                }
                if (residentStatus != NativeCallStatus.Ok)
                {
                    width = 0;
                    height = 0;
                    if (string.IsNullOrEmpty(reason))
                    {
                        reason = residentStatus == NativeCallStatus.NotReady
                            ? ResidentResolutionNotReadyReason
                            : "resident host refused the resolution query without supplying a reason";
                    }
                    return residentStatus;
                }
                // Keep the locally observed fields in step for any host
                // code that reads them after a resident query.
                lock (_gate)
                {
                    _observedWidth = residentWidth;
                    _observedHeight = residentHeight;
                }
                width = residentWidth;
                height = residentHeight;
                reason = null;
                return NativeCallStatus.Ok;
            }
            lock (_gate)
            {
                width = _observedWidth;
                height = _observedHeight;
            }
            if (width <= 0 || height <= 0)
            {
                width = 0;
                height = 0;
                reason = "No host resolution has been observed yet; FlushPostPresent has not supplied an actual host size.";
                return NativeCallStatus.NotReady;
            }
            reason = null;
            return NativeCallStatus.Ok;
        }

        public NativeCallStatus ScreenToWorld(float screenX, float screenY,
            out float worldX, out float worldY, out float worldZ, out string reason)
        {
            worldX = 0f;
            worldY = 0f;
            worldZ = 0f;
            if (!Finite(screenX) || !Finite(screenY))
            {
                reason = "screen coordinates must be finite";
                return NativeCallStatus.InvalidArgument;
            }
            reason = ProjectionUnavailableReason;
            return NativeCallStatus.Unsupported;
        }

        public NativeCallStatus WorldToScreen(float worldX, float worldY, float worldZ,
            out float screenX, out float screenY, out string reason)
        {
            screenX = 0f;
            screenY = 0f;
            reason = null;
            if (!Finite(worldX) || !Finite(worldY) || !Finite(worldZ))
            {
                reason = "world coordinates must be finite";
                return NativeCallStatus.InvalidArgument;
            }
            if (_worldProjectionSource != null)
            {
                // Resident mode (operation 12). The source answers
                // Unsupported with the exact projection reason until the
                // host has captured a proven camera; Ok outputs are
                // validated finite here before they cross to the plugin.
                float projectedX;
                float projectedY;
                NativeCallStatus projectedStatus;
                try
                {
                    projectedStatus = _worldProjectionSource.WorldToScreen(
                        worldX, worldY, worldZ, out projectedX, out projectedY, out reason);
                }
                catch (Exception)
                {
                    reason = "resident camera projection faulted";
                    return NativeCallStatus.Fault;
                }
                if (!NativeCallStatusInfo.IsKnown(projectedStatus))
                {
                    reason = ProjectionUnavailableReason;
                    return NativeCallStatus.BadState;
                }
                if (projectedStatus != NativeCallStatus.Ok)
                {
                    if (projectedStatus == NativeCallStatus.Unsupported
                        || string.IsNullOrEmpty(reason))
                    {
                        reason = ProjectionUnavailableReason;
                    }
                    return projectedStatus;
                }
                if (!Finite(projectedX) || !Finite(projectedY))
                {
                    reason = ProjectionUnavailableReason;
                    return NativeCallStatus.BadState;
                }
                screenX = projectedX;
                screenY = projectedY;
                reason = null;
                return NativeCallStatus.Ok;
            }
            reason = ProjectionUnavailableReason;
            return NativeCallStatus.Unsupported;
        }

        // Renders the currently queued frame onto a host-supplied target.
        // Resolution is the actual observed host size for this pass and
        // becomes the new observed resolution; virtual coordinates are
        // scaled by resolution / 1920x1080. Returns the number of items
        // actually drawn this pass. A single item whose rendering faults
        // (for example an unavailable font) is skipped and not counted;
        // the rest of the frame still draws. The caller owns the target
        // and must present it from its own UI pass after this returns.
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
            List<DrawItem> frame;
            lock (_gate)
            {
                frame = new List<DrawItem>(_queue);
                _queue.Clear();
                _observedWidth = resolution.Width;
                _observedHeight = resolution.Height;
            }
            if (frame.Count == 0)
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
                for (int index = 0; index < frame.Count; index++)
                {
                    try
                    {
                        if (RenderItem(target, frame[index]))
                        {
                            drawn++;
                        }
                    }
                    catch (Exception)
                    {
                        // Skip the faulting item; the frame continues.
                    }
                }
            }
            finally
            {
                target.Restore(state);
            }
            lock (_gate)
            {
                _totalDrawn += drawn;
            }
            return drawn;
        }

        private NativeCallStatus Enqueue(DrawItem item, out string reason)
        {
            if (_enqueueSink != null)
            {
                // Resident text payload is fontName + '\n' + text, split
                // by the host at the first newline. ValidFont (already
                // run by EnqueueText, so normal validation precedence is
                // preserved) accepts embedded delimiters, which would let
                // a font name like "Arial\nInjected" redraw different
                // text as a valid face. Reject the delimiters here, in
                // resident mode only; the legacy local queue path below
                // is unchanged.
                if (item.Kind == GraphicsDrawKind.Text
                    && item.FontName != null
                    && (item.FontName.IndexOf('\n') >= 0
                        || item.FontName.IndexOf('\r') >= 0
                        || item.FontName.IndexOf('\0') >= 0))
                {
                    reason = "resident font name contains a transport delimiter or null";
                    return NativeCallStatus.InvalidArgument;
                }
                if (((uint)item.Argb >> 24) != 0xFFU)
                {
                    reason = ResidentAlphaUnsupportedReason;
                    return NativeCallStatus.Unsupported;
                }
                // Resident mode: the command was already validated by the
                // public Enqueue* methods above (no duplicated validation
                // here or in the sink). Forward exactly once to the Rust
                // host queue; the per-frame bound is the host queue's own
                // (it answers LimitExceeded), not the inert local queue.
                ulong[] words;
                byte[] payload;
                BuildResidentWords(item, out words, out payload);
                NativeCallStatus residentStatus;
                try
                {
                    residentStatus = _enqueueSink.Enqueue(WireKind(item.Kind), words, payload, out reason);
                }
                catch (Exception)
                {
                    reason = "resident graphics enqueue faulted";
                    return NativeCallStatus.Fault;
                }
                if (!NativeCallStatusInfo.IsKnown(residentStatus))
                {
                    reason = "resident graphics enqueue returned an unknown status";
                    return NativeCallStatus.BadState;
                }
                if (residentStatus == NativeCallStatus.Ok)
                {
                    reason = null;
                }
                else if (string.IsNullOrEmpty(reason))
                {
                    reason = "resident graphics enqueue refused by host without a reason";
                }
                return residentStatus;
            }
            lock (_gate)
            {
                if (_queue.Count >= GraphicsContractV1.MaximumQueueItemsPerFrame)
                {
                    reason = "graphics draw queue is full (4096 items per frame)";
                    return NativeCallStatus.LimitExceeded;
                }
                _queue.Add(item);
            }
            reason = null;
            return NativeCallStatus.Ok;
        }

        private static uint WireKind(GraphicsDrawKind kind)
        {
            switch (kind)
            {
                case GraphicsDrawKind.Text: return 1U;
                case GraphicsDrawKind.Rectangle: return 2U;
                case GraphicsDrawKind.Line: return 3U;
                case GraphicsDrawKind.Marker: return 4U;
                default: return 0U;
            }
        }

        // Runtime DrawCommand {kind, args[8] f32, argb, font_size,
        // font_name, text} flattened onto the 16-word facade operation
        // 10 wire: words[0]=kind (1 text, 2 rectangle, 3 line, 4
        // marker), words[1..8]=args[0..7] (one f32 bit pattern in the
        // low 32 bits of each word), words[9]=ARGB, words[10]=font size
        // bits (text only; 0 elsewhere), words[11..15]=0.
        //   text:      args = X, Y, ClipX, ClipY, ClipWidth, ClipHeight,
        //                    HasClip (1f/0f), 0
        //   rectangle: args = X, Y, Width, Height, 0, 0, 0, 0
        //   line:      args = X1, Y1, X2, Y2, Thickness, 0, 0, 0
        //   marker:    args = X, Y, Diameter, 0, 0, 0, 0, 0
        // Text payload is UTF-8 of fontName + '\n' + text (the host
        // splits font name at the first newline; both parts are already
        // length-bounded by the EnqueueText validation). Unpaired
        // surrogates encode as U+FFFD under the replacement encoding
        // rather than faulting the draw call.
        private static void BuildResidentWords(DrawItem item, out ulong[] words, out byte[] payload)
        {
            words = new ulong[16];
            payload = null;
            words[0] = WireKind(item.Kind);
            switch (item.Kind)
            {
                case GraphicsDrawKind.Text:
                    words[1] = FloatBits(item.X1);
                    words[2] = FloatBits(item.Y1);
                    words[3] = FloatBits(item.ClipX);
                    words[4] = FloatBits(item.ClipY);
                    words[5] = FloatBits(item.ClipWidth);
                    words[6] = FloatBits(item.ClipHeight);
                    words[7] = FloatBits(item.HasClip ? 1f : 0f);
                    words[8] = 0UL;
                    words[10] = FloatBits(item.FontSize);
                    payload = ResidentPayloadEncoding.GetBytes(item.FontName + "\n" + item.Text);
                    break;
                case GraphicsDrawKind.Rectangle:
                    words[1] = FloatBits(item.X1);
                    words[2] = FloatBits(item.Y1);
                    words[3] = FloatBits(item.Width);
                    words[4] = FloatBits(item.Height);
                    break;
                case GraphicsDrawKind.Line:
                    words[1] = FloatBits(item.X1);
                    words[2] = FloatBits(item.Y1);
                    words[3] = FloatBits(item.X2);
                    words[4] = FloatBits(item.Y2);
                    words[5] = FloatBits(item.Thickness);
                    break;
                case GraphicsDrawKind.Marker:
                    words[1] = FloatBits(item.X1);
                    words[2] = FloatBits(item.Y1);
                    words[3] = FloatBits(item.Diameter);
                    break;
            }
            words[9] = (ulong)(uint)item.Argb;
        }

        private static ulong FloatBits(float value)
        {
            return (ulong)BitConverter.ToUInt32(BitConverter.GetBytes(value), 0);
        }

        private static bool RenderItem(Graphics target, DrawItem item)
        {
            Color color = Color.FromArgb(item.Argb);
            switch (item.Kind)
            {
                case GraphicsDrawKind.Text:
                    using (Font font = CreateFont(item.FontName, item.FontSize))
                    using (SolidBrush brush = new SolidBrush(color))
                    {
                        if (item.HasClip)
                        {
                            GraphicsState clipState = target.Save();
                            try
                            {
                                target.SetClip(new RectangleF(item.ClipX, item.ClipY,
                                    item.ClipWidth, item.ClipHeight), CombineMode.Intersect);
                                target.DrawString(item.Text, font, brush, item.X1, item.Y1);
                            }
                            finally
                            {
                                target.Restore(clipState);
                            }
                        }
                        else
                        {
                            target.DrawString(item.Text, font, brush, item.X1, item.Y1);
                        }
                    }
                    return true;
                case GraphicsDrawKind.Rectangle:
                    using (SolidBrush brush = new SolidBrush(color))
                    {
                        target.FillRectangle(brush, item.X1, item.Y1, item.Width, item.Height);
                    }
                    return true;
                case GraphicsDrawKind.Line:
                    using (Pen pen = new Pen(color, item.Thickness))
                    {
                        target.DrawLine(pen, item.X1, item.Y1, item.X2, item.Y2);
                    }
                    return true;
                case GraphicsDrawKind.Marker:
                    float half = item.Diameter / 2f;
                    using (SolidBrush brush = new SolidBrush(color))
                    using (Pen pen = new Pen(color, 1f))
                    {
                        target.FillEllipse(brush, item.X1 - half, item.Y1 - half,
                            item.Diameter, item.Diameter);
                        target.DrawEllipse(pen, item.X1 - half, item.Y1 - half,
                            item.Diameter, item.Diameter);
                    }
                    return true;
                default:
                    return false;
            }
        }

        private static Font CreateFont(string fontName, float fontSize)
        {
            return new Font(fontName, fontSize, FontStyle.Regular, GraphicsUnit.Point);
        }

        private static bool ValidFont(string fontName, float fontSize, out string reason)
        {
            if (string.IsNullOrEmpty(fontName))
            {
                reason = "font name must not be null or empty";
                return false;
            }
            if (fontName.Length > GraphicsContractV1.MaximumFontNameLength)
            {
                reason = "font name exceeds the maximum length";
                return false;
            }
            if (!Finite(fontSize) || fontSize <= 0f
                || fontSize > GraphicsContractV1.MaximumFontSize)
            {
                reason = "font size is out of range";
                return false;
            }
            reason = null;
            return true;
        }

        internal static bool Finite(float value)
        {
            return !float.IsNaN(value) && !float.IsInfinity(value);
        }
    }
}

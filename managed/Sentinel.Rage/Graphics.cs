using System;
using System.Drawing;
using Sentinel.Managed.Contract;

namespace Rage
{
    /// <summary>
    /// Bounded 2D drawing over the host graphics service bound to the
    /// current local context. Draw calls only enqueue copied, bounded
    /// payloads with the host queue (at most 4096 items per frame);
    /// nothing is drawn until the host flushes its queue on a real
    /// post-present pass with a supplied graphics target, which this
    /// facade neither performs nor claims is wired to a live pass.
    /// Plugin coordinates are virtual 1920x1080; the host scales them
    /// to the actual resolution it observes. Without a graphics
    /// service every operation is Unsupported and nothing is queued.
    /// Camera conversions remain Unsupported until a camera source is
    /// proven; no world projection is fabricated here.
    /// </summary>
    public static class Graphics
    {
        public const int VirtualWidth = GraphicsContractV1.VirtualWidth;
        public const int VirtualHeight = GraphicsContractV1.VirtualHeight;
        public const int MaximumQueuedItemsPerFrame = GraphicsContractV1.MaximumQueueItemsPerFrame;

        public static Size VirtualResolution
        {
            get { return new Size(VirtualWidth, VirtualHeight); }
        }

        /// <summary>
        /// The actual host size most recently observed by the bound
        /// graphics service. Throws NotReady until the host has
        /// observed a real size on a flush pass; the virtual
        /// 1920x1080 default is available separately through
        /// VirtualResolution and is never reported as an observed
        /// host size.
        /// </summary>
        public static Size Resolution
        {
            get
            {
                const string operation = "Graphics.Resolution";
                IGraphicsServiceV1 service = RequireGraphics(operation);
                int width;
                int height;
                string reason;
                NativeCallStatus status = service.GetResolution(out width, out height, out reason);
                LocalCompatibility.CheckStatus(status, operation, reason);
                if (width <= 0 || height <= 0)
                {
                    throw LocalCompatibility.Failure(NativeCallStatus.BadState, operation,
                        "The host reported a non-positive resolution.");
                }
                return new Size(width, height);
            }
        }

        public static void DrawText(string text, string fontName, float fontSize,
            PointF position, Color color)
        {
            DrawTextCommand(text, fontName, fontSize, position, color,
                false, new RectangleF(), "Graphics.DrawText");
        }

        public static void DrawText(string text, string fontName, float fontSize,
            PointF position, Color color, RectangleF clipRectangle)
        {
            if (!Finite(clipRectangle.X) || !Finite(clipRectangle.Y)
                || !Finite(clipRectangle.Width) || !Finite(clipRectangle.Height)
                || clipRectangle.Width < 0f || clipRectangle.Height < 0f)
            {
                throw LocalCompatibility.Failure(NativeCallStatus.InvalidArgument,
                    "Graphics.DrawText", "Clip rectangle must be finite with non-negative size.");
            }
            DrawTextCommand(text, fontName, fontSize, position, color,
                true, clipRectangle, "Graphics.DrawText");
        }

        public static void DrawRectangle(RectangleF rectangle, Color color)
        {
            const string operation = "Graphics.DrawRectangle";
            if (!Finite(rectangle.X) || !Finite(rectangle.Y)
                || !Finite(rectangle.Width) || !Finite(rectangle.Height))
            {
                throw LocalCompatibility.Failure(NativeCallStatus.InvalidArgument, operation,
                    "Rectangle coordinates must be finite.");
            }
            if (rectangle.Width < 0f || rectangle.Height < 0f)
            {
                throw LocalCompatibility.Failure(NativeCallStatus.InvalidArgument, operation,
                    "Rectangle size must not be negative.");
            }
            IGraphicsServiceV1 service = RequireGraphics(operation);
            GraphicsRectangleCommandV1 command = new GraphicsRectangleCommandV1(
                rectangle.X, rectangle.Y, rectangle.Width, rectangle.Height, color.ToArgb());
            string reason;
            NativeCallStatus status = service.EnqueueRectangle(command, out reason);
            LocalCompatibility.CheckStatus(status, operation, reason);
        }

        public static void DrawLine(PointF from, PointF to, Color color)
        {
            DrawLine(from, to, color, GraphicsContractV1.DefaultLineThickness);
        }

        public static void DrawLine(PointF from, PointF to, Color color, float thickness)
        {
            const string operation = "Graphics.DrawLine";
            if (!Finite(from.X) || !Finite(from.Y) || !Finite(to.X) || !Finite(to.Y))
            {
                throw LocalCompatibility.Failure(NativeCallStatus.InvalidArgument, operation,
                    "Line endpoints must be finite.");
            }
            if (!Finite(thickness) || thickness <= 0f
                || thickness > GraphicsContractV1.MaximumLineThickness)
            {
                throw LocalCompatibility.Failure(NativeCallStatus.InvalidArgument, operation,
                    "Line thickness is out of range.");
            }
            IGraphicsServiceV1 service = RequireGraphics(operation);
            GraphicsLineCommandV1 command = new GraphicsLineCommandV1(
                from.X, from.Y, to.X, to.Y, thickness, color.ToArgb());
            string reason;
            NativeCallStatus status = service.EnqueueLine(command, out reason);
            LocalCompatibility.CheckStatus(status, operation, reason);
        }

        public static void DrawMarker(PointF position, Color color)
        {
            DrawMarker(position, color, GraphicsContractV1.DefaultMarkerDiameter);
        }

        public static void DrawMarker(PointF position, Color color, float diameter)
        {
            const string operation = "Graphics.DrawMarker";
            if (!Finite(position.X) || !Finite(position.Y))
            {
                throw LocalCompatibility.Failure(NativeCallStatus.InvalidArgument, operation,
                    "Marker position must be finite.");
            }
            if (!Finite(diameter) || diameter <= 0f
                || diameter > GraphicsContractV1.MaximumMarkerDiameter)
            {
                throw LocalCompatibility.Failure(NativeCallStatus.InvalidArgument, operation,
                    "Marker diameter is out of range.");
            }
            IGraphicsServiceV1 service = RequireGraphics(operation);
            GraphicsMarkerCommandV1 command = new GraphicsMarkerCommandV1(
                position.X, position.Y, diameter, color.ToArgb());
            string reason;
            NativeCallStatus status = service.EnqueueMarker(command, out reason);
            LocalCompatibility.CheckStatus(status, operation, reason);
        }

        /// <summary>
        /// Measures text with the host measurement (the real host proxy
        /// uses WinForms TextRenderer.MeasureText) in virtual units.
        /// </summary>
        public static Size MeasureText(string text, string fontName, float fontSize)
        {
            const string operation = "Graphics.MeasureText";
            ValidateText(text, fontName, fontSize, operation);
            IGraphicsServiceV1 service = RequireGraphics(operation);
            int width;
            int height;
            string reason;
            NativeCallStatus status = service.MeasureText(text, fontName, fontSize,
                out width, out height, out reason);
            LocalCompatibility.CheckStatus(status, operation, reason);
            if (width < 0 || height < 0)
            {
                throw LocalCompatibility.Failure(NativeCallStatus.BadState, operation,
                    "The host reported a negative measured size.");
            }
            return new Size(width, height);
        }

        /// <summary>Unsupported until a camera source is proven.</summary>
        public static Vector3 ScreenToWorld(PointF screenPosition)
        {
            const string operation = "Graphics.ScreenToWorld";
            if (!Finite(screenPosition.X) || !Finite(screenPosition.Y))
            {
                throw LocalCompatibility.Failure(NativeCallStatus.InvalidArgument, operation,
                    "Screen position must be finite.");
            }
            IGraphicsServiceV1 service = RequireGraphics(operation);
            float worldX;
            float worldY;
            float worldZ;
            string reason;
            NativeCallStatus status = service.ScreenToWorld(screenPosition.X, screenPosition.Y,
                out worldX, out worldY, out worldZ, out reason);
            LocalCompatibility.CheckStatus(status, operation, reason);
            if (!Finite(worldX) || !Finite(worldY) || !Finite(worldZ))
            {
                throw LocalCompatibility.Failure(NativeCallStatus.BadState, operation,
                    "The host reported a non-finite world position.");
            }
            return new Vector3(worldX, worldY, worldZ);
        }

        /// <summary>Unsupported until a camera source is proven.</summary>
        public static PointF WorldToScreen(Vector3 worldPosition)
        {
            const string operation = "Graphics.WorldToScreen";
            if (!Finite(worldPosition.X) || !Finite(worldPosition.Y) || !Finite(worldPosition.Z))
            {
                throw LocalCompatibility.Failure(NativeCallStatus.InvalidArgument, operation,
                    "World position must be finite.");
            }
            IGraphicsServiceV1 service = RequireGraphics(operation);
            float screenX;
            float screenY;
            string reason;
            NativeCallStatus status = service.WorldToScreen(
                worldPosition.X, worldPosition.Y, worldPosition.Z,
                out screenX, out screenY, out reason);
            LocalCompatibility.CheckStatus(status, operation, reason);
            if (!Finite(screenX) || !Finite(screenY))
            {
                throw LocalCompatibility.Failure(NativeCallStatus.BadState, operation,
                    "The host reported a non-finite screen position.");
            }
            return new PointF(screenX, screenY);
        }

        private static void DrawTextCommand(string text, string fontName, float fontSize,
            PointF position, Color color, bool hasClip, RectangleF clipRectangle, string operation)
        {
            ValidateText(text, fontName, fontSize, operation);
            if (!Finite(position.X) || !Finite(position.Y))
            {
                throw LocalCompatibility.Failure(NativeCallStatus.InvalidArgument, operation,
                    "Text position must be finite.");
            }
            IGraphicsServiceV1 service = RequireGraphics(operation);
            GraphicsTextCommandV1 command = new GraphicsTextCommandV1(
                text, fontName, fontSize, position.X, position.Y, color.ToArgb(),
                hasClip, clipRectangle.X, clipRectangle.Y,
                clipRectangle.Width, clipRectangle.Height);
            string reason;
            NativeCallStatus status = service.EnqueueText(command, out reason);
            LocalCompatibility.CheckStatus(status, operation, reason);
        }

        private static void ValidateText(string text, string fontName, float fontSize, string operation)
        {
            if (text == null)
            {
                throw LocalCompatibility.Failure(NativeCallStatus.InvalidArgument, operation,
                    "Text must not be null.");
            }
            if (text.Length > GraphicsContractV1.MaximumTextLength)
            {
                throw LocalCompatibility.Failure(NativeCallStatus.InvalidArgument, operation,
                    "Text exceeds the maximum length.");
            }
            if (string.IsNullOrEmpty(fontName)
                || fontName.Length > GraphicsContractV1.MaximumFontNameLength)
            {
                throw LocalCompatibility.Failure(NativeCallStatus.InvalidArgument, operation,
                    "Font name must be non-empty and within the maximum length.");
            }
            if (!Finite(fontSize) || fontSize <= 0f
                || fontSize > GraphicsContractV1.MaximumFontSize)
            {
                throw LocalCompatibility.Failure(NativeCallStatus.InvalidArgument, operation,
                    "Font size is out of range.");
            }
        }

        private static IGraphicsServiceV1 RequireGraphics(string operation)
        {
            return LocalCompatibility.RequireService<IGraphicsServiceV1>(operation,
                "No graphics service is installed; no draw queue is available and nothing was drawn.");
        }

        private static bool Finite(float value)
        {
            return !float.IsNaN(value) && !float.IsInfinity(value);
        }
    }

    /// <summary>
    /// Alias of <see cref="Graphics"/>: every member delegates
    /// identically to the Graphics facade over the same bound service,
    /// with the same validation, statuses and reasons. It is not a
    /// second queue or a second measurement path.
    /// </summary>
    public static class Drawing
    {
        public const int VirtualWidth = Graphics.VirtualWidth;
        public const int VirtualHeight = Graphics.VirtualHeight;
        public const int MaximumQueuedItemsPerFrame = Graphics.MaximumQueuedItemsPerFrame;

        public static Size VirtualResolution
        {
            get { return Graphics.VirtualResolution; }
        }

        public static Size Resolution
        {
            get { return Graphics.Resolution; }
        }

        public static void DrawText(string text, string fontName, float fontSize,
            PointF position, Color color)
        {
            Graphics.DrawText(text, fontName, fontSize, position, color);
        }

        public static void DrawText(string text, string fontName, float fontSize,
            PointF position, Color color, RectangleF clipRectangle)
        {
            Graphics.DrawText(text, fontName, fontSize, position, color, clipRectangle);
        }

        public static void DrawRectangle(RectangleF rectangle, Color color)
        {
            Graphics.DrawRectangle(rectangle, color);
        }

        public static void DrawLine(PointF from, PointF to, Color color)
        {
            Graphics.DrawLine(from, to, color);
        }

        public static void DrawLine(PointF from, PointF to, Color color, float thickness)
        {
            Graphics.DrawLine(from, to, color, thickness);
        }

        public static void DrawMarker(PointF position, Color color)
        {
            Graphics.DrawMarker(position, color);
        }

        public static void DrawMarker(PointF position, Color color, float diameter)
        {
            Graphics.DrawMarker(position, color, diameter);
        }

        public static Size MeasureText(string text, string fontName, float fontSize)
        {
            return Graphics.MeasureText(text, fontName, fontSize);
        }

        public static Vector3 ScreenToWorld(PointF screenPosition)
        {
            return Graphics.ScreenToWorld(screenPosition);
        }

        public static PointF WorldToScreen(Vector3 worldPosition)
        {
            return Graphics.WorldToScreen(worldPosition);
        }
    }
}

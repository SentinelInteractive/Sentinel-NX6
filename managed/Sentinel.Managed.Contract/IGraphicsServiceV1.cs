using System;
using System.Runtime.InteropServices;

namespace Sentinel.Managed.Contract
{
    /// <summary>Well-known bounds and defaults for the graphics contract.</summary>
    public static class GraphicsContractV1
    {
        public const int VirtualWidth = 1920;
        public const int VirtualHeight = 1080;
        public const int MaximumQueueItemsPerFrame = 4096;
        public const int MaximumTextLength = 4096;
        public const int MaximumFontNameLength = 128;
        public const float MaximumFontSize = 512f;
        public const float MaximumLineThickness = 64f;
        public const float MaximumMarkerDiameter = 512f;
        public const float DefaultMarkerDiameter = 12f;
        public const float DefaultLineThickness = 1f;
    }

    /// <summary>
    /// One bounded text draw in virtual 1920x1080 coordinates. Argb is a
    /// raw 32-bit ARGB colour word. Coordinates are copied by value;
    /// strings are immutable and length-bounded by the host service.
    /// </summary>
    [Serializable]
    [StructLayout(LayoutKind.Sequential, Pack = 4)]
    public struct GraphicsTextCommandV1
    {
        public string Text;
        public string FontName;
        public float FontSize;
        public float X;
        public float Y;
        public int Argb;
        public bool HasClip;
        public float ClipX;
        public float ClipY;
        public float ClipWidth;
        public float ClipHeight;

        public GraphicsTextCommandV1(string text, string fontName, float fontSize,
            float x, float y, int argb)
            : this(text, fontName, fontSize, x, y, argb, false, 0f, 0f, 0f, 0f)
        {
        }

        public GraphicsTextCommandV1(string text, string fontName, float fontSize,
            float x, float y, int argb, bool hasClip,
            float clipX, float clipY, float clipWidth, float clipHeight)
        {
            Text = text;
            FontName = fontName;
            FontSize = fontSize;
            X = x;
            Y = y;
            Argb = argb;
            HasClip = hasClip;
            ClipX = clipX;
            ClipY = clipY;
            ClipWidth = clipWidth;
            ClipHeight = clipHeight;
        }
    }

    [Serializable]
    [StructLayout(LayoutKind.Sequential, Pack = 4)]
    public struct GraphicsRectangleCommandV1
    {
        public float X;
        public float Y;
        public float Width;
        public float Height;
        public int Argb;

        public GraphicsRectangleCommandV1(float x, float y, float width, float height, int argb)
        {
            X = x;
            Y = y;
            Width = width;
            Height = height;
            Argb = argb;
        }
    }

    [Serializable]
    [StructLayout(LayoutKind.Sequential, Pack = 4)]
    public struct GraphicsLineCommandV1
    {
        public float X1;
        public float Y1;
        public float X2;
        public float Y2;
        public float Thickness;
        public int Argb;

        public GraphicsLineCommandV1(float x1, float y1, float x2, float y2,
            float thickness, int argb)
        {
            X1 = x1;
            Y1 = y1;
            X2 = x2;
            Y2 = y2;
            Thickness = thickness;
            Argb = argb;
        }
    }

    [Serializable]
    [StructLayout(LayoutKind.Sequential, Pack = 4)]
    public struct GraphicsMarkerCommandV1
    {
        public float X;
        public float Y;
        public float Diameter;
        public int Argb;

        public GraphicsMarkerCommandV1(float x, float y, float diameter, int argb)
        {
            X = x;
            Y = y;
            Diameter = diameter;
            Argb = argb;
        }
    }

    /// <summary>
    /// Optional bounded 2D draw queue supplied by the host. All plugin
    /// coordinates are in the virtual 1920x1080 space; the host proxy
    /// scales them to the actual resolution observed on its flush pass.
    /// Enqueue operations copy and bound the payload, then return
    /// promptly; nothing is drawn until the host calls its post-present
    /// flush with a real graphics target. Every operation returns a
    /// status plus an out reason (null on Ok). On a non-Ok status out
    /// values are zeroed and carry no meaning. Ordinary rejections are
    /// returned, not thrown; GetResolution is NotReady with a reason
    /// until a real host size has been observed, never a fabricated
    /// default. Host implementations must derive from
    /// MarshalByRefObject. The camera conversions stay Unsupported in
    /// the real host proxy until a camera source is proven; no world
    /// projection is ever fabricated.
    /// </summary>
    public interface IGraphicsServiceV1
    {
        NativeCallStatus EnqueueText(GraphicsTextCommandV1 command, out string reason);

        NativeCallStatus EnqueueRectangle(GraphicsRectangleCommandV1 command, out string reason);

        NativeCallStatus EnqueueLine(GraphicsLineCommandV1 command, out string reason);

        NativeCallStatus EnqueueMarker(GraphicsMarkerCommandV1 command, out string reason);

        NativeCallStatus MeasureText(string text, string fontName, float fontSize,
            out int width, out int height, out string reason);

        NativeCallStatus GetResolution(out int width, out int height, out string reason);

        NativeCallStatus ScreenToWorld(float screenX, float screenY,
            out float worldX, out float worldY, out float worldZ, out string reason);

        NativeCallStatus WorldToScreen(float worldX, float worldY, float worldZ,
            out float screenX, out float screenY, out string reason);
    }
}

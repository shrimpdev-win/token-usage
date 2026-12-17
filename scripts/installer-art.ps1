# Recreate the Windows installer resources from the app icon. No network access required.
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing
Add-Type -ReferencedAssemblies System.Drawing -TypeDefinition @'
using System;
using System.IO;
using System.Drawing;
using System.Drawing.Imaging;
using System.Drawing.Drawing2D;

public static class InstallerArt {
    private const int Scale = 4;

    private static Color Rgb(string hex) {
        return ColorTranslator.FromHtml("#" + hex);
    }

    private static void Ribbon(Graphics g, Rectangle rect, string top, string bottom, params int[] p) {
        using (var path = new GraphicsPath())
        using (var fill = new LinearGradientBrush(rect, Rgb(top), Rgb(bottom), 68f))
        using (var edge = new Pen(Color.FromArgb(135, Color.White), 0.9f)) {
            path.AddBezier(-2, p[0], p[1], p[2], p[3], p[4], rect.Width + 2, p[5]);
            path.AddLine(rect.Width + 2, rect.Height + 2, -2, rect.Height + 2);
            path.CloseFigure();
            g.FillPath(fill, path);
            g.DrawPath(edge, path);
        }
    }

    private static void DrawMark(Graphics g, Image icon, int x, int y, int d) {
        for (int i = 8; i > 0; --i) {
            using (var shade = new SolidBrush(Color.FromArgb(5, 12, 42, 86)))
                g.FillEllipse(shade, x-i, y+d*0.88f-i, d+i*2, d*0.18f+i*2);
        }
        g.DrawImage(icon, x, y, d, d);
    }

    private static void DrawPanel(Graphics g, Image icon, int width, int height, bool dialog) {
        int left = dialog ? width - 192 : 0;
        int w = width - left;
        var panel = new Rectangle(0, 0, w, height);
        g.TranslateTransform(left, 0);
        using (var fill = new LinearGradientBrush(panel, Rgb("EFF9FF"), Rgb("A7CDFF"), 65f))
            g.FillRectangle(fill, panel);
        Ribbon(g, panel, "FFFFFF", "95C2FF", 118, 22, 28, 104, 67, -38);
        Ribbon(g, panel, "FFFFFF", "80E7E6", 225, 58, 213, 114, 231, 115);
        Ribbon(g, panel, "E0FAFF", "3294EE", 196, 60, 272, 140, 217, 151);
        Ribbon(g, panel, "C4E9FF", "346BD8", 164, 46, 265, 134, 208, 314);
        Ribbon(g, panel, "C1D8FF", "324FAE", 290, 56, 208, 136, 228, 198);
        if (dialog) {
            g.FillRectangle(Brushes.White, -4, 0, 5, height);
            using (var fade = new LinearGradientBrush(new Rectangle(0, 0, 86, height), Color.White, Color.Transparent, 0f))
                g.FillRectangle(fade, 0, 0, 86, height);
        }
        DrawMark(g, icon, (w-78)/2 + (dialog ? 14 : 0), 101, 78);
    }

    private static void Save(string path, int width, int height, Action<Graphics> draw) {
        using (var hi = new Bitmap(width*Scale, height*Scale))
        using (var g = Graphics.FromImage(hi))
        using (var result = new Bitmap(width, height, PixelFormat.Format24bppRgb))
        using (var dest = Graphics.FromImage(result)) {
            g.Clear(Color.White);
            g.SmoothingMode = SmoothingMode.AntiAlias;
            g.InterpolationMode = InterpolationMode.HighQualityBicubic;
            g.PixelOffsetMode = PixelOffsetMode.HighQuality;
            g.ScaleTransform(Scale, Scale);
            draw(g);
            dest.InterpolationMode = InterpolationMode.HighQualityBicubic;
            dest.PixelOffsetMode = PixelOffsetMode.HighQuality;
            dest.Clear(Color.White);
            dest.DrawImage(hi, 0, 0, width, height);
            result.Save(path, ImageFormat.Bmp);
        }
    }

    public static void Generate(string root) {
        var folder = Path.Combine(root, "installer");
        using (var icon = Image.FromFile(Path.Combine(root, "icons", "icon.png"))) {
            Save(Path.Combine(folder, "sidebar.bmp"), 164, 314, g => DrawPanel(g, icon, 164, 314, false));
            Save(Path.Combine(folder, "header.bmp"), 150, 57, g => g.DrawImage(icon, 98, 10, 37, 37));
            Save(Path.Combine(folder, "dialog.bmp"), 493, 312, g => DrawPanel(g, icon, 493, 312, true));
            Save(Path.Combine(folder, "banner.bmp"), 493, 58, g => g.DrawImage(icon, 440, 10, 37, 37));
        }
    }
}
'@
[InstallerArt]::Generate((Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..\src-tauri')).Path)

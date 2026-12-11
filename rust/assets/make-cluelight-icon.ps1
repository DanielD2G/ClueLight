# ClueLight: renders butterpollo.ico as ClueLight's mark, its app icon (docs/readme/icons/app.svg in DanielD2G/ClueHost)
# in place of Rubylight's "R": a #1A9FFF window glyph on a navy square (#18293C to #0F1720) with
# a faint #1A9FFF outline. Same geometry as the console's mark (web/src/components/BrandMark.svelte)
# and the favicon, at the sizes Windows asks for. make-icon.ps1 is upstream's and still draws the
# "R"; run this one instead. The file keeps its name so build scripts and upgrades find it.
#   powershell -File rust/assets/make-cluelight-icon.ps1
Add-Type -AssemblyName System.Drawing
$sizes = 16, 20, 24, 32, 40, 48, 64, 96, 128, 256
$blue = [Drawing.Color]::FromArgb(0x1a, 0x9f, 0xff)

function New-RoundedRect([float]$x, [float]$y, [float]$w, [float]$h, [float]$r) {
    $path = [Drawing.Drawing2D.GraphicsPath]::new()
    $d = 2 * $r
    $path.AddArc($x, $y, $d, $d, 180, 90)
    $path.AddArc($x + $w - $d, $y, $d, $d, 270, 90)
    $path.AddArc($x + $w - $d, $y + $h - $d, $d, $d, 0, 90)
    $path.AddArc($x, $y + $h - $d, $d, $d, 90, 90)
    $path.CloseFigure()
    $path
}

$frames = foreach ($size in $sizes) {
    $bitmap = [Drawing.Bitmap]::new($size, $size, [Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $g = [Drawing.Graphics]::FromImage($bitmap)
    $g.SmoothingMode = 'AntiAlias'
    $g.PixelOffsetMode = 'HighQuality'
    $g.Clear([Drawing.Color]::Transparent)
    # The 32-unit design: square inset half a unit, corner radius 8.
    $s = $size / 32
    $square = New-RoundedRect (0.5 * $s) (0.5 * $s) (31 * $s) (31 * $s) (8 * $s)
    $fill = [Drawing.Drawing2D.LinearGradientBrush]::new(
        [Drawing.PointF]::new(0, 0), [Drawing.PointF]::new(0, $size),
        [Drawing.Color]::FromArgb(0x18, 0x29, 0x3c), [Drawing.Color]::FromArgb(0x0f, 0x17, 0x20))
    $g.FillPath($fill, $square)
    $outline = [Drawing.Pen]::new([Drawing.Color]::FromArgb(115, $blue), [float][Math]::Max(1 * $s, 1))
    $g.DrawPath($outline, $square)
    # The window glyph: a rounded frame, a title bar rule and a sidebar rule. Strokes stay at
    # least 1.25 px so the glyph still reads at 16 px.
    $pen = [Drawing.Pen]::new($blue, [float][Math]::Max(1.75 * $s, 1.25))
    $pen.StartCap = 'Round'; $pen.EndCap = 'Round'; $pen.LineJoin = 'Round'
    $g.DrawPath($pen, (New-RoundedRect (6.25 * $s) (8 * $s) (19.5 * $s) (16 * $s) (2.25 * $s)))
    $g.DrawLine($pen, [float](6.25 * $s), [float](12 * $s), [float](25.75 * $s), [float](12 * $s))
    $g.DrawLine($pen, [float](11.5 * $s), [float](12 * $s), [float](11.5 * $s), [float](24 * $s))
    $g.Dispose()
    $stream = [IO.MemoryStream]::new()
    $bitmap.Save($stream, [Drawing.Imaging.ImageFormat]::Png)
    $bitmap.Dispose()
    , @($size, $stream.ToArray())
}
# ICO container with PNG frames (supported since Windows Vista), as make-icon.ps1 writes it.
$out = [IO.MemoryStream]::new()
$w = [IO.BinaryWriter]::new($out)
$w.Write([uint16]0); $w.Write([uint16]1); $w.Write([uint16]$frames.Count)
$offset = 6 + 16 * $frames.Count
foreach ($frame in $frames) {
    $size, $png = $frame
    $w.Write([byte]($size % 256)); $w.Write([byte]($size % 256))
    $w.Write([byte]0); $w.Write([byte]0)
    $w.Write([uint16]1); $w.Write([uint16]32)
    $w.Write([uint32]$png.Length); $w.Write([uint32]$offset)
    $offset += $png.Length
}
foreach ($frame in $frames) { $w.Write($frame[1]) }
$w.Flush()
[IO.File]::WriteAllBytes((Join-Path $PSScriptRoot 'butterpollo.ico'), $out.ToArray())
